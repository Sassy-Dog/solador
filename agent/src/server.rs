//! axum HTTP server: routes, bearer-token auth middleware, and shared state.

use std::sync::Arc;

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use serde_json::json;
use solador_agent::plans::{self, PlansState};

use crate::containers::list_containers;
use crate::metrics::MetricsState;

/// Application state shared across handlers.
#[derive(Clone)]
pub struct AppState {
    pub metrics: MetricsState,
    /// The Claude and Codex plan limits last read. Empty unless the host opted in.
    pub plans: PlansState,
    /// Required bearer token. Requests must present `Authorization: Bearer <token>`.
    pub token: Arc<String>,
    pub hostname: String,
    /// The agent version this build ships as — a release's `YYYY.M.N`, or a
    /// source build's `<base>+dev.<k>.g<sha>` — or `None` when it was compiled
    /// outside a full git checkout and cannot name itself (`crate::VERSION`). `None`
    /// **omits** the `version` key rather than serving a placeholder — the same
    /// rule `/v1/snapshot` applies to every metric the host declined to
    /// measure.
    pub version: Option<&'static str>,
}

/// Build the router with all `/v1` routes guarded by the bearer-token middleware.
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/v1/snapshot", get(snapshot_handler))
        .route("/v1/containers", get(containers_handler))
        .route("/v1/health", get(health_handler))
        .route("/v1/plans", get(plans_handler))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        .with_state(state)
}

/// Reject any request lacking a valid `Authorization: Bearer <token>` header.
async fn auth_middleware(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: Next,
) -> axum::response::Response {
    let presented = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);

    match presented {
        Some(tok) if constant_time_eq(tok.as_bytes(), state.token.as_bytes()) => {
            next.run(request).await
        }
        _ => (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response(),
    }
}

/// Length-independent byte comparison to avoid leaking the token via timing.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn snapshot_handler(State(state): State<AppState>) -> impl IntoResponse {
    let snap = state.metrics.latest().await;
    Json(snap)
}

async fn containers_handler() -> impl IntoResponse {
    // `list_containers` shells out; run it on the blocking pool.
    let containers = tokio::task::spawn_blocking(list_containers)
        .await
        .unwrap_or_default();
    Json(containers)
}

/// Answers from memory: a request never causes a read (`solador_agent::plans`).
/// With nothing turned on the list is empty, which tells a cockpit this agent
/// reports none, where a 404 says it is too old to be asked.
async fn plans_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.plans.report(plans::unix_now()))
}

async fn health_handler(State(state): State<AppState>) -> impl IntoResponse {
    // Report the sampler's liveness, not a static "ok". A dead sampler serves
    // frozen numbers; surfacing `degraded` + the sample age lets the dashboard
    // distinguish a live host from one that's silently stuck.
    let stale = state.metrics.is_stale();
    let status = if stale { "degraded" } else { "ok" };
    let mut body = json!({
        "status": status,
        "hostname": state.hostname,
        "sampleAgeSeconds": state.metrics.sample_age().as_secs(),
        "samplerStale": stale,
    });
    // Present only when this build knows its own version. Written this way
    // rather than as `"version": state.version` inside the literal above,
    // because that would serve an explicit `null` — and a null is a claim
    // ("there is no version") where an absent key is the honest one ("this
    // build could not be asked").
    if let Some(v) = state.version {
        body["version"] = json!(v);
    }
    Json(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{header, Request};
    use tower::ServiceExt; // for `oneshot`

    const TOKEN: &str = "s3cr3t-token";

    fn test_router() -> Router {
        let state = AppState {
            metrics: MetricsState::fresh_for_test(crate::metrics::empty_snapshot()),
            plans: PlansState::default(),
            token: Arc::new(TOKEN.to_string()),
            hostname: "test-host".to_string(),
            version: Some("0.0.0-test"),
        };
        build_router(state)
    }

    /// Issue a GET /v1/health with an optional Authorization header.
    async fn health_status(auth: Option<&str>) -> StatusCode {
        let mut builder = Request::builder().uri("/v1/health");
        if let Some(value) = auth {
            builder = builder.header(header::AUTHORIZATION, value);
        }
        let request = builder.body(Body::empty()).unwrap();
        test_router().oneshot(request).await.unwrap().status()
    }

    #[tokio::test]
    async fn missing_authorization_header_is_401() {
        assert_eq!(health_status(None).await, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn wrong_token_is_401() {
        let got = health_status(Some("Bearer not-the-token")).await;
        assert_eq!(got, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn token_without_bearer_scheme_is_401() {
        // A bare token (no `Bearer ` prefix) must not authenticate.
        let got = health_status(Some(TOKEN)).await;
        assert_eq!(got, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn correct_bearer_token_is_200() {
        let got = health_status(Some(&format!("Bearer {TOKEN}"))).await;
        assert_eq!(got, StatusCode::OK);
    }

    /// GET /v1/plans from an agent with these providers on, with an optional
    /// Authorization header.
    async fn plans_reply(
        enabled: &[subscription::Provider],
        auth: Option<&str>,
    ) -> (StatusCode, serde_json::Value) {
        let state = AppState {
            metrics: MetricsState::fresh_for_test(crate::metrics::empty_snapshot()),
            plans: PlansState::new(enabled),
            token: Arc::new(TOKEN.to_string()),
            hostname: "test-host".to_string(),
            version: None,
        };
        let mut builder = Request::builder().uri("/v1/plans");
        if let Some(value) = auth {
            builder = builder.header(header::AUTHORIZATION, value);
        }
        let request = builder.body(Body::empty()).unwrap();
        let response = build_router(state).oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn plans_needs_the_bearer_token() {
        let on = [subscription::Provider::Claude];
        for auth in [None, Some("Bearer not-the-token"), Some(TOKEN)] {
            let (status, body) = plans_reply(&on, auth).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(body, json!({ "error": "unauthorized" }));
        }
        let (status, body) = plans_reply(&on, Some(&format!("Bearer {TOKEN}"))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({ "plans": [{ "provider": "claude", "intervalSeconds": 900 }] })
        );
    }

    /// Not a 404: that is how an agent too old to be asked answers.
    #[tokio::test]
    async fn plans_is_an_empty_list_when_nothing_is_turned_on() {
        let (status, body) = plans_reply(&[], Some(&format!("Bearer {TOKEN}"))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({ "plans": [] }));
    }

    #[tokio::test]
    async fn health_reports_ok_for_fresh_sampler() {
        let request = Request::builder()
            .uri("/v1/health")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .unwrap();
        let response = test_router().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["status"], "ok");
        assert_eq!(v["samplerStale"], false);
        assert!(v["sampleAgeSeconds"].is_u64());
        assert_eq!(v["version"], "0.0.0-test");
    }

    /// A build that cannot name itself omits `version` — it does not serve
    /// `null`, and it does not serve `agent/Cargo.toml`'s wire-contract number
    /// in its place. `wire::Health` decodes the absence as `None` and the
    /// cockpit renders `—`; a placeholder here would instead be indistinguishable
    /// from a real answer, and `redeploy.sh` would compare against it.
    #[tokio::test]
    async fn health_omits_the_version_key_when_the_build_carries_none() {
        let state = AppState {
            metrics: MetricsState::fresh_for_test(crate::metrics::empty_snapshot()),
            plans: PlansState::default(),
            token: Arc::new(TOKEN.to_string()),
            hostname: "test-host".to_string(),
            version: None,
        };
        let request = Request::builder()
            .uri("/v1/health")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .unwrap();
        let response = build_router(state).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(
            !v.as_object().unwrap().contains_key("version"),
            "an unversioned build must omit the key, not null it: {v}"
        );
        // …and the rest of the payload is unaffected: an agent with no version
        // is still a working agent.
        assert_eq!(v["status"], "ok");
        assert_eq!(v["hostname"], "test-host");
    }

    #[tokio::test]
    async fn health_reports_degraded_when_sampler_is_stale() {
        let state = AppState {
            metrics: MetricsState::fresh_for_test(crate::metrics::empty_snapshot()),
            plans: PlansState::default(),
            token: Arc::new(TOKEN.to_string()),
            hostname: "test-host".to_string(),
            version: Some("0.0.0-test"),
        };
        // Force the sampler stale, as if the background task had died.
        // Derived from the threshold rather than a magic number: one interval
        // past stale is enough to trip it, and it stays correct if the threshold
        // moves. A large fixed age underflows Instant on Windows.
        state.metrics.set_sample_age_for_test(
            crate::metrics::SAMPLE_INTERVAL * (crate::metrics::STALE_INTERVALS + 1),
        );
        let router = build_router(state);

        let request = Request::builder()
            .uri("/v1/health")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .unwrap();
        let response = router.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["status"], "degraded");
        assert_eq!(v["samplerStale"], true);
    }

    /// The served payload carries the sampler's omissions through untouched:
    /// what `/v1/snapshot` puts on the socket is what was measured, with no
    /// re-defaulting between the sampler and `Json` (#183).
    #[tokio::test]
    async fn snapshot_endpoint_serves_unmeasured_fields_as_absent_keys() {
        let request = Request::builder()
            .uri("/v1/snapshot")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .unwrap();
        let response = test_router().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        for (object, key) in [("cpu", "thermalState"), ("memory", "pressure")] {
            assert!(
                !v[object].as_object().unwrap().contains_key(key),
                "{object}.{key} was not measured and must not be served: {v}"
            );
        }
        assert_eq!(v["gpu"], serde_json::json!({}));
        // …while the measured keys around them still arrive.
        assert!(v["cpu"]["totalUsage"].is_number());
        assert!(v["memory"]["usedGB"].is_number());
    }

    #[test]
    fn constant_time_eq_matches_equal_slices() {
        assert!(constant_time_eq(b"abc123", b"abc123"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn constant_time_eq_rejects_differing_content() {
        assert!(!constant_time_eq(b"abc123", b"abc124"));
        assert!(!constant_time_eq(b"abc123", b"xbc123"));
    }

    #[test]
    fn constant_time_eq_rejects_differing_length() {
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(!constant_time_eq(b"abcd", b"abc"));
        assert!(!constant_time_eq(b"", b"x"));
    }
}
