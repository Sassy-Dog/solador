//! The Claude and Codex plan limits of the user this agent runs as, behind
//! `GET /v1/plans`.
//!
//! The only part of the agent that reads another program's credential, and the
//! only part that asks anyone outside this host anything on a timer. So:
//!
//! - **Off unless the host opts in.** `SOLADOR_AGENT_PLAN_USAGE` ([`ENV_KEY`])
//!   names the providers. With none named, [`spawn`] starts no task, builds no
//!   HTTP client and opens no file. It only removes the agent's own schedule file.
//! - **Turning a provider off forgets it**, as it does in the app: whose it was
//!   and any wait leave the schedule file at the next start. Accounts may change
//!   while it is off, and an account remembered from before would let an old
//!   status line pass for the one signed in now.
//! - **The network never causes a read.** [`PlansState::report`] copies what the
//!   last [`tick`] left. Holding the bearer token buys the figures, not a
//!   request to the vendor, a keychain prompt or a file access.
//! - **Nothing that names an account leaves.** The sign-in stays inside
//!   `subscription::machine::read`, which drops it after its one request. What is
//!   held here is the figures, the failure's kind and a one-way fingerprint, and
//!   the log lines carry fixed words. [`PlansState`] has no `Debug`.
//!
//! Whose figures they are, when the next read may be made and what a 429 or a
//! refused keychain does are `subscription::account::Account`'s rules, the ones
//! the cockpit follows. Nothing here decides any of them again; this module asks
//! the machine, makes the read and holds the result.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::DateTime;
use subscription::account::{Account, Settled};
use subscription::identity::Fingerprint;
use subscription::machine::{self, Clients, Machine, ThisMachine};
use subscription::poller::Gate;
use subscription::report::{to_wire, Report, Timed};
use subscription::schedule::{self, Found, Schedule, Schedules};
use subscription::statusline::{self, StatusLine};
use subscription::{PlanErrorKind, Provider};

/// The env-file key that turns this on: a comma-separated list of `claude` and
/// `codex`.
pub const ENV_KEY: &str = "SOLADOR_AGENT_PLAN_USAGE";

/// How often each provider is read, in seconds. Not configurable.
pub const INTERVAL_SECS: u64 = 900;

/// How often the loop looks at who is signed in and at the status line, in
/// seconds. A look sends nothing.
pub const TICK_SECS: u64 = 60;

/// The read schedule's file in the agent's config directory, named like the
/// other files there because that directory is usually `~/.config`.
pub const SCHEDULE_FILE: &str = "solador-agent.plan-schedule.json";

/// How much of an unknown word in [`ENV_KEY`] is logged.
const WORD_MAX_CHARS: usize = 32;

/// Whether the agent reads this provider at all. Antigravity's CLI names no
/// account, so its figures could not be matched to anyone's, and it is never run.
const fn is_read_here(provider: Provider) -> bool {
    match provider {
        Provider::Claude | Provider::Codex => true,
        Provider::Antigravity => false,
    }
}

/// The providers a value of [`ENV_KEY`] turns on, once each and in
/// [`Provider::ALL`]'s order, and the words it holds that name none.
#[must_use]
pub fn parse_enabled(raw: Option<&str>) -> (Vec<Provider>, Vec<String>) {
    let mut named = Vec::new();
    let mut ignored = Vec::new();
    for word in raw
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|word| !word.is_empty())
    {
        match Provider::from_id(&word.to_lowercase()) {
            Some(provider) if is_read_here(provider) => named.push(provider),
            _ => ignored.push(word.to_owned()),
        }
    }
    let enabled = Provider::ALL
        .into_iter()
        .filter(|provider| named.contains(provider))
        .collect();
    (enabled, ignored)
}

/// [`parse_enabled`] at startup: says which providers are on, in one line, and
/// names each ignored word. Nothing is logged when the key is unset or empty.
#[must_use]
pub fn enabled_from(raw: Option<&str>) -> Vec<Provider> {
    let (enabled, ignored) = parse_enabled(raw);
    for word in ignored {
        let word: String = word
            .chars()
            .filter(|c| !c.is_control())
            .take(WORD_MAX_CHARS)
            .collect();
        tracing::warn!("plan usage: ignoring '{word}' in {ENV_KEY}; it takes claude and codex");
    }
    if !enabled.is_empty() {
        let names: Vec<&str> = enabled.iter().map(|provider| provider.id()).collect();
        tracing::info!(
            "plan usage: on for {}, read with this user's own sign-in",
            names.join(", ")
        );
    }
    enabled
}

/// One provider's figures, and whose they are.
struct Source {
    provider: Provider,
    /// Whose the figures are and when they may next be read.
    account: Account,
    reading: Option<Timed>,
    /// Claude only: what Claude Code's status line last wrote, when it can be
    /// this account's.
    status_line: Option<StatusLine>,
    /// Why the latest read failed. Gone when one succeeds.
    error: Option<PlanErrorKind>,
}

impl Source {
    fn new(provider: Provider) -> Self {
        Source {
            provider,
            account: Account::default(),
            reading: None,
            status_line: None,
            error: None,
        }
    }

    /// Takes one look at who is signed in ([`Account::note`]). When the figures
    /// are not theirs they go, and so does the failure, unless it still holds: a
    /// refused keychain's, or the returning account's 429.
    fn note(&mut self, seen: Option<Fingerprint>, now: u64) {
        if !self.account.note(seen, self.reading.is_some(), now) {
            return;
        }
        self.reading = None;
        self.status_line = None;
        if !self.account.poller().is_parked() {
            self.error = None;
            self.say_rate_limited();
        }
    }

    /// Puts a saved schedule back. Returns whether a wait no 429 could have
    /// asked for was dropped from it.
    fn restore(&mut self, schedule: Schedule, now: u64) -> bool {
        let dropped = self.account.restore(schedule, now, INTERVAL_SECS);
        self.say_rate_limited();
        dropped
    }

    /// A 429 whose wait was just put back is the latest read's failure.
    fn say_rate_limited(&mut self) {
        if self.account.poller().is_rate_limited() {
            self.error = Some(PlanErrorKind::RateLimited {
                retry_after_secs: None,
            });
        }
    }

    /// Takes what the file holds now, if it can be this account's
    /// ([`Account::status_line_to_hold`]).
    fn hold_status_line(&mut self, read: Option<StatusLine>) {
        self.status_line = self.account.status_line_to_hold(self.status_line, read);
    }

    fn report(&self, now: u64) -> Report {
        Report {
            provider: self.provider,
            fingerprint: self.account.identity().fingerprint,
            interval_secs: INTERVAL_SECS,
            reading: self.reading.clone(),
            // Asked now, so a window that has reset since the tick is not sent.
            status_line: self.status_line.and_then(|line| {
                Some(Timed {
                    usage: line.usage(now, None)?,
                    read_at: line.written_at,
                })
            }),
            error: self.error.clone(),
        }
    }
}

#[derive(Default)]
struct Inner {
    sources: Vec<Source>,
    /// What the schedule file holds. `None` until it has been loaded.
    saved: Option<Schedules>,
    /// The last save failed, and the log has said so.
    failing: bool,
}

/// What the agent last read, shared by the loop that reads and the route that
/// answers.
#[derive(Clone, Default)]
pub struct PlansState(Arc<Mutex<Inner>>);

impl PlansState {
    /// A state for these providers, with nothing read yet. One the agent does not
    /// read is left out.
    #[must_use]
    pub fn new(enabled: &[Provider]) -> Self {
        PlansState(Arc::new(Mutex::new(Inner {
            sources: enabled
                .iter()
                .copied()
                .filter(|provider| is_read_here(*provider))
                .map(Source::new)
                .collect(),
            ..Inner::default()
        })))
    }

    /// What `GET /v1/plans` answers at `now`: one entry per provider that is on,
    /// so an empty list says "reports none". A copy of what is held; nothing is
    /// read.
    #[must_use]
    pub fn report(&self, now: u64) -> wire::Plans {
        let reports: Vec<Report> = self
            .lock()
            .sources
            .iter()
            .map(|source| source.report(now))
            .collect();
        wire::Plans {
            plans: reports.iter().map(|report| to_wire(report, now)).collect(),
        }
    }

    /// Held for a few field copies, never across an await or a file access. A
    /// panic elsewhere must not cost the route its answer, so a poisoned lock is
    /// taken anyway: each update leaves whole values.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn providers(&self) -> Vec<Provider> {
        self.lock().sources.iter().map(|s| s.provider).collect()
    }

    /// Runs `with` on `provider`'s source under the lock. `None` when it is off.
    fn source<T>(&self, provider: Provider, with: impl FnOnce(&mut Source) -> T) -> Option<T> {
        self.lock()
            .sources
            .iter_mut()
            .find(|source| source.provider == provider)
            .map(with)
    }
}

/// Where the loop's two files of Solador's own are.
pub struct Dirs {
    /// The read schedule: the file itself ([`SCHEDULE_FILE`]). A path that cannot
    /// be written, an empty one included, costs a 429's wait at the next restart
    /// and nothing else.
    pub schedule: PathBuf,
    /// The directory Claude Code's status-line file is in
    /// ([`statusline::default_dir`]).
    pub status_line: Option<PathBuf>,
}

/// One pass: for each provider that is on, who is signed in, then at most one
/// read. Opens nothing when none is on.
pub async fn tick<M: Machine>(
    state: &PlansState,
    machine: &Arc<M>,
    clients: &Clients,
    dirs: &Dirs,
    now: u64,
) {
    let providers = state.providers();
    if providers.is_empty() {
        return;
    }
    restore(state, &dirs.schedule, now).await;
    for provider in providers {
        look(state, machine, dirs, provider, now).await;
        read_if_due(state, machine, clients, provider, now).await;
        persist(state, &dirs.schedule).await;
    }
}

/// Loads the schedule file, once per process, and at once writes it back without
/// the providers that are off. The save after the first read would drop them too,
/// but a read can take minutes, and a restart inside it must not find them again.
async fn restore(state: &PlansState, path: &Path, now: u64) {
    if state.lock().saved.is_some() {
        return;
    }
    let file = path.to_path_buf();
    let (schedules, found) = tokio::task::spawn_blocking(move || schedule::load_file(&file))
        .await
        .unwrap_or((Schedules::default(), Found::Unusable));
    let mut dropped = Vec::new();
    {
        let mut inner = state.lock();
        for source in &mut inner.sources {
            if source.restore(schedules.get(source.provider), now) {
                dropped.push(source.provider.id());
            }
        }
        inner.saved = Some(schedules);
    }
    if found == Found::Unusable {
        tracing::warn!("plan usage: the saved read schedule could not be read, starting fresh");
    }
    for id in dropped {
        tracing::warn!("plan usage: {id} saved wait was dated past any possible wait, dropped");
    }
    persist(state, path).await;
}

/// Removes the schedule file, when nothing is on. That one name and nothing else:
/// a link goes and its target stays, and no file is the usual case.
fn forget(path: &Path) {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => tracing::warn!(
            "plan usage: off, but could not remove the read schedule ({})",
            error.kind()
        ),
        _ => {}
    }
}

/// Takes one look at who `provider` is signed in as, and at the status line.
///
/// The status line is read **first**. The file does not say whose figures it
/// holds, so a switch that lands between the two must be seen by the second: the
/// new account's first-seen time is then later than the file, and it is not used.
/// The other way round it could be held as the old account's until the next look.
/// `now` is from before both, so a line written by then is taken at once; one
/// dated a moment later waits for the next look, and the line held stays.
async fn look<M: Machine>(
    state: &PlansState,
    machine: &Arc<M>,
    dirs: &Dirs,
    provider: Provider,
    now: u64,
) {
    let generation = |source: &mut Source| source.account.poller().generation();
    let Some(before) = state.source(provider, generation) else {
        return;
    };
    let asked = Arc::clone(machine);
    let status_line = dirs
        .status_line
        .clone()
        .filter(|_| provider == Provider::Claude);
    // A reader that panicked saw nobody, which changes nothing.
    let (line, seen) = tokio::task::spawn_blocking(move || {
        let line = status_line.and_then(|dir| statusline::read(&dir, now));
        (line, machine::identity_of(&*asked, provider))
    })
    .await
    .unwrap_or((None, None));
    state.source(provider, |source| {
        if source.account.poller().generation() == before {
            source.note(seen, now);
            source.hold_status_line(line);
        }
    });
}

/// Reads `provider`'s plan if its schedule says it is due.
async fn read_if_due<M: Machine>(
    state: &PlansState,
    machine: &Arc<M>,
    clients: &Clients,
    provider: Provider,
    now: u64,
) {
    let begun = state.source(provider, |source| {
        let poller = source.account.poller_mut();
        (poller.gate(true, now, INTERVAL_SECS) == Gate::Due)
            .then(|| (poller.begin(now), poller.keychain_refusal()))
    });
    let Some((generation, refusal)) = begun.flatten() else {
        return;
    };
    let at = i64::try_from(now)
        .ok()
        .and_then(|secs| DateTime::from_timestamp(secs, 0))
        .unwrap_or_default();
    let outcome = machine::read(Arc::clone(machine), clients, provider, refusal, at).await;

    let lines = state.source(provider, |source| {
        let Settled { result, lines } = source.account.settle(
            generation,
            provider,
            provider.id(),
            outcome,
            now,
            INTERVAL_SECS,
        )?;
        match result {
            Ok(usage) => {
                source.reading = Some(Timed {
                    usage,
                    read_at: now,
                });
                source.error = None;
            }
            Err(error) => source.error = Some(error.kind),
        }
        // The read may have said whose the figures are for the first time.
        source.hold_status_line(source.status_line);
        Some(lines)
    });
    for line in lines.flatten().unwrap_or_default() {
        tracing::info!("{line}");
    }
}

/// Writes the schedules if they differ from what the file holds. A failed save
/// is tried again on the next pass, and logged when it starts and when it ends.
async fn persist(state: &PlansState, path: &Path) {
    let schedules = {
        let inner = state.lock();
        // A provider that is off is left at the default, so turning one off
        // forgets its account here too.
        let mut schedules = Schedules::default();
        for source in &inner.sources {
            schedules.set(source.provider, source.account.schedule());
        }
        if inner.saved == Some(schedules) {
            return;
        }
        schedules
    };
    let path = path.to_path_buf();
    let written = tokio::task::spawn_blocking(move || schedule::save_file(&path, &schedules))
        .await
        .unwrap_or_else(|_| Err(std::io::ErrorKind::Other.into()));
    let was_failing = {
        let mut inner = state.lock();
        if written.is_ok() {
            inner.saved = Some(schedules);
        }
        std::mem::replace(&mut inner.failing, written.is_err())
    };
    match written {
        Ok(()) if was_failing => tracing::info!("plan usage: the read schedule is saving again"),
        Err(error) if !was_failing => tracing::warn!(
            "plan usage: could not save the read schedule ({}), so a rate limit's wait will not \
             survive a restart",
            error.kind()
        ),
        _ => {}
    }
}

/// Unix seconds.
#[must_use]
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Starts reading `enabled` with the sign-ins of the user this process runs as,
/// and returns the state the route answers from. With none enabled nothing is
/// started, no runtime is needed, and what an earlier opt-in saved is removed.
#[must_use]
pub fn spawn(enabled: Vec<Provider>, dirs: Dirs) -> PlansState {
    let state = PlansState::new(&enabled);
    if state.providers().is_empty() {
        forget(&dirs.schedule);
    } else {
        tokio::spawn(run(
            state.clone(),
            Arc::new(ThisMachine),
            Clients::default(),
            dirs,
            Duration::from_secs(TICK_SECS),
            unix_now,
        ));
    }
    state
}

/// [`tick`], at once and then `every` so often, for as long as the process runs.
/// Each pass is a task of its own, so one that panics ends that pass and not the
/// loop.
async fn run<M: Machine>(
    state: PlansState,
    machine: Arc<M>,
    clients: Clients,
    dirs: Dirs,
    every: Duration,
    clock: impl Fn() -> u64 + Clone + Send + 'static,
) {
    let around = Arc::new((clients, dirs));
    let mut ticker = tokio::time::interval(every);
    // After a sleep or a slow pass, one look and not one per minute missed.
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        let (state, machine) = (state.clone(), Arc::clone(&machine));
        let (around, clock) = (Arc::clone(&around), clock.clone());
        let pass = tokio::spawn(async move {
            let (clients, dirs) = &*around;
            tick(&state, &machine, clients, dirs, clock()).await;
        });
        if pass.await.is_err() {
            tracing::error!("plan usage: a pass stopped unexpectedly, trying again at the next");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use subscription::machine::FilesUnder;

    use super::*;

    /// Negative control: await `tick` in `run` itself, rather than in a task of
    /// its own, and the second pass never comes.
    #[tokio::test]
    async fn a_pass_that_panics_is_not_the_last_one() {
        let home = tempfile::tempdir().unwrap();
        let state = PlansState::new(&[Provider::Codex]);
        let dirs = Dirs {
            schedule: home.path().join(SCHEDULE_FILE),
            status_line: None,
        };
        let passes = Arc::new(AtomicU64::new(0));
        let clock = {
            let passes = Arc::clone(&passes);
            move || {
                let pass = passes.fetch_add(1, Ordering::SeqCst);
                assert!(pass > 0, "the first pass panics");
                1_000 + pass
            }
        };
        // No sign-in under this home, so nothing is sent.
        let running = tokio::spawn(run(
            state.clone(),
            Arc::new(FilesUnder(home.path().to_path_buf())),
            Clients::default(),
            dirs,
            Duration::from_millis(5),
            clock,
        ));
        let mut error = None;
        for _ in 0..1_000 {
            error = state.report(1_000).plans[0].error.clone();
            if error.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        running.abort();
        assert_eq!(error.as_deref(), Some("not-signed-in"));
    }

    #[test]
    fn a_panic_under_the_lock_does_not_cost_the_report() {
        let state = PlansState::new(&[Provider::Claude]);
        let held = state.clone();
        let panicked = std::thread::spawn(move || {
            let _guard = held.lock();
            panic!("under the lock");
        })
        .join();
        assert!(panicked.is_err() && state.0.is_poisoned());
        assert_eq!(state.report(1_000).plans.len(), 1);
    }
}
