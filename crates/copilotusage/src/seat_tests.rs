//! The seat read. The fixture is shaped like the endpoint's body with invented
//! figures and names, extra fields included (the real body carries an
//! organization list, enterprise ids and tracking ids). Nothing here calls the
//! live API.

use fault::Fault;
use serde_json::{json, Value};
use wiremock::matchers::{header, header_exists, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::seat::{interpret, SeatBody};
use crate::*;

const SEAT: &str = include_str!("../tests/fixtures/seat.json");
const TOKEN: &str = "github_pat_secret_seat_token_value";
const USER: &str = "example-user";

fn body(v: &Value) -> SeatBody {
    serde_json::from_value(v.clone()).expect("decodes")
}

fn fixture() -> Value {
    serde_json::from_str(SEAT).expect("fixture")
}

/// The fixture with `premium_interactions` replaced by `patch`'s keys.
fn with_quota(patch: &Value) -> Value {
    let mut v = fixture();
    let quota = v["quota_snapshots"]["premium_interactions"]
        .as_object_mut()
        .expect("quota");
    for (k, val) in patch.as_object().expect("patch") {
        if val.is_null() {
            quota.remove(k);
        } else {
            quota.insert(k.clone(), val.clone());
        }
    }
    v
}

fn seat_of(v: &Value) -> Result<Seat, SeatError> {
    interpret(&body(v), USER)
}

fn kind(v: &Value) -> SeatErrorKind {
    seat_of(v).expect_err("a refusal").kind
}

async fn client(server: &MockServer) -> CopilotUsageClient {
    CopilotUsageClient::with_base_url(&server.uri(), TOKEN).expect("client")
}

// ---- the request ----

#[tokio::test]
async fn the_seat_is_requested_with_a_bearer_token_and_no_version_header() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/copilot_internal/user"))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_raw(SEAT, "application/json"))
        .expect(1)
        .mount(&server)
        .await;
    let seat = client(&server).await.seat(USER).await.expect("a seat");
    assert_eq!(seat.plan.as_deref(), Some("business"));
    let requests = server.received_requests().await.expect("recorded");
    assert_eq!(requests.len(), 1);
    let request: &Request = &requests[0];
    assert!(
        request.headers.get("x-github-api-version").is_none(),
        "no version header on an undocumented endpoint"
    );
    assert!(request.url.query().is_none(), "no query string");
    // GitHub refuses a request that names no client.
    assert_eq!(
        request
            .headers
            .get("user-agent")
            .and_then(|v| v.to_str().ok()),
        Some("solador"),
        "GitHub requires a User-Agent"
    );
}

#[tokio::test]
async fn the_token_goes_in_a_header_never_the_url() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(header_exists("authorization"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(SEAT, "application/json"))
        .mount(&server)
        .await;
    let _ = client(&server).await.seat(USER).await;
    for request in server.received_requests().await.expect("recorded") {
        assert!(!request.url.as_str().contains("github_pat_"));
    }
}

// ---- the decode ----

#[test]
fn the_body_keeps_only_the_named_fields() {
    let parsed: SeatBody = serde_json::from_str(SEAT).expect("decodes");
    // The model has no field for the organization list, the enterprise ids or
    // the tracking id, so nothing of them survives the decode.
    let text = format!("{parsed:?}");
    for dropped in [
        "example-org",
        "Example Org",
        "example-enterprise",
        "424242",
        "00000000",
        "percent_remaining",
    ] {
        assert!(!text.contains(dropped), "{dropped} was kept");
    }
    let seat = interpret(&parsed, USER).expect("seat");
    assert_eq!(seat.plan.as_deref(), Some("business"));
}

// ---- the figures ----

#[test]
fn fractional_credits_convert_to_usd_exactly() {
    let seat = seat_of(&fixture()).expect("seat");
    // 1234.56 credits at $0.01 is $12.3456, held at exponent 5.
    assert_eq!(seat.used.usd_minor(), 1_234_560);
    assert_eq!(USD_EXPONENT, 5);
    assert_eq!(
        seat.allowance,
        Allowance::Capped(Credits::from_f64(3900.0).unwrap())
    );
    match seat.allowance {
        Allowance::Capped(limit) => assert_eq!(limit.usd_minor(), 3_900_000),
        Allowance::Unlimited => panic!("capped"),
    }
}

#[test]
fn equal_figures_stay_equal_whatever_the_float_says() {
    let a = Credits::from_f64(0.1 + 0.2).unwrap();
    let b = Credits::from_f64(0.3).unwrap();
    assert_eq!(a, b);
}

#[test]
fn unlimited_has_no_limit_and_needs_no_entitlement() {
    let v = with_quota(&json!({"unlimited": true, "entitlement": null}));
    assert_eq!(seat_of(&v).expect("seat").allowance, Allowance::Unlimited);
}

/// Only a stated `true` is no limit and only a stated `false` is a cap.
#[test]
fn an_absent_unlimited_is_unknown_not_a_cap() {
    // `with_quota` removes the key for a null patch; the other is explicit null.
    let absent = with_quota(&json!({"unlimited": null}));
    assert!(absent["quota_snapshots"]["premium_interactions"]
        .get("unlimited")
        .is_none());
    let mut explicit_null = fixture();
    explicit_null["quota_snapshots"]["premium_interactions"]["unlimited"] = Value::Null;
    for v in [absent, explicit_null] {
        let error = seat_of(&v).expect_err("unknown allowance");
        assert_eq!(error.kind, SeatErrorKind::MissingFigure);
        assert!(!error.keeps_last_figure());
    }
    let capped = with_quota(&json!({"unlimited": false}));
    assert!(matches!(
        seat_of(&capped).expect("seat").allowance,
        Allowance::Capped(_)
    ));
}

#[test]
fn has_quota_false_with_valid_figures_still_gives_the_figures() {
    let v = with_quota(&json!({"has_quota": false}));
    let seat = seat_of(&v).expect("figures");
    assert_eq!(seat.used.usd_minor(), 1_234_560);
}

#[test]
fn a_wrong_typed_reset_or_has_quota_never_loses_the_figure() {
    // A reset that is present but not text: the figure stands, the date is
    // unreadable. Neither field is needed for the figure.
    for bad in [json!(12345), json!(true), json!({"at": 1}), json!(["x"])] {
        let mut v = fixture();
        v["quota_reset_date_utc"] = bad.clone();
        v["quota_reset_date"] = bad;
        let seat = seat_of(&v).expect("the figure still decodes");
        assert_eq!(seat.used.usd_minor(), 1_234_560);
        assert_eq!((seat.resets_at, seat.reset_unreadable), (None, true));
    }
    // One readable field beside an unreadable one still reads.
    let mut v = fixture();
    v["quota_reset_date_utc"] = json!(7);
    let seat = seat_of(&v).expect("seat");
    assert_eq!(
        (seat.resets_at, seat.reset_unreadable),
        (Some(1_796_083_200), false)
    );
    // `has_quota` is never read, so its type cannot matter.
    let v = with_quota(&json!({"has_quota": "yes"}));
    assert_eq!(seat_of(&v).expect("figures").used.usd_minor(), 1_234_560);
}

#[test]
fn an_absent_or_null_premium_interactions_is_a_missing_figure() {
    let mut v = fixture();
    v["quota_snapshots"]["premium_interactions"] = Value::Null;
    assert_eq!(kind(&v), SeatErrorKind::MissingFigure);
    v["quota_snapshots"]
        .as_object_mut()
        .unwrap()
        .remove("premium_interactions");
    assert_eq!(kind(&v), SeatErrorKind::MissingFigure);
}

#[test]
fn an_absent_has_quota_still_gives_the_figures() {
    let mut v = fixture();
    v["quota_snapshots"]["premium_interactions"]
        .as_object_mut()
        .unwrap()
        .remove("has_quota");
    assert_eq!(seat_of(&v).expect("figures").used.usd_minor(), 1_234_560);
}

#[test]
fn the_reset_comes_from_the_timestamp_then_the_date() {
    let seat = seat_of(&fixture()).expect("seat");
    assert_eq!(seat.resets_at, Some(1_796_083_200)); // 2026-12-01T00:00:00Z
    let mut v = fixture();
    v["quota_reset_date_utc"] = Value::Null;
    assert_eq!(seat_of(&v).expect("seat").resets_at, Some(1_796_083_200));
    v["quota_reset_date"] = json!("not a date");
    // Sent, but unreadable: not the same as none sent.
    let seat = seat_of(&v).expect("seat");
    assert_eq!((seat.resets_at, seat.reset_unreadable), (None, true));
    // The timestamp unreadable but the date readable: the date is used.
    let mut v = fixture();
    v["quota_reset_date_utc"] = json!("garbage");
    let seat = seat_of(&v).expect("seat");
    assert_eq!(
        (seat.resets_at, seat.reset_unreadable),
        (Some(1_796_083_200), false)
    );
    // Neither sent (absent or null): none reported, and not unreadable.
    for clear in [true, false] {
        let mut v = fixture();
        for key in ["quota_reset_date_utc", "quota_reset_date"] {
            if clear {
                v[key] = Value::Null;
            } else {
                v.as_object_mut().unwrap().remove(key);
            }
        }
        let seat = seat_of(&v).expect("seat");
        assert_eq!((seat.resets_at, seat.reset_unreadable), (None, false));
    }
    // A readable reset carries no flag.
    assert!(!seat_of(&fixture()).expect("seat").reset_unreadable);
}

#[test]
fn a_blank_or_oversized_plan_name_is_no_plan() {
    for plan in [
        json!(""),
        json!("   "),
        json!("x".repeat(41)),
        json!("a\nb"),
    ] {
        let mut v = fixture();
        v["copilot_plan"] = plan;
        assert_eq!(seat_of(&v).expect("seat").plan, None);
    }
    let mut v = fixture();
    v["copilot_plan"] = Value::Null;
    assert_eq!(seat_of(&v).expect("seat").plan, None);
}

// ---- never a fabricated zero ----

#[test]
fn a_plan_not_billed_in_credits_is_never_dollars() {
    // Only an explicit `false` is a plan type.
    assert_eq!(
        kind(&with_quota(&json!({"token_based_billing": false}))),
        SeatErrorKind::NotCreditBilled
    );
}

/// Absent is unknown: a missing or null `token_based_billing` is a missing
/// field, never a claim about the plan, and carries no dollar figure.
#[test]
fn a_missing_billing_field_is_a_missing_figure_not_a_plan_type() {
    // `with_quota` removes the key for a null patch.
    let absent = with_quota(&json!({"token_based_billing": null}));
    assert!(absent["quota_snapshots"]["premium_interactions"]
        .get("token_based_billing")
        .is_none());
    let mut explicit_null = fixture();
    explicit_null["quota_snapshots"]["premium_interactions"]["token_based_billing"] = Value::Null;
    for v in [absent, explicit_null] {
        let error = seat_of(&v).expect_err("no figure");
        assert_eq!(error.kind, SeatErrorKind::MissingFigure);
        assert!(!error.keeps_last_figure());
        let message = error.user_message();
        assert!(!message.contains("premium requests"), "{message}");
        assert!(message.contains("left out a field"), "{message}");
    }
}

#[test]
fn a_missing_figure_is_not_a_zero() {
    assert_eq!(
        kind(&with_quota(&json!({"credits_used": null}))),
        SeatErrorKind::MissingFigure
    );
    // No limit stated and not unlimited: the cap is unknown, not absent.
    assert_eq!(
        kind(&with_quota(&json!({"entitlement": null}))),
        SeatErrorKind::MissingFigure
    );
    let mut v = fixture();
    v["quota_snapshots"] = Value::Null;
    assert_eq!(kind(&v), SeatErrorKind::MissingFigure);
}

#[test]
fn a_negative_or_non_finite_figure_is_refused() {
    assert_eq!(
        kind(&with_quota(&json!({"credits_used": -1}))),
        SeatErrorKind::InvalidFigure
    );
    assert_eq!(
        kind(&with_quota(&json!({"entitlement": -0.5}))),
        SeatErrorKind::InvalidFigure
    );
    assert_eq!(Credits::from_f64(f64::NAN), None);
    assert_eq!(Credits::from_f64(f64::INFINITY), None);
    assert_eq!(Credits::from_f64(f64::NEG_INFINITY), None);
    assert_eq!(Credits::from_f64(1.0e13), None);
    assert!(Credits::from_f64(0.0).is_some());
}

// ---- whose figures ----

#[test]
fn the_login_match_is_ascii_case_insensitive() {
    for expected in ["example-user", "EXAMPLE-USER", " Example-User "] {
        assert!(interpret(&body(&fixture()), expected).is_ok(), "{expected}");
    }
}

#[test]
fn another_accounts_figures_are_never_returned() {
    assert_eq!(
        interpret(&body(&fixture()), "someone-else")
            .expect_err("mismatch")
            .kind,
        SeatErrorKind::WrongAccount
    );
    // GitHub never named another account when it named none: a missing field.
    let mut v = fixture();
    v["login"] = Value::Null;
    assert_eq!(kind(&v), SeatErrorKind::MissingFigure);
    v.as_object_mut().unwrap().remove("login");
    assert_eq!(kind(&v), SeatErrorKind::MissingFigure);
    // A blank login names no account either.
    for blank in ["", "   "] {
        v["login"] = json!(blank);
        assert_eq!(kind(&v), SeatErrorKind::MissingFigure, "{blank:?}");
    }
    let message = interpret(&body(&fixture()), "someone-else")
        .expect_err("mismatch")
        .user_message();
    assert!(message.contains("different account"), "{message}");
    assert!(message.contains("token and the username"), "{message}");
    for banned in ["rejected", "couldn't read"] {
        assert!(!message.contains(banned), "{message}");
    }
    assert_eq!(SeatError::new(SeatErrorKind::WrongAccount).fault(), None);
}

#[test]
fn a_plan_billed_in_requests_is_not_a_read_failure_and_says_so() {
    let error = SeatError::new(SeatErrorKind::NotCreditBilled);
    let message = error.user_message();
    assert!(message.contains("premium requests"), "{message}");
    assert!(message.contains("no dollar figure"), "{message}");
    for banned in ["rejected", "couldn't read", "failed"] {
        assert!(!message.contains(banned), "{message}");
    }
    assert_eq!(error.fault(), None);
}

#[tokio::test]
async fn a_404_never_mentions_a_username_and_clears_the_figure() {
    let error = one_status(404).await;
    let message = error.user_message();
    assert!(!message.to_lowercase().contains("username"), "{message}");
    assert!(
        message.contains("no Copilot plan or seat for this token"),
        "{message}"
    );
    assert!(!error.keeps_last_figure());
}

// ---- failures ----

async fn one_status(status: u16) -> SeatError {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(status).set_body_string(format!("echo {TOKEN}")))
        .mount(&server)
        .await;
    client(&server).await.seat(USER).await.expect_err("failing")
}

#[tokio::test]
async fn statuses_map_to_the_vocabulary_like_the_billing_reads() {
    assert_eq!(
        one_status(401).await.fault(),
        Some(Fault::CredentialRejected)
    );
    assert_eq!(
        one_status(403).await.fault(),
        Some(Fault::CredentialRejected)
    );
    assert_eq!(one_status(404).await.fault(), None, "its own sentence");
    assert_eq!(one_status(429).await.fault(), Some(Fault::RateLimited));
    assert_eq!(one_status(503).await.fault(), Some(Fault::VendorFailure));
    assert_eq!(one_status(418).await.fault(), Some(Fault::Unexpected));
}

#[tokio::test]
async fn a_403_points_at_the_token_and_asks_for_no_permission() {
    // The seat answers a fine-grained token with no Copilot or billing
    // permission, one an employer owns included: naming Plan: Read here would
    // send that operator after a permission their token cannot have.
    for status in [401, 403] {
        let message = one_status(status).await.user_message();
        assert!(message.contains("expired or been revoked"), "{message}");
        assert!(!message.contains("Plan"), "{message}");
        assert!(!message.contains("Administration"), "{message}");
    }
}

#[tokio::test]
async fn a_body_that_does_not_decode_is_undecodable() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
        .mount(&server)
        .await;
    let error = client(&server).await.seat(USER).await.expect_err("html");
    assert_eq!(error.kind, SeatErrorKind::Request(ErrorKind::Undecodable));
    assert_eq!(error.fault(), Some(Fault::Undecodable));
    assert!(!error.keeps_last_figure());
}

#[test]
fn only_a_failure_that_says_nothing_about_the_figure_keeps_it() {
    let keeps = |k| SeatError::new(k).keeps_last_figure();
    assert!(keeps(SeatErrorKind::Request(ErrorKind::Unreachable)));
    assert!(keeps(SeatErrorKind::Request(ErrorKind::RateLimited)));
    assert!(keeps(SeatErrorKind::Request(ErrorKind::Forbidden)));
    assert!(keeps(SeatErrorKind::Request(ErrorKind::Unauthorized)));
    assert!(keeps(SeatErrorKind::Request(ErrorKind::VendorFailure {
        status: 503
    })));
    assert!(keeps(SeatErrorKind::Request(ErrorKind::UnexpectedStatus {
        status: 418
    })));
    // The seat or the endpoint is gone: the old limit is no longer true.
    assert!(!keeps(SeatErrorKind::Request(ErrorKind::NotFound)));
    assert!(!keeps(SeatErrorKind::NotCreditBilled));
    assert!(!keeps(SeatErrorKind::MissingFigure));
    assert!(!keeps(SeatErrorKind::InvalidFigure));
    assert!(!keeps(SeatErrorKind::WrongAccount));
}

#[tokio::test]
async fn errors_carry_no_url_token_or_body() {
    let mut errors = vec![
        SeatError::new(SeatErrorKind::NotCreditBilled),
        SeatError::new(SeatErrorKind::MissingFigure),
        SeatError::new(SeatErrorKind::InvalidFigure),
        SeatError::new(SeatErrorKind::WrongAccount),
    ];
    for status in [401, 403, 404, 500, 418] {
        errors.push(one_status(status).await);
    }
    for error in errors {
        for text in [
            error.to_string(),
            format!("{error:?}"),
            error.user_message(),
        ] {
            assert!(!text.contains("github_pat_"), "token leaked");
            assert!(!text.contains("echo"), "body leaked");
            assert!(!text.contains("http://"), "url leaked");
            assert!(!text.contains("example-"), "login leaked");
        }
    }
}
