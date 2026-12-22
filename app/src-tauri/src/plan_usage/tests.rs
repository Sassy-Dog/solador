use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use subscription::identity::Identity;
use subscription::machine::FilesUnder;
use subscription::{SESSION_MINUTES, WEEK_MINUTES};

const NOW: u64 = 1_792_843_200; // 2026-10-24T12:00:00Z

/// [`super::view`] with no host reporting plans.
fn view(provider: Provider, source: &PlanSource, inputs: PlanInputs, now: u64) -> PlanView {
    super::view(provider, source, &[], inputs, now)
}

const CADENCE: u64 = 15 * 60;

fn at(secs: u64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(i64::try_from(secs).unwrap(), 0).unwrap()
}

fn reading() -> PlanUsage {
    PlanUsage {
        windows: vec![
            PlanWindow {
                span: WindowSpan::Minutes(SESSION_MINUTES),
                scope: None,
                used_percent: 42.0,
                resets_at: Some(at(NOW + 2 * 3600 + 14 * 60)),
            },
            PlanWindow {
                span: WindowSpan::Minutes(WEEK_MINUTES),
                scope: Some("Fable".into()),
                used_percent: 93.0,
                resets_at: Some(at(NOW + 3 * 86_400)),
            },
        ],
        ..PlanUsage::default()
    }
}

/// An Enterprise seat: no windows, a dollar budget.
fn enterprise() -> PlanUsage {
    let usd = |minor| Money {
        minor,
        exponent: 2,
        currency: Some("USD".into()),
    };
    PlanUsage {
        plan: Some("Enterprise".into()),
        windows: vec![],
        spend: Some(subscription::PlanSpend {
            used: Some(usd(31_245)),
            limit: Some(usd(50_000)),
            stated_percent: Some(62.49),
            enabled: None,
        }),
    }
}

/// One pass whose read answers `outcome` and counts itself in `reads`. It names
/// no account, as a machine with no profile does not.
async fn pass(
    usage: &Mutex<UsageState>,
    provider: Provider,
    enabled: bool,
    now: u64,
    reads: &AtomicUsize,
    outcome: Result<PlanUsage, PlanErrorKind>,
) -> Gate {
    poll(
        usage,
        provider,
        || enabled,
        |_| false,
        now,
        CADENCE,
        |_| async {
            reads.fetch_add(1, Ordering::SeqCst);
            identified(provider, outcome, None)
        },
    )
    .await
}

/// What a read gives for `outcome`, belonging to `fingerprint`.
fn identified(
    provider: Provider,
    outcome: Result<PlanUsage, PlanErrorKind>,
    fingerprint: Option<Fingerprint>,
) -> Result<Identified, PlanUsageError> {
    match outcome {
        Ok(usage) => Ok(Identified { usage, fingerprint }),
        Err(kind) => Err(PlanUsageError::new(provider, kind)),
    }
}

fn failure(kind: PlanErrorKind) -> PlanUsageError {
    PlanUsageError::new(Provider::Claude, kind)
}

// ---- the schedule, across relaunches and passes ----------------------

/// A relaunch inside the wait waits. Negative controls: skip `restore` and
/// the second launch reads at once; drop `not_before` from `Schedule` and it
/// reads at the cadence, 15 minutes in.
#[tokio::test]
async fn a_relaunch_inside_a_429s_backoff_waits_it_out() {
    let dir = tempfile::tempdir().unwrap();
    let first = Mutex::new(UsageState::new());
    let (mut persistence, _) =
        SchedulePersistence::open(Some(dir.path().to_path_buf()), &first, NOW, CADENCE);
    let reads = AtomicUsize::new(0);
    pass(
        &first,
        Provider::Claude,
        true,
        NOW,
        &reads,
        Err(PlanErrorKind::RateLimited {
            retry_after_secs: None,
        }),
    )
    .await;
    assert!(persistence.persist(&first).is_empty());

    // The app is quit and started again, a cadence later.
    let relaunched = Mutex::new(UsageState::new());
    let (_, lines) = SchedulePersistence::open(
        Some(dir.path().to_path_buf()),
        &relaunched,
        NOW + CADENCE,
        CADENCE,
    );
    assert!(lines.is_empty(), "{lines:?}");
    let reads = AtomicUsize::new(0);
    let inside = pass(
        &relaunched,
        Provider::Claude,
        true,
        NOW + CADENCE,
        &reads,
        Ok(reading()),
    )
    .await;
    assert_eq!(inside, Gate::Wait(CADENCE), "30m from the 429, 15m gone");
    assert_eq!(reads.load(Ordering::SeqCst), 0, "no sign-in read");
    {
        let state = relaunched.lock().unwrap();
        let claude = state.plan(Provider::Claude);
        assert!(claude.is_rate_limited(), "the 429 is remembered");
        assert_eq!(claude.schedule().rate_limited, 1);
        assert!(
            claude.state.last_error.is_some(),
            "and the header says so before any read"
        );
    }

    // Past the wait it reads, and a second launch with no file would have
    // read at once.
    let after = pass(
        &relaunched,
        Provider::Claude,
        true,
        NOW + 2 * CADENCE,
        &reads,
        Ok(reading()),
    )
    .await;
    assert_eq!(after, Gate::Due);
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    let fresh = Mutex::new(UsageState::new());
    assert_eq!(
        gate(
            true,
            fresh.lock().unwrap().plan(Provider::Claude),
            NOW,
            CADENCE
        ),
        Gate::Due
    );
}

#[tokio::test]
async fn the_schedule_that_is_saved_holds_no_token_and_nothing_of_the_reply() {
    let dir = tempfile::tempdir().unwrap();
    let usage = Mutex::new(UsageState::new());
    pass(
        &usage,
        Provider::Claude,
        true,
        NOW,
        &AtomicUsize::new(0),
        Err(PlanErrorKind::Unreachable(
            "https://example.test/?t=SECRET".into(),
        )),
    )
    .await;
    subscription::schedule::save(dir.path(), &snapshot(&usage.lock().unwrap())).unwrap();
    let text = std::fs::read_to_string(dir.path().join(subscription::schedule::FILE_NAME)).unwrap();
    for forbidden in ["token", "SECRET", "example.test", "unreachable"] {
        assert!(!text.contains(forbidden), "{forbidden} in {text}");
    }
}

/// A provider that is off at launch drops what the file restored.
#[tokio::test]
async fn a_restored_schedule_for_a_provider_that_is_off_is_dropped() {
    let usage = Mutex::new(UsageState::new());
    let mut schedules = Schedules::default();
    schedules.set(
        Provider::Claude,
        Schedule {
            last_attempt: Some(NOW),
            rate_limited: 2,
            not_before: Some(NOW + 3_600),
            last_was_rate_limited: true,
            ..Default::default()
        },
    );
    restore(&mut usage.lock().unwrap(), &schedules, NOW, CADENCE);
    let gate = pass(
        &usage,
        Provider::Claude,
        false,
        NOW,
        &AtomicUsize::new(0),
        Ok(reading()),
    )
    .await;
    assert_eq!(gate, Gate::Off);
    assert_eq!(
        snapshot(&usage.lock().unwrap()).get(Provider::Claude),
        Schedule::default()
    );
}

/// Runs `poll_logged` for Claude with a read that gives `fetched`; returns the
/// lines the sink saw and whether the usage mutex was free while each was
/// written.
async fn logged_pass(
    usage: &Mutex<UsageState>,
    now: u64,
    fetched: Result<PlanUsage, PlanErrorKind>,
) -> (Vec<String>, Vec<bool>) {
    let mut lines = Vec::new();
    let mut free = Vec::new();
    poll_logged(
        usage,
        Provider::Claude,
        || true,
        |_| false,
        now,
        CADENCE,
        |_| async { identified(Provider::Claude, fetched, None) },
        |line| {
            free.push(usage.try_lock().is_ok());
            lines.push(line.to_owned());
        },
    )
    .await;
    (lines, free)
}

/// Negative controls: delete the sink loop and `lines` is empty; drop
/// `record_outcome` from the `Err` arm and the line is missing; hold the
/// `state` guard through the loop and `free` holds a `false`.
#[tokio::test]
async fn poll_logs_a_failure_transition_without_holding_the_usage_lock() {
    let usage = Mutex::new(UsageState::new());
    let (lines, free) = logged_pass(&usage, NOW, Err(PlanErrorKind::SignInExpired)).await;
    assert_eq!(
        lines,
        ["plan usage: claude-plan read failed (sign-in-expired)"]
    );
    assert_eq!(free, [true], "a line was written under the usage mutex");

    // Recovery is the second line `poll` can write; this one needs the
    // cadence to have passed.
    let (lines, free) = logged_pass(&usage, NOW + CADENCE, Ok(reading())).await;
    assert_eq!(
        lines,
        ["plan usage: claude-plan read ok again (was sign-in-expired)"]
    );
    assert_eq!(free, [true]);
}

/// A failure that lands after `reset()` is stale: no line, and the schedule
/// stays as the reset left it. Negative control: delete the generation check
/// and both the line and the attempt's time appear.
#[tokio::test]
async fn a_failure_that_lands_after_a_reset_logs_nothing_and_leaves_the_schedule_fresh() {
    let usage = Mutex::new(UsageState::new());
    let mut lines = Vec::new();
    poll_logged(
        &usage,
        Provider::Claude,
        || true,
        |_| false,
        NOW,
        CADENCE,
        |_| async {
            usage.lock().unwrap().plan_mut(Provider::Claude).reset();
            Err(PlanUsageError::new(
                Provider::Claude,
                PlanErrorKind::SignInExpired,
            ))
        },
        |line: &str| lines.push(line.to_owned()),
    )
    .await;
    assert!(lines.is_empty(), "{lines:?}");
    // The memory the next log line is decided against is `Poller`'s own, and
    // `a_stale_failure_changes_no_memory_and_no_wait` (in `subscription`) reads
    // it directly; here nothing of the stale read may be left on the schedule.
    let state = usage.lock().unwrap();
    let claude = state.plan(Provider::Claude);
    assert!(!claude.is_rate_limited());
    assert_eq!(claude.schedule(), Schedule::default());
}

/// Negative control: restore both times unchecked and the gate waits a
/// year; drop only `not_before`'s check and it still waits on the other.
#[tokio::test]
async fn a_restored_wait_dated_impossibly_far_ahead_is_dropped_and_reads_at_once() {
    let year = 365 * 24 * 3_600;
    let usage = Mutex::new(UsageState::new());
    let mut schedules = Schedules::default();
    schedules.set(
        Provider::Claude,
        Schedule {
            last_attempt: Some(NOW + year),
            rate_limited: 3,
            not_before: Some(NOW + year),
            last_was_rate_limited: true,
            ..Default::default()
        },
    );
    let lines = restore(&mut usage.lock().unwrap(), &schedules, NOW, CADENCE);
    assert_eq!(
        lines,
        ["plan usage: claude-plan saved wait was dated past any possible wait, dropped"]
    );
    {
        let state = usage.lock().unwrap();
        let claude = state.plan(Provider::Claude);
        assert_eq!(gate(true, claude, NOW, CADENCE), Gate::Due);
        assert_eq!(claude.schedule().rate_limited, 3, "the count is not a time");
    }
    let reads = AtomicUsize::new(0);
    let gate = pass(&usage, Provider::Claude, true, NOW, &reads, Ok(reading())).await;
    assert_eq!(gate, Gate::Due);
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[test]
fn an_unreadable_schedule_file_is_said_once_and_an_absent_one_is_silent() {
    let dir = tempfile::tempdir().unwrap();
    let usage = Mutex::new(UsageState::new());
    let (_, lines) =
        SchedulePersistence::open(Some(dir.path().to_path_buf()), &usage, NOW, CADENCE);
    assert!(lines.is_empty(), "absent is silent: {lines:?}");
    std::fs::write(dir.path().join(subscription::schedule::FILE_NAME), "{oops").unwrap();
    let (_, lines) =
        SchedulePersistence::open(Some(dir.path().to_path_buf()), &usage, NOW, CADENCE);
    assert_eq!(
        lines,
        ["plan usage: the saved read schedule could not be read, starting fresh"]
    );
    assert_eq!(
        snapshot(&usage.lock().unwrap()),
        Schedules::default(),
        "and no wait is owed"
    );
}

/// The loop's load, restore, compare and save, and a failed save tried
/// again on the next pass. Negative control: set `saved` before the write
/// succeeds and the retry never happens.
#[tokio::test]
async fn the_schedule_is_saved_only_when_it_changed_and_a_failed_save_is_retried() {
    let dir = tempfile::tempdir().unwrap();
    // A file where the directory should be: creating it fails.
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, "x").unwrap();
    let target = blocker.join("data");
    let usage = Mutex::new(UsageState::new());
    // What `open` says about this path is the platform's call, not this
    // test's: a path through a file reads as unusable on Unix and as
    // absent on Windows. The unusable line is proved by the test above.
    let (mut persistence, _) =
        SchedulePersistence::open(Some(target.clone()), &usage, NOW, CADENCE);
    assert!(persistence.persist(&usage).is_empty(), "nothing changed");

    pass(
        &usage,
        Provider::Claude,
        true,
        NOW,
        &AtomicUsize::new(0),
        Err(PlanErrorKind::RateLimited {
            retry_after_secs: None,
        }),
    )
    .await;
    assert_eq!(
        persistence.persist(&usage),
        ["plan usage: could not save the read schedule"]
    );
    assert!(
        persistence.persist(&usage).is_empty(),
        "still failing: said once, not every pass"
    );

    // The directory becomes writable: the next pass saves it and says so.
    std::fs::remove_file(&blocker).unwrap();
    assert_eq!(
        persistence.persist(&usage),
        ["plan usage: the read schedule is saving again"]
    );
    let loaded = subscription::schedule::load(&target);
    assert_eq!(loaded.claude.rate_limited, 1);
    assert!(loaded.claude.last_was_rate_limited);
    assert!(
        persistence.persist(&usage).is_empty(),
        "unchanged, no write"
    );
}

// ---- the status-line fallback ----------------------------------------

const CLAUDE_ON: PlanInputs = PlanInputs {
    claude: true,
    ..PlanInputs::OFF
};

/// A status line written `age` ago with both windows open.
fn status_line(age: u64) -> StatusLine {
    use subscription::statusline::Window;
    StatusLine {
        written_at: NOW - age,
        five_hour: Some(Window {
            used_percent: 23.5,
            resets_at: i64::try_from(NOW + 2 * 3600).ok(),
        }),
        seven_day: Some(Window {
            used_percent: 41.2,
            resets_at: i64::try_from(NOW + 3 * 86_400).ok(),
        }),
    }
}

/// Claude whose latest read was a 429, holding `line`.
fn throttled_with(line: Option<StatusLine>) -> PlanSource {
    let mut source = PlanSource::default();
    source.state.begin();
    let error = failure(PlanErrorKind::RateLimited {
        retry_after_secs: None,
    });
    record_outcome(
        &mut source,
        Provider::Claude,
        Some(&error),
        NOW - 600,
        CADENCE,
    );
    source.state.failed(error.user_message());
    source.status_line = line;
    source
}

fn claude_section(source: &PlanSource) -> Value {
    view(Provider::Claude, source, CLAUDE_ON, NOW)
        .sections
        .remove(0)
}

fn labels(section: &Value) -> Vec<String> {
    section["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["label"].as_str().unwrap().to_owned())
        .collect()
}

/// The status line stands in for any plan read that has no current figures, not
/// for a refused one alone.
#[test]
fn the_claude_card_shows_the_status_line_whatever_its_latest_read_said() {
    let throttled = throttled_with(Some(status_line(120)));
    let section = claude_section(&throttled);
    assert_eq!(
        labels(&section),
        ["5h", "Week"],
        "5h and Week, nothing else"
    );
    assert_eq!(section["metrics"][0]["value"], "24%");
    assert_eq!(section["metrics"][1]["value"], "41%");
    assert_eq!(section["label"], "Claude");

    let mut unavailable = PlanSource::default();
    unavailable
        .state
        .failed(failure(PlanErrorKind::Http { status: 503 }).user_message());
    unavailable.status_line = Some(status_line(120));
    let section = claude_section(&unavailable);
    assert_eq!(labels(&section), ["5h", "Week"]);
    assert!(section.get("source").is_some());

    // Nor is a first answer waited for.
    let unread = PlanSource {
        status_line: Some(status_line(120)),
        ..PlanSource::default()
    };
    assert!(!view(Provider::Claude, &unread, CLAUDE_ON, NOW).loading);
    assert_eq!(labels(&claude_section(&unread)), ["5h", "Week"]);
}

/// The words are Rust's: where the figures come from, and how old. While they
/// are current the refused read behind them is Settings' business; once they are
/// not, the header says why nothing newer came.
#[test]
fn the_card_says_the_figures_are_claude_codes_and_how_old_and_a_429_waits_until_they_are_not_current(
) {
    let source = throttled_with(Some(status_line(12 * 60)));
    let plan = view(Provider::Claude, &source, CLAUDE_ON, NOW);
    let section = &plan.sections[0];
    let note = section["source"].as_str().unwrap();
    assert!(note.contains("Claude Code's status line"), "{note}");
    assert!(note.contains("written 12m ago"), "{note}");
    assert!(
        !section["detail"].as_str().unwrap().contains(note),
        "the note is `source` alone, never folded into `detail` as well"
    );
    assert_eq!(texts(&plan.warnings), [None]);

    let edge = plan_sources::STATUS_LINE_CURRENT_SECS;
    let at_edge = throttled_with(Some(status_line(edge)));
    assert_eq!(
        texts(&view(Provider::Claude, &at_edge, CLAUDE_ON, NOW).warnings),
        [None]
    );
    let source = throttled_with(Some(status_line(edge + 1)));
    let plan = view(Provider::Claude, &source, CLAUDE_ON, NOW);
    assert_eq!(
        labels(&plan.sections[0]),
        ["5h", "Week"],
        "still the newest"
    );
    let header = plan.warnings[0]["text"].as_str().unwrap();
    assert!(header.contains("rate-limit"), "the header says: {header}");
    assert!(
        !header.contains("last ok"),
        "no plan read has succeeded, whenever the file was written: {header}"
    );
}

/// A current plan read carries the model's week and the spend, which the status
/// line does not, so it is shown however new the file is.
#[test]
fn a_successful_read_replaces_the_status_line_and_the_card_goes_back_to_the_plan() {
    let mut source = throttled_with(Some(status_line(120)));
    assert!(claude_section(&source).get("source").is_some());

    record_outcome(&mut source, Provider::Claude, None, NOW, CADENCE);
    source.state.succeeded(reading(), NOW, None);
    let section = claude_section(&source);
    assert!(section.get("source").is_none(), "no status-line label");
    assert_eq!(
        labels(&section),
        ["5h", "Week · Fable"],
        "the plan read's own figures"
    );
    source.status_line = Some(status_line(0));
    let section = claude_section(&source);
    assert!(section.get("source").is_none(), "held, and outranked");
}

/// Negative control: show a window whose `resets_at` has passed and the
/// 5h meter appears.
#[test]
fn an_expired_window_is_not_shown_and_a_card_with_none_left_is_the_dash() {
    let mut line = status_line(120);
    line.five_hour.as_mut().unwrap().resets_at = i64::try_from(NOW - 1).ok();
    let section = claude_section(&throttled_with(Some(line)));
    assert_eq!(labels(&section), ["Week"]);

    line.seven_day.as_mut().unwrap().resets_at = i64::try_from(NOW).ok();
    let section = claude_section(&throttled_with(Some(line)));
    assert_eq!(labels(&section), Vec::<String>::new());
    assert_eq!(section["value"], vm::NO_READING_VALUE);
    assert!(section.get("source").is_none());
}

/// Absent is no meter, never 0%.
#[test]
fn an_absent_window_is_no_meter() {
    let mut line = status_line(120);
    line.five_hour = None;
    let section = claude_section(&throttled_with(Some(line)));
    assert_eq!(labels(&section), ["Week"]);
    assert!(!section.to_string().contains("\"0%\""));
    let section = claude_section(&throttled_with(None));
    assert_eq!(labels(&section), Vec::<String>::new());
    assert_eq!(section["value"], vm::NO_READING_VALUE);
}

/// The plan's name is kept when a reading had one, and a plan read that
/// landed after the file was written is the fresher figure.
#[test]
fn the_plan_name_stays_and_a_newer_plan_read_outranks_an_older_file() {
    let mut source = throttled_with(Some(status_line(120)));
    source.state.summary = Some(PlanUsage {
        plan: Some("Ultra".into()),
        ..reading()
    });
    source.state.last_updated = Some(NOW - 3_600);
    assert_eq!(claude_section(&source)["label"], "Claude · Ultra");

    // The plan read was 1 minute ago; the file is 2 minutes old.
    source.state.last_updated = Some(NOW - 60);
    let section = claude_section(&source);
    assert!(section.get("source").is_none());
    assert_eq!(labels(&section), ["5h", "Week · Fable"]);
}

/// Codex has no status line, whatever it holds.
#[test]
fn codex_never_shows_a_status_line() {
    let mut source = PlanSource::default();
    source.state.begin();
    record_outcome(
        &mut source,
        Provider::Codex,
        Some(&PlanUsageError::new(
            Provider::Codex,
            PlanErrorKind::RateLimited {
                retry_after_secs: None,
            },
        )),
        NOW - 600,
        CADENCE,
    );
    source.status_line = Some(status_line(60));
    let inputs = PlanInputs {
        codex: true,
        ..PlanInputs::OFF
    };
    let section = view(Provider::Codex, &source, inputs, NOW)
        .sections
        .remove(0);
    assert_eq!(labels(&section), Vec::<String>::new());
}

/// The operator's status line writes its file in `dir` at `written_at`, with the
/// week open.
fn write_status_line(dir: &Path, written_at: u64) {
    let text = format!(
        "{{\"written_at\":{written_at},\"rate_limits\":{{\"seven_day\":{{\"used_percentage\":41.2,\"resets_at\":{}}}}}}}",
        NOW + 86_400
    );
    std::fs::write(dir.join(subscription::statusline::FILE_NAME), text).unwrap();
}

/// `subscription` cannot depend on `store`, so it spells the data directory's
/// name itself. The app looks where `store` says and an agent where
/// `subscription` does: were the two to differ, an agent would miss the file the
/// documented snippet writes, without an error.
#[test]
fn the_status_lines_directory_is_the_stores() {
    assert_eq!(subscription::statusline::APP_DIR_NAME, store::APP_DIR_NAME);
}

/// The file is read whenever the opt-in is on, whatever the latest read said,
/// and what was held is dropped otherwise.
#[test]
fn the_file_is_read_only_while_on_and_dropped_otherwise() {
    let dir = tempfile::tempdir().unwrap();
    write_status_line(dir.path(), NOW - 30);
    let usage = Mutex::new(UsageState::new());
    usage
        .lock()
        .unwrap()
        .plan_mut(Provider::Claude)
        .state
        .begin();

    let held = || usage.lock().unwrap().plan(Provider::Claude).status_line;

    // Nothing has been read yet: the file is.
    refresh_status_line(&usage, true, Some(dir.path()), NOW);
    assert_eq!(held().map(|line| line.written_at), Some(NOW - 30));

    // The opt-in turned off and a missing directory both drop it.
    refresh_status_line(&usage, false, Some(dir.path()), NOW);
    assert_eq!(held(), None);
    refresh_status_line(&usage, true, Some(dir.path()), NOW);
    refresh_status_line(&usage, true, None, NOW);
    assert_eq!(held(), None);

    // After a success as after a 429.
    for outcome in [
        None,
        Some(failure(PlanErrorKind::RateLimited {
            retry_after_secs: None,
        })),
    ] {
        record_outcome(
            usage.lock().unwrap().plan_mut(Provider::Claude),
            Provider::Claude,
            outcome.as_ref(),
            NOW,
            CADENCE,
        );
        refresh_status_line(&usage, true, Some(dir.path()), NOW);
        assert_eq!(held().map(|line| line.written_at), Some(NOW - 30));
    }

    // Too old to use: not held.
    write_status_line(dir.path(), NOW - subscription::statusline::MAX_AGE_SECS - 1);
    refresh_status_line(&usage, true, Some(dir.path()), NOW);
    assert_eq!(held(), None);
}

// ---- the gate --------------------------------------------------------

/// **The opt-in gate.** A provider the operator has not turned on never
/// has its credential read, and loses any reading it held. This is the
/// test whose negative control is recorded on the change: remove the
/// `Gate::Off` early return in [`poll`] and it fails, because the reader
/// runs.
#[tokio::test]
async fn a_provider_that_is_off_never_reads_the_sign_in_and_drops_its_reading() {
    let usage = Mutex::new(UsageState::new());
    let reads = AtomicUsize::new(0);
    // Something to drop: a reading from when it was on.
    usage
        .lock()
        .unwrap()
        .plan_mut(Provider::Claude)
        .state
        .succeeded(reading(), NOW - 60, None);

    let mut gates = Vec::new();
    for provider in [Provider::Claude, Provider::Codex] {
        gates.push(pass(&usage, provider, false, NOW, &reads, Ok(reading())).await);
    }
    assert_eq!(reads.load(Ordering::SeqCst), 0, "no sign-in read while off");
    assert_eq!(gates, [Gate::Off, Gate::Off]);
    let state = usage.lock().unwrap();
    let claude = &state.plan(Provider::Claude).state;
    assert!(claude.configured.is_absent(), "off is Configured::Absent");
    assert!(
        claude.summary.is_none(),
        "a reading does not outlive the opt-in"
    );
}

#[tokio::test]
async fn a_provider_that_is_on_reads_once_per_cadence() {
    let usage = Mutex::new(UsageState::new());
    let reads = AtomicUsize::new(0);
    assert_eq!(
        pass(&usage, Provider::Codex, true, NOW, &reads, Ok(reading())).await,
        Gate::Due
    );
    {
        let state = usage.lock().unwrap();
        let codex = &state.plan(Provider::Codex).state;
        assert_eq!(codex.summary, Some(reading()));
        assert_eq!(codex.last_updated, Some(NOW));
        assert_eq!(codex.last_error, None);
    }
    // Inside the cadence: nothing is read.
    assert_eq!(
        pass(
            &usage,
            Provider::Codex,
            true,
            NOW + 60,
            &reads,
            Ok(reading())
        )
        .await,
        Gate::Wait(CADENCE - 60)
    );
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_answer_with_no_windows_is_a_reading_that_says_so() {
    let usage = Mutex::new(UsageState::new());
    // A plan name alone is not a reading.
    let empty = PlanUsage {
        plan: Some("Ultra".into()),
        ..PlanUsage::default()
    };
    pass(
        &usage,
        Provider::Claude,
        true,
        NOW,
        &AtomicUsize::new(0),
        Ok(empty.clone()),
    )
    .await;
    let state = usage.lock().unwrap();
    let claude = &state.plan(Provider::Claude).state;
    assert_eq!(claude.summary, Some(empty));
    assert_eq!(claude.last_error.as_deref(), Some(NO_WINDOWS_MESSAGE));
}

/// A refusal is asked once. Turning the provider off and on again is the
/// retry.
#[tokio::test]
async fn a_refused_keychain_parks_the_provider_until_it_is_reset() {
    let usage = Mutex::new(UsageState::new());
    let reads = AtomicUsize::new(0);
    pass(
        &usage,
        Provider::Claude,
        true,
        NOW,
        &reads,
        Err(PlanErrorKind::KeychainRefused),
    )
    .await;
    let later = NOW + 10 * CADENCE;
    assert_eq!(
        pass(&usage, Provider::Claude, true, later, &reads, Ok(reading())).await,
        Gate::Parked
    );
    assert_eq!(reads.load(Ordering::SeqCst), 1, "a Deny is not asked again");
    assert_eq!(
        usage
            .lock()
            .unwrap()
            .plan(Provider::Claude)
            .state
            .last_error,
        Some(PlanUsageError::new(Provider::Claude, PlanErrorKind::KeychainRefused).user_message())
    );

    usage.lock().unwrap().plan_mut(Provider::Claude).reset();
    assert_eq!(
        pass(&usage, Provider::Claude, true, later, &reads, Ok(reading())).await,
        Gate::Due
    );
}

/// A failure keeps the last good reading, and an expired sign-in says so
/// in its own words.
#[tokio::test]
async fn a_failure_keeps_the_last_reading_and_states_its_reason() {
    let usage = Mutex::new(UsageState::new());
    let reads = AtomicUsize::new(0);
    pass(&usage, Provider::Codex, true, NOW, &reads, Ok(reading())).await;
    pass(
        &usage,
        Provider::Codex,
        true,
        NOW + CADENCE,
        &reads,
        Err(PlanErrorKind::SignInExpired),
    )
    .await;
    let state = usage.lock().unwrap();
    let codex = &state.plan(Provider::Codex).state;
    assert_eq!(codex.summary, Some(reading()));
    assert_eq!(codex.last_updated, Some(NOW));
    assert_eq!(
        codex.last_error.as_deref(),
        Some("Codex's sign-in has expired — run it to refresh")
    );
}

#[tokio::test]
async fn a_throttled_read_waits_out_the_retry_after() {
    let usage = Mutex::new(UsageState::new());
    let reads = AtomicUsize::new(0);
    pass(
        &usage,
        Provider::Claude,
        true,
        NOW,
        &reads,
        Err(PlanErrorKind::RateLimited {
            retry_after_secs: Some(3 * CADENCE),
        }),
    )
    .await;
    assert_eq!(
        pass(
            &usage,
            Provider::Claude,
            true,
            NOW + CADENCE,
            &reads,
            Ok(reading())
        )
        .await,
        Gate::Wait(2 * CADENCE)
    );
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

/// Turned off while a read was in flight: the result is discarded.
#[tokio::test]
async fn a_result_that_lands_after_the_provider_was_turned_off_is_dropped() {
    let usage = Mutex::new(UsageState::new());
    poll(
        &usage,
        Provider::Claude,
        || true,
        |_| false,
        NOW,
        CADENCE,
        |_| async {
            usage.lock().unwrap().plan_mut(Provider::Claude).reset();
            identified(Provider::Claude, Ok(reading()), None)
        },
    )
    .await;
    let state = usage.lock().unwrap();
    let claude = &state.plan(Provider::Claude).state;
    assert!(claude.summary.is_none());
    assert!(claude.configured.is_absent());
}

/// The loop's shape: Claude first, then Codex. The operator turns Codex off
/// while Claude's reader is still waiting (a keychain prompt can hold it for
/// a minute). Codex's opt-in is asked at its own turn, so its sign-in is
/// never read and nothing is sent.
#[tokio::test]
async fn a_provider_turned_off_during_the_other_ones_read_is_not_read() {
    let usage = Mutex::new(UsageState::new());
    let codex_on = AtomicBool::new(true);
    poll(
        &usage,
        Provider::Claude,
        || true,
        |_| false,
        NOW,
        CADENCE,
        |_| async {
            codex_on.store(false, Ordering::SeqCst);
            identified(Provider::Claude, Ok(reading()), None)
        },
    )
    .await;
    let reads = AtomicUsize::new(0);
    let gate = poll(
        &usage,
        Provider::Codex,
        || codex_on.load(Ordering::SeqCst),
        |_| false,
        NOW,
        CADENCE,
        |_| async {
            reads.fetch_add(1, Ordering::SeqCst);
            identified(Provider::Codex, Ok(reading()), None)
        },
    )
    .await;
    assert_eq!(gate, Gate::Off);
    assert_eq!(reads.load(Ordering::SeqCst), 0, "Codex's sign-in was read");
}

#[test]
fn the_loop_sleeps_until_the_soonest_due_provider() {
    let mut claude = PlanSource::default();
    let mut codex = PlanSource::default();
    claude.account.poller_mut().begin(NOW - 100);
    codex.account.poller_mut().begin(NOW - 800);
    fn secs(sources: &[(bool, &PlanSource)]) -> u64 {
        next_wake(sources, NOW, CADENCE).as_secs()
    }
    assert_eq!(secs(&[(true, &claude), (true, &codex)]), CADENCE - 800);
    // An off or parked provider does not set the alarm.
    assert_eq!(secs(&[(true, &claude), (false, &codex)]), CADENCE - 100);
    assert_eq!(secs(&[(false, &claude), (false, &codex)]), CADENCE);
    codex.account.poller_mut().begin(NOW - 5 * CADENCE);
    assert_eq!(
        secs(&[(true, &claude), (true, &codex)]),
        1,
        "never a zero-length sleep"
    );
}

// ---- the view --------------------------------------------------------

/// A switch is noticed within a minute whatever the cadence, and only while a
/// provider whose sign-in can switch is on. Waking early reads nothing: the
/// gate still says how long to wait.
#[test]
fn the_loop_wakes_every_minute_only_while_a_borrowed_sign_in_is_on() {
    let mut usage = UsageState::new();
    for provider in Provider::ALL {
        usage
            .plan_mut(provider)
            .account
            .poller_mut()
            .begin(NOW - 100);
    }
    let secs = |inputs: PlanInputs, now: u64| loop_sleep(inputs, &usage, &[], now).as_secs();
    assert_eq!(secs(on(true, false), NOW), 60);
    assert_eq!(secs(on(false, true), NOW), 60);
    // Sooner than a minute stays sooner.
    assert_eq!(secs(on(true, false), NOW + CADENCE - 130), 30);
    let antigravity = PlanInputs {
        antigravity: true,
        ..PlanInputs::OFF
    };
    assert_eq!(secs(antigravity, NOW), CADENCE - 100);
    assert_eq!(secs(PlanInputs::OFF, NOW), CADENCE);
    assert_eq!(
        gate(true, usage.plan(Provider::Claude), NOW + 60, CADENCE),
        Gate::Wait(CADENCE - 160),
        "the early wake is not an early read"
    );
}

fn on(claude: bool, codex: bool) -> PlanInputs {
    PlanInputs {
        claude,
        codex,
        cadence_secs: CADENCE,
        ..PlanInputs::OFF
    }
}

#[test]
fn off_is_no_section_and_nothing_to_say() {
    let source = PlanSource::default();
    let off = view(Provider::Claude, &source, PlanInputs::OFF, NOW);
    assert!(off.sections.is_empty());
    assert!(!off.loading);
    assert!(off.warnings.iter().all(Value::is_null));
}

/// Each tile answers for its own provider.
#[test]
fn a_view_says_nothing_about_the_other_provider() {
    let source = PlanSource::default();
    let claude_on = on(true, false);
    let claude = view(Provider::Claude, &source, claude_on, NOW);
    assert_eq!(claude.sections.len(), 1);
    assert_eq!(
        view(Provider::Codex, &source, claude_on, NOW)
            .sections
            .len(),
        0
    );
}

/// A reading retained from before the toggle went off is not shown: the
/// preference is read at render time.
#[test]
fn a_provider_switched_off_shows_nothing_of_its_last_reading() {
    let mut claude = PlanSource::default();
    claude.state.succeeded(reading(), NOW, None);
    let off = view(Provider::Claude, &claude, PlanInputs::OFF, NOW);
    assert!(off.sections.is_empty());
}

#[test]
fn on_and_unanswered_reads_loading_not_a_dash() {
    let v = view(
        Provider::Claude,
        &PlanSource::default(),
        on(true, false),
        NOW,
    );
    assert!(v.loading);
    let plan = &v.sections[0];
    assert_eq!(plan["id"], CLAUDE_ID);
    assert_eq!(plan["label"], "Claude");
    assert_eq!(plan["value"], vm::LOADING_VALUE);
    assert_eq!(plan["metrics"], json!([]));
}

#[test]
fn a_failure_before_any_reading_is_a_dash_with_its_reason_in_the_header() {
    let mut codex = PlanSource::default();
    codex
        .state
        .failed("Codex not found — install it and sign in".into());
    let v = view(Provider::Codex, &codex, on(false, true), NOW);
    assert!(!v.loading);
    assert_eq!(v.sections[0]["id"], CODEX_ID);
    assert_eq!(v.sections[0]["value"], vm::NO_READING_VALUE);
    assert_eq!(v.sections[0]["metrics"], json!([]));
    assert_eq!(
        v.warnings[0]["text"],
        "⚠ Codex: Codex not found — install it and sign in"
    );
}

/// One row per plan, one meter per window, the verdict the tightest.
#[test]
fn a_reading_is_one_plan_row_with_a_meter_per_window() {
    let mut claude = PlanSource::default();
    let mut max = reading();
    max.plan = Some("Max".into());
    claude.state.succeeded(max, NOW, None);
    let v = view(Provider::Claude, &claude, on(true, false), NOW);
    let plan = &v.sections[0];
    assert_eq!(plan["label"], "Claude · Max");
    // The Fable week: 93% with 4 of 7 days gone runs out in ~7h 13m.
    assert_eq!(plan["value"], "out in ~7h 13m");
    assert_eq!(plan["valueColor"], color::hex(color::AMBER));
    assert_eq!(plan["color"], color::hex(color::RED), "the worst meter");
    assert!(plan["detail"]
        .as_str()
        .unwrap()
        .starts_with("Week · Fable is at 93%"));

    let metrics = plan["metrics"].as_array().unwrap();
    assert_eq!(metrics.len(), 2);
    assert_eq!(metrics[0]["label"], "5h");
    assert_eq!(metrics[0]["value"], "42%");
    assert_eq!(metrics[0]["fraction"], 0.42);
    assert_eq!(metrics[0]["color"], color::hex(color::GREEN));
    assert_eq!(metrics[0]["note"], "resets in 2h 14m · on pace for 76%");
    let tick = metrics[0]["pace"].as_f64().unwrap();
    assert!((tick - 166.0 / 300.0).abs() < 1e-9, "{tick}");
    assert!(metrics[0].get("span").is_none());
    assert_eq!(metrics[1]["label"], "Week · Fable");
    assert_eq!(metrics[1]["color"], color::hex(color::RED));
    assert!(v.warnings[0].is_null(), "a healthy section raises nothing");
}

/// The pace is the reading's, not the clock's: the tick stays put as time
/// passes, and past the stale edge there is no pace at all.
#[test]
fn pace_is_frozen_at_the_read_and_hidden_once_stale() {
    let mut claude = PlanSource::default();
    claude.state.succeeded(reading(), NOW, None);
    let later = view(Provider::Claude, &claude, on(true, false), NOW + CADENCE);
    let session = &later.sections[0]["metrics"][0];
    let tick = session["pace"].as_f64().unwrap();
    assert!((tick - 166.0 / 300.0).abs() < 1e-9, "{tick}");
    assert_eq!(session["note"], "resets in 1h 59m · on pace for 76%");

    let stale = view(
        Provider::Claude,
        &claude,
        on(true, false),
        NOW + 2 * CADENCE + 1,
    );
    let plan = &stale.sections[0];
    assert!(plan["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .all(|m| m["pace"].is_null()));
    assert_eq!(plan["value"], "resets in 2d 23h");
    assert_eq!(plan["valueColor"], color::hex(color::MUTED));
}

/// An Enterprise seat is a budget: one full-width meter, no pace, and no
/// "no windows" warning, because a spend is a reading.
#[tokio::test]
async fn a_budget_with_no_windows_is_a_reading_with_one_budget_meter() {
    let usage = Mutex::new(UsageState::new());
    pass(
        &usage,
        Provider::Claude,
        true,
        NOW,
        &AtomicUsize::new(0),
        Ok(enterprise()),
    )
    .await;
    let state = usage.lock().unwrap();
    let claude = state.plan(Provider::Claude);
    assert_eq!(claude.state.last_error, None);
    let v = view(Provider::Claude, claude, on(true, false), NOW);
    let plan = &v.sections[0];
    assert_eq!(plan["label"], "Claude · Enterprise");
    assert_eq!(plan["value"], "62% of budget");
    assert_eq!(plan["valueColor"], color::hex(color::GREEN));
    let budget = &plan["metrics"][0];
    assert_eq!(budget["label"], "Budget");
    assert_eq!(budget["value"], "$312 / $500 · 62%");
    assert_eq!(budget["span"], "full");
    assert!(budget["pace"].is_null());
    assert!(v.warnings[0].is_null());
}

/// An empty answer is the dash, and the header says why.
#[test]
fn an_empty_reading_is_a_dash_and_says_no_windows() {
    let mut codex = PlanSource::default();
    codex
        .state
        .succeeded(PlanUsage::default(), NOW, Some(NO_WINDOWS_MESSAGE.into()));
    let v = view(Provider::Codex, &codex, on(false, true), NOW);
    assert_eq!(v.sections[0]["value"], vm::NO_READING_VALUE);
    assert_eq!(v.sections[0]["metrics"], json!([]));
    assert!(v.warnings[0]["text"]
        .as_str()
        .unwrap()
        .contains(NO_WINDOWS_MESSAGE));
}

/// A Codex window with no stated length keeps its slot name, and has no pace.
#[test]
fn an_unstated_window_keeps_its_slot_label() {
    let mut codex = PlanSource::default();
    codex.state.succeeded(
        PlanUsage {
            plan: Some("plus".into()),
            windows: vec![PlanWindow {
                span: WindowSpan::Unstated(Slot::Secondary),
                scope: None,
                used_percent: 5.0,
                resets_at: None,
            }],
            spend: None,
        },
        NOW,
        None,
    );
    let v = view(Provider::Codex, &codex, on(false, true), NOW);
    assert_eq!(v.sections[0]["label"], "Codex · Plus");
    let metric = &v.sections[0]["metrics"][0];
    assert_eq!(metric["label"], "Secondary");
    assert_eq!(metric["value"], "5%");
    assert!(metric["pace"].is_null());
}

/// `noteShown` is Rust's decision that a note must be painted, and an absent
/// key is a note that stays a hover title.
#[test]
fn a_meter_muted_by_its_reset_carries_note_shown() {
    let metric = |note_shown| vm::Metric {
        label: "Budget".into(),
        value: "$85.00 / $85.00 \u{b7} 100%".into(),
        fraction: None,
        color: color::MUTED,
        pace: None,
        note: "reset since read".into(),
        note_shown,
        full: true,
    };
    let shown = metric_json(&metric(true));
    assert_eq!(shown["noteShown"], true);
    assert_eq!(shown["note"], "reset since read");
    assert!(metric_json(&metric(false)).get("noteShown").is_none());
}

/// The staleness warning sits at twice the cadence, so a longer cadence
/// does not warn permanently, and the clock is dated against the cadence.
#[test]
fn staleness_is_judged_against_the_plan_cadence() {
    let mut claude = PlanSource::default();
    claude.state.succeeded(reading(), NOW, None);
    let inside = view(
        Provider::Claude,
        &claude,
        on(true, false),
        NOW + 2 * CADENCE,
    );
    assert!(inside.warnings[0].is_null());
    let past = view(
        Provider::Claude,
        &claude,
        on(true, false),
        NOW + 2 * CADENCE + 1,
    );
    assert!(past.warnings[0]["text"]
        .as_str()
        .unwrap()
        .starts_with("⚠ Claude: stale"));
    assert_eq!(past.clocks.len(), 1);
}

#[test]
fn every_provider_in_all_is_wired_through_the_table_and_dashboard_scopes() {
    let mut section_ids = std::collections::BTreeSet::new();
    for provider in Provider::ALL {
        let m = meta(provider);
        assert!(
            section_ids.insert(m.section_id),
            "duplicate {}",
            m.section_id
        );
        assert_eq!(from_section_id(m.section_id), Some(provider));
        assert!(
            crate::dashboard::PLAN_ROW_IDS.contains(&m.section_id),
            "{} missing from PLAN_ROW_IDS",
            m.section_id
        );
        assert!(
            crate::dashboard::AI_ROW_IDS.contains(&m.section_id),
            "{} missing from AI_ROW_IDS",
            m.section_id
        );
        assert_eq!(
            crate::dashboard::vendor_of(m.section_id),
            Some(m.vendor_scope)
        );
        assert_eq!(
            crate::dashboard::vendor_title(m.vendor_scope),
            m.settings_title
        );
        let mut settings = store::Settings::default();
        (m.set_enabled)(&mut settings, true);
        let mut usage = UsageState::new();
        usage.plan_mut(provider).reset();
    }
    assert_eq!(from_section_id("not-a-plan"), None);
}

#[test]
fn healthy_providers_read_at_once_on_relaunch_while_backoffs_wait() {
    for provider in Provider::ALL {
        let mut usage = UsageState::new();
        let mut schedules = Schedules::default();
        schedules.set(
            provider,
            Schedule {
                last_attempt: Some(NOW - 300),
                rate_limited: 0,
                not_before: None,
                last_was_rate_limited: false,
                ..Default::default()
            },
        );
        let lines = restore(&mut usage, &schedules, NOW, CADENCE);
        assert!(lines.is_empty(), "no spurious dropped-wait line: {lines:?}");
        assert_eq!(
            gate(true, usage.plan(provider), NOW, CADENCE),
            Gate::Due,
            "{provider:?} reads at once on relaunch when not backed off"
        );

        let mut backed_off = UsageState::new();
        schedules.set(
            provider,
            Schedule {
                last_attempt: Some(NOW - 300),
                rate_limited: 1,
                not_before: Some(NOW + 600),
                last_was_rate_limited: true,
                ..Default::default()
            },
        );
        assert!(restore(&mut backed_off, &schedules, NOW, CADENCE).is_empty());
        assert_eq!(
            gate(true, backed_off.plan(provider), NOW, CADENCE),
            Gate::Wait(600)
        );
    }
}

#[test]
fn a_restored_wait_says_next_read_in_instead_of_reading() {
    let mut usage = UsageState::new();
    let mut schedules = Schedules::default();
    schedules.set(
        Provider::Codex,
        Schedule {
            last_attempt: None,
            rate_limited: 0,
            not_before: Some(NOW + 420),
            last_was_rate_limited: false,
            ..Default::default()
        },
    );
    restore(&mut usage, &schedules, NOW, CADENCE);

    let waiting = view(
        Provider::Codex,
        usage.plan(Provider::Codex),
        on(false, true),
        NOW,
    );
    assert!(
        !waiting.loading,
        "sleeping on a wait is not actively reading"
    );
    assert_eq!(waiting.sections[0]["value"], "next read in 7m");

    // Once the wait expires (or while a read is actually in flight), it says reading…
    let due = view(
        Provider::Codex,
        usage.plan(Provider::Codex),
        on(false, true),
        NOW + 420,
    );
    assert!(due.loading);
    assert_eq!(due.sections[0]["value"], vm::LOADING_VALUE);

    usage
        .plan_mut(Provider::Codex)
        .account
        .poller_mut()
        .begin(NOW);
    let in_flight = view(
        Provider::Codex,
        usage.plan(Provider::Codex),
        on(false, true),
        NOW,
    );
    assert!(in_flight.loading);
    assert_eq!(in_flight.sections[0]["value"], vm::LOADING_VALUE);
}

// ---- whose reading it is ---------------------------------------------

/// Signs Claude Code in as `account` under `home`.
fn sign_in(home: &Path, account: &str) {
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::write(
        home.join(".claude").join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"tok-1"}}"#,
    )
    .unwrap();
    std::fs::write(
        home.join(".claude.json"),
        format!(
            r#"{{"oauthAccount":{{"planDisplayName":"Ultra","accountUuid":"{account}","organizationUuid":"org-1"}}}}"#
        ),
    )
    .unwrap();
}

/// Claude Code stays signed in under `home`, and its profile names no account.
fn unname(home: &Path) {
    std::fs::write(home.join(".claude.json"), "{}").unwrap();
}

fn print(account: &str) -> Fingerprint {
    subscription::identity::fingerprint(Provider::Claude, [account, "org-1"]).unwrap()
}

/// Anthropic's usage endpoint, answering with one five-hour window and calling
/// `during` while the request is out.
async fn anthropic(during: impl Fn() + Send + Sync + 'static) -> (wiremock::MockServer, Clients) {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::path("/api/oauth/usage"))
        .respond_with(move |_: &wiremock::Request| {
            during();
            wiremock::ResponseTemplate::new(200)
                .set_body_raw(r#"{"five_hour":{"utilization":42}}"#, "application/json")
        })
        .mount(&server)
        .await;
    let clients = Clients {
        claude: subscription::claude::Client::with_base_url(&server.uri()),
        codex: subscription::codex::Client::with_base_url(&server.uri()),
    };
    (server, clients)
}

async fn requests(server: &wiremock::MockServer) -> usize {
    server.received_requests().await.unwrap().len()
}

/// One whole Claude pass, as the loop makes it.
async fn claude_pass<M: Machine>(
    usage: &Mutex<UsageState>,
    machine: &Arc<M>,
    clients: &Clients,
    now: u64,
) -> Gate {
    claude_pass_with(usage, machine, clients, None, now).await
}

/// [`claude_pass`] with Claude Code's status-line file in `dir`.
async fn claude_pass_with<M: Machine>(
    usage: &Mutex<UsageState>,
    machine: &Arc<M>,
    clients: &Clients,
    dir: Option<&Path>,
    now: u64,
) -> Gate {
    poll_signed_in(
        usage,
        machine,
        clients,
        Provider::Claude,
        dir,
        || true,
        |_| false,
        at(now),
        CADENCE,
    )
    .await
}

/// Negative controls: reset no schedule in `Account::note` and the pass after
/// the switch waits out the old cadence; clear no figures in `PlanSource::note`
/// and the 503 leaves the first account's on the card.
#[tokio::test]
async fn an_account_switch_drops_the_old_reading_and_reads_again() {
    let home = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-1");
    let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
    let (server, clients) = anthropic(|| {}).await;
    let usage = Mutex::new(UsageState::new());

    assert_eq!(
        claude_pass(&usage, &machine, &clients, NOW).await,
        Gate::Due
    );
    {
        let mut state = usage.lock().unwrap();
        let claude = state.plan_mut(Provider::Claude);
        let held = claude.state.summary.as_ref().expect("a reading");
        assert_eq!(held.plan.as_deref(), Some("Ultra"));
        assert_eq!(claude.account.identity().fingerprint, Some(print("acct-1")));
        assert_eq!(claude.account.identity().since, Some(NOW));
        claude.status_line = Some(status_line(120));
    }
    // The same account a minute later: noted, and nothing is sent.
    assert_eq!(
        claude_pass(&usage, &machine, &clients, NOW + 60).await,
        Gate::Wait(CADENCE - 60)
    );
    assert_eq!(requests(&server).await, 1);

    sign_in(home.path(), "acct-2");
    // Failing, so a figure left on the card is the old account's.
    server.reset().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(503))
        .mount(&server)
        .await;
    assert_eq!(
        claude_pass(&usage, &machine, &clients, NOW + 120).await,
        Gate::Due,
        "not the old account's cadence"
    );
    assert_eq!(
        requests(&server).await,
        1,
        "one request, for the new account"
    );
    let state = usage.lock().unwrap();
    let claude = state.plan(Provider::Claude);
    assert_eq!(claude.state.summary, None, "the old account's figures");
    assert_eq!(claude.state.last_updated, None);
    assert_eq!(claude.status_line, None);
    assert!(
        claude.state.configured.is_present(),
        "a switch is not \"isn't set up\""
    );
    assert_eq!(claude.account.identity().fingerprint, Some(print("acct-2")));
    assert_eq!(claude.account.identity().since, Some(NOW + 120));
}

/// Signs Codex in as `account` under `home`. The id_token's payload is
/// `{"https://api.openai.com/auth":{"chatgpt_user_id":"user-1"}}`.
fn sign_in_codex(home: &Path, account: &str) {
    let id_token =
        "e30.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF91c2VyX2lkIjoidXNlci0xIn19.sig";
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::fs::write(
        home.join(".codex").join("auth.json"),
        format!(
            r#"{{"tokens":{{"id_token":"{id_token}","access_token":"tok-1","account_id":"{account}"}}}}"#
        ),
    )
    .unwrap();
}

/// The same for Codex, whose account is in `auth.json`. Negative control: name
/// no Codex account in `machine::identity_of` and the second pass waits.
#[tokio::test]
async fn a_codex_account_switch_drops_the_old_reading_and_reads_again() {
    let home = tempfile::tempdir().unwrap();
    sign_in_codex(home.path(), "acct-1");
    let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::path("/backend-api/wham/usage"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_raw(
            r#"{"plan_type":"plus","rate_limit":{"primary_window":{"used_percent":18}}}"#,
            "application/json",
        ))
        .mount(&server)
        .await;
    let clients = Clients {
        claude: subscription::claude::Client::with_base_url(&server.uri()),
        codex: subscription::codex::Client::with_base_url(&server.uri()),
    };
    let usage = Mutex::new(UsageState::new());
    let codex_pass = |now: u64| {
        poll_signed_in(
            &usage,
            &machine,
            &clients,
            Provider::Codex,
            None,
            || true,
            |_| false,
            at(now),
            CADENCE,
        )
    };
    let print = |account: &str| {
        let print = subscription::identity::fingerprint(Provider::Codex, [account, "user-1"]);
        assert!(print.is_some());
        print
    };

    assert_eq!(codex_pass(NOW).await, Gate::Due);
    {
        let state = usage.lock().unwrap();
        let codex = state.plan(Provider::Codex);
        assert!(codex.state.summary.is_some());
        assert_eq!(codex.account.identity().fingerprint, print("acct-1"));
    }

    sign_in_codex(home.path(), "acct-2");
    // Failing, so a figure left on the card is the old account's.
    server.reset().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(503))
        .mount(&server)
        .await;
    assert_eq!(codex_pass(NOW + 60).await, Gate::Due);
    assert_eq!(
        requests(&server).await,
        1,
        "one request, for the new account"
    );
    let state = usage.lock().unwrap();
    let codex = state.plan(Provider::Codex);
    assert_eq!(codex.state.summary, None, "the old account's figures");
    assert_eq!(codex.account.identity().fingerprint, print("acct-2"));
    assert_eq!(codex.account.identity().since, Some(NOW + 60));
}

/// Back on an account inside the wait it was told: nothing is sent, and the
/// card gives the 429 as the reason rather than only a time. Negative control:
/// drop `say_rate_limited` from `PlanSource::note` and there is no sentence.
#[tokio::test]
async fn an_account_back_inside_its_429_wait_is_not_asked_and_its_card_says_why() {
    let home = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-1");
    let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(429).insert_header("retry-after", "7200"))
        .mount(&server)
        .await;
    let usage = Mutex::new(UsageState::new());
    let clients = Clients {
        claude: subscription::claude::Client::with_base_url(&server.uri()),
        codex: subscription::codex::Client::with_base_url(&server.uri()),
    };
    claude_pass(&usage, &machine, &clients, NOW).await;

    server.reset().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_raw(r#"{"five_hour":{"utilization":42}}"#, "application/json"),
        )
        .mount(&server)
        .await;
    sign_in(home.path(), "acct-2");
    claude_pass(&usage, &machine, &clients, NOW + 60).await;
    assert!(usage
        .lock()
        .unwrap()
        .plan(Provider::Claude)
        .state
        .summary
        .is_some());

    sign_in(home.path(), "acct-1");
    assert_eq!(
        claude_pass(&usage, &machine, &clients, NOW + 120).await,
        Gate::Wait(7_200 - 120)
    );
    assert_eq!(requests(&server).await, 1, "acct-2's one");
    let state = usage.lock().unwrap();
    let claude = state.plan(Provider::Claude);
    assert_eq!(claude.state.summary, None, "acct-2's figures");
    let throttled = failure(PlanErrorKind::RateLimited {
        retry_after_secs: None,
    });
    assert_eq!(claude.state.last_error, Some(throttled.user_message()));
}

/// The new account's first read is refused, so its card asks the status line,
/// whose file is still the old account's. Negative control: accept every line in
/// `Account::accepts_status_line` and the first check has a `Week`.
#[tokio::test]
async fn after_a_switch_only_a_status_line_written_since_is_shown() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-1");
    let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
    let (server, clients) = anthropic(|| {}).await;
    let usage = Mutex::new(UsageState::new());
    claude_pass(&usage, &machine, &clients, NOW).await;

    write_status_line(data.path(), NOW + 100);
    sign_in(home.path(), "acct-2");
    server.reset().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(429))
        .mount(&server)
        .await;
    claude_pass(&usage, &machine, &clients, NOW + 120).await;
    let shown = |now: u64| {
        refresh_status_line(&usage, true, Some(data.path()), now);
        let state = usage.lock().unwrap();
        let claude = state.plan(Provider::Claude);
        assert!(claude.is_rate_limited());
        labels(&view(Provider::Claude, claude, CLAUDE_ON, now).sections[0])
    };
    assert!(shown(NOW + 130).is_empty(), "the old account's figures");

    for written_at in [NOW + 120, NOW + 150] {
        write_status_line(data.path(), written_at);
        assert_eq!(shown(NOW + 160), ["Week"], "{written_at}");
    }
}

/// The account is looked at once a minute and the file at every render. A line
/// the next account writes before the next look is not the card's, and the line
/// already held stays meanwhile.
#[tokio::test]
async fn a_status_line_written_between_a_switch_and_the_next_look_is_never_shown() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-1");
    let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
    let (server, clients) = anthropic(|| {}).await;
    server.reset().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(429))
        .mount(&server)
        .await;
    let usage = Mutex::new(UsageState::new());
    // When the line on the card was written, as its own note says it.
    let shown = |now: u64| {
        refresh_status_line(&usage, true, Some(data.path()), now);
        let state = usage.lock().unwrap();
        let shown = view(
            Provider::Claude,
            state.plan(Provider::Claude),
            CLAUDE_ON,
            now,
        );
        shown.sections[0]["source"].as_str().map(str::to_owned)
    };
    let written = |ago: &str| {
        Some(format!(
            "Figures from Claude Code's status line, written {ago} ago."
        ))
    };
    write_status_line(data.path(), NOW);
    claude_pass_with(&usage, &machine, &clients, Some(data.path()), NOW).await;
    assert_eq!(shown(NOW + 10), written("10s"), "a normal line, at once");

    sign_in(home.path(), "acct-2");
    write_status_line(data.path(), NOW + 30);
    assert_eq!(shown(NOW + 40), written("40s"), "acct-1's own, still");

    claude_pass_with(&usage, &machine, &clients, Some(data.path()), NOW + 60).await;
    assert_eq!(shown(NOW + 70), None, "whose it was is not known");

    write_status_line(data.path(), NOW + 90);
    assert_eq!(shown(NOW + 100), None, "not before the next look");
    claude_pass_with(&usage, &machine, &clients, Some(data.path()), NOW + 120).await;
    assert_eq!(shown(NOW + 130), written("40s"));
}

/// Claude Code rewrites the file every few seconds while it is in use, so at a
/// render it is nearly always newer than the last look. With no switch that costs
/// the card its newest minute and nothing else. Negative control: read the file
/// at renders alone and the card stays on the first line.
#[tokio::test]
async fn a_status_line_in_constant_use_is_at_most_a_look_behind() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-1");
    let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
    let (_server, clients) = anthropic(|| {}).await;
    let usage = Mutex::new(UsageState::new());
    for look in [NOW, NOW + 60, NOW + 120] {
        write_status_line(data.path(), look);
        claude_pass_with(&usage, &machine, &clients, Some(data.path()), look).await;
        for later in [3, 30, 59] {
            write_status_line(data.path(), look + later);
            refresh_status_line(&usage, true, Some(data.path()), look + later);
            let held = usage.lock().unwrap().plan(Provider::Claude).status_line;
            assert_eq!(held.map(|line| line.written_at), Some(look));
        }
    }
}

/// A machine that fails the test if it is asked anything. It counts as well as
/// panics, because a panic on the blocking pool is only a failed read.
#[derive(Default)]
struct Untouchable(AtomicUsize);

impl Untouchable {
    fn touched(&self) -> ! {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("something was read")
    }
}

impl Machine for Untouchable {
    fn claude_token(
        &self,
        _: &subscription::keychain::KeychainRefusal,
    ) -> Result<subscription::AccessToken, PlanErrorKind> {
        self.touched()
    }
    fn claude_profile(&self) -> Option<subscription::claude::Profile> {
        self.touched()
    }
    fn codex_login(&self) -> Result<subscription::codex::Login, PlanErrorKind> {
        self.touched()
    }
    fn codex_fingerprint(&self) -> Option<Fingerprint> {
        self.touched()
    }
}

/// Negative control: ask before the opt-in in `note_identity` and the count
/// is 2.
#[tokio::test]
async fn a_provider_that_is_off_never_asks_for_an_identity() {
    let usage = Mutex::new(UsageState::new());
    let machine = Arc::new(Untouchable::default());
    for provider in [Provider::Claude, Provider::Codex] {
        let gate = poll_signed_in(
            &usage,
            &machine,
            &Clients::default(),
            provider,
            None,
            || false,
            |_| false,
            at(NOW),
            CADENCE,
        )
        .await;
        assert_eq!(gate, Gate::Off);
    }
    assert_eq!(machine.0.load(Ordering::SeqCst), 0);
}

/// A machine whose operator turns the provider off while its profile is being
/// read, as `apply_plan_usage` does: the store first, then the reset.
struct TurnedOffMeanwhile {
    on: Arc<AtomicBool>,
    usage: Arc<Mutex<UsageState>>,
    usage_was_free: AtomicBool,
    signed_in_reads: AtomicUsize,
}

impl Machine for TurnedOffMeanwhile {
    fn claude_token(
        &self,
        _: &subscription::keychain::KeychainRefusal,
    ) -> Result<subscription::AccessToken, PlanErrorKind> {
        self.signed_in_reads.fetch_add(1, Ordering::SeqCst);
        Err(PlanErrorKind::NotSignedIn)
    }
    fn claude_profile(&self) -> Option<subscription::claude::Profile> {
        self.on.store(false, Ordering::SeqCst);
        if let Ok(mut usage) = self.usage.try_lock() {
            self.usage_was_free.store(true, Ordering::SeqCst);
            usage.plan_mut(Provider::Claude).reset();
        }
        Some(subscription::claude::Profile {
            plan_name: None,
            fingerprint: Some(print("acct-1")),
        })
    }
    fn codex_login(&self) -> Result<subscription::codex::Login, PlanErrorKind> {
        Err(PlanErrorKind::NotSignedIn)
    }
    fn codex_fingerprint(&self) -> Option<Fingerprint> {
        None
    }
}

/// Negative control: note the answer without comparing generations and an
/// off provider has an identity again.
#[tokio::test]
async fn an_identity_read_while_the_provider_is_turned_off_is_dropped() {
    let on = Arc::new(AtomicBool::new(true));
    let usage = Arc::new(Mutex::new(UsageState::new()));
    let machine = Arc::new(TurnedOffMeanwhile {
        on: Arc::clone(&on),
        usage: Arc::clone(&usage),
        usage_was_free: AtomicBool::new(false),
        signed_in_reads: AtomicUsize::new(0),
    });
    note_identity(
        &usage,
        &machine,
        Provider::Claude,
        None,
        || on.load(Ordering::SeqCst),
        NOW,
    )
    .await;
    assert!(
        machine.usage_was_free.load(Ordering::SeqCst),
        "the profile was read under the usage lock"
    );
    assert_eq!(
        usage
            .lock()
            .unwrap()
            .plan(Provider::Claude)
            .account
            .identity(),
        Identity::default()
    );

    // The whole pass: the sign-in is not read after it.
    on.store(true, Ordering::SeqCst);
    let gate = poll_signed_in(
        &usage,
        &machine,
        &Clients::default(),
        Provider::Claude,
        None,
        || on.load(Ordering::SeqCst),
        |_| false,
        at(NOW),
        CADENCE,
    )
    .await;
    assert_eq!(gate, Gate::Off);
    assert_eq!(machine.signed_in_reads.load(Ordering::SeqCst), 0);
}

/// Turning a provider off forgets whose it was, here and in the file.
#[tokio::test]
async fn a_provider_turned_off_forgets_its_identity_and_the_file_does_too() {
    let dir = tempfile::tempdir().unwrap();
    let usage = Mutex::new(UsageState::new());
    let (mut persistence, _) =
        SchedulePersistence::open(Some(dir.path().to_path_buf()), &usage, NOW, CADENCE);
    let saved = || subscription::schedule::load(dir.path()).claude;
    usage
        .lock()
        .unwrap()
        .plan_mut(Provider::Claude)
        .account
        .note(Some(print("acct-1")), false, NOW);
    persistence.persist(&usage);
    assert_eq!(saved().identity, Some(print("acct-1")));

    let reads = AtomicUsize::new(0);
    let gate = pass(&usage, Provider::Claude, false, NOW, &reads, Ok(reading())).await;
    assert_eq!(gate, Gate::Off);
    persistence.persist(&usage);
    assert_eq!(saved(), Schedule::default());
}

/// Who it was and since when outlive a relaunch, whatever became of the wait,
/// and the file holds neither ID. Negative control: restore the identity only
/// beside a wait that was kept.
#[test]
fn an_identity_survives_a_relaunch_even_when_the_wait_does_not() {
    let year = 365 * 24 * 3_600;
    for not_before in [None, Some(NOW + 600), Some(NOW + year)] {
        let dir = tempfile::tempdir().unwrap();
        let mut schedules = Schedules::default();
        schedules.set(
            Provider::Claude,
            Schedule {
                not_before,
                identity: Some(print("acct-1")),
                identity_since: Some(NOW - 500),
                ..Schedule::default()
            },
        );
        subscription::schedule::save(dir.path(), &schedules).unwrap();
        let usage = Mutex::new(UsageState::new());
        let (mut persistence, _) =
            SchedulePersistence::open(Some(dir.path().to_path_buf()), &usage, NOW, CADENCE);
        persistence.persist(&usage);
        let claude = subscription::schedule::load(dir.path()).claude;
        assert_eq!(claude.identity, Some(print("acct-1")), "{not_before:?}");
        assert_eq!(claude.identity_since, Some(NOW - 500), "{not_before:?}");
        let mut state = usage.lock().unwrap();
        let account = &mut state.plan_mut(Provider::Claude).account;
        assert!(!account.note(Some(print("acct-1")), false, NOW));
        assert_eq!(
            account.identity().since,
            Some(NOW - 500),
            "seen since then, not now"
        );
    }
}

/// Signed in as someone else while Solador was closed: the saved wait was the
/// old account's.
#[tokio::test]
async fn an_account_switched_while_closed_does_not_wait_out_the_old_ones_429() {
    let home = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-2");
    let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
    let (_server, clients) = anthropic(|| {}).await;
    let usage = Mutex::new(UsageState::new());
    let mut schedules = Schedules::default();
    schedules.set(
        Provider::Claude,
        Schedule {
            rate_limited: 2,
            not_before: Some(NOW + 3_600),
            last_was_rate_limited: true,
            identity: Some(print("acct-1")),
            identity_since: Some(NOW - 500),
            ..Schedule::default()
        },
    );
    restore(&mut usage.lock().unwrap(), &schedules, NOW, CADENCE);
    assert_eq!(
        claude_pass(&usage, &machine, &clients, NOW).await,
        Gate::Due
    );
    let state = usage.lock().unwrap();
    let claude = state.plan(Provider::Claude);
    assert!(claude.state.summary.is_some());
    assert_eq!(claude.schedule().rate_limited, 0);
}

/// Only the operator un-parks a refused keychain: a switch, or an account first
/// seen after figures nobody was named for, drops the figures and nothing else.
#[tokio::test]
async fn a_parked_provider_stays_parked_through_an_account_switch() {
    for held in [Some(print("acct-1")), None] {
        a_parked_provider_stays_parked_when_acct_2_is_seen_after(held).await;
    }
}

async fn a_parked_provider_stays_parked_when_acct_2_is_seen_after(held: Option<Fingerprint>) {
    let home = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-2");
    let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
    let (server, clients) = anthropic(|| {}).await;
    let usage = Mutex::new(UsageState::new());
    let refused = failure(PlanErrorKind::KeychainRefused);
    {
        let mut state = usage.lock().unwrap();
        let claude = state.plan_mut(Provider::Claude);
        claude.state.succeeded(reading(), NOW - 60, None);
        claude.account.note(held, false, NOW - 60);
        claude.park_for_test();
        claude.state.failed(refused.user_message());
        claude.status_line = Some(status_line(120));
    }
    assert_eq!(
        claude_pass(&usage, &machine, &clients, NOW).await,
        Gate::Parked
    );
    assert_eq!(requests(&server).await, 0);
    let state = usage.lock().unwrap();
    let claude = state.plan(Provider::Claude);
    assert_eq!(claude.state.summary, None, "the old account's figures");
    assert_eq!(claude.state.last_updated, None);
    assert_eq!(claude.status_line, None, "nor its status line's");
    assert_eq!(claude.state.last_error, Some(refused.user_message()));
    assert_eq!(claude.account.identity().fingerprint, Some(print("acct-2")));
}

/// Switched while the request was out: that pass fails and says why, and the
/// next one, inside the cadence, reads the new account and stops saying it.
#[tokio::test]
async fn a_mid_read_switch_fails_once_and_the_next_pass_reads_again() {
    let home = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-1");
    let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
    let path = home.path().to_path_buf();
    let (server, clients) = anthropic(move || sign_in(&path, "acct-2")).await;
    let usage = Mutex::new(UsageState::new());

    claude_pass(&usage, &machine, &clients, NOW).await;
    {
        let state = usage.lock().unwrap();
        let claude = state.plan(Provider::Claude);
        assert_eq!(claude.state.summary, None);
        assert_eq!(
            claude.state.last_error,
            Some(failure(PlanErrorKind::AccountChanged).user_message())
        );
    }
    assert_eq!(
        claude_pass(&usage, &machine, &clients, NOW + 60).await,
        Gate::Due
    );
    assert_eq!(requests(&server).await, 2);
    let state = usage.lock().unwrap();
    let claude = state.plan(Provider::Claude);
    assert!(claude.state.summary.is_some());
    assert_eq!(claude.state.last_error, None, "the sentence is gone");
    assert_eq!(claude.account.identity().fingerprint, Some(print("acct-2")));
}

/// A change during the read that the next look does not count as a switch: the
/// card says it will read it again, so the next pass does. Negative control: give
/// `AccountChanged` the cadence in `Poller::settle` and every second pass waits.
#[tokio::test]
async fn a_mid_read_change_that_is_no_switch_afterwards_is_read_again_on_the_next_pass() {
    // Signed in as, what the request's time changes it to, and what the next
    // pass finds. `None` is a profile that names nobody.
    for [before, during, after] in [
        [None, Some("acct-2"), Some("acct-2")],
        [Some("acct-1"), None, None],
        [Some("acct-1"), None, Some("acct-1")],
        [Some("acct-1"), Some("acct-2"), Some("acct-1")],
    ] {
        let case = format!("{before:?} -> {during:?} -> {after:?}");
        let name = |home: &Path, account: Option<&str>| match account {
            Some(account) => sign_in(home, account),
            None => unname(home),
        };
        let home = tempfile::tempdir().unwrap();
        sign_in(home.path(), "acct-1");
        name(home.path(), before);
        let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
        let (path, first) = (home.path().to_path_buf(), AtomicBool::new(true));
        let (server, clients) = anthropic(move || {
            if first.swap(false, Ordering::SeqCst) {
                name(&path, during);
            }
        })
        .await;
        let usage = Mutex::new(UsageState::new());

        claude_pass(&usage, &machine, &clients, NOW).await;
        assert_eq!(
            usage
                .lock()
                .unwrap()
                .plan(Provider::Claude)
                .state
                .last_error,
            Some(failure(PlanErrorKind::AccountChanged).user_message()),
            "{case}"
        );
        name(home.path(), after);
        assert_eq!(
            claude_pass(&usage, &machine, &clients, NOW + 60).await,
            Gate::Due,
            "{case}"
        );
        assert_eq!(requests(&server).await, 2, "{case}");
        let state = usage.lock().unwrap();
        let claude = state.plan(Provider::Claude);
        assert_eq!(claude.state.last_updated, Some(NOW + 60), "{case}");
        assert_eq!(claude.state.last_error, None, "{case}");
        assert_eq!(
            claude.account.identity().fingerprint,
            after.map(print),
            "{case}"
        );
    }
}

/// Nobody is named at either end of the read, so the figures are nobody's and
/// shown as that, rather than refused under a sentence that is not true.
#[tokio::test]
async fn a_known_account_that_stops_being_named_gives_figures_that_are_nobodys() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-1");
    let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
    let (_server, clients) = anthropic(|| {}).await;
    let usage = Mutex::new(UsageState::new());
    let (mut persistence, _) =
        SchedulePersistence::open(Some(data.path().to_path_buf()), &usage, NOW, CADENCE);
    let mut saved = || {
        persistence.persist(&usage);
        let claude = subscription::schedule::load(data.path()).claude;
        (claude.identity, claude.identity_since)
    };
    claude_pass(&usage, &machine, &clients, NOW).await;
    assert_eq!(saved(), (Some(print("acct-1")), Some(NOW)));

    // A look alone changes nothing: one unreadable profile is not a sign-out.
    unname(home.path());
    claude_pass(&usage, &machine, &clients, NOW + 60).await;
    assert_eq!(saved(), (Some(print("acct-1")), Some(NOW)));

    claude_pass(&usage, &machine, &clients, NOW + CADENCE).await;
    assert_eq!(saved(), (None, None));
    let state = usage.lock().unwrap();
    let claude = state.plan(Provider::Claude);
    assert!(claude.state.summary.is_some());
    assert_eq!(claude.state.last_updated, Some(NOW + CADENCE));
    assert_eq!(claude.state.last_error, None);
}

/// Figures read while nobody was named are not the next account's. Negative
/// control: adopt the first account seen without looking for a held reading.
#[tokio::test]
async fn figures_nobody_was_named_for_are_not_adopted_by_the_next_account() {
    let home = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-1");
    unname(home.path());
    let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
    let (server, clients) = anthropic(|| {}).await;
    let usage = Mutex::new(UsageState::new());
    claude_pass(&usage, &machine, &clients, NOW).await;
    {
        let mut state = usage.lock().unwrap();
        let claude = state.plan_mut(Provider::Claude);
        assert!(claude.state.summary.is_some());
        assert_eq!(claude.account.identity(), Identity::default());
        claude.status_line = Some(status_line(120));
    }

    sign_in(home.path(), "acct-2");
    // Failing, so a figure left on the card is the unattributed one.
    server.reset().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(503))
        .mount(&server)
        .await;
    assert_eq!(
        claude_pass(&usage, &machine, &clients, NOW + 60).await,
        Gate::Due
    );
    assert_eq!(requests(&server).await, 1);
    let state = usage.lock().unwrap();
    let claude = state.plan(Provider::Claude);
    assert_eq!(claude.state.summary, None);
    assert_eq!(claude.state.last_updated, None);
    assert_eq!(claude.status_line, None);
    assert_eq!(claude.account.identity().fingerprint, Some(print("acct-2")));
}

/// A schedule file from before accounts were kept: the first one seen has no
/// figures to clear, and the 429 wait may well be its own. Negative control:
/// treat every first account as a switch and the wait is gone.
#[tokio::test]
async fn the_first_account_seen_keeps_a_restored_429_wait_when_no_reading_is_held() {
    let home = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-2");
    let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
    let (server, clients) = anthropic(|| {}).await;
    let usage = Mutex::new(UsageState::new());
    let mut schedules = Schedules::default();
    schedules.set(
        Provider::Claude,
        Schedule {
            rate_limited: 2,
            not_before: Some(NOW + 3_600),
            last_was_rate_limited: true,
            ..Schedule::default()
        },
    );
    restore(&mut usage.lock().unwrap(), &schedules, NOW, CADENCE);
    assert_eq!(
        claude_pass(&usage, &machine, &clients, NOW).await,
        Gate::Wait(3_600)
    );
    assert_eq!(requests(&server).await, 0);
    let state = usage.lock().unwrap();
    let claude = state.plan(Provider::Claude);
    assert!(claude.is_rate_limited());
    assert_eq!(claude.schedule().rate_limited, 2);
    assert_eq!(claude.account.identity().fingerprint, Some(print("acct-2")));
}

/// A finished reading that names another account than the card's is refused.
/// Negative control: drop the `accepts` check in `Account::settle` and the second
/// account's figures land on the first one's card.
#[tokio::test]
async fn a_reading_for_another_account_is_refused_and_the_first_one_is_adopted() {
    let usage = Mutex::new(UsageState::new());
    let land = |now: u64, whose: Option<Fingerprint>| {
        poll(
            &usage,
            Provider::Claude,
            || true,
            |_| false,
            now,
            CADENCE,
            move |_| async move { identified(Provider::Claude, Ok(reading()), whose) },
        )
    };
    // No identity was known, so the reading's own is the card's from here on.
    land(NOW, Some(print("acct-1"))).await;
    let updated = || {
        let state = usage.lock().unwrap();
        let claude = state.plan(Provider::Claude);
        assert_eq!(claude.account.identity().fingerprint, Some(print("acct-1")));
        assert_eq!(claude.account.identity().since, Some(NOW));
        (claude.state.last_updated, claude.state.last_error.clone())
    };
    assert_eq!(updated(), (Some(NOW), None));
    let changed = failure(PlanErrorKind::AccountChanged).user_message();
    land(NOW + CADENCE, Some(print("acct-2"))).await;
    assert_eq!(updated(), (Some(NOW), Some(changed)));
    land(NOW + 2 * CADENCE, Some(print("acct-1"))).await;
    assert_eq!(updated(), (Some(NOW + 2 * CADENCE), None));
}

/// Antigravity names no account, so one in its part of the file (which Solador
/// never writes) must not make every reading someone else's.
#[tokio::test]
async fn antigravity_has_no_identity_whatever_the_file_says() {
    let usage = Mutex::new(UsageState::new());
    let mut schedules = Schedules::default();
    schedules.set(
        Provider::Antigravity,
        Schedule {
            identity: Some(print("acct-1")),
            identity_since: Some(NOW),
            ..Schedule::default()
        },
    );
    restore(&mut usage.lock().unwrap(), &schedules, NOW, CADENCE);
    let restored = snapshot(&usage.lock().unwrap()).antigravity;
    assert_eq!(restored.identity, None);
    let reads = AtomicUsize::new(0);
    pass(
        &usage,
        Provider::Antigravity,
        true,
        NOW,
        &reads,
        Ok(reading()),
    )
    .await;
    let state = usage.lock().unwrap();
    let antigravity = state.plan(Provider::Antigravity);
    assert_eq!(antigravity.state.last_error, None);
    assert!(antigravity.state.summary.is_some());
    assert_eq!(antigravity.schedule().identity, None);
}

// MARK: a host's report

const HOST_HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn host_report(reading: Option<PlanUsage>, error: Option<PlanErrorKind>) -> Report {
    Report {
        provider: Provider::Claude,
        fingerprint: Fingerprint::parse(HOST_HEX),
        interval_secs: 900,
        reading: reading.map(|usage| Timed {
            usage,
            read_at: NOW,
        }),
        status_line: None,
        error,
    }
}

#[test]
fn a_hosts_report_becomes_a_source_for_that_host() {
    let id = uuid::Uuid::nil();
    let mut report = host_report(Some(enterprise()), Some(PlanErrorKind::KeychainRefused));
    report.status_line = Some(Timed {
        usage: reading(),
        read_at: NOW - 30,
    });
    let source = host_source(&id, "studio-mac", &report);
    assert_eq!(
        source.machine,
        MachineRef::Host {
            id: id.to_string(),
            name: "studio-mac".into()
        }
    );
    assert!(source.key.as_deref() == Some(HOST_HEX), "the key moved");
    assert_eq!(source.interval_secs, 900);
    let full = source.full.unwrap();
    assert_eq!((full.read_at, full.plan), (NOW, mirror_plan(&enterprise())));
    let line = source.status_line.unwrap();
    assert_eq!(
        (line.read_at, line.plan),
        (NOW - 30, mirror_plan(&reading()))
    );
    assert_eq!(
        source.error.as_deref(),
        Some("keychain didn't share Claude Code's sign-in — restart the agent")
    );
}

/// The words name the program whose sign-in failed, by provider.
#[test]
fn a_hosts_failure_names_its_own_provider() {
    let mut report = host_report(None, Some(PlanErrorKind::SignInExpired));
    report.provider = Provider::Codex;
    report.fingerprint = None;
    let source = host_source(&uuid::Uuid::nil(), "studio-mac", &report);
    assert_eq!(
        source.error.as_deref(),
        Some("Codex's sign-in has expired — run it to refresh on the host")
    );
    assert!(source.key.is_none() && source.full.is_none());
}

/// A reading with no limit in it would otherwise win as the newest and blank a
/// card another machine has figures for. A plan name alone is not a reading.
#[test]
fn a_hosts_reading_that_holds_nothing_is_no_figures() {
    let nothing = PlanUsage {
        plan: Some("Ultra".into()),
        ..PlanUsage::default()
    };
    let mut report = host_report(Some(nothing.clone()), None);
    report.status_line = Some(Timed {
        usage: nothing,
        read_at: NOW,
    });
    let source = host_source(&uuid::Uuid::nil(), "studio-mac", &report);
    assert_eq!((source.full, source.status_line), (None, None));
    assert!(source.key.is_some(), "whose it is stays known");
}

/// A host that answered with nothing in it says so, as this machine does: its
/// card would otherwise be a dash with no reason.
#[test]
fn a_hosts_empty_reading_says_there_were_no_windows() {
    let empty = host_report(Some(PlanUsage::default()), None);
    let source = host_source(&uuid::Uuid::nil(), "studio-mac", &empty);
    assert_eq!(source.error.as_deref(), Some(NO_WINDOWS_MESSAGE));
    // Not asked yet, or a failure of its own: nothing is made up over it.
    let waiting = host_report(None, None);
    let source = host_source(&uuid::Uuid::nil(), "studio-mac", &waiting);
    assert_eq!(source.error, None);
    let refused = host_report(
        Some(PlanUsage::default()),
        Some(PlanErrorKind::SignInExpired),
    );
    let source = host_source(&uuid::Uuid::nil(), "studio-mac", &refused);
    assert!(source.error.unwrap().contains("has expired"));
}

// MARK: a host's row in Settings

fn line(plans: &HostPlans) -> Option<String> {
    host_line(&uuid::Uuid::nil(), "studio-mac", plans)
}

/// The host's own wording, and each plan it was asked to read, the ones that
/// fail included: the tile keeps quiet about a failure while another machine's
/// figures are current, so this is where it is said.
#[test]
fn a_hosts_settings_line_names_its_plans_and_says_which_one_fails() {
    let mut codex = host_report(Some(reading()), None);
    codex.provider = Provider::Codex;
    let claude = |error| host_report(None, error);
    // Claude leads whatever order the agent sends them in.
    let reported = |error| HostPlans::Reported(vec![codex.clone(), claude(error), claude(None)]);
    assert_eq!(
        line(&reported(Some(PlanErrorKind::SignInExpired))).as_deref(),
        Some(
            "Plan limits: Claude (Claude Code's sign-in has expired — run it to refresh \
             on the host), Codex"
        )
    );
    let throttled = PlanErrorKind::RateLimited {
        retry_after_secs: None,
    };
    let said = PlanUsageError::new(Provider::Claude, throttled.clone()).host_message();
    assert_eq!(
        line(&reported(Some(throttled))),
        Some(format!("Plan limits: Claude ({said}), Codex"))
    );
}

/// One machine is one source, so its first report for a provider is the one
/// that counts, as it is for the cards.
#[test]
fn a_hosts_settings_line_keeps_the_first_report_per_provider() {
    let twice = HostPlans::Reported(vec![
        host_report(Some(reading()), None),
        host_report(None, Some(PlanErrorKind::SignInExpired)),
    ]);
    assert_eq!(line(&twice).as_deref(), Some("Plan limits: Claude"));
}

/// Nothing is said for a host that said nothing: not asked, not answered yet,
/// too old to be asked, or with no plan turned on.
#[test]
fn a_host_that_reports_no_plan_has_no_settings_line() {
    for plans in [
        HostPlans::Unknown,
        HostPlans::NotAsked,
        HostPlans::Unsupported,
        HostPlans::Reported(vec![]),
    ] {
        assert_eq!(line(&plans), None, "{plans:?}");
    }
}

// MARK: one card per subscription

const OTHER_HEX: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
const EXPIRED: &str = "Claude Code's sign-in has expired — run it to refresh";

type Hosts = Vec<(uuid::Uuid, String, HostPlans)>;

/// One host per name, each reporting `reports`.
fn hosts<const N: usize>(reported: [(&str, Vec<Report>); N]) -> Hosts {
    (1..)
        .zip(reported)
        .map(|(n, (name, reports))| {
            (
                uuid::Uuid::from_u128(n),
                name.to_owned(),
                HostPlans::Reported(reports),
            )
        })
        .collect()
}

/// `provider`'s plan `name` with one week at `used`, read `age` ago for `hex`.
fn week_report(provider: Provider, hex: &str, name: &str, used: f64, age: u64) -> Report {
    Report {
        provider,
        fingerprint: Fingerprint::parse(hex),
        interval_secs: 900,
        reading: Some(Timed {
            usage: week_plan(name, used),
            read_at: NOW - age,
        }),
        status_line: None,
        error: None,
    }
}

fn week_plan(name: &str, used: f64) -> PlanUsage {
    PlanUsage {
        plan: Some(name.into()),
        windows: vec![PlanWindow {
            span: WindowSpan::Minutes(WEEK_MINUTES),
            scope: None,
            used_percent: used,
            resets_at: Some(at(NOW + 3 * 86_400)),
        }],
        spend: None,
    }
}

/// This machine, signed in to `hex` for a week and last looked at `NOW`, with an
/// Ultra week at `used` read `age` ago.
fn signed_in(hex: &str, used: f64, age: u64) -> PlanSource {
    let mut source = PlanSource::default();
    for look in [NOW - 7 * 86_400, NOW] {
        source.account.note(Fingerprint::parse(hex), false, look);
    }
    source
        .state
        .succeeded(week_plan("Ultra", used), NOW - age, None);
    source
}

fn with_claude(source: PlanSource) -> UsageState {
    let mut state = UsageState::new();
    *state.plan_mut(Provider::Claude) = source;
    state
}

fn texts(values: &[Value]) -> Vec<Option<&str>> {
    values.iter().map(|v| v["text"].as_str()).collect()
}

/// The reason this exists: the laptop's sign-in lapsed overnight, and the
/// machine that is in use has the same subscription's figures. Negative
/// control: leave the hosts out of `view` and the header warns of the laptop.
#[test]
fn the_agents_reading_replaces_an_expired_local_one_without_a_warning() {
    let mut local = signed_in(HOST_HEX, 80.0, 9 * 3_600);
    local.state.failed(EXPIRED.into());
    let state = with_claude(local);
    let hosts = hosts([(
        "studio-mac",
        vec![week_report(Provider::Claude, HOST_HEX, "Ultra", 31.0, 240)],
    )]);
    let payload = crate::usage::ai_usage_view(&state, on(true, false), &hosts, NOW);
    let plans = payload["plans"].as_array().unwrap();
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0]["source"], "from studio-mac · 4m ago");
    assert_eq!(plans[0]["label"], "Claude · Ultra");
    assert_eq!(plans[0]["metrics"][0]["value"], "31%");
    assert!(payload["footer"].is_null(), "{}", payload["footer"]);
    assert!(payload["freshness"].is_null(), "{}", payload["freshness"]);
    assert!(
        !payload.to_string().contains(HOST_HEX),
        "a fingerprint left"
    );
}

/// Turning it on at the host is the opt-in, so a reading from there needs no
/// switch here, and nothing of this machine's is shown: what it held from
/// before its own switch went off included.
#[test]
fn a_hosts_plan_shows_with_this_machines_plan_limits_off() {
    let mut local = signed_in(HOST_HEX, 80.0, 60);
    local.status_line = Some(status_line(30));
    // Every key read and none found, so a setup sentence would be true.
    let mut state = crate::usage::fixture_state(crate::usage::Fixture::Empty, NOW, NOW);
    *state.plan_mut(Provider::Claude) = local;
    let hosts = hosts([(
        "studio-mac",
        vec![week_report(Provider::Claude, HOST_HEX, "Ultra", 31.0, 240)],
    )]);
    let payload = crate::usage::ai_usage_view(&state, PlanInputs::OFF, &hosts, NOW);
    assert_eq!(payload["plans"].as_array().unwrap().len(), 1);
    assert_eq!(payload["plans"][0]["metrics"][0]["value"], "31%");
    assert!(payload["message"].is_null(), "{}", payload["message"]);
    let layout = store::DashboardLayout {
        revision: 0,
        legacy_detail_views: Default::default(),
        tiles: ["all", "anthropic", "item:claude-plan"]
            .into_iter()
            .map(|scope| store::DashboardTile::new("t", "aiUsage", "AI Usage", scope))
            .collect(),
    };
    let overview = crate::dashboard::view(&layout, std::slice::from_ref(&payload));
    for tile in overview["tiles"].as_array().unwrap() {
        assert_eq!(tile["rows"].as_array().unwrap().len(), 1, "{tile}");
        let text = tile.to_string();
        assert!(!text.contains("t set up"), "{text}");
        assert!(!text.contains("No AI usage yet"), "{text}");
    }
}

/// Each subscription's failure is its own line, by its own card.
#[test]
fn two_cards_warn_separately() {
    let mut local = signed_in(HOST_HEX, 80.0, 2 * 3_600);
    local.state.failed(EXPIRED.into());
    let state = with_claude(local);
    let mut away = week_report(Provider::Claude, OTHER_HEX, "Pro", 12.0, 3 * 3_600);
    away.error = Some(PlanErrorKind::Http { status: 503 });
    let hosts = hosts([("studio-mac", vec![away])]);
    let payload = crate::usage::ai_usage_view(&state, on(true, false), &hosts, NOW);
    let lines: Vec<(&str, &str)> = payload["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["id"].as_str().unwrap().starts_with(CLAUDE_ID))
        .map(|l| {
            assert_eq!(l["on"], true);
            (
                l["id"].as_str().unwrap(),
                l["warning"]["text"].as_str().unwrap(),
            )
        })
        .collect();
    let ids = [
        format!("{CLAUDE_ID}:{}", &HOST_HEX[..12]),
        format!("{CLAUDE_ID}:{}", &OTHER_HEX[..12]),
    ];
    assert!(
        lines.iter().map(|(id, _)| *id).eq(ids.iter()),
        "a line is filed under another card"
    );
    let unavailable = PlanUsageError::new(Provider::Claude, PlanErrorKind::Http { status: 503 });
    assert_eq!(
        lines.iter().map(|(_, text)| *text).collect::<Vec<_>>(),
        [
            format!("⚠ Claude · Ultra: {EXPIRED} · last ok 2h ago"),
            format!(
                "⚠ Claude · Pro (studio-mac): {} · last ok 3h ago",
                unavailable.host_message()
            ),
        ]
    );
    assert!(
        payload["plans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap())
            .eq(ids.iter()),
        "a card is filed under another line"
    );
}

#[test]
fn a_provider_off_everywhere_still_has_its_line() {
    let hosts = hosts([(
        "studio-mac",
        vec![week_report(Provider::Codex, HOST_HEX, "plus", 5.0, 60)],
    )]);
    let payload = crate::usage::ai_usage_view(&UsageState::new(), PlanInputs::OFF, &hosts, NOW);
    let line = &payload["lines"][0];
    assert_eq!(line["id"], "claude-plan");
    assert_eq!(line["on"], false);
    assert!(line["warning"].is_null() && line["clock"].is_null());
    assert_eq!(payload["lines"][1]["on"], true, "Codex is on at the host");
}

/// A current card is dated by its note alone, and one past its edge by the
/// reading the failing machine last had, not by somebody else's figures.
#[test]
fn a_warning_dates_the_failing_machines_own_last_success() {
    // The laptop read 3h ago and fails; the studio's figures are 1h old.
    let mut local = signed_in(HOST_HEX, 80.0, 3 * 3_600);
    local.state.failed(EXPIRED.into());
    let hosts = hosts([(
        "studio-mac",
        vec![week_report(
            Provider::Claude,
            HOST_HEX,
            "Ultra",
            31.0,
            3_600,
        )],
    )]);
    let shown = super::view(Provider::Claude, &local, &hosts, on(true, false), NOW);
    assert_eq!(
        shown.sections[0]["metrics"][0]["value"], "31%",
        "the newest"
    );
    assert_eq!(
        texts(&shown.warnings),
        [Some(
            format!("⚠ Claude · Ultra: {EXPIRED} · last ok 3h ago").as_str()
        )]
    );
    assert_eq!(texts(&shown.clocks), [Some("Claude · Ultra: as of 1h ago")]);
}

/// A host nobody can reach keeps its last figures, which go stale and say so.
#[test]
fn a_hosts_old_figures_are_stale_by_its_own_interval() {
    let shown = |age| {
        let hosts = hosts([(
            "studio-mac",
            vec![week_report(Provider::Claude, HOST_HEX, "Ultra", 31.0, age)],
        )]);
        super::view(
            Provider::Claude,
            &PlanSource::default(),
            &hosts,
            PlanInputs::OFF,
            NOW,
        )
    };
    let current = shown(1_800);
    assert_eq!(texts(&current.warnings), [None]);
    assert_eq!(texts(&current.clocks), [None]);
    let stale = shown(1_801);
    assert_eq!(
        texts(&stale.warnings),
        [Some(
            "⚠ Claude · Ultra (studio-mac): stale · updated 30m ago"
        )]
    );
    assert_eq!(
        texts(&stale.clocks),
        [Some("Claude · Ultra: as of 30m ago")]
    );
}

/// On a short cadence a full reading can be past its edge and still be newer
/// than a status line that counts as current. Nothing warns then, so nothing
/// may look stale either. Negative control: judge the card's pace and clock by
/// `current_for_secs` instead and the figure is dimmed with no reason given.
#[test]
fn a_card_that_does_not_warn_does_not_look_stale() {
    let mut local = signed_in(HOST_HEX, 41.0, 12 * 60);
    local.status_line = Some(status_line(20 * 60));
    let inputs = PlanInputs {
        cadence_secs: 5 * 60,
        ..on(true, false)
    };
    let shown = view(Provider::Claude, &local, inputs, NOW);
    let section = &shown.sections[0];
    assert_eq!(labels(section), ["Week"], "the full reading, the newer one");
    assert_eq!(texts(&shown.warnings), [None]);
    assert_eq!(texts(&shown.clocks), [None]);
    assert!(
        section["metrics"][0]["pace"].is_number(),
        "its pace is still shown"
    );
}

/// No figures: loading until something answers, then a dash with its reason.
#[test]
fn a_card_with_no_figures_is_loading_or_says_why() {
    let shown = |report: Report| {
        let hosts = hosts([("studio-mac", vec![report])]);
        super::view(
            Provider::Claude,
            &PlanSource::default(),
            &hosts,
            PlanInputs::OFF,
            NOW,
        )
    };
    let waiting = shown(host_report(None, None));
    assert!(waiting.loading);
    assert_eq!(waiting.sections[0]["value"], vm::LOADING_VALUE);
    assert_eq!(texts(&waiting.warnings), [None]);

    let empty = shown(host_report(Some(week_plan("Ultra", 1.0)), None).emptied());
    assert!(!empty.loading);
    assert_eq!(empty.sections[0]["value"], vm::NO_READING_VALUE);
    assert_eq!(
        texts(&empty.warnings),
        [Some(
            format!("⚠ Claude · Ultra (studio-mac): {NO_WINDOWS_MESSAGE} · last ok 0s ago")
                .as_str()
        )]
    );

    let refused = shown(host_report(None, Some(PlanErrorKind::SignInExpired)));
    assert!(!refused.loading);
    assert_eq!(refused.sections[0]["value"], vm::NO_READING_VALUE);
    assert_eq!(
        texts(&refused.warnings),
        [Some(
            format!("⚠ Claude (studio-mac): {EXPIRED} on the host").as_str()
        )]
    );
}

trait Emptied {
    fn emptied(self) -> Self;
}

impl Emptied for Report {
    /// The same report whose reading kept its plan's name and no limit.
    fn emptied(mut self) -> Self {
        if let Some(reading) = &mut self.reading {
            reading.usage.windows.clear();
        }
        self
    }
}

/// This machine still waiting beside a host with figures is not a loading tile.
#[test]
fn a_provider_with_figures_from_a_host_is_not_loading() {
    let mut waiting = PlanSource::default();
    waiting
        .account
        .note(Fingerprint::parse(OTHER_HEX), false, NOW);
    let hosts = hosts([(
        "studio-mac",
        vec![week_report(Provider::Claude, HOST_HEX, "Ultra", 31.0, 60)],
    )]);
    let shown = super::view(Provider::Claude, &waiting, &hosts, on(true, false), NOW);
    let values: Vec<&str> = shown
        .sections
        .iter()
        .map(|s| s["value"].as_str().unwrap())
        .collect();
    assert_eq!(values.len(), 2);
    assert_eq!(values[0], vm::LOADING_VALUE, "its own subscription's card");
    assert!(!shown.loading);
}

/// One machine is one source for a provider, whatever its agent sends.
#[test]
fn only_a_hosts_first_report_for_a_provider_counts() {
    let hosts = hosts([(
        "studio-mac",
        vec![
            week_report(Provider::Codex, HOST_HEX, "plus", 5.0, 60),
            week_report(Provider::Claude, HOST_HEX, "Ultra", 31.0, 60),
            week_report(Provider::Claude, OTHER_HEX, "Pro", 99.0, 5),
        ],
    )]);
    let shown = super::view(
        Provider::Claude,
        &PlanSource::default(),
        &hosts,
        PlanInputs::OFF,
        NOW,
    );
    assert_eq!(shown.sections.len(), 1);
    assert_eq!(shown.sections[0]["label"], "Claude · Ultra");
}

/// Antigravity is this machine's alone: a failure warns beside a reading that
/// is still current, its clock is dated against one cadence, and no host adds
/// to it.
#[test]
fn antigravity_keeps_its_own_header_rules() {
    let mut source = PlanSource::default();
    source
        .state
        .succeeded(week_plan("Pro", 12.0), NOW - CADENCE - 60, None);
    source.state.failed("agy failed".into());
    let inputs = PlanInputs {
        antigravity: true,
        ..PlanInputs::OFF
    };
    let hosts = hosts([(
        "studio-mac",
        vec![week_report(Provider::Antigravity, HOST_HEX, "Pro", 1.0, 1)],
    )]);
    let shown = super::view(Provider::Antigravity, &source, &hosts, inputs, NOW);
    assert_eq!(shown.ids, [ANTIGRAVITY_ID]);
    assert_eq!(shown.sections[0]["id"], ANTIGRAVITY_ID);
    assert_eq!(shown.sections[0]["metrics"][0]["value"], "12%");
    assert_eq!(
        texts(&shown.warnings),
        [Some("⚠ Antigravity · Pro: agy failed · last ok 16m ago")]
    );
    assert_eq!(
        texts(&shown.clocks),
        [Some("Antigravity · Pro: as of 16m ago")]
    );
}

/// A status line that landed before the account was seen is not that
/// account's, even when it was read into the state a moment earlier.
#[test]
fn a_held_status_line_from_before_the_account_is_not_shown() {
    let mut source = PlanSource {
        status_line: Some(status_line(120)),
        ..PlanSource::default()
    };
    source
        .account
        .note(Fingerprint::parse(HOST_HEX), false, NOW - 60);
    let shown = view(Provider::Claude, &source, CLAUDE_ON, NOW);
    assert_eq!(labels(&shown.sections[0]), Vec::<String>::new());
}

/// This machine with Plan limits on and no sign-in anyone ever read.
fn never_signed_in() -> PlanSource {
    let mut local = PlanSource::default();
    local
        .state
        .failed(failure(PlanErrorKind::NotSignedIn).user_message());
    local
}

/// Nothing is known of this machine but that it has no sign-in, which is
/// Settings' business while a host has the plan.
#[test]
fn a_machine_never_signed_in_adds_no_card_beside_a_hosts() {
    let hosts = hosts([(
        "studio-mac",
        vec![week_report(Provider::Claude, HOST_HEX, "Ultra", 31.0, 240)],
    )]);
    let shown = super::view(
        Provider::Claude,
        &never_signed_in(),
        &hosts,
        on(true, false),
        NOW,
    );
    assert_eq!(shown.sections.len(), 1);
    assert_eq!(shown.sections[0]["label"], "Claude · Ultra");
    assert_eq!(shown.sections[0]["source"], "from studio-mac · 4m ago");
    assert_eq!(texts(&shown.warnings), [None]);
    assert!(!shown.loading);
}

/// Its status line is a reading of nobody in particular: a card of its own,
/// which says it is this machine's.
#[test]
fn a_machine_never_signed_in_shows_its_status_line_as_its_own() {
    let mut local = never_signed_in();
    local.status_line = Some(status_line(120));
    let hosts = hosts([(
        "studio-mac",
        vec![week_report(Provider::Claude, HOST_HEX, "Ultra", 31.0, 240)],
    )]);
    let shown = super::view(Provider::Claude, &local, &hosts, on(true, false), NOW);
    assert_eq!(shown.ids[0], CLAUDE_ID);
    let notes: Vec<&str> = shown
        .sections
        .iter()
        .map(|s| s["source"].as_str().unwrap())
        .collect();
    assert_eq!(
        notes,
        [
            "from this machine · Claude Code's status line, 2m ago",
            "from studio-mac · 4m ago"
        ]
    );
    assert_eq!(texts(&shown.warnings), [None, None]);
    // Alone, it is worded as it always was.
    let alone = view(Provider::Claude, &local, on(true, false), NOW);
    let note = alone.sections[0]["source"].as_str().unwrap();
    assert_eq!(
        note,
        "Figures from Claude Code's status line, written 2m ago."
    );
}

// MARK: leaving a read to a host

/// Another subscription whose fingerprint starts with [`HOST_HEX`]'s first 12
/// characters, which is all a card's ID carries of it.
const SAME_START_HEX: &str = "0123456789ab0000000000000000000000000000000000000000000000000000";

/// This machine's Claude sign-in seen as `hex` at `NOW`, with nothing read.
fn seen_as(hex: &str) -> Mutex<UsageState> {
    let usage = Mutex::new(UsageState::new());
    usage.lock().unwrap().plan_mut(Provider::Claude).note(
        Provider::Claude,
        Fingerprint::parse(hex),
        NOW,
    );
    usage
}

/// studio-mac with a reading of Claude's `hex` taken `age` before `NOW`.
fn studio(hex: &str, age: u64) -> Hosts {
    hosts([(
        "studio-mac",
        vec![week_report(Provider::Claude, hex, "Ultra", 31.0, age)],
    )])
}

/// One pass for `provider` beside `hosts`, as the loop makes it once the account
/// is known, and whether it asked the vendor.
async fn pass_beside(
    usage: &Mutex<UsageState>,
    provider: Provider,
    hosts: &Hosts,
    now: u64,
) -> (Gate, bool) {
    let asked = AtomicBool::new(false);
    let gate = poll(
        usage,
        provider,
        || true,
        |identity| covered_by_a_host(provider, identity, hosts, now),
        now,
        CADENCE,
        |_| async {
            asked.store(true, Ordering::SeqCst);
            identified(provider, Ok(reading()), None)
        },
    )
    .await;
    (gate, asked.load(Ordering::SeqCst))
}

/// Two machines polling one account is what gets it a 429. Negative control:
/// drop the covered arm in `poll_logged` and the read panics.
#[tokio::test]
async fn a_host_with_a_current_reading_puts_off_this_machines_read() {
    let usage = seen_as(HOST_HEX);
    let hosts = studio(HOST_HEX, 240);
    let before = usage.lock().unwrap().plan(Provider::Claude).schedule();
    for pass in 0..3 {
        let now = NOW + 60 * pass;
        let gate = poll_logged(
            &usage,
            Provider::Claude,
            || true,
            |identity| {
                assert!(usage.try_lock().is_ok(), "asked under the usage lock");
                covered_by_a_host(Provider::Claude, identity, &hosts, now)
            },
            now,
            CADENCE,
            |_| async { panic!("the vendor was asked") },
            |line| panic!("a skipped pass logged: {line}"),
        )
        .await;
        assert_eq!(gate, Gate::Covered);
    }
    let state = usage.lock().unwrap();
    let claude = state.plan(Provider::Claude);
    assert!(claude.schedule() == before, "its schedule moved");
    assert!(!claude.account.poller().in_flight());

    // Never read here, and nothing about it is loading.
    let shown = super::view(Provider::Claude, claude, &hosts, on(true, false), NOW);
    assert_eq!(shown.sections.len(), 1);
    assert_eq!(shown.sections[0]["source"], "from studio-mac · 4m ago");
    assert_eq!(texts(&shown.warnings), [None]);
    assert!(!shown.loading);
}

#[tokio::test]
async fn the_read_resumes_once_the_hosts_reading_is_out_of_date() {
    let usage = seen_as(HOST_HEX);
    let hosts = studio(HOST_HEX, 0);
    // Current to twice the host's own interval, that second included.
    let edge = NOW + 2 * 900;
    assert_eq!(
        pass_beside(&usage, Provider::Claude, &hosts, edge).await,
        (Gate::Covered, false)
    );
    assert_eq!(
        pass_beside(&usage, Provider::Claude, &hosts, edge + 1).await,
        (Gate::Due, true)
    );
    // A host that is removed or disabled is not in the list at all.
    let usage = seen_as(HOST_HEX);
    assert_eq!(
        pass_beside(&usage, Provider::Claude, &Hosts::new(), NOW).await,
        (Gate::Due, true)
    );
}

/// The clock was set back and the host then stopped answering. Its reading would
/// count as current until the clock caught up, so the read here may not wait for
/// that. A host that still answers is dated afresh within a minute. A clock
/// nudged by a few seconds is not worth a request.
#[tokio::test]
async fn a_reading_dated_ahead_of_the_clock_puts_off_nothing() {
    let usage = seen_as(HOST_HEX);
    assert_eq!(
        pass_beside(&usage, Provider::Claude, &studio(HOST_HEX, 0), NOW - 60).await,
        (Gate::Covered, false)
    );
    assert_eq!(
        pass_beside(&usage, Provider::Claude, &studio(HOST_HEX, 0), NOW - 61).await,
        (Gate::Due, true)
    );
}

/// One tolerance, spelled in two crates that cannot see each other.
#[test]
fn the_cards_tolerance_for_a_time_ahead_is_the_schedules() {
    assert_eq!(
        plan_sources::FUTURE_SKEW_SECS,
        subscription::statusline::FUTURE_SKEW_SECS
    );
}

/// This machine's clock was an hour fast at its last read and has been set back.
/// The host's true reading is the one shown, and with no host the card gives the
/// failure and no age: "last ok" would be a guess.
#[test]
fn a_local_reading_dated_ahead_of_the_clock_neither_hides_a_hosts_nor_gets_an_age() {
    let mut local = signed_in(HOST_HEX, 80.0, 0);
    local.state.last_updated = Some(NOW + 3_600);
    let mut line = status_line(0);
    line.written_at = NOW + 3_600;
    local.status_line = Some(line);
    local
        .account
        .note(Fingerprint::parse(HOST_HEX), true, NOW + 3_600);
    let inputs = on(true, false);

    let beside = super::view(
        Provider::Claude,
        &local,
        &studio(HOST_HEX, 240),
        inputs,
        NOW,
    );
    assert_eq!(beside.sections[0]["source"], "from studio-mac · 4m ago");
    assert_eq!(texts(&beside.warnings), [None]);

    // Nothing failed: it is being read again.
    let alone = view(Provider::Claude, &local, inputs, NOW);
    assert_eq!(alone.sections[0]["value"], vm::LOADING_VALUE);
    assert!(alone.loading);
    assert_eq!(texts(&alone.warnings), [None]);

    local.state.failed(EXPIRED.into());
    let alone = view(Provider::Claude, &local, inputs, NOW);
    assert_eq!(alone.sections[0]["value"], vm::NO_READING_VALUE);
    assert_eq!(
        texts(&alone.warnings),
        [Some(format!("⚠ Claude · Ultra: {EXPIRED}").as_str())]
    );
}

/// This machine's own clock was an hour fast at the last read: it reads once by
/// the corrected one, and not again on the next passes.
#[tokio::test]
async fn a_clock_set_back_here_is_one_read_and_not_one_a_pass() {
    let usage = seen_as(HOST_HEX);
    let nobody = Hosts::new();
    assert!(
        pass_beside(&usage, Provider::Claude, &nobody, NOW + 3_600)
            .await
            .1
    );
    assert!(pass_beside(&usage, Provider::Claude, &nobody, NOW).await.1);
    for later in [1, 60, 120] {
        assert_eq!(
            pass_beside(&usage, Provider::Claude, &nobody, NOW + later).await,
            (Gate::Wait(CADENCE - later), false)
        );
    }
}

/// A host's answer that lands while a read is out does not unmake the read:
/// Settings may not say none is requested until it has settled.
#[test]
fn a_read_that_is_out_is_not_left_to_a_host() {
    let usage = seen_as(HOST_HEX);
    let mut usage = usage.into_inner().unwrap();
    let hosts = studio(HOST_HEX, 60);
    let poller = |usage: &mut UsageState| -> u64 {
        let claude = usage.plan_mut(Provider::Claude);
        claude.account.poller_mut().begin(NOW)
    };
    let generation = poller(&mut usage);
    assert_eq!(part_reads(&usage, &hosts, NOW, CADENCE).left_to, []);
    usage
        .plan_mut(Provider::Claude)
        .account
        .poller_mut()
        .settle(generation, CLAUDE_ID, None, NOW, CADENCE);
    assert_eq!(part_reads(&usage, &hosts, NOW, CADENCE).left_to.len(), 1);
}

/// Uncovered, it goes on with the schedule it had, and brings no other provider
/// with it.
#[tokio::test]
async fn an_uncovered_provider_keeps_the_schedule_it_had() {
    let usage = seen_as(HOST_HEX);
    let edge = NOW + 2 * 900;
    {
        let mut state = usage.lock().unwrap();
        for (provider, read_at) in [
            (Provider::Claude, edge - 300),
            (Provider::Codex, edge - 100),
        ] {
            state.plan_mut(provider).account.poller_mut().begin(read_at);
        }
    }
    let hosts = studio(HOST_HEX, 0);
    let now = edge + 1;
    assert_eq!(
        pass_beside(&usage, Provider::Claude, &hosts, now).await,
        (Gate::Wait(CADENCE - 301), false)
    );
    let due = edge - 300 + CADENCE;
    assert_eq!(
        pass_beside(&usage, Provider::Claude, &hosts, due).await,
        (Gate::Due, true)
    );
    assert_eq!(
        pass_beside(&usage, Provider::Codex, &hosts, due).await,
        (Gate::Wait(200), false)
    );
}

/// Told apart by the whole fingerprint, not by the part a card's ID shows, and
/// never across providers.
#[tokio::test]
async fn a_different_subscription_on_a_host_puts_off_nothing() {
    for other in [OTHER_HEX, SAME_START_HEX] {
        let usage = seen_as(HOST_HEX);
        assert_eq!(
            pass_beside(&usage, Provider::Claude, &studio(other, 60), NOW).await,
            (Gate::Due, true)
        );
    }
    let usage = seen_as(HOST_HEX);
    let codex = hosts([(
        "studio-mac",
        vec![week_report(Provider::Codex, HOST_HEX, "plus", 5.0, 60)],
    )]);
    assert_eq!(
        pass_beside(&usage, Provider::Claude, &codex, NOW).await,
        (Gate::Due, true)
    );
}

/// Nobody named here, or at the host, is nobody's subscription.
#[tokio::test]
async fn an_unknown_identity_puts_off_nothing() {
    let mut unnamed = week_report(Provider::Claude, HOST_HEX, "Ultra", 31.0, 60);
    unnamed.fingerprint = None;
    let unnamed = hosts([("studio-mac", vec![unnamed])]);
    for hosts in [studio(HOST_HEX, 60), unnamed] {
        let usage = Mutex::new(UsageState::new());
        assert_eq!(
            pass_beside(&usage, Provider::Claude, &hosts, NOW).await,
            (Gate::Due, true)
        );
    }
}

/// The sign-in may by now be somebody the profile does not name. Held to the
/// last account it did name, it would be put off for as long as a host reads
/// that one, and its own figures never read. Negative control: hand `poll` the
/// held identity and no request is made.
#[tokio::test]
async fn a_sign_in_no_longer_named_is_not_put_off_by_its_last_known_account() {
    let home = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-1");
    let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
    let (server, clients) = anthropic(|| {}).await;
    let usage = Mutex::new(UsageState::new());
    let hosts = studio(&print("acct-1").to_hex(), 60);
    let pass = |now| {
        poll_signed_in(
            &usage,
            &machine,
            &clients,
            Provider::Claude,
            None,
            || true,
            |identity| covered_by_a_host(Provider::Claude, identity, &hosts, NOW),
            at(now),
            CADENCE,
        )
    };
    assert_eq!(pass(NOW).await, Gate::Covered);
    unname(home.path());
    assert_eq!(pass(NOW + 60).await, Gate::Due);
    assert_eq!(requests(&server).await, 1);
}

/// It carries two windows and no spend, so it stands in for no read. Neither
/// does a reading that holds no limit, or a failure.
#[tokio::test]
async fn a_hosts_status_line_puts_off_nothing() {
    let report = || week_report(Provider::Claude, HOST_HEX, "Ultra", 31.0, 60);
    let mut line_only = report();
    line_only.status_line = line_only.reading.take();
    let mut failed = report();
    failed.reading = None;
    failed.error = Some(PlanErrorKind::SignInExpired);
    for said in [line_only, failed, report().emptied()] {
        let usage = seen_as(HOST_HEX);
        assert_eq!(
            pass_beside(
                &usage,
                Provider::Claude,
                &hosts([("studio-mac", vec![said])]),
                NOW
            )
            .await,
            (Gate::Due, true)
        );
    }
}

/// What a Check does: it reads, whoever else has the plan, and once.
#[tokio::test]
async fn an_operators_own_check_still_reads() {
    let usage = seen_as(HOST_HEX);
    let hosts = studio(HOST_HEX, 60);
    assert_eq!(
        pass_beside(&usage, Provider::Claude, &hosts, NOW).await,
        (Gate::Covered, false)
    );
    usage.lock().unwrap().plan_mut(Provider::Claude).force_due();
    assert_eq!(
        loop_sleep(on(true, false), &usage.lock().unwrap(), &hosts, NOW).as_secs(),
        1,
        "the check waits for the next wake"
    );
    let reads = AtomicUsize::new(0);
    let gate = poll(
        &usage,
        Provider::Claude,
        || true,
        |_| panic!("a check asked whether a host has the plan"),
        NOW,
        CADENCE,
        |_| async {
            reads.fetch_add(1, Ordering::SeqCst);
            identified(
                Provider::Claude,
                Ok(reading()),
                Fingerprint::parse(HOST_HEX),
            )
        },
    )
    .await;
    assert_eq!((gate, reads.load(Ordering::SeqCst)), (Gate::Due, 1));
    assert_eq!(
        pass_beside(&usage, Provider::Claude, &hosts, NOW + CADENCE).await,
        (Gate::Covered, false),
        "one check is one read"
    );
}

/// Off is asked first: with the opt-in off nothing else is.
#[tokio::test]
async fn a_provider_that_is_off_is_not_asked_whether_a_host_has_it() {
    let usage = seen_as(HOST_HEX);
    let gate = poll(
        &usage,
        Provider::Claude,
        || false,
        |_| panic!("asked while off"),
        NOW,
        CADENCE,
        |_| async { panic!("read while off") },
    )
    .await;
    assert_eq!(gate, Gate::Off);
}

/// A switch here is seen at the next look, and the new account is nobody the
/// host reads.
#[tokio::test]
async fn an_account_switch_uncovers_the_provider_at_once() {
    let home = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-1");
    let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
    let (server, clients) = anthropic(|| {}).await;
    let usage = Mutex::new(UsageState::new());
    let hosts = studio(&print("acct-1").to_hex(), 60);
    let pass = |now| {
        poll_signed_in(
            &usage,
            &machine,
            &clients,
            Provider::Claude,
            None,
            || true,
            |identity| covered_by_a_host(Provider::Claude, identity, &hosts, NOW),
            at(now),
            CADENCE,
        )
    };
    assert_eq!(pass(NOW).await, Gate::Covered);
    sign_in(home.path(), "acct-2");
    assert_eq!(pass(NOW + 60).await, Gate::Due);
    assert_eq!(requests(&server).await, 1);
    // And back: the host has that one.
    sign_in(home.path(), "acct-1");
    assert_eq!(pass(NOW + 120).await, Gate::Covered);
    assert_eq!(requests(&server).await, 1);
}

/// A refusal and a 429's wait are neither lengthened nor forgotten.
#[tokio::test]
async fn being_covered_leaves_a_park_and_a_429s_wait_as_they_are() {
    let hosts = studio(HOST_HEX, 0);
    for (kind, then) in [
        (PlanErrorKind::KeychainRefused, Gate::Parked),
        (
            PlanErrorKind::RateLimited {
                retry_after_secs: None,
            },
            Gate::Wait(2 * CADENCE - 60),
        ),
    ] {
        let usage = seen_as(HOST_HEX);
        record_outcome(
            usage.lock().unwrap().plan_mut(Provider::Claude),
            Provider::Claude,
            Some(&failure(kind)),
            NOW,
            CADENCE,
        );
        let before = usage.lock().unwrap().plan(Provider::Claude).schedule();
        assert_eq!(
            pass_beside(&usage, Provider::Claude, &hosts, NOW + 60).await,
            (then, false)
        );
        let after = usage.lock().unwrap().plan(Provider::Claude).schedule();
        assert!(after == before, "the schedule moved");
    }
}

/// A covered provider is due all the while, which must not wake the loop every
/// second. Negative control: count it in `loop_sleep` and this is 1.
#[test]
fn a_covered_provider_is_looked_at_once_a_minute() {
    let usage = seen_as(HOST_HEX);
    let mut usage = usage.into_inner().unwrap();
    let secs = |usage: &UsageState, hosts: &Hosts, codex| {
        loop_sleep(on(true, codex), usage, hosts, NOW).as_secs()
    };
    assert_eq!(secs(&usage, &studio(HOST_HEX, 60), false), 60);
    assert_eq!(secs(&usage, &studio(OTHER_HEX, 60), false), 1);
    // Another provider's own wait still sets the alarm.
    usage
        .plan_mut(Provider::Codex)
        .account
        .poller_mut()
        .begin(NOW + 30 - CADENCE);
    assert_eq!(secs(&usage, &studio(HOST_HEX, 60), true), 30);
}

/// Only this machine runs its CLI, and nothing names its account.
#[test]
fn antigravity_is_never_left_to_a_host() {
    let hosts = hosts([(
        "studio-mac",
        vec![week_report(Provider::Antigravity, HOST_HEX, "Pro", 1.0, 1)],
    )]);
    let identity = Identity {
        fingerprint: Fingerprint::parse(HOST_HEX),
        since: Some(NOW),
    };
    assert!(!covered_by_a_host(
        Provider::Antigravity,
        identity,
        &hosts,
        NOW
    ));
}

/// What Settings is told: who has the plan, and no failure that a covered read
/// has made moot. The last good read happened, so it stays.
#[test]
fn settings_hears_who_has_the_plan_and_not_a_failure_that_no_longer_matters() {
    let part = ("anthropic", "subscription");
    let read = |reads: &crate::settings::PartReads| {
        reads
            .reads
            .iter()
            .find(|(kind, id, _)| (*kind, *id) == part)
            .map(|(_, _, read)| (read.last_updated, read.last_error.clone()))
    };
    let left = |reads: &crate::settings::PartReads| reads.left_to.clone();
    let studio_has_it = vec![(
        part.0,
        part.1,
        crate::settings::LeftToHost {
            holder: "Claude Code",
            host: "studio-mac".into(),
        },
    )];

    // Never read here.
    let usage = seen_as(HOST_HEX).into_inner().unwrap();
    let covered = part_reads(&usage, &studio(HOST_HEX, 60), NOW, CADENCE);
    assert_eq!(
        (left(&covered), read(&covered)),
        (studio_has_it.clone(), None)
    );
    let alone = part_reads(&usage, &studio(OTHER_HEX, 60), NOW, CADENCE);
    assert_eq!(left(&alone), []);

    // An expired sign-in matters again once no host has the plan.
    let mut local = signed_in(HOST_HEX, 80.0, 3_600);
    local.note(Provider::Claude, Fingerprint::parse(HOST_HEX), NOW);
    local.state.failed(EXPIRED.into());
    let usage = with_claude(local);
    let covered = part_reads(&usage, &studio(HOST_HEX, 60), NOW, CADENCE);
    assert_eq!(left(&covered), studio_has_it);
    assert_eq!(read(&covered), Some((Some(NOW - 3_600), None)));
    let alone = part_reads(&usage, &Hosts::new(), NOW, CADENCE);
    assert_eq!(
        read(&alone),
        Some((Some(NOW - 3_600), Some(EXPIRED.to_owned())))
    );
}

/// A refused keychain needs the operator whoever has the plan, and a 429's wait
/// is still being waited out.
#[test]
fn settings_keeps_a_park_and_a_running_429_while_a_host_has_the_plan() {
    for (kind, kept_at, gone_at) in [
        (PlanErrorKind::KeychainRefused, NOW + 10 * CADENCE, None),
        (
            PlanErrorKind::RateLimited {
                retry_after_secs: None,
            },
            NOW + 2 * CADENCE - 1,
            Some(NOW + 2 * CADENCE),
        ),
    ] {
        let mut local = PlanSource::default();
        local.note(Provider::Claude, Fingerprint::parse(HOST_HEX), NOW);
        let refused = failure(kind);
        record_outcome(&mut local, Provider::Claude, Some(&refused), NOW, CADENCE);
        local.state.failed(refused.user_message());
        let usage = with_claude(local);
        let error = |now: u64| {
            let mut hosts = studio(HOST_HEX, 0);
            if let HostPlans::Reported(reports) = &mut hosts[0].2 {
                reports[0].reading.as_mut().unwrap().read_at = now;
            }
            let reads = part_reads(&usage, &hosts, now, CADENCE);
            assert_eq!(reads.left_to.len(), 1);
            reads
                .reads
                .into_iter()
                .find_map(|(_, _, read)| read.last_error)
        };
        assert_eq!(error(kept_at), Some(refused.user_message()));
        if let Some(at) = gone_at {
            assert_eq!(error(at), None);
        }
    }
}

/// A 429 told to a clock a year fast leaves a wait the gate does not keep, so
/// Settings may not go on giving it as the reason for a year.
#[test]
fn settings_drops_a_429_whose_wait_the_gate_ignores() {
    let fast = NOW + 365 * 86_400;
    let mut local = PlanSource::default();
    local.note(Provider::Claude, Fingerprint::parse(HOST_HEX), NOW);
    let throttled = failure(PlanErrorKind::RateLimited {
        retry_after_secs: None,
    });
    record_outcome(
        &mut local,
        Provider::Claude,
        Some(&throttled),
        fast,
        CADENCE,
    );
    local.state.failed(throttled.user_message());
    assert_eq!(gate(true, &local, NOW, CADENCE), Gate::Due);
    let reads = part_reads(&with_claude(local), &studio(HOST_HEX, 60), NOW, CADENCE);
    assert_eq!(reads.left_to.len(), 1);
    assert!(reads
        .reads
        .iter()
        .all(|(_, _, read)| read.last_error.is_none()));
}

/// A refused keychain beside a sign-in in the file is no failure: the card keeps
/// its figures, warns of nothing and says the keychain refused (#953). Negative
/// control: give `own_source` no note and the card says nothing.
#[test]
fn a_card_read_from_the_file_after_a_refusal_says_so_and_keeps_its_figures() {
    let mut source = PlanSource::default();
    source.state.succeeded(reading(), NOW, None);
    let before = view(Provider::Claude, &source, CLAUDE_ON, NOW);
    assert_eq!(before.sections[0].get("source"), None);

    source.account.poller().keychain_refusal().record();
    let after = view(Provider::Claude, &source, CLAUDE_ON, NOW);
    assert_eq!(
        after.sections[0]["source"],
        "keychain didn't share Claude Code's sign-in — reading its saved file; \
         re-enable to retry"
    );
    assert_eq!(after.sections[0]["metrics"], before.sections[0]["metrics"]);
    assert_eq!(after.warnings, before.warnings);

    // A parked card's warning already says it.
    source.park_for_test();
    let parked = view(Provider::Claude, &source, CLAUDE_ON, NOW);
    assert_eq!(parked.sections[0].get("source"), None);
}

/// A home whose file holds a sign-in, behind a keychain that refuses and counts.
struct RefusingBesideAFile {
    files: FilesUnder,
    asked: AtomicUsize,
}

struct Refuses<'a>(&'a AtomicUsize);

impl subscription::keychain::KeychainReader for Refuses<'_> {
    fn generic_password(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<Option<subscription::SecretText>, subscription::keychain::KeychainError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(subscription::keychain::KeychainError::TimedOut)
    }
}

impl Machine for RefusingBesideAFile {
    fn claude_token(
        &self,
        refusal: &subscription::keychain::KeychainRefusal,
    ) -> Result<subscription::AccessToken, PlanErrorKind> {
        subscription::claude::read_token_remembering(
            Some((&Refuses(&self.asked), "me")),
            Some(&subscription::claude::credentials_file(&self.files.0)),
            refusal,
        )
    }
    fn claude_profile(&self) -> Option<subscription::claude::Profile> {
        self.files.claude_profile()
    }
    fn codex_login(&self) -> Result<subscription::codex::Login, PlanErrorKind> {
        self.files.codex_login()
    }
    fn codex_fingerprint(&self) -> Option<Fingerprint> {
        self.files.codex_fingerprint()
    }
}

/// The loop's passes hand each read the schedule's memory (#953): one prompt
/// however many reads, and another after the part is turned off and on.
/// Negative control: hand each read a new `KeychainRefusal`.
#[tokio::test]
async fn the_loop_asks_a_refusing_keychain_once_until_the_part_is_reset() {
    let home = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-1");
    let machine = Arc::new(RefusingBesideAFile {
        files: FilesUnder(home.path().to_path_buf()),
        asked: AtomicUsize::new(0),
    });
    let (server, clients) = anthropic(|| {}).await;
    let usage = Mutex::new(UsageState::new());

    for now in [NOW, NOW + CADENCE] {
        assert_eq!(
            claude_pass(&usage, &machine, &clients, now).await,
            Gate::Due
        );
    }
    assert_eq!(requests(&server).await, 2);
    assert_eq!(machine.asked.load(Ordering::SeqCst), 1);

    usage.lock().unwrap().plan_mut(Provider::Claude).reset();
    claude_pass(&usage, &machine, &clients, NOW + 2 * CADENCE).await;
    assert_eq!(machine.asked.load(Ordering::SeqCst), 2);
}

/// The file's sign-in is rejected while the keychain is left alone: the card
/// says how to have the keychain asked again, and the provider is not parked,
/// so a renewed file is read. With nothing refused the words are the plain ones.
/// Negative control: publish `user_message` whatever was refused.
#[tokio::test]
async fn a_rejected_file_sign_in_after_a_refusal_is_not_blamed_on_the_program_alone() {
    let home = tempfile::tempdir().unwrap();
    sign_in(home.path(), "acct-1");
    let refusing = Arc::new(RefusingBesideAFile {
        files: FilesUnder(home.path().to_path_buf()),
        asked: AtomicUsize::new(0),
    });
    let plain = Arc::new(FilesUnder(home.path().to_path_buf()));
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let clients = Clients {
        claude: subscription::claude::Client::with_base_url(&server.uri()),
        codex: subscription::codex::Client::with_base_url(&server.uri()),
    };
    let expired = failure(PlanErrorKind::SignInExpired);
    let last_error = |usage: &Mutex<UsageState>| {
        let state = usage.lock().unwrap();
        state.plan(Provider::Claude).state.last_error.clone()
    };

    let usage = Mutex::new(UsageState::new());
    for now in [NOW, NOW + CADENCE] {
        assert_eq!(
            claude_pass(&usage, &refusing, &clients, now).await,
            Gate::Due
        );
        assert_eq!(
            last_error(&usage),
            Some(expired.user_message_reading_the_file())
        );
    }
    assert_eq!(refusing.asked.load(Ordering::SeqCst), 1);

    let usage = Mutex::new(UsageState::new());
    claude_pass(&usage, &plain, &clients, NOW).await;
    assert_eq!(last_error(&usage), Some(expired.user_message()));
}
