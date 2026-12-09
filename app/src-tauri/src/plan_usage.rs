//! The AI Usage panel's **plan** rows (Claude's, then Codex's, then Copilot's).
//! The gate and schedule described below are Claude's and Codex's: a
//! subscription's own limit windows, read from the sign-in Claude Code or Codex
//! already holds. Copilot's reading is taken in `main`'s `poll_copilot_personal`,
//! and only its row is built here (`copilot_seat_section`).
//!
//! Three things live here, and only the first is a decision:
//!
//! 1. **The opt-in gate.** Nothing reads another program's sign-in until the
//!    operator turns that provider on in Settings (`store.json`'s
//!    `claude_plan_usage_enabled` / `codex_plan_usage_enabled`, both off by
//!    default). [`poll`] asks [`gate`] before it calls the credential reader,
//!    and a provider that is off has its retained reading dropped. On a Mac,
//!    Claude Code's sign-in is a keychain item, and reading it from another
//!    binary can raise a keychain prompt. A prompt nobody asked for, on launch,
//!    is the failure this gate exists to make impossible.
//! 2. **The schedule.** One cadence for both providers
//!    (`PanelInterval::PlanUsage`, 15 minutes by default, floor 5), tracked per
//!    provider so turning one on never spends a request on the other. A 429
//!    **backs the provider off**: after the n-th in a row the next read waits
//!    `cadence × 2^n`, capped at `8 × cadence` ([`backoff_secs`]), and a longer
//!    `Retry-After` still wins; a success resets n and any other failure leaves
//!    it. The schedule outlives a relaunch (`subscription::schedule`, written by
//!    the poll loop beside `store.json`), so a launch inside a wait waits. A
//!    refused keychain **parks** Claude until the toggle is flipped, so a
//!    "Deny" is not asked again every 15 minutes.
//! 3. **The rows.** Words, colours and pace come from `viewmodel::plan_usage`;
//!    this module only assembles them into the panel's payload: one row per
//!    plan (`Claude · Ultra`), carrying a meter per limit. While Claude's latest
//!    read was a 429, its row shows Claude Code's status-line figures instead
//!    (`subscription::statusline`), labelled as such, until a read succeeds.
//!
//! # Never the token
//!
//! [`poll`] hands the credential straight from the reader to the request and
//! keeps nothing: no field here holds a token, the state records only the
//! reading and the sentence for a failure, and the token is dropped when the
//! request returns. It is never copied into Solador's own credential store.
//!
//! # A subscription is not the machine
//!
//! These rows are a different reading from the panel's token rollups, which
//! are this machine's consumption from local logs and are attributed to no
//! account. A plan row is named by its provider and plan, its meters by their
//! limit (`5h`, `Week`, `Budget`), and the rollups sit apart under the panel's
//! "This machine" heading as `LAST 5H` / `LAST 7D`, so the two never read as
//! one figure.

use std::future::Future;
use std::path::Path;
use std::sync::Mutex;

use serde_json::{json, Value};
use subscription::schedule::{Found, Schedule, Schedules};
use subscription::statusline::{Kind as StatusLineKind, StatusLine};
use subscription::{
    Money, PlanErrorKind, PlanUsage, PlanUsageError, PlanWindow, Provider, Slot, WindowSpan,
    NO_WINDOWS_MESSAGE, SESSION_MINUTES, WEEK_MINUTES,
};
use viewmodel::color;
use viewmodel::freshness::Freshness;
use viewmodel::plan_usage as vm;

use crate::panel::{attributed_freshness_payload, attributed_status_footer};
use crate::usage::{ProviderState, UsageState};

/// The Claude plan section's id. Also its attribution in the header line.
pub const CLAUDE_ID: &str = "claude-plan";
/// The Codex plan section's id.
pub const CODEX_ID: &str = "codex-plan";
/// The Antigravity plan section's id.
pub const ANTIGRAVITY_ID: &str = "antigravity-plan";

/// The longest a run of 429s backs a provider off, as a multiple of the cadence.
pub const BACKOFF_CAP_FACTOR: u64 = 8;

/// How long the next read waits after the `consecutive`-th 429 in a row:
/// `cadence × 2^n`, capped at [`BACKOFF_CAP_FACTOR`] × the cadence. At the
/// default 15 minutes that is 30m, 1h, 2h, then 2h.
#[must_use]
pub fn backoff_secs(consecutive: u32, cadence_secs: u64) -> u64 {
    let factor = 1_u64 << consecutive.min(BACKOFF_CAP_FACTOR.trailing_zeros());
    cadence_secs.saturating_mul(factor.min(BACKOFF_CAP_FACTOR))
}

/// The longest a wait can honestly be: the backoff's cap, or the longest
/// `Retry-After` the crate passes on, whichever is more.
#[must_use]
pub fn longest_wait_secs(cadence_secs: u64) -> u64 {
    cadence_secs
        .saturating_mul(BACKOFF_CAP_FACTOR)
        .max(subscription::MAX_RETRY_AFTER_SECS)
}

/// This source's own recommendation, mirrored by `PanelInterval::PlanUsage`'s
/// default (orca's 15 minutes). `cfg(test)` for the reason
/// `usage::PROVIDER_POLL_INTERVAL_SECS` gives: the loop reads the store, and
/// this exists so a test can say the two have parted.
#[cfg(test)]
pub const RECOMMENDED_POLL_INTERVAL_SECS: u64 = 15 * 60;

/// Static metadata for a [`Provider`] in the shell — one exhaustive table so
/// adding a new subscription plan provider cannot miss a section id, card
/// label, vendor scope, Settings title, or store setting.
#[derive(Clone, Copy)]
pub(crate) struct ProviderMeta {
    pub section_id: &'static str,
    pub plain_name: &'static str,
    pub vendor_scope: &'static str,
    pub settings_title: &'static str,
    pub set_enabled: fn(&mut store::Settings, bool),
    /// Whether this provider borrows another program's saved sign-in (Claude
    /// Code / Codex) rather than asking an official CLI directly (Antigravity).
    pub borrows_sign_in: bool,
}

/// The shell's single descriptor table for every [`Provider`].
#[must_use]
pub(crate) const fn meta(provider: Provider) -> ProviderMeta {
    match provider {
        Provider::Claude => ProviderMeta {
            section_id: CLAUDE_ID,
            plain_name: "Claude",
            vendor_scope: "anthropic",
            settings_title: crate::settings::ANTHROPIC_TITLE,
            set_enabled: |s, on| s.claude_plan_usage_enabled = on,
            borrows_sign_in: true,
        },
        Provider::Codex => ProviderMeta {
            section_id: CODEX_ID,
            plain_name: "Codex",
            vendor_scope: "openai",
            settings_title: crate::settings::OPENAI_TITLE,
            set_enabled: |s, on| s.codex_plan_usage_enabled = on,
            borrows_sign_in: true,
        },
        Provider::Antigravity => ProviderMeta {
            section_id: ANTIGRAVITY_ID,
            plain_name: "Antigravity",
            vendor_scope: "antigravity",
            settings_title: crate::settings::ANTIGRAVITY_TITLE,
            set_enabled: |s, on| s.antigravity_plan_usage_enabled = on,
            borrows_sign_in: false,
        },
    }
}

/// The section id for a provider.
#[must_use]
pub const fn section_id(provider: Provider) -> &'static str {
    meta(provider).section_id
}

/// Looks up the [`Provider`] whose section id is `id`.
#[must_use]
pub(crate) fn from_section_id(id: &str) -> Option<Provider> {
    Provider::ALL.into_iter().find(|p| section_id(*p) == id)
}

/// The provider's name, in its plan row.
pub(crate) const fn plain_name(provider: Provider) -> &'static str {
    meta(provider).plain_name
}

/// One provider's published state, and its schedule.
#[derive(Debug, Default)]
pub struct PlanSource {
    /// The reading and the failure sentence. `Absent` when the provider is off.
    pub state: ProviderState<PlanUsage>,
    /// The keychain refused. No read is attempted until [`reset`](Self::reset).
    parked: bool,
    /// When the last read was started, for the cadence.
    last_attempt: Option<u64>,
    /// No read before this instant: the backoff after a 429, or the service's
    /// longer `Retry-After`.
    not_before: Option<u64>,
    /// Consecutive 429s since the last success. Other failures leave it alone.
    rate_limited: u32,
    /// Claude Code's status-line figures, held only while the latest read was a
    /// 429 ([`refresh_status_line`]). A success, a reset or any other outcome
    /// drops them.
    pub(crate) status_line: Option<StatusLine>,
    /// The kind of the last read's failure, or `None` after a success (or a
    /// reset). The memory the failure-transition log line is decided against.
    last_failure: Option<String>,
    /// Bumped by every reset, so a read that was in flight when the operator
    /// turned the provider off cannot land its result afterwards.
    generation: u64,
    /// A poll pass is currently awaiting `read()` / `fetch()`. Kept apart from
    /// `last_attempt` so a restored cadence wait does not masquerade as an
    /// active read, and an active read does not flip to "next read in …".
    in_flight: bool,
}

impl PlanSource {
    /// Back to "off": no reading, no schedule, not parked. What a toggle in
    /// either direction does, so turning a provider back on starts clean and
    /// a parked one is asked again.
    pub fn reset(&mut self) {
        let generation = self.generation.wrapping_add(1);
        *self = PlanSource {
            generation,
            ..PlanSource::default()
        };
        self.state.unconfigure();
    }

    /// Clears this provider's cadence and backoff waits without dropping its
    /// retained reading, so an explicit operator Check runs on the next wake.
    pub fn force_due(&mut self) {
        self.last_attempt = None;
        self.not_before = None;
        self.parked = false;
    }

    /// Parks the provider, as a refused keychain does. For tests elsewhere in
    /// the crate that need a parked provider without a keychain.
    #[cfg(test)]
    pub fn park_for_test(&mut self) {
        self.parked = true;
    }

    /// The part of this schedule that outlives a relaunch.
    #[must_use]
    pub fn schedule(&self) -> Schedule {
        Schedule {
            last_attempt: self.last_attempt,
            rate_limited: self.rate_limited,
            not_before: self.not_before,
            last_was_rate_limited: self.is_rate_limited(),
        }
    }

    /// Puts a persisted schedule back, at launch. A latest outcome of 429 comes
    /// back as the failure it was, so the card says so before the first read.
    ///
    /// A time the file cannot honestly hold is dropped, because [`gate`] would
    /// otherwise wait on it forever (a clock set ahead and corrected, a VM
    /// resume, a hand edit): a `last_attempt` after `now`, and a `not_before`
    /// further ahead than any wait can be ([`longest_wait_secs`]). Returns
    /// whether either was dropped.
    pub fn restore(
        &mut self,
        provider: Provider,
        schedule: Schedule,
        now: u64,
        cadence_secs: u64,
    ) -> bool {
        // Borrowed-sign-in providers (Claude, Codex) honor their persisted
        // `last_attempt` across relaunches so restarts do not re-hit private
        // endpoints inside the cadence. Local CLI providers (Antigravity) read
        // immediately on launch unless an explicit `not_before` wait is active.
        let raw_last_attempt = if meta(provider).borrows_sign_in {
            schedule.last_attempt
        } else {
            None
        };
        let last_attempt = raw_last_attempt.filter(|at| *at <= now);
        let not_before = schedule
            .not_before
            .filter(|at| *at <= now.saturating_add(longest_wait_secs(cadence_secs)));
        let dropped = last_attempt != raw_last_attempt || not_before != schedule.not_before;
        self.last_attempt = last_attempt;
        self.rate_limited = schedule.rate_limited;
        self.not_before = not_before;
        if schedule.last_was_rate_limited {
            let throttled = PlanUsageError::new(
                provider,
                PlanErrorKind::RateLimited {
                    retry_after_secs: None,
                },
            );
            self.last_failure = Some(kind_label(&throttled.kind));
            self.state.failed(throttled.user_message());
        }
        dropped
    }

    /// Whether the latest read's outcome was a 429.
    #[must_use]
    pub fn is_rate_limited(&self) -> bool {
        self.last_failure.as_deref() == Some(RATE_LIMITED_LABEL)
    }

    /// Whether this provider is on and still waiting on its first answer.
    #[must_use]
    pub fn is_loading(&self, enabled: bool) -> bool {
        enabled && self.state.summary.is_none() && self.state.last_error.is_none()
    }

    /// Remaining seconds until the first read when this provider has no reading
    /// or error yet, no read is in flight, and a restored schedule is holding
    /// the gate closed.
    #[must_use]
    pub fn waiting_secs(&self, enabled: bool, now: u64, cadence_secs: u64) -> Option<u64> {
        if !self.is_loading(enabled) || self.in_flight {
            return None;
        }
        match gate(enabled, self, now, cadence_secs) {
            Gate::Wait(secs) => Some(secs),
            _ => None,
        }
    }
}

/// [`kind_label`] of a 429.
const RATE_LIMITED_LABEL: &str = "rate-limited";

/// A name for a failure kind that is safe to write to the log: a fixed word per
/// variant, never the `Unreachable` / `Undecodable` detail (which can carry
/// transport text) and never a header, a URL or a token. `Http` carries its
/// status code (a `u16` from a fixed field, not server text), so a 401 turning
/// into a 503 is a different kind.
fn kind_label(kind: &PlanErrorKind) -> String {
    let word = match kind {
        PlanErrorKind::NotSignedIn => "not-signed-in",
        PlanErrorKind::NoSubscription => "no-subscription",
        PlanErrorKind::KeychainRefused => "keychain-refused",
        PlanErrorKind::CredentialUnreadable => "credential-unreadable",
        PlanErrorKind::SignInExpired => "sign-in-expired",
        PlanErrorKind::MissingScope => "missing-scope",
        PlanErrorKind::RateLimited { .. } => RATE_LIMITED_LABEL,
        PlanErrorKind::Http { status } => return format!("http-status {status}"),
        PlanErrorKind::Unreachable(_) => "unreachable",
        PlanErrorKind::Undecodable(_) => "undecodable",
        PlanErrorKind::CliFailed(_) => "cli-failed",
    };
    word.to_owned()
}

/// Records one read's outcome on `source` and returns the log lines it earns:
/// one when the failure kind changes (ok to failed, failed to a different
/// kind, failed to ok), one when this outcome parks the provider, and one when
/// it backs the provider off after a 429: one line per 429, naming the wait and
/// whether it is the service's `Retry-After` (when that is longer than the
/// backoff) or the backoff. Polls the gate skips never get here, so a parked or
/// waiting provider logs nothing more. The lines name the provider and fixed
/// words only.
pub(crate) fn record_outcome(
    source: &mut PlanSource,
    provider: Provider,
    failure: Option<&PlanUsageError>,
    now: u64,
    cadence_secs: u64,
) -> Vec<String> {
    let id = section_id(provider);
    let mut lines = Vec::new();
    let label = failure.map(|error| kind_label(&error.kind));
    if label != source.last_failure {
        match (source.last_failure.as_deref(), label.as_deref()) {
            (None, Some(new)) => lines.push(format!("plan usage: {id} read failed ({new})")),
            (Some(old), Some(new)) => {
                lines.push(format!("plan usage: {id} failure changed ({old} -> {new})"));
            }
            (Some(old), None) => {
                lines.push(format!("plan usage: {id} read ok again (was {old})"));
            }
            (None, None) => {}
        }
        source.last_failure = label;
    }
    if let Some(error) = failure {
        if error.kind == PlanErrorKind::KeychainRefused {
            source.parked = true;
            lines.push(format!(
                "plan usage: {id} parked until Plan limits is removed and added back"
            ));
        }
        if matches!(error.kind, PlanErrorKind::RateLimited { .. }) {
            source.rate_limited = source.rate_limited.saturating_add(1);
            let backoff = backoff_secs(source.rate_limited, cadence_secs);
            let retry_after = error.retry_after_secs();
            // The service's own word wins when it asks for longer.
            let wait = backoff.max(retry_after.unwrap_or(0));
            source.not_before = Some(now.saturating_add(wait));
            lines.push(match retry_after.filter(|secs| *secs > backoff) {
                Some(secs) => format!("plan usage: {id} retry-after {secs}s"),
                None => format!(
                    "plan usage: {id} backing off {wait}s after {} rate limit(s) in a row",
                    source.rate_limited
                ),
            });
        } else {
            // Another failure waits only the cadence, and leaves the count.
            source.not_before = None;
        }
    } else {
        source.not_before = None;
        source.rate_limited = 0;
    }
    if !source.is_rate_limited() {
        source.status_line = None;
    }
    lines
}

/// What a pass does for one provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// The operator has not turned it on. Nothing is read.
    Off,
    /// The keychain refused; nothing is read until the toggle is flipped.
    Parked,
    /// Not due for this many seconds.
    Wait(u64),
    /// Read now.
    Due,
}

/// Whether `source` may be read at `now`. Pure: the whole opt-in and schedule
/// decision, with no I/O.
#[must_use]
pub fn gate(enabled: bool, source: &PlanSource, now: u64, cadence_secs: u64) -> Gate {
    if !enabled {
        return Gate::Off;
    }
    if source.parked {
        return Gate::Parked;
    }
    let due_at = source
        .last_attempt
        .map_or(now, |at| at.saturating_add(cadence_secs))
        .max(source.not_before.unwrap_or(0));
    if due_at <= now {
        Gate::Due
    } else {
        Gate::Wait(due_at - now)
    }
}

/// One pass for one provider.
///
/// `read` borrows the credential and `fetch` sends the one request; the
/// credential goes from one to the other and is dropped. Neither is called
/// unless [`gate`] says [`Gate::Due`], which it never does for a provider the
/// operator has not turned on.
///
/// `enabled` is asked **here, at this provider's turn**, not taken as a value
/// the caller read earlier. The loop polls Claude before Codex, and Claude's
/// reader can wait up to a minute on a keychain prompt: an opt-in read once for
/// the whole pass would let Codex be read after the operator had turned it off
/// during that wait, which is the one thing the opt-in promises cannot happen.
///
/// Returns the gate this pass acted on. The log lines go to stderr.
pub async fn poll<T, E, R, RF, F, FF>(
    usage: &Mutex<UsageState>,
    provider: Provider,
    enabled: E,
    now: u64,
    cadence_secs: u64,
    read: R,
    fetch: F,
) -> Gate
where
    E: FnOnce() -> bool,
    R: FnOnce() -> RF,
    RF: Future<Output = Result<T, PlanErrorKind>>,
    F: FnOnce(T) -> FF,
    FF: Future<Output = Result<PlanUsage, PlanUsageError>>,
{
    poll_logged(
        usage,
        provider,
        enabled,
        now,
        cadence_secs,
        read,
        fetch,
        |line| eprintln!("{line}"),
    )
    .await
}

/// [`poll`] with the log sink as a parameter, so a test can read the lines.
/// `log` is called after the usage lock is released: `eprintln!` panics on a
/// broken stderr pipe, and a panic under the lock would poison `UsageState`.
#[allow(clippy::too_many_arguments)]
pub async fn poll_logged<T, E, R, RF, F, FF, L>(
    usage: &Mutex<UsageState>,
    provider: Provider,
    enabled: E,
    now: u64,
    cadence_secs: u64,
    read: R,
    fetch: F,
    mut log: L,
) -> Gate
where
    L: FnMut(&str),
    E: FnOnce() -> bool,
    R: FnOnce() -> RF,
    RF: Future<Output = Result<T, PlanErrorKind>>,
    F: FnOnce(T) -> FF,
    FF: Future<Output = Result<PlanUsage, PlanUsageError>>,
{
    // Before the usage lock, not under it: the caller's answer reads the store,
    // and holding one lock while taking the other is how an ordering deadlock
    // starts.
    let enabled = enabled();
    let generation = {
        let mut state = usage.lock().expect("usage state poisoned");
        let source = state.plan_mut(provider);
        match gate(enabled, source, now, cadence_secs) {
            Gate::Off => {
                // The opt-in. Return before anything is read, and drop what an
                // earlier "on" left behind.
                source.reset();
                return Gate::Off;
            }
            Gate::Due => {
                // Before the request, like every metered provider, so the
                // section says it is reading rather than waiting on the round
                // trip to learn it exists.
                source.state.begin();
                source.last_attempt = Some(now);
                source.in_flight = true;
                source.generation
            }
            other => return other,
        }
    };

    let outcome = match read().await {
        Ok(credential) => fetch(credential).await,
        Err(kind) => Err(PlanUsageError::new(provider, kind)),
    };

    let mut state = usage.lock().expect("usage state poisoned");
    let source = state.plan_mut(provider);
    if source.generation != generation {
        // Turned off (or off and on) while this read was in flight.
        return Gate::Due;
    }
    source.in_flight = false;
    let lines = match outcome {
        Ok(reading) => {
            let lines = record_outcome(source, provider, None, now, cadence_secs);
            let note = reading.is_empty().then(|| NO_WINDOWS_MESSAGE.to_owned());
            source.state.succeeded(reading, now, note);
            lines
        }
        Err(error) => {
            let lines = record_outcome(source, provider, Some(&error), now, cadence_secs);
            source.state.failed(error.user_message());
            lines
        }
    };
    drop(state);
    for line in lines {
        log(&line);
    }
    Gate::Due
}

/// How long the loop may sleep before some provider is due, at most
/// `cadence_secs` and at least one second.
#[must_use]
pub fn next_wake(
    sources: &[(bool, &PlanSource)],
    now: u64,
    cadence_secs: u64,
) -> std::time::Duration {
    let soonest = sources
        .iter()
        .filter_map(
            |&(enabled, source)| match gate(enabled, source, now, cadence_secs) {
                Gate::Wait(secs) => Some(secs),
                Gate::Due => Some(0),
                Gate::Off | Gate::Parked => None,
            },
        )
        .min()
        .unwrap_or(cadence_secs);
    std::time::Duration::from_secs(soonest.clamp(1, cadence_secs.max(1)))
}

/// How long the loop should sleep across every [`Provider::ALL`] entry.
#[must_use]
pub fn next_wake_all(inputs: PlanInputs, usage: &UsageState, now: u64) -> std::time::Duration {
    let entries: Vec<(bool, &PlanSource)> = Provider::ALL
        .into_iter()
        .map(|p| (inputs.enabled(p), usage.plan(p)))
        .collect();
    next_wake(&entries, now, inputs.cadence_secs)
}

/// Every provider's schedule, as the poll loop persists them.
#[must_use]
pub fn snapshot(usage: &UsageState) -> Schedules {
    let mut schedules = Schedules::default();
    for provider in Provider::ALL {
        schedules.set(provider, usage.plan(provider).schedule());
    }
    schedules
}

/// Puts persisted schedules back, once, at launch. A provider that is off drops
/// what this restores at its first pass ([`gate`] says [`Gate::Off`]). Returns
/// the log lines for any wait it dropped as impossible.
pub fn restore(
    usage: &mut UsageState,
    schedules: &Schedules,
    now: u64,
    cadence_secs: u64,
) -> Vec<String> {
    let mut lines = Vec::new();
    for provider in Provider::ALL {
        if usage
            .plan_mut(provider)
            .restore(provider, schedules.get(provider), now, cadence_secs)
        {
            lines.push(format!(
                "plan usage: {} saved wait was dated past any possible wait, dropped",
                section_id(provider)
            ));
        }
    }
    lines
}

/// The schedule file as the poll loop keeps it: loaded and restored once at
/// launch, rewritten after a pass only when it changed. A failed write is kept
/// as unsaved and tried again on the next pass.
#[derive(Debug)]
pub struct SchedulePersistence {
    dir: Option<std::path::PathBuf>,
    saved: Schedules,
    failing: bool,
}

impl SchedulePersistence {
    /// Loads the file in `dir` and restores it into `usage`. The lines to log.
    pub fn open(
        dir: Option<std::path::PathBuf>,
        usage: &Mutex<UsageState>,
        now: u64,
        cadence_secs: u64,
    ) -> (Self, Vec<String>) {
        let (saved, found) = dir
            .as_deref()
            .map_or((Schedules::default(), Found::Absent), |dir| {
                subscription::schedule::load_checked(dir)
            });
        let mut lines = Vec::new();
        if found == Found::Unusable {
            // No wait is owed either way; the line only says the file was there.
            lines.push(
                "plan usage: the saved read schedule could not be read, starting fresh".to_owned(),
            );
        }
        lines.extend(restore(
            &mut usage.lock().expect("usage state poisoned"),
            &saved,
            now,
            cadence_secs,
        ));
        let persistence = SchedulePersistence {
            dir,
            saved,
            failing: false,
        };
        (persistence, lines)
    }

    /// Writes the schedules if they differ from what was last saved. Logs once
    /// when saving starts failing and once when it recovers, never the path or
    /// the error's text.
    pub fn persist(&mut self, usage: &Mutex<UsageState>) -> Vec<String> {
        let now = snapshot(&usage.lock().expect("usage state poisoned"));
        let Some(dir) = self.dir.as_deref() else {
            return Vec::new();
        };
        if now == self.saved {
            return Vec::new();
        }
        match subscription::schedule::save(dir, &now) {
            Ok(()) => {
                self.saved = now;
                if std::mem::take(&mut self.failing) {
                    vec!["plan usage: the read schedule is saving again".to_owned()]
                } else {
                    Vec::new()
                }
            }
            Err(_) if self.failing => Vec::new(),
            Err(_) => {
                self.failing = true;
                vec!["plan usage: could not save the read schedule".to_owned()]
            }
        }
    }
}

/// Brings Claude's held status-line figures up to date for a render at `now`:
/// read from `dir` while the opt-in is on and the latest read was a 429, dropped
/// otherwise. The file is read outside the usage lock. Called by whatever builds
/// the panel, so the figures are as new as the status line's last write and not
/// as old as the last poll.
pub fn refresh_status_line(usage: &Mutex<UsageState>, enabled: bool, dir: Option<&Path>, now: u64) {
    let wanted = enabled
        && usage
            .lock()
            .expect("usage state poisoned")
            .plan(Provider::Claude)
            .is_rate_limited();
    let line = dir
        .filter(|_| wanted)
        .and_then(|dir| subscription::statusline::read(dir, now));
    usage
        .lock()
        .expect("usage state poisoned")
        .plan_mut(Provider::Claude)
        .status_line = line;
}

/// What the AI Usage panel reads at render time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanInputs {
    pub claude: bool,
    pub codex: bool,
    pub antigravity: bool,
    /// `PanelInterval::PlanUsage`, what each section's clock is dated against.
    pub cadence_secs: u64,
    /// Whether this machine's Claude Code logs are read at all.
    pub claude_local_logs: bool,
    /// `PanelInterval::UsageProviders`, what API spend's and Copilot's clocks are
    /// dated against.
    pub spend_cadence_secs: u64,
    /// The Copilot source's organization half is on. Read at render time, so
    /// unticking it removes its half from the card on this frame; the half owns no key to go
    /// missing.
    pub copilot_org: bool,
    /// Which of the Copilot source's personal parts are on, read at render time
    /// for the same reason: unticking one removes its piece of the card on this
    /// frame, while the token stays for the other.
    pub copilot_personal: crate::usage::CopilotPersonalReads,
}

impl PlanInputs {
    /// Everything off, as a new store starts.
    pub const OFF: PlanInputs = PlanInputs {
        claude: false,
        codex: false,
        antigravity: false,
        cadence_secs: 15 * 60,
        claude_local_logs: false,
        spend_cadence_secs: 60 * 60,
        copilot_org: false,
        copilot_personal: crate::usage::CopilotPersonalReads::NONE,
    };

    #[must_use]
    pub const fn enabled(self, provider: Provider) -> bool {
        match provider {
            Provider::Claude => self.claude,
            Provider::Codex => self.codex,
            Provider::Antigravity => self.antigravity,
        }
    }

    #[must_use]
    pub fn any_plan_enabled(self) -> bool {
        Provider::ALL.into_iter().any(|p| self.enabled(p))
    }
}

/// One provider's contribution to the AI Usage panel.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanView {
    /// The provider's section while it is on, or nothing.
    pub sections: Vec<Value>,
    /// The section's header warning, for `merged_footer`.
    pub warnings: Vec<Value>,
    /// The section's clock, for `merged_freshness`.
    pub clocks: Vec<Value>,
    /// The provider is on and has not answered yet.
    pub loading: bool,
}

/// One provider's plan block, at render time `now`. The AI Usage panel puts
/// both providers' blocks side by side, so nothing here may speak for the
/// other: every line is attributed by the name its card shows (`usage::section_name`).
#[must_use]
pub fn view(provider: Provider, source: &PlanSource, inputs: PlanInputs, now: u64) -> PlanView {
    let mut plan = PlanView {
        sections: Vec::new(),
        warnings: Vec::new(),
        clocks: Vec::new(),
        loading: false,
    };
    let enabled = inputs.enabled(provider);
    if !enabled {
        return plan;
    }
    let id = section_id(provider);
    plan.sections
        .push(section(provider, source, enabled, now, inputs.cadence_secs));
    let name = crate::usage::section_name(
        id,
        crate::usage::NameOf {
            plan: source
                .state
                .summary
                .as_ref()
                .and_then(|reading| reading.plan.as_deref()),
            login: "",
        },
    );
    // Twice the cadence: one missed read is not yet a stuck poller.
    plan.warnings.push(attributed_status_footer(
        &name,
        source.state.last_updated,
        source.state.last_error.as_deref(),
        now,
        inputs.cadence_secs.saturating_mul(2),
    ));
    plan.clocks.push(attributed_freshness_payload(
        &name,
        Freshness::classify(
            source.state.last_updated.map(|at| now.saturating_sub(at)),
            inputs.cadence_secs,
        ),
    ));
    plan.loading = source.is_loading(enabled)
        && source
            .waiting_secs(enabled, now, inputs.cadence_secs)
            .is_none();
    plan
}

/// One provider's section: its plan row and that row's meters, or a single
/// placeholder row with no meters while there is nothing to show.
fn section(
    provider: Provider,
    source: &PlanSource,
    enabled: bool,
    now: u64,
    cadence_secs: u64,
) -> Value {
    let id = section_id(provider);
    let name = plain_name(provider);
    if provider == Provider::Claude && source.is_rate_limited() {
        if let Some(row) = status_line_section(source, now, cadence_secs) {
            return row;
        }
    }
    let reading = source
        .state
        .summary
        .as_ref()
        .filter(|reading| !reading.is_empty());
    let Some(reading) = reading else {
        // A plan name with no limits is not a reading, but it is still the
        // plan: `Claude · Ultra  —` says more than `Claude  —`.
        let plan = source
            .state
            .summary
            .as_ref()
            .and_then(|reading| reading.plan.as_deref());
        let label = vm::provider_label(name, plan);
        let row = match source.waiting_secs(enabled, now, cadence_secs) {
            Some(secs) => vm::waiting_row(&label, secs),
            None => vm::placeholder_row(&label, source.is_loading(enabled)),
        };
        return row_json(id, &row);
    };
    // Pace is judged at the reading's own time, and only while it is inside the
    // same stale edge the header warns at. A reading with no time is not fresh.
    let (read_at, fresh) = match source.state.last_updated {
        Some(at) => (at, now.saturating_sub(at) <= cadence_secs.saturating_mul(2)),
        None => (now, false),
    };
    let secs = |at: u64| i64::try_from(at).unwrap_or(i64::MAX);
    let row = vm::plan_row(name, &mirror_plan(reading), secs(now), secs(read_at), fresh);
    row_json(id, &row)
}

/// The Claude row while Anthropic is refusing the plan read: Claude Code's
/// status-line figures (5h and Week only), the plan's name from the last reading
/// that had one, and the sentence that says where the figures are from and how
/// old they are. `None` when there is nothing to show, which leaves the card as
/// it was: a dash under the header's warning, or the older reading kept.
///
/// The status line is used only when it is the newer of the two: a plan read
/// that landed after the file was written is the fresher figure. Pace is judged
/// at the file's write time, inside the same stale edge the header warns at.
fn status_line_section(source: &PlanSource, now: u64, cadence_secs: u64) -> Option<Value> {
    let line = source.status_line?;
    if source
        .state
        .last_updated
        .is_some_and(|read| read > line.written_at)
    {
        return None;
    }
    let windows: Vec<vm::Window> = line
        .windows(now)
        .into_iter()
        .map(|(kind, window)| vm::Window {
            span: vm::Span::Minutes(match kind {
                StatusLineKind::FiveHour => SESSION_MINUTES,
                StatusLineKind::SevenDay => WEEK_MINUTES,
            }),
            scope: None,
            used_percent: window.used_percent,
            resets_at: window.resets_at,
        })
        .collect();
    if windows.is_empty() {
        return None;
    }
    let plan = vm::Plan {
        name: source
            .state
            .summary
            .as_ref()
            .and_then(|reading| reading.plan.clone()),
        windows,
        spend: None,
    };
    let age = line.age_secs(now);
    let fresh = age <= cadence_secs.saturating_mul(2);
    let secs = |at: u64| i64::try_from(at).unwrap_or(i64::MAX);
    let read_at = line.written_at.min(now);
    let row = vm::plan_row(
        plain_name(Provider::Claude),
        &plan,
        secs(now),
        secs(read_at),
        fresh,
    );
    let note = vm::status_line_note(age);
    let mut json = row_json(CLAUDE_ID, &row);
    // The sentence is the row's `source` alone: every surface paints that one
    // field, so folding it into `detail` as well showed it twice (#808).
    json["source"] = json!(note);
    Some(json)
}

fn mirror_plan(reading: &PlanUsage) -> vm::Plan {
    vm::Plan {
        name: reading.plan.clone(),
        windows: reading.windows.iter().map(mirror_window).collect(),
        spend: reading.spend.as_ref().map(|spend| vm::Spend {
            used: spend.used.as_ref().map(mirror_money),
            limit: spend.limit.as_ref().map(mirror_money),
            stated_percent: spend.stated_percent,
            enabled: spend.enabled,
            resets_at: None,
            reset_unreadable: false,
        }),
    }
}

/// The Copilot card's seat section: the token owner's own plan or employer
/// seat, one spend cap in US dollars (a credit is $0.01). Built by
/// [`vm::plan_row`], the function Claude's and Codex's rows are built by, so it
/// takes their meter, their colours and the red rule `dashboard::plan_rows`
/// reads, with no attention code of its own. [`copilot_card`] adds the halves.
///
/// With no reading (loading, or a failure before any figure, or one that took
/// its figure with it) it is the placeholder row: `Copilot  —`, and the header
/// line carries the reason. `Copilot · Business` once there is a reading; the
/// plan's name is GitHub's string with its first letter raised, a display
/// transform and nothing more.
pub fn copilot_seat_section(state: &crate::usage::CopilotPlanState, now: u64) -> Value {
    let id = crate::usage::COPILOT_PLAN_ID;
    let Some(seat) = state.read.summary.as_ref() else {
        let label = vm::provider_label(COPILOT_NAME, None);
        return row_json(id, &vm::placeholder_row(&label, state.read.is_loading()));
    };
    let usd = |credits: copilotusage::Credits| vm::Money {
        minor: credits.usd_minor(),
        exponent: copilotusage::USD_EXPONENT,
        currency: Some("USD".to_owned()),
    };
    let plan = vm::Plan {
        name: seat.plan.clone(),
        windows: Vec::new(),
        spend: Some(vm::Spend {
            used: Some(usd(seat.used)),
            limit: match seat.allowance {
                copilotusage::Allowance::Capped(limit) => Some(usd(limit)),
                copilotusage::Allowance::Unlimited => None,
            },
            stated_percent: None,
            enabled: None,
            resets_at: seat.resets_at,
            reset_unreadable: seat.reset_unreadable,
        }),
    };
    let secs = |at: u64| i64::try_from(at).unwrap_or(i64::MAX);
    let read_at = state.read.last_updated.unwrap_or(now);
    row_json(
        id,
        &vm::plan_row(COPILOT_NAME, &plan, secs(now), secs(read_at), true),
    )
}

/// The provider's name in the Copilot card's label.
pub(crate) const COPILOT_NAME: &str = "Copilot";

/// The one Copilot card: the seat's section (its budget meter and
/// `Copilot · Business` label) with the billing halves that are set up under
/// it as `halves`. `None` when no Copilot part is set up at all.
///
/// With no seat read set up (only the organization half, say) the card is
/// just `Copilot` with no figure of its own: nothing was asked of the seat, so
/// nothing is said about it, which is not the `—` of a seat that was asked and
/// is unknown.
pub fn copilot_card(seat: Option<Value>, halves: Vec<Value>) -> Option<Value> {
    if seat.is_none() && halves.is_empty() {
        return None;
    }
    let mut card = seat.unwrap_or_else(|| {
        row_json(
            crate::usage::COPILOT_PLAN_ID,
            &vm::PlanRow {
                label: COPILOT_NAME.to_owned(),
                value: String::new(),
                value_color: color::MUTED,
                color: color::MUTED,
                detail: String::new(),
                metrics: Vec::new(),
            },
        )
    });
    card["halves"] = Value::Array(halves);
    Some(card)
}

fn mirror_window(window: &PlanWindow) -> vm::Window {
    vm::Window {
        span: match window.span {
            WindowSpan::Minutes(minutes) => vm::Span::Minutes(minutes),
            WindowSpan::Unstated(Slot::Primary) => vm::Span::Primary,
            WindowSpan::Unstated(Slot::Secondary) => vm::Span::Secondary,
        },
        scope: window.scope.clone(),
        used_percent: window.used_percent,
        resets_at: window.resets_at.map(|at| at.timestamp()),
    }
}

fn mirror_money(money: &Money) -> vm::Money {
    vm::Money {
        minor: money.minor,
        exponent: money.exponent,
        currency: money.currency.clone(),
    }
}

/// A plan section as the panel and the tile both read it: the row the tile
/// lists, and the meters under it.
fn row_json(id: &str, row: &vm::PlanRow) -> Value {
    json!({
        "id": id,
        "label": row.label,
        "value": row.value,
        "valueColor": color::hex(row.value_color),
        "color": color::hex(row.color),
        "detail": row.detail,
        "metrics": row.metrics.iter().map(metric_json).collect::<Vec<_>>(),
    })
}

/// One meter, in the Machines tile's metric shape plus a pace tick and a note.
fn metric_json(metric: &vm::Metric) -> Value {
    let mut out = json!({
        "label": metric.label,
        "value": metric.value,
        "fraction": metric.fraction,
        "color": color::hex(metric.color),
        "pace": metric.pace,
        "note": metric.note,
    });
    if metric.full {
        out["span"] = json!("full");
    }
    // Only when set: an absent key is a note that stays a hover title.
    if metric.note_shown {
        out["noteShown"] = json!(true);
    }
    out
}

#[cfg(test)]
mod tests;
