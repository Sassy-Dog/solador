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
//!    refused keychain is not asked again until the toggle is flipped, so a
//!    "Deny" is not repeated every 15 minutes: a sign-in in the file is still
//!    read, and with none Claude is **parked**. A read that is due is still
//!    **left to a host** that has a current reading of the same subscription
//!    ([`covered_by_a_host`]), which changes nothing in the schedule.
//! 3. **The cards.** Words, colours and pace come from `viewmodel::plan_usage`;
//!    this module only assembles them into the panel's payload: one card per
//!    Claude or Codex subscription (`Claude · Ultra`), carrying a meter per
//!    limit. Its sources are this machine's own read, Claude Code's status line
//!    (`subscription::statusline`) and each host's report, and
//!    `viewmodel::plan_sources` alone chooses between them, names the card and
//!    decides whether it warns.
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
//! figures and reads at once, unless the new account was left inside a 429's
//! wait that is still running. A reading that turns out to be another account's
//! is dropped ([`PlanErrorKind::AccountChanged`]) and tried again on the next
//! pass, once. One that names no account is kept as nobody's, and the next
//! account seen does not inherit it. The rules are `subscription::account`'s;
//! this module asks who is signed in and drops what the card holds.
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
use subscription::account::{Account, Settled};
use subscription::identity::{Fingerprint, Identity};
use subscription::keychain::KeychainRefusal;
use subscription::machine::{self, Clients, Identified, Machine};
pub use subscription::poller::Gate;
use subscription::report::{Report, Timed};
use subscription::schedule::{Found, Schedule, Schedules};
use subscription::statusline::StatusLine;
use subscription::{
    Money, PlanErrorKind, PlanUsage, PlanUsageError, PlanWindow, Provider, Slot, WindowSpan,
    NO_WINDOWS_MESSAGE,
};
use viewmodel::color;
use viewmodel::freshness::Freshness;
use viewmodel::plan_sources::{self, Card, Figures, MachineRef, Source};
use viewmodel::plan_usage as vm;

use crate::panel::{attributed_freshness_payload, attributed_status_footer};
use crate::usage::{ProviderState, UsageState};
use crate::HostPlans;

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

/// Looks up the [`Provider`] whose section id is `id`, or whose card it is: a
/// card's id is its provider's, then `:` and which subscription
/// ([`plan_sources::Card::id`]).
#[must_use]
pub(crate) fn from_section_id(id: &str) -> Option<Provider> {
    let base = id.split_once(':').map_or(id, |(base, _)| base);
    Provider::ALL.into_iter().find(|p| section_id(*p) == base)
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
    /// When it may next be read, its backoff and its park, and the account the
    /// card belongs to: unknown while the provider is off, and always for
    /// Antigravity.
    pub(crate) account: Account,
    /// Claude Code's status-line figures, as last read while Claude is on (at
    /// each look at the account and by [`refresh_status_line`]) and taken
    /// ([`hold_status_line`](Self::hold_status_line)). Whether they may stand for
    /// the account signed in is asked again when they are used ([`own_source`]).
    pub(crate) status_line: Option<StatusLine>,
}

impl PlanSource {
    /// Back to "off": no reading, no schedule, no identity, not parked. What a
    /// toggle in either direction does, so turning a provider back on starts
    /// clean and a parked one is asked again.
    pub fn reset(&mut self) {
        self.account.reset();
        self.state = ProviderState::default();
        self.status_line = None;
        self.state.unconfigure();
    }

    /// Takes one look at who is signed in ([`Account::note`]) and, when the card
    /// is not theirs, drops its figures. It stays set up, which
    /// [`reset`](Self::reset) would deny, and keeps the sentence that still
    /// holds: a refused keychain's, or the returning account's 429.
    pub(crate) fn note(&mut self, provider: Provider, seen: Option<Fingerprint>, now: u64) {
        let holds_reading = self.state.summary.is_some();
        if !self.account.note(seen, holds_reading, now) {
            return;
        }
        self.status_line = None;
        let refused = self
            .state
            .last_error
            .take()
            .filter(|_| self.account.poller().is_parked());
        self.state.clear_figures();
        self.state.last_error = refused;
        self.say_rate_limited(provider);
    }

    /// Takes what the status line's file holds now, if it can be this account's
    /// ([`Account::status_line_to_hold`]).
    fn hold_status_line(&mut self, read: Option<StatusLine>) {
        self.status_line = self.account.status_line_to_hold(self.status_line, read);
    }

    /// Puts the 429 sentence on the card when the schedule just put back says the
    /// latest read was one, so it is there before the next read.
    fn say_rate_limited(&mut self, provider: Provider) {
        if self.is_rate_limited() {
            let throttled = PlanUsageError::new(
                provider,
                PlanErrorKind::RateLimited {
                    retry_after_secs: None,
                },
            );
            self.state.failed(throttled.user_message());
        }
    }

    /// Clears this provider's cadence and backoff waits without dropping its
    /// retained reading, so an explicit operator Check runs on the next wake.
    pub fn force_due(&mut self) {
        self.account.poller_mut().force_due();
    }

    /// Parks the provider, as a refused keychain does. For tests elsewhere in
    /// the crate that need a parked provider without a keychain.
    #[cfg(test)]
    pub fn park_for_test(&mut self) {
        let refused = PlanUsageError::new(Provider::Claude, PlanErrorKind::KeychainRefused);
        let poller = self.account.poller_mut();
        let generation = poller.begin(0);
        poller.settle(generation, CLAUDE_ID, Some(&refused), 0, 900);
    }

    /// The part of this that outlives a relaunch: the schedule, and whose it is.
    #[must_use]
    pub fn schedule(&self) -> Schedule {
        self.account.schedule()
    }

    /// Puts a persisted schedule back, at launch ([`Account::restore`]). A latest
    /// outcome of 429 comes back as the failure it was, so the card says so before
    /// the first read. Returns whether a time the file cannot honestly hold was
    /// dropped.
    pub fn restore(
        &mut self,
        provider: Provider,
        mut schedule: Schedule,
        now: u64,
        cadence_secs: u64,
    ) -> bool {
        // Antigravity's reader names no account, so one in a hand-edited file
        // is nobody's.
        if !meta(provider).borrows_sign_in {
            schedule.identity = None;
        }
        let dropped = self.account.restore(schedule, now, cadence_secs);
        self.say_rate_limited(provider);
        dropped
    }

    /// Whether the latest read's outcome was a 429.
    #[must_use]
    pub fn is_rate_limited(&self) -> bool {
        self.account.poller().is_rate_limited()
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
        if !self.is_loading(enabled) || self.account.poller().in_flight() {
            return None;
        }
        match self.account.poller().gate(enabled, now, cadence_secs) {
            Gate::Wait(secs) => Some(secs),
            _ => None,
        }
    }
}

/// A read begun and settled in one step, for a source put into a state with no
/// read behind it. Returns the log lines the outcome earns.
pub(crate) fn record_outcome(
    source: &mut PlanSource,
    provider: Provider,
    failure: Option<&PlanUsageError>,
    now: u64,
    cadence_secs: u64,
) -> Vec<String> {
    let poller = source.account.poller_mut();
    let generation = poller.begin(now);
    poller
        .settle(generation, section_id(provider), failure, now, cadence_secs)
        .expect("a generation begun a moment ago is current")
}

/// Whether `source` may be read at `now`. Pure: the whole opt-in and schedule
/// decision, with no I/O.
#[must_use]
pub fn gate(enabled: bool, source: &PlanSource, now: u64, cadence_secs: u64) -> Gate {
    source.account.poller().gate(enabled, now, cadence_secs)
}

/// One pass for a provider whose sign-in is borrowed (Claude, Codex): whose the
/// sign-in is now, then [`poll`] with [`machine::read`].
///
/// The account is looked at whether or not a host `covered` it, so a switch to
/// one the host does not read is read on the same pass.
///
/// `enabled` is asked again by [`poll`] after the account is read, so a provider
/// turned off during that has no sign-in read. `status_line_dir` is where Claude
/// Code's status-line file is ([`note_identity`]).
#[allow(clippy::too_many_arguments)]
pub async fn poll_signed_in<M: Machine, E: Fn() -> bool, C: FnOnce(Identity) -> bool>(
    usage: &Mutex<UsageState>,
    machine: &Arc<M>,
    clients: &Clients,
    provider: Provider,
    status_line_dir: Option<&Path>,
    enabled: E,
    covered: C,
    now: DateTime<Utc>,
    cadence_secs: u64,
) -> Gate {
    let at = u64::try_from(now.timestamp()).unwrap_or(0);
    note_identity(usage, machine, provider, status_line_dir, &enabled, at).await;
    poll(
        usage,
        provider,
        &enabled,
        covered,
        at,
        cadence_secs,
        |refusal| machine::read(Arc::clone(machine), clients, provider, refusal, now),
    )
    .await
}

/// Asks whose sign-in `provider` has now, and drops what the card holds when it
/// is not theirs ([`PlanSource::note`]).
///
/// Nothing is opened while the provider is off. The files are read on the
/// blocking pool with no lock held, and an answer that lands after the provider
/// was reset (turned off, or off and on) is dropped. No answer, a reader that
/// panicked included, changes nothing.
///
/// Claude's status line is read with it, and **first**, as the agent does: only a
/// line from before a look can be taken ([`Account::accepts_status_line`]), and a
/// file that is rewritten every few seconds is at any later moment too new.
async fn note_identity<M: Machine>(
    usage: &Mutex<UsageState>,
    machine: &Arc<M>,
    provider: Provider,
    status_line_dir: Option<&Path>,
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
        .account
        .poller()
        .generation();
    let asked = Arc::clone(machine);
    let dir = status_line_dir
        .filter(|_| provider == Provider::Claude)
        .map(Path::to_path_buf);
    // The outer `None` is a file nobody looked for, which leaves the line held.
    let (line, seen): (Option<Option<StatusLine>>, Option<Fingerprint>) =
        tokio::task::spawn_blocking(move || {
            let line = dir.map(|dir| subscription::statusline::read(&dir, now));
            (line, machine::identity_of(&*asked, provider))
        })
        .await
        .unwrap_or((None, None));
    let mut state = usage.lock().expect("usage state poisoned");
    let source = state.plan_mut(provider);
    if source.account.poller().generation() == generation {
        source.note(provider, seen, now);
        if let Some(line) = line {
            source.hold_status_line(line);
        }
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
/// `covered` says whether a host already has a current reading of the account it
/// is given ([`covered_by_a_host`]). A provider that is due and covered is left
/// alone, and the pass is [`Gate::Covered`]. It is asked only then, at this
/// provider's turn like `enabled`, and never for a read the operator asked for
/// ([`PlanSource::force_due`]).
///
/// `enabled` is asked **here, at this provider's turn**, not taken as a value
/// the caller read earlier. The loop polls Claude before Codex, and Claude's
/// reader can wait up to a minute on a keychain prompt: an opt-in read once for
/// the whole pass would let Codex be read after the operator had turned it off
/// during that wait, which is the one thing the opt-in promises cannot happen.
///
/// Returns the gate this pass acted on. The log lines go to stderr.
pub async fn poll<E, C, R, RF>(
    usage: &Mutex<UsageState>,
    provider: Provider,
    enabled: E,
    covered: C,
    now: u64,
    cadence_secs: u64,
    read: R,
) -> Gate
where
    E: FnOnce() -> bool,
    C: FnOnce(Identity) -> bool,
    R: FnOnce(KeychainRefusal) -> RF,
    RF: Future<Output = Result<Identified, PlanUsageError>>,
{
    poll_logged(
        usage,
        provider,
        enabled,
        covered,
        now,
        cadence_secs,
        read,
        |line| {
            eprintln!("{line}");
        },
    )
    .await
}

/// [`poll`] with the log sink as a parameter, so a test can read the lines.
/// `log` is called after the usage lock is released: `eprintln!` panics on a
/// broken stderr pipe, and a panic under the lock would poison `UsageState`.
#[allow(clippy::too_many_arguments)]
pub async fn poll_logged<E, C, R, RF, L>(
    usage: &Mutex<UsageState>,
    provider: Provider,
    enabled: E,
    covered: C,
    now: u64,
    cadence_secs: u64,
    read: R,
    mut log: L,
) -> Gate
where
    L: FnMut(&str),
    E: FnOnce() -> bool,
    C: FnOnce(Identity) -> bool,
    R: FnOnce(KeychainRefusal) -> RF,
    RF: Future<Output = Result<Identified, PlanUsageError>>,
{
    // Before the usage lock, not under it: the caller's answer reads the store,
    // and holding one lock while taking the other is how an ordering deadlock
    // starts.
    let enabled = enabled();
    let asks = {
        let state = usage.lock().expect("usage state poisoned");
        let source = state.plan(provider);
        let due = gate(enabled, source, now, cadence_secs) == Gate::Due;
        (due && !source.account.poller().forced()).then(|| source.account.signed_in())
    };
    // Nor is this asked under it: the answer reads the hosts' states. A lock is
    // always released before the other kind is taken, so they have no order.
    let covered = asks.is_some_and(covered);
    let (generation, refusal) = {
        let mut state = usage.lock().expect("usage state poisoned");
        let source = state.plan_mut(provider);
        match gate(enabled, source, now, cadence_secs) {
            Gate::Off => {
                // The opt-in. Return before anything is read, and drop what an
                // earlier "on" left behind.
                source.reset();
                return Gate::Off;
            }
            // Nothing is touched, so it stays due and is read by the first pass
            // that finds it uncovered.
            Gate::Due if covered => return Gate::Covered,
            Gate::Due => {
                // Before the request, like every metered provider, so the
                // section says it is reading rather than waiting on the round
                // trip to learn it exists.
                source.state.begin();
                let poller = source.account.poller_mut();
                (poller.begin(now), poller.keychain_refusal())
            }
            other => return other,
        }
    };

    let outcome = read(refusal).await;

    let mut state = usage.lock().expect("usage state poisoned");
    let source = state.plan_mut(provider);
    let Some(Settled { result, lines }) = source.account.settle(
        generation,
        provider,
        section_id(provider),
        outcome,
        now,
        cadence_secs,
    ) else {
        // Turned off (or off and on) while this read was in flight.
        return Gate::Due;
    };
    match result {
        Ok(reading) => {
            let note = reading.is_empty().then(|| NO_WINDOWS_MESSAGE.to_owned());
            source.state.succeeded(reading, now, note);
        }
        Err(error) => {
            let message = if source.account.poller().keychain_refusal().is_set() {
                error.user_message_reading_the_file()
            } else {
                error.user_message()
            };
            source.state.failed(message);
        }
    }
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
                Gate::Off | Gate::Parked | Gate::Covered => None,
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
///
/// A provider left to one of `hosts` sets no alarm: it is due all the while, and
/// the look each minute is what finds it uncovered.
#[must_use]
pub fn loop_sleep(
    inputs: PlanInputs,
    usage: &UsageState,
    hosts: &[(uuid::Uuid, String, HostPlans)],
    now: u64,
) -> Duration {
    let entries: Vec<(bool, &PlanSource)> = Provider::ALL
        .into_iter()
        .filter(|p| left_to(*p, usage.plan(*p), hosts, now).is_none())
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
/// read from `dir` while the opt-in is on, dropped otherwise, and the file is not
/// opened while it is off. The read is bounded (`statusline::read`) and made
/// outside the usage lock. Called by whatever builds the panel, so a file that is
/// gone or out of date is dropped at once, and with no account known the figures
/// are as new as the status line's last write. With one known, a line written
/// since the last look at it waits for the next ([`note_identity`]), a minute at
/// most.
pub fn refresh_status_line(usage: &Mutex<UsageState>, enabled: bool, dir: Option<&Path>, now: u64) {
    let line = dir
        .filter(|_| enabled)
        .and_then(|dir| subscription::statusline::read(dir, now));
    usage
        .lock()
        .expect("usage state poisoned")
        .plan_mut(Provider::Claude)
        .hold_status_line(line);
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
}

/// One provider's contribution to the AI Usage panel.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlanView {
    /// Each card's id, in card order; the three lists below follow it. Empty
    /// when nothing is on, here or at a host.
    pub ids: Vec<String>,
    /// Each card's section.
    pub sections: Vec<Value>,
    /// Each card's header warning, for `merged_footer`.
    pub warnings: Vec<Value>,
    /// Each card's clock, for `merged_freshness`.
    pub clocks: Vec<Value>,
    /// No card has figures, and some source has not answered yet.
    pub loading: bool,
}

/// One provider's plan cards, at render time `now`: one per subscription, from
/// this machine while its own switch is on and from every host in `hosts` that
/// reports the provider.
///
/// Which reading a card shows, what it is called and whether it warns are all
/// [`plan_sources::cards`]'s. The AI Usage panel puts every provider's blocks
/// side by side, so nothing here may speak for another: each line is attributed
/// by the name its card shows.
#[must_use]
pub fn view(
    provider: Provider,
    source: &PlanSource,
    hosts: &[(uuid::Uuid, String, HostPlans)],
    inputs: PlanInputs,
    now: u64,
) -> PlanView {
    let enabled = inputs.enabled(provider);
    if !meta(provider).borrows_sign_in {
        return if enabled {
            own_view(provider, source, inputs.cadence_secs, now)
        } else {
            PlanView::default()
        };
    }

    // Each source, with when its own last successful read was: an empty one
    // included, which no figure of the card's would say.
    let own = enabled.then(|| {
        (
            own_source(provider, source, inputs.cadence_secs, now),
            source.state.last_updated,
        )
    });
    let reported = hosts.iter().filter_map(|(id, name, plans)| {
        let report = host_report(provider, plans)?;
        let last_read = report.reading.as_ref().map(|r| r.read_at);
        Some((host_source(id, name, report), last_read))
    });
    let (sources, last_reads): (Vec<Source>, Vec<Option<u64>>) =
        own.into_iter().chain(reported).unzip();

    let cards = plan_sources::cards(section_id(provider), plain_name(provider), &sources, now);
    let wait = source.waiting_secs(enabled, now, inputs.cadence_secs);
    let mut plan = PlanView::default();
    for card in &cards {
        let wait = wait.filter(|_| card.machine == MachineRef::This);
        // Nothing read and nothing failed.
        let unanswered = card.figures.is_none() && card.warning.is_none();
        plan.loading |= unanswered && wait.is_none();
        let last_ok = |machine: &MachineRef| {
            let at = sources.iter().position(|s| s.machine == *machine)?;
            last_reads[at].filter(|at| !plan_sources::dated_ahead(*at, now))
        };
        plan.ids.push(card.id.clone());
        plan.sections.push(card_section(provider, card, wait, now));
        plan.warnings.push(card_warning(card, last_ok, now));
        plan.clocks.push(card_clock(card, now));
    }
    plan.loading &= cards.iter().all(|card| card.figures.is_none());
    plan
}

/// A card's section: its plan row and that row's meters, or a single
/// placeholder row with no meters while there is nothing to show. `wait` is how
/// long a read that has not been made yet is being put off.
fn card_section(provider: Provider, card: &Card, wait: Option<u64>, now: u64) -> Value {
    let Some((_, figures)) = &card.figures else {
        let row = match (&card.warning, wait) {
            (None, Some(secs)) => vm::waiting_row(&card.label, secs),
            (warning, _) => vm::placeholder_row(&card.label, warning.is_none()),
        };
        return noted(row_json(&card.id, &row), card, now);
    };
    // Pace is judged at the reading's own time. It is hidden exactly when the
    // card warns: a figure is never dimmed with no reason given.
    let mut row = vm::plan_row(
        plain_name(provider),
        &figures.plan,
        secs(now),
        secs(figures.read_at),
        card.warning.is_none(),
    );
    row.label.clone_from(&card.label);
    noted(row_json(&card.id, &row), card, now)
}

/// `row` with what its card says under the title. The sentence is the row's
/// `source` alone: every surface paints that one field, so folding it into
/// `detail` as well showed it twice (#808).
fn noted(mut row: Value, card: &Card, now: u64) -> Value {
    if let Some(note) = plan_sources::card_note(card, now) {
        row["source"] = json!(note);
    }
    row
}

/// A card's `⚠` line, or `Null` while some source of it is current.
///
/// `last ok` is a promise about the machine that failed, so it is that
/// machine's own last read (`last_ok`) and not the age of the figures shown,
/// which may be another's or the status line's. It is left out for a read dated
/// ahead of the clock ([`plan_sources::dated_ahead`]), whose age is not known.
fn card_warning(card: &Card, last_ok: impl Fn(&MachineRef) -> Option<u64>, now: u64) -> Value {
    let Some(warning) = &card.warning else {
        return Value::Null;
    };
    let last_updated = match warning.error {
        Some(_) => last_ok(&warning.machine),
        None => card.figures.as_ref().map(|(_, figures)| figures.read_at),
    };
    attributed_status_footer(
        &plan_sources::warning_name(card),
        last_updated,
        warning.error.as_deref(),
        now,
        card.current_for_secs,
    )
}

/// A card's clock. It fires past the edge its figures count as current to, and
/// only on a card that warns: a full reading past its own edge may still be
/// newer than a status line inside its.
fn card_clock(card: &Card, now: u64) -> Value {
    let age = card
        .figures
        .as_ref()
        .map(|(_, figures)| now.saturating_sub(figures.read_at));
    let edge = match card.warning {
        Some(_) => card.current_for_secs,
        None => u64::MAX,
    };
    attributed_freshness_payload(&card.label, Freshness::classify(age, edge))
}

/// The one card of a provider only this machine reads (Antigravity): a failure
/// warns beside a reading that is still current, and its clock is dated against
/// the cadence.
fn own_view(provider: Provider, source: &PlanSource, cadence_secs: u64, now: u64) -> PlanView {
    let id = section_id(provider);
    let state = &source.state;
    let name = vm::provider_label(
        plain_name(provider),
        state.summary.as_ref().and_then(|r| r.plan.as_deref()),
    );
    // Twice the cadence: one missed read is not yet a stuck poller.
    let stale_after = cadence_secs.saturating_mul(2);
    let wait = source.waiting_secs(true, now, cadence_secs);
    let shown = state.summary.as_ref().zip(state.last_updated);
    let row = match shown.and_then(|(reading, at)| figures(reading, at)) {
        Some(figures) => vm::plan_row(
            plain_name(provider),
            &figures.plan,
            secs(now),
            secs(figures.read_at),
            now.saturating_sub(figures.read_at) <= stale_after,
        ),
        None => match wait {
            Some(secs) => vm::waiting_row(&name, secs),
            None => vm::placeholder_row(&name, source.is_loading(true)),
        },
    };
    PlanView {
        ids: vec![id.to_owned()],
        sections: vec![row_json(id, &row)],
        warnings: vec![attributed_status_footer(
            &name,
            state.last_updated,
            state.last_error.as_deref(),
            now,
            stale_after,
        )],
        clocks: vec![attributed_freshness_payload(
            &name,
            Freshness::classify(
                state.last_updated.map(|at| now.saturating_sub(at)),
                cadence_secs,
            ),
        )],
        loading: source.is_loading(true) && wait.is_none(),
    }
}

/// Unix seconds as the viewmodel's signed ones.
fn secs(at: u64) -> i64 {
    i64::try_from(at).unwrap_or(i64::MAX)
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

/// What a host last said about `provider`, if anything. Its first report for it:
/// one machine is one source, whatever its agent sends.
fn host_report(provider: Provider, plans: &HostPlans) -> Option<&Report> {
    let HostPlans::Reported(reports) = plans else {
        return None;
    };
    reports.iter().find(|r| r.provider == provider)
}

/// One host's report as a source of its provider's cards.
///
/// The failure's words are the host's own
/// ([`PlanUsageError::host_message`]), because the sign-in that failed is on
/// that machine. A reading with no window and no spend is no figures: it would
/// otherwise win as the newest and blank a card another machine can fill. It is
/// [`NO_WINDOWS_MESSAGE`] instead, as this machine's own is ([`poll_logged`]).
#[must_use]
pub fn host_source(id: &uuid::Uuid, name: &str, report: &Report) -> Source {
    let figures = |timed: &Timed| figures(&timed.usage, timed.read_at);
    let reading = report.reading.as_ref().map(|timed| &timed.usage);
    Source {
        machine: MachineRef::Host {
            id: id.to_string(),
            name: name.to_owned(),
        },
        key: report.fingerprint.map(Fingerprint::to_hex),
        plan_name: reading.and_then(|r| r.plan.clone()),
        interval_secs: report.interval_secs,
        full: report.reading.as_ref().and_then(figures),
        status_line: report.status_line.as_ref().and_then(figures),
        error: report
            .error
            .clone()
            .map(|kind| PlanUsageError::new(report.provider, kind).host_message())
            .or_else(|| no_windows(reading)),
        // A host's refusal is its agent's to log: the wire says only why a
        // read failed, and this one worked.
        note: None,
    }
}

/// The plans one host reports, as its row in Settings says them
/// ([`plan_sources::host_line`]). Only a host that [`HostPlans::Reported`]
/// something has a line. The failures are the ones its cards would give
/// ([`host_source`]), a 429 included.
#[must_use]
pub fn host_line(id: &uuid::Uuid, name: &str, plans: &HostPlans) -> Option<String> {
    let reports: Vec<(String, Option<String>)> = Provider::ALL
        .into_iter()
        .filter_map(|provider| {
            let report = host_report(provider, plans)?;
            let error = host_source(id, name, report).error;
            Some((plain_name(provider).to_owned(), error))
        })
        .collect();
    plan_sources::host_line(&reports)
}

/// The first of `hosts` with a current plan reading of the subscription
/// `identity` names, or `None`.
///
/// Compared by the whole fingerprint, and current is [`plan_sources::is_current`]
/// of the source its card is built from, so a read is put off only while that
/// card has a plan reading to show. A status line or a reading that holds no
/// limit is none, and nor is one dated ahead of the clock. Antigravity's is never
/// a host's.
fn covering_host(
    provider: Provider,
    identity: Identity,
    hosts: &[(uuid::Uuid, String, HostPlans)],
    now: u64,
) -> Option<&str> {
    if !meta(provider).borrows_sign_in {
        return None;
    }
    let signed_in = identity.fingerprint?;
    hosts.iter().find_map(|(id, name, plans)| {
        let report = host_report(provider, plans)?;
        (report.fingerprint == Some(signed_in)
            && plan_sources::is_current(&host_source(id, name, report), now))
        .then_some(name.as_str())
    })
}

/// Whether this machine leaves `provider`'s next read to a host: one has a
/// current plan reading of the subscription `identity` names. Anthropic answers
/// even one reader with 429s, and a second asking for the same account adds to
/// them.
#[must_use]
pub fn covered_by_a_host(
    provider: Provider,
    identity: Identity,
    hosts: &[(uuid::Uuid, String, HostPlans)],
    now: u64,
) -> bool {
    covering_host(provider, identity, hosts, now).is_some()
}

/// The host `source`'s reads are left to at `now`: as [`poll`] decides it,
/// whether or not a read is due. None has them while one is out.
fn left_to<'a>(
    provider: Provider,
    source: &PlanSource,
    hosts: &'a [(uuid::Uuid, String, HostPlans)],
    now: u64,
) -> Option<&'a str> {
    let poller = source.account.poller();
    if poller.forced() || poller.in_flight() {
        return None;
    }
    covering_host(provider, source.account.signed_in(), hosts, now)
}

/// Every usage part's last read, as Settings shows it, and which plans are left
/// to a host.
///
/// A plan that is left to one loses its failure line: the figures are current
/// and the read that failed is not being made. Two stay, because they outlast
/// the host's reading: a refused keychain, which only the operator can undo, and
/// a 429 whose wait is still running, as the gate judges it at `cadence_secs`
/// ([`subscription::poller::Poller::rate_limited_until`]).
#[must_use]
pub fn part_reads(
    usage: &UsageState,
    hosts: &[(uuid::Uuid, String, HostPlans)],
    now: u64,
    cadence_secs: u64,
) -> crate::settings::PartReads {
    let mut reads = usage.part_reads();
    let mut left = Vec::new();
    for provider in Provider::ALL {
        let source = usage.plan(provider);
        let Some(host) = left_to(provider, source, hosts, now) else {
            continue;
        };
        let part = (meta(provider).vendor_scope, "subscription");
        left.push((
            part.0,
            part.1,
            crate::settings::LeftToHost {
                holder: provider.holder(),
                host: host.to_owned(),
            },
        ));
        let poller = source.account.poller();
        if poller.is_parked() || poller.rate_limited_until(now, cadence_secs).is_some() {
            continue;
        }
        reads.retain_mut(|(kind, id, read)| {
            if (*kind, *id) == part {
                read.last_error = None;
            }
            read.last_updated.is_some() || read.last_error.is_some()
        });
    }
    crate::settings::PartReads {
        now,
        reads,
        left_to: left,
    }
}

/// Which hosts may yet turn out to have a plan, as the end of a sentence:
/// `studio-mac hasn’t answered`, or `2 hosts haven’t answered`. `None` once every
/// host that is asked has answered.
#[must_use]
pub fn awaiting_hosts(hosts: &[(uuid::Uuid, String, HostPlans)]) -> Option<String> {
    let mut waiting = hosts
        .iter()
        .filter(|(_, _, plans)| *plans == HostPlans::Unknown)
        .map(|(_, name, _)| name);
    let first = waiting.next()?;
    Some(match waiting.count() {
        0 => format!("{first} hasn\u{2019}t answered"),
        more => format!("{} hosts haven\u{2019}t answered", more + 1),
    })
}

/// This machine as a source of its provider's cards.
///
/// The status line is Claude Code's, and counts only when it was written while
/// the account signed in is known to have been ([`Account::accepts_status_line`]).
fn own_source(provider: Provider, source: &PlanSource, cadence_secs: u64, now: u64) -> Source {
    let reading = source.state.summary.as_ref();
    let account = &source.account;
    Source {
        machine: MachineRef::This,
        key: account.identity().fingerprint.map(Fingerprint::to_hex),
        plan_name: reading.and_then(|r| r.plan.clone()),
        interval_secs: cadence_secs,
        full: reading
            .zip(source.state.last_updated)
            .and_then(|(reading, at)| figures(reading, at)),
        status_line: source
            .status_line
            .filter(|line| provider == Provider::Claude && account.accepts_status_line(line))
            .and_then(|line| figures(&line.usage(now, None)?, line.written_at)),
        error: source
            .state
            .last_error
            .clone()
            .or_else(|| no_windows(reading)),
        // A parked provider's failure already says the keychain refused.
        note: (account.poller().keychain_refusal().is_set() && !account.poller().is_parked())
            .then(|| provider.keychain_fallback_note()),
    }
}

/// Why a reading that holds no limit gives a card no figures.
fn no_windows(reading: Option<&PlanUsage>) -> Option<String> {
    reading?.is_empty().then(|| NO_WINDOWS_MESSAGE.to_owned())
}

/// `reading` as a card's figures, or `None` for one that holds no limit.
fn figures(reading: &PlanUsage, read_at: u64) -> Option<Figures> {
    (!reading.is_empty()).then(|| Figures {
        plan: mirror_plan(reading),
        read_at,
    })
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
