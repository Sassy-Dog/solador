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
//! # Two processes on a Mac installed with `install.sh --login-user`
//!
//! There the agent runs from boot in launchd's system domain, where the login
//! keychain does not answer, so it reads nothing: [`follow`] copies what a
//! helper left ([`crate::handoff`]) and `/v1/plans` answers from that. The
//! helper ([`help`]) runs in the user's login session, is the only reader and
//! the only writer of the schedule file.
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
use subscription::{PlanErrorKind, PlanUsage, Provider, WindowSpan};

use crate::handoff;

/// The env-file key that turns this on: a comma-separated list of `claude` and
/// `codex`.
pub const ENV_KEY: &str = "SOLADOR_AGENT_PLAN_USAGE";

/// How often each provider is read, in seconds. Not configurable.
pub const INTERVAL_SECS: u64 = 900;

/// How often the loop looks at who is signed in and at the status line, in
/// seconds. A look sends nothing.
pub const TICK_SECS: u64 = 60;

/// The env-file key that says the figures come from the sign-in helper: `1` on a
/// `--login-user` install with plan usage on.
pub const HELPER_ENV_KEY: &str = "SOLADOR_AGENT_PLAN_HELPER";

/// How often the agent looks at the helper's hand-off, in seconds.
pub const FOLLOW_SECS: u64 = 5;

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
        tracing::info!("plan usage: on for {}", names.join(", "));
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

/// What the helper handed over, for an agent that reads no sign-in itself.
struct Followed {
    enabled: Vec<Provider>,
    reports: Vec<Report>,
}

impl Followed {
    /// The entry for each provider that is on: the helper's, or an empty one.
    fn reports(&self, now: u64) -> Vec<Report> {
        self.enabled
            .iter()
            .map(|&provider| {
                let handed = self.reports.iter().find(|r| r.provider == provider);
                let mut report = handed.cloned().unwrap_or(Report {
                    provider,
                    fingerprint: None,
                    interval_secs: INTERVAL_SECS,
                    reading: None,
                    status_line: None,
                    error: None,
                });
                report.status_line = report.status_line.and_then(|line| still_open(line, now));
                report
            })
            .collect()
    }
}

/// A handed-over status line without what has run out since the helper wrote it:
/// the whole file after [`statusline::MAX_AGE_SECS`], and each window at its
/// reset. The helper applies the same as it writes, and is not there to after a
/// sign-out.
fn still_open(line: Timed, now: u64) -> Option<Timed> {
    if now.saturating_sub(line.read_at) > statusline::MAX_AGE_SECS {
        return None;
    }
    let now_secs = i64::try_from(now).unwrap_or(i64::MAX);
    let mut windows = line.usage.windows;
    windows.retain(|window| match (window.resets_at, window.span) {
        (Some(reset), _) => reset.timestamp() > now_secs,
        (None, WindowSpan::Minutes(minutes)) => {
            line.read_at.saturating_add(u64::from(minutes) * 60) > now
        }
        (None, WindowSpan::Unstated(_)) => true,
    });
    (!windows.is_empty()).then_some(Timed {
        usage: PlanUsage {
            windows,
            ..line.usage
        },
        read_at: line.read_at,
    })
}

#[derive(Default)]
struct Inner {
    sources: Vec<Source>,
    /// Set only by [`follow`]; `sources` is then empty, so nothing here reads.
    followed: Option<Followed>,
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
        let reports: Vec<Report> = {
            let inner = self.lock();
            match &inner.followed {
                Some(followed) => followed.reports(now),
                None => inner.sources.iter().map(|s| s.report(now)).collect(),
            }
        };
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
        read_if_due(state, machine, clients, provider, now, &dirs.schedule).await;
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
    schedule_path: &Path,
) {
    let begun = state.source(provider, |source| {
        let poller = source.account.poller_mut();
        (poller.gate(true, now, INTERVAL_SECS) == Gate::Due)
            .then(|| (poller.begin(now), poller.keychain_refusal()))
    });
    let Some((generation, refusal)) = begun.flatten() else {
        return;
    };
    // Saved before the request, so a process that dies inside it still knows one
    // was made. The helper holds its first read by this.
    persist(state, schedule_path).await;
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

/// The state of an agent that reads no sign-in: it answers from the helper's
/// hand-off at `handoff`, looked at now and every [`FOLLOW_SECS`]. It takes no
/// [`Machine`], so it has no way to open a sign-in or the keychain, and it
/// touches no file of the helper's but that one, which it only reads.
///
/// With none enabled nothing is started and nothing is opened.
#[must_use]
pub fn follow(enabled: Vec<Provider>, handoff: PathBuf) -> PlansState {
    let enabled: Vec<Provider> = enabled.into_iter().filter(|p| is_read_here(*p)).collect();
    let state = PlansState::default();
    let start = !enabled.is_empty();
    state.lock().followed = Some(Followed {
        enabled,
        reports: Vec::new(),
    });
    if start {
        tracing::info!(
            "plan usage: this process opens no sign-in; the figures come from the sign-in helper"
        );
        let mut unusable = false;
        take_handoff(&state, handoff::load(&handoff), &mut unusable);
        let shared = state.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(FOLLOW_SECS));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                let path = handoff.clone();
                let found = tokio::task::spawn_blocking(move || handoff::load(&path))
                    .await
                    .unwrap_or(handoff::Found::Unusable);
                take_handoff(&shared, found, &mut unusable);
            }
        });
    }
    state
}

/// Holds what one look at the hand-off found. A file that is gone or unusable
/// leaves no figures; the log says when it turns unusable and when it is over.
fn take_handoff(state: &PlansState, found: handoff::Found, unusable: &mut bool) {
    let now_unusable = found == handoff::Found::Unusable;
    if now_unusable && !*unusable {
        tracing::warn!(
            "plan usage: the sign-in helper's hand-off cannot be used; serving no figures"
        );
    } else if !now_unusable && *unusable {
        tracing::info!("plan usage: the sign-in helper's hand-off is usable again");
    }
    *unusable = now_unusable;
    let reports = match found {
        handoff::Found::Reports(reports) => reports,
        handoff::Found::Absent | handoff::Found::Unusable => Vec::new(),
    };
    if let Some(followed) = &mut state.lock().followed {
        followed.reports = reports;
    }
}

/// The executable this process was started from, so the helper can tell that
/// `update` or `rollback` has put another in its place.
pub struct Executable {
    path: PathBuf,
    started_as: Option<FileStamp>,
}

type FileStamp = (u64, u64, Option<SystemTime>);

impl Executable {
    #[must_use]
    pub fn at(path: PathBuf) -> Self {
        let started_as = file_stamp(&path);
        Executable { path, started_as }
    }

    /// Whether another file, or none, is at the path now.
    #[must_use]
    pub fn replaced(&self) -> bool {
        file_stamp(&self.path) != self.started_as
    }
}

/// A file's identity: its inode, size and modification time.
fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let inode = 0;
    Some((inode, meta.len(), meta.modified().ok()))
}

/// How long a helper that has just started waits before its first pass: until
/// every provider's last saved read is [`INTERVAL_SECS`] old.
///
/// The agent's own reader starts only once its port is bound, so a start the
/// service manager keeps repeating sends nothing. The helper has no port, so it
/// keeps the cadence across its own restarts instead: however often it is
/// started, a vendor is asked once per interval. A time dated ahead of the clock
/// is one no read could have left, and is ignored.
#[must_use]
pub fn first_read_delay(schedules: &Schedules, enabled: &[Provider], now: u64) -> Duration {
    let newest = now.saturating_add(statusline::FUTURE_SKEW_SECS);
    let due = enabled
        .iter()
        .filter_map(|&provider| schedules.get(provider).last_attempt)
        .filter(|at| *at <= newest)
        .map(|at| at.saturating_add(INTERVAL_SECS))
        .max()
        .unwrap_or(0);
    Duration::from_secs(due.saturating_sub(now))
}

/// The sign-in helper: the reader and nothing else. After [`first_read_delay`],
/// makes a pass `every` so often and writes what `/v1/plans` should answer to
/// `handoff`. Returns when `replaced` says so, for launchd to start the new
/// binary.
///
/// With nothing enabled it removes the schedule and the hand-off, then waits.
#[allow(clippy::too_many_arguments)]
pub async fn help<M: Machine>(
    enabled: Vec<Provider>,
    machine: Arc<M>,
    clients: Clients,
    dirs: Dirs,
    handoff: PathBuf,
    every: Duration,
    clock: impl Fn() -> u64,
    replaced: impl Fn() -> bool,
) {
    let state = PlansState::new(&enabled);
    let providers = state.providers();
    let delay = if providers.is_empty() {
        forget(&dirs.schedule);
        forget(&handoff);
        Duration::ZERO
    } else {
        first_read_delay(&schedule::load_file(&dirs.schedule).0, &providers, clock())
    };
    if !delay.is_zero() {
        tracing::info!(
            "plan usage: read recently, reading again in {}s",
            delay.as_secs()
        );
    }
    let first_pass = tokio::time::Instant::now() + delay;
    let around = Arc::new((clients, dirs));
    let mut failing = false;
    loop {
        if replaced() {
            tracing::info!("the agent binary was replaced; exiting so the new one is started");
            return;
        }
        if !providers.is_empty() && tokio::time::Instant::now() >= first_pass {
            let now = clock();
            let (passed, machine) = (state.clone(), Arc::clone(&machine));
            let around = Arc::clone(&around);
            // A task of its own, so one that panics ends that pass and not the
            // loop.
            let pass = tokio::spawn(async move {
                let (clients, dirs) = &*around;
                tick(&passed, &machine, clients, dirs, now).await;
            });
            if pass.await.is_err() {
                tracing::error!(
                    "plan usage: a pass stopped unexpectedly, trying again at the next"
                );
            }
            let at = clock();
            let written = handoff::save(&handoff, state.report(at), at);
            match &written {
                Ok(()) if failing => tracing::info!("plan usage: the hand-off is saving again"),
                Err(error) if !failing => tracing::warn!(
                    "plan usage: could not write the hand-off for the agent ({})",
                    error.kind()
                ),
                _ => {}
            }
            failing = written.is_err();
        }
        tokio::time::sleep(every).await;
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
