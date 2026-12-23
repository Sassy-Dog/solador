//! The plan limits behind `GET /v1/plans`, end to end short of the router:
//! files in a temp home, the vendors on loopback, and `plans::tick` in between.
//!
//! These tests stand where a dependency ban stood. `scripts/agent-deps-guard.sh`
//! used to fail the build if the agent resolved `crates/subscription` at all;
//! now the agent carries it, and what has to hold instead is here: nothing is
//! opened on a host that did not opt in, and no token, account ID or email
//! reaches a response, a log line or the disk.
//!
//! **No test opens a real sign-in.** Every machine is [`FilesUnder`] a temp
//! directory or a fake, and the one test that starts the real binary gives it a
//! temp `HOME` and turns on Codex only, which has no keychain step.
//!
//! Assertion messages name a case, never an account: even a made-up ID in a
//! failure message is a logged account as far as CodeQL can tell.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde_json::json;
use solador_agent::handoff::{self, HANDOFF_FILE};
use solador_agent::plans::{
    enabled_from, first_read_delay, follow, help, parse_enabled, spawn, tick, Dirs, Executable,
    PlansState, INTERVAL_SECS, SCHEDULE_FILE,
};
use subscription::identity::{fingerprint, Fingerprint};
use subscription::keychain::{KeychainError, KeychainReader, KeychainRefusal};
use subscription::machine::{Clients, FilesUnder, Machine};
use subscription::schedule::{self, Found, Schedule, Schedules};
use subscription::SecretText;
use subscription::{claude, codex, AccessToken, PlanErrorKind, Provider};
use wiremock::{matchers, Mock, MockServer, Request, ResponseTemplate};

const CLAUDE_PATH: &str = "/api/oauth/usage";
const CODEX_PATH: &str = "/backend-api/wham/usage";

// ---- a host ---------------------------------------------------------------

/// A temp home with the agent's config directory in it, and both vendors.
struct Host {
    home: tempfile::TempDir,
    vendors: MockServer,
}

impl Host {
    async fn new() -> Self {
        Host {
            home: tempfile::tempdir().unwrap(),
            vendors: MockServer::start().await,
        }
    }

    fn path(&self) -> &Path {
        self.home.path()
    }

    fn files(&self) -> Arc<FilesUnder> {
        Arc::new(FilesUnder(self.path().to_path_buf()))
    }

    fn clients(&self) -> Clients {
        clients_at(&self.vendors.uri())
    }

    fn dirs(&self) -> Dirs {
        Dirs {
            schedule: self.path().join("config").join(SCHEDULE_FILE),
            status_line: Some(self.path().join("statusline")),
        }
    }

    fn schedule_text(&self) -> String {
        std::fs::read_to_string(self.dirs().schedule).unwrap_or_default()
    }

    /// Both vendors answer `reply` from now on, with the request count reset.
    async fn answers(&self, reply: ResponseTemplate) {
        self.vendors.reset().await;
        Mock::given(matchers::any())
            .respond_with(reply)
            .mount(&self.vendors)
            .await;
    }

    async fn requests(&self) -> usize {
        self.vendors.received_requests().await.unwrap().len()
    }

    async fn tick(&self, state: &PlansState, now: u64) {
        tick(state, &self.files(), &self.clients(), &self.dirs(), now).await;
    }

    fn claude_signed_in_as(&self, account: &str) {
        write(
            &claude::credentials_file(self.path()),
            &json!({ "claudeAiOauth": { "accessToken": "tok" } }).to_string(),
        );
        write(&claude::profile_file(self.path()), &profile(account));
    }

    fn status_line_written_at(&self, at: u64) {
        write(
            &self
                .path()
                .join("statusline")
                .join("claude-statusline.json"),
            &json!({
                "written_at": at,
                "rate_limits": {
                    "five_hour": { "used_percentage": 23.5, "resets_at": at + 600 },
                    "seven_day": { "used_percentage": 41.2, "resets_at": at + 90_000 },
                },
            })
            .to_string(),
        );
    }
}

fn clients_at(base: &str) -> Clients {
    Clients {
        claude: claude::Client::with_base_url(base),
        codex: codex::Client::with_base_url(base),
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn profile(account: &str) -> String {
    json!({ "oauthAccount": {
        "planDisplayName": "Ultra",
        "accountUuid": account,
        "organizationUuid": "org-1",
    } })
    .to_string()
}

fn fp(account: &str) -> Fingerprint {
    fingerprint(Provider::Claude, [account, "org-1"]).unwrap()
}

fn claude_usage() -> serde_json::Value {
    json!({
        "five_hour": { "utilization": 42.0, "resets_at": "2026-10-24T17:00:00+00:00" },
        "seven_day": { "utilization": 31.5, "resets_at": "2026-10-29T09:00:00+00:00" },
    })
}

fn ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(claude_usage())
}

fn throttled(secs: u64) -> ResponseTemplate {
    ResponseTemplate::new(429).insert_header("Retry-After", secs.to_string())
}

fn only(state: &PlansState, now: u64) -> wire::PlanReport {
    let mut plans = state.report(now).plans;
    assert_eq!(plans.len(), 1, "one provider is on");
    plans.remove(0)
}

/// Any question is a test failure.
struct PanickingMachine;

impl Machine for PanickingMachine {
    fn claude_token(&self, _: &KeychainRefusal) -> Result<AccessToken, PlanErrorKind> {
        panic!("a sign-in was opened")
    }
    fn claude_profile(&self) -> Option<claude::Profile> {
        panic!("a profile was opened")
    }
    fn codex_login(&self) -> Result<codex::Login, PlanErrorKind> {
        panic!("a sign-in was opened")
    }
    fn codex_fingerprint(&self) -> Option<Fingerprint> {
        panic!("a sign-in was opened")
    }
}

/// The files of a home, behind a keychain that refuses and counts.
struct Refusing {
    files: FilesUnder,
    asked: AtomicUsize,
}

impl Refusing {
    fn over(home: &Path) -> Arc<Self> {
        Arc::new(Refusing {
            files: FilesUnder(home.to_path_buf()),
            asked: AtomicUsize::new(0),
        })
    }
}

impl Machine for Refusing {
    fn claude_token(&self, _: &KeychainRefusal) -> Result<AccessToken, PlanErrorKind> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Err(PlanErrorKind::KeychainRefused)
    }
    fn claude_profile(&self) -> Option<claude::Profile> {
        self.files.claude_profile()
    }
    fn codex_login(&self) -> Result<codex::Login, PlanErrorKind> {
        self.files.codex_login()
    }
    fn codex_fingerprint(&self) -> Option<Fingerprint> {
        self.files.codex_fingerprint()
    }
}

// ---- captured logs --------------------------------------------------------

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }

    fn subscriber(&self) -> impl tracing::Subscriber + Send + Sync {
        let writer = self.clone();
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish()
    }

    /// What this thread logs until the guard goes. The agent logs from its own
    /// tasks, and a `#[tokio::test]` runs those on the test's thread.
    fn here() -> (Self, tracing::subscriber::DefaultGuard) {
        let captured = Captured::default();
        let guard = tracing::subscriber::set_default(captured.subscriber());
        (captured, guard)
    }
}

impl io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// ---- the opt-in -----------------------------------------------------------

#[test]
fn the_opt_in_is_a_list_and_unknown_words_are_named() {
    assert_eq!(parse_enabled(None), (vec![], vec![]));
    assert_eq!(parse_enabled(Some("")), (vec![], vec![]));
    assert_eq!(parse_enabled(Some(" , ,")), (vec![], vec![]));
    assert_eq!(
        parse_enabled(Some(" Codex, claude,claude ")),
        (vec![Provider::Claude, Provider::Codex], vec![])
    );
    assert_eq!(
        parse_enabled(Some("claude,antigravity")),
        (vec![Provider::Claude], vec!["antigravity".into()])
    );
    assert_eq!(
        parse_enabled(Some("1,true,claude codex")),
        (
            vec![],
            vec!["1".into(), "true".into(), "claude codex".into()]
        )
    );
}

#[test]
fn startup_says_what_is_on_in_one_line_and_nothing_when_nothing_is() {
    let (logs, _guard) = Captured::here();
    assert!(enabled_from(None).is_empty());
    assert!(enabled_from(Some("")).is_empty());
    assert_eq!(logs.text(), "");
    assert_eq!(
        enabled_from(Some("codex,claude")),
        [Provider::Claude, Provider::Codex]
    );
    let text = logs.text();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(text.contains("claude, codex"), "{text}");
}

#[test]
fn an_unknown_word_is_logged_short_and_without_control_characters() {
    let (logs, _guard) = Captured::here();
    let long = format!("a\u{1b}[2J\nb{}", "x".repeat(100));
    assert!(enabled_from(Some(&long)).is_empty());
    let text = logs.text();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(
        text.contains(&format!("'a[2Jb{}'", "x".repeat(27))),
        "{text}"
    );
    assert!(!text.contains('\u{1b}'), "{text:?}");
}

#[tokio::test]
async fn with_nothing_enabled_no_sign_in_is_ever_opened() {
    let host = Host::new().await;
    // A status line, and whatever is where the schedule goes, are not opened by a
    // pass either. Removing the schedule is `spawn`'s, once.
    write(&host.dirs().schedule, "left alone");
    host.status_line_written_at(900);
    let (logs, _guard) = Captured::here();
    let state = PlansState::new(&[]);
    tick(
        &state,
        &Arc::new(PanickingMachine),
        &host.clients(),
        &host.dirs(),
        1_000,
    )
    .await;
    assert_eq!(state.report(1_000), wire::Plans { plans: vec![] });
    assert_eq!(host.schedule_text(), "left alone");
    assert_eq!(host.requests().await, 0);
    // Opening that schedule would say it could not be read.
    assert!(!logs.text().contains("plan usage"), "{}", logs.text());
}

/// Not a `#[tokio::test]` on purpose: starting a task outside a runtime panics,
/// so this passes only while nothing is started.
#[test]
fn with_nothing_enabled_no_task_is_started() {
    let dirs = Dirs {
        schedule: PathBuf::new(),
        status_line: None,
    };
    assert_eq!(spawn(vec![], dirs).report(1_000).plans, []);
}

#[tokio::test]
async fn antigravity_is_never_read_or_reported() {
    let host = Host::new().await;
    let state = PlansState::new(&[Provider::Antigravity]);
    tick(
        &state,
        &Arc::new(PanickingMachine),
        &host.clients(),
        &host.dirs(),
        1_000,
    )
    .await;
    assert_eq!(state.report(1_000).plans, []);
}

/// One provider's opt-in is not the other's.
#[tokio::test]
async fn only_the_named_provider_is_opened() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.status_line_written_at(1_000);
    host.answers(ok()).await;
    let state = PlansState::new(&[Provider::Codex]);
    host.tick(&state, 1_000).await;
    let plan = only(&state, 1_000);
    assert_eq!(plan.provider, "codex");
    assert_eq!(plan.error.as_deref(), Some("not-signed-in"));
    assert!(plan.status_line.is_none(), "the status line is Claude's");
    assert_eq!(host.requests().await, 0);
}

// ---- the schedule ---------------------------------------------------------

#[tokio::test]
async fn it_reads_every_900_seconds_and_a_request_never_triggers_a_read() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.answers(ok()).await;
    let state = PlansState::new(&[Provider::Claude]);
    assert!(only(&state, 900).reading.is_none());
    assert_eq!(host.requests().await, 0, "a report is not a read");

    host.tick(&state, 1_000).await;
    assert_eq!(host.requests().await, 1);
    for now in [1_000, 1_899, 1_900, 50_000] {
        let plan = only(&state, now);
        assert_eq!(plan.interval_seconds, INTERVAL_SECS);
        assert_eq!(plan.error, None);
        let reading = plan.reading.expect("a reading");
        assert_eq!(reading.age_seconds, now - 1_000);
        assert_eq!(reading.plan.as_deref(), Some("Ultra"));
        assert_eq!(reading.windows.len(), 2);
    }
    assert_eq!(host.requests().await, 1, "a report is not a read");

    host.tick(&state, 1_899).await;
    assert_eq!(host.requests().await, 1, "not due yet");
    host.tick(&state, 1_900).await;
    assert_eq!(host.requests().await, 2);
    assert_eq!(only(&state, 1_900).reading.unwrap().age_seconds, 0);
}

#[tokio::test]
async fn a_429_waits_and_the_wait_survives_a_restart() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.answers(throttled(7_200)).await;
    let state = PlansState::new(&[Provider::Claude]);
    host.tick(&state, 1_000).await;
    assert_eq!(only(&state, 1_000).error.as_deref(), Some("rate-limited"));
    host.tick(&state, 1_000 + INTERVAL_SECS).await;
    assert_eq!(host.requests().await, 1, "the wait is the service's");

    host.answers(ok()).await;
    let restarted = PlansState::new(&[Provider::Claude]);
    host.tick(&restarted, 1_060 + INTERVAL_SECS).await;
    host.tick(&restarted, 1_000 + 7_199).await;
    assert_eq!(host.requests().await, 0, "a restart is not a way round it");
    let plan = only(&restarted, 1_000 + 7_199);
    assert_eq!(plan.error.as_deref(), Some("rate-limited"));
    assert_eq!(plan.fingerprint, Some(fp("acct-1").to_hex()));

    host.tick(&restarted, 1_000 + 7_200).await;
    assert_eq!(host.requests().await, 1);
    assert_eq!(only(&restarted, 8_200).error, None);
}

/// Nothing but a 429 is owed across a restart: readings are not saved, so an
/// agent that owes no wait reads at once.
#[tokio::test]
async fn a_restart_without_a_wait_reads_at_once() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.answers(ok()).await;
    host.tick(&PlansState::new(&[Provider::Claude]), 1_000)
        .await;
    let restarted = PlansState::new(&[Provider::Claude]);
    host.tick(&restarted, 1_010).await;
    assert_eq!(host.requests().await, 2);
}

#[tokio::test]
async fn a_failed_read_keeps_the_last_reading_at_its_true_age() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.answers(ok()).await;
    let state = PlansState::new(&[Provider::Claude]);
    host.tick(&state, 1_000).await;
    host.answers(ResponseTemplate::new(503)).await;
    host.tick(&state, 1_900).await;
    let plan = only(&state, 1_960);
    assert_eq!(plan.error.as_deref(), Some("http-status 503"));
    assert_eq!(plan.reading.expect("kept").age_seconds, 960);
    host.answers(ok()).await;
    host.tick(&state, 2_800).await;
    assert_eq!(only(&state, 2_800).error, None, "a success clears it");
}

/// The agent read while its clock was a day fast, and the clock was then put
/// right. Sent as 0 seconds old, that reading would look new to a cockpit every
/// minute for a day while nobody read the plan. Negative controls: send a future
/// reading as age 0 and the first report has one; let the gate wait for the old
/// time and no second request is made.
#[tokio::test]
async fn a_clock_set_back_sends_no_frozen_reading_and_reads_again_once() {
    const FAST: u64 = 100_000 + 86_400;
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.status_line_written_at(FAST);
    host.answers(ok()).await;
    let state = PlansState::new(&[Provider::Claude]);
    host.tick(&state, FAST).await;
    let plan = only(&state, FAST);
    assert_eq!(plan.reading.expect("read").age_seconds, 0);
    assert!(plan.status_line.is_some());

    let plan = only(&state, 100_000);
    assert!(plan.reading.is_none(), "its age is not known");
    assert!(plan.status_line.is_none(), "nor the status line's");
    assert!(plan.fingerprint.is_some());

    host.tick(&state, 100_060).await;
    assert_eq!(host.requests().await, 2, "read again on the next look");
    assert_eq!(only(&state, 100_100).reading.expect("read").age_seconds, 40);
    for later in [120, 180, 60 + INTERVAL_SECS - 1] {
        host.tick(&state, 100_000 + later).await;
    }
    assert_eq!(host.requests().await, 2, "once, then the cadence");
    host.tick(&state, 100_060 + INTERVAL_SECS).await;
    assert_eq!(host.requests().await, 3);
}

/// A 429 told to a clock a year fast is not waited out for a year, and while its
/// wait does run no old reading is sent as new.
#[tokio::test]
async fn a_429_before_the_clock_was_set_back_neither_freezes_nor_lasts() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    for (ahead, requests) in [(3_600, 0), (365 * 86_400, 1)] {
        let fast = 100_000 + ahead;
        host.answers(ok()).await;
        let state = PlansState::new(&[Provider::Claude]);
        host.tick(&state, fast).await;
        host.answers(throttled(7_200)).await;
        host.tick(&state, fast + INTERVAL_SECS).await;
        host.answers(ok()).await;
        let plan = only(&state, 100_000);
        assert!(plan.reading.is_none(), "{ahead}: sent as new");
        assert_eq!(plan.error.as_deref(), Some("rate-limited"));
        host.tick(&state, 100_000).await;
        assert_eq!(host.requests().await, requests, "{ahead}");
        std::fs::remove_file(host.dirs().schedule).unwrap();
    }
}

/// The agent's config directory can be missing, read-only or (here) not a
/// directory at all. The reads go on, and the log says so once.
#[tokio::test]
async fn a_schedule_that_cannot_be_saved_stops_nothing_and_is_logged_once() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.answers(ok()).await;
    write(&host.path().join("not-a-directory"), "");
    let state = PlansState::new(&[Provider::Claude]);
    let (logs, _guard) = Captured::here();
    let in_a_file = host.path().join("not-a-directory").join(SCHEDULE_FILE);
    for (schedule, passes) in [
        (in_a_file, vec![1_000, 1_060, 1_900, 2_800]),
        (PathBuf::new(), vec![2_860, 2_920]),
    ] {
        let dirs = Dirs {
            schedule,
            status_line: None,
        };
        for now in passes {
            tick(&state, &host.files(), &host.clients(), &dirs, now).await;
        }
    }
    assert_eq!(host.requests().await, 3);
    assert_eq!(only(&state, 2_800).error, None);
    let text = logs.text();
    assert_eq!(text.matches("could not save").count(), 1, "{text}");
}

// ---- whose figures --------------------------------------------------------

#[tokio::test]
async fn a_switched_account_takes_its_old_figures_with_it() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.answers(ok()).await;
    let state = PlansState::new(&[Provider::Claude]);
    host.tick(&state, 1_000).await;
    assert!(only(&state, 1_000).reading.is_some());

    host.claude_signed_in_as("acct-2");
    host.answers(ResponseTemplate::new(503)).await;
    host.tick(&state, 1_060).await;
    let plan = &state.report(1_120).plans[0];
    assert_eq!(
        plan.fingerprint.as_deref(),
        Some(fp("acct-2").to_hex().as_str())
    );
    assert!(plan.reading.is_none());
    assert_eq!(plan.error.as_deref(), Some("http-status 503"));
}

/// The profile changes while the request is out, so nobody can say whose the
/// figures are.
#[tokio::test]
async fn a_switch_during_the_read_discards_the_reading() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    let file = claude::profile_file(host.path());
    Mock::given(matchers::path(CLAUDE_PATH))
        .respond_with(move |_: &Request| {
            std::fs::write(&file, profile("acct-2")).unwrap();
            ok()
        })
        .mount(&host.vendors)
        .await;
    let state = PlansState::new(&[Provider::Claude]);
    host.tick(&state, 1_000).await;
    let plan = only(&state, 1_000);
    assert!(plan.reading.is_none());
    assert_eq!(plan.error.as_deref(), Some("account-changed"));
    // The next look sees who it is now, and reads for them.
    host.tick(&state, 1_060).await;
    let plan = only(&state, 1_060);
    assert_eq!(plan.fingerprint, Some(fp("acct-2").to_hex()));
    assert!(plan.reading.is_some());
    assert_eq!(plan.error, None);
}

#[tokio::test]
async fn a_status_line_written_before_this_account_was_seen_is_not_sent() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.answers(ok()).await;
    host.status_line_written_at(999);
    let state = PlansState::new(&[Provider::Claude]);
    host.tick(&state, 1_000).await;
    assert!(only(&state, 1_000).status_line.is_none());

    host.status_line_written_at(1_030);
    assert!(
        only(&state, 1_050).status_line.is_none(),
        "the file is read on the tick, not on the request"
    );
    host.tick(&state, 1_060).await;
    let line = only(&state, 1_090).status_line.expect("acct-1's own");
    assert_eq!(line.age_seconds, 60);
    assert_eq!(line.windows.len(), 2);
    assert_eq!(line.plan, None);
    // A window that has reset since the tick is gone without another one.
    assert_eq!(only(&state, 1_700).status_line.unwrap().windows.len(), 1);

    // When the account was first seen outlives a restart, so the same file
    // still counts.
    let restarted = PlansState::new(&[Provider::Claude]);
    host.tick(&restarted, 1_120).await;
    assert!(only(&restarted, 1_120).status_line.is_some());

    host.claude_signed_in_as("acct-2");
    host.tick(&restarted, 1_180).await;
    assert!(
        only(&restarted, 1_180).status_line.is_none(),
        "it may be the previous account's"
    );
}

/// A line dated after the look may be the next account's, so it waits a tick and
/// the one held is still sent. One from before the look is sent on it.
#[tokio::test]
async fn a_status_line_dated_after_the_look_waits_for_the_next_one() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.answers(ok()).await;
    let state = PlansState::new(&[Provider::Claude]);
    host.status_line_written_at(1_000);
    let age = |now: u64| only(&state, now).status_line.map(|line| line.age_seconds);
    for (look, written, age_then) in [
        (1_000, 1_000, Some(0)),
        (1_060, 1_045, Some(15)),
        (1_120, 1_121, Some(75)),
        (1_180, 1_121, Some(59)),
    ] {
        host.status_line_written_at(written);
        host.tick(&state, look).await;
        assert_eq!(age(look), age_then, "the look at {look}");
    }

    // acct-2 signs in and writes between two looks: neither account's.
    host.claude_signed_in_as("acct-2");
    host.status_line_written_at(1_200);
    host.tick(&state, 1_240).await;
    assert_eq!(age(1_240), None);
    host.status_line_written_at(1_250);
    host.tick(&state, 1_300).await;
    assert_eq!(age(1_300), Some(50));
}

/// Whoever it names is replaced right after the first look, and the next account
/// writes a status line at once.
struct SwitchesAfterTheLook {
    home: PathBuf,
    switch: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Machine for SwitchesAfterTheLook {
    fn claude_token(&self, _: &KeychainRefusal) -> Result<AccessToken, PlanErrorKind> {
        FilesUnder(self.home.clone()).claude_token(&KeychainRefusal::default())
    }
    fn claude_profile(&self) -> Option<claude::Profile> {
        let seen = FilesUnder(self.home.clone()).claude_profile();
        if let Some(switch) = self.switch.lock().unwrap().take() {
            switch();
        }
        seen
    }
    fn codex_login(&self) -> Result<codex::Login, PlanErrorKind> {
        panic!("Codex is off")
    }
    fn codex_fingerprint(&self) -> Option<Fingerprint> {
        panic!("Codex is off")
    }
}

/// Negative control: look at the account before the status line and the new
/// account's figures are sent under the old one's fingerprint.
#[tokio::test]
async fn a_status_line_written_after_a_switch_is_not_sent_as_the_old_accounts() {
    let host = Arc::new(Host::new().await);
    host.claude_signed_in_as("acct-1");
    host.answers(ok()).await;
    let machine = Arc::new(SwitchesAfterTheLook {
        home: host.path().to_path_buf(),
        switch: Mutex::new(Some(Box::new({
            let host = Arc::clone(&host);
            move || {
                host.claude_signed_in_as("acct-2");
                host.status_line_written_at(1_000);
            }
        }))),
    });
    let state = PlansState::new(&[Provider::Claude]);
    tick(&state, &machine, &host.clients(), &host.dirs(), 1_000).await;
    let plan = only(&state, 1_000);
    assert_eq!(plan.fingerprint, Some(fp("acct-1").to_hex()));
    assert!(plan.status_line.is_none());
    assert!(plan.reading.is_none());
}

/// The schedule file forgets a provider that was turned off, account and all.
#[tokio::test]
async fn a_provider_turned_off_leaves_the_schedule_file() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.answers(ok()).await;
    host.tick(&PlansState::new(&[Provider::Claude]), 1_000)
        .await;
    let print = fp("acct-1").to_hex();
    assert!(host.schedule_text().contains(&print));
    host.tick(&PlansState::new(&[Provider::Codex]), 1_060).await;
    assert!(!host.schedule_text().contains(&print));
}

/// The files of a home, noting whether `schedule` still named `print` when the
/// first question came.
struct Watching {
    files: FilesUnder,
    schedule: PathBuf,
    print: String,
    still_there: Mutex<Option<bool>>,
}

impl Watching {
    fn look(&self) {
        let text = std::fs::read_to_string(&self.schedule).unwrap();
        let mut still_there = self.still_there.lock().unwrap();
        still_there.get_or_insert(text.contains(&self.print));
    }
}

impl Machine for Watching {
    fn claude_token(&self, _: &KeychainRefusal) -> Result<AccessToken, PlanErrorKind> {
        self.look();
        self.files.claude_token(&KeychainRefusal::default())
    }
    fn claude_profile(&self) -> Option<claude::Profile> {
        self.look();
        self.files.claude_profile()
    }
    fn codex_login(&self) -> Result<codex::Login, PlanErrorKind> {
        panic!("Codex is off")
    }
    fn codex_fingerprint(&self) -> Option<Fingerprint> {
        panic!("Codex is off")
    }
}

/// A saved wait until 9 000, for an account first seen at 500.
fn saved_wait(identity: Fingerprint) -> Schedule {
    Schedule {
        last_attempt: Some(900),
        rate_limited: 1,
        not_before: Some(9_000),
        last_was_rate_limited: true,
        identity: Some(identity),
        identity_since: Some(500),
    }
}

/// A read can take minutes (a keychain prompt nobody answers), and a restart
/// inside it must not find the other provider's account again.
#[tokio::test]
async fn one_provider_on_forgets_the_other_before_it_asks_anything_and_keeps_its_own() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.answers(ok()).await;
    let codex = fingerprint(Provider::Codex, ["acct-9", "user-9"]).unwrap();
    let mut saved = Schedules::default();
    saved.set(Provider::Claude, saved_wait(fp("acct-1")));
    saved.set(Provider::Codex, saved_wait(codex));
    let path = host.dirs().schedule;
    schedule::save_file(&path, &saved).unwrap();

    let machine = Arc::new(Watching {
        files: FilesUnder(host.path().to_path_buf()),
        schedule: path.clone(),
        print: codex.to_hex(),
        still_there: Mutex::new(None),
    });
    let state = PlansState::new(&[Provider::Claude]);
    tick(&state, &machine, &host.clients(), &host.dirs(), 1_000).await;
    let still_there = *machine.still_there.lock().unwrap();
    assert_eq!(still_there, Some(false), "gone before the first question");

    let (kept, found) = schedule::load_file(&path);
    assert_eq!(found, Found::Usable);
    assert!(kept.get(Provider::Codex) == Schedule::default());
    let claude = kept.get(Provider::Claude);
    assert!(claude.identity == Some(fp("acct-1")), "the account is kept");
    assert_eq!(claude.identity_since, Some(500));
    assert_eq!(claude.not_before, Some(9_000));
    assert_eq!(host.requests().await, 0, "and so is its wait");
}

/// Off, then on again. Who was signed in may have changed twice in between, so
/// neither the account nor its wait comes back: the status line written while
/// plan limits were off is nobody's, and the first read is made at once.
///
/// Not a `#[tokio::test]`, so `spawn` is called with no runtime to start a task on.
#[test]
fn turned_off_and_on_again_restores_neither_the_account_nor_its_wait() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let host = runtime.block_on(Host::new());
    host.claude_signed_in_as("acct-1");
    runtime.block_on(async {
        host.answers(throttled(7_200)).await;
        host.tick(&PlansState::new(&[Provider::Claude]), 1_000)
            .await;
    });
    // Control: both are in the file, and would come back.
    let saved = schedule::load_file(&host.dirs().schedule).0;
    let saved = saved.get(Provider::Claude);
    assert!(saved.identity.is_some() && saved.not_before > Some(8_000));

    assert_eq!(spawn(vec![], host.dirs()).report(1_030).plans, []);

    host.status_line_written_at(1_030);
    runtime.block_on(async {
        host.answers(ok()).await;
        let state = PlansState::new(&[Provider::Claude]);
        host.tick(&state, 1_060).await;
        assert_eq!(host.requests().await, 1, "no wait is owed");
        let plan = only(&state, 1_060);
        assert_eq!(plan.error, None);
        assert!(plan.status_line.is_none(), "whose it was is not known");
    });
}

#[test]
fn nothing_enabled_removes_the_schedule_and_leaves_its_neighbours() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config");
    let dirs = || Dirs {
        schedule: config.join(SCHEDULE_FILE),
        status_line: Some(home.path().join("statusline")),
    };
    let (logs, _guard) = Captured::here();
    // No directory, then no file: normal, and nothing is made.
    let _ = spawn(vec![], dirs());
    assert!(!config.exists());
    write(&config.join("solador-agent.env"), "kept");
    write(&config.join("plan-schedule.json"), "kept");
    write(
        &home.path().join("statusline/claude-statusline.json"),
        "kept",
    );
    let _ = spawn(vec![], dirs());

    schedule::save_file(&dirs().schedule, &Schedules::default()).unwrap();
    // Antigravity is never read here, so naming it alone is nothing enabled.
    let _ = spawn(vec![Provider::Antigravity], dirs());
    let mut left: Vec<_> = std::fs::read_dir(&config)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["plan-schedule.json", "solador-agent.env"]);
    assert!(home
        .path()
        .join("statusline/claude-statusline.json")
        .exists());
    assert_eq!(logs.text(), "", "none of this is worth a line");
}

#[cfg(unix)]
#[test]
fn a_schedule_that_is_a_link_loses_the_link_and_not_its_target() {
    let home = tempfile::tempdir().unwrap();
    let target = home.path().join("elsewhere.json");
    write(&target, "kept");
    let schedule = home.path().join(SCHEDULE_FILE);
    std::os::unix::fs::symlink(&target, &schedule).unwrap();
    let dirs = Dirs {
        schedule: schedule.clone(),
        status_line: None,
    };
    let _ = spawn(vec![], dirs);
    assert!(std::fs::symlink_metadata(&schedule).is_err());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept");
}

/// A directory, which no unlink takes, stands in for one that may not be changed.
#[test]
fn a_schedule_that_cannot_be_removed_is_logged_once_and_stops_nothing() {
    let home = tempfile::tempdir().unwrap();
    let schedule = home.path().join(SCHEDULE_FILE);
    write(&schedule.join("inside"), "kept");
    let (logs, _guard) = Captured::here();
    let dirs = Dirs {
        schedule: schedule.clone(),
        status_line: None,
    };
    assert_eq!(spawn(vec![], dirs).report(1_000).plans, []);
    assert!(schedule.join("inside").exists());
    let text = logs.text();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(text.contains("could not remove"), "{text}");
}

#[tokio::test]
async fn a_refused_keychain_is_not_asked_again() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    let machine = Refusing::over(host.path());
    let state = PlansState::new(&[Provider::Claude]);
    for now in [1_000, 1_060, 1_900, 100_000] {
        tick(&state, &machine, &host.clients(), &host.dirs(), now).await;
    }
    // A new account is not a new answer to the prompt.
    host.claude_signed_in_as("acct-2");
    for now in [100_060, 200_000] {
        tick(&state, &machine, &host.clients(), &host.dirs(), now).await;
    }
    assert_eq!(machine.asked.load(Ordering::SeqCst), 1);
    let plan = only(&state, 200_000);
    assert_eq!(plan.error.as_deref(), Some("keychain-refused"));
    assert_eq!(plan.fingerprint, Some(fp("acct-2").to_hex()));

    let restarted = PlansState::new(&[Provider::Claude]);
    tick(&restarted, &machine, &host.clients(), &host.dirs(), 200_060).await;
    assert_eq!(
        machine.asked.load(Ordering::SeqCst),
        2,
        "a restart asks once more"
    );
}

/// A home whose file holds a sign-in, behind a keychain that refuses and counts.
struct RefusingBesideAFile {
    files: FilesUnder,
    asked: AtomicUsize,
}

struct Refuses<'a>(&'a AtomicUsize);

impl KeychainReader for Refuses<'_> {
    fn generic_password(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<Option<SecretText>, KeychainError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(KeychainError::TimedOut)
    }
}

impl Machine for RefusingBesideAFile {
    fn claude_token(&self, refusal: &KeychainRefusal) -> Result<AccessToken, PlanErrorKind> {
        claude::read_token_remembering(
            Some((&Refuses(&self.asked), "me")),
            Some(&claude::credentials_file(&self.files.0)),
            refusal,
        )
    }
    fn claude_profile(&self) -> Option<claude::Profile> {
        self.files.claude_profile()
    }
    fn codex_login(&self) -> Result<codex::Login, PlanErrorKind> {
        self.files.codex_login()
    }
    fn codex_fingerprint(&self) -> Option<Fingerprint> {
        self.files.codex_fingerprint()
    }
}

/// With a sign-in in the file too, the figures are served with no error and the
/// keychain is asked once (#953). Negative control: hand each read a new
/// `KeychainRefusal` and it is asked at every one.
#[tokio::test]
async fn a_refused_keychain_beside_a_sign_in_in_the_file_is_asked_once() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.answers(ok()).await;
    let machine = Arc::new(RefusingBesideAFile {
        files: FilesUnder(host.path().to_path_buf()),
        asked: AtomicUsize::new(0),
    });
    let state = PlansState::new(&[Provider::Claude]);
    for now in [1_000, 1_900, 2_800] {
        tick(&state, &machine, &host.clients(), &host.dirs(), now).await;
    }
    assert_eq!(host.requests().await, 3);
    assert_eq!(machine.asked.load(Ordering::SeqCst), 1);
    let plan = only(&state, 2_800);
    assert_eq!(plan.error, None);
    assert!(plan.reading.is_some());
}

/// A reader that panics is an unreadable sign-in, and the report still answers.
#[tokio::test]
async fn a_reader_that_panics_does_not_take_the_report_with_it() {
    let host = Host::new().await;
    let state = PlansState::new(&[Provider::Claude, Provider::Codex]);
    let machine = Arc::new(PanickingMachine);
    tick(&state, &machine, &host.clients(), &host.dirs(), 1_000).await;
    let plans = state.report(1_000).plans;
    assert_eq!(plans.len(), 2);
    for plan in plans {
        assert_eq!(plan.error.as_deref(), Some("credential-unreadable"));
    }
}

// ---- nothing leaks --------------------------------------------------------

const TOKEN: &str = "MARKED-access-token";
const REFRESH: &str = "MARKED-refresh-token";
const ACCOUNT: &str = "MARKED-account-id";
const ORG: &str = "MARKED-organization-id";
const USER: &str = "MARKED-user-id";
const EMAIL: &str = "MARKED-email@example.com";

/// The payload of the marked id_token, which carries the email and user ID.
fn id_token_payload() -> String {
    URL_SAFE_NO_PAD.encode(
        json!({
            "email": EMAIL,
            "https://api.openai.com/auth": { "chatgpt_user_id": USER },
        })
        .to_string(),
    )
}

/// Whether `text` holds any marked value, plain or as the id_token encodes it.
fn leaks(text: &str) -> bool {
    text.contains("MARKED") || text.contains(&id_token_payload())
}

/// A reply body with everything a vendor could echo back.
fn echo() -> serde_json::Value {
    json!({
        "email": EMAIL, "account": ACCOUNT, "organization": ORG, "user": USER, "token": TOKEN,
        "error": { "message": format!("{EMAIL} {ACCOUNT} {TOKEN}") },
    })
}

fn echoing(status: u16) -> ResponseTemplate {
    ResponseTemplate::new(status)
        .insert_header("X-Account", ACCOUNT)
        .set_body_json(echo())
}

/// How a case's sign-in is saved.
#[derive(Clone, Copy)]
enum Saved {
    Good,
    Missing,
    /// A login that is not a subscription's.
    ApiKey,
    Malformed,
}

fn save_marked(home: &Path, saved: Saved) {
    write(
        &claude::profile_file(home),
        &json!({
            "primaryApiKey": TOKEN,
            "oauthAccount": {
                "planDisplayName": "Ultra", "accountUuid": ACCOUNT, "organizationUuid": ORG,
                "emailAddress": EMAIL,
            },
        })
        .to_string(),
    );
    let claude_file = claude::credentials_file(home);
    let codex_file = codex::auth_file(None, Some(home)).unwrap();
    match saved {
        Saved::Good => {
            write(
                &claude_file,
                &json!({ "claudeAiOauth": { "accessToken": TOKEN, "refreshToken": REFRESH } })
                    .to_string(),
            );
            write(
                &codex_file,
                &json!({ "tokens": {
                    "access_token": TOKEN, "refresh_token": REFRESH, "account_id": ACCOUNT,
                    "id_token": format!("MARKED-header.{}.MARKED-signature", id_token_payload()),
                } })
                .to_string(),
            );
        }
        Saved::Missing => {}
        Saved::ApiKey => {
            write(&claude_file, &json!({ "apiKey": TOKEN }).to_string());
            write(
                &codex_file,
                &json!({ "OPENAI_API_KEY": TOKEN, "tokens": null }).to_string(),
            );
        }
        Saved::Malformed => {
            for file in [&claude_file, &codex_file] {
                write(file, &format!("{{\"tokens\": \"{TOKEN} {EMAIL}"));
            }
        }
    }
}

/// One tick over marked files. Returns each report's error word once nothing
/// marked was found in the response or on disk.
async fn marked_pass<M: Machine>(
    case: &str,
    machine: &Arc<M>,
    clients: &Clients,
    dirs: &Dirs,
) -> Vec<Option<String>> {
    let state = PlansState::new(&[Provider::Claude, Provider::Codex]);
    tick(&state, machine, clients, dirs, 1_000).await;
    let plans = state.report(1_000);
    let response = serde_json::to_string(&plans).unwrap();
    assert!(!leaks(&response), "{case}: marked data in the response");
    let disk = std::fs::read_to_string(&dirs.schedule).unwrap();
    assert!(!leaks(&disk), "{case}: marked data in the schedule file");
    plans.plans.into_iter().map(|plan| plan.error).collect()
}

/// Every way a read can end, over files and replies full of marked values: none
/// is in the response, in the schedule file, or in what is logged at trace level,
/// through `tracing` or through `log`. The vendors here are on plain HTTP, so
/// what a TLS connection would log is not covered.
///
/// Negative control: give the client in `crates/subscription/src/http.rs`
/// `.connection_verbose(true)`, which logs raw requests through `log`, and the
/// last assertion fails.
#[tokio::test]
async fn no_response_or_log_line_holds_a_token_id_or_email() {
    // Process-wide, so the blocking pool's threads count too, and with `init`, as
    // `init_tracing` in `main.rs` does it: that also takes what is logged through
    // `log`, which is how reqwest logs.
    let logs = Captured::default();
    tracing_subscriber::util::SubscriberInitExt::init(logs.subscriber());
    std::thread::spawn(|| tracing::trace!("the capture reaches other threads"))
        .join()
        .unwrap();
    assert!(logs.text().contains("reaches other threads"));
    log::trace!("the capture takes log records");
    assert!(logs.text().contains("takes log records"));
    assert!(leaks(&format!("x{EMAIL}x")) && leaks(&id_token_payload()));

    // Success, with the same marked values beside the figures.
    let host = Host::new().await;
    save_marked(host.path(), Saved::Good);
    let mut claude_reply = claude_usage();
    claude_reply["account"] = echo();
    let mut codex_reply = echo();
    codex_reply["plan_type"] = json!("plus");
    codex_reply["rate_limit"] =
        json!({ "primary_window": { "used_percent": 18, "limit_window_seconds": 18000 } });
    for (path, body) in [(CLAUDE_PATH, claude_reply), (CODEX_PATH, codex_reply)] {
        Mock::given(matchers::path(path))
            .and(matchers::bearer_token(TOKEN))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&host.vendors)
            .await;
    }
    let errors = marked_pass("success", &host.files(), &host.clients(), &host.dirs()).await;
    assert_eq!(errors, [None, None]);
    // The HTTP client's own record of connecting to this host's vendor server.
    let vendor = host.vendors.address().to_string();
    assert!(
        logs.text()
            .lines()
            .any(|line| line.contains(" reqwest::") && line.contains(&vendor)),
        "nothing the HTTP client logged was captured"
    );
    // The files were really read: the fingerprints of the marked IDs are there.
    for (provider, ids) in [
        (Provider::Claude, [ACCOUNT, ORG]),
        (Provider::Codex, [ACCOUNT, USER]),
    ] {
        let print = fingerprint(provider, ids).unwrap().to_hex();
        assert!(
            host.schedule_text().contains(&print),
            "{}: the schedule file has no fingerprint",
            provider.id()
        );
    }

    let words = |claude: &str, codex: &str| [Some(claude.to_owned()), Some(codex.to_owned())];

    // Every failure the sign-in itself gives.
    for (case, saved, expected) in [
        ("missing", Saved::Missing, "not-signed-in"),
        ("api key", Saved::ApiKey, "no-subscription"),
        ("malformed", Saved::Malformed, "credential-unreadable"),
    ] {
        let host = Host::new().await;
        save_marked(host.path(), saved);
        let errors = marked_pass(case, &host.files(), &host.clients(), &host.dirs()).await;
        assert!(errors == words(expected, expected), "{case}");
    }
    let host = Host::new().await;
    save_marked(host.path(), Saved::Good);
    host.answers(echoing(500)).await;
    let refusing = Refusing::over(host.path());
    let errors = marked_pass("refused", &refusing, &host.clients(), &host.dirs()).await;
    assert!(
        errors == words("keychain-refused", "http-status 500"),
        "refused"
    );

    // Every failure the vendor gives, echoing the marked values back.
    for (case, reply, claude_word, codex_word) in [
        ("401", echoing(401), "sign-in-expired", "sign-in-expired"),
        ("403", echoing(403), "sign-in-expired", "sign-in-expired"),
        (
            "403 scope",
            ResponseTemplate::new(403).set_body_string(format!("user:profile {EMAIL}")),
            "missing-scope",
            "sign-in-expired",
        ),
        (
            "429",
            echoing(429).insert_header("Retry-After", ACCOUNT),
            "rate-limited",
            "rate-limited",
        ),
        ("503", echoing(503), "http-status 503", "http-status 503"),
        (
            "redirect",
            echoing(302).insert_header("Location", format!("/{ACCOUNT}")),
            "http-status 302",
            "http-status 302",
        ),
        (
            "undecodable",
            ResponseTemplate::new(200).set_body_string(format!("{TOKEN} {EMAIL}")),
            "undecodable",
            "undecodable",
        ),
        (
            "a JSON string",
            ResponseTemplate::new(200).set_body_json(json!(EMAIL)),
            "undecodable",
            "undecodable",
        ),
    ] {
        let host = Host::new().await;
        save_marked(host.path(), Saved::Good);
        host.answers(reply).await;
        let errors = marked_pass(case, &host.files(), &host.clients(), &host.dirs()).await;
        assert!(errors == words(claude_word, codex_word), "{case}");
    }

    // Nobody there: a port that was just given back.
    let host = Host::new().await;
    save_marked(host.path(), Saved::Good);
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let clients = clients_at(&format!("http://{closed}"));
    let errors = marked_pass("unreachable", &host.files(), &clients, &host.dirs()).await;
    assert!(errors == words("unreachable", "unreachable"), "unreachable");

    // Signed out of both while the requests were out.
    let host = Host::new().await;
    save_marked(host.path(), Saved::Good);
    let files = [
        claude::profile_file(host.path()),
        codex::auth_file(None, Some(host.path())).unwrap(),
    ];
    Mock::given(matchers::any())
        .respond_with(move |request: &Request| {
            let claude = request.url.path() == CLAUDE_PATH;
            std::fs::remove_file(&files[usize::from(!claude)]).unwrap();
            let mut body = echo();
            body["plan_type"] = json!("plus");
            ResponseTemplate::new(200).set_body_json(body)
        })
        .mount(&host.vendors)
        .await;
    let errors = marked_pass("changed", &host.files(), &host.clients(), &host.dirs()).await;
    assert!(
        errors == words("account-changed", "account-changed"),
        "changed"
    );

    let text = logs.text();
    assert!(
        text.contains("read failed (sign-in-expired)"),
        "the agent's own lines are in the capture"
    );
    assert!(!leaks(&text), "marked data in the log");
}

// ---- the sign-in helper and its hand-off (--login-user) -------------------

fn handoff_path(host: &Host) -> PathBuf {
    host.path().join("config").join(HANDOFF_FILE)
}

/// Runs the helper over `host`'s files until `passes` hand-offs are written, or
/// for half a second.
async fn run_helper(host: &Host, enabled: &[Provider], now: u64) {
    let started = std::time::Instant::now();
    let path = handoff_path(host);
    let before = std::fs::metadata(&path)
        .ok()
        .and_then(|meta| meta.modified().ok());
    let written = path.clone();
    help(
        enabled.to_vec(),
        host.files(),
        host.clients(),
        host.dirs(),
        path,
        std::time::Duration::from_millis(5),
        move || now,
        move || {
            let after = std::fs::metadata(&written)
                .ok()
                .and_then(|meta| meta.modified().ok());
            after != before || started.elapsed() > std::time::Duration::from_millis(500)
        },
    )
    .await;
}

/// What an agent that follows the hand-off at `path` answers.
fn followed(path: &Path, now: u64) -> wire::PlanReport {
    only(&follow(vec![Provider::Claude], path.to_path_buf()), now)
}

#[tokio::test]
async fn the_helpers_figures_are_served_at_their_true_age_without_it() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.answers(ok()).await;
    run_helper(&host, &[Provider::Claude], 1_000_000).await;
    assert_eq!(host.requests().await, 1);

    // Signed out: nothing rewrites the file, and the figures only age.
    let report = followed(&handoff_path(&host), 1_000_000 + 7_200);
    assert_eq!(report.fingerprint, Some(fp("acct-1").to_hex()));
    let reading = report.reading.unwrap();
    assert_eq!(reading.age_seconds, 7_200);
    assert_eq!(reading.plan.as_deref(), Some("Ultra"));
    assert_eq!(report.error, None);
    assert_eq!(host.requests().await, 1, "following reads nothing");

    let text = std::fs::read_to_string(handoff_path(&host)).unwrap();
    for held in ["tok\"", "acct-1", "org-1"] {
        assert!(!text.contains(held), "the hand-off names an account");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(handoff_path(&host))
            .unwrap()
            .permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn a_status_line_that_ran_out_after_the_helper_stopped_is_not_sent() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.answers(ResponseTemplate::new(503)).await;
    let now = 1_000_000;
    // First seen at `now - 60`, so the status line after it is this account's.
    let state = PlansState::new(&[Provider::Claude]);
    host.tick(&state, now - 60).await;
    host.status_line_written_at(now - 30);
    host.tick(&state, now).await;
    handoff::save(&handoff_path(&host), state.report(now), now).unwrap();

    let windows = |at| {
        followed(&handoff_path(&host), at)
            .status_line
            .map_or(0, |line| line.windows.len())
    };
    assert_eq!(windows(now), 2);
    assert_eq!(windows(now + 600), 1, "the five-hour window has reset");
    assert_eq!(windows(now + 90_000), 0, "and then the week");
}

#[tokio::test]
async fn a_hand_off_that_cannot_be_trusted_gives_no_figures() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(HANDOFF_FILE);
    let empty = |case: &str| {
        let report = followed(&path, 2_000);
        assert_eq!(report.interval_seconds, INTERVAL_SECS, "{case}");
        assert!(
            report.reading.is_none() && report.error.is_none() && report.fingerprint.is_none(),
            "{case}"
        );
    };
    let good = r#"{"writtenAt":1000,"plans":[{"provider":"claude","intervalSeconds":900,"error":"not-signed-in"}]}"#;
    let used = |case: &str| {
        assert_eq!(
            followed(&path, 2_000).error.as_deref(),
            Some("not-signed-in"),
            "{case}"
        );
    };

    empty("absent");
    assert_eq!(handoff::load(&path), handoff::Found::Absent);
    for junk in [
        "",
        "not json",
        "[]",
        "{}",
        r#"{"writtenAt":"soon","plans":[]}"#,
    ] {
        write(&path, junk);
        assert_eq!(handoff::load(&path), handoff::Found::Unusable, "{junk}");
        empty(junk);
    }
    // Negative control for every refusal below: the same bytes are used.
    write(&path, good);
    used("a plain file");
    write(
        &path,
        &format!("{good}{}", " ".repeat(handoff::MAX_BYTES as usize)),
    );
    empty("oversized");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        write(&path, good);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
        empty("writable by others");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        used("its owner's alone");
        let target = dir.path().join("elsewhere");
        std::fs::rename(&path, &target).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        empty("a link");
        std::fs::remove_file(&path).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap();
        assert!(made.success());
        empty("a pipe, without waiting on it");
    }
}

/// A start launchd keeps repeating must not ask a vendor each time.
///
/// Negative control: the same helper over a schedule one interval old reads.
#[tokio::test]
async fn a_restarted_helper_keeps_the_read_cadence() {
    let now = 1_000_000;
    for (case, last_attempt, requests) in [
        ("just read", now - 1, 0),
        ("an interval ago", now - INTERVAL_SECS, 1),
    ] {
        let host = Host::new().await;
        host.claude_signed_in_as("acct-1");
        host.answers(ok()).await;
        let mut saved = Schedules::default();
        saved.set(
            Provider::Claude,
            Schedule {
                last_attempt: Some(last_attempt),
                ..Schedule::default()
            },
        );
        schedule::save_file(&host.dirs().schedule, &saved).unwrap();
        run_helper(&host, &[Provider::Claude], now).await;
        assert_eq!(host.requests().await, requests, "{case}");
        assert_eq!(handoff_path(&host).exists(), requests == 1, "{case}");
    }
}

#[test]
fn the_first_read_waits_out_the_interval_and_no_longer() {
    let at = |last_attempt| {
        let mut saved = Schedules::default();
        saved.set(
            Provider::Claude,
            Schedule {
                last_attempt,
                ..Schedule::default()
            },
        );
        first_read_delay(&saved, &[Provider::Claude], 10_000).as_secs()
    };
    assert_eq!(at(None), 0);
    assert_eq!(at(Some(9_900)), INTERVAL_SECS - 100);
    assert_eq!(at(Some(1_000)), 0);
    assert_eq!(at(Some(20_000)), 0, "dated ahead of the clock");
}

/// A 429's wait is in the helper's schedule file, so a sign-out and in is not a
/// way round it.
#[tokio::test]
async fn a_429_wait_survives_a_restarted_helper() {
    let host = Host::new().await;
    host.claude_signed_in_as("acct-1");
    host.answers(throttled(3_600)).await;
    run_helper(&host, &[Provider::Claude], 1_000_000).await;
    assert_eq!(host.requests().await, 1);
    run_helper(&host, &[Provider::Claude], 1_000_000 + INTERVAL_SECS).await;
    assert_eq!(host.requests().await, 1);
    let report = followed(&handoff_path(&host), 1_000_000 + INTERVAL_SECS);
    assert_eq!(report.error.as_deref(), Some("rate-limited"));
}

#[tokio::test]
async fn a_helper_with_nothing_on_opens_nothing_and_removes_its_files() {
    let host = Host::new().await;
    write(&handoff_path(&host), "{}");
    write(&host.dirs().schedule, "{}");
    help(
        Vec::new(),
        Arc::new(PanickingMachine),
        host.clients(),
        host.dirs(),
        handoff_path(&host),
        std::time::Duration::from_millis(5),
        || 1_000,
        || true,
    )
    .await;
    assert!(!handoff_path(&host).exists() && !host.dirs().schedule.exists());
}

/// The agent that follows is not the schedule file's writer, on or off.
#[tokio::test]
async fn following_leaves_the_helpers_schedule_alone() {
    let host = Host::new().await;
    let schedule = host.path().join("config").join(SCHEDULE_FILE);
    write(&schedule, "{}");
    for enabled in [vec![], vec![Provider::Claude]] {
        let state = follow(enabled.clone(), handoff_path(&host));
        assert_eq!(state.report(1_000).plans.len(), enabled.len());
        assert_eq!(std::fs::read_to_string(&schedule).unwrap(), "{}");
    }
}

#[test]
fn a_replaced_binary_is_seen_and_an_untouched_one_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("solador-agent");
    write(&path, "old");
    let running = Executable::at(path.clone());
    assert!(!running.replaced());
    // As `update` does it: a new file renamed over the path.
    let next = dir.path().join("next");
    // Another length, so it is seen where a file's stamp has no inode: there the
    // two writes can carry one modification time.
    write(&next, "newer");
    std::fs::rename(&next, &path).unwrap();
    assert!(running.replaced());
    std::fs::remove_file(&path).unwrap();
    assert!(running.replaced(), "gone is replaced too");
}

/// A release of the same size and modification time: only the inode differs.
#[cfg(unix)]
#[test]
fn a_replacement_of_the_same_size_and_time_is_seen_by_its_inode() {
    let dir = tempfile::tempdir().unwrap();
    let (path, next) = (dir.path().join("solador-agent"), dir.path().join("next"));
    let then = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    for (file, text) in [(&path, "old"), (&next, "new")] {
        write(file, text);
        let open = std::fs::OpenOptions::new().write(true).open(file).unwrap();
        open.set_modified(then).unwrap();
    }
    let running = Executable::at(path.clone());
    std::fs::rename(&next, &path).unwrap();
    let meta = std::fs::metadata(&path).unwrap();
    assert_eq!((meta.len(), meta.modified().unwrap()), (3, then));
    assert!(running.replaced());
}

// ---- the real binary ------------------------------------------------------

#[cfg(unix)]
mod binary {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::time::Duration;

    const BEARER: &str = "plans-binary-test-token";

    /// Kills the child on drop, so a failed assertion leaves no agent running.
    struct Server(Child);

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// The agent in a temp home, on loopback at `port`, logging to `home/log`.
    fn agent(home: &Path, port: u16, key: Option<&str>) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_solador-agent"));
        command
            // `CODEX_HOME` and the real `HOME` with it.
            .env_clear()
            .env("HOME", home)
            .env("SOLADOR_AGENT_TOKEN", BEARER)
            .env("SOLADOR_AGENT_BIND", "127.0.0.1")
            .env("SOLADOR_AGENT_PORT", port.to_string())
            .env("PATH", "/usr/bin:/bin")
            .stdout(std::fs::File::create(home.join("log")).unwrap())
            .stderr(Stdio::null());
        if let Some(key) = key {
            command.env("SOLADOR_AGENT_PLAN_USAGE", key);
        }
        command
    }

    /// A start that fails is one the service manager repeats every few seconds,
    /// so it must not open a sign-in or ask a vendor each time. Nothing of the
    /// plan reader may run until the agent is listening.
    ///
    /// Negative control: call `start_plans` before the bind in `main` and every
    /// case here logs that it is on.
    #[test]
    fn an_agent_that_cannot_listen_never_starts_the_reader() {
        let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();
        let in_use = format!("FATAL: failed to bind 127.0.0.1:{port}: ");
        for (case, extra, message) in [
            ("plain HTTP", None, in_use.as_str()),
            ("TLS", Some("SOLADOR_AGENT_TLS"), in_use.as_str()),
            (
                "a refused bind",
                Some("SOLADOR_AGENT_REQUIRE_TAILNET"),
                "FATAL: ",
            ),
        ] {
            let home = tempfile::tempdir().unwrap();
            let mut command = agent(home.path(), port, Some("codex"));
            if let Some(extra) = extra {
                command.env(extra, "1");
            }
            let mut child = Server(command.stderr(Stdio::piped()).spawn().unwrap());
            let mut stderr = String::new();
            let mut pipe = child.0.stderr.take().unwrap();
            // Ends when the agent does.
            io::Read::read_to_string(&mut pipe, &mut stderr).unwrap();
            assert_eq!(child.0.wait().unwrap().code(), Some(1), "{case}");
            assert!(stderr.starts_with(message), "{case}: {stderr}");
            let log = std::fs::read_to_string(home.path().join("log")).unwrap();
            assert!(!log.contains("plan usage"), "{case}: {log}");
            let schedule = home.path().join(".config").join(SCHEDULE_FILE);
            assert!(!schedule.exists(), "{case}: the reader ran");
        }
    }

    /// Starts the agent in a temp home and returns what `/v1/plans` answers with
    /// the token and the status without it, and what it logged.
    async fn plans_of(home: &Path, key: Option<&str>) -> (serde_json::Value, u16, String) {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let log = home.join("log");
        let _server = Server(agent(home, port, key).spawn().unwrap());
        let url = format!("http://127.0.0.1:{port}/v1/plans");
        let client = reqwest::Client::new();
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let Ok(reply) = client.get(&url).bearer_auth(BEARER).send().await else {
                continue;
            };
            assert_eq!(reply.status().as_u16(), 200);
            let body: serde_json::Value =
                serde_json::from_slice(&reply.bytes().await.unwrap()).unwrap();
            // Listed from the first answer, whether or not a pass has finished.
            let listed = body["plans"].as_array().unwrap().len();
            assert_eq!(listed, usize::from(key.is_some()));
            // The first pass may still be running.
            if key.is_some() && body.pointer("/plans/0/error").is_none() {
                continue;
            }
            let without = client.get(&url).send().await.unwrap().status().as_u16();
            return (body, without, std::fs::read_to_string(&log).unwrap());
        }
        panic!("the agent never answered");
    }

    /// `--login-user`'s daemon: it serves what the helper hands over, comes and
    /// goes with it, and opens no sign-in, while the metrics keep answering.
    ///
    /// Negative control: without `SOLADOR_AGENT_PLAN_HELPER`, the case above
    /// reads this same home's (absent) sign-in and writes a schedule.
    #[tokio::test]
    async fn a_daemon_with_a_helper_serves_its_hand_off_and_reads_nothing() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".config");
        let hand_off = config.join(HANDOFF_FILE);
        // A sign-in that would be read, were anything reading.
        write(
            &codex::auth_file(None, Some(home.path())).unwrap(),
            r#"{"tokens":{"access_token":"tok","account_id":"acct"}}"#,
        );
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut command = agent(home.path(), port, Some("codex"));
        let mut server = Server(
            command
                .env("SOLADOR_AGENT_PLAN_HELPER", "1")
                .spawn()
                .unwrap(),
        );
        let client = reqwest::Client::new();
        let get = |path: &str| {
            client
                .get(format!("http://127.0.0.1:{port}{path}"))
                .bearer_auth(BEARER)
                .send()
        };
        let entry = || async {
            let reply = get("/v1/plans").await.ok()?;
            let body: serde_json::Value =
                serde_json::from_slice(&reply.bytes().await.ok()?).ok()?;
            Some(body["plans"][0].clone())
        };
        let until = |want: serde_json::Value| async move {
            // The hand-off is looked at every five seconds.
            for _ in 0..300 {
                if entry().await.as_ref() == Some(&want) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            panic!("never served {want}");
        };
        let metrics = || async {
            for path in ["/v1/health", "/v1/snapshot", "/v1/containers"] {
                assert_eq!(get(path).await.unwrap().status().as_u16(), 200, "{path}");
            }
        };
        let none = json!({ "provider": "codex", "intervalSeconds": 900 });
        let handed =
            json!({ "provider": "codex", "intervalSeconds": 900, "error": "sign-in-expired" });
        let helper_writes = || {
            let plans = wire::Plans {
                plans: vec![serde_json::from_value(handed.clone()).unwrap()],
            };
            handoff::save(&hand_off, plans, solador_agent::plans::unix_now()).unwrap();
        };

        until(none.clone()).await;
        metrics().await;
        helper_writes();
        until(handed.clone()).await;
        std::fs::write(&hand_off, "not json").unwrap();
        until(none.clone()).await;
        metrics().await;
        helper_writes();
        until(handed.clone()).await;
        std::fs::remove_file(&hand_off).unwrap();
        until(none.clone()).await;
        helper_writes();
        until(handed.clone()).await;
        metrics().await;
        assert!(server.0.try_wait().unwrap().is_none(), "never restarted");
        assert!(!config.join(SCHEDULE_FILE).exists(), "the daemon read");
    }

    /// Codex only: Claude's reader would ask this machine's real keychain.
    #[tokio::test]
    async fn the_key_turns_it_on_and_nothing_else_does() {
        let home = tempfile::tempdir().unwrap();
        let (body, without, log) = plans_of(home.path(), None).await;
        assert_eq!(body, json!({ "plans": [] }));
        assert_eq!(without, 401);
        assert!(!log.contains("plan usage"), "{log}");
        let schedule = home.path().join(".config").join(SCHEDULE_FILE);
        assert!(!schedule.exists());

        let (body, without, log) = plans_of(home.path(), Some("codex,antigravity")).await;
        assert_eq!(
            body,
            json!({ "plans": [
                { "provider": "codex", "intervalSeconds": 900, "error": "not-signed-in" }
            ] })
        );
        assert_eq!(without, 401);
        assert!(log.contains("'antigravity'"), "{log}");
        assert!(schedule.exists(), "it is kept beside the env file");

        let (body, _, log) = plans_of(home.path(), None).await;
        assert_eq!(body, json!({ "plans": [] }));
        assert!(!schedule.exists(), "and goes at the next start without it");
        assert!(!log.contains("plan usage"), "{log}");
    }
}
