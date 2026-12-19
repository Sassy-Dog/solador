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
//!    default). [`poll`] asks [`gate`] before it calls the reader, and a
//!    provider that is off has its retained reading dropped, with whose it was.
//!    The account is asked for behind the same opt-in ([`note_identity`]). On a
//!    Mac, Claude Code's sign-in is a keychain item, and reading it from another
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
//! The sign-in goes from its file or keychain item into the one request inside
//! `subscription::machine::read` and never reaches this module: no field here
//! holds a token, and the state records only the reading, the sentence for a
//! failure and the account's one-way fingerprint. It is never copied into
//! Solador's own credential store.
//!
//! # Whose reading it is
//!
//! A sign-in can be switched to another account at any time, and figures on the
//! card are one account's. So the loop looks at least every minute
//! ([`loop_sleep`]), and a different fingerprint drops the old account's
//! figures and its wait and reads at once ([`PlanSource`]'s `switch_account`).
//! A reading that turns out to be another account's is dropped
//! ([`PlanErrorKind::AccountChanged`]) and tried again on the next pass, once.
//! One that names no account is kept as nobody's, and the next account seen
//! does not inherit it.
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
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use subscription::identity::{Fingerprint, Identity};
use subscription::machine::{self, Clients, Identified, Machine};
pub use subscription::poller::Gate;
use subscription::poller::Poller;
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
    /// When it may next be read, its backoff and its park.
    pub(crate) poller: Poller,
    /// The account the card belongs to, and since when. Unknown while the
    /// provider is off, and always for Antigravity.
    pub identity: Identity,
    /// Claude Code's status-line figures, held only while the latest read was a
    /// 429 ([`refresh_status_line`]). A success, a reset or any other outcome
    /// drops them.
    pub(crate) status_line: Option<StatusLine>,
}

impl PlanSource {
    /// Back to "off": no reading, no schedule, no identity, not parked. What a
    /// toggle in either direction does, so turning a provider back on starts
    /// clean and a parked one is asked again.
    pub fn reset(&mut self) {
        self.poller.reset();
        self.identity = Identity::default();
        self.state = ProviderState::default();
        self.status_line = None;
        self.state.unconfigure();
    }

    /// The sign-in is another account's now: the figures were the old one's (or
    /// nobody's), and so was the wait, so both go and the provider is due. It
    /// stays set up, which [`reset`](Self::reset) would deny.
    ///
    /// A provider parked by a refused keychain stays parked and keeps saying so:
    /// only the operator asks that prompt again.
    fn switch_account(&mut self) {
        self.status_line = None;
        if self.poller.is_parked() {
            let refused = self.state.last_error.take();
            self.state.clear_figures();
            self.state.last_error = refused;
        } else {
            self.state.clear_figures();
            self.poller.reset();
        }
    }

    /// Clears this provider's cadence and backoff waits without dropping its
    /// retained reading, so an explicit operator Check runs on the next wake.
    pub fn force_due(&mut self) {
        self.poller.force_due();
    }

    /// Parks the provider, as a refused keychain does. For tests elsewhere in
    /// the crate that need a parked provider without a keychain.
    #[cfg(test)]
    pub fn park_for_test(&mut self) {
        let refused = PlanUsageError::new(Provider::Claude, PlanErrorKind::KeychainRefused);
        let generation = self.poller.begin(0);
        self.poller
            .settle(generation, CLAUDE_ID, Some(&refused), 0, 900);
    }

    /// The part of this that outlives a relaunch: the schedule, and whose it is.
    #[must_use]
    pub fn schedule(&self) -> Schedule {
        Schedule {
            identity: self.identity.fingerprint,
            identity_since: self.identity.since,
            ..self.poller.schedule()
        }
    }

    /// Puts a persisted schedule back, at launch, and whose it was whatever
    /// became of its wait. A latest outcome of 429 comes back as the failure it
    /// was, so the card says so before the first read. Returns whether a time the
    /// file cannot honestly hold was dropped ([`Poller::restore`]).
    pub fn restore(
        &mut self,
        provider: Provider,
        schedule: Schedule,
        now: u64,
        cadence_secs: u64,
    ) -> bool {
        let dropped = self.poller.restore(schedule, now, cadence_secs);
        // Antigravity's reader names no account, so one in a hand-edited file
        // would refuse every reading it gives.
        if meta(provider).borrows_sign_in {
            self.identity = Identity {
                fingerprint: schedule.identity,
                // An account is never without a time, which is what keeps an
                // older status line off its card, and never one in the future,
                // which would keep every status line off it.
                since: schedule
                    .identity
                    .map(|_| schedule.identity_since.map_or(now, |since| since.min(now))),
            };
        }
        if schedule.last_was_rate_limited {
            let throttled = PlanUsageError::new(
                provider,
                PlanErrorKind::RateLimited {
                    retry_after_secs: None,
                },
            );
            self.state.failed(throttled.user_message());
        }
        dropped
    }

    /// Whether the latest read's outcome was a 429.
    #[must_use]
    pub fn is_rate_limited(&self) -> bool {
        self.poller.is_rate_limited()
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
        if !self.is_loading(enabled) || self.poller.in_flight() {
            return None;
        }
        match self.poller.gate(enabled, now, cadence_secs) {
            Gate::Wait(secs) => Some(secs),
            _ => None,
        }
    }
}

/// Records one read's outcome on `source` ([`Poller::settle`]) and returns the
/// log lines it earns, or `None` when the read's `generation` is stale. Also
/// drops the status-line figures unless the latest read was a 429.
fn settle_outcome(
    source: &mut PlanSource,
    provider: Provider,
    generation: u64,
    failure: Option<&PlanUsageError>,
    now: u64,
    cadence_secs: u64,
) -> Option<Vec<String>> {
    let lines =
        source
            .poller
            .settle(generation, section_id(provider), failure, now, cadence_secs)?;
    if !source.is_rate_limited() {
        source.status_line = None;
    }
    Some(lines)
}

/// A read begun and settled in one step: what a pass does when nothing awaits
/// in between.
pub(crate) fn record_outcome(
    source: &mut PlanSource,
    provider: Provider,
    failure: Option<&PlanUsageError>,
    now: u64,
    cadence_secs: u64,
) -> Vec<String> {
    let generation = source.poller.begin(now);
    settle_outcome(source, provider, generation, failure, now, cadence_secs)
        .expect("a generation begun a moment ago is current")
}

/// Whether `source` may be read at `now`. Pure: the whole opt-in and schedule
/// decision, with no I/O.
#[must_use]
pub fn gate(enabled: bool, source: &PlanSource, now: u64, cadence_secs: u64) -> Gate {
    source.poller.gate(enabled, now, cadence_secs)
}

/// One pass for a provider whose sign-in is borrowed (Claude, Codex): whose the
/// sign-in is now, then [`poll`] with [`machine::read`].
///
/// `enabled` is asked again by [`poll`] after the account is read, so a provider
/// turned off during that has no sign-in read.
pub async fn poll_signed_in<M: Machine, E: Fn() -> bool>(
    usage: &Mutex<UsageState>,
    machine: &Arc<M>,
    clients: &Clients,
    provider: Provider,
    enabled: E,
    now: DateTime<Utc>,
    cadence_secs: u64,
) -> Gate {
    let at = u64::try_from(now.timestamp()).unwrap_or(0);
    note_identity(usage, machine, provider, &enabled, at).await;
    poll(usage, provider, &enabled, at, cadence_secs, || {
        machine::read(Arc::clone(machine), clients, provider, now)
    })
    .await
}

/// Notices that `provider` is signed in to another account than its card's, and
/// clears the old one's figures and wait ([`PlanSource`]'s `switch_account`).
/// The first account seen after figures read for nobody clears those the same
/// way. With no reading held there is nothing to clear, and a wait restored from
/// a file that names no account is kept.
///
/// Nothing is opened while the provider is off. The files are read on the
/// blocking pool with no lock held, and an answer that lands after the provider
/// was reset (turned off, or off and on) is dropped. No answer, a reader that
/// panicked included, changes nothing.
async fn note_identity<M: Machine>(
    usage: &Mutex<UsageState>,
    machine: &Arc<M>,
    provider: Provider,
    enabled: impl Fn() -> bool,
    now: u64,
) {
    // Before the usage lock, for the reason [`poll_logged`] gives.
    if !enabled() {
        return;
    }
    let generation = usage
        .lock()
        .expect("usage state poisoned")
        .plan(provider)
        .poller
        .generation();
    let asked = Arc::clone(machine);
    let seen: Option<Fingerprint> =
        tokio::task::spawn_blocking(move || machine::identity_of(&*asked, provider))
            .await
            .unwrap_or(None);
    let mut state = usage.lock().expect("usage state poisoned");
    let source = state.plan_mut(provider);
    if source.poller.generation() != generation {
        return;
    }
    let unattributed = source.identity.fingerprint.is_none() && source.state.summary.is_some();
    let switched = source.identity.note(seen, now);
    if switched || (unattributed && seen.is_some()) {
        source.switch_account();
    }
}

/// One pass for one provider.
///
/// `read` makes the whole read: the sign-in, the one request, and whose it is.
/// It is not called unless [`gate`] says [`Gate::Due`], which it never does for
/// a provider the operator has not turned on. A reading for another account
/// than the card's is [`PlanErrorKind::AccountChanged`] and is dropped; one that
/// names no account is kept, and the card is nobody's from then on.
///
/// `enabled` is asked **here, at this provider's turn**, not taken as a value
/// the caller read earlier. The loop polls Claude before Codex, and Claude's
/// reader can wait up to a minute on a keychain prompt: an opt-in read once for
/// the whole pass would let Codex be read after the operator had turned it off
/// during that wait, which is the one thing the opt-in promises cannot happen.
///
/// Returns the gate this pass acted on. The log lines go to stderr.
pub async fn poll<E, R, RF>(
    usage: &Mutex<UsageState>,
    provider: Provider,
    enabled: E,
    now: u64,
    cadence_secs: u64,
    read: R,
) -> Gate
where
    E: FnOnce() -> bool,
    R: FnOnce() -> RF,
    RF: Future<Output = Result<Identified, PlanUsageError>>,
{
    poll_logged(usage, provider, enabled, now, cadence_secs, read, |line| {
        eprintln!("{line}");
    })
    .await
}

/// [`poll`] with the log sink as a parameter, so a test can read the lines.
/// `log` is called after the usage lock is released: `eprintln!` panics on a
/// broken stderr pipe, and a panic under the lock would poison `UsageState`.
pub async fn poll_logged<E, R, RF, L>(
    usage: &Mutex<UsageState>,
    provider: Provider,
    enabled: E,
    now: u64,
    cadence_secs: u64,
    read: R,
    mut log: L,
) -> Gate
where
    L: FnMut(&str),
    E: FnOnce() -> bool,
    R: FnOnce() -> RF,
    RF: Future<Output = Result<Identified, PlanUsageError>>,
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
                source.poller.begin(now)
            }
            other => return other,
        }
    };

    let outcome = read().await;

    let mut state = usage.lock().expect("usage state poisoned");
    let source = state.plan_mut(provider);
    let outcome = outcome.and_then(|read| {
        if source.identity.accepts(read.fingerprint) {
            Ok(read)
        } else {
            Err(PlanUsageError::new(provider, PlanErrorKind::AccountChanged))
        }
    });
    let lines = match outcome {
        Ok(Identified {
            usage: reading,
            fingerprint,
        }) => {
            let Some(lines) = settle_outcome(source, provider, generation, None, now, cadence_secs)
            else {
                // Turned off (or off and on) while this read was in flight.
                return Gate::Due;
            };
            // Accepted, so this is the account already known, the first one
            // seen, or nobody: the next switch is judged against it.
            source.identity.attribute(fingerprint, now);
            let note = reading.is_empty().then(|| NO_WINDOWS_MESSAGE.to_owned());
            source.state.succeeded(reading, now, note);
            lines
        }
        Err(error) => {
            let Some(lines) = settle_outcome(
                source,
                provider,
                generation,
                Some(&error),
                now,
                cadence_secs,
            ) else {
                return Gate::Due;
            };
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
pub fn next_wake(sources: &[(bool, &PlanSource)], now: u64, cadence_secs: u64) -> Duration {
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
    Duration::from_secs(soonest.clamp(1, cadence_secs.max(1)))
}

/// The longest an account switch goes unnoticed.
const SWITCH_CHECK: Duration = Duration::from_secs(60);

/// How long the loop sleeps: until some [`Provider::ALL`] entry is due, and at
/// most [`SWITCH_CHECK`] while a borrowed sign-in is on. An early wake only looks
/// at whose the sign-in is; [`gate`] still decides whether anything is read.
#[must_use]
pub fn loop_sleep(inputs: PlanInputs, usage: &UsageState, now: u64) -> Duration {
    let entries: Vec<(bool, &PlanSource)> = Provider::ALL
        .into_iter()
        .map(|p| (inputs.enabled(p), usage.plan(p)))
        .collect();
    let wake = next_wake(&entries, now, inputs.cadence_secs);
    let can_switch = Provider::ALL
        .into_iter()
        .any(|p| inputs.enabled(p) && meta(p).borrows_sign_in);
    if can_switch {
        wake.min(SWITCH_CHECK)
    } else {
        wake
    }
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
///
/// The file does not say whose figures it holds, so one written before the
/// card's account was first seen is not used: it may be the previous account's.
/// The two are compared under the lock that stores the result, so a switch
/// noticed while the file was being read counts. With no account known, any file
/// is taken.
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
    let mut state = usage.lock().expect("usage state poisoned");
    let source = state.plan_mut(Provider::Claude);
    let since = source.identity.since;
    source.status_line = line.filter(|line| since.is_none_or(|since| line.written_at >= since));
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
                reason: None,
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
    let mut out = json!({
        "id": id,
        "label": row.label,
        "value": row.value,
        "valueColor": color::hex(row.value_color),
        "color": color::hex(row.color),
        "detail": row.detail,
        "metrics": row.metrics.iter().map(metric_json).collect::<Vec<_>>(),
    });
    // Only when the value is `—` with a reason (#925); absent otherwise.
    if let Some(reason) = &row.reason {
        out["reason"] = json!(reason);
    }
    out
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
