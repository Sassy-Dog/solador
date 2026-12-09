//! Solador shell. The frontend receives a finished view-model and paints;
//! all logic lives in `viewmodel`.

use agentclient::{AgentClient, AgentError};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use store::secrets::{read_credential, Credential};
use store::settings::PanelInterval;
use store::{
    ContainerGroupRule, CredentialStore, Host, HostOverflowMode, KeyringStore, SecretKey, Store,
    StoreError, TrackedRepo, VendorAccount, VendorKind,
};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;
use uuid::Uuid;
use viewmodel::card::{host_card, pending_card, Connection, HostHistories, Pending};
use viewmodel::cockpit::{host_columns, HOST_CARD_MIN_WIDTH, SPACING};
use viewmodel::color;

mod actions_billing;
mod azure;
mod cadence;
mod containers;
mod crons;
mod dashboard;
mod github;
mod handoff;
mod local;
mod machine_alerts;
mod openclaw;
mod panel;
mod plan_usage;
mod resume;
mod runner_groups;
mod services;
mod settings;
#[cfg(test)]
mod setup_chip_tests;
mod tile_scope;
mod title_bar;
mod update;
mod usage;
mod volumes;
mod window_fit;
mod window_state;

use actions_billing::ActionsBillingState;
use azure::AzureState;
use containers::ContainersState;
use crons::CronsState;
use github::GitHubState;
use local::LocalHostState;
use openclaw::OpenClawState;
use settings::StoredSecrets;
use update::UpdateState;
use usage::UsageState;

/// How often each host is polled. Matches the original side's
/// `RemoteHostMetricsService.start(interval:)` default of 1s, which is also
/// what the charts assume: one history sample is one fixed time slice
/// (`PX_PER_SAMPLE`), so the cadence is part of the time axis, not a tuning
/// knob to be picked per shell.
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

/// Consecutive failed polls before a host's card stops claiming to be current.
///
/// Parity with `RemoteHostMetricsService.failureThreshold` (ported): a single
/// missed poll on a flappy tailnet must not repaint the cockpit red, and a
/// host that is genuinely down flips on the very next tick anyway. Anything
/// below 2 removes the debounce entirely.
const FAILURE_THRESHOLD: u32 = 2;

/// How often each host's `/v1/health` is read, alongside the 1s snapshot poll.
///
/// Deliberately much slower than [`POLL_INTERVAL`]: this answers "is the agent's
/// sampler alive", which changes on the order of minutes, and paying a second
/// request per host per second to learn it would double the tailnet traffic of
/// the whole cockpit for a flag. Ten seconds is the containers panel's cadence
/// for the same reason — fast enough that a stalled sampler is caught within one
/// glance, slow enough to be free.
const HEALTH_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// How long one panel's loop waits before its next pass, read from the store
/// **now** rather than captured when the task was spawned.
///
/// Every call site is in a loop body, after the pass, and that placement is the
/// whole point. An interval baked into a `tokio::time::interval` when the task
/// starts keeps handing out the number that was configured *then*, so choosing
/// a new cadence in Settings takes up to one full interval to have any visible
/// effect — four hours, on the Azure row — which is indistinguishable from the
/// setting doing nothing at all. `github_loop` has re-read its cadence every
/// pass for exactly this reason since it was written; this is that same
/// discipline for the panels whose cadence became a setting in #300, and since
/// #615 `github_loop`, `services_loop` and `usage_loop` read theirs through here
/// too.
///
/// [`store::settings::Settings::panel_interval_secs`] applies the panel's floor
/// on read, so what comes back here is already the enforced value — callers
/// must not clamp it again, and a hand-edited `store.json` gets no say in it.
///
/// [`POLL_INTERVAL`] and [`HEALTH_POLL_INTERVAL`] are deliberately out of
/// reach: there is no [`PanelInterval`] variant that names either, because the
/// 1 Hz host poll is the time axis of the sparklines and agent health is
/// liveness rather than a panel.
fn panel_interval(store: &Mutex<Store>, panel: PanelInterval) -> std::time::Duration {
    assert_store_not_held(store);
    let secs = {
        let store = store.lock().expect("store poisoned");
        u64::from(store.settings().panel_interval_secs(panel))
    };
    std::time::Duration::from_secs(secs)
}

/// The mutable half of one watched host. The `AgentClient` is immutable and is
/// held separately so the poll loop never locks across an await.
struct HostState {
    /// The store's host id. Travels to the frontend so a card can be matched
    /// to its DOM node across polls without relying on the display name, which
    /// is user-editable and not unique.
    id: String,
    name: String,
    histories: HostHistories,
    latest: Option<wire::Snapshot>,
    error: Option<String>,
    /// When the last *successful* poll landed. Together with `error`, this is
    /// what lets the `cockpit` command tell "still live" apart from "dead
    /// since Xs ago" instead of letting a stale `latest` masquerade as
    /// current.
    last_success: Option<Instant>,
    /// Back-to-back failed polls; reset to 0 on any success. `error` is only
    /// published once this reaches [`FAILURE_THRESHOLD`] — see `record_poll`.
    consecutive_failures: u32,
    /// Which pairing failure `error` is, when it is one (#448, #449): a
    /// certificate that is not the pinned one, a pinned host that answers plain
    /// HTTP, or an unpaired host the cockpit refused to send the token to over
    /// plain HTTP because its address is neither loopback nor Tailscale.
    /// `None` for everything else, including every network failure.
    ///
    /// Carried beside `error` rather than recovered from its sentence, because
    /// two consumers need the *kind* and neither may parse words: the dashboard
    /// paints these hosts as their own state instead of `Unreachable`, and its
    /// "is this machine's network or VPN up?" hint must not count them as the
    /// network being down. Always set and cleared together with `error`.
    error_kind: Option<&'static str>,
    /// The agent's own verdict on its sampler, from `/v1/health` on
    /// [`HEALTH_POLL_INTERVAL`]. `Some(true)` is the one thing that can tell
    /// this side that a *succeeding* snapshot poll is serving frozen numbers —
    /// or, before the sampler's first sample, `empty_snapshot()`'s zeros behind
    /// a green dot, which is the defect this exists for (#182).
    ///
    /// `None` means nobody has told us: no health poll has landed yet, or the
    /// agent is old enough not to report it (pre-#35). It is deliberately not
    /// `false`-by-default — "we have not heard" is not "the sampler is fine",
    /// and only the second of those may keep a card green on this field's say-so.
    sampler_stale: Option<bool>,
    /// How old the agent says its newest sample is, from the same payload.
    ///
    /// The stale badge's age when [`HostState::sampler_stale`] is `Some(true)`,
    /// because in that case this side's own clocks are useless: the last
    /// successful *request* is a second old however long the sampler has been
    /// dead.
    sample_age_seconds: Option<u64>,
    /// The agent's own version, from the same `/v1/health` payload (#489): what
    /// Settings compares against the newest verified release without anyone
    /// pressing Test.
    ///
    /// The same lifecycle as [`HostState::sampler_stale`], deliberately. `None`
    /// is "nobody has told us" — no health read has landed, or an agent that
    /// cannot name itself omitted the key — never an empty string and never
    /// the cockpit's own version. A failed health poll leaves it alone (a
    /// request we could not make is not evidence the host changed); a
    /// successful one overwrites it, `None` included, because an agent rolled
    /// back to a build that cannot name itself no longer has the version we
    /// last heard.
    version: Option<String>,
    /// Whether the last poll was the plain-HTTP guard's refusal (#461). What
    /// makes the log line fire on the *transition* into that state rather
    /// than on every 1 Hz poll; cleared by anything else, so a host that
    /// recovers and is refused again is logged again.
    plain_refused: bool,
}

/// What identifies a poll task's *subject*: which host, on which endpoint.
///
/// The endpoint is part of the identity because a task that keeps polling the
/// old address after an edit is a task reporting on the wrong machine — under
/// the right host's name, which is the worst version of that bug.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HostKey {
    id: Uuid,
    base_url: String,
    /// The pinned certificate, in the key because a **re-pair** changes it
    /// while leaving `base_url` (already `https://`) exactly as it was — a task
    /// keyed on the URL alone would keep polling with the old client, and the
    /// old pin, after the operator replaced it.
    tls_fingerprint: Option<String>,
}

/// One host's live poll task and the state it writes into.
struct PolledHost {
    key: HostKey,
    state: Arc<Mutex<HostState>>,
    /// Shared with the poll task rather than moved into it, so the containers
    /// loop can reach the same agent — one client (and therefore one
    /// connection pool and one token read) per host, not one per feature.
    client: Arc<AgentClient>,
    /// Whether this host's poll tasks hold a token to authenticate with.
    /// `false` covers both blocked cases — nothing stored, and a credential
    /// store that would not answer — because neither yields a token, and a host
    /// with no token never reaches the network: its container section is simply
    /// not polled, exactly as its snapshot is not. *Why* it has none is the
    /// card's business ([`HostToken`]), not the poll set's.
    token_available: bool,
    task: tokio::task::JoinHandle<()>,
}

/// Everything a command can reach: the persisted configuration, the credential
/// store, and the live poll set.
///
/// Per-host locks inside the poll set, not one lock over everything: a poll
/// that is mid-flight to an unreachable host must not be able to hold up the
/// `cockpit` command or any other host's tick. That isolation is the whole
/// point of one task per host.
struct App {
    /// The store file, in memory. Every command that mutates it saves before
    /// returning, so "applied" and "persisted" are the same event.
    store: Mutex<Store>,
    /// The OS credential store. Boxed as a trait object so the command layer
    /// can be exercised against `MemoryCredentialStore` in tests without
    /// prompting for a keychain unlock.
    credentials: Box<dyn CredentialStore + Send + Sync>,
    /// The poll set, in cockpit display order.
    hosts: Mutex<Vec<PolledHost>>,
    /// This machine's own card — the one that leads the grid.
    ///
    /// Its own lock, like every other subsystem's: sampling blocks (sysinfo
    /// enumerates mounts and processes), and a `cockpit` call must never queue
    /// behind it any more than it queues behind a remote poll.
    local: Arc<Mutex<LocalHostState>>,
    /// The Containers panel's own state, on its own 10s cadence.
    ///
    /// Its own lock, and never held while the store's is: the containers loop
    /// takes them one at a time, in sequence, so there is no order to get
    /// wrong between them.
    containers: Mutex<ContainersState>,
    /// Cuts the containers loop's sleep short.
    ///
    /// It had no need of one while it ticked every ten seconds: waiting out a
    /// cadence that short is not something anyone can see. Its cadence is the
    /// operator's now, so "it comes round again immediately anyway" stopped
    /// being true, and the resume path is the caller that noticed first.
    containers_wake: tokio::sync::Notify,
    /// The Repos + GitHub Runners panels' state, on [`PanelInterval::GitHub`].
    ///
    /// One lock for both panels because they share a credential and a poll
    /// pass; like the containers lock, it is never held while the store's is.
    github: Mutex<GitHubState>,
    /// Cuts the GitHub loop's sleep short.
    ///
    /// This is what makes "applies without a restart" true for a *periodic*
    /// service, where reconciling tasks (as [`reload_hosts`] does for hosts) is
    /// not the mechanism: saving a token, clearing one, editing the portfolio
    /// or picking a new GitHub cadence all wake the loop instead of waiting
    /// out a cadence that can be five minutes long.
    github_wake: tokio::sync::Notify,
    /// Cuts the Services loop's sleep short. A loop of its own since #615, on
    /// [`PanelInterval::Services`]: it used to ride at the top of
    /// [`poll_github`], and an edit to the watched set woke the GitHub loop to
    /// reach it. The watched set is derived from the status-page list and the
    /// credentials and accounts already in the cockpit, so those edits wake
    /// this one (and the GitHub one too, where they also change what it fetches).
    services_wake: tokio::sync::Notify,
    /// What the Usage and AI Usage panels render: Claude token rollups on
    /// [`PanelInterval::ClaudeRollups`], Neon, Sentry and Vercel on
    /// [`PanelInterval::UsageProviders`] (hourly by default).
    usage: Mutex<UsageState>,
    /// Cuts the usage loop's sleep short, for the same reason
    /// [`App::github_wake`] exists.
    usage_wake: tokio::sync::Notify,
    /// Set alongside a wake when the edit changed *provider* configuration (a
    /// Neon key, a Sentry token or slug) rather than the Claude cadence.
    ///
    /// Without it, saving a Neon key would repaint the panel with an empty Neon
    /// section and then wait out the full hour before filling it — which reads
    /// exactly like the key having been rejected.
    usage_providers_due: std::sync::atomic::AtomicBool,
    /// Set alongside a wake that must refresh the Claude rollups now: resume
    /// from sleep. The walk otherwise runs only when its own cadence has
    /// elapsed (#635), and the `Instant` that cadence is measured on may not
    /// count the sleep (app/README.md, "Waking up with the machine"), so a
    /// resume would not reliably find it due.
    usage_rollups_due: std::sync::atomic::AtomicBool,
    /// Cuts the plan-usage loop's sleep short: a Settings toggle or a cadence
    /// edit. The plan rows live in [`App::usage`]; their loop is separate
    /// because it runs on its own cadence and reads another program's sign-in,
    /// which nothing else on the usage loop does.
    plan_usage_wake: tokio::sync::Notify,
    /// The Sentry Crons panel's state, on the same default hourly cadence as the
    /// other Sentry read — not the Claude rollups' cadence.
    ///
    /// Its own lock rather than a field on [`UsageState`]: the two share a
    /// credential and nothing else. They are different panels, on different rows,
    /// answering different questions ("how much did we consume" vs "what is
    /// broken"), and one lock would make a slow monitor read hold up a repaint of
    /// the Usage card.
    crons: Mutex<CronsState>,
    /// Cuts the crons loop's sleep short after the Sentry token or org slug
    /// changes, after a Crons cadence edit from its Configure, and on a resume
    /// from sleep. A long cadence is long enough that waiting one out is
    /// indistinguishable from the credential having been rejected.
    crons_wake: tokio::sync::Notify,
    /// The Azure Cost panel's state, on its own 4h cadence.
    azure: Mutex<AzureState>,
    /// Cuts the Azure loop's sleep short after Azure Cost's steps are finished.
    /// A four-hour cadence is long enough that waiting one out is
    /// indistinguishable from the export location not having been accepted.
    azure_wake: tokio::sync::Notify,
    /// The Actions billing panel's state, on its own hourly cadence.
    actions_billing: Mutex<ActionsBillingState>,
    /// Cuts the Actions billing loop's sleep short after its source is saved.
    /// An hour is long enough that waiting one out is indistinguishable from
    /// the token or organization not having been accepted.
    actions_billing_wake: tokio::sync::Notify,
    /// How many passes each of those loops has begun and finished, which is
    /// how a Settings Check knows that the pass its wake forced has ended.
    read_passes: settings::ReadPasses,
    /// The OpenClaw panel's state. **Not on a poll cadence**: it is written by
    /// a live WebSocket session as frames arrive, and the `openclaw` command
    /// only reads whatever the socket has published.
    openclaw: Mutex<OpenClawState>,
    /// Restarts the OpenClaw session — and, unlike every other wake here, cuts
    /// short an in-flight *session* rather than a sleep. A gateway URL edited
    /// while a session is up must not have to wait out that session, which on a
    /// healthy socket never ends.
    openclaw_wake: tokio::sync::Notify,
    /// Which parked runs the needs-approval notifier has already alerted on.
    ///
    /// Its own lock rather than a field on [`GitHubState`], because it is not
    /// something either panel renders — that struct's contract is "everything
    /// both panels render from", and a delivery ledger inside it would make
    /// that sentence false.
    approvals: Mutex<github::notify::ApprovalWatch>,
    /// What each account's last discovery walk found, by account: the list
    /// the repos screen searches as the operator types. Filled when the
    /// screen opens (`settings_discover_repos`), never persisted, and never a
    /// credential — repo names only.
    discovered: Mutex<std::collections::HashMap<Uuid, github::AccessibleRepos>>,
    /// The last known availability of each watched third-party service, for the
    /// same reason and with the same discipline as `approvals` above: a
    /// delivery ledger, not something a panel renders.
    service_status: Mutex<services::StatusWatch>,
    /// Every watched vendor's availability, as the panels render it.
    services: Mutex<services::ServiceStatuses>,
    /// The last known reachability of each monitored host, for the banner. Same
    /// discipline as `approvals` and `service_status`: a delivery ledger, not
    /// something a card renders.
    host_reachability: Mutex<services::HostWatch>,
    /// What the app knows about a newer version of itself (#308).
    ///
    /// **On no cadence at all**, unlike every other field above: it is written
    /// by the launch check in `setup` and by the operator's own re-check, and
    /// read by the `update_*` commands. A background poll would be a cockpit
    /// that quietly reaches a release server all day; once at launch is what
    /// the Settings surface promises, so it is what happens.
    update: Mutex<UpdateState>,
    /// The newest *verified* agent release, as the last check left it (#489):
    /// what each host's Settings row compares its own version against.
    ///
    /// Written only by [`agent_release_loop`] — once at startup, then on
    /// [`AGENT_RELEASE_CHECK_INTERVAL`] — and read by `settings_payload`. It
    /// starts as `NotChecked`, which is a state of its own and not a verdict:
    /// a feed nothing has read must never look like "up to date". Its own
    /// lock, never held with another: the loop awaits the network first and
    /// takes this one only to store the answer.
    agent_release: Mutex<viewmodel::agent_release::Latest>,
    /// Which credentials hold a value, as the credential store last answered
    /// (#871): the one snapshot the overview's "Sources · N" chip is counted
    /// from, so a dashboard refresh never reads the credential store.
    ///
    /// `None` until first filled, and unknown is not "nothing stored": with
    /// `None` the overview shows no chip. Filled at launch
    /// ([`refresh_stored_secrets`]) and by every [`settings_payload`], which is
    /// what Settings opening and every settings save or removal answer with;
    /// the handoff channel's host add refreshes it itself. A credential changed
    /// outside the app (in Keychain Access, say) is not seen until the next of
    /// those. A leaf lock: nothing else is taken while it is held.
    stored_secrets: Mutex<Option<settings::StoredSecrets>>,
    /// The Tauri handle, once the app has started — the notifier's way out to
    /// the OS.
    ///
    /// A `OnceLock` because the poll loops are spawned *before*
    /// `tauri::Builder::run`, and under `--dump-*` they are never spawned at
    /// all: "not up yet" and "not an app at all" are both real, and neither is
    /// a reason to panic.
    handle: std::sync::OnceLock<tauri::AppHandle>,
    /// Where poll tasks are spawned. A `Handle`, not the `Runtime`: the
    /// runtime itself stays owned by `main`, so it can never be dropped from
    /// inside a command (dropping a runtime from an async context panics).
    runtime: tokio::runtime::Handle,
    /// The crash reporter, live or deliberately dead.
    ///
    /// Held here because holding it is what keeps the Sentry client alive for
    /// the process — and because the Settings command has to reach it to
    /// withdraw consent, which takes effect immediately rather than on the next
    /// launch. On a store that has never opted in this holds no client at all,
    /// which is the state a fresh install is in and the state it stays in until
    /// somebody ticks the box.
    crash_reporting: crashreport::Reporting,
}

/// The whole `(latest, error)` -> view-model decision, pulled out of the
/// `#[tauri::command]` so it's a plain function over `&HostState`: no
/// locking, no `tauri::State`, trivial to unit-test all four combinations
/// against directly. This is deliberately where CRITICAL 1 (a stale
/// snapshot rendering as live forever) would reappear if it ever did — see
/// the tests below, which fail loudly if this match ever grows a wildcard
/// arm again.
///
/// The four states are a fact about *this side's* polling, and #182 is the case
/// where that is not enough: a host whose agent is answering every request with
/// numbers its sampler stopped producing lands in the live arm, and nothing
/// here can see it. The guard below is the agent's own answer to that question,
/// and it splits the live arm rather than adding a fifth state — the card still
/// has real data and a stale badge, which is exactly the second arm's shape.
fn view_for(s: &HostState) -> Value {
    let mut card = match (&s.latest, &s.error) {
        // A snapshot exists, the poll succeeded — and the agent says its own
        // sampler has stopped, so what just arrived is frozen (or, before the
        // sampler's first sample, all zeros). Real data, unmissable badge, and
        // never the green dot the poll's success would otherwise earn it.
        (Some(snap), None) if s.sampler_stale == Some(true) => host_card(
            &s.name,
            snap,
            &s.histories,
            &Connection::SamplerStale {
                sample_age_secs: s.sample_age_seconds,
            },
        ),
        // A snapshot exists and the most recent poll succeeded: live.
        (Some(snap), None) => host_card(&s.name, snap, &s.histories, &Connection::Live),
        // A snapshot exists but the most recent poll failed: **blank the card**
        // and say the host cannot be contacted.
        //
        // This used to render the last snapshot behind a stale badge, on the
        // reasoning that it was real data, just not current. A badge is not
        // enough. Every figure on a host card is a present-tense claim — 12%
        // CPU, 40°C, 3 containers up — and a machine that has not answered in
        // four minutes is none of those things. Reading the card at a glance,
        // which is the only way an always-on cockpit is ever read, the numbers
        // are what you see and the badge is what you do not. It is the em-dash
        // rule at card scale: an unmeasured figure is not shown as a figure.
        //
        // The loss is bounded and the recovery is free — `histories` stays in
        // state, so the sparklines come back intact with the host. What is kept
        // is *when* it went quiet, which is the one fact still true.
        //
        // No sampler guard here on purpose. Both facts produce the same card,
        // and when the link is down the transport failure is the more proximate
        // cause *and* the more recent one: `sampler_stale` is by then whatever
        // the last reachable health poll said, up to ten seconds before the
        // agent went quiet. Naming the sampler would send an operator to
        // restart a daemon they cannot currently reach.
        (Some(_), Some(msg)) => {
            // `None` when a snapshot exists but no successful poll is on
            // record -- unreachable via the real poll loop below (latest and
            // last_success are always set together), but the card must still
            // render it as "unknown", never a fabricated `0s ago`.
            let age_secs = s.last_success.map(|t| t.elapsed().as_secs());
            pending_card(
                &s.name,
                &Pending::Unreachable {
                    message: msg.clone(),
                    age_secs,
                },
            )
        }
        // Never connected, and the most recent attempt failed.
        (None, Some(msg)) => pending_card(&s.name, &Pending::Failed(msg.clone())),
        // Never connected, still waiting on the first tick.
        (None, None) => pending_card(&s.name, &Pending::Connecting),
    };
    card["id"] = json!(s.id);
    // The kind rides beside the sentence (#448), only while `error` is what
    // published it: a card that recovered has neither.
    if let (Some(kind), Some(_)) = (s.error_kind, &s.error) {
        card["error"]["kind"] = json!(kind);
    }
    card
}

/// One card per host, this machine first: the build every cockpit payload
/// starts from, and the part of it that reads host state under lock.
///
/// Local first, matching `HostsPanel.hosts` in the original (`[local] + remoteHosts`).
/// This machine is the one you are looking at; it leads.
fn cockpit_cards(local: Option<Value>, hosts: &[Arc<Mutex<HostState>>]) -> Vec<Value> {
    #[cfg(test)]
    CARD_BUILDS.with(|n| n.set(n.get() + 1));
    let remote: Vec<Value> = hosts
        .iter()
        .map(|host| view_for(&host.lock().expect("host state poisoned")))
        .collect();
    local.into_iter().chain(remote).collect()
}

// How many times `cockpit_cards` has built the cards on this thread, so a
// test can prove a scoped Machines tile builds them once per poll (#641).
#[cfg(test)]
thread_local! {
    static CARD_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The name a tab wears, from an already-rendered card.
///
/// A card that never connected carries its host name under `error` rather than
/// at the top level (`pending_card`), and a tab labelled from the wrong key
/// would be blank for exactly the host you most need to find.
fn card_host_name(card: &Value) -> &str {
    card["hostName"]
        .as_str()
        .or_else(|| card["error"]["hostName"].as_str())
        .unwrap_or_default()
}

/// The tab bar, when the cards collapse into one — otherwise `null`.
///
/// One tab per card, in payload order, so the local card leads the bar exactly
/// as it leads the grid. The labels are the cards' own host names rather than
/// anything re-derived here, and `minHeight` travels with them because the
/// container's floor is `HostsPanel`'s decision, not a CSS guess.
fn host_tab_bar(cards: &[Value], columns: usize, overflow: HostOverflowMode) -> Value {
    let prefers_tabs = overflow == HostOverflowMode::Tabs;
    if !viewmodel::cockpit::host_tabs(columns, cards.len(), prefers_tabs) {
        return Value::Null;
    }
    json!({
        "minHeight": viewmodel::cockpit::HOST_TABS_MIN_HEIGHT,
        "tabs": cards
            .iter()
            .map(|card| {
                // A tab bar shows one card and hides the rest, so a host that
                // went down while you were looking at another one is invisible
                // — which is exactly how ubu-01 stayed unnoticed through the
                // 2026-08-06 outage. The alarm therefore has to live on the
                // tab, the only thing on screen that represents a hidden host.
                let state = card["connection"]["state"].as_str().unwrap_or_default();
                let down = matches!(state, "unreachable" | "failed");
                json!({
                    "id": card["id"],
                    "label": card_host_name(card),
                    // Colour and alarm are decided here like every other
                    // colour: the frontend paints `alert`, it does not derive
                    // it from a state string it would have to know the meaning
                    // of.
                    "color": down.then(|| color::hex(color::RED)),
                    "alert": down,
                })
            })
            .collect::<Vec<_>>(),
    })
}

/// Most volumes any card reports — the number of volume slots every card
/// reserves, so the Volumes block (and the `TOP CPU`/`TOP RAM` row beneath it)
/// line up across cards sharing a grid row.
///
/// Slots rather than a pixel height on purpose: cards in a row are all
/// `minmax(0, 1fr)`, so an equal *tile count* at an equal width yields the same
/// column count, the same row count, and therefore the same height — matched by
/// construction, with no constant to drift out of step with the CSS.
///
/// `0` when the cards are not side by side. A single column stacks them, and
/// [`viewmodel::cockpit::host_tabs`] can only fire at `columns <= 1`, so this
/// one test covers the tabs case too; reserving in either would pad a short
/// card with dead space for an alignment nobody can see.
fn volume_slots(cards: &[Value], columns: usize) -> usize {
    if columns < 2 {
        return 0;
    }
    cards
        .iter()
        .map(|card| card["volumes"].as_array().map_or(0, Vec::len))
        .max()
        .unwrap_or(0)
}

/// Drops the operator's hidden volumes from every card, then re-derives the
/// one payload figure computed from those lists: [`volume_slots`] pads cards to
/// the longest *visible* list. Before anything else reads the payload, so the
/// Hosts panel and the dashboard cannot disagree about which volumes exist.
fn hide_volumes(payload: &mut Value, hidden: &volumes::Hidden) {
    let columns = payload["hostColumns"].as_u64().unwrap_or(0) as usize;
    if let Some(cards) = payload["hosts"].as_array_mut() {
        hidden.apply(cards);
        let slots = volume_slots(cards, columns);
        payload["volumeSlots"] = json!(slots);
    }
}

/// Rewrites every card's core ladder so the blocks line up across a row.
///
/// [`host_card`] sees one host, so the ladder it emits is that host's own
/// answer — correct alone, and wrong beside a neighbour with a different core
/// count: at a 900pt-class card a 36-core host takes 6 rows (334pt) where a
/// 16-core host takes 4 (220pt), and every section below the block inherits the
/// skew. `viewmodel::layout::aligned_core_ladders` gives each count its own
/// columns but everyone's height, and this is the only place that can call it,
/// because it is the only place that has seen every card.
///
/// Two things happen here, and only one of them is about neighbours:
/// * **the row span** is applied always — it is the user's
///   `coreRowSpan` preference, which `host_card` cannot read;
/// * **the cross-card max** only when `columns >= 2`. A card alone in its row
///   aligns with itself, exactly as `volume_slots` reserves nothing there.
fn align_core_ladders(cards: &mut [Value], columns: usize, row_span: usize) {
    use viewmodel::layout::{
        aligned_core_ladders, core_block_height, CORE_GAP, CORE_MAX_COLUMNS, CORE_MIN_CELL,
    };

    let core_count = |card: &Value| card["cores"].as_array().map_or(0, Vec::len);
    let all: Vec<usize> = cards.iter().map(core_count).collect();

    for card in cards.iter_mut() {
        let n = core_count(card);
        // The base height the CSS falls back to when no rung matches — an
        // error card, which never gets a `data-n` to key a rule off.
        card["coreBlockHeight"] = json!(core_block_height(row_span));
        if n == 0 {
            continue;
        }
        let set: Vec<usize> = if columns >= 2 { all.clone() } else { vec![n] };
        let Some((_, rungs)) =
            aligned_core_ladders(&set, row_span, CORE_MIN_CELL, CORE_GAP, CORE_MAX_COLUMNS)
                .into_iter()
                .find(|(count, _)| *count == n)
        else {
            continue;
        };
        card["coreLadder"] = Value::Array(
            rungs
                .into_iter()
                .map(|r| json!({ "minWidth": r.min_width, "cols": r.cols, "height": r.height }))
                .collect(),
        );
    }
}

/// How a Machines tile's Full view lays its host cards out: the two per-tile
/// settings that shape them (#647). `Default` is what a read that names no tile
/// uses: the overview's rows and the boot read never paint the cards' core
/// ladders, so they take the defaults rather than any one tile's choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HostLook {
    /// What the cards do when they no longer fit side by side.
    overflow: HostOverflowMode,
    /// How many grid rows tall each card's per-core CPU chart is.
    core_row_span: usize,
}

impl Default for HostLook {
    fn default() -> Self {
        HostLook {
            overflow: HostOverflowMode::default(),
            core_row_span: usize::from(store::settings::DEFAULT_CORE_ROW_SPAN),
        }
    }
}

impl From<&store::DashboardTile> for HostLook {
    fn from(tile: &store::DashboardTile) -> Self {
        HostLook {
            overflow: tile.host_overflow,
            core_row_span: usize::from(tile.core_row_span),
        }
    }
}

/// Everything [`cockpit_payload`] reads, as one value: the cards already
/// rendered, how many hosts are monitored, the width they are sized from and
/// how the tile wants them laid out.
///
/// `remote_count` is deliberately separate from `cards.len()`: the local card
/// may be there, so "is anything configured" is a question about *monitored*
/// hosts and counting cards would answer it wrong for as long as it is.
struct CockpitInput {
    cards: Vec<Value>,
    remote_count: usize,
    /// The window's width, which a tile's Full view is sized from.
    available: f64,
    look: HostLook,
}

/// The payload shape, over already-rendered cards. Split from
/// [`cockpit_cards`] so the tests can drive it without locks.
fn cockpit_payload(input: CockpitInput) -> Value {
    let CockpitInput {
        mut cards,
        remote_count,
        available,
        look,
    } = input;
    let columns = host_columns(available, cards.len(), HOST_CARD_MIN_WIDTH, SPACING);
    let tabs = host_tab_bar(&cards, columns, look.overflow);
    align_core_ladders(&mut cards, columns, look.core_row_span);
    // A cockpit with no monitored host says so in words made here, like every
    // other string the frontend paints -- the local card alone would read as a
    // finished setup rather than a first step. The overview's Machines tile
    // reads it (`dashboard::source_view`). A Full view has only its cards, so
    // with none it carries this as `tileEmpty` (`cockpit_for_tile`).
    let empty = if remote_count == 0 {
        json!({ "message": "No hosts configured. Add This machine or a remote host in Settings → Sources." })
    } else {
        Value::Null
    };
    json!({
        "hosts": cards,
        "hostColumns": columns,
        "hostCardMinWidth": HOST_CARD_MIN_WIDTH,
        // Null unless the cards actually collapse. A tab bar the frontend has
        // to decide the visibility of would be `host_tabs` re-implemented in
        // JS, free to disagree with the tested one -- the same argument
        // `hostColumns` is here for.
        "hostTabs": tabs,
        // How many volume tiles each card reserves. Cross-card, so it belongs
        // here beside `hostColumns` rather than inside a card that can only see
        // itself.
        "volumeSlots": volume_slots(&cards, columns),
        // The content columns each panel affords at this width. A panel's Full
        // view fills the window, so this is `panel_columns` over the window's
        // width; it travels as data for the reason `hostColumns` does.
        // The Repos Full view's owner cards at this width: how many share a
        // row and which columns they keep (`repo_cards`), data for the reason
        // `panelColumns` is.
        "repoCards": repo_cards_json(available),
        "panelColumns": viewmodel::cockpit::PanelKind::ALL
            .iter()
            .map(|kind| (kind.id().to_owned(), json!(viewmodel::cockpit::panel_columns(*kind, available, SPACING))))
            .collect::<serde_json::Map<String, Value>>(),
        "empty": empty,
        // What the overview says when `dashboard_view` fails. A failed call has no
        // words of its own, and this is the other command the page is already
        // polling, so the sentence is made here, in one place.
        "overviewLoadFailed": dashboard::OVERVIEW_LOAD_FAILED,
    })
}

/// [`viewmodel::cockpit::repo_cards`] at the window's width, as the cockpit
/// payload carries it.
fn repo_cards_json(available: f64) -> Value {
    let cards = viewmodel::cockpit::repo_cards(available, SPACING);
    json!({"columns": cards.columns, "fields": cards.fields})
}

/// The write side of the poll loop, pulled out of the spawned task for the
/// same reason `view_for` was pulled out of the `#[tauri::command]`: a plain
/// function over `&mut HostState` is testable without a runtime, a mutex or a
/// live agent.
///
/// The invariant it carries is that a failure moves `error` and NOTHING else.
/// `latest` and `last_success` are the record of the last thing we actually
/// heard, so clearing either on failure would either blank a card that still
/// has real (if old) data, or downgrade a dated "last update 4m ago" badge to
/// "last update unknown" — and it would do so silently, since one failed poll
/// looks identical to a hundred from inside the loop.
///
/// A failure also only *publishes* once [`FAILURE_THRESHOLD`] consecutive
/// polls have failed, mirroring the original service: the streak is counted from
/// the first failure, but the card keeps its previous badge until the streak
/// is long enough to mean something.
fn record_poll(s: &mut HostState, result: Result<wire::Snapshot, AgentError>, at: Instant) {
    // The shell's logging convention is `eprintln!`; the decision and the words
    // are `refusal_transition`'s, so they can be tested without a stderr.
    if let Some(line) = refusal_transition(s, result.as_ref().err()) {
        eprintln!("{line}");
    }
    match result {
        Ok(snap) => {
            s.histories.record(&snap);
            s.latest = Some(snap);
            s.error = None;
            s.error_kind = None;
            s.last_success = Some(at);
            s.consecutive_failures = 0;
        }
        Err(e) => {
            s.consecutive_failures = s.consecutive_failures.saturating_add(1);
            if s.consecutive_failures >= FAILURE_THRESHOLD {
                s.error = Some(e.user_message());
                s.error_kind = error_kind(&e);
            }
        }
    }
}

/// Tracks the plain-HTTP guard's refusal across polls and returns the one log
/// line for the poll that *enters* the refused state (#461): previously not
/// refused, now refused. Later refused polls return `None`; any other outcome
/// (a success, or a different failure) leaves the state, so a fresh refusal
/// after it is a new entry and logs again. The same log-on-transition rule
/// `crates/localhost` follows.
fn refusal_transition(s: &mut HostState, error: Option<&AgentError>) -> Option<String> {
    match error {
        Some(AgentError::PlainHttpRefused(refused)) => {
            let entering = !s.plain_refused;
            s.plain_refused = true;
            entering.then(|| refusal_log_line(&s.name, refused))
        }
        _ => {
            s.plain_refused = false;
            None
        }
    }
}

/// The log line for a host entering the refused state: the host and the
/// addresses the guard refused. Built from the evidence alone — no client, no
/// credential is in reach — so the bearer token cannot appear in it.
fn refusal_log_line(host: &str, refused: &agentclient::Refused) -> String {
    let addrs = if refused.addrs().is_empty() {
        "no addresses (the name resolved to nothing)".to_owned()
    } else {
        refused
            .addrs()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let target = refused
        .name()
        .map_or_else(String::new, |name| format!(" ({name})"));
    format!(
        "host {host:?}{target}: plain HTTP refused, nothing sent — \
         not loopback or Tailscale: {addrs}"
    )
}

/// Which of the pairing failures (#448, #449) an error is, or `None` — see
/// [`HostState::error_kind`]. A wildcard is the right shape here and not a
/// hidden default: `None` is "this is an ordinary failure", which is every
/// other variant's answer by definition.
fn error_kind(e: &AgentError) -> Option<&'static str> {
    match e {
        AgentError::CertificateChanged => Some(viewmodel::card::ERROR_KIND_CERTIFICATE_CHANGED),
        AgentError::NoTls => Some(viewmodel::card::ERROR_KIND_NO_TLS),
        AgentError::PlainHttpRefused(_) => Some(viewmodel::card::ERROR_KIND_PLAIN_HTTP_REFUSED),
        AgentError::Unreachable(_)
        | AgentError::AuthFailed
        | AgentError::HttpStatus(_)
        | AgentError::DecodeFailed(_) => None,
    }
}

/// The write side of the health poll, and the whole of its failure policy.
///
/// **A failed health poll must change nothing.** This is the negative that
/// matters more than the feature: `/v1/health` is a *second* request to a host
/// the snapshot loop is already polling, and if a failure here could publish an
/// error, bump the failure streak, or clear the flag it last learned, then a
/// probe nobody asked for would have gained the power to redden a card whose
/// data is arriving perfectly. That is a new failure mode traded for a
/// diagnostic — the opposite of the trade #182 asked for. So the `Err` arm is
/// not written: the signal is simply withheld, and the card goes on saying
/// whatever the snapshot poll (and the last health poll that did land) support.
///
/// Withheld, note, is not *reset*. A sampler known to be stalled keeps its badge
/// through a health poll that fails, because a request we could not make is not
/// evidence the sampler recovered — and the one thing this must never do is put
/// a green dot back over frozen numbers. Recovery arrives the same way the
/// stall did: a health poll that succeeds and says `samplerStale: false`.
fn record_health(s: &mut HostState, result: Result<wire::Health, AgentError>) {
    if let Ok(info) = result {
        // Both fields, together, from the same payload — including their
        // `None`s. An agent that stopped reporting them (a rollback to a
        // pre-#35 build) is telling us it no longer knows, and keeping the
        // previous answer would date a badge from a build that is gone.
        s.sampler_stale = info.sampler_stale;
        s.sample_age_seconds = info.sample_age_seconds;
        // Same payload, same rule, `None` included (#489).
        s.version = info.version;
    }
}

/// One pass of the health poll: every host with a token, concurrently.
///
/// Its own loop over the poll set rather than a branch of [`poll_loop`], for the
/// reason the containers loop is one too — but here it is also a latency
/// argument. Folded into the 1s task, a health request would sit in front of a
/// snapshot on the same tick, and the client's 5s timeout would let one
/// unreachable agent stretch its *own* card's chart axis, where one history
/// sample is one fixed time slice.
async fn poll_health(app: &Arc<App>) {
    // The lock is released before anything is awaited, exactly as
    // `poll_containers` does it: a hung agent must not hold the poll set.
    let targets: Vec<(Arc<Mutex<HostState>>, Arc<AgentClient>)> = {
        let hosts = app.hosts.lock().expect("poll set poisoned");
        hosts
            .iter()
            // A host with no token never reaches the network for a snapshot;
            // probing its health would be one guaranteed 401 per tick, and the
            // card already names the real cause.
            .filter(|polled| polled.token_available)
            .map(|polled| (Arc::clone(&polled.state), Arc::clone(&polled.client)))
            .collect()
    };

    let mut requests = Vec::with_capacity(targets.len());
    for (state, client) in targets {
        requests.push(tokio::spawn(async move {
            let result = client.health().await;
            // Taken after the await, never across it.
            record_health(&mut state.lock().expect("host state poisoned"), result);
        }));
    }
    for request in requests {
        // A panicked task is the only thing `JoinHandle` can report here —
        // `record_health` swallows the network failure by design — and it must
        // not take the loop down with it.
        let _ = request.await;
    }
}

/// The health poll's loop: tick, probe every host, record.
async fn health_loop(app: Arc<App>) {
    let mut tick = tokio::time::interval(HEALTH_POLL_INTERVAL);
    // Same reason as every other loop here: `Burst` would fire every missed
    // tick back-to-back after one slow pass.
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        poll_health(&app).await;
    }
}

/// How often the newest verified agent release is looked up (#489), after the
/// check made at startup.
///
/// A fixed constant and not an operator setting, by decision: the feed changes
/// when someone cuts an agent release, which is hours apart at the fastest, and
/// one small request an hour to a public release page is the cost of the Settings
/// row never being more than an hour stale. It is **not** one of
/// `store.json`'s `panel_intervals`, and adding it there would be a control for
/// a number nobody has a reason to turn.
const AGENT_RELEASE_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// What a finished agent-release lookup becomes in the view layer.
///
/// A pure map so each arm is a test: the one verdict is a verified feed, a 404
/// on `agent-latest` is the neutral "nothing published yet" (the truth until the
/// first `agent-v*` release exists, never a failure), and **every other error
/// is `Failed` carrying `Error::user_message()`** — the classified sentence and
/// nothing a transport or a decoder said.
fn agent_release_outcome(
    result: Result<agentrelease::Latest, agentrelease::Error>,
) -> viewmodel::agent_release::Latest {
    use viewmodel::agent_release::Latest;
    match result {
        Ok(found) => Latest::Published(found.version),
        Err(agentrelease::Error::NotPublished) => Latest::NonePublished,
        Err(other) => Latest::Failed(other.user_message()),
    }
}

/// The agent-release check's loop: once immediately, then every
/// [`AGENT_RELEASE_CHECK_INTERVAL`].
///
/// **A failed check replaces the previous answer rather than keeping it.** An
/// hour-old "2026.11.2 available" that outlived a feed that stopped verifying
/// would be a claim the cockpit can no longer back, and the Settings line is a
/// verified claim or it is a stated failure. The network is awaited before the
/// lock is taken.
async fn agent_release_loop(app: Arc<App>) {
    let mut tick = tokio::time::interval(AGENT_RELEASE_CHECK_INTERVAL);
    // Same reason as every other loop here: `Burst` would fire every missed
    // tick back-to-back after a suspend.
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        // The first tick completes at once, which is the startup check.
        tick.tick().await;
        let result = agentrelease::latest().await;
        // One line per check, hourly, so a run with no screen can still tell a
        // loop that ran from one that never did (the smoke checklist reads it).
        // Never the transport's own text (a URL, a socket address): the
        // classified sentence is what an operator reads, here as in the row.
        match &result {
            Ok(found) => eprintln!("agent release: newest verified is {}", found.version),
            Err(agentrelease::Error::NotPublished) => {
                eprintln!("agent release: none published yet");
            }
            Err(e) => eprintln!("agent release: the check failed: {e}"),
        }
        *app.agent_release.lock().expect("agent release poisoned") = agent_release_outcome(result);
    }
}

/// The card's line when nothing is stored for this host.
///
/// Distinct from a *wrong* token, which the agent itself rejects with a 401
/// (`AgentError::AuthFailed`). Reusing that message would send the operator to
/// check the wrong layer.
const MISSING_HOST_TOKEN_MESSAGE: &str =
    "No agent token configured for this host. Add one in Settings.";

/// The card's line when the credential store would not hand the token over.
///
/// The same failure [`CREDENTIAL_UNREADABLE_MESSAGE`] names for the panels,
/// worded for a host card: it lands in the error slot beside "Couldn't reach
/// the agent.", which is a sentence, and it must not be confused with the
/// missing-token line above — that one asserts a fact about this host's
/// configuration, and a locked keychain is evidence of nothing of the sort.
const HOST_TOKEN_UNREADABLE_MESSAGE: &str =
    "Couldn't read the credential store for this host's token.";

/// A host whose token could not be obtained — either because there is none, or
/// because the store would not say. Not debounced like a failed poll: neither
/// cause leaves this process to flap, so there is no momentary drop to absorb,
/// and the operator should see the cause on the first tick.
fn record_token_unavailable(s: &mut HostState, message: &str) {
    s.consecutive_failures = FAILURE_THRESHOLD;
    s.error = Some(message.to_string());
    s.error_kind = None;
}

/// One host's poll loop: tick, poll, record. Lifted out of the spawn site so
/// [`spawn_host`] reads as "make the state, start the loop" and the loop's own
/// rules (the tick behaviour, the missing-token short-circuit) sit together.
///
/// No lock is ever held across the `await`, which is what lets a slow poll on
/// one host leave every other host — and the `cockpit` command — untouched.
async fn poll_loop(
    state: Arc<Mutex<HostState>>,
    client: Arc<AgentClient>,
    blocked: Option<&'static str>,
) {
    let mut tick = tokio::time::interval(POLL_INTERVAL);
    // `interval`'s default (`Burst`) fires every missed tick back-to-back the
    // moment a slow poll releases the executor -- and the client timeout (5s,
    // agentclient) exceeds this period, so one slow poll can trigger several
    // polls in a row. The charts equate one history sample with one fixed time
    // slice (PX_PER_SAMPLE), so a burst silently compresses the time axis
    // instead of just running late. `Delay` waits a full period from
    // completion instead, so a slow poll shifts later polls rather than
    // bunching them.
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        // No token, no request: an empty `Authorization` header buys one
        // guaranteed 401 per tick, and the card would report it as a rejected
        // token — the agent's layer, not this one.
        if let Some(message) = blocked {
            record_token_unavailable(&mut state.lock().expect("host state poisoned"), message);
            continue;
        }
        let result = client.snapshot().await;
        let at = Instant::now();
        record_poll(&mut state.lock().expect("host state poisoned"), result, at);
    }
}

/// Notices the machine waking from sleep and refreshes everything at once.
///
/// The remaining `tokio::time::interval` loops need no help: hosts and the
/// local card tick at 1s and health at 10s, and none of them is reachable from
/// here anyway — `poll_loop` is spawned without an `Arc<App>`. What this exists
/// for is the *slow* loops, which would otherwise show the previous night's
/// data for up to a full interval after the lid opens.
///
/// **Containers joined them in #301.** It used to be in the paragraph above, on
/// the strength of a 10s tick nobody could see themselves waiting out — but its
/// cadence is a setting now, and an operator who stretched it to ten minutes
/// has exactly the problem this loop exists to solve.
///
/// **Sentry Crons joined them in #635.** Its staleness window became 1.5
/// cycles of its own cadence, so at a short cadence a nap of more than half a
/// cycle would read stale on a healthy loop until the late poll landed. It
/// costs one Sentry request per resume, and none while no token is saved.
///
/// **This deliberately breaks the rule the wake channels were built for.**
/// `app/README.md` records that every mutation wakes exactly the loop its data
/// feeds and no other, because a wake spends a whole poll pass. A resume is not
/// an edit to one source: it is every source at once becoming untrustworthy, so
/// it is the one caller entitled to fire all of them.
async fn resume_loop(app: Arc<App>) {
    let mut tick = tokio::time::interval(resume::TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // The first tick completes immediately, so take the baseline from it rather
    // than from before the loop — otherwise the app's own startup work would
    // read as a gap on the very first comparison.
    tick.tick().await;
    let mut last = resume::Sample::now();

    loop {
        tick.tick().await;
        let now = resume::Sample::now();
        if !now.resumed_since(last) {
            last = now;
            continue;
        }
        last = now;

        eprintln!("resume detected: refreshing every source");
        // The host watch is re-seeded *before* the wakes, so a reconnect that
        // fails on its first attempt cannot slip a banner through in between.
        app.host_reachability
            .lock()
            .expect("host watch poisoned")
            .reset();

        wake_after_resume(&app);
    }
}

/// Every slow loop [`resume_loop`] wakes, apart from the loop itself so the
/// set can be tested without a clock that jumps.
fn wake_after_resume(app: &App) {
    wake_github(app);
    wake_services(app);
    wake_usage(app, UsageWake::Everything);
    app.azure_wake.notify_one();
    app.actions_billing_wake.notify_one();
    app.containers_wake.notify_one();
    app.crons_wake.notify_one();
    // Costs nothing unless a read is due: the plan loop's gate compares the
    // wall clock, which kept running through the sleep, against each
    // provider's last attempt, and a provider that is off is never read.
    app.plan_usage_wake.notify_one();
    wake_openclaw(app);
}

/// Watches every monitored host's reachability and banners the changes.
///
/// A loop of its own rather than a hook inside [`poll_loop`], because that task
/// is spawned per host with no `Arc<App>` and no way to reach the notification
/// handle — and because the answer is cross-host by nature: one place that sees
/// every host is also the place that can forget one the moment Settings removes
/// it.
///
/// Reads the same `error` field the card renders from, so a banner and a red
/// card can never disagree about whether a host is down. That includes the
/// debounce: [`FAILURE_THRESHOLD`] consecutive failures before `error` is set,
/// so a single dropped packet on a flappy tailnet never reaches the OS.
async fn hosts_watch_loop(app: Arc<App>) {
    let mut tick = tokio::time::interval(POLL_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;

        let enabled = {
            let store = app.store.lock().expect("store poisoned");
            store.settings().notify_on_service_change
        };

        // Snapshotted into owned values first: `observe` borrows them, and the
        // hosts lock must not be held while a banner leaves the process.
        let readings: Vec<(String, String, Option<services::Reachability>)> = {
            let hosts = app.hosts.lock().expect("hosts poisoned");
            hosts
                .iter()
                .map(|h| {
                    let s = h.state.lock().expect("host state poisoned");
                    // `None` until the first poll settles either way — a host
                    // whose task has ticked but never completed is not yet a
                    // verdict, and seeding on one would banner the launch.
                    let state = match (&s.latest, &s.error) {
                        (_, Some(_)) => Some(services::Reachability::Unreachable),
                        (Some(_), None) => Some(services::Reachability::Reachable),
                        (None, None) => None,
                    };
                    (s.id.clone(), s.name.clone(), state)
                })
                .collect()
        };

        let notices = {
            let borrowed: Vec<services::HostReading<'_>> = readings
                .iter()
                .map(|(id, name, state)| services::HostReading {
                    id,
                    name,
                    state: *state,
                })
                .collect();
            let mut watch = app.host_reachability.lock().expect("host watch poisoned");
            watch.observe(&borrowed, enabled)
        };

        deliver_status_notices(&app, &notices);
    }
}

/// Which existing poll task each desired host should keep, or `None` when it
/// needs a new one. Existing indices that appear nowhere in the result are the
/// ones whose task must be aborted.
///
/// Pulled out as a pure function over keys because this is the whole of
/// "settings apply without a restart": adding host B must not restart host A's
/// task, because restarting it throws away the sparkline history that makes
/// the card worth looking at. A reload that just rebuilt the list would pass
/// every test that only checks *which* hosts are polled.
fn reconcile(existing: &[HostKey], desired: &[HostKey]) -> Vec<Option<usize>> {
    let mut taken = vec![false; existing.len()];
    let mut plan = Vec::with_capacity(desired.len());
    for want in desired {
        let found = existing
            .iter()
            .enumerate()
            .find(|(index, have)| !taken[*index] && *have == want)
            .map(|(index, _)| index);
        if let Some(index) = found {
            taken[index] = true;
        }
        plan.push(found);
    }
    plan
}

/// Starts polling one host: fresh state, its token read from the credential
/// store, its own task.
fn spawn_host(app: &App, key: HostKey, name: String) -> PolledHost {
    let state = Arc::new(Mutex::new(HostState {
        id: key.id.to_string(),
        name: name.clone(),
        histories: HostHistories::new(),
        latest: None,
        error: None,
        last_success: None,
        consecutive_failures: 0,
        error_kind: None,
        // Unknown until the first health poll lands — never `Some(false)`,
        // which would be this process asserting a fact about an agent it has
        // not spoken to yet.
        sampler_stale: None,
        sample_age_seconds: None,
        // Unknown until the first health poll lands, for the same reason.
        version: None,
        plain_refused: false,
    }));

    let (token, blocked) = match host_token(&*app.credentials, key.id) {
        HostToken::Ready(token) => (token, None),
        HostToken::Blocked(message) => (String::new(), Some(message)),
    };
    let token_available = blocked.is_none();
    // Immutable, so it is shared rather than guarded: the snapshot loop and
    // the containers loop both poll this host through this one client.
    let client = Arc::new(agent_client(&key, token));

    let task_state = Arc::clone(&state);
    let task_client = Arc::clone(&client);
    let task = app
        .runtime
        .spawn(async move { poll_loop(task_state, task_client, blocked).await });
    PolledHost {
        key,
        state,
        client,
        token_available,
        task,
    }
}

/// The client for one host: pinned to its certificate when it has one (#448),
/// plain HTTP otherwise. The one place that decides, so the poll loops, the
/// Test button and any future caller cannot disagree about which hosts get
/// which — the pinned constructor is what guarantees a host with a fingerprint
/// is never dialled over `http://`.
fn agent_client(key: &HostKey, token: String) -> AgentClient {
    match &key.tls_fingerprint {
        Some(fingerprint) => AgentClient::pinned(key.base_url.clone(), token, fingerprint),
        None => AgentClient::new(key.base_url.clone(), token),
    }
}

/// One host's bearer token, or the line its card carries in place of polling.
///
/// The smallest shape the poll loop needs — it either has a token or it has a
/// sentence — and the smallest that still keeps the two blocked cases apart,
/// which is the whole point: "you never configured this host" and "the keychain
/// would not answer" send the operator to different places, and only one of
/// them is something this process actually learned.
enum HostToken {
    Ready(String),
    Blocked(&'static str),
}

fn host_token<C: CredentialStore + ?Sized>(credentials: &C, id: Uuid) -> HostToken {
    match read_credential(credentials, SecretKey::HostToken(id)) {
        Credential::Present(token) => HostToken::Ready(token),
        Credential::Absent => HostToken::Blocked(MISSING_HOST_TOKEN_MESSAGE),
        Credential::Unreadable => HostToken::Blocked(HOST_TOKEN_UNREADABLE_MESSAGE),
    }
}

/// Rebuilds the poll set from the store, keeping every task whose host is
/// unchanged.
///
/// This is what "takes effect without a restart" means in practice, and it is
/// deliberately *not* a teardown-and-rebuild: an unrelated edit (adding a
/// host, renaming one, toggling another off) must leave every surviving host's
/// history, failure streak and last-success time exactly where they were.
/// Mirrors `RemoteHostsCoordinator.reload()` in the original.
fn reload_hosts(app: &App) {
    assert_store_not_held(&app.store);
    let desired: Vec<(HostKey, String)> = {
        let store = app.store.lock().expect("store poisoned");
        display_order(store.hosts())
            .into_iter()
            .map(|host| {
                (
                    HostKey {
                        id: host.id,
                        base_url: host.base_url(),
                        tls_fingerprint: host.tls_fingerprint.clone(),
                    },
                    host.name.clone(),
                )
            })
            .collect()
    };

    let mut hosts = app.hosts.lock().expect("poll set poisoned");
    let existing: Vec<HostKey> = hosts.iter().map(|polled| polled.key.clone()).collect();
    let wanted: Vec<HostKey> = desired.iter().map(|(key, _)| key.clone()).collect();
    let plan = reconcile(&existing, &wanted);

    let mut slots: Vec<Option<PolledHost>> = hosts.drain(..).map(Some).collect();
    let mut next = Vec::with_capacity(desired.len());
    for ((key, name), keep) in desired.into_iter().zip(plan) {
        match keep.and_then(|index| slots[index].take()) {
            Some(polled) => {
                // A rename has to reach the live card, and it must do so
                // without costing the card its history.
                polled.state.lock().expect("host state poisoned").name = name;
                next.push(polled);
            }
            None => next.push(spawn_host(app, key, name)),
        }
    }
    // Whatever nobody claimed is a host that left the cockpit.
    for leftover in slots.into_iter().flatten() {
        leftover.task.abort();
    }
    *hosts = next;
}

// MARK: containers
//
// Its own loop rather than a branch of the per-host one: the containers view
// is a *panel*, polled on the panel's cadence (10s), and it has a source no
// host task could own — this machine's own docker/podman/tart.

/// One pass over every container source: this machine's runtimes, then each
/// reachable host's agent.
///
/// The three locks it needs are taken **one at a time, in sequence** (poll set,
/// then store, then containers state) and never nested, so there is no lock
/// order for a future caller to get wrong.
async fn poll_containers(app: &Arc<App>) {
    let now = containers::now_unix();

    // Spawning `docker ps` blocks; keep it off the async executor.
    let last_known = app
        .containers
        .lock()
        .expect("containers state poisoned")
        .last_known();
    // Off means no `docker ps` at all, not a poll that is merely not shown.
    let local_on = local_monitoring_on(&app.store);
    let local = if local_on {
        tokio::task::spawn_blocking(containers::local::poll)
            .await
            .map(|poll| poll.merge_with(last_known))
            .map_err(|e| eprintln!("local container discovery failed: {e}"))
            .ok()
    } else {
        None
    };

    // One in-flight request per host, so a hung agent delays only itself: the
    // client's own 5s timeout is shorter than the 10s cadence, but two
    // sequential timeouts would not be.
    let (configured, targets) = {
        let hosts = app.hosts.lock().expect("poll set poisoned");
        let mut configured = std::collections::BTreeSet::new();
        let mut targets = Vec::new();
        for polled in hosts.iter() {
            let name = polled
                .state
                .lock()
                .expect("host state poisoned")
                .name
                .clone();
            configured.insert(name.clone());
            if polled.token_available {
                targets.push((name, Arc::clone(&polled.client)));
            }
        }
        (configured, targets)
    };

    let mut requests = Vec::with_capacity(targets.len());
    for (name, client) in targets {
        requests.push(tokio::spawn(
            async move { (name, client.containers().await) },
        ));
    }
    let mut fetched: Vec<(String, Vec<wire::Container>)> = Vec::new();
    for request in requests {
        // A failed fetch is deliberately silent here and leaves the host's
        // previous rows in place (`RemoteHostsCoordinator`, the original): the panel
        // must not blank a section because one poll missed, and an unreachable
        // host already reports itself on its own card.
        if let Ok((name, Ok(list))) = request.await {
            fetched.push((name, list));
        }
    }

    // Presence is the only thing that touches the store, and it writes only
    // when a poll actually learned something.
    let clocks = {
        let mut store = app.store.lock().expect("store poisoned");
        let rules = store.container_rules().to_vec();
        let mut records = store.container_presence().clone();
        let mut clocks: Vec<String> = Vec::new();

        if let Some((_, outcome)) = local.as_ref() {
            let succeeded: std::collections::BTreeSet<&str> =
                outcome.succeeded.iter().map(|r| r.id()).collect();
            let noted = containers::presence::note(
                &mut records,
                store::LOCAL_HOST_SCOPE,
                &outcome.merged,
                Some(&succeeded),
                &rules,
                now,
            );
            if noted.clock_advances {
                clocks.push(store::LOCAL_HOST_SCOPE.to_owned());
            }
        }
        for (name, list) in &fetched {
            // `None`: a remote fetch is all-or-nothing, so reaching here at
            // all means this host reported.
            let noted = containers::presence::note(&mut records, name, list, None, &rules, now);
            if noted.clock_advances {
                clocks.push(name.clone());
            }
        }

        if store.set_container_presence(records) {
            if let Err(e) = store.save() {
                eprintln!("could not persist container presence: {e}");
            }
        }
        clocks
    };

    let mut state = app.containers.lock().expect("containers state poisoned");
    if !local_on {
        state.local_off(now);
    }
    if let Some((detected, outcome)) = local {
        state.apply_local(detected, outcome, now);
    }
    for (name, list) in fetched {
        state.apply_remote(name, list);
    }
    // After applying, so a host removed mid-poll cannot leave a ghost section.
    state.retain_hosts(&configured);
    for host in clocks {
        state.advance_clock(&host, now);
    }
}

/// The containers panel's poll loop: poll every source, record, then wait out
/// the operator's cadence for this panel.
///
/// Sleeping *after* the pass rather than ticking a `tokio::time::interval` is
/// also what retired the `MissedTickBehavior::Delay` this loop used to need:
/// there are no missed ticks to queue up when the next wait does not begin
/// until this pass has returned, so one slow pass can no longer be followed by
/// a back-to-back spawn storm of `docker ps` invocations.
async fn containers_loop(app: Arc<App>) {
    loop {
        poll_containers(&app).await;
        let wait = panel_interval(&app.store, PanelInterval::Containers);
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            // `notify_one`, not `notify_waiters`: a wake that lands while a
            // pass is still running stores a permit and fires the moment this
            // sleep begins, instead of being dropped for having no listener.
            () = app.containers_wake.notified() => {}
        }
    }
}

/// Guards the containers surface's counterpart to [`FIRST_REQUEST`].
static FIRST_CONTAINERS_REQUEST: std::sync::Once = std::sync::Once::new();

#[tauri::command]
fn containers(tile: Option<String>, state: tauri::State<'_, Arc<App>>) -> Result<Value, String> {
    scope_to_tile(&state, "containers", tile.as_deref(), || {
        containers_unscoped(&state)
    })
}

/// [`containers`] without a tile: the whole source, as the dashboard reads it.
fn containers_unscoped(state: &App) -> Value {
    let payload = containers_view_in(state, containers::now_unix());
    // The same terminal-side signal `cockpit` and `settings_view` print, and
    // for the same reason: this is a third command on an IPC boundary with no
    // automated coverage (#123), and every way it can break from outside Rust
    // looks identical from in here — this function never runs.
    FIRST_CONTAINERS_REQUEST.call_once(|| {
        let sections = payload["sections"].as_array().map_or(0, Vec::len);
        eprintln!("containers: first frontend request ({sections} section(s))");
    });
    payload
}

/// The panel's payload as of `now`, over a plain `&App` so a test can drive it.
fn containers_view_in(state: &App, now: u64) -> Value {
    // Rules and presence first, then the panel state — one lock at a time, in
    // the same sequence `poll_containers` uses.
    let (rules, presence, hosts) = {
        let store = state.store.lock().expect("store poisoned");
        (
            store.container_rules().to_vec(),
            store.container_presence().clone(),
            store.hosts().to_vec(),
        )
    };
    // The operator's cadence, read at render time like Crons' and Azure's: it
    // sets the footer's staleness window, so a save or clear moves it at once
    // (#633), with nothing for `sync_cadences` to cache.
    let cadence_secs = panel_interval(&state.store, PanelInterval::Containers).as_secs();
    let mut payload = {
        let panel = state.containers.lock().expect("containers state poisoned");
        containers::view(&panel, &rules, &presence, now, cadence_secs)
    };
    payload["ruleEditor"] = settings::rules_section(&rules, &hosts);
    payload
}

// MARK: the Repos + GitHub Runners panels
//
// One loop for both, because they share a credential and a cadence: the token
// that authenticates one authenticates the other, and a single pass fills both.
// Its cadence is `PanelInterval::GitHub`, edited from either tile's Configure
// (#615): the retired shared Refresh Interval used to drive this, the Services
// pass and the Claude rollups from one number.

/// Why a disabled account fetched nothing. Not an error — the operator turned
/// it off — but still reported, because the repos it owns are still tracked
/// and their rows going blank with no explanation is the surprising half.
const ACCOUNT_DISABLED_MESSAGE: &str = "disabled in Settings";

/// Why an enabled account with an empty credential fetched nothing.
const ACCOUNT_TOKEN_MISSING_MESSAGE: &str = "no token saved — add one in Settings";

/// The same finding, worded for Settings' repo discovery: the operator is
/// already in Settings, so the sentence names the card's button instead.
fn account_token_missing_in_settings_message() -> String {
    format!(
        "No token saved for this account — add one with {}.",
        settings::ACCOUNT_EDIT_LABEL
    )
}

/// Why an account whose [`VendorAccount::secret_account`] this build cannot
/// resolve fetched nothing. See [`account_secret_key`] for the refusal.
const ACCOUNT_CREDENTIAL_UNKNOWN_MESSAGE: &str =
    "unrecognised credential item — re-save this account's token in Settings";

/// The credential-store item one vendor account's token lives in, or `None`
/// when this build cannot resolve the name the account carries.
///
/// [`VendorAccount::secret_account`] is a **stored string**, not a derivation,
/// so exactly two spellings are legitimate: the pre-existing
/// [`SecretKey::GitHubAccessToken`] item the account `store::migrate_v1_to_v2`
/// mints keeps pointing at, and the `vendor-<uuid>` item a freshly created
/// account gets. Anything else is refused rather than resolved — an account
/// naming *another* account's item is precisely the "a row fetched with
/// somebody else's token" this epic exists to make impossible, and a name
/// nothing recognises is a misconfiguration to report, not to guess at.
///
/// Fail-closed on purpose: the caller turns `None` into a named failure the
/// operator can see, never into a silent fallback to whatever credential is
/// nearest.
fn account_secret_key(account: &VendorAccount) -> Option<SecretKey> {
    account.secret_key()
}

/// One identity a GitHub pass polls with: an account from the store, or the v1
/// credential when the store has no account at all.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GitHubIdentity {
    /// The account's id, or `None` for the v1 credential. See
    /// [`github::AccountResult::Ok`] for why that one needs none.
    account: Option<Uuid>,
    label: String,
    enabled: bool,
    /// Where this identity's token lives, or `None` when the stored item name
    /// is unresolvable ([`account_secret_key`]).
    key: Option<SecretKey>,
    /// Orgs whose runners this identity watches: the account's selection —
    /// trimmed, blanks dropped — or, for the legacy identity only, the
    /// unmigrated global `github_org`.
    orgs: Vec<String>,
}

impl GitHubIdentity {
    /// Whether this identity is the v1 credential rather than an account.
    ///
    /// It is the one identity whose failure is **not** a per-account footer
    /// line: with no account configured there is no account to name, and
    /// "connect a GitHub token in Settings" is the whole of what a first launch
    /// has to say. Its three states are the panel's, via [`PassCredential`].
    fn is_legacy(&self) -> bool {
        self.account.is_none()
    }
}

/// The identities one pass polls, in store order.
///
/// A store with no GitHub account yields the v1 credential alone. That is not a
/// fallback picked for convenience: a v1 store held exactly one GitHub token,
/// so every repo in it provably belongs to that one — the same proof
/// `store::migrate_v1_to_v2` relies on, and the state the app is in between a
/// first launch with no token and the relaunch that migrates — the GitHub tab
/// still writes that one credential and mints no account for it. Settings →
/// **Accounts** is where an account is created.
///
/// Non-GitHub accounts are filtered out rather than polled: a credential minted
/// for another vendor's API must never be sent to GitHub's.
fn github_identities(accounts: &[VendorAccount], legacy_org: &str) -> Vec<GitHubIdentity> {
    let selected_orgs = |account: &VendorAccount| {
        account
            .orgs
            .iter()
            .flatten()
            .map(|org| org.trim().to_owned())
            .filter(|org| !org.is_empty())
            .collect()
    };
    let identities: Vec<GitHubIdentity> = accounts
        .iter()
        .filter(|account| account.vendor == VendorKind::GitHub)
        .map(|account| GitHubIdentity {
            account: Some(account.id),
            label: account.label.clone(),
            enabled: account.enabled,
            key: account_secret_key(account),
            orgs: selected_orgs(account),
        })
        .collect();
    if identities.is_empty() {
        // The unmigrated store's org rides the legacy identity — without this,
        // every not-yet-migrated store's Runners panel would go dark between
        // the v3 upgrade and its migration completing. Self-eliminating:
        // `migrate_v2_to_v3` clears `github_org` when it adopts it.
        let legacy_org = legacy_org.trim();
        return vec![GitHubIdentity {
            account: None,
            label: String::new(),
            enabled: true,
            key: Some(SecretKey::GitHubAccessToken),
            orgs: if legacy_org.is_empty() {
                Vec::new()
            } else {
                vec![legacy_org.to_owned()]
            },
        }];
    }
    identities
}

/// What one pass learned about the panels' credentials **as a whole** — the
/// claim both panels' setup lines are made of.
///
/// The first three are the branches the single-credential
/// read has always had. [`Unlooked`](PassCredential::Unlooked) is the fourth a
/// multi-account pass can be in: every account disabled, or every one of them
/// naming a credential item this build cannot resolve, so nothing was read at
/// all. Neither "there is no token" nor "we could not ask" is true then, and a
/// defaulted state is as much a fabrication as a defaulted number — so it says
/// nothing, and the per-account footer carries the story.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PassCredential {
    Present,
    Absent,
    Unreadable,
    Unlooked,
}

/// One identity that has a token, and the repos it owns.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GitHubFetch {
    account: Option<Uuid>,
    label: String,
    token: String,
    /// `(slug, watched workflows)`, in portfolio order.
    repos: Vec<(String, Option<Vec<String>>)>,
    /// Orgs whose runners this fetch polls, each with this fetch's own token —
    /// the per-account cardinality the single global `github_org` never had.
    orgs: Vec<String>,
}

/// One selected org a pass cannot poll, with the owning account's label and
/// the same blocked reason its repos got. Reported rather than silently
/// unpolled: a selected org whose rows quietly stop updating is the
/// runners-side of "a tracked repo that quietly stops being fetched".
#[derive(Debug, Clone, PartialEq, Eq)]
struct BlockedOrg {
    org: String,
    label: String,
    reason: String,
}

/// Everything a pass can decide before its first request: who to poll with, who
/// already cannot be polled with, and what the panels should say about the
/// credential store.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GitHubPass {
    fetches: Vec<GitHubFetch>,
    /// The results already known — blocked accounts and unattributed repos.
    /// The fetches' results are appended to these.
    reports: Vec<github::AccountResult>,
    /// Selected orgs that cannot be polled this pass. The legacy identity
    /// never lands here: with no account configured there is nothing to name,
    /// and the panel's own setup line is the whole story.
    blocked_orgs: Vec<BlockedOrg>,
    credential: PassCredential,
}

/// Plans one GitHub pass: reads every enabled identity's credential and
/// attributes every enabled repo to one of them.
///
/// **Every credential read happens here, before the first request** — the same
/// discipline `apply_token_present` exists for, once per account rather than
/// once per pass: a panel that waits for a fetch to finish before admitting it
/// has a token spends the whole first pass telling the operator to connect one.
///
/// A repo whose `account_id` names nothing this pass knows about is
/// **unattributed**, never reassigned. That is the security half of this
/// function: the only token a repo is ever fetched with is the one its own
/// account names.
///
/// Takes the whole portfolio and filters it: a *disabled* repo is not fetched
/// and must not be reported as unattributed either — it is not on the board at
/// all, so there is nothing missing from it to explain.
fn plan_github_pass<C: CredentialStore + ?Sized>(
    credentials: &C,
    accounts: &[VendorAccount],
    repos: &[TrackedRepo],
    legacy_org: &str,
) -> GitHubPass {
    let identities = github_identities(accounts, legacy_org);
    let legacy = identities.iter().all(GitHubIdentity::is_legacy);
    let tracked: Vec<&TrackedRepo> = repos.iter().filter(|repo| repo.enabled).collect();

    let mut fetches = Vec::new();
    let mut reports = Vec::new();
    let mut blocked_orgs = Vec::new();
    let (mut present, mut unreadable, mut absent) = (false, false, false);

    for identity in &identities {
        // In a store with no account, the repos that name none are the v1
        // credential's. In a store with accounts they belong to nobody, and
        // stay that way: attribution is decided once, when the repo is added
        // (`settings::new_repo`) or when the Portfolio row's picker is used.
        // A pass adopting one would be "the first account" by another name.
        let owned: Vec<&&TrackedRepo> = tracked
            .iter()
            .filter(|repo| {
                repo.account_id == identity.account || (legacy && repo.account_id.is_none())
            })
            .collect();

        let blocked = if !identity.enabled {
            Some(ACCOUNT_DISABLED_MESSAGE.to_owned())
        } else {
            match identity.key {
                None => Some(ACCOUNT_CREDENTIAL_UNKNOWN_MESSAGE.to_owned()),
                Some(key) => match read_credential(credentials, key) {
                    Credential::Present(token) => {
                        present = true;
                        fetches.push(GitHubFetch {
                            account: identity.account,
                            label: identity.label.clone(),
                            token,
                            repos: owned
                                .iter()
                                .map(|repo| (repo.slug.clone(), repo.watched_workflows.clone()))
                                .collect(),
                            orgs: identity.orgs.clone(),
                        });
                        None
                    }
                    Credential::Absent => {
                        absent = true;
                        Some(ACCOUNT_TOKEN_MISSING_MESSAGE.to_owned())
                    }
                    Credential::Unreadable => {
                        unreadable = true;
                        Some(CREDENTIAL_UNREADABLE_MESSAGE.to_owned())
                    }
                },
            }
        };

        // A disabled account with nothing tracked is not news: switching one
        // off is a deliberate act, and the footer is for what it took with it.
        // An *enabled* one that cannot authenticate is reported either way.
        let worth_reporting = identity.enabled || !owned.is_empty();
        if let Some(reason) = blocked {
            if !identity.is_legacy() {
                // The org report has no `worth_reporting` gate: a disabled
                // account with no repos may still watch an org, and its rows
                // going stale with no explanation is the same silence.
                blocked_orgs.extend(identity.orgs.iter().map(|org| BlockedOrg {
                    org: org.clone(),
                    label: identity.label.clone(),
                    reason: reason.clone(),
                }));
            }
            if !identity.is_legacy() && worth_reporting {
                reports.push(github::AccountResult::Failed {
                    account: identity.account,
                    label: identity.label.clone(),
                    reason,
                    slugs: owned.iter().map(|repo| repo.slug.clone()).collect(),
                });
            }
        }
    }

    // Whatever no identity claimed. Reported last so the footer reads
    // accounts-then-orphans, and reported at all because a tracked repo that
    // quietly stops being fetched is the failure this replaces.
    let claimed: Vec<Option<Uuid>> = identities.iter().map(|i| i.account).collect();
    let unattributed: Vec<String> = tracked
        .iter()
        .filter(|repo| !claimed.contains(&repo.account_id))
        .map(|repo| repo.slug.clone())
        .collect();
    if !unattributed.is_empty() {
        reports.push(github::AccountResult::Unattributed {
            slugs: unattributed,
        });
    }

    GitHubPass {
        fetches,
        reports,
        blocked_orgs,
        // The best news any identity brought, and `Unreadable` outranks
        // `Absent`: one account holding a good token means the panels *are*
        // configured whatever the others are doing, and a keychain that would
        // not answer for one of them is never "there is no token" — that claim
        // belongs to a pass that asked and was told nothing is stored.
        credential: if present {
            PassCredential::Present
        } else if unreadable {
            PassCredential::Unreadable
        } else if absent {
            PassCredential::Absent
        } else {
            PassCredential::Unlooked
        },
    }
}

/// Applies one pass's credential verdict to the panel state.
///
/// A function of its own, over `&mut GitHubState`, because the whole of this
/// decision is which state two panels enter — and every one of them is testable
/// here without a token, a keychain or a network.
///
/// [`PassCredential::Present`] is recorded **before a single request goes
/// out**. That arm used to write nothing until a fetch completed, so the panels
/// went on claiming there was no credential for the whole of the pass that was
/// holding one — several seconds of "connect a GitHub token in Settings" on
/// every launch, at a machine where the token was fine.
fn apply_pass_credential(credential: PassCredential, state: &mut GitHubState) {
    match credential {
        PassCredential::Present => state.apply_token_present(),
        // The only branch that may claim nobody configured this: we asked, and
        // the store said there is nothing stored.
        PassCredential::Absent => state.apply_unauthenticated(),
        PassCredential::Unreadable => {
            state.apply_credential_unreadable(CREDENTIAL_UNREADABLE_MESSAGE)
        }
        // Nothing was read, so there is nothing to report — and no claim about
        // a credential store this pass never opened.
        PassCredential::Unlooked => {}
    }
}

/// One read of every **watched** vendor's status page, folded into the panel
/// state.
///
/// The watched set is [`services::active_vendors`]'s, derived from this store's
/// own configuration (#284) and **re-derived every pass** — never the five
/// built-ins this file used to walk. That is what makes a status page added in
/// Settings actually watched (#375): before it, an operator could add a vendor,
/// watch the probe succeed and see it listed, while the poll pass went on
/// reading the same five hardcoded pages and the panel went on rendering only
/// those. A panel silently claiming coverage it does not have is the failure
/// `crates/servicestatus` exists to remove.
///
/// A failure is recorded but does **not** drop the last good reading: a
/// vendor's status does not change on the timescale of one dropped request, and
/// a panel that flipped from "it's GitHub" back to a red "it's us" on a single
/// timeout would be the exact misdirection that verdict exists to prevent.
async fn poll_service_status(app: &Arc<App>) {
    // One credential read per vendor per pass — the same re-read discipline as
    // the token below, and the reason a Save or Clear in Settings applies on the
    // next pass rather than on the next launch.
    let vendors = {
        let store = app.store.lock().expect("store poisoned");
        services::active_vendors(&store, &*app.credentials)
    };

    // Concurrently: independent hosts, and running them in sequence would make
    // the pass as slow as their sum for no reason. Each carries its own 8s
    // timeout, so the worst case is one timeout rather than all of them.
    let results = futures_util::future::join_all(vendors.iter().map(|vendor| async move {
        // `read_vendor`, never `read`: an operator-added vendor's page lives on
        // its own record and nowhere else, and `read` panics rather than
        // fabricate one.
        (vendor.service, services::read_vendor(vendor).await)
    }))
    .await;

    // Re-read like the token, so switching the preference off applies on the
    // next pass rather than on the next launch.
    let notify_changes = {
        let store = app.store.lock().expect("store poisoned");
        store.settings().notify_on_service_change
    };

    let watched = vendors.len();
    let labels: Vec<(services::ServiceId, String)> = vendors
        .iter()
        .map(|vendor| (vendor.service, vendor.label.clone()))
        .collect();
    let mut failures: Vec<(String, &'static str)> = Vec::new();
    let (notices, transition) = {
        let mut statuses = app.services.lock().expect("services poisoned");
        // Before the results are folded in, so a vendor that left the watched
        // set takes its last reading with it rather than lingering in the map
        // to be rendered as fresh if it is ever added back.
        statuses.watching(vendors);
        let (mut read, mut failed) = (0_usize, 0_usize);
        for (service, result) in results {
            match result {
                Ok(status) => {
                    read += 1;
                    // GitHub's reading also feeds the Repos/Runners conjunction
                    // chip, which reads it from `GitHubState`.
                    if service == services::ServiceId::GitHub {
                        app.github
                            .lock()
                            .expect("github state poisoned")
                            .apply_service_status(status.clone());
                    }
                    statuses.succeeded(service, status);
                }
                Err(e) => {
                    failed += 1;
                    let label = labels
                        .iter()
                        .find(|(id, _)| *id == service)
                        .map_or_else(|| service.id(), |(_, label)| label.clone());
                    failures.push((label, e.kind()));
                    if service == services::ServiceId::GitHub {
                        app.github
                            .lock()
                            .expect("github state poisoned")
                            .apply_service_status_error(e.user_message());
                    }
                    statuses.failed(service, e.user_message());
                }
            }
        }
        // The footer's last-success clock; what counts as a success is
        // `pass_finished`'s doc.
        let transition = statuses.pass_finished(panel::now_unix(), read, failed);
        // Diffed against what this pass actually obtained. A failed refresh
        // keeps the last good status for *rendering*, and treating that
        // retained value as a fresh observation would make an unreachable page
        // look like a steady state forever — so `readings()` reports `None`
        // wherever the last read failed.
        let mut watch = app.service_status.lock().expect("status watch poisoned");
        (
            watch.observe(&statuses.readings(), notify_changes),
            transition,
        )
    };

    // One line on entering "every vendor failed" and one on leaving it, never
    // one per failed pass (the `refusal_transition` rule). Labels and fixed
    // kind words only.
    match transition {
        Some(services::PassTransition::Entered) => {
            eprintln!("{}", services::pass_failed_log_line(watched, &failures));
        }
        Some(services::PassTransition::Recovered) => {
            eprintln!("services: status pages are readable again");
        }
        None => {}
    }

    // Last, and outside every lock: showing a banner is the one thing in this
    // function that leaves the process.
    deliver_status_notices(app, &notices);
}

/// One pass over every GitHub source: each enabled repo's health **fetched by
/// the account that owns it**, this machine's git checkouts, and the org's
/// self-hosted runners.
///
/// The credential is one per account (#283), so the repos half of this pass is
/// N fetches with N tokens, merged by [`github::merged_health`] and reported
/// per account. One account failing costs that account's rows and nothing else;
/// [`plan_github_pass`] decides all of it before the first request goes out.
///
/// No lock is ever held across an `await`; each is taken, used and dropped, in
/// sequence, exactly as [`poll_containers`] does.
async fn poll_github(app: &Arc<App>) {
    // The Services pass is not here any more (#615): it has a loop and a
    // cadence of its own, `services_loop`, which runs with no GitHub token for
    // the reason it always did — no status page needs a credential, and
    // "GitHub Actions is in a major outage" is most useful precisely when this
    // panel is otherwise blank.
    //
    // This pass is told the staleness window of *its* cadence, so a 5-minute
    // GitHub cadence does not read as a stuck poller between two healthy passes.
    sync_app_cadences(app);

    // Re-read every pass rather than captured at startup: that is what makes a
    // Save or Clear in Settings apply without a relaunch. `legacy_org` is the
    // unmigrated store's `github_org`; the migrated store carries orgs on its
    // accounts and this reads as "".
    let (accounts, repos, legacy_org, records) = {
        let store = app.store.lock().expect("store poisoned");
        (
            store.accounts().to_vec(),
            store.repos().to_vec(),
            store.settings().github_org.trim().to_owned(),
            store.runner_roster().to_vec(),
        )
    };

    // One credential read per account, every one of them before the first
    // request.
    let pass = plan_github_pass(&*app.credentials, &accounts, &repos, &legacy_org);
    let mut results = pass.reports;
    // Every selected org, pollable or not, with its polling account's label —
    // known before the first request, exactly like the credential verdict.
    let selection: Vec<(String, String)> = pass
        .fetches
        .iter()
        .flat_map(|fetch| {
            fetch
                .orgs
                .iter()
                .map(|org| (org.clone(), fetch.label.clone()))
        })
        .chain(
            pass.blocked_orgs
                .iter()
                .map(|blocked| (blocked.org.clone(), blocked.label.clone())),
        )
        .collect();
    {
        let mut state = app.github.lock().expect("github state poisoned");
        apply_pass_credential(pass.credential, &mut state);
        state.apply_runner_selection(&selection);
        // A blocked account's orgs are reported per org, so one account's
        // missing token cannot silently freeze another account's rows.
        for blocked in &pass.blocked_orgs {
            state.apply_org_runners_error(&blocked.org, &blocked.reason);
        }
    }
    // Nothing to poll with. The pass still records what it knows — which
    // accounts are blocked, and which repos no account claims — because that
    // is the whole of what this pass found out, and dropping it would leave
    // two panels with no explanation for rows that are not there.
    if pass.fetches.is_empty() {
        let mut state = app.github.lock().expect("github state poisoned");
        if !results.is_empty() {
            state.apply_repo_accounts(&results, panel::now_unix());
        }
        return;
    }

    // Walking `~/Repos` and spawning `git` twice per repo blocks; keep it off
    // the async executor, exactly as `docker ps` is.
    let local = tokio::task::spawn_blocking(|| {
        github::git::scan(&github::git::default_roots(), github::git::MAX_DEPTH)
    })
    .await
    .map_err(|e| eprintln!("local git scan failed: {e}"))
    .ok();

    let now = github::now_utc();
    // One client per account, each holding that account's own token — the
    // whole point of #290. A repo is only ever fetched by the account that
    // owns it, so a private repo can never be read with a credential its
    // operator never pointed at it.
    //
    // Sequential per repo, matching `GHWorkflowsService.refresh()`: each
    // `repo_health` already fires its four side counts concurrently (three
    // REST reads and the board walk, one GraphQL POST per hundred open
    // issues), so a six-repo portfolio is 30 requests either way — doing
    // them all at once would only spend the rate-limit budget faster.
    // Sequential per *account* for the same reason.
    for fetch in &pass.fetches {
        let client = github::GitHubClient::new(fetch.token.clone());
        let mut health = Vec::with_capacity(fetch.repos.len());
        for (slug, watched) in &fetch.repos {
            health.push(client.repo_health(slug, watched.as_deref(), now).await);
        }
        results.push(github::AccountResult::Ok {
            account: fetch.account,
            label: fetch.label.clone(),
            health,
        });
    }

    // The roster is only ever advanced by these calls, and each only returns
    // `Ok` on a successful fetch — so a failing GitHub leaves every absence
    // clock frozen at the last successful poll instead of ageing a healthy
    // runner into a red alarm. Per (account, org): every selected org is
    // polled with its **owning account's** token — the cardinality the single
    // global `github_org` never had — and each org's fetch sees only its own
    // slice of the roster, so one org's answer can never mark another org's
    // runners absent. Sequential for the same rate-limit reason as the repos
    // half above. An account with no selected orgs contributes nothing here,
    // and the repos half of the pass runs either way — repos are tracked by
    // full `owner/name` slug and need no organization.
    let mut org_outcomes = Vec::new();
    for fetch in &pass.fetches {
        if fetch.orgs.is_empty() {
            continue;
        }
        let client = github::GitHubClient::new(fetch.token.clone());
        for org in &fetch.orgs {
            let org_roster = github::roster_for_org(&records, org);
            org_outcomes.push((
                org.clone(),
                client
                    .runner_roster(org, &org_roster, now, github::RUNNER_GRACE_SECS)
                    .await,
            ));
        }
    }

    // Re-read like the token, so switching the preference off applies on the
    // next pass rather than on the next launch.
    let notify_approvals = {
        let store = app.store.lock().expect("store poisoned");
        store.settings().notify_on_approval_needed
    };
    // Diffed before the results are handed to the panel state, because the diff
    // needs the *previous* pass and `apply_repo_accounts` replaces it
    // wholesale. Its own lock: this is delivery memory, not anything either
    // panel renders. `merged_health` rather than a second fold of the same
    // results, so what the watch diffs and what the panel shows cannot drift.
    let notices = {
        let mut watch = app.approvals.lock().expect("approval watch poisoned");
        watch.observe(&github::merged_health(&results), notify_approvals)
    };

    {
        let mut state = app.github.lock().expect("github state poisoned");
        state.apply_repo_accounts(&results, panel::now_unix());
        if let Some(local) = local {
            state.apply_local(local);
        }
        // Per org, so one org's failure never blanks or discredits another's
        // rows — the AccountResult discipline, one panel over. An empty
        // selection applies nothing on purpose: the panel's own setup line is
        // the whole of what there is to say, and an error here would bury it.
        for (org, outcome) in &org_outcomes {
            match outcome {
                Ok(update) => state.apply_org_runners(org, update, panel::now_unix()),
                // The transport error is logged, not shown: a 403 for a missing
                // scope is what this almost always is, and "HTTP 403" sends the
                // operator to check the network instead of the PAT. A walk
                // refused for size is the exception and says so itself.
                Err(e) => {
                    eprintln!("org runners fetch failed for {org}: {e}");
                    state.apply_org_runners_error(org, github::runners_error_message(e));
                }
            }
        }
    }

    // Persisted only on success, per successful org — a failed org's records
    // stay exactly as they were, which is its absence clocks staying frozen —
    // and only when something actually changed: a steady fleet produces an
    // identical roster poll after poll, and rewriting the store file every
    // minute for no change is a write nobody asked for.
    {
        let mut store = app.store.lock().expect("store poisoned");
        let mut changed = false;
        for (org, outcome) in &org_outcomes {
            if let Ok(update) = outcome {
                changed |= store
                    .set_runner_roster_for_org(org, github::roster_to_records(&update.roster, org));
            }
        }
        if changed {
            if let Err(e) = store.save() {
                eprintln!("could not persist the runner roster: {e}");
            }
        }
    }

    // Last, and outside every lock: showing a banner is the one thing in this
    // pass that leaves the process.
    deliver_approval_notices(app, &notices);
}

/// Claim the notification application identity before the plugin can take it.
///
/// **`tauri-plugin-notification` posts every banner as `com.apple.Terminal`
/// here, in release builds too.** Its desktop `show()` does:
///
/// ```ignore
/// let _ = notify_rust::set_application(if tauri::is_dev() {
///     "com.apple.Terminal"
/// } else {
///     &self.identifier
/// });
/// ```
///
/// and `tauri::is_dev()` is `!cfg!(feature = "custom-protocol")`. That feature
/// is enabled by the **Tauri CLI**, which this repo deliberately does not have
/// (`app/README.md`: "There is no Tauri CLI in this repo") — `scripts/run.sh`
/// and `scripts/build.sh` are both plain `cargo build`. So the branch is never
/// taken and the identity is *always* Terminal's, `./prd` included. The
/// "unbundled dev build notifies as Terminal" note this repo carried was
/// therefore wrong about the cause and about the scope: packaging (#15) would
/// not have fixed it.
///
/// **That is a dropped notification, not a cosmetic attribution bug.** macOS
/// authorises delivery against the *posting* bundle, so the banner inherits
/// whatever Terminal.app was granted — and on a machine whose operator uses a
/// different terminal, Terminal.app has been granted nothing and never appears
/// in Notification settings to grant. Measured 2026-08-13 on this machine, same
/// title and body, same bundle, one process each: posted as
/// `app.solador.desktop` the banner renders in full; posted as
/// `com.apple.Terminal` **it does not appear at all**. It also means the
/// operator's own per-app "Solador" notification settings never governed the
/// app, because the app never posted under that identity.
///
/// The fix is one call, and it works *with* the library rather than around it:
/// `set_application` is `call_once`, so the **first** caller wins and every
/// later one gets `AlreadySet` — which the plugin discards with `let _ =`.
/// Claiming ours here makes the plugin's Terminal call a no-op, with nothing
/// patched or vendored.
///
/// Ordering is guaranteed, not hoped for: `deliver_banners` drops every notice
/// until `app.handle` is set, and this runs in the same `setup` hook
/// immediately before that. No banner can be delivered ahead of it.
///
/// The identifier is read from the Tauri config rather than written out, so it
/// cannot drift from `tauri.conf.json`.
///
/// > Enabling `custom-protocol` would also flip `is_dev()`, but that feature
/// > additionally switches asset loading to the embedded-protocol path this
/// > app does not use (`frontendDist` points at a static directory). This is
/// > the surgical half.
///
/// **A failed claim is not a neutral outcome, which is why it is logged.**
/// `call_once` fires whether or not the underlying `setApplication` succeeded,
/// so an unresolvable identifier consumes the `Once` *and* leaves the library
/// on its own fallback — which `mac-notification-sys` spells, in the error
/// text for that very case, as `com.apple.Terminal`. Failing here therefore
/// reproduces exactly the bug this function exists to remove, silently. The
/// identifier resolves via LaunchServices, so the case to watch is a build
/// whose `.app` wrapper was never created (`scripts/run.sh` and
/// `scripts/build.sh` both build one on macOS).
#[cfg(target_os = "macos")]
fn claim_notification_identity(identifier: &str) {
    match mac_notification_sys::set_application(identifier) {
        Ok(()) => {}
        // Logged rather than surfaced, and never fatal: a cockpit panel is the
        // wrong place to report this, and the app is fully usable without
        // banners. It is logged at all because a silent failure here is
        // indistinguishable from "no notifications happened to fire".
        Err(e) => eprintln!("could not claim the notification identity {identifier}: {e}"),
    }
}

/// The original's `content.sound = .default`, spelled the way `notify-rust` wants it.
///
/// macOS-only on purpose. The plugin's `sound()` is a platform-specific
/// *resource name*, not a portable "make a noise" flag, and there is no
/// Windows spelling of "the default one" to pair with this. A name the
/// platform does not know is a name it ignores, so the honest port is to name
/// the sound where the name means something and stay silent where it does not.
#[cfg(target_os = "macos")]
const NOTIFICATION_SOUND: Option<&str> = Some("NSUserNotificationDefaultSoundName");
#[cfg(not(target_os = "macos"))]
const NOTIFICATION_SOUND: Option<&str> = None;

/// Show a pass's banners.
///
/// The only impure half of either notifier — the watches decided *whether* each
/// of these exists, and this decides nothing. `what` names them for the one log
/// line that can fire, so a dropped banner says which kind it was.
///
/// Delivery goes through `tauri-plugin-notification`'s **Rust** API, which is
/// why the ACL grants that plugin nothing at all: the webview is never in the
/// path. A notice arriving before `tauri::Builder::run` has handed us a handle
/// is dropped rather than queued — the poll loops are spawned first, so that
/// window exists, but the pass that opens it is a seeding pass, which by
/// construction produces no notices.
fn deliver_banners(app: &App, what: &str, banners: &[(&str, &str)]) {
    if banners.is_empty() {
        return;
    }
    let Some(handle) = app.handle.get() else {
        eprintln!(
            "dropping {} {what} notification(s): the app is not up yet",
            banners.len()
        );
        return;
    };
    for (title, body) in banners {
        let mut builder = handle.notification().builder().title(*title).body(*body);
        if let Some(sound) = NOTIFICATION_SOUND {
            builder = builder.sound(sound);
        }
        // Logged, not surfaced: this is the same silent no-op the original takes when
        // the user has denied notification permission, and a cockpit panel is
        // the wrong place to report that the OS declined a banner.
        if let Err(e) = builder.show() {
            eprintln!("could not show a {what} notification: {e}");
        }
    }
}

fn deliver_approval_notices(app: &App, notices: &[github::notify::ApprovalNotice]) {
    let banners: Vec<(&str, &str)> = notices
        .iter()
        .map(|n| (n.title.as_str(), n.body.as_str()))
        .collect();
    deliver_banners(app, "needs-approval", &banners);
}

fn deliver_status_notices(app: &App, notices: &[services::StatusNotice]) {
    let banners: Vec<(&str, &str)> = notices
        .iter()
        .map(|n| (n.title.as_str(), n.body.as_str()))
        .collect();
    deliver_banners(app, "service-status", &banners);
}

// MARK: - Updates (#308)

/// Ask the feed whether there is a newer Solador, and record the answer.
///
/// Runs once from the `setup` hook and again whenever the operator presses
/// **Check for updates**. There is no loop: the Settings surface promises a
/// check at launch and nothing else, and a cockpit that reaches a release
/// server on a cadence all day would be a different promise.
///
/// **Every outcome is recorded as itself.** `Ok(None)` is up to date, `Err` is
/// a failed check, and the two are separate states all the way to the screen
/// (`viewmodel::update`) — a check that could not run must never paint as one
/// that ran and found nothing, which is the update-shaped version of an
/// unmeasured metric rendering as zero.
///
/// **And some builds are not asked at all.** The first thing this does is put a
/// question to the *build* rather than to the feed (#353): a `./dev` cockpit has
/// no installed release for a `.app.tar.gz` to be unpacked over, so it gets no
/// verdict about being behind one. Returning here rather than filtering the
/// answer afterwards is what makes that concrete — a development build sends no
/// request to the release server whatsoever.
async fn run_update_check(app: Arc<App>) {
    use tauri_plugin_updater::UpdaterExt as _;

    if let Some(why) = update::not_updatable(settings::VERSION) {
        // Logged like the other two non-trivial outcomes below, and for a
        // sharper reason: "no banner appeared" is also what a check that never
        // ran looks like. This line is the difference, and it is what the
        // manual smoke checklist reads.
        eprintln!("update: not checked ({why:?})");
        app.update
            .lock()
            .expect("update state poisoned")
            .not_updatable(why);
        return;
    }

    let Some(handle) = app.handle.get().cloned() else {
        // Only reachable if this is ever called before `setup`. Recorded as a
        // failure rather than silently skipped: "we did not look" is not "there
        // is nothing there".
        app.update
            .lock()
            .expect("update state poisoned")
            .check_failed(update::NO_HANDLE.to_string());
        return;
    };

    app.update.lock().expect("update state poisoned").checking();

    let outcome = match handle.updater() {
        Ok(updater) => updater.check().await,
        Err(e) => Err(e),
    };

    // Decided under the lock, delivered outside it — the same shape every other
    // notifier in this file takes.
    let notice = {
        let mut state = app.update.lock().expect("update state poisoned");
        match outcome {
            Ok(Some(found)) => {
                eprintln!("update: {} is available", found.version);
                state.found(found.version, found.body);
                state.notice()
            }
            Ok(None) => {
                state.up_to_date();
                None
            }
            Err(e) => {
                // The plugin's own wording. It names the transport failure
                // ("Network Error", a status code, a malformed manifest), which
                // is more use to an operator than anything this layer could
                // invent on top of it.
                eprintln!("update: the check failed: {e}");
                state.check_failed(e.to_string());
                None
            }
        }
    };

    if let Some((title, body)) = notice {
        deliver_banners(&app, "update-available", &[(&title, &body)]);
    }
}

/// Download and apply the offered update, on the operator's say-so.
///
/// The offer is re-fetched rather than held from the check, and that is
/// deliberate: keeping the plugin's `Update` in [`App`] would put a live HTTP
/// client and an `AppHandle` inside the state every test constructs, and the
/// second request costs one round trip against a feed we are about to download
/// ~30 MB from. If the feed has moved on in between, this installs what is
/// actually offered now and says so.
///
/// **Nothing installs itself, and what the click does depends on the platform
/// (#705).** On macOS the bundle on disk is replaced and the running process
/// keeps running the old one until the operator opens the app again. On Windows
/// the plugin runs the installer (`passive`, with restart after install) and then
/// calls `std::process::exit(0)` *inside* `download_and_install`: the call never
/// returns, Solador closes, and the installer reopens it on the new version. The
/// words for both come from `viewmodel::update` and say so before the click; the
/// click is still the operator's, so a cockpit living full-screen on a second
/// monitor never closes itself unasked.
///
/// `process::exit` runs no destructors and no `RunEvent::Exit`, so anything a
/// normal quit persists has to be persisted first. The audit (#705): the store,
/// credentials and every other piece of state are written when they change, with
/// no `Drop` or exit hook behind them, and the one thing written only at exit is
/// the window's size and position, which `tauri-plugin-window-state` saves on
/// `RunEvent::Exit`. [`update::before_exit`] saves that, via the plugin's
/// `on_before_exit` hook. That hook deliberately skips the plugin's default
/// `cleanup_before_exit`: it runs before the installer launch, and a failed
/// launch returns `Err` without exiting, which must leave the window visible to
/// show the failure text.
async fn run_update_install(app: Arc<App>) {
    use tauri_plugin_updater::UpdaterExt as _;

    let Some(handle) = app.handle.get().cloned() else {
        app.update
            .lock()
            .expect("update state poisoned")
            .install_failed(update::NO_HANDLE.to_string());
        return;
    };

    let builder = handle.updater_builder();
    #[cfg(windows)]
    let builder = builder.on_before_exit({
        let handle = handle.clone();
        move || update::before_exit(&handle)
    });
    let outcome = match builder.build() {
        Ok(updater) => updater.check().await,
        Err(e) => Err(e),
    };

    let found = match outcome {
        Ok(Some(found)) => found,
        Ok(None) => {
            // Refused rather than reported as success: there is nothing to
            // install, and "installed" would be a claim about a file that was
            // never written. The offer ends with it (#909); an `Err` below does
            // not, because a transient failure is not an answer.
            app.update
                .lock()
                .expect("update state poisoned")
                .offer_withdrawn("the update is no longer offered".to_string());
            return;
        }
        Err(e) => {
            app.update
                .lock()
                .expect("update state poisoned")
                .install_failed(e.to_string());
            return;
        }
    };

    let version = found.version.clone();
    eprintln!("update: installing {version}");
    // The two callbacks are progress hooks. Left empty on purpose: the
    // frontend polls `update_status`, and a byte counter written from this
    // task would be state nothing renders.
    match found.download_and_install(|_, _| {}, || {}).await {
        // Not reached on Windows: the plugin exits the process once the
        // installer is launched, which is the point of `update::before_exit`.
        Ok(()) => {
            eprintln!("update: {version} installed; it applies on the next launch");
            app.update
                .lock()
                .expect("update state poisoned")
                .installed();
        }
        Err(e) => {
            eprintln!("update: installing {version} failed: {e}");
            app.update
                .lock()
                .expect("update state poisoned")
                .install_failed(e.to_string());
        }
    }
}

/// Guards the Updates surface's counterpart to [`FIRST_REQUEST`].
static FIRST_UPDATE_REQUEST: std::sync::Once = std::sync::Once::new();

/// The Updates group, polled by the About tab.
///
/// A command the frontend asks, not an event Rust pushes: there is not one
/// `emit` in this file, and an updater is no reason to introduce the first.
#[tauri::command]
fn update_status(state: tauri::State<'_, Arc<App>>) -> Value {
    let payload = {
        let updates = state.update.lock().expect("update state poisoned");
        update::view(&updates, settings::VERSION)
    };
    FIRST_UPDATE_REQUEST.call_once(|| {
        eprintln!(
            "update_status: first frontend request ({})",
            payload["status"]["text"].as_str().unwrap_or_default()
        );
    });
    payload
}

/// Re-run the check now.
///
/// Answers with the state as it stands the instant the check *starts*, which is
/// "Checking for updates…". The result lands in `App::update` when the request
/// completes and the frontend's next poll picks it up — there is nothing to
/// await here, and blocking the IPC call on a release server would freeze the
/// Settings window for as long as it took to time out.
#[tauri::command]
fn update_check(state: tauri::State<'_, Arc<App>>) -> Value {
    let app = Arc::clone(&state);
    // Here, not only inside the spawned task: this answer is what repaints the
    // group, and a scheduled-but-not-yet-started check would otherwise answer
    // with the previous verdict — a press that visibly does nothing.
    app.update.lock().expect("update state poisoned").checking();
    app.runtime.spawn(run_update_check(Arc::clone(&app)));
    let updates = app.update.lock().expect("update state poisoned");
    update::view(&updates, settings::VERSION)
}

/// Install the offered update, on an operator's click.
///
/// The guard is `can_install`, checked here rather than trusted from the
/// frontend: a button the payload said not to draw is still a command the
/// webview can invoke, and two clicks landing together must not start two
/// downloads over the same bundle.
#[tauri::command]
fn update_install(state: tauri::State<'_, Arc<App>>) -> Value {
    let app = Arc::clone(&state);
    {
        let mut updates = app.update.lock().expect("update state poisoned");
        if !updates.can_install() {
            return update::view(&updates, settings::VERSION);
        }
        updates.installing();
    }
    app.runtime.spawn(run_update_install(Arc::clone(&app)));
    let updates = app.update.lock().expect("update state poisoned");
    update::view(&updates, settings::VERSION)
}

/// Open one of the About tab's links in the default browser (#870).
///
/// The webview sends an **index**, never a URL: `settings::open_about_link`
/// resolves it against the list `about_tab` renders, and an index outside it
/// opens nothing. The opener is called from Rust, so the ACL is not involved and
/// `capabilities/default.json` stays as it was.
#[tauri::command]
fn open_about_link(app: tauri::AppHandle, index: usize) -> Result<(), String> {
    settings::open_about_link(index, |url| {
        app.opener().open_url(url, None::<&str>).is_ok()
    })
}

/// The GitHub panels' poll loop, on [`PanelInterval::GitHub`].
///
/// The interval is re-read after every pass rather than baked into a
/// `tokio::time::interval`, and the sleep is interruptible — together that is
/// what makes a Settings change apply *now* rather than up to five minutes
/// later, which is the periodic-service equivalent of [`reload_hosts`].
async fn github_loop(app: Arc<App>) {
    loop {
        poll_github(&app).await;
        let secs = panel_interval(&app.store, PanelInterval::GitHub);
        tokio::select! {
            () = tokio::time::sleep(secs) => {}
            // `notify_one`, not `notify_waiters`: a wake that lands while a
            // pass is still running stores a permit and fires the moment this
            // sleep begins, instead of being dropped for having no listener.
            () = app.github_wake.notified() => {}
        }
    }
}

/// Cuts the GitHub loop's sleep short after an edit that changes what it should
/// fetch, or how often.
fn wake_github(app: &App) {
    app.github_wake.notify_one();
}

/// The Services pass's loop, on [`PanelInterval::Services`] (#615).
///
/// It runs whether or not a GitHub token exists: that was the whole reason the
/// pass sat above the token gate in [`poll_github`], and a loop of its own
/// keeps it true by construction instead of by the order of two statements.
/// Re-reads its cadence after every pass, like every loop here.
async fn services_loop(app: Arc<App>) {
    loop {
        sync_app_cadences(&app);
        poll_service_status(&app).await;
        let secs = panel_interval(&app.store, PanelInterval::Services);
        tokio::select! {
            () = tokio::time::sleep(secs) => {}
            // `notify_one`, for the reason `github_loop` states.
            () = app.services_wake.notified() => {}
        }
    }
}

/// Cuts the Services loop's sleep short after an edit to the watched set or to
/// the cadence.
fn wake_services(app: &App) {
    app.services_wake.notify_one();
}

/// Guards the Repos panel's counterpart to [`FIRST_REQUEST`].
static FIRST_REPOS_REQUEST: std::sync::Once = std::sync::Once::new();

#[tauri::command]
fn repos(tile: Option<String>, state: tauri::State<'_, Arc<App>>) -> Result<Value, String> {
    scope_to_tile(&state, "ghWorkflows", tile.as_deref(), || {
        repos_unscoped(&state)
    })
}

/// [`repos`] without a tile: the whole source, as the dashboard reads it.
fn repos_unscoped(state: &App) -> Value {
    let payload = {
        let panel = state.github.lock().expect("github state poisoned");
        github::repos_view(&panel, github::now_utc())
    };
    // The same terminal-side signal `cockpit`, `settings_view` and
    // `containers` print, for the same reason: the IPC boundary has no
    // automated coverage (#123), and every way it breaks from outside Rust
    // looks identical from in here — this function never runs.
    FIRST_REPOS_REQUEST.call_once(|| {
        let rows = payload["rows"].as_array().map_or(0, Vec::len);
        eprintln!("repos: first frontend request ({rows} repo row(s))");
    });
    payload
}

/// Guards the Runners panel's counterpart to [`FIRST_REQUEST`].
static FIRST_RUNNERS_REQUEST: std::sync::Once = std::sync::Once::new();

#[tauri::command]
fn runners(tile: Option<String>, state: tauri::State<'_, Arc<App>>) -> Result<Value, String> {
    scope_to_tile(&state, "ghRunners", tile.as_deref(), || {
        runners_unscoped(&state)
    })
}

/// [`runners`] without a tile: the whole source, as the dashboard reads it.
fn runners_unscoped(state: &App) -> Value {
    // Copied out and released before the GitHub state's lock: the two are
    // never held together, so this adds no lock ordering. Read on every
    // request, so a Settings edit regroups the next frame without a poll.
    let group_labels = state
        .store
        .lock()
        .expect("store poisoned")
        .runner_group_labels()
        .to_vec();
    let payload = {
        let panel = state.github.lock().expect("github state poisoned");
        github::runners_view(&panel, &group_labels, panel::now_unix())
    };
    FIRST_RUNNERS_REQUEST.call_once(|| {
        let rows = payload["rows"].as_array().map_or(0, Vec::len);
        eprintln!("runners: first frontend request ({rows} runner row(s))");
    });
    payload
}

/// The right-click "Forget" on a remembered-absent runner: drop the name from
/// the persisted roster and from the panel immediately, instead of waiting out
/// the roster's 24h age-out. The escape hatch for a deliberately
/// decommissioned runner — a downsized fleet is not an outage, and a red
/// "missing" row for a machine culled on purpose is a false alarm.
///
/// One accepted race: a poll pass reads the roster at its start and persists
/// its own copy at the end, so a pass in flight across this call can write the
/// name back with its old clock. The window is one fetch; a second Forget wins
/// it, and the 24h age-out mops up regardless.
#[tauri::command]
fn runners_forget(org: String, name: String, state: tauri::State<'_, Arc<App>>) {
    // Org-qualified end to end: a name two orgs share must only be forgotten
    // where the operator clicked, so the row payload carries its org and both
    // halves below filter on it.
    //
    // Store lock released before the panel lock is taken — the two are never
    // held together anywhere (`App::github`'s doc), and this must not become
    // the first place they are.
    {
        let mut store = state.store.lock().expect("store poisoned");
        let kept = github::forget_runner_record(store.runner_roster(), &org, &name);
        if store.set_runner_roster_for_org(&org, kept) {
            if let Err(e) = store.save() {
                eprintln!("could not persist the runner roster after a forget: {e}");
            }
        }
    }
    state
        .github
        .lock()
        .expect("github state poisoned")
        .forget_absent(&org, &name);
}

/// Which credentials currently hold a value -- the "stored" badges, and whether
/// each source's key is there. An unreadable keychain must not take the Settings
/// window down with it, so no read here can fail the call. What a failed read
/// *becomes* depends on what the key decides:
///
/// - A key that decides whether a source's row exists keeps the failure as
///   [`settings::StoredKey::Unread`]: the Neon, Sentry, Vercel, Anthropic Admin
///   and OpenAI Admin keys, and the OpenClaw bearer token (which alone keeps
///   its row when no gateway URL is saved).
/// - An account's token does not decide whether its row exists, but it keeps
///   `Unread` too, so the account's steps, row and card never read a silent
///   store as "no token" (one read, `account_keys`, answers all three).
/// - The host tokens are read once each (#819). The Hosts badge still reads a
///   failure as "not stored", but an unreadable one is recorded in
///   `hosts_unread`: the Sources row status then reads `Not read`, and the
///   Remove confirm says "any token it has" (`settings_remove_host` deletes the
///   token regardless).
fn stored_secrets(
    credentials: &dyn CredentialStore,
    hosts: &[Host],
    accounts: &[VendorAccount],
) -> StoredSecrets {
    // Three states: these decide whether a source exists, so a failed read
    // must stay `Unread` and never pass for an empty store.
    let stored_key = |key: SecretKey| match read_credential(credentials, key) {
        Credential::Present(_) => settings::StoredKey::Stored,
        Credential::Absent => settings::StoredKey::Absent,
        Credential::Unreadable => settings::StoredKey::Unread,
    };
    // One read per host, sorted into `hosts` and `hosts_unread` below, so the
    // two sets are disjoint by construction and a silent store is asked once.
    let host_tokens: Vec<(Uuid, Credential)> = hosts
        .iter()
        .map(|host| {
            (
                host.id,
                read_credential(credentials, SecretKey::HostToken(host.id)),
            )
        })
        .collect();
    StoredSecrets {
        neon: stored_key(SecretKey::NeonApiKey),
        sentry: stored_key(SecretKey::SentryUsageToken),
        vercel: stored_key(SecretKey::VercelApiToken),
        actions_billing: stored_key(SecretKey::ActionsBillingToken),
        anthropic_admin: stored_key(SecretKey::AnthropicAdminKey),
        openai_admin: stored_key(SecretKey::OpenAiAdminKey),
        copilot_personal: stored_key(SecretKey::CopilotPersonalToken),
        openclaw: stored_key(SecretKey::OpenClawBearerToken),
        hosts: host_tokens
            .iter()
            .filter(|(_, token)| matches!(token, Credential::Present(_)))
            .map(|(id, _)| *id)
            .collect(),
        hosts_unread: host_tokens
            .iter()
            .filter(|(_, token)| matches!(token, Credential::Unreadable))
            .map(|(id, _)| *id)
            .collect(),
        // Through `account_secret_key`, so the read follows the item the
        // account actually names -- the migrated account still points at the v1
        // `github_access_token` item. Three states: the account's steps must
        // not turn a store that would not answer into "no token stored", which
        // would demand a new token to rename the account. An item name this
        // build cannot resolve stays `Absent`, so the repair path still asks
        // for a token (the Repos panel reports that distinct finding).
        account_keys: accounts
            .iter()
            .map(|account| {
                let key =
                    account_secret_key(account).map_or(settings::StoredKey::Absent, stored_key);
                (account.id, key)
            })
            .collect(),
    }
}

/// The hosts whose published error is "the certificate changed" (#448): the
/// live half of what the host row needs to offer **Re-pair**.
fn certificate_changed_hosts(app: &App) -> Vec<Uuid> {
    let hosts = app.hosts.lock().expect("poll set poisoned");
    hosts
        .iter()
        .filter(|polled| {
            let state = polled.state.lock().expect("host state poisoned");
            state.error.is_some()
                && state.error_kind == Some(viewmodel::card::ERROR_KIND_CERTIFICATE_CHANGED)
        })
        .map(|polled| polled.key.id)
        .collect()
}

/// The hosts whose published error is "plain HTTP refused" (#449 part 3): an
/// unpaired host at an address that is neither loopback nor Tailscale. The
/// live half of what the host row needs to say why it is not being polled.
fn plain_refused_hosts(app: &App) -> Vec<Uuid> {
    let hosts = app.hosts.lock().expect("poll set poisoned");
    hosts
        .iter()
        .filter(|polled| {
            let state = polled.state.lock().expect("host state poisoned");
            state.error.is_some()
                && state.error_kind == Some(viewmodel::card::ERROR_KIND_PLAIN_HTTP_REFUSED)
        })
        .map(|polled| polled.key.id)
        .collect()
}

/// What each polled host last reported as its agent version (#489), for the
/// hosts that have reported one. A host missing from this list has told us
/// nothing — its row says so — and is never given a default.
fn agent_versions(app: &App) -> Vec<(Uuid, String)> {
    let hosts = app.hosts.lock().expect("poll set poisoned");
    hosts
        .iter()
        .filter_map(|polled| {
            let state = polled.state.lock().expect("host state poisoned");
            state.version.clone().map(|v| (polled.key.id, v))
        })
        .collect()
}

/// Fails a test loudly where the code would deadlock (#630): these entry
/// points lock the store, so calling one while the calling thread still holds
/// the store's guard hangs forever. `try_lock` cannot tell "this thread holds
/// it" from "another thread does", so this is test-only, where no poll loop
/// runs against the `App`; in a running app a `WouldBlock` is routine.
///
/// Not covered: `cockpit`, `dashboard_view` and the `#[tauri::command]`
/// wrappers that end in `Ok(dashboard_view(width, state))`, because they take
/// `tauri::State`, which unit tests cannot build. Covering the running app
/// would need a store wrapper that records the holder's `ThreadId`; a
/// `debug_assertions` check would fire spuriously, because the poll loops hold
/// the store briefly all the time.
#[cfg(test)]
fn assert_store_not_held(store: &Mutex<Store>) {
    assert!(
        !matches!(store.try_lock(), Err(std::sync::TryLockError::WouldBlock)),
        "store lock re-entered: the store was already held when a store-locking entry point ran"
    );
}

#[cfg(not(test))]
fn assert_store_not_held(_store: &Mutex<Store>) {}

/// The Settings payload for the app's current state.
fn settings_payload(app: &App) -> Value {
    assert_store_not_held(&app.store);
    // Read before the store's lock is taken, and never while it is held: the
    // OpenClaw session loop takes them in the same order, so there is one
    // ordering between the two and no way to invert it here.
    let facts = openclaw_settings_facts(app);
    // Also before the store's lock, and for the same reason: two locks taken in
    // one order, everywhere.
    let updates = {
        let state = app.update.lock().expect("update state poisoned");
        update::view(&state, settings::VERSION)
    };
    // The poll set's lock, taken and released before the store's: the same
    // one-at-a-time order every other reader of both uses.
    let certificate_changed = certificate_changed_hosts(app);
    let plain_refused = plain_refused_hosts(app);
    let versions = agent_versions(app);
    // Each part's last read: four locks, one at a time and each released before
    // the next, and all of them before the store's, like the reads above.
    let part_reads = part_reads(app);
    let agent_release = app
        .agent_release
        .lock()
        .expect("agent release poisoned")
        .clone();
    // The credential store is read with no lock held, and the answer is also
    // what the overview's setup chip counts from (#871).
    let stored = refresh_stored_secrets(app);
    let store = app.store.lock().expect("store poisoned");
    let tiles = overview_tiles(&store);
    settings::view(
        settings::StoreSections {
            agent_versions: &versions,
            agent_release: &agent_release,
            settings: store.settings(),
            hosts: store.hosts(),
            repos: store.repos(),
            vendors: store.status_vendors(),
            accounts: store.accounts(),
            tiles: &tiles,
            certificate_changed: &certificate_changed,
            plain_refused: &plain_refused,
            part_reads: &part_reads,
        },
        &stored,
        &facts,
        crash_facts(app),
        updates,
    )
}

/// The overview's tiles as Settings knows them.
fn overview_tiles(store: &Store) -> Vec<settings::OverviewTile> {
    store
        .dashboard()
        .cloned()
        .unwrap_or_else(dashboard::default_layout)
        .tiles
        .into_iter()
        .map(|tile| settings::OverviewTile {
            id: tile.id,
            title: tile.title,
            source: tile.source,
            hidden: tile.hidden,
        })
        .collect()
}

/// Reads the credential store and keeps the answer as the snapshot the overview
/// counts setup from (#871). The hosts and accounts are copied out under the
/// store's lock and the lock is released before the credential store is asked,
/// and the snapshot's own lock is taken last and alone, so no order is added
/// to the one [`settings_payload`] documents.
fn refresh_stored_secrets(app: &App) -> settings::StoredSecrets {
    assert_store_not_held(&app.store);
    let (hosts, accounts) = {
        let store = app.store.lock().expect("store poisoned");
        (store.hosts().to_vec(), store.accounts().to_vec())
    };
    let stored = stored_secrets(app.credentials.as_ref(), &hosts, &accounts);
    *app.stored_secrets.lock().expect("stored secrets poisoned") = Some(stored.clone());
    stored
}

/// The sources that need setup, for the overview's chip (#871): the Sources
/// page's own rows ([`settings::setup_rows`]) over the cached snapshot, the
/// store's settings and the live facts. `None` while the snapshot has not been
/// filled. **Reads no credential store**: not the snapshot's refresh, and not
/// [`openclaw_settings_facts`], whose device-key fallback does.
///
/// Locks are taken one at a time and released, the store's last, as
/// [`settings_payload`] does.
fn setup_rows(app: &App) -> Option<Vec<Value>> {
    let stored = app
        .stored_secrets
        .lock()
        .expect("stored secrets poisoned")
        .clone()?;
    let facts = app
        .openclaw
        .lock()
        .expect("openclaw state poisoned")
        .settings_facts();
    let certificate_changed = certificate_changed_hosts(app);
    let plain_refused = plain_refused_hosts(app);
    let versions = agent_versions(app);
    let agent_release = app
        .agent_release
        .lock()
        .expect("agent release poisoned")
        .clone();
    let store = app.store.lock().expect("store poisoned");
    let tiles = overview_tiles(&store);
    Some(settings::setup_rows(
        settings::StoreSections {
            agent_versions: &versions,
            agent_release: &agent_release,
            settings: store.settings(),
            hosts: store.hosts(),
            repos: store.repos(),
            vendors: store.status_vendors(),
            accounts: store.accounts(),
            tiles: &tiles,
            certificate_changed: &certificate_changed,
            plain_refused: &plain_refused,
            // Only a source's steps show a last read; a row's status never does.
            part_reads: &settings::PartReads::default(),
        },
        &stored,
        &facts,
    ))
}

/// What every part last read, from the states the polling loops already keep:
/// a recorded fact, never a new read, so opening Settings makes no request and
/// touches no other program's sign-in. The ages in the lines built from it are
/// measured at `now`, frozen for this payload.
///
/// The locks are taken one at a time, each dropped before the next, and never
/// while the store's is held (see [`settings_payload`]).
fn part_reads(app: &App) -> settings::PartReads {
    let mut reads = app.usage.lock().expect("usage state poisoned").part_reads();
    let crons = app.crons.lock().expect("crons state poisoned").last_read();
    let azure = app.azure.lock().expect("azure state poisoned").last_read();
    let billing = app
        .actions_billing
        .lock()
        .expect("actions billing state poisoned")
        .last_read();
    reads.extend(settings::panel_reads(crons, azure, billing));
    settings::PartReads {
        now: panel::now_unix(),
        reads,
    }
}

/// The live half of the crash-reporting section: the store holds the toggle,
/// and these three are what no file can know.
///
/// Kept out of `StoreSections` for the reason the OpenClaw facts are: none of
/// it is in a file. Whether this build carries a DSN is a property of how it
/// was compiled; the other two are properties of this session.
fn crash_facts(app: &App) -> settings::CrashFacts {
    settings::CrashFacts {
        build_has_dsn: crashreport::BUILD_DSN.is_some(),
        active: app.crash_reporting.is_active(),
        needs_restart: app.crash_reporting.needs_restart(),
    }
}

/// The live half of the OpenClaw tab.
///
/// Falls back to reading the stored device key when the session has not run yet
/// — a machine with no gateway URL configured never starts a session, and the
/// operator should still be able to see (and pre-approve) the fingerprint from
/// a previous install. `current_device_id` only *reads*: opening Settings must
/// not mint a key as a side effect.
fn openclaw_settings_facts(app: &App) -> openclaw::SettingsFacts {
    let mut facts = app
        .openclaw
        .lock()
        .expect("openclaw state poisoned")
        .settings_facts();
    if facts.device_id.is_none() {
        facts.device_id =
            openclaw::current_device_id(&openclaw::DeviceKeys(app.credentials.as_ref()));
    }
    facts
}

/// Every settings mutation answers in one shape: what happened, plus the whole
/// surface as it now stands.
///
/// One shape rather than per-command payloads so the frontend re-renders from
/// the store's actual state after every edit — it never patches its own copy,
/// so it cannot drift from what was persisted (or quietly show an edit that
/// failed to save).
fn settings_response(app: &App, status: Option<String>) -> Value {
    json!({ "status": status, "settings": settings_payload(app) })
}

/// Persists the store, turning a failure into the status line the original shows.
fn save_status(store: &Store, ok: impl Into<String>) -> Option<String> {
    match store.save() {
        Ok(()) => Some(ok.into()),
        Err(e) => Some(format!("Failed: {e}")),
    }
}

/// Guards the one-line "the frontend reached us" notice below.
static FIRST_REQUEST: std::sync::Once = std::sync::Once::new();

/// Cached readings only: editing or duplicating tiles never starts a poller.
#[tauri::command]
fn dashboard_view(width: f64, state: tauri::State<'_, Arc<App>>) -> Value {
    dashboard_view_in(width, &state)
}

/// [`dashboard_view`] over the app itself: every source whole, never scoped.
fn dashboard_view_in(width: f64, app: &App) -> Value {
    let layout = app
        .store
        .lock()
        .expect("store poisoned")
        .dashboard()
        .cloned()
        .unwrap_or_else(dashboard::default_layout);
    let mut hosts = cockpit_with(width, app, None);
    hosts["id"] = json!("hosts");
    machine_alerts::attach(
        &mut hosts,
        &app.store
            .lock()
            .expect("store poisoned")
            .settings()
            .machine_alerts,
    );
    let settings = app.store.lock().expect("store poisoned").settings().clone();
    let mut payloads = vec![
        hosts,
        repos_unscoped(app),
        runners_unscoped(app),
        containers_unscoped(app),
        services_unscoped(app),
        crons_unscoped(app),
        ai_usage_unscoped(app),
        usage_unscoped(app),
        azure_cost_unscoped(app),
        actions_billing_unscoped(app),
        openclaw_unscoped(app),
    ];
    cadence::attach(&mut payloads, &settings);
    // From the cached credential snapshot: this refresh reads no credential
    // store (#871).
    let setup = setup_rows(app);
    let mut view = dashboard::view_with_setup(&layout, &payloads, setup.as_deref());
    view["windowSize"] = crate::settings::window_size_readout(&settings);
    // The version an update is waiting for, or null: the gear marks itself
    // from this, in words Rust put in `labels.settingsUpdate`.
    view["updateAvailable"] = json!(app.update.lock().expect("update state poisoned").offer());
    view
}

fn persist_dashboard(
    store: &mut Store,
    mut layout: store::DashboardLayout,
    expected_revision: u64,
) -> Result<store::DashboardLayout, String> {
    dashboard::validate(&layout)?;
    let saved = store.dashboard().map_or(0, |current| current.tiles.len());
    dashboard::check_tile_count(saved, layout.tiles.len())?;
    let revision = store.dashboard().map_or(0, |current| current.revision);
    if revision != expected_revision {
        return Err("The dashboard changed while you were editing. Review the current layout and try again.".into());
    }
    layout.revision = revision
        .checked_add(1)
        .ok_or("The dashboard revision cannot be advanced.")?;
    store
        .save_dashboard(layout.clone())
        .map_err(|error| format!("Could not save the dashboard: {error}"))?;
    Ok(layout)
}

#[tauri::command]
fn dashboard_save(
    layout: Value,
    expected_revision: u64,
    width: f64,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    // Raw JSON, not `DashboardLayout`: the typed read clamps view settings, and an
    // edit over IPC is refused when out of range instead.
    let layout = dashboard::layout_from_ipc(layout)?;
    persist_dashboard(
        &mut state.store.lock().expect("store poisoned"),
        layout,
        expected_revision,
    )?;
    // Return the persisted view together: a slow pre-save poll cannot leave
    // freshly saved configuration paired with the previous tile bodies.
    Ok(dashboard_view(width, state))
}

#[tauri::command]
fn dashboard_preview(
    tile: store::DashboardTile,
    width: f64,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    dashboard::preview(&tile, &dashboard_view(width, state))
}

#[tauri::command]
fn cockpit(
    width: f64,
    tile: Option<String>,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    // The IPC boundary has no automated coverage (#123), and every failure
    // mode the manual smoke test in `app/README.md` looks for — a rejected
    // ACL, an unregistered command, a CSP break that stops `app.js` before it
    // ever calls `invoke` — has the identical shape from in here: this
    // function never runs. So one line on the first call is the whole
    // terminal-side signal, and it makes the procedure runnable on a machine
    // whose screen you cannot see. It says nothing about what the frontend
    // then *painted* — that is what the visual read is still for.
    FIRST_REQUEST.call_once(|| {
        let hosts = state.hosts.lock().expect("poll set poisoned").len();
        eprintln!("cockpit: first frontend request ({hosts} host(s), {width}pt)");
    });
    match tile.as_deref() {
        None => Ok(cockpit_with(width, &state, None)),
        Some(id) => cockpit_for_tile(width, &state, id),
    }
}

/// The Machines payload narrowed to tile `id`'s scope, or why it has none.
///
/// The cards are built once ([`cockpit_frame`]) and laid out twice: whole, to
/// read which card ids the scope keeps (a scope such as `attention` is decided
/// by fields the build and `apply_machine_preferences` set), then again over
/// only those cards. Layout is arithmetic over finished cards; the build is the
/// part that takes the locks (#641).
fn cockpit_for_tile(width: f64, app: &App, id: &str) -> Result<Value, String> {
    let tile = tile_from_store(app, id, "hosts")?;
    let frame = cockpit_frame(app);
    let look = HostLook::from(&tile);
    let payload = frame.payload(width, None, look);
    let empty = dashboard::scoped_empty(&tile, &payload).or_else(|| no_cards_sentence(&payload));
    let mut scoped = match kept_hosts(&tile, &payload) {
        Some(keep) => frame.payload(width, Some(&keep), look),
        None => payload,
    };
    tile_scope::stamp_empty(&mut scoped, empty);
    Ok(scoped)
}

/// The overview's sentence, when there is no card to fill a Full view with.
/// `scoped_empty` leaves a source's `message` to its panel body, and this panel's
/// body is its cards.
fn no_cards_sentence(payload: &Value) -> Option<String> {
    let no_cards = payload["hosts"].as_array().is_some_and(Vec::is_empty);
    no_cards
        .then(|| payload["empty"]["message"].as_str().map(str::to_owned))
        .flatten()
}

/// The card ids a Machines tile keeps, read from the payload `cockpit_with`
/// returns. That payload is already past `apply_machine_preferences`, and a
/// host's attention comes from the card fields that call sets, so a scope such
/// as `attention` keeps the cards the tile shows.
fn kept_hosts(tile: &store::DashboardTile, payload: &Value) -> Option<BTreeSet<String>> {
    dashboard::scoped_row_ids(tile, payload)
}

/// The tile a panel command was asked for, read from the stored dashboard the
/// way `dashboard_view` reads it. The store lock is released before returning.
fn tile_from_store(app: &App, id: &str, source: &str) -> Result<store::DashboardTile, String> {
    let layout = app
        .store
        .lock()
        .expect("store poisoned")
        .dashboard()
        .cloned()
        .unwrap_or_else(dashboard::default_layout);
    tile_scope::find_tile(&layout, id, source)
        .cloned()
        .map_err(str::to_owned)
}

/// The payload `build` makes, narrowed to `tile`'s scope, or refused when the
/// tile is gone, hidden or of another source. No tile means the whole payload.
///
/// The tile is checked first and `build` runs only for a tile that is kept, so
/// a refused request builds nothing and fires none of the panel's `FIRST_*`
/// notices (#641).
fn scope_to_tile(
    app: &App,
    source: &str,
    tile: Option<&str>,
    build: impl FnOnce() -> Value,
) -> Result<Value, String> {
    let Some(id) = tile else {
        return Ok(build());
    };
    let tile = tile_from_store(app, id, source)?;
    Ok(tile_scope::scope_payload(&tile, build()))
}

/// Everything one cockpit frame reads from the app, before any layout: the
/// rendered cards and the settings that arrange them. [`cockpit_frame`] builds
/// it once per poll; [`CockpitFrame::payload`] lays it out as often as asked.
struct CockpitFrame {
    cards: Vec<Value>,
    /// Counted before a scope drops any card: whether hosts are configured is a
    /// question about the store, never about which cards a tile kept.
    configured_remotes: usize,
    alerts: store::machine_alerts::MachineAlerts,
    hidden: volumes::Hidden,
}

impl CockpitFrame {
    /// Today's `cockpit` body. With `keep`, cards outside it are dropped before
    /// layout, so the columns, core ladders, volume slots and tab bar see only
    /// the kept ones. `None` keeps every card.
    ///
    /// **The tile picks the look.** A Machines tile's Full view is sized from
    /// the window and takes the tile's own core rows and overflow mode
    /// (`look`); the overview's rows and the boot read name no tile and take
    /// `HostLook::default()`. Hand-edited stores are laundered on read
    /// (`DashboardTile`'s clamps), not here.
    fn payload(&self, width: f64, keep: Option<&BTreeSet<String>>, look: HostLook) -> Value {
        let cards = self
            .cards
            .iter()
            .filter(|card| {
                keep.is_none_or(|keep| keep.contains(card["id"].as_str().unwrap_or_default()))
            })
            .cloned()
            .collect();
        let mut payload = cockpit_payload(CockpitInput {
            cards,
            remote_count: self.configured_remotes,
            available: width,
            look,
        });
        apply_machine_preferences(&mut payload, &self.hidden, &self.alerts);
        payload
    }
}

/// Builds the cards and reads the settings for one cockpit frame.
fn cockpit_frame(state: &App) -> CockpitFrame {
    // Cloned out from under the poll-set lock, which is then released: the
    // per-host locks below are the only ones held while cards are built, so a
    // settings edit landing mid-render waits on nothing.
    let hosts: Vec<Arc<Mutex<HostState>>> = state
        .hosts
        .lock()
        .expect("poll set poisoned")
        .iter()
        .map(|polled| Arc::clone(&polled.state))
        .collect();
    // Re-read every frame rather than captured at startup, for the same reason
    // the GitHub loop re-reads its token: that is what makes a Settings edit
    // apply without a relaunch. The store lock is taken after the poll set's is
    // released, matching `poll_containers`'s sequence, and is held for one read.
    let (alerts, hidden, local_on) = {
        let store = state.store.lock().expect("store poisoned");
        (
            store.settings().machine_alerts.clone(),
            volumes::Hidden::from_store(&store),
            store.settings().local_monitoring_enabled,
        )
    };
    let local = local_on.then(|| state.local.lock().expect("local state poisoned").card());
    CockpitFrame {
        cards: cockpit_cards(local, &hosts),
        configured_remotes: hosts.len(),
        alerts,
        hidden,
    }
}

/// [`CockpitFrame::payload`] over a fresh [`cockpit_frame`].
fn cockpit_with(width: f64, state: &App, keep: Option<&BTreeSet<String>>) -> Value {
    cockpit_frame(state).payload(width, keep, HostLook::default())
}

/// The operator's per-machine choices, applied to the cockpit payload before
/// the Hosts panel or the dashboard reads a card. One function rather than two
/// calls in `cockpit`, so the test below exercises exactly what ships: drop it,
/// and a full disk the operator hid would colour the strip and raise attention
/// again.
fn apply_machine_preferences(
    payload: &mut Value,
    hidden: &volumes::Hidden,
    alerts: &store::machine_alerts::MachineAlerts,
) {
    hide_volumes(payload, hidden);
    machine_alerts::apply(payload, alerts);
}

// MARK: the Usage + Azure Cost panels
//
// Two loops rather than one because they share nothing: different credentials,
// different sources, and cadences an order of magnitude apart (an hourly-by-default API
// read vs a daily blob export). Both follow `github_loop`'s shape — poll,
// re-read the interval, sleep interruptibly — so a Settings edit applies now
// rather than on the far side of a cadence that can be four hours long.

/// One walk of Claude Code's logs for the AI Usage panel's token rollups.
///
/// Stamped when the walk returns, not before it starts, like every provider
/// below: a reading is as old as the moment it was taken.
async fn poll_claude_rollups(app: &Arc<App>) {
    rollups_pass(app, read_claude_usage).await;
}

/// [`poll_claude_rollups`] over any walk, so a test can prove off never walks.
async fn rollups_pass<W>(app: &Arc<App>, walk: W)
where
    W: FnOnce() -> (Option<usage::UsageSummary>, Option<String>) + Send + 'static,
{
    let enabled = app
        .store
        .lock()
        .expect("store poisoned")
        .settings()
        .claude_local_logs_enabled;
    if !enabled {
        app.usage
            .lock()
            .expect("usage state poisoned")
            .clear_claude();
        return;
    }
    // Blocking: this walks a directory tree that can hold ~1600 files.
    let claude = tokio::task::spawn_blocking(walk)
        .await
        .map_err(|e| eprintln!("Claude usage walk failed: {e}"))
        .ok();
    if let Some((summary, error)) = claude {
        app.usage
            .lock()
            .expect("usage state poisoned")
            .apply_claude(summary, panel::now_unix(), error);
    }
}

/// Where a vendor's API spend sits in [`UsageState`].
type SpendState = fn(&mut UsageState) -> &mut usage::ProviderState<::usage::ApiSpendSummary>;

/// One vendor's API spend, on the terms of the metered providers below: "no
/// key" hides the row, and a keychain that will not answer must not.
///
/// `request` turns the key into the read. The Admin key lives for this call:
/// it goes from the credential store to the request and is dropped.
async fn poll_api_spend<R, F>(app: &Arc<App>, key: SecretKey, state: SpendState, request: R)
where
    R: FnOnce(String) -> Option<F>,
    F: std::future::Future<Output = Result<::usage::ApiSpendSummary, ::usage::ApiSpendError>>,
{
    let usage = || app.usage.lock().expect("usage state poisoned");
    match read_credential(&*app.credentials, key) {
        Credential::Absent => state(&mut usage()).unconfigure(),
        Credential::Unreadable => {
            state(&mut usage()).unreadable(CREDENTIAL_UNREADABLE_MESSAGE.to_owned());
        }
        Credential::Present(secret) => {
            let Some(read) = request(secret) else {
                return;
            };
            state(&mut usage()).begin();
            let result = read.await;
            // Both readers are unproven against a live key, and the panel's
            // sentence is the stock one. Before the lock: `eprintln!` panics on
            // a closed stderr.
            if let Err(e) = &result {
                eprintln!("API spend: {e}");
            }
            let mut panel_state = usage();
            match result {
                Ok(summary) => state(&mut panel_state).succeeded(
                    summary,
                    panel::now_unix(),
                    summary
                        .is_unmeasured()
                        .then(|| ::usage::api_spend::NO_SPEND_MESSAGE.to_owned()),
                ),
                Err(e) => state(&mut panel_state).failed(e.user_message()),
            }
        }
    }
}

/// One pass over the metered providers: Neon, Sentry, Vercel, API spend and
/// GitHub Copilot's two halves.
///
/// Each reading is stamped with `panel::now_unix()` as its own read completes.
/// There is deliberately no pass-start time in scope here: a stamp taken
/// before the other providers' requests ages the reading by their duration,
/// which is how Sentry's footer went stale between healthy polls (#635).
async fn poll_usage_providers(app: &Arc<App>) {
    // Re-read every pass rather than captured at startup: that is what makes a
    // Save or Clear in Settings apply without a relaunch.
    let (neon_key, sentry_token, vercel_token) = (
        read_credential(&*app.credentials, SecretKey::NeonApiKey),
        read_credential(&*app.credentials, SecretKey::SentryUsageToken),
        read_credential(&*app.credentials, SecretKey::VercelApiToken),
    );
    let (neon_org, sentry_slug, sentry_on, vercel_team) = {
        let store = app.store.lock().expect("store poisoned");
        (
            store.settings().neon_org_id.clone(),
            store.settings().sentry_org_slug.clone(),
            store.settings().sentry_usage_enabled,
            store.settings().vercel_team_id.clone(),
        )
    };

    // "No key" hides the section; "the keychain would not answer" must not,
    // because that would delete a live section — and its retained figure — for
    // a full hour with nothing on screen to say why.
    match neon_key {
        Credential::Absent => app
            .usage
            .lock()
            .expect("usage state poisoned")
            .neon_unconfigure(),
        Credential::Unreadable => {
            let mut state = app.usage.lock().expect("usage state poisoned");
            state
                .neon_mut()
                .unreadable(CREDENTIAL_UNREADABLE_MESSAGE.to_owned());
            state
                .neon_invoice_mut()
                .unreadable(CREDENTIAL_UNREADABLE_MESSAGE.to_owned());
        }
        Credential::Present(key) => {
            // `NeonClient::new` returns `None` only for a blank key, which
            // `Credential::Present` has already excluded.
            let Some(client) = usage::NeonClient::new(&key) else {
                return;
            };
            // Before the request, not after it: the section is what tells the
            // operator this provider exists, and learning that from a *failure*
            // made its first ever appearance a row of em dashes under an error.
            {
                let mut state = app.usage.lock().expect("usage state poisoned");
                state.neon_mut().begin();
                state.neon_invoice_mut().begin();
            }
            let result = client.month_to_date(&neon_org, github::now_utc()).await;
            {
                let mut state = app.usage.lock().expect("usage state poisoned");
                match result {
                    // A successful call that measured nothing keeps the `—` and
                    // explains itself: an empty org, the wrong org id, or a plan
                    // without consumption history.
                    Ok(summary) => state.neon_mut().succeeded(
                        summary,
                        panel::now_unix(),
                        summary
                            .is_unmeasured()
                            .then(|| usage::NEON_NO_CONSUMPTION_MESSAGE.to_owned()),
                    ),
                    Err(e) => state.neon_mut().failed(e.user_message()),
                }
            }

            // Best-effort: the endpoint is undocumented, so every failure is
            // degradation (footer + retained figure), never breakage — and it
            // must not disturb the consumption rows' state.
            let invoice_result = client.invoices(&neon_org).await;
            let mut state = app.usage.lock().expect("usage state poisoned");
            match invoice_result {
                Ok(summary) => state
                    .neon_invoice_mut()
                    .succeeded(summary, panel::now_unix(), None),
                Err(e) => state
                    .neon_invoice_mut()
                    .failed(format!("invoices: {}", e.user_message())),
            }
        }
    }

    // The token also feeds Sentry Crons, so a token with this part unticked is
    // "not set up" here, whatever the credential store says.
    match sentry_token {
        _ if !sentry_on => app
            .usage
            .lock()
            .expect("usage state poisoned")
            .sentry_mut()
            .unconfigure(),
        Credential::Absent => app
            .usage
            .lock()
            .expect("usage state poisoned")
            .sentry_mut()
            .unconfigure(),
        Credential::Unreadable => app
            .usage
            .lock()
            .expect("usage state poisoned")
            .sentry_mut()
            .unreadable(CREDENTIAL_UNREADABLE_MESSAGE.to_owned()),
        Credential::Present(token) => {
            let Some(client) = usage::SentryClient::new(&token) else {
                return;
            };
            // Before the request — see the Neon arm above.
            app.usage
                .lock()
                .expect("usage state poisoned")
                .sentry_mut()
                .begin();
            let result = client.accepted_errors(&sentry_slug).await;
            let mut state = app.usage.lock().expect("usage state poisoned");
            match result {
                Ok(summary) => state.sentry_mut().succeeded(
                    summary,
                    panel::now_unix(),
                    summary
                        .is_unmeasured()
                        .then(|| usage::SENTRY_NO_STATS_MESSAGE.to_owned()),
                ),
                Err(e) => state.sentry_mut().failed(e.user_message()),
            }
        }
    }

    // Vercel. Same shape as Sentry above — one endpoint, one summary — and the
    // same lock discipline: taken around `begin()`, dropped across the await,
    // retaken to record the answer.
    match vercel_token {
        Credential::Absent => app
            .usage
            .lock()
            .expect("usage state poisoned")
            .vercel_mut()
            .unconfigure(),
        Credential::Unreadable => app
            .usage
            .lock()
            .expect("usage state poisoned")
            .vercel_mut()
            .unreadable(CREDENTIAL_UNREADABLE_MESSAGE.to_owned()),
        Credential::Present(token) => {
            // A blank team id is legitimate — a personal account has no team,
            // and the client omits the parameter rather than sending it empty.
            let Some(client) = usage::VercelClient::new(&token, &vercel_team) else {
                return;
            };
            // Before the request — see the Neon arm above.
            app.usage
                .lock()
                .expect("usage state poisoned")
                .vercel_mut()
                .begin();
            let result = client.month_to_date(github::now_utc()).await;
            let mut state = app.usage.lock().expect("usage state poisoned");
            match result {
                Ok(summary) => {
                    let empty = summary.is_unmeasured();
                    state.vercel_mut().succeeded(
                        summary,
                        panel::now_unix(),
                        empty.then(|| usage::VERCEL_NO_SPEND_MESSAGE.to_owned()),
                    );
                }
                Err(e) => state.vercel_mut().failed(e.user_message()),
            }
        }
    }

    poll_api_spend(
        app,
        SecretKey::AnthropicAdminKey,
        UsageState::anthropic_api_mut,
        |key| {
            usage::AnthropicCostClient::new(&key)
                .map(|client| async move { client.month_to_date(github::now_utc()).await })
        },
    )
    .await;
    poll_api_spend(
        app,
        SecretKey::OpenAiAdminKey,
        UsageState::openai_api_mut,
        |key| {
            usage::OpenAiCostClient::new(&key)
                .map(|client| async move { client.month_to_date(github::now_utc()).await })
        },
    )
    .await;
    poll_copilot_org(app).await;
    poll_copilot_personal(app).await;
}

/// The message on the organization half's row when Actions billing, whose token
/// and organization it reads, is not set up.
const COPILOT_NEEDS_BILLING_MESSAGE: &str =
    "Actions billing isn't set up \u{2014} Copilot's organization figures use its token and organization";

/// Where a Copilot half sits in [`UsageState`].
type CopilotSlot = fn(&mut UsageState) -> &mut usage::CopilotState;

/// A test's stand-in for api.github.com: where every Copilot read goes while it
/// is set. A client built while it is unset is refused ([`copilot_client`]), so
/// a test that forgets it can never reach the live API.
#[cfg(test)]
static COPILOT_TEST_BASE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The one place a Copilot client is made, for the billing reads and the seat
/// read alike.
fn copilot_client(token: &str) -> Option<copilotusage::CopilotUsageClient> {
    #[cfg(test)]
    {
        // Under test the live API is never an option: a test that has no stand-in
        // set fails here, loudly, instead of reaching api.github.com.
        let base = COPILOT_TEST_BASE.lock().expect("test base").clone();
        let base = base.expect(
            "a test built a Copilot client with COPILOT_TEST_BASE unset: point it at a local server",
        );
        copilotusage::CopilotUsageClient::with_base_url(&base, token)
    }
    #[cfg(not(test))]
    copilotusage::CopilotUsageClient::new(token)
}

/// One Copilot read, for either half. The token lives for this call: it goes
/// from the credential store to the request and is dropped.
async fn read_copilot(
    app: &Arc<App>,
    id: &str,
    slot: CopilotSlot,
    token: &str,
    billed: copilotusage::Billed<'_>,
    generation: Option<usage::CopilotPersonalGeneration>,
) {
    // `new` returns `None` only for a blank token, which `Present` excludes.
    let Some(client) = copilot_client(token) else {
        return;
    };
    {
        let mut state = app.usage.lock().expect("usage state poisoned");
        // Personal only: a token removed or Billed to you unticked since the
        // pass began has dropped the half, and beginning it again would bring
        // it back.
        if generation.is_some_and(|g| !state.copilot_billing_is_current(g)) {
            return;
        }
        slot(&mut state).read.begin();
    }
    let read = client.month_to_date(billed, github::now_utc()).await;
    // The crate's errors are a kind and a status code, so this cannot carry the
    // token, a URL or a body. Logged after the check, so a dropped result prints
    // nothing, and after the lock is released: `eprintln!` panics on a closed
    // stderr and must not poison it.
    let lines: Vec<String> = [
        read.ai_credit
            .as_ref()
            .err()
            .map(|e| format!("{id}: {}", e.user_message())),
        read.premium_request
            .as_ref()
            .err()
            .map(|e| format!("{id} premium requests: {}", e.user_message())),
    ]
    .into_iter()
    .flatten()
    .collect();
    {
        let mut state = app.usage.lock().expect("usage state poisoned");
        // Personal only: a token removed or Billed to you unticked while the
        // request was in flight has already cleared this half, and its late
        // answer must not bring the row back. Compared under the lock the
        // removal takes, so there is no gap.
        if generation.is_some_and(|g| !state.copilot_billing_is_current(g)) {
            return;
        }
        // Stamped as the read completes, so the footer's `last ok` is the last
        // success and not the moment the pass began.
        slot(&mut state).record(read, panel::now_unix());
    }
    for line in lines {
        eprintln!("{line}");
    }
}

/// Copilot's organization half: reads the **Actions billing** token and
/// organization fresh each pass and keeps neither. A half that is not ticked
/// says nothing; one that is, with Actions billing gone, reads an em dash and says so.
async fn poll_copilot_org(app: &Arc<App>) {
    let slot: CopilotSlot = UsageState::copilot_org_mut;
    let (enabled, org) = {
        let store = app.store.lock().expect("store poisoned");
        let settings = store.settings();
        (
            settings.copilot_org_enabled,
            settings.actions_billing_org.trim().to_owned(),
        )
    };
    if !enabled {
        slot(&mut app.usage.lock().expect("usage state poisoned")).unconfigure();
        return;
    }
    let token = read_credential(&*app.credentials, SecretKey::ActionsBillingToken);
    {
        let mut state = app.usage.lock().expect("usage state poisoned");
        let half = slot(&mut state);
        half.note_enabled();
        // Before the credential is acted on: another org's figures are never
        // shown under this one.
        half.note_login(&org);
    }
    match token {
        Credential::Present(token) if !org.is_empty() => {
            read_copilot(
                app,
                usage::COPILOT_ORG_ID,
                slot,
                &token,
                copilotusage::Billed::Org(&org),
                None,
            )
            .await;
        }
        Credential::Present(_) | Credential::Absent => {
            slot(&mut app.usage.lock().expect("usage state poisoned"))
                .needs(COPILOT_NEEDS_BILLING_MESSAGE)
        }
        // A store that will not answer is not an absent token: the row keeps
        // its figure and says why.
        Credential::Unreadable => slot(&mut app.usage.lock().expect("usage state poisoned"))
            .read
            .unreadable(CREDENTIAL_UNREADABLE_MESSAGE.to_owned()),
    }
}

/// Copilot's personal parts: their one token, read fresh each pass. No key is
/// no row; a key the credential store will not hand over is not "no key".
///
/// The one token feeds two readings, each with its own state and its own part:
/// Billed to you (`copilot-personal`, what GitHub billed to this account) and
/// Personal, the card's seat meter (`copilot-plan`, the account's own plan or
/// seat limit). A part that is off is never asked for: an employer's seat is
/// read with a token the employer owns, which GitHub refuses for the billing
/// read. Neither's failure touches the other's figure, warning or clock. With
/// no key both go, on the same frame.
async fn poll_copilot_personal(app: &Arc<App>) {
    let slot: CopilotSlot = UsageState::copilot_personal_mut;
    // Taken before the flags are read: a part unticked at Finish from here on
    // moves its own generation, so this pass's answer for it is dropped even
    // if the flags below were read before the untick.
    let generation = app
        .usage
        .lock()
        .expect("usage state poisoned")
        .copilot_personal_generation();
    let (username, reads) = {
        let store = app.store.lock().expect("store poisoned");
        let settings = store.settings();
        (
            settings.copilot_username.trim().to_owned(),
            copilot_personal_reads(settings),
        )
    };
    app.usage
        .lock()
        .expect("usage state poisoned")
        .copilot_personal_keep_only(reads);
    if !reads.any() {
        // Neither part is on, so nothing reads the token or the store.
        return;
    }
    match read_credential(&*app.credentials, SecretKey::CopilotPersonalToken) {
        // A token with no username cannot be read for anyone: the save refuses
        // that, so only a hand-edited store gets here, and it is not set up.
        Credential::Absent => app
            .usage
            .lock()
            .expect("usage state poisoned")
            .copilot_personal_unconfigure(),
        Credential::Present(_) if username.is_empty() => app
            .usage
            .lock()
            .expect("usage state poisoned")
            .copilot_personal_unconfigure(),
        // Only the parts that are on say the store would not answer: a part
        // that is off was dropped above and stays undecided, so ticked again it
        // waits on its pass rather than showing an old refusal.
        Credential::Unreadable => copilot_personal_unreadable(app, reads),
        Credential::Present(token) => {
            {
                // The readings asked for begin before the first request, so
                // neither row is missing while the other's round trip runs.
                let mut state = app.usage.lock().expect("usage state poisoned");
                if reads.billing && state.copilot_billing_is_current(generation) {
                    state.copilot_personal_mut().note_login(&username);
                }
                if reads.seat && state.copilot_seat_is_current(generation) {
                    state.copilot_plan_mut().note_login(&username);
                }
                state.copilot_personal_begin(reads, generation);
            }
            let token = if reads.billing {
                read_copilot(
                    app,
                    usage::COPILOT_PERSONAL_ID,
                    slot,
                    &token,
                    copilotusage::Billed::User(&username),
                    Some(generation),
                )
                .await;
                drop(token);
                if !reads.seat {
                    return;
                }
                // The operator may have removed the token while the billing
                // read was in flight. Read the credential again rather than
                // send the one held from before, and say what it now is.
                match read_credential(&*app.credentials, SecretKey::CopilotPersonalToken) {
                    Credential::Present(token) => token,
                    Credential::Absent => {
                        app.usage
                            .lock()
                            .expect("usage state poisoned")
                            .copilot_personal_unconfigure();
                        return;
                    }
                    Credential::Unreadable => {
                        copilot_personal_unreadable(app, reads);
                        return;
                    }
                }
            } else {
                token
            };
            read_copilot_seat(app, &token, &username, generation).await;
        }
    }
}

/// The credential store would not hand over Personal's token: each reading
/// that is on says so under its own id, and one that is off is left as it is.
fn copilot_personal_unreadable(app: &Arc<App>, reads: usage::CopilotPersonalReads) {
    let mut state = app.usage.lock().expect("usage state poisoned");
    if reads.billing {
        state
            .copilot_personal_mut()
            .read
            .unreadable(CREDENTIAL_UNREADABLE_MESSAGE.to_owned());
    }
    if reads.seat {
        state
            .copilot_plan_mut()
            .read
            .unreadable(CREDENTIAL_UNREADABLE_MESSAGE.to_owned());
    }
}

/// The token owner's own plan or seat limit, for the `copilot-plan` row. The
/// token lives for this call, as in [`read_copilot`]. A mismatched login, a plan
/// that is not billed in credits and a figure that is not a figure are each a
/// failure with a reason, never a zero (`crates/copilotusage`'s `seat`).
async fn read_copilot_seat(
    app: &Arc<App>,
    token: &str,
    username: &str,
    generation: usage::CopilotPersonalGeneration,
) {
    // `new` returns `None` only for a blank token, which `Present` excludes.
    let Some(client) = copilot_client(token) else {
        return;
    };
    // The row began with the pass (`poll_copilot_personal`), before any request.
    let result = client.seat(username).await;
    // The crate's errors are a kind and a status code: no token, URL or body.
    // Logged after the check and after the lock: a dropped result prints
    // nothing, and `eprintln!` panics on a closed stderr and must not poison it.
    let line = result
        .as_ref()
        .err()
        .map(|e| format!("{}: {}", usage::COPILOT_PLAN_ID, e.user_message()));
    {
        let mut state = app.usage.lock().expect("usage state poisoned");
        // A token removed or Personal unticked while the request was in
        // flight has already cleared the row: its late answer must not bring
        // it back. Compared under the lock the removal takes, so there is no
        // gap.
        if !state.copilot_seat_is_current(generation) {
            return;
        }
        state.copilot_plan_mut().record(result, panel::now_unix());
    }
    if let Some(line) = line {
        eprintln!("{line}");
    }
}

/// Walks Claude Code's log root, returning the summary and the shell's own
/// "the root isn't there" note.
///
/// The existence check is the *shell's*, exactly as it is in the original: the walk
/// itself skips what it cannot read rather than failing, so a missing root would
/// otherwise be indistinguishable from a quiet week. An unlocatable home
/// directory yields no summary at all — nothing was read, so there is nothing to
/// report, not even a zero.
fn read_claude_usage() -> (Option<usage::UsageSummary>, Option<String>) {
    let Some(dir) = usage::default_projects_dir() else {
        return (None, Some(usage::NO_LOG_ROOT_MESSAGE.to_owned()));
    };
    if !dir.exists() {
        return (None, Some(usage::NO_LOG_ROOT_MESSAGE.to_owned()));
    }
    // The one place in this shell that reads the machine's timezone: "today" is
    // a *local* calendar day, and `crates/usage` takes the offset as an argument
    // precisely so it never has to.
    let offset = *chrono::Local::now().offset();
    (
        Some(usage::summarize_logs(&dir, github::now_utc(), offset)),
        None,
    )
}

/// The usage loop's two clocks: each half's cadence, and how long ago that
/// half last finished (`None` before its first run), plus the one deadline
/// that is not a cadence: the Copilot seat's period rolling over.
///
/// Pure, so the decision [`usage_loop`] makes every turn — what is due, and
/// how long to sleep before something is — can be driven through many cycles
/// in a test with passes that take real time.
#[derive(Debug, Clone, Copy)]
struct UsageClocks {
    rollups_every: std::time::Duration,
    since_rollups: Option<std::time::Duration>,
    providers_every: std::time::Duration,
    since_providers: Option<std::time::Duration>,
    /// How long until the providers fall due because the seat's period has
    /// rolled over since it was read ([`seat_rollover_in`]): `ZERO` once it
    /// has, `None` when no rollover is pending.
    providers_rollover_in: Option<std::time::Duration>,
}

/// How long after the Copilot seat's reset the usage loop reads it again.
/// GitHub had already rolled the seat over (nothing used, next month's reset
/// date) when it was read at 00:02:20 UTC on the first day of the month it was
/// seen; five minutes is past that, and it is the providers' cadence floor.
const SEAT_ROLLOVER_GRACE_SECS: u64 = 300;

/// How long until a providers pass falls due because the Copilot seat's
/// period has rolled over. The seat's figure is a share of one period, and
/// once that period resets the meter is muted (`reset since read`,
/// `viewmodel::spend_metric`) until the seat is read again, which on the
/// hourly default left last month's figure greyed out for up to an hour.
///
/// Due [`SEAT_ROLLOVER_GRACE_SECS`] after `resets_at`, and only while the last
/// providers pass *started* before then. A pass that started after it read the
/// new period or failed to, and forcing another would repeat it on every turn,
/// so a rollover costs at most one pass whatever that pass returns. `None`
/// before the first pass (which runs anyway) and while the seat states no
/// reset (the Personal part off, not read yet, or no date sent).
fn seat_rollover_in(
    resets_at: Option<i64>,
    last_pass_started: Option<u64>,
    now: u64,
) -> Option<std::time::Duration> {
    let due_at = u64::try_from(resets_at?)
        .ok()?
        .saturating_add(SEAT_ROLLOVER_GRACE_SECS);
    (last_pass_started? < due_at)
        .then(|| std::time::Duration::from_secs(due_at.saturating_sub(now)))
}

/// What one turn of [`usage_loop`] runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UsageTurn {
    rollups: bool,
    providers: bool,
}

impl UsageClocks {
    /// Each half runs when it never has, when its cadence has elapsed since it
    /// last finished, or when a wake forced it ([`UsageWake`]); the providers
    /// also run once the seat's period has rolled over. Neither half rides on
    /// the other's turn: the Claude walk re-reads every session log, so
    /// running it on the providers' clock would spend that cost more often
    /// than the operator set (#635).
    fn turn(self, force_rollups: bool, force_providers: bool) -> UsageTurn {
        let due = |every: std::time::Duration, since: Option<std::time::Duration>| {
            since.is_none_or(|since| since >= every)
        };
        UsageTurn {
            rollups: force_rollups || due(self.rollups_every, self.since_rollups),
            providers: force_providers
                || self.providers_rollover_in == Some(std::time::Duration::ZERO)
                || due(self.providers_every, self.since_providers),
        }
    }

    /// How long the loop may sleep before either half falls due: the shorter
    /// of the two remainders and the seat's rollover, and nothing at all once
    /// one is overdue.
    fn sleep(self) -> std::time::Duration {
        let remaining = |every: std::time::Duration, since: Option<std::time::Duration>| {
            since.map_or(std::time::Duration::ZERO, |since| {
                every.saturating_sub(since)
            })
        };
        remaining(self.rollups_every, self.since_rollups)
            .min(remaining(self.providers_every, self.since_providers))
            .min(
                self.providers_rollover_in
                    .unwrap_or(std::time::Duration::MAX),
            )
    }
}

/// The usage loop's clocks as they stand now: both cadences re-read from the
/// store, and the seat's reset from the usage state (each lock taken alone).
/// `providers_started` is when the last providers pass began, Unix seconds.
fn usage_clocks_now(
    app: &App,
    rollups_last: Option<std::time::Instant>,
    providers_last: Option<std::time::Instant>,
    providers_started: Option<u64>,
) -> UsageClocks {
    let resets_at = app
        .usage
        .lock()
        .expect("usage state poisoned")
        .copilot_seat_resets_at();
    UsageClocks {
        rollups_every: panel_interval(&app.store, PanelInterval::ClaudeRollups),
        since_rollups: rollups_last.map(|at| at.elapsed()),
        providers_every: panel_interval(&app.store, PanelInterval::UsageProviders),
        since_providers: providers_last.map(|at| at.elapsed()),
        providers_rollover_in: seat_rollover_in(resets_at, providers_started, panel::now_unix()),
    }
}

/// The poll loop for the AI Usage panel's Claude rollups and the Usage
/// panel's metered providers: one loop, two halves, each on **its own**
/// cadence (#635).
///
/// The Claude rollups are a local walk of `~/.claude/projects` on
/// [`PanelInterval::ClaudeRollups`]. The metered providers (Neon, Sentry,
/// Vercel) are three vendor APIs on a rate-limit budget, on
/// [`PanelInterval::UsageProviders`]. Each turn runs only the halves that are
/// due ([`UsageClocks::turn`]) and then sleeps until the next one is
/// ([`UsageClocks::sleep`]), so neither cadence is rounded to the other's.
/// Each half's clock is taken when it *finishes*, so a gap is never shorter
/// than its cadence.
///
/// Both cadences are re-read every turn, so either can be changed without
/// waiting out the old value. See [`panel_interval`]. The providers also run
/// once, [`SEAT_ROLLOVER_GRACE_SECS`] after the Copilot seat's period resets,
/// so last month's figure is not left muted until the cadence comes round
/// ([`seat_rollover_in`]).
async fn usage_loop(app: Arc<App>) {
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    let mut rollups_last = None::<Instant>;
    let mut providers_last = None::<Instant>;
    let mut providers_started = None::<u64>;
    loop {
        // Both flags are taken every turn, never inside a short-circuit: a
        // force left set would fire on some later turn nobody asked for.
        let force_rollups = app.usage_rollups_due.swap(false, Ordering::SeqCst);
        let force_providers = app.usage_providers_due.swap(false, Ordering::SeqCst);
        let turn = usage_clocks_now(&app, rollups_last, providers_last, providers_started)
            .turn(force_rollups, force_providers);
        // Told to the state before the pass, so the rollups' footer judges
        // staleness against the cadence this pass runs on.
        sync_app_cadences(&app);
        if turn.rollups {
            app.read_passes.rollups.begin();
            poll_claude_rollups(&app).await;
            app.read_passes.rollups.end();
            rollups_last = Some(Instant::now());
        }
        if turn.providers {
            // Taken before the pass, never after it: a pass that starts
            // inside the seat's grace may read the old period, and only a
            // start before `due_at` keeps its rollover re-read pending
            // (`seat_rollover_in`). No test drives this loop body.
            providers_started = Some(panel::now_unix());
            app.read_passes.providers.begin();
            poll_usage_providers(&app).await;
            app.read_passes.providers.end();
            providers_last = Some(Instant::now());
        }

        let secs = usage_clocks_now(&app, rollups_last, providers_last, providers_started).sleep();
        tokio::select! {
            () = tokio::time::sleep(secs) => {}
            () = app.usage_wake.notified() => {}
        }
    }
}

// MARK: the AI Usage panel's plan rows
//
// Their own loop rather than a fourth provider inside `poll_usage_providers`:
// they run on their own cadence, and they are the only reads in the app that
// borrow another program's sign-in. Keeping them apart keeps the opt-in auditable in
// one place (`plan_usage::poll`).

/// The plan opt-ins and their cadence, as the store holds them now.
fn plan_inputs(store: &Mutex<Store>) -> plan_usage::PlanInputs {
    assert_store_not_held(store);
    let (claude, codex, antigravity, claude_local_logs, copilot_org, copilot_personal) = {
        let store = store.lock().expect("store poisoned");
        let settings = store.settings();
        (
            settings.claude_plan_usage_enabled,
            settings.codex_plan_usage_enabled,
            settings.antigravity_plan_usage_enabled,
            settings.claude_local_logs_enabled,
            settings.copilot_org_enabled,
            copilot_personal_reads(settings),
        )
    };
    plan_usage::PlanInputs {
        claude,
        codex,
        antigravity,
        cadence_secs: panel_interval(store, PanelInterval::PlanUsage).as_secs(),
        claude_local_logs,
        spend_cadence_secs: panel_interval(store, PanelInterval::UsageProviders).as_secs(),
        copilot_org,
        copilot_personal,
    }
}

/// Which of Copilot's personal parts are on: the seat, and Billed to you.
fn copilot_personal_reads(settings: &store::Settings) -> usage::CopilotPersonalReads {
    usage::CopilotPersonalReads {
        seat: settings.copilot_seat_enabled,
        billing: settings.copilot_personal_billing_enabled,
    }
}

/// The directory `store.json` lives in: where the plan schedule and Claude
/// Code's status-line file are kept. `None` for a store with no path.
fn data_dir(store: &Mutex<Store>) -> Option<std::path::PathBuf> {
    assert_store_not_held(store);
    store
        .lock()
        .expect("store poisoned")
        .path()
        .parent()
        .map(std::path::Path::to_path_buf)
}

/// The plan rows' poll loop.
///
/// Every pass lets [`plan_usage::poll`] decide per provider, and each
/// provider's opt-in is read from the store **at its own turn**, never once for
/// the pass: Claude's reader runs first and may wait on a macOS keychain prompt
/// for up to a minute (`subscription::keychain::DEFAULT_TIMEOUT`), and Codex
/// turned off during that wait must not be read after it. A provider that is
/// off is never read; nothing here reads a sign-in on its own. The credential
/// readers run on the blocking pool, and the token they return goes straight
/// into the one request and is dropped with it.
async fn plan_usage_loop(app: Arc<App>) {
    // The schedule outlives a relaunch: a launch inside a 429's wait waits.
    let (mut schedule, lines) = plan_usage::SchedulePersistence::open(
        data_dir(&app.store),
        &app.usage,
        panel::now_unix(),
        panel_interval(&app.store, PanelInterval::PlanUsage).as_secs(),
    );
    for line in lines {
        eprintln!("{line}");
    }
    loop {
        let cadence_secs = panel_interval(&app.store, PanelInterval::PlanUsage).as_secs();
        plan_usage::poll(
            &app.usage,
            subscription::Provider::Claude,
            || plan_inputs(&app.store).claude,
            panel::now_unix(),
            cadence_secs,
            || async {
                tokio::task::spawn_blocking(subscription::claude::read_this_machine)
                    .await
                    .unwrap_or(Err(subscription::PlanErrorKind::CredentialUnreadable))
            },
            |token| async move {
                let mut reading = subscription::claude::Client::default()
                    .usage(&token, github::now_utc())
                    .await?;
                // The plan's name is not in the reply. It is Claude Code's
                // cached profile, read here so it sits behind the same gate as
                // the sign-in: nothing reads it while the provider is off.
                reading.plan =
                    tokio::task::spawn_blocking(subscription::claude::plan_name_this_machine)
                        .await
                        .unwrap_or(None);
                Ok(reading)
            },
        )
        .await;
        plan_usage::poll(
            &app.usage,
            subscription::Provider::Codex,
            || plan_inputs(&app.store).codex,
            panel::now_unix(),
            cadence_secs,
            || async {
                tokio::task::spawn_blocking(subscription::codex::read_this_machine)
                    .await
                    .unwrap_or(Err(subscription::PlanErrorKind::CredentialUnreadable))
            },
            |login| async move {
                subscription::codex::Client::default()
                    .usage(&login, github::now_utc())
                    .await
            },
        )
        .await;
        plan_usage::poll(
            &app.usage,
            subscription::Provider::Antigravity,
            || plan_inputs(&app.store).antigravity,
            panel::now_unix(),
            cadence_secs,
            || async { Ok(()) },
            |()| async move {
                tokio::task::spawn_blocking(subscription::antigravity::read_this_machine)
                    .await
                    .unwrap_or_else(|_| {
                        Err(subscription::PlanUsageError::new(
                            subscription::Provider::Antigravity,
                            subscription::PlanErrorKind::CliFailed("task panicked".into()),
                        ))
                    })
            },
        )
        .await;

        for line in schedule.persist(&app.usage) {
            eprintln!("{line}");
        }

        let inputs = plan_inputs(&app.store);
        let wait = {
            let usage = app.usage.lock().expect("usage state poisoned");
            plan_usage::next_wake(
                &[
                    (inputs.claude, usage.plan(subscription::Provider::Claude)),
                    (inputs.codex, usage.plan(subscription::Provider::Codex)),
                    (
                        inputs.antigravity,
                        usage.plan(subscription::Provider::Antigravity),
                    ),
                ],
                panel::now_unix(),
                inputs.cadence_secs,
            )
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = app.plan_usage_wake.notified() => {}
        }
    }
}

// MARK: the Sentry Crons panel
//
// Its own loop rather than a fourth provider inside `poll_usage_providers`: it
// is a separate panel with a separate lock, and folding it in would make one
// keychain read and one HTTP failure shared between two cards that answer
// different questions. Its default cadence is the Sentry read's, from the same
// constant; each is the operator's to change.

/// One pass over the org's cron monitors.
///
/// The credential and the slug are re-read every pass, which is what makes a
/// Settings edit apply without a relaunch — and [`App::crons_wake`] is what makes
/// it apply *now* rather than up to an hour later.
async fn poll_crons(app: &Arc<App>) {
    // The token also feeds the Usage tile's Sentry section, so a token with this
    // part unticked is "not set up" here, whatever the credential store says.
    if !app
        .store
        .lock()
        .expect("store poisoned")
        .settings()
        .sentry_crons_enabled
    {
        app.crons
            .lock()
            .expect("crons state poisoned")
            .unconfigure_part();
        return;
    }
    // The first pass after the part was ticked: "not set up" is stale, and an
    // unreadable store must not leave it painted.
    app.crons
        .lock()
        .expect("crons state poisoned")
        .resume_part();
    let token = match read_credential(&*app.credentials, SecretKey::SentryUsageToken) {
        Credential::Present(token) => token,
        // "No token" is the setup state and paints an instruction.
        Credential::Absent => {
            app.crons
                .lock()
                .expect("crons state poisoned")
                .unconfigure();
            return;
        }
        // "The keychain would not answer" is a failure, and must not paint that
        // instruction over a configuration that is perfectly fine.
        Credential::Unreadable => {
            app.crons
                .lock()
                .expect("crons state poisoned")
                .unreadable(CREDENTIAL_UNREADABLE_MESSAGE.to_owned());
            return;
        }
    };
    let slug = {
        let store = app.store.lock().expect("store poisoned");
        store.settings().sentry_org_slug.clone()
    };
    // `SentryClient::new` returns `None` only for a blank token, which
    // `Credential::Present` has already excluded.
    let Some(client) = usage::SentryClient::new(&token) else {
        return;
    };
    // Before the request, not after it: the panel is what tells the operator this
    // watch exists, and learning that from a completed fetch made its first frame
    // indistinguishable from "there is no token".
    app.crons.lock().expect("crons state poisoned").begin();

    let result = client.cron_monitor_status(&slug, github::now_utc()).await;
    let now = panel::now_unix();
    let mut state = app.crons.lock().expect("crons state poisoned");
    match result {
        Ok(summary) => state.succeeded(summary, now),
        Err(e) => state.failed(e.user_message()),
    }
}

/// How soon the crons poll retries while it has never once succeeded.
///
/// Same argument as [`AZURE_FIRST_READ_RETRY`]: the hourly rhythm is right for a
/// watch on a weekly cron and wrong for a first read that failed because the
/// network was not up yet at login, and nothing guarantees a `crons_wake`
/// before the first read succeeds — so its failure would otherwise sit on the
/// cockpit, red, for an hour.
const CRONS_FIRST_READ_RETRY: std::time::Duration = std::time::Duration::from_secs(60);

/// The Sentry Crons panel's poll loop, on the operator's cadence for this panel
/// once it has something to show, and a short retry until then.
async fn crons_loop(app: Arc<App>) {
    loop {
        app.read_passes.crons.begin();
        poll_crons(&app).await;
        app.read_passes.crons.end();
        let settled = app
            .crons
            .lock()
            .expect("crons state poisoned")
            .has_succeeded();
        let wait = if settled {
            panel_interval(&app.store, PanelInterval::Crons)
        } else {
            CRONS_FIRST_READ_RETRY
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = app.crons_wake.notified() => {}
        }
    }
}

/// Guards the Sentry Crons panel's counterpart to [`FIRST_REQUEST`].
static FIRST_CRONS_REQUEST: std::sync::Once = std::sync::Once::new();

#[tauri::command]
fn crons(tile: Option<String>, state: tauri::State<'_, Arc<App>>) -> Result<Value, String> {
    scope_to_tile(&state, "sentryCrons", tile.as_deref(), || {
        crons_unscoped(&state)
    })
}

/// [`crons`] without a tile: the whole source, as the dashboard reads it.
fn crons_unscoped(state: &App) -> Value {
    // The operator's cadence for this panel, read at render time like the Azure
    // panel's and for the same reason: it is what the reading's age is measured
    // against, so a shortened interval must re-date the card now rather than an
    // hour from now.
    let cadence_secs = panel_interval(&state.store, PanelInterval::Crons).as_secs();
    let payload = {
        let panel = state.crons.lock().expect("crons state poisoned");
        crons::view(&panel, cadence_secs, panel::now_unix())
    };
    FIRST_CRONS_REQUEST.call_once(|| {
        eprintln!(
            "crons: first frontend request ({})",
            payload["trailing"].as_str().unwrap_or("nothing read yet")
        );
    });
    payload
}

/// The operator-facing line for [`Credential::Unreadable`]. Names the layer to
/// go and look at, and carries no account name or value — `SecretError` is
/// value-free by construction and this string must stay that way.
const CREDENTIAL_UNREADABLE_MESSAGE: &str = "couldn't read the credential store";

/// Which halves of the usage loop a [`wake_usage`] forces onto its next pass.
///
/// A cadence edit forces neither and goes through [`wake_panel`] instead: the
/// loop re-reads both cadences and works out for itself what is due.
#[derive(Debug, Clone, Copy)]
enum UsageWake {
    /// The metered providers only — a newly-saved Neon key must fill its
    /// section now, and the Claude walk has nothing new to learn from it.
    Providers,
    /// Both halves: resume from sleep refreshes every source.
    Everything,
}

/// Cuts the usage loop's sleep short, forcing the halves `force` names to run
/// on that pass.
fn wake_usage(app: &App, force: UsageWake) {
    use std::sync::atomic::Ordering;
    app.usage_providers_due.store(true, Ordering::SeqCst);
    if matches!(force, UsageWake::Everything) {
        app.usage_rollups_due.store(true, Ordering::SeqCst);
    }
    app.usage_wake.notify_one();
}

/// One Azure cost read.
///
/// The SAS URL *is* the credential, so it never leaves this function: it goes
/// straight into the fetcher, whose `Debug` redacts it and whose errors are
/// stripped of their URL before they become strings.
async fn poll_azure(app: &Arc<App>) {
    // Re-read every pass, like the GitHub token and org: a Save in Settings
    // must apply on the next poll rather than the next launch.
    let (account, container) = {
        let store = app.store.lock().expect("store poisoned");
        let settings = store.settings();
        (
            settings.azure_storage_account.trim().to_owned(),
            settings.azure_cost_container.trim().to_owned(),
        )
    };
    if account.is_empty() || container.is_empty() {
        app.azure
            .lock()
            .expect("azure state poisoned")
            .unconfigure();
        return;
    }

    let previous = {
        let mut state = app.azure.lock().expect("azure state poisoned");
        state.begin();
        state.cached()
    };

    // Minted per poll rather than cached. `az` costs a second or two against a
    // four-hour cadence, and a cache would need an expiry clock, an
    // invalidation path for a settings change, and an answer for a token that
    // expires mid-fetch — none of which buys anything at this rhythm.
    //
    // Blocking (it spawns a process), so it goes off the executor exactly as
    // `docker ps` does.
    let now = github::now_utc();
    let minted = {
        let (account, container) = (account.clone(), container.clone());
        tokio::task::spawn_blocking(move || azure::sas::mint(&account, &container, now)).await
    };
    let sas = match minted {
        Ok(Ok(url)) => url,
        // `failed`, never `unconfigure`: the account and container are set, so
        // painting "add an Azure storage account in Settings" would send the
        // operator to fix something that is already right — and it would throw
        // away the fingerprint cache, making the next good read re-download
        // every partition.
        Ok(Err(e)) => {
            app.azure
                .lock()
                .expect("azure state poisoned")
                .failed(e.user_message());
            return;
        }
        Err(e) => {
            // The spawn_blocking task itself died — a panic or a shutdown.
            // Logged without the account name, and reported as the failure it
            // is rather than as a misconfiguration.
            eprintln!("azure sas mint task failed: {e}");
            app.azure
                .lock()
                .expect("azure state poisoned")
                .failed("could not mint an Azure SAS".to_owned());
            return;
        }
    };
    // An unchanged export costs one blob listing and no partition bodies — the
    // fingerprint from the last success is what buys that.
    let result = azurecost::fetch_summary(
        &azurecost::SasBlobFetcher::new(&sas),
        github::now_utc(),
        previous.as_ref(),
    )
    .await;

    let now = panel::now_unix();
    let mut state = app.azure.lock().expect("azure state poisoned");
    match result {
        Ok(fetched) => state.succeeded(fetched, now),
        Err(e) => state.failed(e.user_message()),
    }
}

/// How soon the Azure poll retries while it has never once succeeded.
///
/// The export's own rhythm is [`azurecost::POLL_INTERVAL`] — 4h — which is right
/// for a file that is published daily and wrong for a first read that failed
/// because the network was not up yet at login. `azure_wake` only fires when the
/// SAS is re-saved, so that first failure used to sit on the cockpit, red, until
/// the next four-hourly cycle. A minute is short enough to look self-healing and
/// long enough that a genuinely broken SAS is not hammered.
const AZURE_FIRST_READ_RETRY: std::time::Duration = std::time::Duration::from_secs(60);

/// The Azure Cost panel's poll loop, on the operator's cadence for this panel
/// once it has something to show, and a short retry until then.
async fn azure_loop(app: Arc<App>) {
    loop {
        app.read_passes.azure.begin();
        poll_azure(&app).await;
        app.read_passes.azure.end();
        let settled = app
            .azure
            .lock()
            .expect("azure state poisoned")
            .has_succeeded();
        let wait = if settled {
            panel_interval(&app.store, PanelInterval::AzureCost)
        } else {
            AZURE_FIRST_READ_RETRY
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = app.azure_wake.notified() => {}
        }
    }
}

/// One Actions billing pass: both reads of the org's billing endpoints.
///
/// The token is re-read from the credential store **every pass**, with the org,
/// the rule `poll_usage_providers` follows, so a Save in Settings applies on
/// the next pass rather than the next launch. It goes straight into the client,
/// whose `Debug` redacts it, and no error here carries it: the crate's errors
/// are a kind and a status code.
async fn poll_actions_billing(app: &Arc<App>) {
    let token = read_credential(&*app.credentials, SecretKey::ActionsBillingToken);
    let org = {
        let store = app.store.lock().expect("store poisoned");
        store.settings().actions_billing_org.trim().to_owned()
    };
    // Before the credential is acted on: an org-only edit followed by an
    // unreadable store must not leave the previous org's figures on the tile.
    // The same org keeps its last good ones.
    app.actions_billing
        .lock()
        .expect("actions billing state poisoned")
        .note_org(&org);
    let token = match token {
        // "No token" or "no org" is the setup state; "the keychain would not
        // answer" is not, because that would delete a live figure for an hour.
        Credential::Absent => {
            app.actions_billing
                .lock()
                .expect("actions billing state poisoned")
                .unconfigure();
            return;
        }
        Credential::Unreadable => {
            app.actions_billing
                .lock()
                .expect("actions billing state poisoned")
                .unreadable(CREDENTIAL_UNREADABLE_MESSAGE);
            return;
        }
        Credential::Present(token) => token,
    };
    if org.is_empty() {
        app.actions_billing
            .lock()
            .expect("actions billing state poisoned")
            .unconfigure();
        return;
    }
    // `new` returns `None` only for a blank token, which `Present` excludes.
    let Some(client) = actionsbilling::ActionsBillingClient::new(&token) else {
        return;
    };
    app.actions_billing
        .lock()
        .expect("actions billing state poisoned")
        .begin(&org);
    let read = client.month_to_date(&org, github::now_utc()).await;
    // The crate's errors are a kind and a status code, so this cannot carry the
    // token, a URL or a body. Before the lock: `eprintln!` panics on a closed
    // stderr.
    if let Err(e) = &read.usage {
        eprintln!("Actions billing usage: {}", e.user_message());
    }
    if let Err(e) = &read.budget {
        eprintln!("Actions billing budget: {}", e.user_message());
    }
    // Stamped as the read completes, so the footer's `last ok` is the last
    // success and not the moment the pass began.
    app.actions_billing
        .lock()
        .expect("actions billing state poisoned")
        .record(read, panel::now_unix());
}

/// How soon the Actions billing poll retries while it has never once
/// succeeded **and the failure was one a retry can fix** (the network not up at
/// login): that should not leave a red card for a whole cadence. A rejected
/// token, a wrong organization or a rate limit is not retried early, because
/// asking again every minute only repeats the refusal. `actions_billing_wake`
/// fires on a save.
const ACTIONS_BILLING_FIRST_READ_RETRY: std::time::Duration = std::time::Duration::from_secs(60);

/// The Actions billing panel's poll loop, on the operator's cadence for this
/// panel once it has something to show, and a short retry until then.
async fn actions_billing_loop(app: Arc<App>) {
    loop {
        app.read_passes.actions_billing.begin();
        poll_actions_billing(&app).await;
        app.read_passes.actions_billing.end();
        let quick = app
            .actions_billing
            .lock()
            .expect("actions billing state poisoned")
            .wants_quick_retry();
        let wait = if quick {
            ACTIONS_BILLING_FIRST_READ_RETRY
        } else {
            panel_interval(&app.store, PanelInterval::ActionsBilling)
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = app.actions_billing_wake.notified() => {}
        }
    }
}

/// Guards the Usage panel's counterpart to [`FIRST_REQUEST`].
static FIRST_USAGE_REQUEST: std::sync::Once = std::sync::Once::new();

#[tauri::command]
fn usage(tile: Option<String>, state: tauri::State<'_, Arc<App>>) -> Result<Value, String> {
    scope_to_tile(&state, "usage", tile.as_deref(), || usage_unscoped(&state))
}

/// [`usage`] without a tile: the whole source, as the dashboard reads it.
fn usage_unscoped(state: &App) -> Value {
    // Read at render time, not captured by the poller: changing the quota or
    // the rates must repaint now, and no API call is involved in either.
    let (quota, rates) = {
        let store = state.store.lock().expect("store poisoned");
        let settings = store.settings();
        (
            settings.sentry_monthly_event_quota,
            usage::NeonRates {
                usd_per_cu_hour: settings.neon_usd_per_cu_hour,
                usd_per_gib_month: settings.neon_usd_per_gib_month,
            },
        )
    };
    // The metered providers' cadence, read at render time for the same reason:
    // it is what each section's freshness line is measured against, and a
    // shortened interval must re-date those sections now.
    let cadence_secs = panel_interval(&state.store, PanelInterval::UsageProviders).as_secs();
    let payload = {
        let panel = state.usage.lock().expect("usage state poisoned");
        usage::view(&panel, quota, rates, cadence_secs, panel::now_unix())
    };
    FIRST_USAGE_REQUEST.call_once(|| {
        let providers = payload["providers"].as_array().map_or(0, Vec::len);
        eprintln!("usage: first frontend request ({providers} provider section(s))");
    });
    payload
}

/// Guards the AI Usage panel's counterpart to [`FIRST_REQUEST`].
static FIRST_AI_USAGE_REQUEST: std::sync::Once = std::sync::Once::new();

#[tauri::command]
fn ai_usage(tile: Option<String>, state: tauri::State<'_, Arc<App>>) -> Result<Value, String> {
    scope_to_tile(&state, "aiUsage", tile.as_deref(), || {
        ai_usage_unscoped(&state)
    })
}

/// [`ai_usage`] without a tile: the whole source, as the dashboard reads it.
fn ai_usage_unscoped(state: &App) -> Value {
    // The plan opt-ins, read here rather than by the poller: switching one off
    // must hide its row on this frame, not after the next pass drops it.
    let plans = plan_inputs(&state.store);
    let now = panel::now_unix();
    // Claude Code's status-line figures stand in for a plan read that Anthropic
    // is refusing, so they are read as the panel is built, not as it was last
    // polled: the status line writes them whenever it runs.
    plan_usage::refresh_status_line(
        &state.usage,
        plans.claude,
        data_dir(&state.store).as_deref(),
        now,
    );
    let payload = {
        let panel = state.usage.lock().expect("usage state poisoned");
        usage::ai_usage_view(&panel, plans, now)
    };
    FIRST_AI_USAGE_REQUEST.call_once(|| {
        let plans = payload["plans"].as_array().map_or(0, Vec::len);
        let apis = payload["apis"].as_array().map_or(0, Vec::len);
        eprintln!(
            "ai_usage: first frontend request ({plans} plan section(s), {apis} API spend section(s))"
        );
    });
    payload
}

/// Guards the Services panel's counterpart to [`FIRST_REQUEST`].
static FIRST_SERVICES_REQUEST: std::sync::Once = std::sync::Once::new();

#[tauri::command]
fn services(tile: Option<String>, state: tauri::State<'_, Arc<App>>) -> Result<Value, String> {
    scope_to_tile(&state, "services", tile.as_deref(), || {
        services_unscoped(&state)
    })
}

/// [`services`] without a tile: the whole source, as the dashboard reads it.
fn services_unscoped(state: &App) -> Value {
    let added = state
        .store
        .lock()
        .expect("store poisoned")
        .settings()
        .service_health_enabled;
    let payload = {
        let statuses = state.services.lock().expect("services poisoned");
        services::view(&statuses, added)
    };
    FIRST_SERVICES_REQUEST.call_once(|| {
        // The row count leads, because `trailing` is deliberately empty when
        // there are none: a smoke line reading `services: first frontend
        // request ()` would say nothing about whether the boundary carried the
        // call, which is the only thing it exists to establish.
        eprintln!(
            "services: first frontend request ({} vendor(s){})",
            payload["rows"].as_array().map_or(0, Vec::len),
            match payload["trailing"].as_str().unwrap_or_default() {
                "" => String::new(),
                trailing => format!(", {trailing}"),
            }
        );
    });
    payload
}

/// Guards the Azure Cost panel's counterpart to [`FIRST_REQUEST`].
static FIRST_AZURE_REQUEST: std::sync::Once = std::sync::Once::new();

#[tauri::command]
fn azure_cost(tile: Option<String>, state: tauri::State<'_, Arc<App>>) -> Result<Value, String> {
    scope_to_tile(&state, "azureCost", tile.as_deref(), || {
        azure_cost_unscoped(&state)
    })
}

/// [`azure_cost`] without a tile: the whole source, as the dashboard reads it.
fn azure_cost_unscoped(state: &App) -> Value {
    let budget = {
        let store = state.store.lock().expect("store poisoned");
        store.settings().azure_monthly_budget_usd
    };
    // The operator's cadence for this panel, read at render time like the budget
    // above and for the same reason: it is what both staleness judgements are
    // measured against, and a shortened interval must re-date the card now
    // rather than on the next four-hour cycle.
    let cadence_secs = panel_interval(&state.store, PanelInterval::AzureCost).as_secs();
    let payload = {
        let panel = state.azure.lock().expect("azure state poisoned");
        azure::view(&panel, budget, cadence_secs, panel::now_unix())
    };
    FIRST_AZURE_REQUEST.call_once(|| {
        // A headline exists only once a read has landed, so this separates "the
        // round-trip worked and there is data" from "the round-trip worked and
        // the panel is in one of its message states" — both are a pass for the
        // boundary, and the smoke test in app/README.md says which is which.
        let has_headline = !payload["headline"].is_null();
        eprintln!("azure_cost: first frontend request (headline: {has_headline})");
    });
    payload
}

#[tauri::command]
fn actions_billing(
    tile: Option<String>,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    actions_billing_read(&state, tile.as_deref())
}

/// What the `actions_billing` command answers. Only a tile's Full view names
/// its tile (`tileArgs` in dashboard.js), so a read with one is the one that
/// keeps the daily trend (#771); `for_read` removes it from a read that names no
/// tile, such as the boot read made before dashboard.js loads. `None` is not the
/// overview's read: the overview never calls this command (its rows come from
/// `actions_billing_unscoped`, and none carries the trend).
fn actions_billing_read(state: &App, tile: Option<&str>) -> Result<Value, String> {
    let full_view = tile.is_some();
    scope_to_tile(state, "actionsBilling", tile, || {
        actions_billing::for_read(actions_billing_unscoped(state), full_view)
    })
}

/// [`actions_billing`] without a tile: the whole source, as the dashboard reads
/// it (which paints no trend). The cadence is read at render time, like Azure's,
/// so a save re-dates the card in the same response.
fn actions_billing_unscoped(state: &App) -> Value {
    let cadence_secs = panel_interval(&state.store, PanelInterval::ActionsBilling).as_secs();
    // The Billing alerts are read here, at view time, and the store lock is
    // released before the state's is taken: a save re-flags the tile in the same
    // response, without waiting for a poll, and the two locks are never held
    // together.
    let alerts = state
        .store
        .lock()
        .expect("store poisoned")
        .settings()
        .actions_billing_alerts
        .clone();
    let panel = state
        .actions_billing
        .lock()
        .expect("actions billing state poisoned");
    actions_billing::view(&panel, &alerts, cadence_secs, panel::now_unix())
}

/// Saves Configure's **Billing alerts** (the spike multiple and floor, and the
/// self-hosted repo list) and answers with the re-rendered dashboard, so the tile
/// is re-flagged in the same frame. Saved on the change and outside the
/// dashboard's undo history: the settings judge every Actions billing tile, not
/// the one being configured. A refused value says why and saves nothing.
#[tauri::command]
fn actions_billing_save_alerts(
    alerts: Value,
    width: f64,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    actions_billing::save_alerts(&mut state.store.lock().expect("store poisoned"), &alerts)?;
    Ok(dashboard_view(width, state))
}

// MARK: the OpenClaw panel
//
// The one subsystem here that is **not** a poll loop. Every other panel asks
// its source on a cadence; this one holds a WebSocket open and is written as
// frames arrive, which is why its state carries no "last polled" clock and its
// payload carries no staleness footer — the connection line is the answer.
//
// What *is* a loop is reconnecting. `crates/openclaw`'s `Backoff` paces it, and
// the two cases it separates are the point: an ordinary drop escalates
// exponentially, while a pending device approval waits on a fixed, quiet timer,
// because hammering a gateway that is waiting on a human helps nobody and
// floods both logs.

/// The gateway URL and bearer token, re-read every pass.
///
/// Re-read rather than captured at startup for the same reason the Usage loop
/// re-reads its credentials: that is what makes a Settings edit apply without a
/// relaunch. An unreadable credential store yields `None` here — a bearer token
/// is optional, and refusing to connect because the keychain hiccuped would be
/// worse than trying without it and letting the gateway decide.
fn openclaw_config(app: &App) -> (String, Option<String>) {
    let url = {
        let store = app.store.lock().expect("store poisoned");
        store.settings().openclaw_gateway_url.trim().to_owned()
    };
    let token = match read_credential(&*app.credentials, SecretKey::OpenClawBearerToken) {
        Credential::Present(token) => Some(token),
        Credential::Absent | Credential::Unreadable => None,
    };
    (url, token)
}

/// The OpenClaw session loop: connect, stream, reconnect.
///
/// The reducer is created once per *gateway*, not once per session. A dropped
/// socket says nothing new about the farm, so reconnecting keeps the agent rows
/// on screen; pointing at a different gateway invalidates every one of them, so
/// that resets both the reducer and the published sections.
async fn openclaw_loop(app: Arc<App>) {
    let mut backoff = openclaw::Backoff::new();
    let mut reducer = openclaw::SnapshotReducer::new();
    let mut identity: Option<openclaw::DeviceIdentity> = None;
    let mut current_url: Option<String> = None;

    loop {
        let (url, token) = openclaw_config(&app);
        if current_url.as_deref() != Some(url.as_str()) {
            if current_url.is_some() {
                reducer = openclaw::SnapshotReducer::new();
                app.openclaw
                    .lock()
                    .expect("openclaw state poisoned")
                    .forget_sections();
            }
            current_url = Some(url.clone());
            // A deliberate change is not a failure, so the next attempt starts
            // at the floor rather than inheriting the previous gateway's
            // escalation.
            backoff.reset();
        }

        if url.is_empty() {
            // Idle, not disconnected: nothing was attempted, so the panel shows
            // the Settings hint rather than a failure nobody caused.
            app.openclaw.lock().expect("openclaw state poisoned").idle();
            app.openclaw_wake.notified().await;
            continue;
        }

        // Minted at most once per process, and only once a gateway is actually
        // configured: generating a device key on a machine that never connects
        // would leave an unapprovable fingerprint in the keychain.
        if identity.is_none() {
            // Bound to a `let` so the borrow of the credential store ends on
            // this line. Holding it into the match below would carry a
            // `!Sync` reference across the awaits in its arms, which makes the
            // whole loop un-spawnable — and the compiler says so a hundred
            // lines away from the cause.
            let loaded = openclaw::load_or_create(&openclaw::DeviceKeys(app.credentials.as_ref()));
            match loaded {
                Ok(loaded) => {
                    if let Some(e) = loaded.persist_error {
                        // Non-fatal by design: the identity works for this run,
                        // it just will not survive a relaunch — which beats
                        // refusing to connect. The error names the account and
                        // carries no key material.
                        eprintln!("openclaw: could not persist the device key: {e}");
                    }
                    if loaded.generated {
                        eprintln!(
                            "openclaw: generated device identity {} — approve it on the gateway to pair",
                            loaded.identity.device_id()
                        );
                    }
                    app.openclaw
                        .lock()
                        .expect("openclaw state poisoned")
                        .set_device_id(loaded.identity.device_id());
                    identity = Some(loaded.identity);
                }
                Err(e) => {
                    // The platform RNG refused. Pairing is impossible until it
                    // does not, and substituting a weak key would be worse.
                    eprintln!("openclaw: {e}");
                    app.openclaw
                        .lock()
                        .expect("openclaw state poisoned")
                        .disconnected("could not create a device key");
                    app.openclaw_wake.notified().await;
                    continue;
                }
            }
        }
        let Some(device) = identity.clone() else {
            continue;
        };

        // The session is raced against the wake so an edit lands *now*. A
        // healthy socket never returns on its own, so without this a new
        // gateway URL would apply only after the old gateway happened to drop.
        let outcome = tokio::select! {
            outcome = openclaw::run_session(
                &app.openclaw,
                &mut reducer,
                &url,
                token,
                device,
                // The gateway's `version` is a WIRE field with a required
                // string, so an underivable version becomes the literal
                // "unknown" rather than an omitted key. Making it optional is a
                // protocol change, and this repo lands wire changes on their
                // own — a UI version fix is not the place. "unknown" is at
                // least an honest claim; `0.1.0`, which this sent until now,
                // was not.
                settings::VERSION.unwrap_or("unknown"),
            ) => outcome,
            () = app.openclaw_wake.notified() => continue,
        };

        let delay = backoff.delay_after(outcome);
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            () = app.openclaw_wake.notified() => backoff.reset(),
        }
    }
}

/// Restarts the OpenClaw session. Cheap and idempotent: a wake with no session
/// waiting is remembered, so a save that lands between sessions is not lost.
fn wake_openclaw(app: &App) {
    app.openclaw_wake.notify_one();
}

/// Guards the OpenClaw panel's counterpart to [`FIRST_REQUEST`].
static FIRST_OPENCLAW_REQUEST: std::sync::Once = std::sync::Once::new();

#[tauri::command]
fn openclaw(tile: Option<String>, state: tauri::State<'_, Arc<App>>) -> Result<Value, String> {
    scope_to_tile(&state, "openclawAgents", tile.as_deref(), || {
        openclaw_unscoped(&state)
    })
}

/// [`openclaw`] without a tile: the whole source, as the dashboard reads it.
fn openclaw_unscoped(state: &App) -> Value {
    let payload = {
        let panel = state.openclaw.lock().expect("openclaw state poisoned");
        openclaw::view(panel.snapshots())
    };
    FIRST_OPENCLAW_REQUEST.call_once(|| {
        // The trailing label is the panel's own one-line summary, so it says
        // both that the round-trip worked and which state the session is in —
        // and it can never contain a token: `trailing` is built from counts and
        // connection states only.
        let trailing = payload["trailing"].as_str().unwrap_or_default();
        eprintln!("openclaw: first frontend request (trailing: {trailing:?})");
    });
    payload
}

// MARK: the Settings command surface
//
// All app-defined commands, which Tauri's ACL permits without a grant — so
// this whole surface adds nothing to `capabilities/default.json`, and its
// `permissions` stays empty. That is also the reason Settings is an in-app
// view rather than a second window: a window would need
// `core:webview:allow-create-webview-window` (or `core:default`) granted to
// the webview, widening exactly the seam that has no automated coverage
// (#123). See `app/README.md`.

/// Guards the settings surface's counterpart to [`FIRST_REQUEST`].
static FIRST_SETTINGS_REQUEST: std::sync::Once = std::sync::Once::new();

#[tauri::command]
fn settings_view(
    route: Option<settings::ConnectionRoute>,
    state: tauri::State<'_, Arc<App>>,
) -> Value {
    let mut payload = settings_payload(&state);
    if let Some(route) = route {
        let store = state.store.lock().expect("store poisoned");
        let rows = payload["connections"]["rows"].as_array();
        payload["connectionRoute"] =
            settings::view_route(&route, store.data(), rows.map_or(&[], Vec::as_slice));
    }
    // The same terminal-side signal `cockpit` prints, for the same reason:
    // every way this surface can be broken from outside Rust -- a rejected
    // ACL, an unregistered command, a script error in settings.js -- looks
    // identical from in here (this never runs), and the smoke test has to be
    // runnable on a machine whose screen you cannot see. Opening Settings is
    // one click, so this is the whole verification of the new command surface.
    FIRST_SETTINGS_REQUEST.call_once(|| {
        let hosts = payload["hosts"]["rows"].as_array().map_or(0, Vec::len);
        let repos = payload["portfolio"]["rows"].as_array().map_or(0, Vec::len);
        eprintln!("settings: first frontend request ({hosts} host(s), {repos} repo(s))");
    });
    payload
}

/// Saves the shared CPU/RAM limits (`host_id` null) or one machine's override
/// from the Machines tile's Configure, and answers with the re-rendered
/// dashboard. Saved on the click and outside the dashboard's undo history:
/// the limits judge every Machines tile, Detail and the Full view, not the tile
/// being configured. Rendering reads them every second; no poller or history is
/// reset. Null `thresholds` resets the shared defaults or removes the override.
#[tauri::command]
fn machine_save_alerts(
    host_id: Option<String>,
    thresholds: Option<Value>,
    width: f64,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    machine_alerts::save(
        &mut state.store.lock().expect("store poisoned"),
        host_id.as_deref(),
        thresholds.as_ref(),
    )?;
    Ok(dashboard_view(width, state))
}

#[tauri::command]
fn machine_acknowledge_warning(
    host_id: String,
    metric: store::machine_alerts::MachineMetric,
    acknowledged: bool,
    width: f64,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    machine_alerts::acknowledge(
        &mut state.store.lock().expect("store poisoned"),
        &host_id,
        metric,
        acknowledged,
    ).map_err(|_| "Could not save the warning acknowledgement. Check that the machine still exists and your settings can be saved, then try again.".to_owned())?;
    Ok(dashboard_view(width, state))
}

/// Hides or unhides one volume on one machine from the dashboard's Detail, and
/// answers with the re-rendered dashboard so the tile, its Disk meter and
/// attention change in the same frame as the table.
#[tauri::command]
fn machine_set_volume_hidden(
    host_id: String,
    mount: String,
    hidden: bool,
    width: f64,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    volumes::set_hidden(
        &mut state.store.lock().expect("store poisoned"),
        &host_id,
        &mount,
        hidden,
    )
    .map_err(|error| format!("Could not save the volume change: {error}"))?;
    Ok(dashboard_view(width, state))
}

/// Applies one edit to the runner group labels and saves it, from a GitHub Runners
/// tile's Configure. Saved on the click and outside the dashboard's undo
/// history: the list is shared by every GitHub Runners tile, Detail and the Full
/// view, not a property of the tile being configured. No poll is woken: the
/// `runners` command reads the list on every request, so this very response
/// is regrouped.
fn edit_runner_group_labels(
    state: &tauri::State<'_, Arc<App>>,
    next: impl FnOnce(&[String]) -> Result<Vec<String>, String>,
) -> Result<(), String> {
    let mut store = state.store.lock().expect("store poisoned");
    let labels = next(store.runner_group_labels())?;
    runner_groups::save(&mut store, labels)
}

#[tauri::command]
fn runner_group_label_add(
    label: String,
    width: f64,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    edit_runner_group_labels(&state, |listed| {
        let label = runner_groups::validated_label(&label, listed)?;
        Ok(listed.iter().cloned().chain([label]).collect())
    })?;
    Ok(dashboard_view(width, state))
}

#[tauri::command]
fn runner_group_label_remove(
    label: String,
    width: f64,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    edit_runner_group_labels(&state, |listed| runner_groups::removed(listed, &label))?;
    Ok(dashboard_view(width, state))
}

#[tauri::command]
fn runner_group_label_move(
    label: String,
    up: bool,
    width: f64,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    edit_runner_group_labels(&state, |listed| runner_groups::moved(listed, &label, up))?;
    Ok(dashboard_view(width, state))
}

/// Cuts short the sleep of the one loop whose cadence just changed.
///
/// Exhaustive over [`PanelInterval`], so a further settable panel cannot be added
/// with a control that writes a cadence nothing acts on until the *old* one
/// elapses — four hours, on the Azure row, which is indistinguishable from the
/// setting doing nothing. The loops re-read the store every pass ([#301]), so
/// the wake is what makes the change apply *now* rather than next tick.
///
/// The usage wake is deliberately **not** forced onto its provider half: the
/// loop recomputes whether a provider pass is due from the cadence it just
/// re-read, so a wake applies the new rhythm without spending three vendor
/// requests to learn nothing new.
///
/// [#301]: https://github.com/Sassy-Dog/solador/issues/301
fn wake_panel(app: &App, panel: PanelInterval) {
    // Every loop's wake is a plain `notify_one`. The usage wake is deliberately
    // not forced onto its provider half: a cadence change spends no vendor
    // request, which is why this does not go through `wake_usage`.
    wake_notify(app, wake_target(panel)).notify_one();
}

/// The `Notify` each target's loop sleeps on. A function of its own so a test
/// can hold each target to its own field: `wake_target` being right does not
/// help if the arm below it wakes a neighbour.
fn wake_notify(app: &App, target: WakeTarget) -> &tokio::sync::Notify {
    match target {
        WakeTarget::Containers => &app.containers_wake,
        WakeTarget::GitHub => &app.github_wake,
        WakeTarget::Services => &app.services_wake,
        WakeTarget::Usage => &app.usage_wake,
        WakeTarget::Azure => &app.azure_wake,
        WakeTarget::ActionsBilling => &app.actions_billing_wake,
        WakeTarget::Crons => &app.crons_wake,
        WakeTarget::PlanUsage => &app.plan_usage_wake,
    }
}

/// The loops a cadence save can wake: one value per loop, not per cadence,
/// because the two Usage cadences share a loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WakeTarget {
    Containers,
    GitHub,
    Services,
    Usage,
    Azure,
    ActionsBilling,
    Crons,
    PlanUsage,
}

/// Which loop a cadence's save wakes. Pure so a test can pin it: the match in
/// [`wake_panel`] being exhaustive proves every cadence is *handled*, not that
/// `Services` does not wake the GitHub loop.
fn wake_target(panel: PanelInterval) -> WakeTarget {
    match panel {
        PanelInterval::Containers => WakeTarget::Containers,
        PanelInterval::GitHub => WakeTarget::GitHub,
        PanelInterval::Services => WakeTarget::Services,
        PanelInterval::ClaudeRollups | PanelInterval::UsageProviders => WakeTarget::Usage,
        PanelInterval::AzureCost => WakeTarget::Azure,
        PanelInterval::ActionsBilling => WakeTarget::ActionsBilling,
        PanelInterval::Crons => WakeTarget::Crons,
        PanelInterval::PlanUsage => WakeTarget::PlanUsage,
    }
}

/// Hands the staleness windows cached in panel state (GitHub, Claude rollups,
/// Services) the cadence the store holds *now*.
///
/// Every other cadence-following footer reads its cadence at render time and
/// needs no sync: Containers (`containers_view_in`, #633), Azure Cost
/// (cadence + 1h), the plan limits (twice the cadence), and, since #635, Sentry
/// Crons (`crons_unscoped`) and the metered Usage providers (`usage_unscoped`),
/// whose window is 1.5 cycles of each panel's own cadence.
///
/// The loops call it at the top of each pass, and `panel_interval_save` /
/// `_clear` call it before they re-render, so a shortened cadence does not
/// leave the previous pass's window on screen (a reading fresh under 300s read
/// stale under the new 30s, and Fleet Down `Unknown`, until the woken pass got
/// round to it). The render-time readers above are not set here.
fn sync_cadences(
    store: &Mutex<Store>,
    github: &Mutex<GitHubState>,
    usage: &Mutex<UsageState>,
    services: &Mutex<services::ServiceStatuses>,
) {
    let secs = |panel| panel_interval(store, panel).as_secs();
    github
        .lock()
        .expect("github state poisoned")
        .set_cadence_secs(secs(PanelInterval::GitHub));
    usage
        .lock()
        .expect("usage state poisoned")
        .set_claude_cadence_secs(secs(PanelInterval::ClaudeRollups));
    services
        .lock()
        .expect("services poisoned")
        .set_cadence_secs(secs(PanelInterval::Services));
}

fn sync_app_cadences(app: &App) {
    sync_cadences(&app.store, &app.github, &app.usage, &app.services);
}

/// One panel's poll cadence, from the Configure of a tile of that source.
///
/// **Refused, not clamped.** A value under the panel's floor writes nothing and
/// comes back as an error carrying [`store::settings::IntervalRejection::user_message`]
/// — which names the panel, its floor, why that floor exists and what was asked
/// for. Storing the floor instead would leave an operator looking at a number
/// they did not choose, on a setting whose whole point is that the cadence is
/// theirs.
///
/// The floor is enforced here rather than in the webview, and again on read in
/// [`store::settings::Settings::panel_interval_secs`], because on the Azure
/// panel a bypassed floor is a spend decision. The webview checks nothing.
///
/// What the operator typed arrives as text and is read here, on the ladder
/// `interval_label` prints (#860): text that is not a duration is refused in
/// Rust's words (`IntervalRejection::Unreadable`), and the count is read with
/// checked arithmetic into a `u64`, so a value over the largest storable cadence
/// is refused through `IntervalRejection::AboveCeiling` rather than failing in
/// the IPC decoder in serde's words (#649).
///
/// Saved on the click and outside the dashboard's undo history (#614): the
/// cadence is the source's, shared by every tile of it and the Full view.
#[tauri::command]
fn panel_interval_save(
    panel: String,
    text: String,
    width: f64,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    panel_interval_save_text_in(&state, &panel, &text)?;
    Ok(dashboard_view(width, state))
}

/// The command's body, over a plain `&App` so a test can drive it: the typed
/// text goes through [`PanelInterval::check_text`], so its refusals are the
/// store's own.
fn panel_interval_save_text_in(app: &App, panel: &str, text: &str) -> Result<(), String> {
    let kind = PanelInterval::parse(panel).ok_or("Skipped \u{2014} unknown panel.")?;
    let secs = kind.check_text(text).map_err(|r| r.user_message())?;
    store_panel_interval(app, kind, secs)
}

/// The seconds-based core, for the tests that drive a number.
#[cfg(test)]
fn panel_interval_save_in(app: &App, panel: &str, secs: u64) -> Result<(), String> {
    let kind = PanelInterval::parse(panel).ok_or("Skipped \u{2014} unknown panel.")?;
    let secs = kind.check_secs(secs).map_err(|r| r.user_message())?;
    store_panel_interval(app, kind, secs)
}

/// Stores a cadence that has passed `check_secs` / `check_text`.
fn store_panel_interval(app: &App, kind: PanelInterval, secs: u32) -> Result<(), String> {
    {
        let mut store = app.store.lock().expect("store poisoned");
        let previous = store.settings().panel_intervals.clone();
        let outcome = store.settings_mut().set_panel_interval_secs(kind, secs);
        debug_assert!(
            !outcome.was_clamped(),
            "a value that passed check_secs must be stored as asked"
        );
        if let Err(error) = store.save() {
            store.settings_mut().panel_intervals = previous;
            return Err(format!("Could not save the poll cadence: {error}"));
        }
    }
    // Before the re-render below, so its footers judge staleness by the saved
    // cadence and not the previous pass's.
    sync_app_cadences(app);
    wake_panel(app, kind);
    Ok(())
}

/// Forget one panel's cadence override.
///
/// Not the same as setting it *to* the default: this restores "never
/// configured", so the panel follows its constant if that ever moves. The
/// control's status line is what makes the two distinguishable on screen.
#[tauri::command]
fn panel_interval_clear(
    panel: String,
    width: f64,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    panel_interval_clear_in(&state, &panel)?;
    Ok(dashboard_view(width, state))
}

/// The command's body, over a plain `&App` so a test can drive it.
fn panel_interval_clear_in(app: &App, panel: &str) -> Result<(), String> {
    let kind = PanelInterval::parse(panel).ok_or("Skipped \u{2014} unknown panel.")?;
    {
        let mut store = app.store.lock().expect("store poisoned");
        let previous = store.settings().panel_intervals.clone();
        store.settings_mut().clear_panel_interval(kind);
        if let Err(error) = store.save() {
            store.settings_mut().panel_intervals = previous;
            return Err(format!("Could not save the poll cadence: {error}"));
        }
    }
    sync_app_cadences(app);
    wake_panel(app, kind);
    Ok(())
}

/// The crash-reporting opt-in. Its own command, and it saves immediately.
///
/// **Off is applied before the save and regardless of it.** Withdrawing consent
/// is the one instruction here that must not depend on a disk write succeeding;
/// a full disk is not a reason to keep reporting. Opting *in* is the other way
/// round — the consent is recorded only if it persisted, so a failed save
/// cannot leave this session reporting on the strength of a preference the next
/// launch will not find.
///
/// Turning it on still needs a relaunch to do anything, because this only
/// records consent and never starts a client: that is resolved once, at
/// startup. A reporting that started off created none and touched no hub (its
/// `start_with_transport` returns before `sentry::init`), so calling `init`
/// here would make this thread the process hub (a synchronous command runs on
/// the main thread), and every thread that touches a hub afterwards would
/// inherit its client. The Settings payload says so out loud rather than
/// implying the toggle did more than it did — see
/// `crashreport::Reporting::needs_restart`.
#[tauri::command]
fn settings_set_crash_reporting(enabled: bool, state: tauri::State<'_, Arc<App>>) -> Value {
    if !enabled {
        state.crash_reporting.set_consent(false);
    }
    let status = {
        let mut store = state.store.lock().expect("store poisoned");
        store.settings_mut().crash_reporting_enabled = enabled;
        save_status(
            &store,
            if enabled {
                "Crash reporting on. It starts with the next launch."
            } else {
                "Crash reporting off."
            },
        )
    };
    let persisted = status.as_deref().is_some_and(|s| !s.starts_with("Failed"));
    if enabled && persisted {
        state.crash_reporting.set_consent(true);
    }
    settings_response(&state, status)
}

/// The Preferences box that floats the window's size over the page. Saves on
/// the spot; the readout itself rides `settings_view` and `dashboard_view`
/// (`settings::window_size_readout`).
#[tauri::command]
fn settings_set_show_window_size(enabled: bool, state: tauri::State<'_, Arc<App>>) -> Value {
    let status = {
        let mut store = state.store.lock().expect("store poisoned");
        store.settings_mut().show_window_size = enabled;
        save_status(
            &store,
            if enabled {
                "Window size shown."
            } else {
                "Window size hidden."
            },
        )
    };
    settings_response(&state, status)
}

/// Everything a source's steps apply, all at once on Finish.
///
/// Nothing is written before this: Back and Cancel have nothing to undo, and
/// reading another program's sign-in stays behind the operator's Finish.
///
/// `row` is the account the steps were opened on, for a source that has rows
/// (GitHub): absent for an account that does not exist yet, which is created
/// here and nowhere else. `parts` are the ids still ticked, so an empty list is
/// Remove source. `secret`
/// is the key the operator typed, if any; the argument is never logged and goes
/// straight to the credential store. `inputs` are the non-secret values typed on
/// the parts (an organization or team id), by input id, written with the rest.
/// `remove_tiles` are the ids of tiles the operator agreed to remove with the
/// source, sent only when there are any; Rust refuses any that is not a tile
/// this very save leaves with no source (`store::source_save`).
#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn settings_save_source(
    kind: String,
    row: Option<String>,
    parts: Vec<String>,
    secret: Option<String>,
    inputs: Option<std::collections::BTreeMap<String, String>>,
    add_tile: bool,
    remove_tiles: Option<Vec<String>>,
    forget_key: Option<bool>,
    reuse_url: Option<String>,
    state: tauri::State<'_, Arc<App>>,
) -> Value {
    let inputs: Vec<(String, String)> = inputs.unwrap_or_default().into_iter().collect();
    save_source_response_intending(
        &state,
        &kind,
        row.as_deref(),
        &parts,
        secret.as_deref(),
        &inputs,
        add_tile,
        &remove_tiles.unwrap_or_default(),
        store::source_save::SaveIntents {
            forget_key: forget_key.unwrap_or(false),
            reuse_url: reuse_url.as_deref(),
        },
    )
}

/// [`settings_save_source`], apart from the Tauri state so a test can drive the
/// whole command: the save, then the answer, whose payload also refreshes the
/// overview's credential snapshot (#871).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn save_source_response(
    app: &App,
    kind: &str,
    row: Option<&str>,
    parts: &[String],
    secret: Option<&str>,
    inputs: &[(String, String)],
    add_tile: bool,
    remove_tiles: &[String],
) -> Value {
    save_source_response_intending(
        app,
        kind,
        row,
        parts,
        secret,
        inputs,
        add_tile,
        remove_tiles,
        store::source_save::SaveIntents::default(),
    )
}

/// [`save_source_response`] with the operator's intents (#911).
#[allow(clippy::too_many_arguments)]
fn save_source_response_intending(
    app: &App,
    kind: &str,
    row: Option<&str>,
    parts: &[String],
    secret: Option<&str>,
    inputs: &[(String, String)],
    add_tile: bool,
    remove_tiles: &[String],
    intents: store::source_save::SaveIntents<'_>,
) -> Value {
    let outcome = save_source_intending_in(
        app,
        kind,
        row,
        parts,
        secret,
        inputs,
        add_tile,
        remove_tiles,
        intents,
    );
    let saved = outcome.is_ok();
    let status = outcome.unwrap_or_else(|refusal| refusal);
    let mut response = settings_response(app, Some(status));
    response["saved"] = json!(saved);
    response
}

/// [`save_source_removing_in`] for a save that offers no tile for removal.
#[cfg(test)]
fn save_source_with_in(
    app: &App,
    kind: &str,
    row: Option<&str>,
    parts: &[String],
    secret: Option<&str>,
    inputs: &[(String, String)],
    add_tile: bool,
) -> Result<String, String> {
    save_source_removing_in(app, kind, row, parts, secret, inputs, add_tile, &[])
}

/// [`settings_save_source`], apart from the Tauri state so tests can drive it.
/// The table, the refusals and their order, the writes and the rollback are
/// `store::source_save`'s; this only hands it what the shell owns.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn save_source_removing_in(
    app: &App,
    kind: &str,
    row: Option<&str>,
    parts: &[String],
    secret: Option<&str>,
    inputs: &[(String, String)],
    add_tile: bool,
    remove_tiles: &[String],
) -> Result<String, String> {
    save_source_intending_in(
        app,
        kind,
        row,
        parts,
        secret,
        inputs,
        add_tile,
        remove_tiles,
        store::source_save::SaveIntents::default(),
    )
}

/// [`save_source_removing_in`] with the operator's intents (#911).
#[allow(clippy::too_many_arguments)]
fn save_source_intending_in(
    app: &App,
    kind: &str,
    row: Option<&str>,
    parts: &[String],
    secret: Option<&str>,
    inputs: &[(String, String)],
    add_tile: bool,
    remove_tiles: &[String],
    intents: store::source_save::SaveIntents<'_>,
) -> Result<String, String> {
    let saved = store::source_save::save_source_intending(
        &AppSourceSave(app),
        kind,
        row,
        parts,
        secret,
        inputs,
        add_tile,
        remove_tiles,
        intents,
    );
    // A personal part unticked at Finish is dropped now, with any answer for it
    // still in flight, rather than by the woken pass, which an answer could
    // beat. The store lock is released before the usage lock is taken.
    if saved.is_ok() && kind == "copilot" {
        let reads = copilot_personal_reads(app.store.lock().expect("store poisoned").settings());
        app.usage
            .lock()
            .expect("usage state poisoned")
            .copilot_personal_keep_only(reads);
    }
    saved
}

/// [`save_source_with_in`] for the tests of the sources that send no typed input.
#[cfg(test)]
fn save_source_in(
    app: &App,
    kind: &str,
    parts: &[String],
    secret: Option<&str>,
    add_tile: bool,
) -> Result<String, String> {
    save_source_with_in(app, kind, None, parts, secret, &[], add_tile)
}

/// What a save wakes: the poll loops that read the source. A Settings
/// Check wakes these and nothing else, since it changes nothing a status
/// page is derived from.
fn wake_source_loops(app: &App, wake: store::source_save::SourceWake) {
    use store::source_save::SourceWake;
    match wake {
        SourceWake::UsageEverything => wake_usage(app, UsageWake::Everything),
        SourceWake::UsageProviders => wake_usage(app, UsageWake::Providers),
        // One token, two loops: both must hear of a save, or one of them
        // keeps describing the previous token for up to an hour.
        SourceWake::UsageProvidersAndCrons => {
            wake_usage(app, UsageWake::Providers);
            app.crons_wake.notify_one();
        }
        SourceWake::Containers => app.containers_wake.notify_one(),
        // The export location is read on a four-hour rhythm, so without this
        // an operator who has just fixed a typo waits to find out whether it
        // worked. The budget is read at render time and needs no wake.
        SourceWake::Azure => app.azure_wake.notify_one(),
        // The token and organization are read on an hourly rhythm, so
        // without this an operator who has just pasted a token waits to
        // find out whether it worked. The same token also feeds Copilot's
        // organization figures, which the metered loop reads.
        SourceWake::ActionsBillingAndUsageProviders => {
            app.actions_billing_wake.notify_one();
            wake_usage(app, UsageWake::Providers);
        }
        // Accounts are the GitHub pass's identities, so a save that does not
        // reach the loop leaves the panels fetching with the previous set
        // for a full GitHub cadence.
        SourceWake::Accounts => wake_github(app),
        // The URL is what the session connects to, and the bearer token is
        // folded into the signed connect payload, so neither can be swapped on a
        // live socket: the session is torn down and re-handshaked, which is what
        // this wake does. Validation of the URL stays the session's
        // (`upgrade_request`); the save table adds no second rule.
        SourceWake::OpenClaw => wake_openclaw(app),
        SourceWake::StatusPagesOnly => {}
    }
}

/// What `store::source_save` needs from the shell: the app's handles, its
/// dashboard rules, the plan opt-in and the wakes.
struct AppSourceSave<'a>(&'a App);

const fn plan_provider(provider: store::source_save::PlanProvider) -> subscription::Provider {
    match provider {
        store::source_save::PlanProvider::Claude => subscription::Provider::Claude,
        store::source_save::PlanProvider::Codex => subscription::Provider::Codex,
        store::source_save::PlanProvider::Antigravity => subscription::Provider::Antigravity,
    }
}

impl store::source_save::SourceSaveEnv for AppSourceSave<'_> {
    fn store(&self) -> &Mutex<Store> {
        &self.0.store
    }

    fn credentials(&self) -> &dyn CredentialStore {
        &*self.0.credentials
    }

    fn tile_added(
        &self,
        current: &store::DashboardLayout,
        source: &str,
    ) -> Result<Option<store::DashboardLayout>, String> {
        let Some(next) = dashboard::with_source_tile(current, source) else {
            return Ok(None);
        };
        dashboard::validate(&next)?;
        dashboard::check_tile_count(current.tiles.len(), next.tiles.len())?;
        Ok(Some(next))
    }

    fn tiles_removed(
        &self,
        current: &store::DashboardLayout,
        ids: &[String],
    ) -> Result<Option<store::DashboardLayout>, String> {
        let Some(next) = dashboard::without_tiles(current, ids) else {
            return Ok(None);
        };
        dashboard::validate(&next)?;
        Ok(Some(next))
    }

    fn persist_dashboard(
        &self,
        store: &mut Store,
        layout: store::DashboardLayout,
        expected_revision: u64,
    ) -> Result<(), String> {
        persist_dashboard(store, layout, expected_revision).map(drop)
    }

    fn plan_enabled(&self, provider: store::source_save::PlanProvider) -> bool {
        plan_inputs(&self.0.store).enabled(plan_provider(provider))
    }

    fn set_plan(
        &self,
        provider: store::source_save::PlanProvider,
        enabled: bool,
    ) -> Option<String> {
        set_plan_usage(self.0, provider_id(plan_provider(provider)), enabled)
    }

    fn unconfigure_spend(&self, spend: store::source_save::SpendFigure) {
        use store::source_save::SpendFigure;
        // Read and released before the usage lock is taken: the two locks are
        // never held together.
        let copilot_org_on = self
            .0
            .store
            .lock()
            .expect("store poisoned")
            .settings()
            .copilot_org_enabled;
        let mut state = self.0.usage.lock().expect("usage state poisoned");
        match spend {
            SpendFigure::Anthropic => state.anthropic_api_mut().unconfigure(),
            SpendFigure::OpenAi => state.openai_api_mut().unconfigure(),
            // The organization half rides the Actions billing token, so its
            // figure goes when that key does. A half that is still ticked reads
            // an em dash and says why on this frame, rather than vanishing until
            // the woken pass reaches it; one that is not ticked says nothing.
            SpendFigure::CopilotOrg => {
                if copilot_org_on {
                    let half = state.copilot_org_mut();
                    half.note_enabled();
                    half.note_login("");
                    half.needs(COPILOT_NEEDS_BILLING_MESSAGE);
                } else {
                    state.copilot_org_mut().unconfigure();
                }
            }
            SpendFigure::CopilotPersonal => state.copilot_personal_unconfigure(),
        }
    }

    fn wake(&self, wake: store::source_save::SourceWake) {
        wake_source_loops(self.0, wake);
        // Any save can add or remove a watched status page.
        wake_services(self.0);
    }

    /// What removing an account cost, read before it is forgotten: the repos
    /// left unattributed and the organizations no longer watched. The repos are
    /// not rewritten, because re-homing them onto a survivor would invent an
    /// owner; this is the receipt for that, as the card's Delete used to give.
    fn row_removed(&self, store: &Store, row: &store::VendorAccount) -> Option<String> {
        let orphaned = settings::account_removal_impact(store.repos(), row.id);
        let stopped = row.orgs.clone().unwrap_or_default();
        Some(settings::account_removed_status(
            &row.label, &orphaned, &stopped,
        ))
    }
}

/// The command vocabulary [`apply_plan_usage`] takes.
const fn provider_id(provider: subscription::Provider) -> &'static str {
    match provider {
        subscription::Provider::Claude => "claude",
        subscription::Provider::Codex => "codex",
        subscription::Provider::Antigravity => "antigravity",
    }
}

/// One plan opt-in (`provider` is `"claude"` or `"codex"`), applied with the
/// rest of a source's Finish.
///
/// **Off is applied before the save and regardless of it.** The loop reads the
/// in-memory store, so a provider switched off is never read again in this
/// session even if the disk write fails. On is kept only if it persisted, so a
/// failed save cannot leave this session reading a sign-in on the strength of a
/// preference the next launch will not find.
///
/// Either direction resets the provider's in-memory state: off drops its
/// reading, and on starts clean, which is also what un-parks a provider the
/// keychain refused.
///
/// The wake is skipped when the provider was unknown: a refused toggle changed
/// nothing, so there is nothing to re-read.
fn set_plan_usage(app: &App, provider: &str, enabled: bool) -> Option<String> {
    match apply_plan_usage(&app.store, &app.usage, provider, enabled) {
        PlanApply::Skipped(message) => Some(message),
        PlanApply::Applied(status) => {
            app.plan_usage_wake.notify_one();
            status
        }
    }
}

/// What [`apply_plan_usage`] did.
#[derive(Debug)]
enum PlanApply {
    /// The provider name was not one of ours; nothing changed.
    Skipped(String),
    /// The toggle was applied; the save status, if any.
    Applied(Option<String>),
}

impl PlanApply {
    /// The status sentence, whichever way it went.
    #[cfg(test)]
    fn status(self) -> Option<String> {
        match self {
            PlanApply::Skipped(message) => Some(message),
            PlanApply::Applied(status) => status,
        }
    }
}

/// The store-mutate-and-reset step of [`set_plan_usage`], apart from
/// the Tauri state so tests can drive it. The two locks are taken one after the
/// other, never nested.
fn apply_plan_usage(
    store: &Mutex<Store>,
    usage: &Mutex<UsageState>,
    provider: &str,
    enabled: bool,
) -> PlanApply {
    let provider = match provider {
        "claude" => subscription::Provider::Claude,
        "codex" => subscription::Provider::Codex,
        "antigravity" => subscription::Provider::Antigravity,
        _ => return PlanApply::Skipped("Skipped — unknown provider.".into()),
    };
    let set = |store: &mut Store, on: bool| {
        let settings = store.settings_mut();
        match provider {
            subscription::Provider::Claude => settings.claude_plan_usage_enabled = on,
            subscription::Provider::Codex => settings.codex_plan_usage_enabled = on,
            subscription::Provider::Antigravity => settings.antigravity_plan_usage_enabled = on,
        }
    };
    let name = provider.holder();
    let status = {
        let mut store = store.lock().expect("store poisoned");
        set(&mut store, enabled);
        let status = save_status(
            &store,
            match (provider, enabled) {
                (subscription::Provider::Antigravity, true) => {
                    format!("Reading {name} for plan limits.")
                }
                (subscription::Provider::Antigravity, false) => {
                    format!("Stopped reading {name}.")
                }
                (_, true) => format!("Reading {name}'s sign-in for plan limits."),
                (_, false) => format!("Stopped reading {name}'s sign-in."),
            },
        );
        let persisted = status.as_deref().is_some_and(|s| !s.starts_with("Failed"));
        if enabled && !persisted {
            set(&mut store, false);
        }
        status
    };
    usage
        .lock()
        .expect("usage state poisoned")
        .plan_mut(provider)
        .reset();
    PlanApply::Applied(status)
}

/// One org checked or unchecked on one account's runner-org selection.
///
/// Checkbox semantics — saved on the spot, like the crash toggle: a selection
/// is not a draft. A select lands in `Some(vec![org])` even from `None`, and
/// the last deselect leaves `Some(vec![])` — the deliberate "watch nothing",
/// never a fall back to never-configured. An org another account already
/// watches is refused at this gate ([`settings::validated_org`]) rather than
/// tie-broken at poll time.
#[tauri::command]
fn settings_set_account_org(
    id: String,
    org: String,
    selected: bool,
    state: tauri::State<'_, Arc<App>>,
) -> Value {
    account_org_in(&state, &id, &org, selected)
}

/// The body of [`settings_set_account_org`], over a plain `&App` so tests can
/// drive it without a Tauri runtime.
///
/// The store's guard lives only inside [`apply_account_org`], which answers
/// with either a refusal or the saved status. Every `settings_response` call
/// is out here, after the guard has dropped: it locks the store again, and a
/// `std::sync::Mutex` locked twice on one thread deadlocks (#630).
fn account_org_in(app: &App, id: &str, org: &str, selected: bool) -> Value {
    let Ok(id) = Uuid::parse_str(id) else {
        return settings_response(app, Some(UNKNOWN_ACCOUNT_MESSAGE.into()));
    };
    match apply_account_org(app, id, org, selected) {
        Err(refusal) => settings_response(app, Some(refusal)),
        Ok(status) => {
            // The selection is what the runners half of the pass polls, so it
            // has to reach the loop now — an org checked and then watched going
            // nowhere for a full GitHub cadence reads as broken. A refusal
            // changed nothing, so it wakes nothing.
            wake_github(app);
            settings_response(app, status)
        }
    }
}

/// Applies the checkbox under the store's lock. `Err` is a refusal that changed
/// nothing; `Ok` carries the save's status.
fn apply_account_org(
    app: &App,
    id: Uuid,
    org: &str,
    selected: bool,
) -> Result<Option<String>, String> {
    let mut store = app.store.lock().expect("store poisoned");
    let org = if selected {
        settings::validated_org(org, id, store.accounts())?
    } else {
        org.trim().to_owned()
    };
    let Some(account) = store.account_mut(id) else {
        return Err(UNKNOWN_ACCOUNT_MESSAGE.into());
    };
    let orgs = account.orgs.get_or_insert_with(Vec::new);
    if selected {
        if !orgs.iter().any(|watched| watched == &org) {
            orgs.push(org);
        }
    } else {
        orgs.retain(|watched| watched != &org);
    }
    Ok(save_status(&store, "Saved."))
}

#[cfg(test)]
mod account_org_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;
    use store::{MemoryCredentialStore, VendorAccount, VendorKind};

    /// An App built by `new_app`, the constructor startup uses, over a temp-dir
    /// store and an in-memory credential store: nothing here reaches the OS
    /// keychain or the operator's `store.json`, and no poll loop is spawned.
    struct Fixture {
        app: Arc<App>,
        _rt: tokio::runtime::Runtime,
        _dir: tempfile::TempDir,
    }

    fn fixture(accounts: Vec<VendorAccount>) -> Fixture {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut store = Store::open_in(dir.path(), false).expect("open");
        for account in accounts {
            store.upsert_account(account);
        }
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let reporting = start_crash_reporting(&store);
        let app = Arc::new(new_app(
            store,
            MemoryCredentialStore::new(),
            rt.handle().clone(),
            reporting,
        ));
        Fixture {
            app,
            _rt: rt,
            _dir: dir,
        }
    }

    fn account(label: &str, orgs: Option<Vec<&str>>) -> VendorAccount {
        let mut a = VendorAccount::new(VendorKind::GitHub, label, format!("vendor-{label}"));
        a.orgs = orgs.map(|o| o.into_iter().map(str::to_owned).collect());
        a
    }

    /// #863: "Fetch all with…" moves every repo the page lists, onto the
    /// account the operator picked; repos already attributed stay, and the
    /// loop is woken for the move. That the move is all-or-nothing is
    /// `a_failed_fetch_all_save_moves_nothing`'s.
    #[test]
    fn fetch_all_moves_exactly_the_unattributed_repos() {
        let work = account("work", None);
        let other = account("other", None);
        let (work_id, other_id) = (work.id, other.id);
        let f = fixture(vec![work, other]);
        {
            let mut store = f.app.store.lock().unwrap();
            store.upsert_repo(TrackedRepo::new("acme/orphan"));
            let mut gone = TrackedRepo::new("acme/removed");
            gone.account_id = Some(Uuid::from_u128(77));
            store.upsert_repo(gone);
            let mut kept = TrackedRepo::new("acme/kept");
            kept.account_id = Some(other_id);
            store.upsert_repo(kept);
            store.save().expect("seed");
        }
        let v = repos_account_in(&f.app, &work_id.to_string());
        assert_eq!(status(&v), "Moved 2 repos to work.");
        assert_store_free(&f.app);
        assert!(woke(&f));
        let on_disk = Store::open_in(f._dir.path(), false).expect("reopen");
        let owner = |slug: &str| on_disk.repo(slug).expect("repo").account_id;
        assert_eq!(owner("acme/orphan"), Some(work_id));
        assert_eq!(owner("acme/removed"), Some(work_id));
        assert_eq!(owner("acme/kept"), Some(other_id));
        assert!(v["settings"]["accounts"]["unattributed"]
            .as_array()
            .expect("rows")
            .is_empty());
    }

    /// Makes the next `Store::save` fail: the store file's path becomes a
    /// directory, so the atomic rename onto it is refused on every platform
    /// (`break_store_saves`' trick, #623).
    fn break_saves(app: &App) {
        let path = app.store.lock().unwrap().path().to_path_buf();
        let _ = std::fs::remove_file(&path);
        std::fs::create_dir_all(&path).unwrap();
    }

    /// #863: the one save is the whole move. When it fails every repo is back
    /// as it was, in memory and on disk, and nothing is woken.
    #[test]
    fn a_failed_fetch_all_save_moves_nothing() {
        let work = account("work", None);
        let work_id = work.id;
        let f = fixture(vec![work]);
        let gone = Some(Uuid::from_u128(77));
        {
            let mut store = f.app.store.lock().unwrap();
            store.upsert_repo(TrackedRepo::new("acme/orphan"));
            let mut removed = TrackedRepo::new("acme/removed");
            removed.account_id = gone;
            store.upsert_repo(removed);
            store.save().expect("seed");
        }
        break_saves(&f.app);
        let v = repos_account_in(&f.app, &work_id.to_string());
        assert!(status(&v).starts_with("Failed:"), "{}", status(&v));
        assert!(!woke(&f), "a failed save wakes nothing");
        assert_store_free(&f.app);
        {
            let store = f.app.store.lock().unwrap();
            assert_eq!(store.repo("acme/orphan").unwrap().account_id, None);
            assert_eq!(store.repo("acme/removed").unwrap().account_id, gone);
        }
        // The store file was replaced by a directory to break the save; put a
        // good one back by saving a copy of what disk held, then reopen.
        let path = f.app.store.lock().unwrap().path().to_path_buf();
        std::fs::remove_dir_all(&path).unwrap();
        f.app.store.lock().unwrap().save().expect("restored");
        let on_disk = Store::open_in(f._dir.path(), false).expect("reopen");
        assert_eq!(on_disk.repo("acme/orphan").unwrap().account_id, None);
        assert_eq!(on_disk.repo("acme/removed").unwrap().account_id, gone);
    }

    /// An unknown account and an empty list are refused in Rust's words, move
    /// nothing and wake nothing.
    #[test]
    fn fetch_all_refuses_an_unknown_account_and_an_empty_list() {
        let work = account("work", None);
        let work_id = work.id;
        let f = fixture(vec![work]);
        f.app
            .store
            .lock()
            .unwrap()
            .upsert_repo(TrackedRepo::new("acme/orphan"));
        f.app.store.lock().unwrap().save().expect("seed");
        let v = repos_account_in(&f.app, &Uuid::from_u128(5).to_string());
        assert_eq!(status(&v), UNKNOWN_ACCOUNT_MESSAGE);
        let v = repos_account_in(&f.app, "not-a-uuid");
        assert_eq!(status(&v), UNKNOWN_ACCOUNT_MESSAGE);
        assert_eq!(
            f.app
                .store
                .lock()
                .unwrap()
                .repo("acme/orphan")
                .unwrap()
                .account_id,
            None
        );
        assert!(!woke(&f));
        let on_disk = Store::open_in(f._dir.path(), false).expect("reopen");
        assert_eq!(on_disk.repo("acme/orphan").unwrap().account_id, None);

        let _ = repos_account_in(&f.app, &work_id.to_string());
        let again = repos_account_in(&f.app, &work_id.to_string());
        assert_eq!(status(&again), settings::NOTHING_TO_REHOME_MESSAGE);
        assert_store_free(&f.app);
    }

    /// Runs the command body on its own thread and gives it a few seconds, so a
    /// re-entrant lock fails the test with a message instead of hanging the
    /// suite. (A thread stuck on the lock does not stop libtest from exiting.)
    fn run_bounded(app: &Arc<App>, id: &str, org: &str, selected: bool) -> Value {
        let (tx, rx) = mpsc::channel();
        let (app, id, org) = (Arc::clone(app), id.to_owned(), org.to_owned());
        std::thread::spawn(move || {
            let _ = tx.send(account_org_in(&app, &id, &org, selected));
        });
        rx.recv_timeout(Duration::from_secs(5))
            .expect("the command deadlocked or panicked: the store lock was re-entered")
    }

    fn assert_store_free(app: &App) {
        assert!(
            app.store.try_lock().is_ok(),
            "the store lock is still held after the command returned"
        );
    }

    /// Whether `github_wake` holds a pending wake (consuming it).
    fn woke(f: &Fixture) -> bool {
        futures_util::FutureExt::now_or_never(f.app.github_wake.notified()).is_some()
    }

    fn status(v: &Value) -> &str {
        v["status"].as_str().expect("a status")
    }

    /// A loopback port nothing listens on: a plain-HTTP probe is allowed there
    /// and is refused by the OS, which is `Unreachable`.
    fn closed_loopback_port() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr").port().to_string()
    }

    const UNREACHABLE: &str = "✗ unreachable — host down or agent stopped";

    /// #856: Add Host answers with the Test line, and a host that is down is
    /// still saved: the probe is an answer, not a gate.
    #[test]
    fn add_host_to_an_unreachable_port_still_saves_and_says_so() {
        let f = fixture(vec![]);
        let port = closed_loopback_port();
        let status = f
            ._rt
            .block_on(add_host_in(&f.app, "box", "127.0.0.1", &port, "tok", None));
        assert_eq!(status, format!("Added box. {UNREACHABLE}"));
        assert_eq!(f.app.store.lock().unwrap().hosts().len(), 1);
        assert_store_free(&f.app);
    }

    /// No token typed and none stored is the existing "Token needed" row: the
    /// save's sentence alone, nothing probed.
    #[test]
    fn add_host_without_a_token_says_nothing_extra() {
        let f = fixture(vec![]);
        let port = closed_loopback_port();
        let status = f
            ._rt
            .block_on(add_host_in(&f.app, "box", "127.0.0.1", &port, "", None));
        assert_eq!(status, "Added box.");
    }

    /// A save that failed probes nothing: its message is returned as it is.
    #[test]
    fn a_failed_add_probes_nothing() {
        let f = fixture(vec![]);
        let status = f
            ._rt
            .block_on(add_host_in(&f.app, " ", "127.0.0.1", "1", "tok", None));
        assert_eq!(status, "Skipped — name and address are required.");
        assert!(f.app.store.lock().unwrap().hosts().is_empty());
    }

    #[test]
    fn save_host_probes_after_a_successful_save_only() {
        let f = fixture(vec![]);
        let port = closed_loopback_port();
        let rt = &f._rt;
        rt.block_on(add_host_in(&f.app, "box", "127.0.0.1", &port, "tok", None));
        let id = f.app.store.lock().unwrap().hosts()[0].id;
        let saved = rt.block_on(save_host_in(
            &f.app,
            id,
            ("renamed", "127.0.0.1", &port),
            "",
            None,
        ));
        assert_eq!(saved, format!("Saved. {UNREACHABLE}"));
        let refused = rt.block_on(save_host_in(&f.app, id, ("renamed", "", &port), "", None));
        assert!(
            !refused.contains('✗') && !refused.starts_with("Saved."),
            "{refused}"
        );
        let unknown = rt.block_on(save_host_in(
            &f.app,
            Uuid::new_v4(),
            ("x", "127.0.0.1", &port),
            "tok",
            None,
        ));
        assert_eq!(unknown, "Skipped — unknown host.");
    }

    /// A credential store that refuses every string read (`secret`).
    struct Refusing;
    impl CredentialStore for Refusing {
        fn secret(&self, key: SecretKey) -> Result<Option<String>, store::SecretError> {
            Err(store::SecretError::CorruptBlob {
                account: key.account(),
            })
        }
        fn set_secret(&self, _: SecretKey, _: &str) -> Result<(), store::SecretError> {
            Ok(())
        }
        fn delete_secret(&self, _: SecretKey) -> Result<(), store::SecretError> {
            Ok(())
        }
        fn secret_bytes(&self, _: SecretKey) -> Result<Option<Vec<u8>>, store::SecretError> {
            Ok(None)
        }
        fn set_secret_bytes(&self, _: SecretKey, _: &[u8]) -> Result<(), store::SecretError> {
            Ok(())
        }
    }

    /// An unreadable keychain is not "no token": the status says so, in the
    /// poll loop's words, and the host is still saved.
    #[test]
    fn an_unreadable_credential_store_is_said_not_rounded_to_no_token() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in(dir.path(), false).expect("open");
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let reporting = start_crash_reporting(&store);
        let app = new_app(store, Refusing, rt.handle().clone(), reporting);
        let port = closed_loopback_port();
        let status = rt.block_on(add_host_in(&app, "box", "127.0.0.1", &port, "tok", None));
        assert_eq!(
            status,
            format!("Added box. {HOST_TOKEN_UNREADABLE_MESSAGE}")
        );
        let id = app.store.lock().unwrap().hosts()[0].id;
        let saved = rt.block_on(save_host_in(
            &app,
            id,
            ("box", "127.0.0.1", &port),
            "",
            None,
        ));
        assert_eq!(saved, format!("Saved. {HOST_TOKEN_UNREADABLE_MESSAGE}"));
    }

    #[test]
    fn an_org_another_account_watches_is_refused_and_wakes_nothing() {
        let (a, b) = (account("a", Some(vec!["acme"])), account("b", None));
        let b_id = b.id.to_string();
        let f = fixture(vec![a, b]);
        let v = run_bounded(&f.app, &b_id, "acme", true);
        assert_eq!(status(&v), "Skipped — acme is already watched by a.");
        assert_store_free(&f.app);
        assert!(!woke(&f), "a refusal must not wake the GitHub loop");
    }

    #[test]
    fn an_empty_org_is_refused_and_wakes_nothing() {
        let a = account("a", None);
        let id = a.id.to_string();
        let f = fixture(vec![a]);
        let v = run_bounded(&f.app, &id, "  ", true);
        assert_eq!(status(&v), "Skipped — an organization name is required.");
        assert_store_free(&f.app);
        assert!(!woke(&f));
    }

    #[test]
    fn an_unknown_account_is_refused_and_wakes_nothing() {
        let f = fixture(vec![]);
        let v = run_bounded(&f.app, &Uuid::new_v4().to_string(), "acme", true);
        assert_eq!(status(&v), UNKNOWN_ACCOUNT_MESSAGE);
        assert_store_free(&f.app);
        assert!(!woke(&f));
        // And an id that is not a UUID at all.
        let v = run_bounded(&f.app, "not-a-uuid", "acme", true);
        assert_eq!(status(&v), UNKNOWN_ACCOUNT_MESSAGE);
        assert_store_free(&f.app);
    }

    #[test]
    fn a_select_and_a_deselect_both_save_and_wake() {
        let a = account("a", None);
        let id = a.id.to_string();
        let f = fixture(vec![a.clone()]);
        let v = run_bounded(&f.app, &id, " acme ", true);
        assert_eq!(status(&v), "Saved.");
        assert_store_free(&f.app);
        assert!(woke(&f));
        let orgs = |f: &Fixture| {
            f.app
                .store
                .lock()
                .unwrap()
                .account(a.id)
                .unwrap()
                .orgs
                .clone()
        };
        assert_eq!(orgs(&f), Some(vec!["acme".to_owned()]));

        let v = run_bounded(&f.app, &id, "acme", false);
        assert_eq!(status(&v), "Saved.");
        assert_store_free(&f.app);
        assert!(woke(&f));
        assert_eq!(orgs(&f), Some(vec![]));
    }

    /// Holds the store on its own thread and calls `call` there. Passing means
    /// the call panicked (the tripwire fired: the sender dropped). Returning
    /// normally or hanging fails, the latter within the bound rather than
    /// hanging the suite.
    fn tripwire_fires(f: &Fixture, what: &str, call: impl FnOnce(&App) + Send + 'static) {
        let (tx, rx) = mpsc::channel::<()>();
        let app = Arc::clone(&f.app);
        std::thread::spawn(move || {
            let _held = app.store.lock().unwrap();
            call(&app);
            let _ = tx.send(());
        });
        match rx.recv_timeout(Duration::from_secs(5)) {
            Err(mpsc::RecvTimeoutError::Disconnected) => {}
            Ok(()) => panic!("tripwire missing: {what} returned with the store held"),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                panic!("tripwire missing: {what} re-entered the held store without panicking")
            }
        }
    }

    #[test]
    fn answering_while_the_store_is_held_trips_the_wire() {
        let f = fixture(vec![]);
        tripwire_fires(&f, "settings_response", |app| {
            let _ = settings_response(app, None);
        });
    }

    #[test]
    fn panel_interval_while_the_store_is_held_trips_the_wire() {
        let f = fixture(vec![]);
        tripwire_fires(&f, "panel_interval", |app| {
            let _ = panel_interval(&app.store, PanelInterval::GitHub);
        });
    }

    #[test]
    fn plan_inputs_while_the_store_is_held_trips_the_wire() {
        let f = fixture(vec![]);
        tripwire_fires(&f, "plan_inputs", |app| {
            let _ = plan_inputs(&app.store);
        });
    }

    #[test]
    fn reload_hosts_while_the_store_is_held_trips_the_wire() {
        let f = fixture(vec![]);
        tripwire_fires(&f, "reload_hosts", reload_hosts);
    }
}
#[tauri::command]
async fn settings_add_host(
    name: String,
    address: String,
    port: String,
    token: String,
    // The fingerprint of a certificate the operator was shown and **trusted**
    // (#448) — `None` for a host that was never paired, which stays plain HTTP.
    // Only the Trust button's state carries one; the form never sends a typed
    // value, and nothing is pinned by a probe alone.
    tls_fingerprint: Option<String>,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    Ok(add_host_response(
        &state,
        &name,
        &address,
        &port,
        &token,
        tls_fingerprint.as_deref(),
    )
    .await)
}

/// [`settings_add_host`], apart from the Tauri state so a test can drive the
/// whole command.
async fn add_host_response(
    app: &App,
    name: &str,
    address: &str,
    port: &str,
    token: &str,
    tls_fingerprint: Option<&str>,
) -> Value {
    let name = name.trim().to_owned();
    let address = address.trim().to_owned();
    if name.is_empty() || address.is_empty() {
        return settings_response(app, Some("Skipped — name and address are required.".into()));
    }
    let pin = match tls_fingerprint.map(settings::validated_pin) {
        Some(Ok(pin)) => Some(pin),
        Some(Err(reason)) => return settings_response(app, Some(reason.into())),
        None => None,
    };

    let status = add_host_in(app, &name, &address, port, token, pin).await;
    settings_response(app, Some(status))
}

/// [`settings_add_host`] past its argument checks, apart from the Tauri state
/// so a test can drive it: save the row, then answer with the save's sentence
/// and the probe's line ([`settings::host_saved_status`]). A failed save probes
/// nothing, and the probe never undoes a save that happened.
async fn add_host_in(
    app: &App,
    name: &str,
    address: &str,
    port: &str,
    token: &str,
    pin: Option<String>,
) -> String {
    // Scoped so the store lock is gone before the probe awaits.
    let added = {
        let mut store = app.store.lock().expect("store poisoned");
        add_host_connection(
            &mut store,
            app.credentials.as_ref(),
            (name, address, settings::parse_port(port)),
            token,
            pin,
        )
    };
    reload_hosts(app);
    match added {
        Ok(host) => {
            let probe = probe_saved_host(app, host.id).await;
            settings::host_saved_status(&format!("Added {name}."), probe.as_deref())
        }
        Err(message) => message,
    }
}

/// The `/v1/health` line for a host that was just saved, or `None` when there
/// is nothing to ask with: the host is gone, or no token is stored, which is
/// the existing "Token needed" row and says nothing extra. A credential store
/// that will not answer yields the poll loop's own sentence
/// ([`HOST_TOKEN_UNREADABLE_MESSAGE`]) in place of a probe line.
///
/// The same client the Test button builds — [`agent_client`] over the same
/// [`HostKey`] — so the transport rule (a paired host over its pinned
/// certificate, an unpaired one over plain HTTP on loopback or Tailscale only)
/// holds here without a second path. The token is read from the credential
/// store and handed to the client; it is never formatted.
async fn probe_saved_host(app: &App, id: Uuid) -> Option<String> {
    // Scoped so no lock is alive across the await below.
    let key = {
        let store = app.store.lock().expect("store poisoned");
        store.host(id).map(|host| HostKey {
            id: host.id,
            base_url: host.base_url(),
            tls_fingerprint: host.tls_fingerprint.clone(),
        })?
    };
    // `read_credential`, as the poll loop reads it: a store that would not
    // answer is said, never rounded to "no token".
    let token = match read_credential(app.credentials.as_ref(), SecretKey::HostToken(id)) {
        Credential::Present(token) => token,
        Credential::Absent => return None,
        Credential::Unreadable => return Some(HOST_TOKEN_UNREADABLE_MESSAGE.to_owned()),
    };
    let result = agent_client(&key, token).health().await;
    Some(settings::health_result(&result))
}

/// A new host row, saved, with its token stored under the id the store minted.
///
/// Shared by Settings' Add Host and the command-line hand-off (`handoff.rs`),
/// so the two cannot disagree about what adding a host writes. A failed file
/// write takes the row back out: the in-memory store must not hold a host the
/// file does not, or the next unrelated save would quietly persist it. A
/// credential-store failure keeps the row — the operator can re-enter the
/// token, and losing the row too would be the worse outcome — but says so.
/// The token is keyed by the host's id and never reaches the store file.
fn add_host_connection(
    store: &mut Store,
    credentials: &dyn CredentialStore,
    (name, address, port): (&str, &str, u16),
    token: &str,
    pin: Option<String>,
) -> Result<Host, String> {
    let (name, address) = (name.trim(), address.trim());
    if name.is_empty() || address.is_empty() {
        return Err("Skipped — name and address are required.".into());
    }
    let mut host = Host::new(name, address);
    host.port = port;
    host.tls_fingerprint = pin;
    let id = host.id;
    store.upsert_host(host.clone());
    if let Err(error) = store.save() {
        store.remove_host(id);
        return Err(format!("Failed: {error}"));
    }
    if !token.is_empty() {
        if let Err(error) = credentials.set_secret(SecretKey::HostToken(id), token) {
            eprintln!("could not store the token for new host {name} ({id}): {error}");
            return Err(format!(
                "Added {name}, but its token could not be stored. Enter it again in Settings."
            ));
        }
    }
    Ok(host)
}

/// Step one of pairing a host (#448): fetch the certificate its agent presents,
/// **without trusting it**, and report the fingerprint.
///
/// Nothing is stored and no token is sent — `agentclient::probe_certificate`
/// makes one unauthenticated request. The answer is a finding, not a `Result`
/// (`settings::host_probe_answer`): "no TLS" and "couldn't reach" are results
/// the form paints, and the operator's decision to trust is a separate
/// command's argument, made only by pressing Trust.
#[tauri::command]
async fn settings_probe_host_certificate(address: String, port: String) -> Value {
    let address = address.trim().to_owned();
    let port = settings::parse_port(&port);
    let outcome = agentclient::probe_certificate(&address, port).await;
    // The form gets one sentence; the transport's detail (DNS, refused,
    // timeout, a TLS alert) goes to the log, where it cannot reach a panel.
    if let Err(error) = &outcome {
        eprintln!("pairing: probe of {address}:{port} found nothing: {error}");
    }
    settings::host_probe_answer(&address, port, &outcome)
}

#[tauri::command]
async fn settings_save_host(
    id: String,
    name: String,
    address: String,
    port: String,
    token: String,
    // Absent leaves the host's pin exactly as it is. Present **replaces** it
    // with a fingerprint the operator was just shown and trusted (#448) — the
    // Re-pair path — so a plain rename can never touch the pin, and only the
    // Trust button can change it.
    tls_fingerprint: Option<String>,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    let Ok(id) = Uuid::parse_str(&id) else {
        return Ok(settings_response(
            &state,
            Some("Skipped — unknown host.".into()),
        ));
    };
    let status = save_host_in(
        &state,
        id,
        (&name, &address, &port),
        &token,
        tls_fingerprint.as_deref(),
    )
    .await;
    Ok(settings_response(&state, Some(status)))
}

/// [`settings_save_host`] past its id check, apart from the Tauri state so a
/// test can drive it. Same shape as [`add_host_in`]: a failed save probes
/// nothing, and the probe never undoes a save.
async fn save_host_in(
    app: &App,
    id: Uuid,
    fields: (&str, &str, &str),
    token: &str,
    pin: Option<&str>,
) -> String {
    // Scoped so the store lock is gone before the probe awaits.
    let result = {
        let mut store = app.store.lock().expect("store poisoned");
        save_host_connection(&mut store, app.credentials.as_ref(), id, fields, token, pin)
    };
    if result == Ok(true) {
        restart_host_task(app, id);
    }
    reload_hosts(app);
    match result {
        Ok(_) => {
            let probe = probe_saved_host(app, id).await;
            settings::host_saved_status("Saved.", probe.as_deref())
        }
        Err(message) => message,
    }
}

/// Drops host `id`'s poll task, so the next [`reload_hosts`] starts a fresh one.
///
/// Clients retain their token, so a replaced token needs a new client.
/// Replacing it restarts only this host; a rename or another connection's edit
/// keeps every poll and its history.
fn restart_host_task(app: &App, id: Uuid) {
    let mut hosts = app.hosts.lock().expect("poll set poisoned");
    hosts.retain(|host| {
        if host.key.id != id {
            return true;
        }
        host.task.abort();
        false
    });
}

/// A failed file write must retain both the previous host and its credential.
/// A successful ordinary edit never touches the credential store at all.
fn save_host_connection(
    store: &mut Store,
    credentials: &dyn CredentialStore,
    id: Uuid,
    (name, address, port): (&str, &str, &str),
    token: &str,
    pin: Option<&str>,
) -> Result<bool, String> {
    let original = store.host(id).cloned().ok_or("Skipped — unknown host.")?;
    let mut edited = original.clone();
    settings::edit_host(&mut edited, name, address, port)?;
    if let Some(raw) = pin {
        edited.tls_fingerprint = Some(settings::validated_pin(raw)?);
    }
    store.upsert_host(edited);
    if let Err(error) = store.save() {
        store.upsert_host(original);
        return Err(format!("Could not save source: {error}"));
    }
    if token.is_empty() {
        return Ok(false);
    }
    credentials
        .set_secret(SecretKey::HostToken(id), token)
        .map_err(|error| {
            eprintln!("could not replace the host's token: {error}");
            "Source saved, but its token could not be replaced. Try again.".to_owned()
        })?;
    Ok(true)
}

#[tauri::command]
fn settings_set_host_enabled(
    id: String,
    enabled: bool,
    state: tauri::State<'_, Arc<App>>,
) -> Value {
    let Ok(id) = Uuid::parse_str(&id) else {
        return settings_response(&state, Some("Skipped — unknown host.".into()));
    };
    let status = {
        let mut store = state.store.lock().expect("store poisoned");
        match store.host_mut(id) {
            Some(host) => {
                host.enabled = enabled;
                save_status(&store, "Saved.")
            }
            None => Some("Skipped — unknown host.".to_owned()),
        }
    };
    reload_hosts(&state);
    settings_response(&state, status)
}

/// Pause or resume This machine from its row, as [`settings_set_host_enabled`]
/// does a host. The row stays either way (`Settings::set_local_monitoring`);
/// the 1s sampler re-reads the flag every tick, and the containers loop is woken
/// so `docker ps` stops or starts now, as This machine's Finish wakes it.
fn set_local_enabled_in(app: &App, enabled: bool) -> Value {
    let (status, changed) = {
        let mut store = app.store.lock().expect("store poisoned");
        match store.settings_mut().set_local_monitoring(enabled) {
            Ok(()) => (save_status(&store, "Saved."), true),
            Err(refusal) => (Some(refusal.to_owned()), false),
        }
    };
    if changed {
        app.containers_wake.notify_one();
    }
    settings_response(app, status)
}

#[tauri::command]
fn settings_set_local_enabled(enabled: bool, state: tauri::State<'_, Arc<App>>) -> Value {
    set_local_enabled_in(&state, enabled)
}

/// What a host's removal says. The confirm promised its token would be deleted,
/// so a delete that failed is said, not reported as plain success.
fn removed_host_status(name: &str, token_kept: bool) -> String {
    if token_kept {
        format!("Removed {name}, but its token could not be deleted from the credential store.")
    } else {
        format!("Removed {name}.")
    }
}

#[tauri::command]
fn settings_remove_host(id: String, state: tauri::State<'_, Arc<App>>) -> Value {
    remove_host_response(&state, &id)
}

/// [`settings_remove_host`], apart from the Tauri state so a test can drive the
/// whole command.
fn remove_host_response(app: &App, id: &str) -> Value {
    let Ok(id) = Uuid::parse_str(id) else {
        return settings_response(app, Some("Skipped — unknown host.".into()));
    };
    let status = {
        let mut store = app.store.lock().expect("store poisoned");
        match store.remove_host(id) {
            Some(host) => {
                // The store deliberately does not touch the credential store,
                // so deleting the token is this layer's job -- and it happens
                // whatever the file write does, or a re-added host would
                // inherit a stranger's token.
                let token_kept = match app.credentials.delete_secret(SecretKey::HostToken(id)) {
                    Ok(()) => false,
                    Err(e) => {
                        eprintln!("could not delete the host's token: {e}");
                        true
                    }
                };
                save_status(&store, removed_host_status(&host.name, token_kept))
            }
            None => Some("Skipped — unknown host.".to_owned()),
        }
    };
    reload_hosts(app);
    settings_response(app, status)
}

// MARK: the container group rules editor
//
// Four commands over one persisted list, and every one of them is a
// read-modify-write of the *whole* list under the store's lock. That is the
// port of the original's re-read-on-access bindings: nothing here trusts a client-side
// copy of the rules, so two edits in flight against the same row cannot clobber
// each other's other fields.
//
// **None of them wakes a loop, on purpose.** The rules are read at *render*
// time by the `containers` command (and by `poll_containers`, for presence), so
// an edit is visible on the panel's very next 10s tick with no fetch involved --
// exactly like the Sentry quota and the Azure budget. A wake here would spend a
// full pass of `docker ps` invocations to change nothing.

/// Applies one edit to the container group rules and saves it, from a
/// Containers tile's Configure. Saved on the click and outside the dashboard's
/// undo history: the list is shared by every Containers tile and the Full view,
/// not a property of the tile being configured (#613). A save that fails puts
/// the previous list back, so memory never claims what disk does not hold.
fn edit_container_rules(
    state: &tauri::State<'_, Arc<App>>,
    edit: impl FnOnce(&mut Vec<ContainerGroupRule>) -> Result<(), String>,
) -> Result<(), String> {
    let mut store = state.store.lock().expect("store poisoned");
    let previous = store.container_rules().to_vec();
    let mut rules = previous.clone();
    edit(&mut rules)?;
    store.set_container_rules(rules);
    if let Err(error) = store.save() {
        store.set_container_rules(previous);
        return Err(format!("Could not save the container rules: {error}"));
    }
    Ok(())
}

#[tauri::command]
fn container_rule_add(width: f64, state: tauri::State<'_, Arc<App>>) -> Result<Value, String> {
    edit_container_rules(&state, |rules| {
        rules.push(settings::new_rule());
        Ok(())
    })?;
    Ok(dashboard_view(width, state))
}

/// One field of one rule.
///
/// Deliberately *not* a whole-row write: the frontend sends the field that
/// changed and nothing else, so the value in every other field of that row is
/// whatever is on disk rather than whatever the last render happened to paint.
#[tauri::command]
fn container_rule_set(
    index: usize,
    field: String,
    value: String,
    width: f64,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    let field = settings::RuleField::parse(&field)
        .ok_or_else(|| "Skipped \u{2014} unknown rule field.".to_owned())?;
    edit_container_rules(&state, |rules| {
        settings::apply_rule_edit(rules, index, field, &value)
    })?;
    Ok(dashboard_view(width, state))
}

/// Swaps one rule with its neighbour: position is priority, so this changes
/// what the Containers panel shows on its next tick (#832). Saved on the click
/// like its siblings, outside Undo and the tile's Apply, and wakes no loop.
#[tauri::command]
fn container_rule_move(
    index: usize,
    up: bool,
    width: f64,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    edit_container_rules(&state, |rules| settings::move_rule(rules, index, up))?;
    Ok(dashboard_view(width, state))
}

#[tauri::command]
fn container_rule_remove(
    index: usize,
    width: f64,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    edit_container_rules(&state, |rules| {
        if index >= rules.len() {
            return Err("Skipped \u{2014} unknown rule.".to_owned());
        }
        rules.remove(index);
        // An emptied list is respected as an emptied list, never re-seeded:
        // `Store::set_container_rules` writes `Some(vec![])`, which the loader
        // reads back as "the user cleared every rule" rather than "never
        // configured". Deleting the last rule and relaunching must not bring
        // the seeded three back.
        Ok(())
    })?;
    Ok(dashboard_view(width, state))
}

/// The Test button: one `/v1/health` probe, rendered as the original result line.
#[tauri::command]
async fn settings_test_host(
    id: String,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    let uuid = Uuid::parse_str(&id).map_err(|_| "unknown host".to_owned())?;
    // Scoped so no lock is alive across the await below — the guard is not
    // `Send`, so this is enforced by the compiler rather than by care.
    let key = {
        let store = state.store.lock().expect("store poisoned");
        store
            .host(uuid)
            .map(|host| HostKey {
                id: host.id,
                base_url: host.base_url(),
                tls_fingerprint: host.tls_fingerprint.clone(),
            })
            .ok_or_else(|| "unknown host".to_owned())?
    };
    let token = state
        .credentials
        .secret(SecretKey::HostToken(uuid))
        .unwrap_or_default()
        .unwrap_or_default();

    let result = agent_client(&key, token).health().await;
    Ok(json!({
        "id": id,
        "result": settings::health_result(&result),
        // So the row can offer **Re-pair** the moment Test finds the
        // certificate changed (#448), without waiting for the next Settings
        // payload to carry the poll set's view of it.
        "certificateChanged": matches!(result, Err(AgentError::CertificateChanged)),
        // Likewise (#449): the moment Test finds an unpaired host refused, its
        // edit form can say why and point at the pairing step.
        "plainRefused": matches!(result, Err(AgentError::PlainHttpRefused(_))),
    }))
}

/// How long a Check waits for the pass it forced to finish before it answers
/// "still reading".
const CHECK_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// How often a Check looks at the pass counters while it waits.
const CHECK_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// The Check button on a source: wakes the loops that read it exactly as
/// Finish does, waits a bounded time for that pass to finish, and answers with
/// each part's last read ([`settings::check_reply`]) beside the refreshed
/// payload. There is no second client path: the loops' own reads are the
/// check, so every credential rule they follow applies unchanged, and a
/// subscription part is neither woken nor read.
#[tauri::command]
async fn settings_check_source(
    kind: String,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    Ok(check_source_in(&state, &kind, CHECK_WAIT).await)
}

/// [`settings_check_source`], apart from the Tauri state and with the wait as
/// a parameter so tests can drive it.
async fn check_source_in(app: &App, kind: &str, wait: std::time::Duration) -> Value {
    let Some(spec) = store::source_save::spec(kind).filter(|_| settings::CHECKABLE.contains(&kind))
    else {
        return settings_response(app, Some(settings::CHECK_UNKNOWN_SOURCE.to_owned()));
    };
    // The parts that are on, as the walk reports them: a part that is off is
    // neither waited for nor answered.
    let targets = {
        let payload = settings_payload(app);
        payload["connections"]["catalog"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|entry| entry["kind"] == kind)
            .map(|entry| settings::check_targets(kind, &entry["walk"]))
            .unwrap_or_default()
    };
    // Taken before the wake: the pass it forces is never an earlier one.
    let mut waiting: Vec<(settings::ReadLoop, u64)> = Vec::new();
    for read_loop in targets.iter().filter_map(|(_, _, read_loop)| *read_loop) {
        if !waiting.iter().any(|(seen, _)| *seen == read_loop) {
            waiting.push((read_loop, app.read_passes.of(read_loop).next()));
        }
    }
    // Nothing a loop reads is on: a subscription's sign-in is never read from
    // here, and there is nothing else to wake.
    if !waiting.is_empty() {
        wake_source_loops(app, spec.wake);
    }
    let deadline = tokio::time::Instant::now() + wait;
    let finished = |waiting: &[(settings::ReadLoop, u64)]| {
        waiting
            .iter()
            .all(|(read_loop, number)| app.read_passes.of(*read_loop).reached(*number))
    };
    while !finished(&waiting) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(CHECK_POLL).await;
    }
    let parts: Vec<settings::CheckedPart> = targets
        .into_iter()
        .map(|(id, title, read_loop)| {
            let outcome = match read_loop {
                None => settings::CheckOutcome::Scheduled,
                Some(read_loop) => {
                    let number = waiting
                        .iter()
                        .find(|(seen, _)| *seen == read_loop)
                        .map_or(0, |(_, number)| *number);
                    if app.read_passes.of(read_loop).reached(number) {
                        settings::CheckOutcome::Settled
                    } else {
                        settings::CheckOutcome::Pending
                    }
                }
            };
            settings::CheckedPart { id, title, outcome }
        })
        .collect();
    let reads = part_reads(app);
    let mut response = settings_response(app, None);
    response["check"] = settings::check_reply(kind, &parts, &reads);
    response
}

#[tauri::command]
fn settings_add_repo(
    slug: String,
    account_id: Option<String>,
    state: tauri::State<'_, Arc<App>>,
) -> Value {
    // An explicit account (the per-account "add by name" path) is parsed
    // before the lock, exactly as `settings_set_repo_account` parses its.
    let account = match account_id.as_deref().filter(|id| !id.is_empty()) {
        Some(raw) => match Uuid::parse_str(raw) {
            Ok(id) => Some(id),
            Err(_) => return settings_response(&state, Some(UNKNOWN_ACCOUNT_MESSAGE.into())),
        },
        None => None,
    };
    let status = {
        let mut store = state.store.lock().expect("store poisoned");
        if account.is_some_and(|id| store.account(id).is_none()) {
            Some(UNKNOWN_ACCOUNT_MESSAGE.to_owned())
        } else {
            match settings::validated_slug(&slug, store.repos()) {
                Some(slug) => {
                    // With an explicit account the attribution is the
                    // operator's own answer. Without one it is deduced only
                    // when forced: exactly one account and there is nothing to
                    // ask; more than one and `new_repo` leaves it unattributed
                    // for the row's picker rather than guessing. The *pass*
                    // never adopts an unattributed repo — that asymmetry is
                    // the whole point, and `plan_github_pass` has its own test
                    // for it.
                    let repo = match account {
                        Some(id) => TrackedRepo {
                            account_id: Some(id),
                            ..TrackedRepo::new(&*slug)
                        },
                        None => settings::new_repo(&slug, store.accounts()),
                    };
                    store.upsert_repo(repo);
                    save_status(&store, format!("Added {slug}."))
                }
                None => Some("Skipped — invalid or already tracked.".to_owned()),
            }
        }
    };
    // The portfolio IS the Repos panel's row set, so an edit that does not
    // reach the loop leaves the panel describing the previous portfolio.
    wake_github(&state);
    settings_response(&state, status)
}

/// One repo-search checkbox: track or untrack `slug` for the account.
///
/// The decision is [`settings::tracked_change`]'s, made in one place and
/// tested there: add, adopt (the explicit operator click that legitimises
/// what the pass refuses to guess), remove, refuse-with-the-owner-named, or
/// a harmless no-op. The untrack consequence (configured watched workflows
/// are lost) is warned about by the discovery payload's `untrackPrompt` —
/// the frontend two-steps on it exactly as the account delete does; by the
/// time this command runs, the decision is made.
#[tauri::command]
fn settings_set_repo_tracked(
    id: String,
    slug: String,
    tracked: bool,
    state: tauri::State<'_, Arc<App>>,
) -> Value {
    let Ok(id) = Uuid::parse_str(&id) else {
        return settings_response(&state, Some(UNKNOWN_ACCOUNT_MESSAGE.into()));
    };
    let status = {
        let mut store = state.store.lock().expect("store poisoned");
        if store.account(id).is_none() {
            Some(UNKNOWN_ACCOUNT_MESSAGE.to_owned())
        } else {
            match settings::tracked_change(&slug, id, tracked, store.repos(), store.accounts()) {
                Ok(settings::TrackChange::Add(repo)) => {
                    let slug = repo.slug.clone();
                    store.upsert_repo(repo);
                    save_status(&store, format!("Added {slug}."))
                }
                Ok(settings::TrackChange::Adopt(slug)) => {
                    if let Some(repo) = store.repo_mut(&slug) {
                        repo.account_id = Some(id);
                    }
                    save_status(&store, "Saved.")
                }
                Ok(settings::TrackChange::Remove(slug)) => match store.remove_repo(&slug) {
                    Some(repo) => save_status(&store, format!("Removed {}.", repo.slug)),
                    None => Some("Skipped — not tracked.".to_owned()),
                },
                Ok(settings::TrackChange::Noop) => save_status(&store, "Saved."),
                Err(status) => Some(status),
            }
        }
    };
    wake_github(&state);
    settings_response(&state, status)
}

/// The discovery probe: everything this account's token can see, kept in
/// `App::discovered` for the repos screen's search, and summarised for the
/// screen (how many, whether the walk was cut, the derived orgs) — the
/// Services-probe pattern, one surface over. Nothing here persists, so a
/// failed or stale probe costs nothing but the sentence explaining it.
///
/// Unlike the poll loop this reads exactly one credential and fires exactly
/// one walk, only when the operator opens the repos screen — discovery never
/// rides a cadence.
#[tauri::command]
async fn settings_discover_repos(
    id: String,
    state: tauri::State<'_, Arc<App>>,
) -> Result<Value, String> {
    // `Result` because Tauri requires one of an async command with reference
    // inputs (`settings_test_host` precedent). Every outcome — including a
    // failed probe — is an `Ok` payload: the finding is the product, and the
    // frontend renders `reason` in place rather than handling a rejection.
    let Ok(account_id) = Uuid::parse_str(&id) else {
        return Ok(json!({ "id": id, "reason": UNKNOWN_ACCOUNT_MESSAGE }));
    };
    // Everything the answer needs, cloned out before the await — no lock is
    // ever held across one (`poll_github`'s rule, applied to a command).
    let (account, accounts) = {
        let store = state.store.lock().expect("store poisoned");
        let Some(account) = store.account(account_id).cloned() else {
            return Ok(json!({ "id": id, "reason": UNKNOWN_ACCOUNT_MESSAGE }));
        };
        (account, store.accounts().to_vec())
    };
    let token = match account_secret_key(&account) {
        None => return Ok(json!({ "id": id, "reason": ACCOUNT_CREDENTIAL_UNKNOWN_MESSAGE })),
        Some(key) => match read_credential(&*state.credentials, key) {
            Credential::Present(token) => token,
            Credential::Absent => {
                return Ok(
                    json!({ "id": id, "reason": account_token_missing_in_settings_message() }),
                )
            }
            Credential::Unreadable => {
                return Ok(json!({ "id": id, "reason": CREDENTIAL_UNREADABLE_MESSAGE }))
            }
        },
    };
    Ok(
        match github::GitHubClient::new(token)
            .list_accessible_repos()
            .await
        {
            Ok(found) => {
                let summary = settings::discovery_summary(&account, &found, &accounts);
                // The list stays here, for the search; the screen gets the
                // count, the cut and the orgs.
                state
                    .discovered
                    .lock()
                    .expect("discovered poisoned")
                    .insert(account_id, found);
                summary
            }
            // A failed probe found something, and the finding is the product —
            // worded by the error's own `user_message`, never a bare transport
            // string.
            Err(e) => json!({ "id": id, "reason": e.user_message() }),
        },
    )
}

/// The repos screen's search over the list `settings_discover_repos` cached
/// for this account. Before that walk lands there is nothing to search, and
/// the answer says so (`pending`) rather than "nothing matches"; an unknown
/// account gets the same sentence the discovery does.
fn search_repos(app: &App, id: &str, query: &str) -> Value {
    let Ok(account_id) = Uuid::parse_str(id) else {
        return json!({ "id": id, "reason": UNKNOWN_ACCOUNT_MESSAGE });
    };
    let (account, repos, accounts) = {
        let store = app.store.lock().expect("store poisoned");
        let Some(account) = store.account(account_id).cloned() else {
            return json!({ "id": id, "reason": UNKNOWN_ACCOUNT_MESSAGE });
        };
        (account, store.repos().to_vec(), store.accounts().to_vec())
    };
    let discovered = app.discovered.lock().expect("discovered poisoned");
    match discovered.get(&account_id) {
        Some(found) => settings::search_answer(&account, found, &repos, &accounts, query),
        // No list to search, but a full owner/name can still be added.
        None => json!({
            "id": id,
            "query": query,
            "pending": true,
            "results": [],
            "addByName": settings::add_by_name_offer(query, &repos, &[]),
        }),
    }
}

#[tauri::command]
fn settings_search_repos(id: String, query: String, state: tauri::State<'_, Arc<App>>) -> Value {
    search_repos(&state, &id, &query)
}

#[tauri::command]
fn settings_remove_repo(slug: String, state: tauri::State<'_, Arc<App>>) -> Value {
    let status = {
        let mut store = state.store.lock().expect("store poisoned");
        match store.remove_repo(&slug) {
            Some(repo) => save_status(&store, format!("Removed {}.", repo.slug)),
            None => Some("Skipped — not tracked.".to_owned()),
        }
    };
    wake_github(&state);
    settings_response(&state, status)
}

#[tauri::command]
fn settings_set_repo_enabled(
    slug: String,
    enabled: bool,
    state: tauri::State<'_, Arc<App>>,
) -> Value {
    let status = {
        let mut store = state.store.lock().expect("store poisoned");
        match store.repo_mut(&slug) {
            Some(repo) => {
                repo.enabled = enabled;
                save_status(&store, "Saved.")
            }
            None => Some("Skipped — not tracked.".to_owned()),
        }
    };
    wake_github(&state);
    settings_response(&state, status)
}

#[tauri::command]
fn settings_set_repo_workflows(
    slug: String,
    workflows: String,
    state: tauri::State<'_, Arc<App>>,
) -> Value {
    let status = {
        let mut store = state.store.lock().expect("store poisoned");
        match store.repo_mut(&slug) {
            Some(repo) => {
                repo.watched_workflows = settings::parse_workflows(&workflows);
                save_status(&store, "Saved.")
            }
            None => Some("Skipped — not tracked.".to_owned()),
        }
    };
    wake_github(&state);
    settings_response(&state, status)
}

/// The Portfolio row's "Fetched by" picker: which account polls this repo.
///
/// `None` — the picker's own `Unattributed` option — is a legitimate answer,
/// not a cleared field: it is the state every repo added while more than one
/// account existed starts in, and the Repos panel reports it rather than
/// fetching the repo with somebody else's token.
///
/// An id no account carries is **refused** rather than stored. A written-down
/// id that resolves to nothing is indistinguishable on screen from a
/// deliberate `Unattributed`, so accepting one would turn a stale window into
/// a silent misconfiguration.
#[tauri::command]
fn settings_set_repo_account(
    slug: String,
    account_id: Option<String>,
    state: tauri::State<'_, Arc<App>>,
) -> Value {
    // Parsed before the lock: an unparseable id is not a question for the store.
    let account = match account_id.as_deref().filter(|id| !id.is_empty()) {
        Some(raw) => match Uuid::parse_str(raw) {
            Ok(id) => Some(id),
            Err(_) => return settings_response(&state, Some(UNKNOWN_ACCOUNT_MESSAGE.into())),
        },
        None => None,
    };
    let status = {
        let mut store = state.store.lock().expect("store poisoned");
        if account.is_some_and(|id| store.account(id).is_none()) {
            Some(UNKNOWN_ACCOUNT_MESSAGE.to_owned())
        } else {
            match store.repo_mut(&slug) {
                Some(repo) => {
                    repo.account_id = account;
                    save_status(&store, "Saved.")
                }
                None => Some("Skipped — not tracked.".to_owned()),
            }
        }
    };
    // Attribution decides which token fetches this repo, so an edit that does
    // not reach the loop leaves the panel a full GitHub cadence behind on
    // whose credential it is using.
    wake_github(&state);
    settings_response(&state, status)
}

/// "Fetch all with…" on the page of repos needing an account: puts **every**
/// repo that page lists on one account, under one store lock, with one save and
/// one wake, so a failure cannot leave the list half-moved.
///
/// Rust decides which repos ([`settings::rehome_unattributed`]), never the
/// page's list: a stale window cannot move a repo it never showed. An unknown
/// account and an empty list are refused in Rust's words and change nothing.
#[tauri::command]
fn settings_set_repos_account(account_id: String, state: tauri::State<'_, Arc<App>>) -> Value {
    repos_account_in(&state, &account_id)
}

/// The body of [`settings_set_repos_account`], over a plain `&App` so tests can
/// drive it without a Tauri runtime.
fn repos_account_in(app: &App, account_id: &str) -> Value {
    let Ok(account) = Uuid::parse_str(account_id) else {
        return settings_response(app, Some(UNKNOWN_ACCOUNT_MESSAGE.into()));
    };
    // The guard lives only in `apply_repos_account`; `settings_response` locks
    // the store again, so it is called out here (#630).
    match apply_repos_account(app, account) {
        Err(refusal) => settings_response(app, Some(refusal)),
        Ok(status) => {
            // Attribution decides which token fetches each repo, so the loop
            // is woken once for the whole move.
            wake_github(app);
            settings_response(app, Some(status))
        }
    }
}

/// Sets the accounts under the store's lock and saves once. A save that fails
/// puts every repo back as it was, so memory and disk agree on "nothing moved".
fn apply_repos_account(app: &App, account: Uuid) -> Result<String, String> {
    let mut store = app.store.lock().expect("store poisoned");
    let slugs = settings::rehome_unattributed(store.repos(), store.accounts(), account)?;
    let label = store
        .account(account)
        .map(|found| found.label.clone())
        .unwrap_or_default();
    let before: Vec<(String, Option<Uuid>)> = slugs
        .iter()
        .filter_map(|slug| store.repo(slug).map(|repo| (slug.clone(), repo.account_id)))
        .collect();
    for slug in &slugs {
        if let Some(repo) = store.repo_mut(slug) {
            repo.account_id = Some(account);
        }
    }
    match store.save() {
        Ok(()) => Ok(settings::rehomed_status(slugs.len(), &label)),
        Err(e) => {
            for (slug, previous) in before {
                if let Some(repo) = store.repo_mut(&slug) {
                    repo.account_id = previous;
                }
            }
            Err(format!("Failed: {e}"))
        }
    }
}

// MARK: - vendor accounts

/// What a command answers when the webview names an account this store has no
/// row for — a stale id from a window left open across a removal.
const UNKNOWN_ACCOUNT_MESSAGE: &str = store::accounts::UNKNOWN_ACCOUNT;

#[tauri::command]
fn settings_set_account_enabled(
    id: String,
    enabled: bool,
    state: tauri::State<'_, Arc<App>>,
) -> Value {
    let Ok(id) = Uuid::parse_str(&id) else {
        return settings_response(&state, Some(UNKNOWN_ACCOUNT_MESSAGE.into()));
    };
    let status = {
        let mut store = state.store.lock().expect("store poisoned");
        match store.account_mut(id) {
            Some(account) => {
                account.enabled = enabled;
                save_status(&store, "Saved.")
            }
            None => Some(UNKNOWN_ACCOUNT_MESSAGE.to_owned()),
        }
    };
    wake_github(&state);
    wake_services(&state);
    settings_response(&state, status)
}

/// The pairing block's "Retry now": reconnect immediately instead of waiting out
/// the 15s pairing backoff.
///
/// The button exists because the operator knows something the app cannot: that
/// they have just run the approve command. Making them wait for a timer after
/// that is the difference between "it worked" and "did it work?".
#[tauri::command]
fn settings_openclaw_retry(state: tauri::State<'_, Arc<App>>) -> Value {
    wake_openclaw(&state);
    settings_response(&state, Some("Reconnecting…".to_owned()))
}

/// Step one of adding a status vendor: ask a host what components it publishes.
///
/// Deliberately **not** a `Result`: a probe that fails has *found something*,
/// and the finding is the product (`ProbeError::user_message`). Reporting it as
/// a rejected command would collapse six distinct corrections — "add https://",
/// "that host is unreachable", "that page is not a Statuspage" — into one
/// undifferentiated failure at the boundary, which is the exact flattening
/// `crates/servicestatus::discover` is built to prevent.
///
/// The transport, the https-only policy and the classification are all that
/// crate's; this wrapper adds no rules of its own.
#[tauri::command]
async fn settings_probe_status_vendor(base_url: String) -> Value {
    let outcome = servicestatus::discover::probe(&base_url).await;
    settings::probe_answer(&base_url, &outcome)
}

/// Step two: store the vendor the operator picked a component from, or, with
/// an `id`, change a stored one's component and name in place
/// ([`settings::save_status_vendor`]).
///
/// The four fields are re-validated here rather than trusted from the probe —
/// every one of them is still editable after an answer lands.
///
/// Wakes the Services loop, which is where [`poll_service_status`] runs: the
/// watched set is re-derived every pass, so a vendor added here is polled on the
/// next one — and cutting that sleep short is the difference between the row
/// appearing now and appearing up to a full Services cadence later.
#[tauri::command]
fn settings_save_status_vendor(
    id: Option<String>,
    label: String,
    base_url: String,
    component_id: String,
    component_label: String,
    state: tauri::State<'_, Arc<App>>,
) -> Value {
    let status = {
        let mut store = state.store.lock().expect("store poisoned");
        match settings::save_status_vendor(
            &mut store,
            id.as_deref(),
            &label,
            &base_url,
            &component_id,
            &component_label,
        ) {
            Ok(saved) => save_status(&store, saved),
            Err(reason) => Some(reason),
        }
    };
    wake_services(&state);
    settings_response(&state, status)
}

#[tauri::command]
fn settings_set_status_vendor_enabled(
    id: String,
    enabled: bool,
    state: tauri::State<'_, Arc<App>>,
) -> Value {
    let Ok(id) = Uuid::parse_str(&id) else {
        return settings_response(&state, Some("Skipped — unknown status page.".into()));
    };
    let status = {
        let mut store = state.store.lock().expect("store poisoned");
        match store.status_vendor_mut(id) {
            Some(vendor) => {
                vendor.enabled = enabled;
                save_status(&store, "Saved.")
            }
            None => Some("Skipped — unknown status page.".to_owned()),
        }
    };
    wake_services(&state);
    settings_response(&state, status)
}

#[tauri::command]
fn settings_remove_status_vendor(id: String, state: tauri::State<'_, Arc<App>>) -> Value {
    let Ok(id) = Uuid::parse_str(&id) else {
        return settings_response(&state, Some("Skipped — unknown status page.".into()));
    };
    let status = {
        let mut store = state.store.lock().expect("store poisoned");
        match store.remove_status_vendor(id) {
            // No credential to clean up beside it, unlike a host: a Statuspage
            // summary is public, which is the whole reason this tier has no
            // onboarding ceiling.
            Some(vendor) => save_status(&store, format!("Removed {}.", vendor.label)),
            None => Some("Skipped — unknown status page.".to_owned()),
        }
    };
    wake_services(&state);
    settings_response(&state, status)
}

/// Test-fixture generation only, decoupled from the live-agent path below
/// (which starts with empty history and only ever records real samples).
/// Built from the committed agent-contract fixture so this is reproducible on
/// a clean checkout with no live agent involved. Shared by every `--dump*`
/// flag so a live and a stale view-model always carry the exact same
/// underlying data -- staleness is meant to change only the connection badge,
/// never the numbers (see `card::tests::a_stale_host_card_keeps_its_data_but_
/// turns_red_and_says_how_old_it_is`), and the Playwright suite depends on
/// that holding for its dumped fixtures too.
fn dump_card(host_name: &str, connection: &Connection) -> Value {
    dump_card_of(host_name, &dump_snapshot(), connection)
}

fn dump_snapshot() -> wire::Snapshot {
    const FIXTURE: &str = include_str!("../../../crates/wire/tests/fixtures/snapshot.json");
    serde_json::from_str(FIXTURE).expect("fixture")
}

fn dump_card_of(host_name: &str, snap: &wire::Snapshot, connection: &Connection) -> Value {
    let mut h = HostHistories::new();
    // A full history buffer is what lets the Playwright suite assert "wider
    // charts show proportionally more samples" without needing hundreds of
    // real polls first — see HISTORY_CAPACITY's doc comment.
    for _ in 0..viewmodel::layout::HISTORY_CAPACITY {
        h.record(snap);
    }
    let mut card = host_card(host_name, snap, &h, connection);
    card["id"] = json!(host_name);
    card
}

/// The stale message the agent client produces for an unreachable host, so a
/// dumped fixture carries the real string rather than a copy of it.
fn unreachable_message() -> String {
    AgentError::Unreachable("connection refused".into()).user_message()
}

/// One live host, the offline fallback `app/ui/app.js` fetches when
/// `window.__TAURI__` is absent.
///
/// Deliberately *without* the local card, unlike [`dump_cockpit`]: this fixture
/// exists to exercise one remote host's live/stale transition, and a second card
/// on the page would only make every locator in that test ambiguous.
/// The same envelope as [`dump_single`], for a host with nothing to plot.
fn dump_pending(pending: &Pending) -> Value {
    let mut card = pending_card("ubu-01", pending);
    card["id"] = json!("ubu-01");
    cockpit_payload(CockpitInput {
        cards: vec![card],
        remote_count: 1,
        available: 1000.0,
        look: HostLook {
            overflow: HostOverflowMode::Stack,
            core_row_span: viewmodel::layout::CORE_ROW_SPAN_DEFAULT,
        },
    })
}

fn dump_single(connection: &Connection) -> Value {
    cockpit_payload(CockpitInput {
        cards: vec![dump_card("ubu-01", connection)],
        remote_count: 1,
        available: 1000.0,
        look: HostLook {
            overflow: HostOverflowMode::Stack,
            core_row_span: viewmodel::layout::CORE_ROW_SPAN_DEFAULT,
        },
    })
}

/// This machine's card as a fixture — hand-made, at a fixed shape, so the file
/// is byte-stable across regenerations and reproduces on any machine.
///
/// The unknowns are real ones the shipped card carries wherever a producer
/// cannot answer: this fixture has no `memory.pressureLevel` (the Windows / no-
/// level case, #544) and no GPU, so both render "—" on every run. Baking them in is what lets the
/// Playwright suite assert the em-dash rule against a payload Rust built rather
/// than one hand-written in JS.
fn dump_local_card() -> Value {
    let snapshot = local_fixture_snapshot();
    let mut histories = HostHistories::new();
    let wired = snapshot.to_wire();
    for _ in 0..viewmodel::layout::HISTORY_CAPACITY {
        histories.record(&wired);
    }
    // The same function the live card goes through, so the fixture cannot
    // diverge from what the app actually paints.
    local::card_from("mac-studio", &snapshot, &histories)
}

/// The sample behind [`dump_local_card`], shared with the showcase card.
fn local_fixture_snapshot() -> localhost::LocalSnapshot {
    localhost::LocalSnapshot {
        timestamp: "2026-07-31T12:00:00Z".to_string(),
        cpu: localhost::LocalCpu {
            usage: Some(localhost::CpuUsage {
                total: 21.5,
                per_core: vec![18.0, 24.0, 9.5, 34.0, 12.0, 7.5, 41.0, 15.0],
            }),
            model: "Apple M4 Pro".to_string(),
            thermal_state: Some(localhost::ThermalState::Nominal),
        },
        memory: localhost::LocalMemory {
            used_gb: 22.4,
            total_gb: 64.0,
            swap_used_gb: 0.0,
            // Unknown on every platform this shell runs on — see
            // `localhost::LocalMemory::pressure`.
            pressure: None,
            pressure_level: None,
        },
        disk: wire::Disk {
            read_mbps: Some(3.2),
            write_mbps: Some(14.8),
        },
        network: wire::Network {
            download_mbps: Some(1.4),
            upload_mbps: Some(0.6),
        },
        // No portable read on either platform; renders "—" via `Gpu::unknown()`.
        gpu: wire::Gpu::unknown(),
        battery: None,
        volumes: vec![wire::Volume {
            mount: "/".to_string(),
            fstype: Some("apfs".to_string()),
            used_gb: 412.0,
            total_gb: 994.0,
        }],
        processes: vec![
            wire::Process::from_cpu_percent(501, "Xcode".to_string(), 62.0, 4096.0),
            wire::Process::from_cpu_percent(733, "rust-analyzer".to_string(), 18.5, 2048.0),
        ],
    }
}

// MARK: - The showcase fixtures (`--showcase`)
//
// The pictures on solador.app and in the README. The fixtures above exercise
// every failure a panel renders, which is right for a test and wrong for a
// picture of the product: the showcase is a working morning with exactly one
// tile out of true, and `the_showcase_dashboard_has_exactly_one_tile_out_of_true`
// holds it to that.

/// A slow drift and a short jitter, in percentage points, for the showcase
/// histories. Fixed tables rather than a `sin`, so the payload is byte-stable
/// everywhere; coprime lengths (the drift advancing every third step), so their
/// sum does not visibly repeat inside one history buffer.
const SHOWCASE_DRIFT: [f64; 17] = [
    0.0, 1.0, 2.5, 3.5, 4.0, 3.0, 1.5, 0.0, -1.0, -2.0, -3.5, -4.0, -3.0, -2.0, -1.5, -0.5, 0.5,
];
const SHOWCASE_JITTER: [f64; 11] = [0.0, 1.5, -1.0, 2.5, -2.0, 0.5, 3.0, -1.5, 1.0, -0.5, 2.0];

fn showcase_wobble(step: usize, offset: usize) -> f64 {
    SHOWCASE_DRIFT[(step / 3 + offset) % SHOWCASE_DRIFT.len()]
        + SHOWCASE_JITTER[(step + offset) % SHOWCASE_JITTER.len()]
}

/// A history buffer that moves: `latest` recorded last, preceded by the same
/// sample nudged along [`showcase_wobble`] — total and per-core CPU and the
/// I/O rates — so every chart on the card has a shape instead of a flat line.
fn showcase_histories(latest: &wire::Snapshot) -> HostHistories {
    let wobble = |value: f64, step: usize, offset: usize| {
        (value + showcase_wobble(step, offset)).clamp(1.0, 99.0)
    };
    let scale = |value: Option<f64>, step: usize, offset: usize| {
        value.map(|v| v * (1.0 + showcase_wobble(step, offset) / 20.0))
    };
    let mut histories = HostHistories::new();
    let samples = viewmodel::layout::HISTORY_CAPACITY;
    for step in 0..samples {
        let mut sample = latest.clone();
        if step + 1 < samples {
            sample.cpu.total_usage = wobble(latest.cpu.total_usage, step, 0);
            for (core, usage) in sample.cpu.core_usages.iter_mut().enumerate() {
                *usage = wobble(*usage, step, core * 3);
            }
            sample.disk.read_mbps = scale(latest.disk.read_mbps, step, 2);
            sample.disk.write_mbps = scale(latest.disk.write_mbps, step, 7);
            sample.network.download_mbps = scale(latest.network.download_mbps, step, 11);
            sample.network.upload_mbps = scale(latest.network.upload_mbps, step, 4);
            sample.gpu.usage = latest.gpu.usage.map(|usage| wobble(usage, step, 5));
        }
        histories.record(&sample);
    }
    histories
}

/// This machine's card, as [`dump_local_card`] paints it but with moving charts.
fn showcase_local_card() -> Value {
    let mut snapshot = local_fixture_snapshot();
    // The picture of the product has the GPU the e2e fixture deliberately
    // lacks: Apple Silicon, so its memory is the GPU's share of RAM.
    snapshot.gpu = wire::Gpu {
        usage: Some(23.0),
        vram_used_gb: Some(9.8),
        vram_total_gb: Some(64.0),
        unified_memory: Some(true),
    };
    local::card_from(
        "mac-studio",
        &snapshot,
        &showcase_histories(&snapshot.to_wire()),
    )
}

/// One healthy remote host. Hand-made rather than read from the wire fixture,
/// whose `/boot` volume sits at 92% on purpose — amber from 85%, so the Machines
/// row would need attention — and whose cores run hot.
fn showcase_remote_card() -> Value {
    let snapshot = wire::Snapshot {
        timestamp: "2026-07-31T12:00:00Z".to_string(),
        cpu: wire::Cpu {
            total_usage: 18.4,
            core_usages: vec![
                22.0, 14.0, 31.0, 9.0, 18.0, 26.0, 12.0, 7.0, 35.0, 16.0, 11.0, 24.0, 8.0, 19.0,
                13.0, 21.0,
            ],
            model: "AMD Ryzen 9 7950X 16-Core Processor".to_string(),
            // Linux exposes no thermal source and no memory pressure; the card
            // says so with an em dash, exactly as a real ubu-01 does.
            thermal_state: None,
        },
        memory: wire::Memory {
            used_gb: 21.6,
            total_gb: 62.7,
            swap_used_gb: 0.0,
            pressure: None,
            pressure_level: None,
        },
        disk: wire::Disk {
            read_mbps: Some(6.8),
            write_mbps: Some(24.5),
        },
        network: wire::Network {
            download_mbps: Some(3.4),
            upload_mbps: Some(1.2),
        },
        // Serving a local model: busy, most of its VRAM taken, and still
        // healthy — the GPU meters never raise attention.
        gpu: wire::Gpu {
            usage: Some(64.0),
            vram_used_gb: Some(18.6),
            vram_total_gb: Some(24.0),
            unified_memory: Some(false),
        },
        battery: None,
        volumes: vec![
            wire::Volume {
                mount: "/".to_string(),
                fstype: Some("ext4".to_string()),
                used_gb: 388.0,
                total_gb: 916.0,
            },
            wire::Volume {
                mount: "/mnt/data".to_string(),
                fstype: Some("xfs".to_string()),
                used_gb: 1_712.0,
                total_gb: 3_686.0,
            },
        ],
        processes: vec![
            wire::Process::from_cpu_percent(991, "podman".to_string(), 31.0, 612.0),
            wire::Process::from_cpu_percent(1377, "ollama".to_string(), 22.0, 4_310.0),
            wire::Process::from_cpu_percent(1204, "postgres".to_string(), 12.5, 1_840.0),
        ],
    };
    let mut card = host_card(
        "ubu-01",
        &snapshot,
        &showcase_histories(&snapshot),
        &Connection::Live,
    );
    card["id"] = json!("ubu-01");
    card
}

/// The showcase Hosts payload: this machine and one healthy remote host — the
/// solo developer's desk and the box under it.
fn dump_showcase_cockpit(available: f64) -> Value {
    cockpit_payload(CockpitInput {
        cards: vec![showcase_local_card(), showcase_remote_card()],
        remote_count: 1,
        available,
        look: HostLook {
            overflow: HostOverflowMode::Stack,
            core_row_span: viewmodel::layout::CORE_ROW_SPAN_DEFAULT,
        },
    })
}

/// The Usage quota the showcase passes: the fixture's 9,400 events land at 38%
/// of it, where the e2e fixture's `10_000` deliberately lands them amber.
const SHOWCASE_USAGE_QUOTA: u64 = 25_000;
/// The Azure budget the showcase passes: comfortably above the fixture's
/// projected month, where the e2e fixture's `2_000.0` lands it at 97%.
const SHOWCASE_AZURE_BUDGET: f64 = 3_000.0;

/// The overview, composed from the showcase views.
fn dump_showcase_dashboard() -> Value {
    let mut hosts = dump_showcase_cockpit(1200.0);
    hosts["id"] = json!("hosts");
    dashboard::view(
        &dashboard::default_layout(),
        &[
            hosts,
            dump_github_showcase(false),
            dump_github_showcase(true),
            dump_containers_showcase(),
            services::view(&services::showcase_statuses(), true),
            dump_crons(crons::Fixture::Healthy, false),
            dump_ai_usage(usage::Fixture::Showcase, false),
            dump_usage(usage::Fixture::Showcase, false, SHOWCASE_USAGE_QUOTA),
            dump_azure(azure::Fixture::Measured, false, SHOWCASE_AZURE_BUDGET),
            dump_openclaw(openclaw::Fixture::Showcase),
        ],
    )
}

/// The Repos panel over three owners of uneven sizes (`--dump-repos --owners`).
fn dump_github_owners() -> Value {
    let now = chrono::DateTime::from_timestamp(1_780_056_300, 0).expect("valid timestamp");
    github::repos_view(&github::owners_fixture_state(now), now)
}

fn dump_github_showcase(runners: bool) -> Value {
    let now = chrono::DateTime::from_timestamp(1_780_056_300, 0).expect("valid timestamp");
    let state = github::showcase_state(now);
    if runners {
        github::runners_view(&state, &[], u64::try_from(now.timestamp()).unwrap_or(0))
    } else {
        github::repos_view(&state, now)
    }
}

/// The cadence the offline container fixtures are judged against: the default.
const DUMP_CONTAINERS_CADENCE_SECS: u64 = PanelInterval::Containers.spec().default_secs as u64;

fn dump_containers_showcase() -> Value {
    const NOW: u64 = 1_700_000_000;
    let (state, rules, presence) = containers::showcase_state(NOW);
    let mut payload =
        containers::view(&state, &rules, &presence, NOW, DUMP_CONTAINERS_CADENCE_SECS);
    payload["ruleEditor"] = settings::rules_section(&rules, &[]);
    payload
}

/// Three hosts in three different connection states, so the Playwright suite
/// can assert per-host failure isolation against a payload the *shell* built
/// rather than one hand-assembled in JS. A hand-built envelope could not
/// notice `host_columns` or the payload's own key names drifting.
///
/// `hosts` takes the first N of them — 0 is the cockpit with no remote host,
/// which is a real state with its own rendering. The **local card leads**, as
/// it does in the live payload once This machine is added, so `--hosts 0` is one
/// local card plus the "add a host" line. A fresh install has no card at all,
/// which no dump reaches: `a_machines_tile_with_no_card_says_so_in_its_full_view`
/// covers that.
///
/// `overflow` is the General tab's preference, so `--tabs` at a stacked width
/// dumps the tab bar — the one host-grid rendering no other fixture reaches.
fn dump_cockpit(available: f64, hosts: usize, overflow: HostOverflowMode) -> Value {
    let cards = vec![
        dump_card("ubu-01", &Connection::Live),
        {
            // A host that answered once and can no longer be reached: a blanked
            // card, which is what `view_for` produces for it. This used to dump
            // the last snapshot behind a stale badge, and kept doing so for a
            // while after the app stopped — a fixture depicting a rendering the
            // app cannot produce is worse than no fixture.
            let mut card = pending_card(
                "mac-mini",
                &Pending::Unreachable {
                    message: unreachable_message(),
                    age_secs: Some(42),
                },
            );
            card["id"] = json!("mac-mini");
            card
        },
        {
            let mut card = pending_card("nuc-spare", &Pending::Failed(unreachable_message()));
            card["id"] = json!("nuc-spare");
            card
        },
    ];
    let remote: Vec<Value> = cards.into_iter().take(hosts).collect();
    let remote_count = remote.len();
    cockpit_payload(CockpitInput {
        cards: std::iter::once(dump_local_card()).chain(remote).collect(),
        remote_count,
        available,
        look: HostLook {
            overflow,
            core_row_span: viewmodel::layout::CORE_ROW_SPAN_DEFAULT,
        },
    })
}

/// The Usage and Azure Cost panels as fixtures, at a fixed `now` for the same
/// reason `--dump-containers` is: every relative age in a footer would otherwise
/// drift on each regeneration and no test could assert one.
///
/// `stale` dates the **metered providers'** last successful read most of a day
/// back — Claude's walk stays current, because it is on a cadence two orders of
/// magnitude faster and its staleness is a different fixture's job. Like
/// [`dump_azure`], a fixture has no store, so the cadence the age is classified
/// against is the one an unconfigured store polls at.
/// A quota the e2e fixture's own count lands at 94% of, so the amber step is
/// exercised rather than a flat green bar.
const FIXTURE_USAGE_QUOTA: u64 = 10_000;
/// The e2e fixture's Azure budget, which its projected month lands at 97% of.
const FIXTURE_AZURE_BUDGET: f64 = 2_000.0;

/// The instant every Usage and AI Usage dump is rendered at.
const USAGE_DUMP_NOW: u64 = 1_700_000_000;

/// The hand-made state behind those three dumps. `stale` moves the slow clock,
/// the metered providers' and the plans', and leaves Claude's walk current.
fn dump_usage_state(kind: usage::Fixture, stale: bool) -> usage::UsageState {
    let providers_at = if stale {
        USAGE_DUMP_NOW - 23 * 3_600
    } else {
        USAGE_DUMP_NOW
    };
    usage::fixture_state(kind, USAGE_DUMP_NOW, providers_at)
}

/// Whether This machine is a source right now.
fn local_monitoring_on(store: &Mutex<Store>) -> bool {
    assert_store_not_held(store);
    store
        .lock()
        .expect("store poisoned")
        .settings()
        .local_monitoring_enabled
}

/// The plan rows show on the fixture that holds a reading of them, stale or
/// not: the stale dump must keep every row the healthy one has (only its clocks
/// move), or the browser suite's equal-height check would be comparing two
/// different bodies. Every other dump renders as a store starts, both plans
/// off, which puts the setup line in front of the browser suite.
fn dump_plan_inputs(kind: usage::Fixture) -> plan_usage::PlanInputs {
    if matches!(kind, usage::Fixture::Measured | usage::Fixture::Showcase) {
        usage::FIXTURE_PLANS
    } else if kind == usage::Fixture::MissingLogs {
        // Local usage alone: the Claude Code row's missing-logs state (#913).
        plan_usage::PlanInputs {
            claude_local_logs: true,
            ..plan_usage::PlanInputs::OFF
        }
    } else if kind == usage::Fixture::StatusLine {
        // Only Claude's row, on: the dump is about its status-line fallback.
        plan_usage::PlanInputs {
            claude: true,
            ..plan_usage::PlanInputs::OFF
        }
    } else if kind == usage::Fixture::PlanEdges {
        // Copilot's organization half is ticked only where the fixture carries
        // its reading: ticked with none read, it is waiting, and this dump is
        // not about that.
        plan_usage::PlanInputs {
            copilot_org: false,
            antigravity: false,
            ..usage::FIXTURE_PLANS
        }
    } else {
        plan_usage::PlanInputs::OFF
    }
}

fn dump_usage(kind: usage::Fixture, stale: bool, quota: u64) -> Value {
    usage::view(
        &dump_usage_state(kind, stale),
        quota,
        usage::NeonRates {
            usd_per_cu_hour: 0.106,
            usd_per_gib_month: 0.35,
        },
        u64::from(PanelInterval::UsageProviders.spec().default_secs),
        USAGE_DUMP_NOW,
    )
}

fn dump_ai_usage(kind: usage::Fixture, stale: bool) -> Value {
    usage::ai_usage_view(
        &dump_usage_state(kind, stale),
        dump_plan_inputs(kind),
        USAGE_DUMP_NOW,
    )
}

/// `stale` dates the last successful read most of a day back, which is the one
/// rendering the panel's clock produces rather than its state: a real figure,
/// dimmed, with its age beside the footer's separate warning about the poller.
/// A fixture has no store, so the cadence it is classified against is the one an
/// unconfigured store polls at.
fn dump_azure(kind: azure::Fixture, stale: bool, budget: f64) -> Value {
    const NOW: u64 = 1_700_000_000;
    let cadence_secs = u64::from(PanelInterval::AzureCost.spec().default_secs);
    let read_at = if stale { NOW - 23 * 3_600 } else { NOW };
    azure::view(
        &azure::fixture_state(kind, read_at),
        budget,
        cadence_secs,
        NOW,
    )
}

/// The Actions billing panel as a fixture, at a fixed instant for the reason
/// [`dump_azure`] gives. `stale` dates the last successful read most of a day
/// back, against the default cadence's window.
fn dump_actions_billing(kind: actions_billing::Fixture, stale: bool) -> Value {
    const NOW: u64 = 1_700_000_000;
    let cadence_secs = u64::from(PanelInterval::ActionsBilling.spec().default_secs);
    let read_at = if stale { NOW - 23 * 3_600 } else { NOW };
    actions_billing::view(
        &actions_billing::fixture_state(kind, read_at),
        &actions_billing::fixture_alerts(kind),
        cadence_secs,
        NOW,
    )
}

/// The Sentry Crons panel as a fixture.
///
/// Both clocks are fixed so the file is byte-stable across regenerations: the
/// panel clock keeps the footer from drifting, and the *wire* clock is what makes
/// the ages exactly `7d 22h` and `0d 22h` — the two figures the age rule is
/// about — on every machine and at every hour.
///
/// `stale` moves only the **panel** clock, dating the last successful read 23h
/// back. The wire clock stays put, so the rows still read `7d 22h` — which is
/// the point of the rendering: the same ages, now carrying the age of the
/// reading itself.
fn dump_crons(kind: crons::Fixture, stale: bool) -> Value {
    const NOW: u64 = 1_700_000_000;
    let cadence_secs = u64::from(PanelInterval::Crons.spec().default_secs);
    let wire_now = chrono::DateTime::parse_from_rfc3339("2026-08-04T15:00:00Z")
        .expect("a fixed wire clock")
        .with_timezone(&chrono::Utc);
    let read_at = if stale { NOW - 23 * 3_600 } else { NOW };
    crons::view(
        &crons::fixture_state(kind, read_at, wire_now),
        cadence_secs,
        NOW,
    )
}

/// The Settings payload as a fixture, built from a hand-made configuration
/// rather than a real store.
///
/// Fixed uuids (not `Host::new`'s v4) so the file is byte-stable across dumps:
/// a fixture that changes on every regeneration is a fixture a test cannot
/// assert an id against. Deliberately mixed — one enabled host with a token
/// and a hidden volume, one disabled host with neither, two credentials stored
/// and two not — so the Playwright suite exercises both sides of every badge.
fn dump_settings() -> Value {
    let mut view = dump_settings_view();
    // What Settings opened with route `setup` carries, so the specs take the
    // setup page's words and rows from Rust rather than typing them (#871).
    let rows = view["connections"]["rows"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    view["connectionRoute"] = settings::setup_route(&rows);
    view
}

fn dump_settings_view() -> Value {
    let settings = store::Settings {
        local_hidden_volume_mounts: vec!["/Volumes/Time Machine".into()],
        // Sentry's token is stored below, and a token without its slug is a row
        // that needs attention, which this fixture's Sentry row is not.
        sentry_org_slug: "sample-org".into(),
        ..store::Settings::default()
    };

    let mut live = Host::new("ubu-01", "100.100.100.100");
    live.id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0001);
    live.hidden_volume_mounts = vec!["/mnt/scratch".into()];
    let mut spare = Host::new("nuc-spare", "100.64.0.7");
    spare.id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0002);
    spare.enabled = false;
    // Paired, and with the certificate its agent presents no longer the pinned
    // one (#448): the only rendering that carries the pin, the Re-pair button
    // and its explanation. `live` stays unpinned so the ordinary edit form —
    // and its exact `settings_save_host` arguments — keep their coverage.
    spare.tls_fingerprint = Some(certpin::format(&[0xAB; certpin::DIGEST_LEN]));
    let certificate_changed = [spare.id];
    // A third host that has reported no agent version (#489): the one rendering
    // a fixture with only versioned hosts would never reach. Paired with the two
    // above it, the Settings fixture carries a host that is behind the newest
    // verified release (`live`), one at it (`spare`) and one that cannot say.
    let mut silent = Host::new("lab-edge", "100.64.0.9");
    silent.id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0003);
    let agent_versions = [
        (live.id, "2026.10.13".to_owned()),
        (spare.id, "2026.11.1".to_owned()),
    ];
    let agent_release = viewmodel::agent_release::Latest::Published("2026.11.1".to_owned());

    // Two accounts and, between them, every rendering the row has: one with a
    // token and two repos depending on it (so the removal prompt exists), one
    // disabled with no token and nothing attributed (so the "No token" badge
    // and the *absent* prompt are covered too).
    let accounts = dump_accounts();
    let stored = StoredSecrets {
        neon: settings::StoredKey::Absent,
        sentry: settings::StoredKey::Stored,
        vercel: settings::StoredKey::Stored,
        actions_billing: settings::StoredKey::Absent,
        anthropic_admin: settings::StoredKey::Absent,
        openai_admin: settings::StoredKey::Absent,
        copilot_personal: settings::StoredKey::Absent,
        openclaw: settings::StoredKey::Absent,
        hosts: [live.id].into_iter().collect(),
        hosts_unread: Default::default(),
        account_keys: [(accounts[0].id, settings::StoredKey::Stored)]
            .into_iter()
            .collect(),
    };
    // A gateway configured *and* waiting on approval, so the fixture carries the
    // pairing block — the one part of this tab that only exists in a live
    // state, and therefore the one part a static fixture would otherwise never
    // cover.
    let settings = store::Settings {
        openclaw_gateway_url: "ws://gateway.local:7878".into(),
        // On in the fixture, off in `Settings::default()` — the checked
        // rendering of the toggle is the one a default fixture would never
        // show. The default itself is asserted in `crates/store`, where it
        // belongs, and again in the view tests below.
        crash_reporting_enabled: true,
        // This machine is added and the three other sources with steps are
        // not, so the fixture has a row to reopen and a catalog entry to add.
        local_monitoring_enabled: true,
        // Sentry with both of its parts, so its row reads as a source that is
        // set up and its steps open with both ticked.
        sentry_usage_enabled: true,
        sentry_crons_enabled: true,
        // Azure Cost with both of its parts, for the same reason.
        azure_storage_account: "acmestorage".into(),
        azure_cost_container: "cost-exports".into(),
        azure_monthly_budget_usd: 250.0,
        // Exactly one panel configured, for the same reason: the cadence rows
        // render two ways — an override (whose **Use default** button is live)
        // and a panel nobody has ever set — and a fixture carrying only one of
        // them leaves the other half of the group untested. Azure, because its
        // floor is the one that guards spend.
        panel_intervals: std::collections::BTreeMap::from([("azure_cost".to_owned(), 6 * 3600)]),
        ..settings
    };
    let facts = openclaw::fixture_state(openclaw::Fixture::Pairing).settings_facts();
    // Two, and one of them disabled, so the Services tab's row renders in both
    // of its states. Fixed uuids for the same reason the hosts have them: a
    // fixture that changes on every dump is one no test can assert an id
    // against.
    let vendors = dump_status_vendors();
    settings::view(
        settings::StoreSections {
            settings: &settings,
            hosts: &[live, spare, silent],
            agent_versions: &agent_versions,
            agent_release: &agent_release,
            // The dumped fixture has read nothing, so no part carries a
            // `lastRead`; specs add one through the stub's `edit` hook.
            part_reads: &settings::PartReads::default(),
            // Explicit, not `seeded_repos()`: nothing is seeded any more, and
            // this fixture is what the Playwright suite renders the Portfolio
            // tab from — an empty list would silently stop covering it.
            //
            // The first two are attributed to the first account, which is what
            // gives the Accounts tab a row whose removal actually costs
            // something. The third is unattributed — the state a repo added
            // while two accounts exist arrives in — so the Portfolio tab's
            // "Fetched by" picker is covered in both of its readings.
            repos: &[
                store::TrackedRepo {
                    account_id: Some(accounts[0].id),
                    ..store::TrackedRepo::new("acme/widget")
                },
                store::TrackedRepo {
                    account_id: Some(accounts[0].id),
                    ..store::TrackedRepo::new("acme/gadget")
                },
                store::TrackedRepo::new("acme/pipe-fitting"),
            ],
            vendors: &vendors,
            certificate_changed: &certificate_changed,
            plain_refused: &[],
            accounts: &accounts,
            tiles: &dashboard::default_layout()
                .tiles
                .into_iter()
                .map(|tile| settings::OverviewTile {
                    id: tile.id,
                    title: tile.title,
                    source: tile.source,
                    hidden: tile.hidden,
                })
                .collect::<Vec<_>>(),
        },
        &stored,
        &facts,
        // The state a contributor's own build is in: opted in (so the toggle is
        // covered in its *checked* rendering, which the default would not be)
        // on a build with no DSN compiled in. That combination is exactly the
        // one whose explanatory line matters, so the Playwright suite sees the
        // line rather than only the checkbox.
        settings::CrashFacts {
            build_has_dsn: false,
            active: false,
            needs_restart: true,
        },
        // An update on offer, which is the one Updates state a static fixture
        // would otherwise never reach: it is the only one carrying both
        // buttons and the release notes, and it is not the state any real
        // `--dump-settings` run would be in. The other three renderings are
        // covered by `update::view`'s own tests, where they cost nothing.
        {
            let mut updates = UpdateState::new();
            updates.found(
                "2026.8.114".to_owned(),
                Some("Signed, notarized releases and the in-app updater.".to_owned()),
            );
            update::view(&updates, Some("2026.8.113"))
        },
    )
}

/// The vendor accounts the Settings fixture carries.
///
/// Fixed uuids for the reason the hosts have them: a fixture that changes on
/// every dump is one no test can assert an id against. `secret_account` is
/// spelled out rather than left to `VendorAccount::new`, because what the store
/// holds is the *item name* and a fixture that skipped it would render a row
/// this build could not resolve a credential for.
fn dump_accounts() -> Vec<VendorAccount> {
    let mut work = VendorAccount::new(VendorKind::GitHub, "work", "");
    work.id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0021);
    work.secret_account = SecretKey::VendorToken(work.id).account();
    // One org watched, so the fixture carries the org list in its filled state
    // — the "No organizations watched" state rides the second account.
    work.orgs = Some(vec!["acme".to_owned()]);
    let mut personal = VendorAccount::new(VendorKind::GitHub, "personal", "");
    personal.id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0022);
    personal.secret_account = SecretKey::VendorToken(personal.id).account();
    personal.enabled = false;
    vec![work, personal]
}

/// The status vendors the Settings fixture carries.
///
/// Deliberately not real vendors of this stack: the panel ships no list (#284),
/// and a fixture naming one operator's dependencies is the shipped-example
/// problem in a different file.
fn dump_status_vendors() -> Vec<store::StatusVendor> {
    let mut watched = store::StatusVendor::new(
        "Example Cloud",
        "https://status.example.com",
        "k8w3r06qmzrp",
        "API",
    );
    watched.id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0011);
    let mut paused = store::StatusVendor::new(
        "Example Mail",
        "https://status.mail.example.com",
        "3f2p8q1x7z0d",
        "Outbound sending",
    );
    paused.id = Uuid::from_u128(0x0000_0000_0000_4000_8000_0000_0000_0012);
    paused.enabled = false;
    vec![watched, paused]
}

/// The rules the Settings fixture carries — the seeded three, plus the two
/// renderings seeding alone never reaches.
///
/// Every rendering the rule editor has, in one list.
///
/// Written out rather than grown from `seeded_rules()`, which is empty now —
/// a fixture derived from it would cover nothing at all. Between them these
/// five carry: a host-scoped Collapse, an all-hosts Hide, a live **expected
/// count** (the field's non-empty state), an **Expect** row whose
/// Collapse-only fields must therefore be absent, and a rule scoped to a host
/// that no longer exists — the case `rule_host_options` grows an extra option
/// for, and the one where a picker silently renders blank if it doesn't.
fn dump_container_rules() -> Vec<ContainerGroupRule> {
    let mut with_count = ContainerGroupRule::new(
        "api-*",
        "workflow jobs",
        store::ContainerRuleAction::Collapse,
    )
    .on_host("ubu-01");
    with_count.expected_count = Some(4);
    vec![
        ContainerGroupRule::new(
            "runner-*",
            "ci runners",
            store::ContainerRuleAction::Collapse,
        )
        .on_host("ubu-01"),
        with_count,
        ContainerGroupRule::new("ghcr.io/*", "", store::ContainerRuleAction::Hide),
        ContainerGroupRule::new("build-vm", "", store::ContainerRuleAction::Expect)
            .on_host(store::LOCAL_HOST_SCOPE),
        ContainerGroupRule::new(
            "legacy-*",
            "legacy jobs",
            store::ContainerRuleAction::Collapse,
        )
        .on_host("retired-box"),
    ]
}

/// The OpenClaw panel as a fixture, one per rendering it has.
fn dump_openclaw(kind: openclaw::Fixture) -> Value {
    openclaw::fixture_view(kind)
}

/// The Containers panel as a fixture.
///
/// Built from [`containers::fixture_state`] — a hand-made state rather than a
/// real poll, because the states worth testing (a collapsed group, a VM
/// recycling, one missing beyond grace, a remote section beside the local one)
/// cannot be produced on demand by whatever machine happens to run this.
///
/// `now` is fixed, not `now_unix()`, so the file is byte-stable across
/// regenerations: relative ages ("recycling 40s") would otherwise drift on
/// every dump and no test could assert one.
fn dump_containers(empty: bool) -> Value {
    const NOW: u64 = 1_700_000_000;
    if empty {
        // The zero-setup machine, plus a failed runtime: one sentence and a
        // footer, which is the other half of the panel's rendering.
        let mut state = containers::ContainersState::new();
        state.apply_local(
            Vec::new(),
            containers::parse::merge(
                vec![(
                    containers::parse::LocalRuntime::Docker,
                    Err(containers::parse::ReadFailure::ExitedWithError),
                )],
                std::collections::BTreeMap::new(),
            ),
            NOW - 90,
        );
        let mut payload = containers::view(
            &state,
            &[],
            &std::collections::BTreeMap::new(),
            NOW,
            DUMP_CONTAINERS_CADENCE_SECS,
        );
        payload["ruleEditor"] = settings::rules_section(&[], &[]);
        return payload;
    }
    let (state, rules, presence) = containers::fixture_state(NOW);
    let mut payload =
        containers::view(&state, &rules, &presence, NOW, DUMP_CONTAINERS_CADENCE_SECS);
    // The Settings fixture's rule list, not `fixture_state`'s: it carries every
    // rendering the editor has, including a scope naming a host that is gone.
    payload["ruleEditor"] = settings::rules_section(&dump_container_rules(), &[]);
    payload
}

/// The Repos and GitHub Runners panels as fixtures.
///
/// Built from [`github::fixture_state`] at a **fixed** `now`, for the same
/// reason `--dump-containers` is: every relative age in these payloads
/// (`3h37m` running, `recycling 40s`) would otherwise drift on every
/// regeneration and no test could assert one. `--empty` dumps the
/// no-credential state, which is the other half of both panels' rendering.
fn dump_github(empty: bool, runners: bool) -> Value {
    // 2026-05-29T12:05:00Z — the same instant `crates/github`'s own tests use
    // as "now", so a fixture and a unit test can be read side by side.
    let now = chrono::DateTime::from_timestamp(1_780_056_300, 0).expect("valid timestamp");
    let state = if empty {
        // `apply_unauthenticated`, not a fresh `new()`: a fresh state is the
        // *loading* one now, and dumping that under a name the suite reads as
        // "the no-credential rendering" would quietly re-point every assertion
        // at the wrong copy.
        let mut state = github::GitHubState::new();
        state.apply_unauthenticated();
        state
    } else {
        github::fixture_state(now)
    };
    if runners {
        github::runners_view(
            &state,
            &[github::FIXTURE_GROUP_LABEL.to_owned()],
            u64::try_from(now.timestamp()).unwrap_or(0),
        )
    } else {
        github::repos_view(&state, now)
    }
}

/// The overview fixture uses the exact same panel views as its live command.
fn dump_dashboard() -> Value {
    dump_dashboard_of(&dashboard::default_layout())
}

/// The same readings under another layout, so a fixture can hold a Rust-authored
/// attention chip target for a layout the default does not have.
fn dump_dashboard_of(layout: &store::DashboardLayout) -> Value {
    dump_dashboard_with(
        layout,
        dump_github(false, false),
        usage::Fixture::Measured,
        None,
    )
}

/// The chips layout, with the "Sources · N" chip (#871): the sources the
/// Settings fixture's own Sources page marks as needing setup, from the same
/// builder, so the two fixtures say the same thing.
fn dump_chips_dashboard() -> Value {
    let settings = dump_settings();
    let rows = settings["connections"]["rows"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let setup: Vec<Value> = rows
        .into_iter()
        .filter(|r| r["status"]["attention"] == true)
        .collect();
    dump_dashboard_with(
        &chips_layout(),
        dump_github(false, false),
        usage::Fixture::Measured,
        Some(&setup),
    )
}

/// The default overview over local usage on with no `~/.claude/projects`
/// (`--dump-dashboard --missing-logs`, #913): the AI Usage tile's Claude Code
/// row is `—` and says why.
fn dump_missing_logs_dashboard() -> Value {
    dump_dashboard_with(
        &dashboard::default_layout(),
        dump_github(false, false),
        usage::Fixture::MissingLogs,
        None,
    )
}

/// The default overview over the AI Usage `--plan-statusline` reading
/// (`--dump-dashboard --plan-statusline`, #808): Claude's plan read refused,
/// its card filled from Claude Code's status line and saying so in `source`.
fn dump_statusline_dashboard() -> Value {
    dump_dashboard_with(
        &dashboard::default_layout(),
        dump_github(false, false),
        usage::Fixture::StatusLine,
        None,
    )
}

/// The overview over the three-owner Repos fixture (`--dump-dashboard
/// --owners`): one wide tile showing every repo, so Cards packs at full width,
/// and one medium tile limited to 5 per owner.
fn dump_owners_dashboard() -> Value {
    let mut layout = dashboard::default_layout();
    let mut all = store::DashboardTile::new("repos-all", "ghWorkflows", "GitHub Repos", "all");
    all.width = "wide".into();
    all.row_limit = "all".into();
    let mut five = store::DashboardTile::new("repos-five", "ghWorkflows", "Five Per Owner", "all");
    five.width = "medium".into();
    five.row_limit = "5".into();
    layout.tiles = vec![all, five];
    dump_dashboard_with(
        &layout,
        dump_github_owners(),
        usage::Fixture::Measured,
        None,
    )
}

fn dump_dashboard_with(
    layout: &store::DashboardLayout,
    repos: Value,
    ai_usage: usage::Fixture,
    setup: Option<&[Value]>,
) -> Value {
    let mut hosts = dump_cockpit(1200.0, 3, HostOverflowMode::Stack);
    hosts["id"] = json!("hosts");
    // The Machines tile's GPU meters need a GPU to draw: ubu-01 serves a local
    // model from a 24 GB card, the shape the tile grew those meters for. Only
    // here — the cockpit fixtures keep the GPU-less host their specs assert.
    let mut serving = dump_snapshot();
    serving.gpu = wire::Gpu {
        usage: Some(97.0),
        vram_used_gb: Some(22.1),
        vram_total_gb: Some(24.0),
        unified_memory: Some(false),
    };
    assert_eq!(
        hosts["hosts"][1]["id"], "ubu-01",
        "the remote host the fixture swaps"
    );
    hosts["hosts"][1] = dump_card_of("ubu-01", &serving, &Connection::Live);
    machine_alerts::attach(&mut hosts, &store::machine_alerts::MachineAlerts::default());
    // One cadence set and the rest untouched, so the fixture carries both
    // renderings the control has ("Set to ..." and "Using the default").
    let mut cadences = store::settings::Settings::default();
    cadences.set_panel_interval_secs(store::settings::PanelInterval::AzureCost, 6 * 3600);
    let mut payloads = vec![
        hosts,
        repos,
        dump_github(false, true),
        dump_containers(false),
        services::view(&services::fixture_statuses(), true),
        dump_crons(crons::Fixture::Alerting, false),
        dump_ai_usage(ai_usage, false),
        dump_usage(usage::Fixture::Measured, false, FIXTURE_USAGE_QUOTA),
        dump_azure(azure::Fixture::Measured, false, FIXTURE_AZURE_BUDGET),
        dump_actions_billing(actions_billing::Fixture::Measured, false),
        dump_openclaw(openclaw::Fixture::Connected),
    ];
    cadence::attach(&mut payloads, &cadences);
    let mut view = dashboard::view_with_setup(layout, &payloads, setup);
    // The real payload's shape, off as in a fresh store: an e2e spec that wants
    // the readout turns it on in its own copy.
    view["windowSize"] = crate::settings::window_size_readout(&cadences);
    // The real payload always carries the key; no update is waiting here.
    view["updateAvailable"] = Value::Null;
    view
}

/// The layout behind `sample-dashboard-chips.json`: one source per way an
/// attention chip can lead. Repos has a tile whose scope misses a failing repo,
/// Runners has only a hidden tile, and Machines has two tiles that keep every
/// row. The rest keep the default's one tile, or none.
fn chips_layout() -> store::DashboardLayout {
    let mut layout = dashboard::default_layout();
    layout.tiles[1].scope = "healthy".into();
    layout.tiles[2].hidden = true;
    let mut second = layout.tiles[0].clone();
    second.id = "hosts-second".into();
    second.title = "Spare Machines".into();
    layout.tiles.push(second);
    layout
}

/// Returns the path argument following `flag` if `flag` is present, falling
/// back to `default` when the flag is given with no path.
fn dump_flag_path(args: &[String], flag: &str, default: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    Some(args.get(i + 1).cloned().unwrap_or_else(|| default.into()))
}

/// The value following `flag`, parsed, or `default` when it is absent or
/// unparseable. Backs `--width` (the grid width a `--dump-cockpit` payload is
/// computed for) and `--hosts` (how many of the dumped hosts to include), so
/// one dump flag can produce the wide, stacked and empty fixtures.
fn value_flag<T: std::str::FromStr>(args: &[String], flag: &str, default: T) -> T {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn write_json(path: &str, value: &Value) {
    std::fs::write(path, serde_json::to_string_pretty(value).unwrap()).expect("write view-model");
    println!("wrote {path}");
}

/// Handles every `--dump*` flag, returning `true` when one was given and the
/// process should exit without starting a window.
fn run_dump(args: &[String]) -> bool {
    // `--showcase` swaps any of the panel dumps below for its marketing
    // counterpart — see "The showcase fixtures" above.
    let showcase = args.iter().any(|arg| arg == "--showcase");
    if let Some(path) = dump_flag_path(args, "--dump-dashboard", "sample-dashboard.json") {
        let mut snapshot = if showcase {
            dump_showcase_dashboard()
        } else if args.iter().any(|arg| arg == "--chips") {
            dump_chips_dashboard()
        } else if args.iter().any(|arg| arg == "--owners") {
            dump_owners_dashboard()
        } else if args.iter().any(|arg| arg == "--plan-statusline") {
            dump_statusline_dashboard()
        } else if args.iter().any(|arg| arg == "--missing-logs") {
            dump_missing_logs_dashboard()
        } else {
            dump_dashboard()
        };
        if args.iter().any(|arg| arg == "--expanded") {
            let mut layout = dashboard::default_layout();
            let repos = &mut layout.tiles[1];
            repos.row_limit = "all".into();
            repos.sort_by = "issues".into();
            repos.sort_descending = true;
            let runners = &mut layout.tiles[2];
            runners.row_limit = "all".into();
            snapshot["tiles"] = json!(layout
                .tiles
                .iter()
                .map(|t| dashboard::preview(t, &snapshot).unwrap())
                .collect::<Vec<_>>());
            snapshot["layout"] = json!(layout);
        }
        write_json(&path, &snapshot);
        return true;
    }
    if let Some(path) = dump_flag_path(args, "--dump", "sample.json") {
        write_json(&path, &dump_single(&Connection::Live));
        return true;
    }
    // The unreachable counterpart to --dump, so tests/frontend/layout.spec.js
    // can assert "a host we cannot contact renders nothing at all" against two
    // Rust-derived fixtures rather than hand-building the second in JS -- a
    // hand-built fixture can't notice viewmodel's own state string or message
    // format drifting out from under it.
    if let Some(path) = dump_flag_path(args, "--dump-unreachable", "sample-unreachable.json") {
        write_json(
            &path,
            &dump_pending(&Pending::Unreachable {
                message: unreachable_message(),
                age_secs: Some(2),
            }),
        );
        return true;
    }
    // The #182 rendering, and the one no other fixture can reach: the poll
    // SUCCEEDED and the card is stale anyway, because the agent's own
    // `/v1/health` says its sampler stopped. Same underlying snapshot as
    // `--dump` again, so the Playwright suite asserts the same "only the badge
    // changes" rule against a case whose badge nothing on this side produced.
    if let Some(path) = dump_flag_path(args, "--dump-sampler-stale", "sample-sampler-stale.json") {
        write_json(
            &path,
            &dump_single(&Connection::SamplerStale {
                // The agent's own `sampleAgeSeconds`, at a fixed value for the
                // same byte-stability reason every other fixture pins its
                // clocks: a relative age computed at dump time would drift on
                // every regeneration.
                sample_age_secs: Some(300),
            }),
        );
        return true;
    }
    if let Some(path) = dump_flag_path(args, "--dump-cockpit", "sample-cockpit.json") {
        // 3 * 900 + 2 * 16 — exactly the width three cards need side by side.
        let default_width = 3.0 * HOST_CARD_MIN_WIDTH + 2.0 * SPACING;
        // `--tabs` is the General tab's `Show as tabs`, not a width: it only
        // changes the payload where the cards were going to stack anyway, so
        // it is dumped alongside `--width` rather than instead of it.
        let overflow = if args.iter().any(|arg| arg == "--tabs") {
            HostOverflowMode::Tabs
        } else {
            HostOverflowMode::Stack
        };
        if showcase {
            write_json(
                &path,
                &dump_showcase_cockpit(value_flag(args, "--width", default_width)),
            );
            return true;
        }
        write_json(
            &path,
            &dump_cockpit(
                value_flag(args, "--width", default_width),
                value_flag(args, "--hosts", 3),
                overflow,
            ),
        );
        return true;
    }
    if let Some(path) = dump_flag_path(args, "--dump-settings", "sample-settings.json") {
        write_json(&path, &dump_settings());
        return true;
    }
    if let Some(path) = dump_flag_path(args, "--dump-containers", "sample-containers.json") {
        if showcase {
            write_json(&path, &dump_containers_showcase());
        } else {
            write_json(
                &path,
                &dump_containers(args.iter().any(|arg| arg == "--empty")),
            );
        }
        return true;
    }
    let empty = args.iter().any(|arg| arg == "--empty");
    let stale = args.iter().any(|arg| arg == "--stale");
    if let Some(path) = dump_flag_path(args, "--dump-repos", "sample-repos.json") {
        if showcase {
            write_json(&path, &dump_github_showcase(false));
        } else if args.iter().any(|arg| arg == "--owners") {
            write_json(&path, &dump_github_owners());
        } else {
            write_json(&path, &dump_github(empty, false));
        }
        return true;
    }
    if let Some(path) = dump_flag_path(args, "--dump-runners", "sample-runners.json") {
        if showcase {
            write_json(&path, &dump_github_showcase(true));
        } else {
            write_json(&path, &dump_github(empty, true));
        }
        return true;
    }
    let usage_fixture = || {
        if empty {
            usage::Fixture::Empty
        } else if args.iter().any(|arg| arg == "--unmeasured") {
            usage::Fixture::Unmeasured
        } else if args.iter().any(|arg| arg == "--plan-edges") {
            usage::Fixture::PlanEdges
        } else if args.iter().any(|arg| arg == "--plan-statusline") {
            usage::Fixture::StatusLine
        } else if showcase {
            usage::Fixture::Showcase
        } else {
            usage::Fixture::Measured
        }
    };
    if let Some(path) = dump_flag_path(args, "--dump-ai-usage", "sample-ai-usage.json") {
        write_json(&path, &dump_ai_usage(usage_fixture(), stale));
        return true;
    }
    if let Some(path) = dump_flag_path(args, "--dump-usage", "sample-usage.json") {
        let kind = usage_fixture();
        let quota = if showcase {
            SHOWCASE_USAGE_QUOTA
        } else {
            FIXTURE_USAGE_QUOTA
        };
        write_json(&path, &dump_usage(kind, stale, quota));
        return true;
    }
    if let Some(path) = dump_flag_path(args, "--dump-azure", "sample-azure.json") {
        let kind = if empty {
            azure::Fixture::Unconfigured
        } else if args.iter().any(|arg| arg == "--fallback") {
            azure::Fixture::Fallback
        } else if args.iter().any(|arg| arg == "--error") {
            azure::Fixture::Failed
        } else {
            azure::Fixture::Measured
        };
        let budget = if showcase {
            SHOWCASE_AZURE_BUDGET
        } else {
            FIXTURE_AZURE_BUDGET
        };
        write_json(&path, &dump_azure(kind, stale, budget));
        return true;
    }
    if let Some(path) = dump_flag_path(
        args,
        "--dump-actions-billing",
        "sample-actions-billing.json",
    ) {
        let kind = if args.iter().any(|arg| arg == "--unconfigured") {
            actions_billing::Fixture::Unconfigured
        } else if empty {
            actions_billing::Fixture::Empty
        } else if args.iter().any(|arg| arg == "--error") {
            actions_billing::Fixture::Failed
        } else if args.iter().any(|arg| arg == "--no-budget") {
            actions_billing::Fixture::NoBudget
        } else if args.iter().any(|arg| arg == "--over-budget") {
            actions_billing::Fixture::OverBudget
        } else if args.iter().any(|arg| arg == "--zero-budget-over") {
            actions_billing::Fixture::ZeroBudgetOver
        } else if args.iter().any(|arg| arg == "--spike") {
            actions_billing::Fixture::Spike
        } else if args.iter().any(|arg| arg == "--macos-on-self-hosted") {
            actions_billing::Fixture::MacosOnSelfHosted
        } else if args.iter().any(|arg| arg == "--first-day") {
            actions_billing::Fixture::FirstDay
        } else {
            actions_billing::Fixture::Measured
        };
        write_json(&path, &dump_actions_billing(kind, stale));
        return true;
    }
    if let Some(path) = dump_flag_path(args, "--dump-services", "sample-services.json") {
        // `--empty` is a pass that *looked* and found nothing to watch — the
        // rendering an unconfigured cockpit gets now that the vendor list is
        // derived (#284/#375), and the one that must never read "all clear".
        let statuses = if showcase {
            services::showcase_statuses()
        } else if empty {
            let mut statuses = services::ServiceStatuses::new();
            statuses.watching(Vec::new());
            statuses
        } else if args.iter().any(|arg| arg == "--loading") {
            // No pass has run: the watched set is not derived yet, so the
            // panel's loading line, built by the real `view`.
            services::ServiceStatuses::new()
        } else {
            let mut statuses = services::fixture_statuses();
            if stale {
                // The last good pass an hour ago, against the default cadence's
                // window: the footer's amber line.
                statuses.pass_finished(panel::now_unix().saturating_sub(3600), 5, 0);
            } else if args.iter().any(|arg| arg == "--fresh") {
                // A real pass that just finished (5 read, 0 failed): the footer
                // is null because the clock is current, not because it never ran.
                statuses.pass_finished(panel::now_unix(), 5, 0);
            }
            statuses
        };
        write_json(&path, &services::view(&statuses, true));
        return true;
    }
    if let Some(path) = dump_flag_path(args, "--dump-crons", "sample-crons.json") {
        let kind = if empty || showcase {
            crons::Fixture::Healthy
        } else if args.iter().any(|arg| arg == "--blind") {
            crons::Fixture::Blind
        } else if args.iter().any(|arg| arg == "--error") {
            crons::Fixture::Failed
        } else if args.iter().any(|arg| arg == "--unconfigured") {
            crons::Fixture::Unconfigured
        } else {
            crons::Fixture::Alerting
        };
        write_json(&path, &dump_crons(kind, stale));
        return true;
    }
    if let Some(path) = dump_flag_path(args, "--dump-openclaw", "sample-openclaw.json") {
        let kind = if showcase {
            openclaw::Fixture::Showcase
        } else if empty {
            openclaw::Fixture::Empty
        } else if args.iter().any(|arg| arg == "--pairing") {
            openclaw::Fixture::Pairing
        } else if args.iter().any(|arg| arg == "--idle") {
            openclaw::Fixture::Idle
        } else if args.iter().any(|arg| arg == "--error") {
            openclaw::Fixture::Disconnected
        } else if args.iter().any(|arg| arg == "--unmeasured") {
            openclaw::Fixture::Unmeasured
        } else {
            openclaw::Fixture::Connected
        };
        write_json(&path, &dump_openclaw(kind));
        return true;
    }
    false
}

/// Where the store lives. `SOLADOR_STORE_DIR` overrides the platform default
/// so a smoke run or a throwaway experiment can seed a scratch store instead
/// of editing the real one (see the manual IPC smoke test in `app/README.md`).
///
/// `github_token_present` is the store's v1 → v2 migration input: `crates/store`
/// never reads the credential store itself, so this side of the boundary owns
/// looking. Only [`Credential::Present`] counts — an unreadable keychain is not
/// evidence of an absent token, and the store treats a `false` as "ask again
/// next launch" rather than as a finished migration.
fn open_store(github_token_present: bool) -> Result<Store, StoreError> {
    // The same rule `solador-app host` finds the hand-off socket by.
    match Store::dir_override() {
        Some(dir) => Store::open_in(dir, github_token_present),
        None => Store::open(github_token_present),
    }
}

/// One host as `SOLADOR_SEED_HOST` spells it.
#[derive(Debug, PartialEq, Eq)]
struct SeedHost {
    name: String,
    address: String,
    port: u16,
    token: String,
}

/// Parses `"name|address|port|token"`, byte-for-byte the same rules as
/// `RemoteHostsCoordinator.seedFromEnvironmentIfNeeded()` in the original: empty
/// fields are kept (not skipped) when splitting, name and address are
/// required and must be non-empty, an unparseable or absent port falls back
/// to the agent default, and an absent token is the empty string.
fn parse_seed_host(raw: &str) -> Option<SeedHost> {
    let parts: Vec<&str> = raw.split('|').collect();
    let (name, address) = (*parts.first()?, *parts.get(1)?);
    if name.is_empty() || address.is_empty() {
        return None;
    }
    Some(SeedHost {
        name: name.to_string(),
        address: address.to_string(),
        port: parts
            .get(2)
            .and_then(|p| p.parse().ok())
            .unwrap_or(store::DEFAULT_AGENT_PORT),
        token: parts.get(3).map_or(String::new(), ToString::to_string),
    })
}

/// Provisions a host from `SOLADOR_SEED_HOST` if one with that address is
/// not already configured — headless/first-run setup, exactly as in the original.
///
/// The same-address no-op is what makes this safe to leave set: relaunching
/// with the variable still exported must not accumulate duplicate hosts, and
/// address (not name) is the identity because the name is the editable field.
///
/// Returns the id of the host it added, or `None` when it did nothing.
///
/// The original app skips this entirely under `DemoMode.isEnabled`
/// (the app entry point), so a synthetic demo host is never written to real
/// storage. This shell has no demo mode yet; when it gains one, the skip goes
/// at this function's only call site, not inside it.
fn seed_from_env(
    store: &mut Store,
    credentials: &dyn CredentialStore,
    raw: Option<&str>,
) -> Result<Option<String>, StoreError> {
    let Some(seed) = raw.and_then(parse_seed_host) else {
        return Ok(None);
    };
    if store.hosts().iter().any(|h| h.address == seed.address) {
        return Ok(None);
    }

    let mut host = Host::new(seed.name, seed.address);
    host.port = seed.port;
    let id = host.id;
    store.upsert_host(host);
    store.save()?;

    if !seed.token.is_empty() {
        // The token goes to the OS credential store keyed by the id above,
        // never into the store file. A credential-store failure is reported
        // and not fatal: the host row is already saved, and the operator can
        // re-enter the token -- losing the row too would be the worse outcome.
        if let Err(e) = credentials.set_secret(SecretKey::HostToken(id), &seed.token) {
            eprintln!("could not store the seeded host's token: {e}");
        }
    }
    Ok(Some(id.to_string()))
}

/// Enabled **remote** hosts in the cockpit's display order.
///
/// Sorted by name, matching the original coordinator's `SortDescriptor(\.name)`.
/// The local machine is not in this list and never sorts against it: the original
/// cockpit puts it first unconditionally (`HostsPanel.hosts` is
/// `[local] + remoteHosts.hosts`), and so does [`cockpit_cards`].
fn display_order(hosts: &[Host]) -> Vec<&Host> {
    let mut enabled: Vec<&Host> = hosts.iter().filter(|h| h.enabled).collect();
    enabled.sort_by(|a, b| a.name.cmp(&b.name));
    enabled
}

/// The app's shared state, fresh. One place, so startup and the tests build the
/// same thing and a test can hold the real wake and cadence wiring.
fn new_app(
    store: Store,
    credentials: impl CredentialStore + Send + Sync + 'static,
    runtime: tokio::runtime::Handle,
    crash_reporting: crashreport::Reporting,
) -> App {
    App {
        store: Mutex::new(store),
        credentials: Box::new(credentials),
        hosts: Mutex::new(Vec::new()),
        local: Arc::new(Mutex::new(LocalHostState::new())),
        containers: Mutex::new(ContainersState::new()),
        containers_wake: tokio::sync::Notify::new(),
        github: Mutex::new(GitHubState::new()),
        github_wake: tokio::sync::Notify::new(),
        services_wake: tokio::sync::Notify::new(),
        usage: Mutex::new(UsageState::new()),
        usage_wake: tokio::sync::Notify::new(),
        usage_providers_due: std::sync::atomic::AtomicBool::new(false),
        usage_rollups_due: std::sync::atomic::AtomicBool::new(false),
        plan_usage_wake: tokio::sync::Notify::new(),
        crons: Mutex::new(CronsState::new()),
        crons_wake: tokio::sync::Notify::new(),
        azure: Mutex::new(AzureState::new()),
        azure_wake: tokio::sync::Notify::new(),
        actions_billing: Mutex::new(ActionsBillingState::new()),
        actions_billing_wake: tokio::sync::Notify::new(),
        read_passes: settings::ReadPasses::default(),
        openclaw: Mutex::new(OpenClawState::new()),
        openclaw_wake: tokio::sync::Notify::new(),
        approvals: Mutex::new(github::notify::ApprovalWatch::new()),
        discovered: Mutex::new(std::collections::HashMap::new()),
        service_status: Mutex::new(services::StatusWatch::new()),
        services: Mutex::new(services::ServiceStatuses::new()),
        host_reachability: Mutex::new(services::HostWatch::new()),
        update: Mutex::new(UpdateState::new()),
        agent_release: Mutex::new(viewmodel::agent_release::Latest::NotChecked),
        stored_secrets: Mutex::new(None),
        handle: std::sync::OnceLock::new(),
        runtime,
        crash_reporting,
    }
}

/// Read the operator's answer out of the store and start reporting only if it
/// is yes.
///
/// The store is already open by the time this runs, so the answer is genuinely
/// known here and `OptIn` is `Granted` or `Declined` — never `Unknown`. That
/// third state is the *default* of the enum precisely so that a caller who has
/// not looked cannot accidentally read as consent; refusing is what an unread
/// preference has to mean.
///
/// The DSN is [`crashreport::BUILD_DSN`], compiled in. On a clean clone there
/// is none and this is a silent no-op — the common case, and not a failure.
/// Nothing is printed for the ordinary "off" state either: a line every launch
/// saying a disabled feature is disabled is noise. The three lines below are
/// each about something an operator would otherwise be misled by.
fn start_crash_reporting(store: &Store) -> crashreport::Reporting {
    let opt_in = if store.settings().crash_reporting_enabled {
        crashreport::OptIn::Granted
    } else {
        crashreport::OptIn::Declined
    };
    let reporting = crashreport::start(crashreport::Config {
        opt_in,
        dsn: crashreport::BUILD_DSN,
        release: settings::VERSION,
        // Never a machine name, a user or a host — this is a build profile and
        // nothing else. Sentry stamps it on every event.
        environment: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
    });
    match reporting.decision() {
        // The common case, and the default. Silence.
        crashreport::Decision::Disabled(crashreport::DisabledReason::OptedOut) => {}
        // Turned on and going nowhere. Silent as far as the *user* is concerned
        // — no dialog, no error, nothing fails — but saying so once on the
        // terminal is the difference between "this build cannot report" and
        // "the toggle does nothing", which look identical from the UI.
        crashreport::Decision::Disabled(reason) => {
            eprintln!("crash reporting: {}", reason.user_message());
        }
        crashreport::Decision::Enabled(_) => {
            eprintln!("crash reporting: on (opted in); panics are scrubbed before they are sent");
        }
    }
    reporting
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // `solador-app host …` (and the `solador` symlink): the command mode, which
    // hands hosts to the running instance and touches nothing itself — no
    // store open, no keychain, no window. Decided before anything else here
    // runs, because everything below opens the store.
    if let Some(code) = hostsetup::cli::dispatch(&args) {
        std::process::exit(code);
    }
    if run_dump(&args) {
        return;
    }

    // Tokens live in the OS credential store, never in the store file.
    let credentials = KeyringStore::new();

    // Read before the store opens, because the store's v1 -> v2 migration
    // needs the answer and `crates/store` deliberately cannot get it itself.
    // It has to happen before the credential consolidation below, which needs
    // `store.hosts()` and so cannot run first. Unreadable is not absent.
    let github_token_present = matches!(
        read_credential(&credentials, SecretKey::GitHubAccessToken),
        Credential::Present(_)
    );

    let mut store = match open_store(github_token_present) {
        Ok(store) => store,
        Err(e) => {
            eprintln!("could not open the Solador store: {e}");
            std::process::exit(1);
        }
    };

    // One-shot: copy legacy per-item secrets into the consolidated blob
    // (secrets_v1) so steady state reads exactly one keychain item. Must run
    // before anything can write a secret -- including the seed path just
    // below, the one write that happens before `App` exists -- since an
    // early write would create the blob and shadow unmigrated legacy values.
    // Host ids come from the store as loaded, before seeding: a seeded host
    // is new by construction (`seed_from_env` only adds one when its address
    // isn't already tracked), so its id never had a legacy item to miss.
    // Count only; never values.
    //
    // Skipped entirely under `SOLADOR_STORE_DIR`: that variable points
    // `store.json` at a scratch directory, but the credential *service*
    // stays the real one (see `open_store`) -- so a scratch/smoke run would
    // migrate against whatever host list the scratch store happens to have
    // (typically none), write the real `secrets_v1` blob from that host
    // list, and permanently freeze migration (it no-ops once the blob
    // exists), leaving every real host's token unreadable on the next real
    // launch. `migrate_legacy`'s own "blob already exists" guard can't catch
    // this: an empty or wrong host list still looks like "nothing to copy",
    // not a scratch run.
    if Store::dir_override().is_none() {
        let mut migrate_keys = SecretKey::static_migration_keys();
        migrate_keys.extend(store.hosts().iter().map(|h| SecretKey::HostToken(h.id)));
        match credentials.migrate_legacy(&migrate_keys) {
            Ok(0) => {}
            Ok(n) => {
                eprintln!(
                    "secrets: migrated {n} credential(s) into the consolidated keychain item"
                );
            }
            Err(e) => {
                eprintln!("secrets: migration failed (legacy items still readable): {e}");
            }
        }
    }

    let seed = std::env::var("SOLADOR_SEED_HOST").ok();
    if let Err(e) = seed_from_env(&mut store, &credentials, seed.as_deref()) {
        eprintln!("could not seed a host from SOLADOR_SEED_HOST: {e}");
    }

    // Crash reporting, as early as the operator's answer can be known — which
    // is here, and not one line sooner: the answer lives in the store, so
    // anything that panics while the store is opening or while the credential
    // migrations run is deliberately not reported. Asking permission first is
    // the whole feature; a report from before permission was read would be the
    // one thing this must never send.
    let reporting = start_crash_reporting(&store);

    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let app = Arc::new(new_app(store, credentials, rt.handle().clone(), reporting));
    // One task per host: an unreachable host's 5s client timeout must not hold
    // up any other host's tick. Startup is the same code path a settings edit
    // takes, so there is one definition of "which hosts are polled".
    reload_hosts(&app);
    // The overview's "Sources · N" chip counts from a credential snapshot, filled
    // once now and off this thread: a keychain that asks to be unlocked must not
    // hold the window back (#871).
    let launch_fill = Arc::clone(&app);
    rt.spawn_blocking(move || {
        refresh_stored_secrets(&launch_fill);
    });
    // The other end of `solador-app host …`: hosts handed over on the local
    // hand-off channel (a Unix socket, a Windows named pipe) are added through the same code Settings uses, so this process
    // stays the only writer of the store and the keychain (crates/hostsetup).
    rt.spawn(handoff::serve(Arc::clone(&app)));
    // The containers panel polls on its own 10s cadence and reads the poll set
    // rather than owning one, so a host added in Settings joins it on the next
    // tick with no reload of its own.
    rt.spawn(containers_loop(Arc::clone(&app)));
    // `/v1/health` on its own slow cadence, over the same poll set: the only
    // source that can tell a *succeeding* poll it is being served frozen
    // numbers. It reads the poll set rather than owning one, so a host added in
    // Settings joins it on the next tick.
    rt.spawn(health_loop(Arc::clone(&app)));
    // The newest verified agent release (#489): once now, then hourly. Settings
    // compares each host's health-reported version against it.
    rt.spawn(agent_release_loop(Arc::clone(&app)));
    rt.spawn(hosts_watch_loop(Arc::clone(&app)));
    rt.spawn(resume_loop(Arc::clone(&app)));
    // The GitHub panels run on their own cadence and read the portfolio and the
    // token on every pass, so an edit in Settings joins them on the next pass —
    // which `wake_github` makes immediate.
    rt.spawn(github_loop(Arc::clone(&app)));
    // Service health, on a cadence and a loop of its own (#615), and needing no
    // credential — it starts whether or not a GitHub token exists.
    rt.spawn(services_loop(Arc::clone(&app)));
    // This machine, on the host cadence — the card that leads the grid.
    let local_app = Arc::clone(&app);
    rt.spawn(local::poll_loop(
        Arc::clone(&app.local),
        POLL_INTERVAL,
        move || local_monitoring_on(&local_app.store),
    ));
    // Usage: Claude on its rollup cadence, Neon, Sentry and Vercel on their own cadence
    // inside the same loop.
    rt.spawn(usage_loop(Arc::clone(&app)));
    rt.spawn(plan_usage_loop(Arc::clone(&app)));
    // Sentry cron monitors, on the same default hourly cadence as the Sentry read
    // inside the usage loop — a persistence watch, not a real-time alarm.
    rt.spawn(crons_loop(Arc::clone(&app)));
    // Azure cost, on the reader's own 4h cadence.
    rt.spawn(azure_loop(Arc::clone(&app)));
    // Actions billing, hourly by default like the metered providers.
    rt.spawn(actions_billing_loop(Arc::clone(&app)));
    // OpenClaw: a live WebSocket, not a cadence. It idles at once when no
    // gateway is configured and wakes the moment one is saved.
    rt.spawn(openclaw_loop(Arc::clone(&app)));

    window_state::configure(tauri::Builder::default())
        // Opening a repo row's Actions page, or the one waiting run's page.
        // The webview's grant is one command, scoped to two URL shapes:
        // `https://github.com/*/*/actions`, composed by `github::actions_url`,
        // and `https://github.com/*/*/actions/runs/*`, composed by
        // `github::run_url` — see `capabilities/default.json`.
        .plugin(tauri_plugin_opener::init())
        // Needs-approval banners. Registered so `NotificationExt` resolves in
        // `deliver_approval_notices`; granted nothing, because only Rust ever
        // calls it.
        .plugin(tauri_plugin_notification::init())
        // The in-app updater (#308). Granted nothing either, for the stronger
        // version of the same reason: `run_update_check` and
        // `run_update_install` are the only callers, so the webview cannot
        // reach a plugin whose job is to download and unpack executable code.
        // The frontend's whole share is `update_status` / `update_check` /
        // `update_install`, which are app-defined and need no ACL entry.
        //
        // The comparator is not a preference either (#353). Left alone, the
        // plugin evaluates `release.version > package_info().version`, and
        // `package_info().version` is `tauri.conf.json`'s `version` — a key
        // this repo deliberately does not author (#303), so Tauri falls back to
        // `app/src-tauri/Cargo.toml`'s unpublished `0.1.0`. Every CalVer ever
        // released is greater than that, so every build without the release
        // `--config` overlay was told it was behind, on every launch, forever.
        // `UpdaterBuilder` has no `current_version` setter — the field is
        // private and set from `package_info()` — so this is the supported
        // seam. The `current` handed in is that wrong number and is discarded;
        // `settings::VERSION` is the git-derived CalVer `build.rs` publishes
        // for every profile, and is what the app actually is.
        .plugin(
            tauri_plugin_updater::Builder::new()
                .default_version_comparator(|_package_info_version, release| {
                    viewmodel::update::is_newer(settings::VERSION, &release.version.to_string())
                })
                .build(),
        )
        .manage(Arc::clone(&app))
        .setup({
            let app = Arc::clone(&app);
            move |shell| {
                // Before the handle, deliberately: `deliver_banners` drops
                // every notice until the handle exists, so claiming the
                // notification identity here is provably ahead of the first
                // banner — and therefore ahead of the plugin's own
                // `set_application`, which only runs on the first `show()`.
                #[cfg(target_os = "macos")]
                claim_notification_identity(&shell.config().identifier);
                // The poll loops are already running; this is the moment they
                // gain a way to reach the OS.
                let _ = app.handle.set(shell.handle().clone());
                // The launch update check (#308), and the ONLY automatic one.
                // After the handle, necessarily: it is what `updater()` is
                // reached through, and what the banner is delivered over.
                //
                // Spawned rather than awaited — this hook runs before the
                // window is shown, and a release server that never answers
                // must not be able to hold the cockpit closed.
                let checking = Arc::clone(&app);
                app.runtime.spawn(run_update_check(checking));
                Ok(())
            }
        })
        .invoke_handler(tauri::generate_handler![
            dashboard_view,
            dashboard_preview,
            dashboard_save,
            cockpit,
            containers,
            repos,
            runners,
            runners_forget,
            usage,
            ai_usage,
            azure_cost,
            actions_billing,
            services,
            crons,
            openclaw,
            update_status,
            update_check,
            update_install,
            open_about_link,
            settings_view,
            machine_save_alerts,
            actions_billing_save_alerts,
            machine_acknowledge_warning,
            machine_set_volume_hidden,
            runner_group_label_add,
            runner_group_label_remove,
            runner_group_label_move,
            panel_interval_save,
            panel_interval_clear,
            settings_set_crash_reporting,
            settings_set_show_window_size,
            settings_save_source,
            settings_add_host,
            settings_probe_host_certificate,
            settings_set_host_enabled,
            settings_set_local_enabled,
            settings_remove_host,
            container_rule_add,
            container_rule_set,
            container_rule_remove,
            container_rule_move,
            settings_test_host,
            settings_check_source,
            settings_save_host,
            settings_add_repo,
            settings_remove_repo,
            settings_set_repo_enabled,
            settings_set_repo_workflows,
            settings_set_repo_account,
            settings_set_repos_account,
            settings_set_repo_tracked,
            settings_discover_repos,
            settings_search_repos,
            settings_set_account_enabled,
            settings_set_account_org,
            settings_openclaw_retry,
            settings_probe_status_vendor,
            settings_save_status_vendor,
            settings_set_status_vendor_enabled,
            settings_remove_status_vendor,
            window_fit::window_fit_height,
            title_bar::window_chrome,
        ])
        .run(tauri::generate_context!())
        .expect("failed to start");

    // Keep the runtime alive for the lifetime of the app.
    drop(rt);
}

#[cfg(test)]
mod tests {
    use super::*;
    use store::settings::ClampOutcome;
    use store::{MemoryCredentialStore, SecretError};

    fn plan_fixture() -> (tempfile::TempDir, Mutex<Store>, Mutex<UsageState>) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in(dir.path(), false).unwrap();
        (dir, Mutex::new(store), Mutex::new(UsageState::new()))
    }

    #[test]
    fn a_plan_enable_whose_save_fails_is_put_back_to_off() {
        let (dir, store, usage) = plan_fixture();
        // Make the save fail: its directory becomes a file.
        std::fs::remove_dir_all(dir.path()).unwrap();
        std::fs::write(dir.path(), b"not a directory").unwrap();
        let status = apply_plan_usage(&store, &usage, "claude", true)
            .status()
            .unwrap();
        assert!(status.starts_with("Failed"), "{status}");
        assert!(
            !store.lock().unwrap().settings().claude_plan_usage_enabled,
            "an enable that did not persist must not stay on"
        );
        std::fs::remove_file(dir.path()).unwrap();
        std::fs::create_dir(dir.path()).unwrap();
    }

    /// An unknown provider changed nothing, so it wakes nothing; a known one
    /// wakes the plan loop. Negative control: notify before the `Skipped` arm
    /// and the first assertion fails.
    #[test]
    fn an_unknown_plan_provider_does_not_wake_the_loop_but_a_known_one_does() {
        let (_dir, _rt, app) = test_app();
        let status = set_plan_usage(&app, "gemini", true).unwrap();
        assert!(status.starts_with("Skipped"), "{status}");
        assert!(!woken(&app.plan_usage_wake), "an unknown provider woke it");
        set_plan_usage(&app, "codex", false);
        assert!(woken(&app.plan_usage_wake), "a known provider did not");
    }

    #[test]
    fn a_plan_enable_that_saves_stays_on_and_reads_the_right_provider() {
        let (_dir, store, usage) = plan_fixture();
        apply_plan_usage(&store, &usage, "codex", true)
            .status()
            .unwrap();
        let guard = store.lock().unwrap();
        assert!(guard.settings().codex_plan_usage_enabled);
        assert!(!guard.settings().claude_plan_usage_enabled);
    }

    #[test]
    fn an_unknown_plan_provider_is_refused_and_changes_nothing() {
        let (_dir, store, usage) = plan_fixture();
        usage
            .lock()
            .unwrap()
            .plan_mut(subscription::Provider::Claude)
            .park_for_test();
        let status = apply_plan_usage(&store, &usage, "gemini", true)
            .status()
            .unwrap();
        assert!(status.starts_with("Skipped"), "{status}");
        let guard = store.lock().unwrap();
        assert!(!guard.settings().claude_plan_usage_enabled);
        assert!(!guard.settings().codex_plan_usage_enabled);
        drop(guard);
        assert_eq!(
            plan_usage::gate(
                true,
                usage.lock().unwrap().plan(subscription::Provider::Claude),
                0,
                900
            ),
            plan_usage::Gate::Parked,
            "a refused request resets nothing"
        );
    }

    #[test]
    fn turning_a_parked_plan_provider_off_and_on_un_parks_it() {
        let (_dir, store, usage) = plan_fixture();
        let provider = subscription::Provider::Claude;
        let gate = |usage: &Mutex<UsageState>| {
            plan_usage::gate(true, usage.lock().unwrap().plan(provider), 0, 900)
        };
        apply_plan_usage(&store, &usage, "claude", true)
            .status()
            .unwrap();
        usage.lock().unwrap().plan_mut(provider).park_for_test();
        assert_eq!(gate(&usage), plan_usage::Gate::Parked);
        apply_plan_usage(&store, &usage, "claude", false)
            .status()
            .unwrap();
        apply_plan_usage(&store, &usage, "claude", true)
            .status()
            .unwrap();
        assert_eq!(gate(&usage), plan_usage::Gate::Due);
    }

    /// Which loop each cadence's save wakes (#627). The match in `wake_panel`
    /// is exhaustive, so a new cadence cannot be forgotten, but a wrong arm
    /// (`Services` waking GitHub's loop) compiled and passed everything.
    #[test]
    fn each_cadence_wakes_exactly_its_own_loop() {
        let expected = [
            (PanelInterval::Containers, WakeTarget::Containers),
            (PanelInterval::GitHub, WakeTarget::GitHub),
            (PanelInterval::Services, WakeTarget::Services),
            (PanelInterval::ClaudeRollups, WakeTarget::Usage),
            (PanelInterval::UsageProviders, WakeTarget::Usage),
            (PanelInterval::AzureCost, WakeTarget::Azure),
            (PanelInterval::ActionsBilling, WakeTarget::ActionsBilling),
            (PanelInterval::Crons, WakeTarget::Crons),
            (PanelInterval::PlanUsage, WakeTarget::PlanUsage),
        ];
        for (panel, target) in expected {
            assert_eq!(wake_target(panel), target, "{panel:?}");
        }
    }

    fn parts(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    /// Every part an Admin-key source offers, ticked.
    fn every_part(kind: &str) -> Vec<String> {
        if kind == "anthropic" {
            parts(&["api", "subscription", "local"])
        } else {
            parts(&["api", "subscription"])
        }
    }

    /// The operator this rework is for: Plan limits ticked, nothing else, and
    /// nothing else may turn on.
    #[test]
    fn a_walk_turns_on_what_was_ticked_and_nothing_else() {
        let (_dir, _rt, app) = test_app();
        let status =
            save_source_in(&app, "anthropic", &parts(&["subscription"]), None, false).unwrap();
        assert_eq!(status, "Anthropic saved.");
        let store = app.store.lock().unwrap();
        assert!(store.settings().claude_plan_usage_enabled);
        assert!(!store.settings().claude_local_logs_enabled);
        drop(store);
        assert!(app
            .credentials
            .secret(SecretKey::AnthropicAdminKey)
            .unwrap()
            .is_none());
        assert!(woken(&app.plan_usage_wake), "the plan loop was not told");
    }

    /// The key goes to the credential store and nowhere else.
    #[test]
    fn an_admin_key_is_stored_in_the_credential_store_and_not_the_store_file() {
        let (dir, _rt, app) = test_app();
        save_source_in(
            &app,
            "openai",
            &parts(&["api"]),
            Some(" sk-admin-x "),
            false,
        )
        .unwrap();
        assert_eq!(
            app.credentials
                .secret(SecretKey::OpenAiAdminKey)
                .unwrap()
                .as_deref(),
            Some("sk-admin-x")
        );
        app.store.lock().unwrap().save().unwrap();
        let on_disk = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .collect::<String>();
        assert!(!on_disk.is_empty());
        assert!(!on_disk.contains("sk-admin-x"));
    }

    /// Neon's key and organization, and Vercel's token and team, go through the
    /// shell's own handles: the key to the credential store, the id to the store
    /// on disk and never beside the key, and Remove forgets both.
    #[test]
    fn neon_and_vercel_save_their_key_and_id_at_finish_and_remove_forgets_both() {
        for (kind, key, input, secret) in [
            ("neon", SecretKey::NeonApiKey, "orgId", "napi_secret_x"),
            (
                "vercel",
                SecretKey::VercelApiToken,
                "teamId",
                "vercel_secret_x",
            ),
        ] {
            let (dir, _rt, app) = test_app();
            let typed = vec![(input.to_owned(), " id-1 ".to_owned())];
            let status = save_source_with_in(
                &app,
                kind,
                None,
                &parts(&[kind]),
                Some(secret),
                &typed,
                true,
            )
            .unwrap();
            assert!(status.ends_with("saved."), "{kind}: {status}");
            assert_eq!(
                app.credentials.secret(key).unwrap().as_deref(),
                Some(secret)
            );
            {
                let store = app.store.lock().unwrap();
                let settings = store.settings();
                let id = if kind == "neon" {
                    &settings.neon_org_id
                } else {
                    &settings.vercel_team_id
                };
                assert_eq!(id, "id-1", "{kind}");
                assert!(store
                    .dashboard()
                    .unwrap()
                    .tiles
                    .iter()
                    .any(|tile| tile.source == "usage"));
            }
            let on_disk = std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
                .collect::<String>();
            assert!(
                on_disk.contains("id-1") && !on_disk.contains(secret),
                "{kind}"
            );

            save_source_with_in(&app, kind, None, &parts(&[]), None, &[], false).unwrap();
            assert_eq!(app.credentials.secret(key).unwrap(), None, "{kind}");
            let store = app.store.lock().unwrap();
            assert!(store.settings().neon_org_id.is_empty(), "{kind}");
            assert!(store.settings().vercel_team_id.is_empty(), "{kind}");
        }
    }

    /// #834: a removal takes the tile the operator agreed to remove in the same
    /// save, through the shell's dashboard rules, and the payload's candidate
    /// is the tile the save then accepts.
    #[test]
    fn removing_a_source_removes_the_agreed_tile_and_refuses_one_that_keeps_a_feeder() {
        let (_dir, _rt, app) = test_app();
        let ids = |app: &App| -> Vec<String> {
            let store = app.store.lock().unwrap();
            store
                .dashboard()
                .cloned()
                .unwrap_or_else(dashboard::default_layout)
                .tiles
                .into_iter()
                .map(|tile| tile.id)
                .collect()
        };
        save_source_in(&app, "neon", &parts(&["neon"]), Some("nk"), true).unwrap();
        assert!(ids(&app).contains(&"added-usage-1".to_owned()));
        let walk = settings_payload(&app)["connections"]["catalog"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["kind"] == "neon")
            .unwrap()["walk"]
            .clone();
        assert_eq!(walk["removeTiles"][0]["id"], "added-usage-1");
        // A shipped tile no neon part feeds is refused, and nothing is written.
        let refused = save_source_removing_in(
            &app,
            "neon",
            None,
            &parts(&[]),
            None,
            &[],
            false,
            &["overview-hosts".to_owned()],
        );
        assert_eq!(refused.unwrap_err(), "Skipped \u{2014} unknown tile.");
        assert!(app
            .credentials
            .secret(SecretKey::NeonApiKey)
            .unwrap()
            .is_some());
        let status = save_source_removing_in(
            &app,
            "neon",
            None,
            &parts(&[]),
            None,
            &[],
            false,
            &["added-usage-1".to_owned()],
        )
        .unwrap();
        assert_eq!(status, "Neon removed. Removed the Usage tile.");
        assert!(!ids(&app).contains(&"added-usage-1".to_owned()));
        assert!(ids(&app).contains(&"overview-hosts".to_owned()));
    }

    /// Sentry's one token feeds two loops, so a save wakes both, writes the token
    /// to the credential store only, and the slug beside it on disk. Unticking
    /// one part keeps the token for the other, and Remove forgets everything.
    #[test]
    fn sentry_saves_one_token_for_both_parts_and_wakes_both_loops() {
        let (dir, _rt, app) = test_app();
        let typed = vec![
            ("orgSlug".to_owned(), " acme ".to_owned()),
            ("quota".to_owned(), "50000".to_owned()),
        ];
        let secret = "sntrys_secret_x";
        save_source_with_in(
            &app,
            "sentry",
            None,
            &parts(&["usage", "crons"]),
            Some(secret),
            &typed,
            true,
        )
        .unwrap();
        assert_eq!(
            app.credentials
                .secret(SecretKey::SentryUsageToken)
                .unwrap()
                .as_deref(),
            Some(secret)
        );
        assert!(woken(&app.crons_wake), "the crons loop heard of the save");
        {
            let store = app.store.lock().unwrap();
            let settings = store.settings();
            assert_eq!(settings.sentry_org_slug, "acme");
            assert_eq!(settings.sentry_monthly_event_quota, 50_000);
            assert!(settings.sentry_usage_enabled && settings.sentry_crons_enabled);
        }
        let on_disk = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .collect::<String>();
        assert!(on_disk.contains("acme") && !on_disk.contains(secret));

        // The slug is required of a ticked part; the walk sends the saved one back.
        let slug = vec![("orgSlug".to_owned(), "acme".to_owned())];
        save_source_with_in(&app, "sentry", None, &parts(&["crons"]), None, &slug, false).unwrap();
        assert!(
            app.credentials
                .secret(SecretKey::SentryUsageToken)
                .unwrap()
                .is_some(),
            "Scheduled jobs still reads the token"
        );
        {
            let store = app.store.lock().unwrap();
            assert!(!store.settings().sentry_usage_enabled);
            assert!(store.settings().sentry_crons_enabled);
        }
        assert!(woken(&app.crons_wake));

        save_source_in(&app, "sentry", &parts(&[]), None, false).unwrap();
        assert_eq!(
            app.credentials.secret(SecretKey::SentryUsageToken).unwrap(),
            None
        );
        assert!(app
            .store
            .lock()
            .unwrap()
            .settings()
            .sentry_org_slug
            .is_empty());
    }

    #[test]
    fn a_host_removal_says_when_its_token_could_not_be_deleted() {
        assert_eq!(removed_host_status("ubu-01", false), "Removed ubu-01.");
        assert_eq!(
            removed_host_status("ubu-01", true),
            "Removed ubu-01, but its token could not be deleted from the credential store."
        );
    }

    /// A readable store leaves nothing unread, and each host's token is
    /// sorted into exactly one set.
    #[test]
    fn a_readable_store_leaves_no_host_token_unread() {
        let with = Host::new("with", "127.0.0.1");
        let without = Host::new("without", "127.0.0.2");
        let credentials = MemoryCredentialStore::new();
        credentials
            .set_secret(SecretKey::HostToken(with.id), "t")
            .unwrap();
        let stored = stored_secrets(&credentials, &[with.clone(), without.clone()], &[]);
        assert!(stored.hosts.contains(&with.id));
        assert!(!stored.hosts.contains(&without.id));
        assert!(stored.hosts_unread.is_empty());
    }

    /// A credential store that never answers: every pass reads `Unreadable`, so
    /// a pass that does run stops at the keychain and never reaches the network.
    struct Silent;
    impl CredentialStore for Silent {
        fn secret(&self, key: SecretKey) -> Result<Option<String>, store::SecretError> {
            Err(store::SecretError::CorruptBlob {
                account: key.account(),
            })
        }
        fn set_secret(&self, _: SecretKey, _: &str) -> Result<(), store::SecretError> {
            Ok(())
        }
        fn delete_secret(&self, _: SecretKey) -> Result<(), store::SecretError> {
            Ok(())
        }
        fn secret_bytes(&self, _: SecretKey) -> Result<Option<Vec<u8>>, store::SecretError> {
            Ok(None)
        }
        fn set_secret_bytes(&self, _: SecretKey, _: &[u8]) -> Result<(), store::SecretError> {
            Ok(())
        }
    }

    /// A save of the Billing alerts re-flags the tile in the very next view,
    /// with no poll in between: the rules are judged when the view is built,
    /// from the retained fold and the settings of that moment (#770).
    #[test]
    fn a_billing_alerts_save_reflags_the_tile_without_a_poll() {
        let (_dir, _rt, app) = test_app_over(Silent);
        *app.actions_billing.lock().unwrap() =
            actions_billing::fixture_state(actions_billing::Fixture::Spike, panel::now_unix());
        let flagged = |app: &App| {
            actions_billing_unscoped(app)["alerts"]
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!(flagged(&app), 1);
        let input = |multiple: f64| json!({"spikeMultiple": multiple, "spikeFloorMinutes": 1000, "selfHostedRepos": ""});
        actions_billing::save_alerts(&mut app.store.lock().unwrap(), &input(9.0)).unwrap();
        assert_eq!(flagged(&app), 0);
        actions_billing::save_alerts(&mut app.store.lock().unwrap(), &input(2.0)).unwrap();
        assert_eq!(flagged(&app), 1);
        // A refusal leaves the last good value judging.
        let refused = json!({"spikeMultiple": 1, "spikeFloorMinutes": 1000, "selfHostedRepos": ""});
        assert!(actions_billing::save_alerts(&mut app.store.lock().unwrap(), &refused).is_err());
        assert_eq!(flagged(&app), 1);
        // The dashboard carries the row on the source and raises its attention.
        let dashboard = dashboard_view_in(1000.0, &app);
        let source = dashboard["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "actionsBilling")
            .unwrap();
        assert_eq!(source["attentionCount"], 1);
        assert_eq!(source["billingAlerts"]["heading"], "Billing alerts");
    }

    /// Neither Billing alerts rule delivers an OS banner (#770). The three
    /// banner paths feed `deliver_banners` from the GitHub approval notices, the
    /// service status notices and the update check; the rule rows are payload
    /// only. Pinned here: the tripped fixtures carry alert rows and no
    /// top-level notice key in the payload; the pin covers `main.rs`'s non-test source
    /// (one `.notification()`, inside `deliver_banners`, and three named
    /// `deliver_banners(` call sites); and the scan covers the
    /// `poll_actions_billing` body and the `actions_billing.rs` view module,
    /// which may name neither `deliver_` nor `notification()`.
    #[test]
    fn the_billing_alert_rules_deliver_no_banner() {
        for kind in [
            actions_billing::Fixture::Spike,
            actions_billing::Fixture::MacosOnSelfHosted,
        ] {
            let payload = dump_actions_billing(kind, false);
            assert!(!payload["alerts"].as_array().unwrap().is_empty());
            let keys: Vec<&String> = payload.as_object().unwrap().keys().collect();
            assert!(
                keys.iter().all(|k| {
                    let k = k.to_lowercase();
                    !k.contains("notice") && !k.contains("banner") && !k.contains("notif")
                }),
                "{kind:?}"
            );
        }
        // The banner paths themselves, over the code above this module only.
        let whole = include_str!("main.rs").replace("\r\n", "\n");
        let source = whole.split("#[cfg(test)]\nmod tests {").next().unwrap();
        assert_eq!(banner_path_errors(source), Vec::<String>::new());
        // Negative controls: a second `.notification()` and a fourth
        // `deliver_banners(` call each fail the same check.
        let extra_call = format!("{source}\nfn billing_banner(app: &App) {{ deliver_banners(app, \"billing\", &[]); }}\n");
        let errors = banner_path_errors(&extra_call);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("deliver_banners( call sites")),
            "{errors:?}"
        );
        let extra_notification =
            format!("{source}\nfn billing_banner(h: &H) {{ h.notification().builder(); }}\n");
        let errors = banner_path_errors(&extra_notification);
        assert!(
            errors.iter().any(|e| e.contains(".notification() calls")),
            "{errors:?}"
        );
        // The billing path itself names no `deliver_*` function and no
        // `notification()`: the poll body and the view module, scanned by text.
        let start = source.find("async fn poll_actions_billing").unwrap();
        let poll = &source[start..start + source[start..].find("\n}\n").unwrap()];
        let view = include_str!("actions_billing.rs").replace("\r\n", "\n");
        assert_eq!(billing_path_errors(poll, &view), Vec::<String>::new());
        // Negative control: a banner call from the view module fails the scan.
        let doctored =
            format!("{view}\nfn x(app: &App) {{ crate::deliver_banners(app, \"b\", &[]); }}\n");
        assert!(!billing_path_errors(poll, &doctored).is_empty());
        // Negative control for the other arm: a `notification()` in the view.
        let doctored = format!("{view}\nfn x(h: &H) {{ h.notification(); }}\n");
        assert!(!billing_path_errors(poll, &doctored).is_empty());
    }

    /// The billing path's own banner reach: neither the `poll_actions_billing`
    /// body nor the view module may contain `deliver_` or `notification()`.
    fn billing_path_errors(poll: &str, view: &str) -> Vec<String> {
        [("poll_actions_billing", poll), ("actions_billing.rs", view)]
            .iter()
            .filter(|(_, text)| text.contains("deliver_") || text.contains("notification()"))
            .map(|(name, _)| format!("{name} reaches a banner path"))
            .collect()
    }

    /// What is wrong with the banner paths in `source` (main.rs above its test
    /// module): exactly one `.notification()`, inside `deliver_banners`, and
    /// exactly the three known `deliver_banners(` call sites. Empty is clean.
    fn banner_path_errors(source: &str) -> Vec<String> {
        let mut errors = Vec::new();
        let code_lines = || source.lines().filter(|l| !l.trim_start().starts_with("//"));
        // Name of the function each code line sits in.
        let mut in_fn = "";
        let mut notifications = Vec::new();
        let mut callers = Vec::new();
        for line in code_lines() {
            let decl = line.trim_start();
            let decl = decl.strip_prefix("pub(crate) ").unwrap_or(decl);
            let decl = decl.strip_prefix("pub ").unwrap_or(decl);
            let decl = decl.strip_prefix("async ").unwrap_or(decl);
            if let Some(rest) = decl.strip_prefix("fn ") {
                in_fn = &rest[..rest.find(['(', '<']).expect("fn name ends")];
                if in_fn == "deliver_banners" {
                    continue;
                }
            }
            if line.contains(".notification()") {
                notifications.push(in_fn.to_owned());
            }
            if line.contains("deliver_banners(") {
                let at = line.find("deliver_banners(").unwrap();
                let what = line[at..].split('"').nth(1).unwrap_or("?").to_owned();
                callers.push(format!("{in_fn}:{what}"));
            }
        }
        if notifications != ["deliver_banners"] {
            errors.push(format!(
                ".notification() calls: want one in deliver_banners, found in {notifications:?}"
            ));
        }
        callers.sort();
        let want = [
            "deliver_approval_notices:needs-approval",
            "deliver_status_notices:service-status",
            "run_update_check:update-available",
        ];
        if callers != want {
            errors.push(format!(
                "deliver_banners( call sites: want {want:?}, found {callers:?}"
            ));
        }
        errors
    }

    /// The daily trend (#771) is kept for a tile's Full view alone, and the
    /// read the command answers is what decides it: a read naming no tile (such
    /// as the boot read) carries none of it, a stored tile id (the Full view's)
    /// carries it.
    #[test]
    fn the_daily_trend_is_only_in_a_read_that_names_a_tile() {
        let (_dir, _rt, app) = test_app_over(Silent);
        tile_in(&app, "t-billing", "actionsBilling", "all", false);
        *app.actions_billing.lock().unwrap() =
            actions_billing::fixture_state(actions_billing::Fixture::Measured, panel::now_unix());
        let overview = actions_billing_read(&app, None).unwrap();
        assert!(overview["trend"].is_null() && overview["trendNote"].is_null());
        assert!(!overview["headline"].is_null());
        let full = actions_billing_read(&app, Some("t-billing")).unwrap();
        assert_eq!(full["trend"]["label"], "HOSTED MINUTES PER DAY");
        assert_eq!(full["headline"], overview["headline"]);
        // A tile that is not this source's is refused, and builds nothing.
        assert!(actions_billing_read(&app, Some("nope")).is_err());
    }

    /// Org A's figures, then the settings name org B (or none) and the keychain
    /// will not answer: the pass must drop A's figures *before* the credential
    /// read returns, and say the keychain refused, not that nothing is set up.
    /// Moving or deleting `note_org` in `poll_actions_billing` fails this.
    #[test]
    fn an_org_change_with_an_unreadable_keychain_drops_the_old_orgs_figures() {
        for next_org in ["org-b", ""] {
            let (_dir, rt, app) = test_app_over(Silent);
            app.store.lock().unwrap().settings_mut().actions_billing_org = next_org.to_owned();
            {
                let mut state = actions_billing::fixture_state(
                    actions_billing::Fixture::Measured,
                    panel::now_unix(),
                );
                state.begin("org-a");
                *app.actions_billing.lock().unwrap() = state;
            }
            let app = Arc::new(app);
            assert!(!actions_billing_unscoped(&app)["headline"].is_null());
            rt.block_on(poll_actions_billing(&app));
            let p = actions_billing_unscoped(&app);
            assert!(
                p["headline"].is_null() && p["budget"].is_null(),
                "{next_org:?}"
            );
            assert_eq!(
                p["message"]["text"],
                json!(CREDENTIAL_UNREADABLE_MESSAGE),
                "{next_org:?}"
            );
        }
    }

    /// One token, two gates. A part switched off is "not set up" for its own
    /// loop whatever the credential store says, and the other part's state is
    /// left alone.
    #[test]
    fn each_sentry_flag_gates_only_its_own_loop() {
        for (usage_on, crons_on) in [(false, true), (true, false), (true, true)] {
            let (_dir, rt, app) = test_app_over(Silent);
            {
                let mut store = app.store.lock().unwrap();
                store.settings_mut().sentry_usage_enabled = usage_on;
                store.settings_mut().sentry_crons_enabled = crons_on;
            }
            let app = Arc::new(app);
            rt.block_on(poll_usage_providers(&app));
            rt.block_on(poll_crons(&app));

            let usage_absent = app
                .usage
                .lock()
                .unwrap()
                .sentry_mut()
                .configured
                .is_absent();
            assert_eq!(usage_absent, !usage_on, "usage {usage_on} crons {crons_on}");
            let message = crons_unscoped(&app)["message"]["text"].clone();
            if crons_on {
                assert_ne!(message, json!(crons::PART_OFF_MESSAGE));
                assert_ne!(message, json!(crons::UNCONFIGURED_MESSAGE));
            } else {
                assert_eq!(message, json!(crons::PART_OFF_MESSAGE));
            }
        }
    }

    /// Part off, then on, with a store that won't answer: the tile must never
    /// keep saying the part isn't set up, nor ask for a token it can't know is
    /// missing.
    #[test]
    fn ticking_scheduled_jobs_with_an_unreadable_store_never_paints_part_off() {
        let (_dir, rt, app) = test_app_over(Silent);
        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .sentry_crons_enabled = false;
        let app = Arc::new(app);
        rt.block_on(poll_crons(&app));
        assert_eq!(
            crons_unscoped(&app)["message"]["text"],
            json!(crons::PART_OFF_MESSAGE)
        );

        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .sentry_crons_enabled = true;
        rt.block_on(poll_crons(&app));
        let message = crons_unscoped(&app)["message"]["text"].clone();
        assert_ne!(message, json!(crons::PART_OFF_MESSAGE));
        assert_ne!(message, json!(crons::UNCONFIGURED_MESSAGE));
        assert_eq!(message, json!(crons::LOADING_MESSAGE));
    }

    /// A pass over an unreadable store keeps what an earlier read landed: the
    /// part being on is not the off-to-on transition.
    #[test]
    fn a_later_crons_pass_keeps_the_summary_and_the_present_token() {
        let (_dir, rt, app) = test_app_over(Silent);
        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .sentry_crons_enabled = true;
        *app.crons.lock().unwrap() = crons::fixture_state(
            crons::Fixture::Alerting,
            panel::now_unix(),
            chrono::Utc::now(),
        );
        let app = Arc::new(app);
        let before = crons_unscoped(&app);
        assert!(!before["rows"].as_array().unwrap().is_empty());
        rt.block_on(poll_crons(&app));
        let after = crons_unscoped(&app);
        assert_eq!(after["rows"], before["rows"]);
        assert!(after.get("message").is_none() || after["message"].is_null());
    }

    /// With no token at all (and the part on), the Crons tile still asks for one.
    #[test]
    fn crons_with_the_part_on_and_no_token_asks_for_one() {
        let (_dir, rt, app) = test_app();
        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .sentry_crons_enabled = true;
        let app = Arc::new(app);
        rt.block_on(poll_crons(&app));
        assert_eq!(
            crons_unscoped(&app)["message"]["text"],
            json!(crons::UNCONFIGURED_MESSAGE)
        );
    }

    /// Every key that decides whether a source exists keeps a failed read as
    /// `Unread`. A host's token reads a failure as "not stored" for the Hosts
    /// badge, but lands in `hosts_unread` for the Sources row and the Remove
    /// confirm.
    #[test]
    fn a_credential_store_that_will_not_answer_leaves_sentry_unread_not_absent() {
        let host = Host::new("a host", "127.0.0.1");
        let stored = stored_secrets(&Silent, std::slice::from_ref(&host), &[]);
        assert!(stored.hosts.is_empty(), "the badge reads a failure as none");
        assert!(
            stored.hosts_unread.contains(&host.id),
            "but the host's token stays unread for the Remove confirm"
        );
        for key in [
            stored.neon,
            stored.sentry,
            stored.vercel,
            stored.anthropic_admin,
            stored.openai_admin,
        ] {
            assert_eq!(key, settings::StoredKey::Unread);
        }
        assert_eq!(stored.openclaw, settings::StoredKey::Unread);
    }

    /// A stored key is kept by leaving the field empty, and unticking the part
    /// is what clears it.
    #[test]
    fn unticking_the_api_part_clears_the_key_and_leaving_it_empty_keeps_it() {
        let (_dir, _rt, app) = test_app();
        let key = SecretKey::AnthropicAdminKey;
        app.credentials.set_secret(key, "sk-ant-admin01-x").unwrap();
        save_source_in(&app, "anthropic", &parts(&["api"]), None, false).unwrap();
        assert!(app.credentials.secret(key).unwrap().is_some());
        save_source_in(&app, "anthropic", &parts(&[]), None, false).unwrap();
        assert!(app.credentials.secret(key).unwrap().is_none());
    }

    /// Refused before anything is written, so the operator's other ticks are
    /// not half-applied behind the message.
    #[test]
    fn the_api_part_with_no_key_is_refused_and_changes_nothing() {
        for (kind, ..) in KEYED_SOURCES {
            let (_dir, _rt, app) = test_app();
            let ticked = every_part(kind);
            let refusal = save_source_in(&app, kind, &ticked, Some("   "), true).unwrap_err();
            assert_eq!(
                refusal, "Enter an Admin API key, or untick API key.",
                "{kind}"
            );
            assert_nothing_was_written(&app, kind);
            assert!(app.store.lock().unwrap().dashboard().is_none(), "{kind}");
        }
    }

    /// Neither key is stored and no source flag moved: what a refusal before
    /// the first write leaves behind.
    fn assert_nothing_was_written(app: &App, kind: &str) {
        for (_, key, ..) in KEYED_SOURCES {
            assert_eq!(
                app.credentials.secret(key).unwrap(),
                None,
                "{kind}: {key:?}"
            );
        }
        let store = app.store.lock().unwrap();
        let settings = store.settings();
        assert!(!settings.claude_plan_usage_enabled, "{kind}");
        assert!(!settings.codex_plan_usage_enabled, "{kind}");
        assert!(!settings.claude_local_logs_enabled, "{kind}");
    }

    /// Reopening and pressing Finish must not reset the provider, which would
    /// un-park a refused keychain and ask macOS all over again.
    #[test]
    fn finishing_with_the_subscription_unchanged_leaves_the_plan_alone() {
        let (_dir, _rt, app) = test_app();
        save_source_in(&app, "anthropic", &parts(&["subscription"]), None, false).unwrap();
        app.usage
            .lock()
            .unwrap()
            .plan_mut(subscription::Provider::Claude)
            .park_for_test();
        save_source_in(&app, "anthropic", &parts(&["subscription"]), None, false).unwrap();
        let usage = app.usage.lock().unwrap();
        assert_eq!(
            plan_usage::gate(true, usage.plan(subscription::Provider::Claude), 1, 900),
            plan_usage::Gate::Parked
        );
    }

    #[test]
    fn a_walk_adds_one_tile_and_only_one() {
        let (_dir, _rt, app) = test_app();
        save_source_in(&app, "anthropic", &parts(&["subscription"]), None, true).unwrap();
        save_source_in(&app, "anthropic", &parts(&["subscription"]), None, true).unwrap();
        let store = app.store.lock().unwrap();
        let layout = store.dashboard().unwrap();
        assert_eq!(
            layout
                .tiles
                .iter()
                .filter(|t| t.source == "aiUsage")
                .count(),
            1
        );
        dashboard::validate(layout).unwrap();
    }

    /// Both vendors feed the one AI Usage tile, so adding OpenAI after Anthropic
    /// finds the tile already there and adds no second one.
    #[test]
    fn adding_openai_after_anthropic_adds_no_second_ai_tile() {
        let (_dir, _rt, app) = test_app();
        save_source_in(&app, "anthropic", &parts(&["subscription"]), None, true).unwrap();
        save_source_in(&app, "openai", &parts(&["subscription"]), None, true).unwrap();
        let store = app.store.lock().unwrap();
        let layout = store.dashboard().unwrap();
        let sources: Vec<&str> = layout.tiles.iter().map(|t| t.source.as_str()).collect();
        assert_eq!(sources.iter().filter(|s| **s == "aiUsage").count(), 1);
        assert!(!sources.iter().any(|s| matches!(*s, "anthropic" | "openai")));
        dashboard::validate(layout).unwrap();
    }

    /// Unticked, or a source already on the overview, adds nothing.
    #[test]
    fn a_walk_leaves_the_overview_alone_when_no_tile_was_asked_for() {
        let (_dir, _rt, app) = test_app();
        save_source_in(&app, "anthropic", &parts(&["subscription"]), None, false).unwrap();
        save_source_in(&app, "local", &parts(&["local"]), None, true).unwrap();
        assert!(app.store.lock().unwrap().dashboard().is_none());
    }

    /// A typed key and every part ticked, so a write that ran before the tile
    /// check would be left behind for this to find: an unticked part's write
    /// leaves its flag off either way.
    #[test]
    fn a_full_dashboard_refuses_the_tile_before_anything_changes() {
        for (kind, ..) in KEYED_SOURCES {
            let (_dir, _rt, app) = test_app();
            {
                let mut store = app.store.lock().unwrap();
                let mut layout = dashboard::default_layout();
                while layout.tiles.len() < dashboard::MAX_TILES {
                    let mut tile = layout.tiles[0].clone();
                    tile.id = format!("filler-{}", layout.tiles.len());
                    layout.tiles.push(tile);
                }
                persist_dashboard(&mut store, layout, 0).unwrap();
            }
            let ticked = every_part(kind);
            let refusal =
                save_source_in(&app, kind, &ticked, Some("sk-admin-x"), true).unwrap_err();
            assert!(refusal.contains("up to 48 tiles"), "{kind}: {refusal}");
            assert_nothing_was_written(&app, kind);
            let store = app.store.lock().unwrap();
            let layout = store.dashboard().unwrap();
            assert_eq!(layout.tiles.len(), dashboard::MAX_TILES, "{kind}");
            assert!(!layout.tiles.iter().any(|t| t.source == kind), "{kind}");
        }
    }

    /// The file is the record. A flag that never reached it must not read as
    /// saved, or the steps close on a choice the next launch will not find.
    #[test]
    fn a_store_that_refuses_the_write_answers_unsaved_and_keeps_the_flag_off() {
        let (_dir, _rt, app) = test_app();
        break_store_saves(&app);
        let outcome = save_source_in(&app, "services", &parts(&["services"]), None, false);
        assert!(outcome.is_err(), "{outcome:?}");
        assert!(!app.store.lock().unwrap().settings().service_health_enabled);
    }

    #[test]
    fn a_store_that_refuses_the_write_adds_no_tile_and_keeps_the_flag_off() {
        let (_dir, _rt, app) = test_app();
        break_store_saves(&app);
        let outcome = save_source_in(&app, "anthropic", &parts(&["local"]), None, true);
        assert!(outcome.is_err(), "{outcome:?}");
        let store = app.store.lock().unwrap();
        assert!(!store.settings().claude_local_logs_enabled);
        assert!(store.dashboard().is_none());
    }

    #[test]
    fn a_plan_the_store_refuses_is_not_reported_as_saved() {
        let (_dir, _rt, app) = test_app();
        break_store_saves(&app);
        let outcome = save_source_in(&app, "anthropic", &parts(&["subscription"]), None, false);
        assert!(outcome.is_err(), "{outcome:?}");
        assert!(
            !app.store
                .lock()
                .unwrap()
                .settings()
                .claude_plan_usage_enabled
        );
    }

    /// `validate` is a refusal like the tile limit, so it goes before the first
    /// write too. A store hand-edited or written by another build can hold a
    /// layout the next save refuses.
    #[test]
    fn a_tile_the_saved_layout_refuses_changes_nothing() {
        let (_dir, _rt, app) = test_app();
        {
            let mut store = app.store.lock().unwrap();
            let mut layout = dashboard::default_layout();
            layout
                .tiles
                .push(store::DashboardTile::new("mine", "nope", "Mine", "all"));
            store.save_dashboard(layout).unwrap();
        }
        let outcome = save_source_in(
            &app,
            "anthropic",
            &parts(&["api", "local", "subscription"]),
            Some("sk-ant-admin01-typed"),
            true,
        );
        assert!(outcome.is_err(), "{outcome:?}");
        let store = app.store.lock().unwrap();
        assert!(!store.settings().claude_local_logs_enabled);
        assert!(!store.settings().claude_plan_usage_enabled);
        drop(store);
        assert!(matches!(
            read_credential(&*app.credentials, SecretKey::AnthropicAdminKey),
            Credential::Absent
        ));
    }

    #[test]
    fn the_services_panel_reads_the_source_when_it_renders() {
        let (_dir, _rt, app) = test_app();
        app.services.lock().unwrap().watching(Vec::new());
        let off = services_unscoped(&app);
        assert!(off["empty"]["message"]
            .as_str()
            .unwrap()
            .starts_with("Service health isn"));
        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .service_health_enabled = true;
        assert_eq!(
            services_unscoped(&app)["empty"]["message"],
            services::NOTHING_WATCHED_MESSAGE
        );
    }

    #[test]
    fn removing_a_source_turns_every_part_off_and_keeps_its_tile() {
        let (_dir, _rt, app) = test_app();
        app.credentials
            .set_secret(SecretKey::AnthropicAdminKey, "k")
            .unwrap();
        save_source_in(
            &app,
            "anthropic",
            &parts(&["api", "subscription", "local"]),
            None,
            true,
        )
        .unwrap();
        let status = save_source_in(&app, "anthropic", &parts(&[]), None, true).unwrap();
        assert_eq!(status, "Anthropic removed.");
        let store = app.store.lock().unwrap();
        assert!(!store.settings().claude_plan_usage_enabled);
        assert!(!store.settings().claude_local_logs_enabled);
        assert!(store
            .dashboard()
            .unwrap()
            .tiles
            .iter()
            .any(|tile| tile.source == "aiUsage"));
    }

    /// Remove source sends the same `add_tile` the steps were opened with, and
    /// a source nobody has any more must not arrive as a new empty tile.
    #[test]
    fn removing_a_source_never_adds_its_tile() {
        let (_dir, _rt, app) = test_app();
        save_source_in(&app, "anthropic", &parts(&[]), None, true).unwrap();
        assert!(app.store.lock().unwrap().dashboard().is_none());
    }

    #[test]
    fn this_machine_and_service_health_save_their_own_flag() {
        let (_dir, _rt, app) = test_app();
        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .local_monitoring_enabled = false;
        save_source_in(&app, "local", &parts(&["local"]), None, false).unwrap();
        save_source_in(&app, "services", &parts(&["services"]), None, false).unwrap();
        let store = app.store.lock().unwrap();
        assert!(store.settings().local_monitoring_enabled);
        assert!(store.settings().service_health_enabled);
        drop(store);
        assert!(woken(&app.containers_wake));
        assert!(woken(&app.services_wake));
    }

    #[test]
    fn an_unknown_source_changes_nothing() {
        let (_dir, _rt, app) = test_app();
        let refusal =
            save_source_in(&app, "not-a-source", &parts(&["api"]), None, true).unwrap_err();
        assert!(refusal.contains("unknown source"), "{refusal}");
    }

    /// Off never walks the logs, which is the promise the switch makes, and it
    /// drops what an earlier walk left so nothing can come back with it.
    #[test]
    fn local_usage_off_never_walks_and_drops_the_last_walk() {
        let (_dir, rt, app) = test_app();
        let app = Arc::new(app);
        let inputs = |app: &App| plan_inputs(&app.store);
        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .claude_local_logs_enabled = true;
        rt.block_on(rollups_pass(&app, || {
            (Some(usage::UsageSummary::default()), None)
        }));
        let on = usage::ai_usage_view(&app.usage.lock().unwrap(), inputs(&app), 1);
        // An empty week is `—` with its reason, never `0 today` (#913).
        assert_eq!(on["claudeToday"], "");
        assert_eq!(on["trailing"], "");
        assert_eq!(on["claudeLogsOn"], true);
        // Positive control: the first pass stored a summary that measured an
        // empty week, which `""` alone cannot tell from no summary.
        assert_eq!(on["rollupsMessage"]["text"], usage::EMPTY_MESSAGE);

        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .claude_local_logs_enabled = false;
        rt.block_on(rollups_pass(&app, || panic!("walked with local usage off")));
        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .claude_local_logs_enabled = true;
        let again = usage::ai_usage_view(&app.usage.lock().unwrap(), inputs(&app), 1);
        assert_eq!(again["trailing"], "", "nothing retained");
        assert_eq!(again["claudeToday"], "", "nothing retained");
        assert_eq!(again["message"]["text"], usage::LOADING_MESSAGE);
        // No summary is held any more: back to loading, not an empty week.
        assert_eq!(again["rollupsMessage"]["text"], usage::LOADING_MESSAGE);
    }

    /// A key is the source being added: absent says so, stored reads it, a
    /// failure keeps the last figure, and "nothing yet" carries its own note.
    #[test]
    fn a_spend_pass_follows_the_key() {
        use ::usage::{ApiSpendError, ApiSpendSummary};
        let (_dir, rt, app) = test_app();
        let app = Arc::new(app);
        let measured = ApiSpendSummary::Measured {
            usd: 2.5,
            refreshed_at: None,
        };
        let pass = |result: Result<ApiSpendSummary, ApiSpendError>| {
            rt.block_on(poll_api_spend(
                &app,
                SecretKey::AnthropicAdminKey,
                UsageState::anthropic_api_mut,
                |key| {
                    assert_eq!(key, "sk-ant-admin01-x");
                    Some(std::future::ready(result))
                },
            ));
        };
        let card = |app: &App| {
            usage::ai_usage_view(
                &app.usage.lock().unwrap(),
                plan_usage::PlanInputs::OFF,
                panel::now_unix(),
            )
        };
        // Anthropic's spend, by its row id: the card carries both vendors'.
        let spend = |app: &App| {
            card(app)["apis"]
                .as_array()
                .unwrap()
                .iter()
                .find(|api| api["id"] == usage::ANTHROPIC_API_ID)
                .cloned()
                .unwrap_or(Value::Null)
        };

        rt.block_on(poll_api_spend(
            &app,
            SecretKey::AnthropicAdminKey,
            UsageState::anthropic_api_mut,
            |_| -> Option<std::future::Ready<_>> { panic!("asked with no key") },
        ));
        assert!(app
            .usage
            .lock()
            .unwrap()
            .anthropic_api_mut()
            .configured
            .is_absent());

        app.credentials
            .set_secret(SecretKey::AnthropicAdminKey, "sk-ant-admin01-x")
            .unwrap();
        pass(Ok(measured));
        assert_eq!(spend(&app)["value"], "$2.50");

        pass(Err(ApiSpendError::Unauthorized {
            vendor: "Anthropic",
        }));
        assert_eq!(spend(&app)["value"], "$2.50");
        assert!(card(&app)["footer"]["text"]
            .as_str()
            .unwrap()
            .contains("Admin API key"));

        pass(Ok(ApiSpendSummary::Unmeasured));
        assert_eq!(spend(&app)["value"], "\u{2014}");
        assert!(card(&app)["footer"]["text"]
            .as_str()
            .unwrap()
            .contains(::usage::api_spend::NO_SPEND_MESSAGE));

        // The key goes, and the figure it read goes with it.
        app.credentials
            .delete_secret(SecretKey::AnthropicAdminKey)
            .unwrap();
        rt.block_on(poll_api_spend(
            &app,
            SecretKey::AnthropicAdminKey,
            UsageState::anthropic_api_mut,
            |_| -> Option<std::future::Ready<_>> { panic!("asked with no key") },
        ));
        assert!(spend(&app).is_null());
    }

    /// A keychain that won't answer is evidence of nothing, so the figure stays
    /// and the reason sits beside it.
    #[test]
    fn a_spend_pass_keeps_its_figure_when_the_keychain_will_not_answer() {
        use ::usage::ApiSpendSummary;
        let (_dir, rt, app) = test_app_over(UnreadableCredentialStore);
        let app = Arc::new(app);
        {
            let mut state = app.usage.lock().unwrap();
            state.anthropic_api_mut().begin();
            state.anthropic_api_mut().succeeded(
                ApiSpendSummary::Measured {
                    usd: 2.5,
                    refreshed_at: None,
                },
                panel::now_unix(),
                None,
            );
        }

        rt.block_on(poll_api_spend(
            &app,
            SecretKey::AnthropicAdminKey,
            UsageState::anthropic_api_mut,
            |_| -> Option<std::future::Ready<_>> { panic!("asked with no key") },
        ));

        let card = usage::ai_usage_view(
            &app.usage.lock().unwrap(),
            plan_usage::PlanInputs::OFF,
            panel::now_unix(),
        );
        assert_eq!(card["apis"][0]["id"], usage::ANTHROPIC_API_ID);
        assert_eq!(card["apis"][0]["value"], "$2.50");
        assert!(card["footer"]["text"]
            .as_str()
            .unwrap()
            .contains(CREDENTIAL_UNREADABLE_MESSAGE));
    }

    /// Whether the AI Usage card carries this vendor's API spend, by its row id.
    /// One card holds both vendors' spend, so this is what keeps one vendor from
    /// showing the other's figure.
    fn card_has_spend(card: &Value, api_id: &str) -> bool {
        card["apis"]
            .as_array()
            .unwrap()
            .iter()
            .any(|api| api["id"] == api_id)
    }

    /// The two Admin-key sources, each with the id of the spend row it feeds.
    /// `SOURCES` pairs each key with its spend figure (`ApiKey { secret, spend }`)
    /// and `AppSourceSave::unconfigure_spend` maps that to the spend state by
    /// hand, so the tests below run over both rather than over the first.
    const KEYED_SOURCES: [(&str, SecretKey, SpendState, &str); 2] = [
        (
            "anthropic",
            SecretKey::AnthropicAdminKey,
            UsageState::anthropic_api_mut,
            usage::ANTHROPIC_API_ID,
        ),
        (
            "openai",
            SecretKey::OpenAiAdminKey,
            UsageState::openai_api_mut,
            usage::OPENAI_API_ID,
        ),
    ];

    /// Solador can't tell whether a key is there to delete, so "removed" would
    /// be a guess, and a wrong one leaves a key in the keychain the operator
    /// believes is gone. A write here would panic the test store.
    #[test]
    fn a_keychain_that_will_not_answer_refuses_removing_a_key_and_changes_nothing() {
        for (kind, ..) in KEYED_SOURCES {
            let (_dir, _rt, app) = test_app_over(UnreadableCredentialStore);
            {
                let mut store = app.store.lock().unwrap();
                let settings = store.settings_mut();
                settings.claude_local_logs_enabled = true;
                settings.codex_plan_usage_enabled = true;
            }

            let refusal = save_source_in(&app, kind, &parts(&[]), None, false).unwrap_err();

            assert!(refusal.contains("credential store"), "{kind}: {refusal}");
            let store = app.store.lock().unwrap();
            assert!(store.settings().claude_local_logs_enabled, "{kind}");
            assert!(store.settings().codex_plan_usage_enabled, "{kind}");
        }
    }

    /// The key's figure goes when the key does, not when the next pass gets past
    /// the other providers and reaches it, and only that key's: each row here
    /// starts on screen, so a swapped pair in `save_source_in` shows up as the
    /// wrong figure surviving.
    #[test]
    fn removing_a_key_hides_its_spend_on_the_same_frame() {
        for (kind, key, ..) in KEYED_SOURCES {
            let (_dir, _rt, app) = test_app();
            app.credentials.set_secret(key, "sk-admin-x").unwrap();
            {
                let mut state = app.usage.lock().unwrap();
                for (_, _, spend, _) in KEYED_SOURCES {
                    spend(&mut state).begin();
                    spend(&mut state).succeeded(
                        ::usage::ApiSpendSummary::Measured {
                            usd: 2.5,
                            refreshed_at: None,
                        },
                        panel::now_unix(),
                        None,
                    );
                }
            }

            save_source_in(&app, kind, &parts(&[]), None, false).unwrap();

            assert_eq!(app.credentials.secret(key).unwrap(), None, "{kind}");
            let state = app.usage.lock().unwrap();
            let inputs = plan_usage::PlanInputs::OFF;
            let card = usage::ai_usage_view(&state, inputs, panel::now_unix());
            for (other, _, _, api_id) in KEYED_SOURCES {
                let hidden = !card_has_spend(&card, api_id);
                assert_eq!(hidden, other == kind, "removing {kind}, reading {other}");
            }
        }
    }

    // ---- GitHub Copilot ----

    fn copilot_figure() -> usage::CopilotUsage {
        usage::CopilotUsage {
            credits: ::copilotusage::Usage {
                used: Some(100.0),
                included: Some(10.0),
                billed_usd: Some(0.9),
                products: vec![],
            },
            premium: None,
        }
    }

    fn copilot_card(app: &App) -> Value {
        usage::ai_usage_view(
            &app.usage.lock().unwrap(),
            plan_inputs(&app.store),
            panel::now_unix(),
        )
    }

    /// The billing halves the one Copilot card carries, in its order.
    fn copilot_halves(card: &Value) -> Vec<Value> {
        card["plans"]
            .as_array()
            .unwrap()
            .iter()
            .find(|plan| plan["id"] == "copilot-plan")
            .and_then(|plan| plan["halves"].as_array().cloned())
            .unwrap_or_default()
    }

    fn copilot_ids(card: &Value) -> Vec<String> {
        copilot_halves(card)
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The personal token goes, and its row goes with it on the same frame, not
    /// when the next pass reaches it. The organization half is untouched: it owns
    /// no key.
    #[test]
    fn removing_the_copilot_token_hides_its_row_on_the_same_frame() {
        let (_dir, _rt, app) = test_app();
        app.credentials
            .set_secret(SecretKey::CopilotPersonalToken, "github_pat_x")
            .unwrap();
        {
            set_up_copilot_personal(&app);
            let mut state = app.usage.lock().unwrap();
            state.copilot_personal_mut().read.begin();
            state
                .copilot_personal_mut()
                .read
                .succeeded(copilot_figure(), panel::now_unix(), None);
        }
        // The same token's second reading: the owner's own limit, a plan row.
        {
            let mut state = app.usage.lock().unwrap();
            state.copilot_plan_mut().note_login("example-user");
            state.copilot_plan_mut().read.succeeded(
                ::copilotusage::Seat {
                    plan: Some("business".into()),
                    used: ::copilotusage::Credits::from_f64(1_234.56).unwrap(),
                    allowance: ::copilotusage::Allowance::Capped(
                        ::copilotusage::Credits::from_f64(3_900.0).unwrap(),
                    ),
                    resets_at: None,
                    reset_unreadable: false,
                },
                panel::now_unix(),
                None,
            );
        }
        let plan_ids = |card: &Value| -> Vec<String> {
            card["plans"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(copilot_ids(&copilot_card(&app)), ["copilot-personal"]);
        assert_eq!(plan_ids(&copilot_card(&app)), ["copilot-plan"]);

        save_source_in(&app, "copilot", &parts(&[]), None, false).unwrap();

        assert_eq!(
            app.credentials
                .secret(SecretKey::CopilotPersonalToken)
                .unwrap(),
            None
        );
        assert!(copilot_ids(&copilot_card(&app)).is_empty());
        assert!(
            plan_ids(&copilot_card(&app)).is_empty(),
            "the plan row goes with the token, on the same frame"
        );
    }

    /// Removing Actions billing takes the organization figure with it on the same
    /// frame, and the Copilot flag stays: the half reads a dash and says why at
    /// once, rather than vanishing until the woken pass reaches it.
    #[test]
    fn removing_actions_billing_hides_the_copilot_org_figure_on_the_same_frame() {
        let (_dir, rt, app) = test_app();
        let app = Arc::new(app);
        let typed = vec![("org".to_owned(), "example-org".to_owned())];
        save_source_with_in(
            &app,
            "actionsBilling",
            None,
            &parts(&["billing"]),
            Some("github_pat_billing_x"),
            &typed,
            false,
        )
        .unwrap();
        save_source_in(&app, "copilot", &parts(&["org"]), None, false).unwrap();
        {
            let mut state = app.usage.lock().unwrap();
            state.copilot_org_mut().note_login("example-org");
            state.copilot_org_mut().read.begin();
            state
                .copilot_org_mut()
                .read
                .succeeded(copilot_figure(), panel::now_unix(), None);
        }
        assert_eq!(copilot_ids(&copilot_card(&app)), ["copilot-org"]);

        save_source_in(&app, "actionsBilling", &parts(&[]), None, false).unwrap();
        assert!(app.store.lock().unwrap().settings().copilot_org_enabled);

        // Before any pass: the row reads a dash with its reason, on this frame.
        let said = "Additional usage: Actions billing isn't set up";
        let check = |card: &Value| {
            assert_eq!(copilot_ids(card), ["copilot-org"]);
            let row = &copilot_halves(card)[0];
            assert_eq!(row["value"], "\u{2014}");
            // No figure survives, and the organization's name went with it.
            assert_eq!(row["label"], "Additional usage");
            assert!(row["owner"].is_null());
            assert!(row["note"].is_null());
            assert!(row["products"].as_array().unwrap().is_empty());
            assert!(card["footer"]["text"].as_str().unwrap().contains(said));
            // Said once, as its warning, never also as the tile's message.
            assert!(card["message"].is_null());
        };
        check(&copilot_card(&app));

        // The warning is on every AI Usage tile, whatever its scope.
        let narrowed = tile_scope::scope_payload(
            &store::DashboardTile::new("t", "aiUsage", "AI Usage", "anthropic"),
            copilot_card(&app),
        );
        assert!(narrowed["footer"]["text"].as_str().unwrap().contains(said));

        // The woken pass reaches the same state: no token, so no request.
        rt.block_on(poll_copilot_org(&app));
        check(&copilot_card(&app));
    }

    /// The organization half never writes or deletes the billing token, and
    /// unticking it hides its row on the same frame. No pass runs here: with a
    /// token stored a pass would call GitHub, and no test does.
    #[test]
    fn unticking_copilot_org_hides_its_row_and_keeps_the_billing_token() {
        let (_dir, _rt, app) = test_app();
        let typed = vec![("org".to_owned(), "example-org".to_owned())];
        save_source_with_in(
            &app,
            "actionsBilling",
            None,
            &parts(&["billing"]),
            Some("github_pat_billing_x"),
            &typed,
            false,
        )
        .unwrap();
        save_source_in(&app, "copilot", &parts(&["org"]), None, false).unwrap();
        {
            let mut state = app.usage.lock().unwrap();
            state.copilot_org_mut().note_login("example-org");
            state.copilot_org_mut().read.begin();
            state
                .copilot_org_mut()
                .read
                .failed("GitHub is rate-limiting".into());
        }
        let card = copilot_card(&app);
        assert_eq!(copilot_ids(&card), ["copilot-org"]);
        assert!(card["footer"]["text"]
            .as_str()
            .unwrap()
            .contains("Additional usage"));

        save_source_in(&app, "copilot", &parts(&[]), None, false).unwrap();
        assert_eq!(
            app.credentials
                .secret(SecretKey::ActionsBillingToken)
                .unwrap()
                .as_deref(),
            Some("github_pat_billing_x")
        );
        let card = copilot_card(&app);
        assert!(copilot_ids(&card).is_empty());
        assert!(card["footer"].is_null());
    }

    /// Ticking the organization half without Actions billing is refused at
    /// Finish, in Actions billing's words, and nothing is written.
    #[test]
    fn copilot_org_is_refused_while_actions_billing_is_not_set_up() {
        let (_dir, _rt, app) = test_app();
        let refusal = save_source_in(&app, "copilot", &parts(&["org"]), None, true).unwrap_err();
        assert!(
            refusal.starts_with("Set up Actions billing first"),
            "{refusal}"
        );
        assert!(!app.store.lock().unwrap().settings().copilot_org_enabled);
    }

    /// A store that will not answer is not an absent token: the organization row
    /// keeps what it has and warns under its own id.
    #[test]
    fn an_unreadable_billing_token_warns_under_copilot_org_and_is_not_absent() {
        let (_dir, rt, app) = test_app_over(UnreadableCredentialStore);
        let app = Arc::new(app);
        app.store.lock().unwrap().settings_mut().copilot_org_enabled = true;
        rt.block_on(poll_copilot_org(&app));
        let card = copilot_card(&app);
        assert!(card["footer"]["text"].as_str().unwrap().contains(&format!(
            "Additional usage: {CREDENTIAL_UNREADABLE_MESSAGE}"
        )));
        assert!(card["message"].is_null());
    }

    /// Personal's parts with no token to read, or no username to read for, are
    /// not set up, and say nothing; with neither part ticked nothing is asked.
    #[test]
    fn the_personal_half_with_no_token_says_nothing() {
        for case in ["no token", "no username", "neither part"] {
            let (_dir, rt, app) = test_app();
            let app = Arc::new(app);
            match case {
                "no token" => set_up_copilot_personal(&app),
                "no username" => {
                    set_up_copilot_personal(&app);
                    app.store.lock().unwrap().settings_mut().copilot_username = String::new();
                    app.credentials
                        .set_secret(SecretKey::CopilotPersonalToken, "github_pat_x")
                        .unwrap();
                }
                _ => {}
            }
            rt.block_on(poll_copilot_personal(&app));
            let card = copilot_card(&app);
            assert!(copilot_ids(&card).is_empty(), "{case}");
            assert!(card["footer"].is_null(), "{case}");
            for id in ["copilot-personal", "copilot-plan"] {
                let line = card["lines"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|l| l["id"] == id)
                    .unwrap();
                assert_eq!(line["on"], false, "{case}: {id}");
                assert_eq!(
                    line["loading"], false,
                    "{case}: {id} is settled, not waiting"
                );
                assert!(line["warning"].is_null(), "{case}: {id}");
            }
            assert!(card["plans"].as_array().unwrap().is_empty(), "{case}");
        }
    }

    /// A token the store will not hand over warns under **both** Copilot sources'
    /// own ids, and neither is the setup sentence.
    #[test]
    fn an_unreadable_personal_token_warns_under_both_copilot_sources() {
        let (_dir, rt, app) = test_app_over(UnreadableCredentialStore);
        let app = Arc::new(app);
        set_up_copilot_personal(&app);
        rt.block_on(poll_copilot_personal(&app));
        let card = copilot_card(&app);
        let footer = card["footer"]["text"].as_str().unwrap();
        assert!(
            footer.contains(&format!(
                "Additional usage \u{b7} billed to you: {CREDENTIAL_UNREADABLE_MESSAGE}"
            )),
            "{footer}"
        );
        assert!(
            footer.contains(&format!("Copilot: {CREDENTIAL_UNREADABLE_MESSAGE}")),
            "{footer}"
        );
    }

    /// A store that won't answer warns only under the personal parts that are
    /// on, and with neither on nothing asks it.
    #[test]
    fn an_unreadable_token_warns_only_under_the_personal_parts_that_are_on() {
        let (_dir, rt, app) = test_app_over(UnreadableCredentialStore);
        let app = Arc::new(app);
        set_up_copilot_personal(&app);
        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .copilot_personal_billing_enabled = false;
        rt.block_on(poll_copilot_personal(&app));
        let footer = copilot_card(&app)["footer"]["text"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(footer.contains("\u{26a0} Copilot"), "{footer}");
        assert!(
            !footer.contains("Additional usage \u{b7} billed to"),
            "{footer}"
        );
        // The part that is off holds no refusal to show when ticked again.
        assert!(app
            .usage
            .lock()
            .unwrap()
            .copilot_personal_mut()
            .read
            .is_undecided());

        // Billed to you ticked again, alone: the store's refusal is said under
        // it, though its reading was dropped while it was off.
        {
            let mut store = app.store.lock().unwrap();
            let settings = store.settings_mut();
            settings.copilot_seat_enabled = false;
            settings.copilot_personal_billing_enabled = true;
        }
        rt.block_on(poll_copilot_personal(&app));
        let card = copilot_card(&app);
        let footer = card["footer"]["text"].as_str().unwrap().to_owned();
        assert!(
            footer.contains("Additional usage \u{b7} billed to"),
            "{footer}"
        );
        assert!(!footer.contains("\u{26a0} Copilot"), "{footer}");
        assert_ne!(
            card["message"]["text"],
            settings::none_added_message(),
            "an unreadable token is not \"nothing added\""
        );

        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .copilot_personal_billing_enabled = false;
        rt.block_on(poll_copilot_personal(&app));
        assert!(copilot_card(&app)["footer"].is_null());
    }

    /// Each personal part asks GitHub only for its own reading. The operator's
    /// case first: a token the employer owns reads the seat, GitHub refuses it
    /// the billing read, and unticking Billed to you stops that read, drops its
    /// warning on the same frame and keeps the seat's figure. The requests go to
    /// a local server: the seat path answers a seat, the billing paths 500.
    #[test]
    fn each_personal_part_asks_github_only_for_its_own_reading() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        // Invented figures and names only.
        const SEAT_OK: &str = r#"{"login":"Example-User","copilot_plan":"business","quota_reset_date_utc":"2099-01-01T00:00:00Z","quota_snapshots":{"premium_interactions":{"credits_used":1234.56,"entitlement":3900,"unlimited":false,"token_based_billing":true,"has_quota":true}}}"#;
        let (_dir, rt, app) = test_app();
        let app = Arc::new(app);
        app.credentials
            .set_secret(SecretKey::CopilotPersonalToken, "github_pat_x")
            .unwrap();
        set_up_copilot_personal(&app);
        let seat_hits = Arc::new(AtomicUsize::new(0));
        let billing_hits = Arc::new(AtomicUsize::new(0));
        let base = rt.block_on({
            let (seat_hits, billing_hits) = (Arc::clone(&seat_hits), Arc::clone(&billing_hits));
            async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let base = format!("http://{}", listener.local_addr().unwrap());
                tokio::spawn(async move {
                    loop {
                        let Ok((mut socket, _)) = listener.accept().await else {
                            break;
                        };
                        let (seat_hits, billing_hits) =
                            (Arc::clone(&seat_hits), Arc::clone(&billing_hits));
                        tokio::spawn(async move {
                            let mut buf = [0_u8; 4096];
                            let n = socket.read(&mut buf).await.unwrap_or(0);
                            let head = String::from_utf8_lossy(&buf[..n]);
                            let (status, body) = if head.contains("/copilot_internal/user") {
                                seat_hits.fetch_add(1, Ordering::SeqCst);
                                (200, SEAT_OK)
                            } else {
                                billing_hits.fetch_add(1, Ordering::SeqCst);
                                (500, "")
                            };
                            let reply = format!(
                                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = socket.write_all(reply.as_bytes()).await;
                        });
                    }
                });
                base
            }
        });
        let _restore = CopilotBaseGuard::hold(Some(base));
        let hits = || {
            (
                seat_hits.swap(0, Ordering::SeqCst),
                billing_hits.swap(0, Ordering::SeqCst),
            )
        };
        let set = |seat: bool, billing: bool| {
            let mut store = app.store.lock().unwrap();
            let settings = store.settings_mut();
            settings.copilot_seat_enabled = seat;
            settings.copilot_personal_billing_enabled = billing;
        };
        let footer = |card: &Value| card["footer"]["text"].as_str().map(str::to_owned);
        let seat_value = "$12.35 / $39.00 \u{b7} 32%";

        // Both on: both are asked, and the billing read's refusal is its own.
        rt.block_on(poll_copilot_personal(&app));
        let (seat, billing) = hits();
        assert_eq!(seat, 1);
        assert!(billing > 0);
        let card = copilot_card(&app);
        assert!(footer(&card)
            .unwrap()
            .contains("Additional usage \u{b7} billed to"));
        assert_eq!(card["plans"][0]["metrics"][0]["value"], seat_value);

        // Billed to you unticked: its warning goes on this frame, before any
        // pass, and the next pass asks only for the seat.
        set(true, false);
        let card = copilot_card(&app);
        assert!(card["footer"].is_null(), "{:?}", footer(&card));
        assert!(copilot_halves(&card).is_empty());
        rt.block_on(poll_copilot_personal(&app));
        assert_eq!(hits(), (1, 0));
        let card = copilot_card(&app);
        assert!(card["footer"].is_null(), "{:?}", footer(&card));
        assert_eq!(card["plans"][0]["metrics"][0]["value"], seat_value);
        assert!(app
            .usage
            .lock()
            .unwrap()
            .copilot_personal_mut()
            .read
            .summary
            .is_none());

        // Only Billed to you: the seat is not asked, and the card is the bare
        // header carrying the one half.
        set(false, true);
        rt.block_on(poll_copilot_personal(&app));
        let (seat, billing) = hits();
        assert_eq!(seat, 0);
        assert!(billing > 0);
        let card = copilot_card(&app);
        assert_eq!(card["plans"][0]["label"], "Copilot");
        assert!(card["plans"][0]["metrics"].as_array().unwrap().is_empty());
        assert_eq!(copilot_ids(&card), ["copilot-personal"]);
        let footer_text = footer(&card).unwrap();
        assert!(!footer_text.contains("\u{26a0} Copilot"), "{footer_text}");

        // Neither: nothing is asked and nothing is said.
        set(false, false);
        rt.block_on(poll_copilot_personal(&app));
        assert_eq!(hits(), (0, 0));
        let card = copilot_card(&app);
        assert!(card["plans"].as_array().unwrap().is_empty());
        assert!(card["footer"].is_null());

        // Both ticked again: each waits on the next pass, then both are back.
        set(true, true);
        let card = copilot_card(&app);
        assert!(card["footer"].is_null());
        for id in ["copilot-plan", "copilot-personal"] {
            let line = card["lines"]
                .as_array()
                .unwrap()
                .iter()
                .find(|l| l["id"] == id)
                .unwrap()
                .clone();
            assert_eq!(line["loading"], true, "{id}");
        }
        rt.block_on(poll_copilot_personal(&app));
        let (seat, billing) = hits();
        assert_eq!(seat, 1);
        assert!(billing > 0);
        let card = copilot_card(&app);
        assert_eq!(card["plans"][0]["metrics"][0]["value"], seat_value);
        assert!(footer(&card)
            .unwrap()
            .contains("Additional usage \u{b7} billed to"));
    }

    /// Billed to you unticked at Finish while its request is in flight: the
    /// answer that lands afterwards is dropped, so ticking the part again shows
    /// it waiting rather than that answer, and the seat's answer, read on the
    /// same token, still lands. The billing paths are held until after the save.
    #[test]
    fn unticking_billed_to_you_mid_flight_drops_its_late_answer_and_keeps_the_seat() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        // Invented figures and names only.
        const SEAT_OK: &str = r#"{"login":"Example-User","copilot_plan":"business","quota_reset_date_utc":"2099-01-01T00:00:00Z","quota_snapshots":{"premium_interactions":{"credits_used":1234.56,"entitlement":3900,"unlimited":false,"token_based_billing":true,"has_quota":true}}}"#;
        let (_dir, rt, app) = test_app();
        let app = Arc::new(app);
        app.credentials
            .set_secret(SecretKey::CopilotPersonalToken, "github_pat_x")
            .unwrap();
        set_up_copilot_personal(&app);
        let billing_asked = Arc::new(AtomicUsize::new(0));
        let (release, held) = tokio::sync::watch::channel(false);
        let base = rt.block_on({
            let billing_asked = Arc::clone(&billing_asked);
            async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let base = format!("http://{}", listener.local_addr().unwrap());
                tokio::spawn(async move {
                    loop {
                        let Ok((mut socket, _)) = listener.accept().await else {
                            break;
                        };
                        let billing_asked = Arc::clone(&billing_asked);
                        let mut held = held.clone();
                        tokio::spawn(async move {
                            let mut buf = [0_u8; 4096];
                            let n = socket.read(&mut buf).await.unwrap_or(0);
                            let head = String::from_utf8_lossy(&buf[..n]);
                            let (status, body) = if head.contains("/copilot_internal/user") {
                                (200, SEAT_OK)
                            } else {
                                billing_asked.fetch_add(1, Ordering::SeqCst);
                                let _ = held.wait_for(|go| *go).await;
                                (500, "")
                            };
                            let reply = format!(
                                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = socket.write_all(reply.as_bytes()).await;
                        });
                    }
                });
                base
            }
        });
        let _restore = CopilotBaseGuard::hold(Some(base));

        let pass = rt.spawn({
            let app = Arc::clone(&app);
            async move { poll_copilot_personal(&app).await }
        });
        let asked_by = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while billing_asked.load(Ordering::SeqCst) == 0 {
            assert!(
                std::time::Instant::now() < asked_by,
                "the billing read never started"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        save_source_with_in(
            &app,
            "copilot",
            None,
            &parts(&["personal"]),
            None,
            &[("username".to_owned(), "example-user".to_owned())],
            false,
        )
        .unwrap();
        release.send(true).unwrap();
        rt.block_on(pass).unwrap();

        {
            let mut usage = app.usage.lock().unwrap();
            let billing = &usage.copilot_personal_mut().read;
            assert!(billing.summary.is_none(), "the late answer was kept");
            assert!(billing.last_error.is_none(), "the late answer was kept");
        }
        let card = copilot_card(&app);
        assert!(card["footer"].is_null(), "{}", card["footer"]);
        assert_eq!(
            card["plans"][0]["metrics"][0]["value"],
            "$12.35 / $39.00 \u{b7} 32%"
        );

        // Ticked again before any pass: waiting, not the dropped refusal.
        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .copilot_personal_billing_enabled = true;
        let card = copilot_card(&app);
        assert!(card["footer"].is_null(), "{}", card["footer"]);
        let billing = card["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == "copilot-personal")
            .unwrap()
            .clone();
        assert_eq!(billing["loading"], true);
    }

    /// Copilot's personal parts as a store from before they were split reads
    /// them: the username, and both the seat and Billed to you ticked.
    fn set_up_copilot_personal(app: &App) {
        let mut store = app.store.lock().unwrap();
        let settings = store.settings_mut();
        settings.copilot_username = "example-user".into();
        settings.copilot_seat_enabled = true;
        settings.copilot_personal_billing_enabled = true;
    }

    /// Holds [`COPILOT_TEST_BASE`] for one test, which it points at `base` (or
    /// leaves unset), and restores it when dropped, panic or not. The base is
    /// process-global, so tests that touch it queue on one lock.
    struct CopilotBaseGuard(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

    static COPILOT_BASE_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl CopilotBaseGuard {
        fn hold(base: Option<String>) -> Self {
            let turn = COPILOT_BASE_TURN
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *COPILOT_TEST_BASE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = base;
            CopilotBaseGuard(turn)
        }
    }

    impl Drop for CopilotBaseGuard {
        fn drop(&mut self) {
            *COPILOT_TEST_BASE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
    }

    /// A client built with no stand-in set is refused, never the live API.
    #[test]
    #[should_panic(expected = "COPILOT_TEST_BASE unset")]
    fn a_copilot_client_with_no_test_base_is_refused() {
        let _unset = CopilotBaseGuard::hold(None);
        let _ = copilot_client("github_pat_x");
    }

    /// A local server for the Copilot reads: `on_request(path)` runs as each
    /// request arrives, and its answer is `(status, body)`.
    fn copilot_server(
        rt: &tokio::runtime::Runtime,
        on_request: impl Fn(&str) -> (u16, &'static str) + Send + Sync + 'static,
    ) -> String {
        let on_request = Arc::new(on_request);
        rt.block_on(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        break;
                    };
                    let on_request = Arc::clone(&on_request);
                    tokio::spawn(async move {
                        let mut buf = [0_u8; 4096];
                        let n = socket.read(&mut buf).await.unwrap_or(0);
                        let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                        let target = head.split_whitespace().nth(1).unwrap_or("").to_owned();
                        let (status, body) = on_request(&target);
                        let reply = format!(
                            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(reply.as_bytes()).await;
                    });
                }
            });
            base
        })
    }

    /// The first request of a first pass finds both readings already begun: the
    /// plan row is `reading` while the billing read is in flight, not missing.
    #[test]
    fn both_personal_readings_begin_before_the_first_request() {
        let (_dir, rt, app) = test_app();
        let app = Arc::new(app);
        app.credentials
            .set_secret(SecretKey::CopilotPersonalToken, "github_pat_x")
            .unwrap();
        set_up_copilot_personal(&app);
        let seen: Arc<std::sync::Mutex<Vec<(String, bool, bool)>>> = Arc::default();
        let base = copilot_server(&rt, {
            let (app, seen) = (Arc::clone(&app), Arc::clone(&seen));
            move |path| {
                let mut state = app.usage.lock().unwrap();
                let plan = state.copilot_plan_mut().read.configured == panel::Configured::Present;
                let billing =
                    state.copilot_personal_mut().read.configured == panel::Configured::Present;
                seen.lock().unwrap().push((path.to_owned(), plan, billing));
                (500, "")
            }
        });
        let _base = CopilotBaseGuard::hold(Some(base));
        rt.block_on(poll_copilot_personal(&app));
        let seen = seen.lock().unwrap();
        assert!(!seen.is_empty(), "the pass made requests");
        let first = &seen[0];
        assert!(
            first.1 && first.2,
            "the first request {} found the plan row begun: {}, billing begun: {}",
            first.0,
            first.1,
            first.2
        );
    }

    /// Removing Personal's token bumps the generation a reading captured when it
    /// began, and only that moves it.
    #[test]
    fn unconfiguring_personal_moves_the_generation_and_nothing_else_does() {
        let mut state = UsageState::new();
        let generation = state.copilot_personal_begin_now(usage::CopilotPersonalReads::BOTH);
        assert!(state.copilot_personal_is_current(generation));
        assert_eq!(
            state.copilot_personal_begin_now(usage::CopilotPersonalReads::BOTH),
            generation,
            "begin keeps it"
        );
        state.copilot_org_mut().unconfigure();
        assert!(state.copilot_personal_is_current(generation));
        state.copilot_personal_unconfigure();
        assert!(!state.copilot_personal_is_current(generation));
        let fresh = state.copilot_personal_begin_now(usage::CopilotPersonalReads::BOTH);
        assert!(state.copilot_personal_is_current(fresh));
    }

    /// A 200 that lands after the token was removed (the removal unconfigured the
    /// half while the request was in flight) is dropped: the billing row stays
    /// gone, with no figure and no clock.
    #[test]
    fn a_late_billing_answer_after_the_token_was_removed_is_dropped() {
        let (_dir, rt, app) = test_app();
        let app = Arc::new(app);
        let base = copilot_server(&rt, {
            let app = Arc::clone(&app);
            move |_| {
                app.usage.lock().unwrap().copilot_personal_unconfigure();
                (200, r#"{"usageItems": []}"#)
            }
        });
        let _base = CopilotBaseGuard::hold(Some(base));
        let generation = app
            .usage
            .lock()
            .unwrap()
            .copilot_personal_begin_now(usage::CopilotPersonalReads::BOTH);
        rt.block_on(read_copilot(
            &app,
            usage::COPILOT_PERSONAL_ID,
            UsageState::copilot_personal_mut,
            "github_pat_x",
            copilotusage::Billed::User("example-user"),
            Some(generation),
        ));
        let mut state = app.usage.lock().unwrap();
        let half = state.copilot_personal_mut();
        assert_eq!(half.read.configured, panel::Configured::Absent);
        assert!(half.read.summary.is_none() && half.read.last_updated.is_none());
    }

    /// The same for the seat: a valid 200 after the removal does not bring the
    /// plan row back.
    #[test]
    fn a_late_seat_answer_after_the_token_was_removed_is_dropped() {
        const SEAT_OK: &str = include_str!("../../../crates/copilotusage/tests/fixtures/seat.json");
        let (_dir, rt, app) = test_app();
        let app = Arc::new(app);
        let base = copilot_server(&rt, {
            let app = Arc::clone(&app);
            move |_| {
                app.usage.lock().unwrap().copilot_personal_unconfigure();
                (200, SEAT_OK)
            }
        });
        let _base = CopilotBaseGuard::hold(Some(base));
        let generation = app
            .usage
            .lock()
            .unwrap()
            .copilot_personal_begin_now(usage::CopilotPersonalReads::BOTH);
        rt.block_on(read_copilot_seat(
            &app,
            "github_pat_x",
            "example-user",
            generation,
        ));
        let mut state = app.usage.lock().unwrap();
        let plan = state.copilot_plan_mut();
        assert_eq!(plan.read.configured, panel::Configured::Absent);
        assert!(plan.read.summary.is_none() && plan.read.last_updated.is_none());
    }

    /// The credential alone goes while the billing read is in flight (nothing
    /// unconfigures the rows): the pass reads it again, finds it absent, sends no
    /// seat request, and the plan row does not stay on `reading`.
    #[test]
    fn a_credential_deleted_mid_pass_unconfigures_the_rows_the_pass_began() {
        let (_dir, rt, app) = test_app();
        let app = Arc::new(app);
        app.credentials
            .set_secret(SecretKey::CopilotPersonalToken, "github_pat_x")
            .unwrap();
        set_up_copilot_personal(&app);
        let seat_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let base = copilot_server(&rt, {
            let (app, seat_requests) = (Arc::clone(&app), Arc::clone(&seat_requests));
            move |path| {
                if path.contains("/copilot_internal/user") {
                    seat_requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                } else {
                    app.credentials
                        .delete_secret(SecretKey::CopilotPersonalToken)
                        .unwrap();
                }
                (500, "")
            }
        });
        let _base = CopilotBaseGuard::hold(Some(base));
        rt.block_on(poll_copilot_personal(&app));
        assert_eq!(seat_requests.load(std::sync::atomic::Ordering::SeqCst), 0);
        let mut state = app.usage.lock().unwrap();
        assert_eq!(
            state.copilot_plan_mut().read.configured,
            panel::Configured::Absent,
            "the plan row was left on reading"
        );
        assert_eq!(
            state.copilot_personal_mut().read.configured,
            panel::Configured::Absent
        );
    }

    /// A credential store that answers, then refuses once `unreadable` is set.
    struct FlippingCredentialStore {
        inner: MemoryCredentialStore,
        unreadable: Arc<std::sync::atomic::AtomicBool>,
    }

    impl FlippingCredentialStore {
        fn check(&self) -> Result<(), SecretError> {
            if self.unreadable.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(SecretError::CorruptBlob {
                    account: "solador-secrets".to_owned(),
                });
            }
            Ok(())
        }
    }

    impl CredentialStore for FlippingCredentialStore {
        fn secret(&self, key: SecretKey) -> Result<Option<String>, SecretError> {
            self.check()?;
            self.inner.secret(key)
        }

        fn set_secret(&self, key: SecretKey, value: &str) -> Result<(), SecretError> {
            self.inner.set_secret(key, value)
        }

        fn delete_secret(&self, key: SecretKey) -> Result<(), SecretError> {
            self.inner.delete_secret(key)
        }

        fn secret_bytes(&self, key: SecretKey) -> Result<Option<Vec<u8>>, SecretError> {
            self.check()?;
            self.inner.secret_bytes(key)
        }

        fn set_secret_bytes(&self, key: SecretKey, value: &[u8]) -> Result<(), SecretError> {
            self.inner.set_secret_bytes(key, value)
        }
    }

    /// The store answers for the first read and refuses the second, while the
    /// billing read is in flight: no seat request goes out, and both rows say the
    /// store would not answer rather than staying on `reading`.
    #[test]
    fn a_store_that_goes_unreadable_mid_pass_says_so_on_both_rows() {
        let unreadable = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (_dir, rt, app) = test_app_over(FlippingCredentialStore {
            inner: MemoryCredentialStore::new(),
            unreadable: Arc::clone(&unreadable),
        });
        let app = Arc::new(app);
        app.credentials
            .set_secret(SecretKey::CopilotPersonalToken, "github_pat_x")
            .unwrap();
        set_up_copilot_personal(&app);
        let seat_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let base = copilot_server(&rt, {
            let (unreadable, seat_requests) = (Arc::clone(&unreadable), Arc::clone(&seat_requests));
            move |path| {
                if path.contains("/copilot_internal/user") {
                    seat_requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                } else {
                    unreadable.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                (500, "")
            }
        });
        let _base = CopilotBaseGuard::hold(Some(base));
        rt.block_on(poll_copilot_personal(&app));
        assert_eq!(seat_requests.load(std::sync::atomic::Ordering::SeqCst), 0);
        let mut state = app.usage.lock().unwrap();
        assert_eq!(
            state.copilot_plan_mut().read.last_error.as_deref(),
            Some(CREDENTIAL_UNREADABLE_MESSAGE)
        );
        assert_eq!(
            state.copilot_personal_mut().read.last_error.as_deref(),
            Some(CREDENTIAL_UNREADABLE_MESSAGE)
        );
    }

    /// Personal is unconfigured after the pass took its generation and before
    /// `read_copilot` runs: it sends nothing and does not begin the half again.
    #[test]
    fn a_billing_read_for_a_generation_that_has_moved_sends_nothing() {
        let (_dir, rt, app) = test_app();
        let app = Arc::new(app);
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let base = copilot_server(&rt, {
            let requests = Arc::clone(&requests);
            move |_| {
                requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                (200, r#"{"usageItems": []}"#)
            }
        });
        let _base = CopilotBaseGuard::hold(Some(base));
        let generation = app
            .usage
            .lock()
            .unwrap()
            .copilot_personal_begin_now(usage::CopilotPersonalReads::BOTH);
        app.usage.lock().unwrap().copilot_personal_unconfigure();
        rt.block_on(read_copilot(
            &app,
            usage::COPILOT_PERSONAL_ID,
            UsageState::copilot_personal_mut,
            "github_pat_x",
            copilotusage::Billed::User("example-user"),
            Some(generation),
        ));
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 0);
        let mut state = app.usage.lock().unwrap();
        assert_eq!(
            state.copilot_personal_mut().read.configured,
            panel::Configured::Absent
        );
    }

    /// A token removed while the billing read is in flight: no request goes out
    /// with it afterwards, and neither row comes back.
    #[test]
    fn a_token_removed_mid_pass_sends_nothing_further_and_the_rows_stay_gone() {
        let (_dir, rt, app) = test_app();
        let app = Arc::new(app);
        app.credentials
            .set_secret(SecretKey::CopilotPersonalToken, "github_pat_x")
            .unwrap();
        set_up_copilot_personal(&app);
        let seat_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let base = copilot_server(&rt, {
            let (app, seat_requests) = (Arc::clone(&app), Arc::clone(&seat_requests));
            move |path| {
                if path.contains("/copilot_internal/user") {
                    seat_requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                } else {
                    // The operator removes the token while this read is in flight,
                    // as the Settings save does: the credential goes, then the rows.
                    app.credentials
                        .delete_secret(SecretKey::CopilotPersonalToken)
                        .unwrap();
                    app.usage.lock().unwrap().copilot_personal_unconfigure();
                }
                (500, "")
            }
        });
        let _base = CopilotBaseGuard::hold(Some(base));
        rt.block_on(poll_copilot_personal(&app));
        assert_eq!(
            seat_requests.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "the seat was requested with a token that had been removed"
        );
        let card = copilot_card(&app);
        assert!(card["plans"].as_array().unwrap().is_empty());
        for id in ["copilot-plan", "copilot-personal"] {
            let line = card["lines"]
                .as_array()
                .unwrap()
                .iter()
                .find(|l| l["id"] == id)
                .unwrap();
            assert_eq!(line["on"], false, "{id} came back");
        }
        assert!(card["footer"].is_null(), "no warning for a removed token");
    }

    /// With a token stored, a pass notes the username on both readings, and each
    /// reading lands under its own id. The plan row keeps its last good figure
    /// through a failure that says nothing about it (a 500) and drops it on one
    /// that does (a 404: the seat or the endpoint is gone). The requests go to a
    /// local server, never to GitHub: the billing paths always answer 500, the
    /// seat path answers what the test sets. **One test** holds every scenario
    /// because [`COPILOT_TEST_BASE`] is process-global.
    #[test]
    fn a_personal_pass_notes_the_login_and_the_plan_row_keeps_or_drops_its_figure() {
        // Invented figures and names only.
        const SEAT_OK: &str = r#"{"login":"Example-User","copilot_plan":"business","quota_reset_date_utc":"2099-01-01T00:00:00Z","quota_snapshots":{"premium_interactions":{"credits_used":1234.56,"entitlement":3900,"unlimited":false,"token_based_billing":true,"has_quota":true}}}"#;
        let (_dir, rt, app) = test_app();
        let app = Arc::new(app);
        app.credentials
            .set_secret(SecretKey::CopilotPersonalToken, "github_pat_x")
            .unwrap();
        set_up_copilot_personal(&app);

        // What the seat path answers next: (status, body).
        let seat: Arc<std::sync::Mutex<(u16, &'static str)>> =
            Arc::new(std::sync::Mutex::new((200, SEAT_OK)));
        let base = rt.block_on({
            let seat = Arc::clone(&seat);
            async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let base = format!("http://{}", listener.local_addr().unwrap());
                tokio::spawn(async move {
                    loop {
                        let Ok((mut socket, _)) = listener.accept().await else {
                            break;
                        };
                        let seat = Arc::clone(&seat);
                        tokio::spawn(async move {
                            let mut buf = [0_u8; 4096];
                            let n = socket.read(&mut buf).await.unwrap_or(0);
                            let head = String::from_utf8_lossy(&buf[..n]);
                            let (status, body) = if head.contains("/copilot_internal/user") {
                                *seat.lock().unwrap()
                            } else {
                                (500, "")
                            };
                            let reply = format!(
                                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = socket.write_all(reply.as_bytes()).await;
                        });
                    }
                });
                base
            }
        });
        let _restore = CopilotBaseGuard::hold(Some(base));

        let plan_row = |card: &Value| card["plans"].as_array().unwrap().first().cloned();
        let plan_warning = |card: &Value| {
            card["lines"]
                .as_array()
                .unwrap()
                .iter()
                .find(|l| l["id"] == "copilot-plan")
                .unwrap()["warning"]["text"]
                .as_str()
                .map(str::to_owned)
        };

        // 200: the login is noted on both readings and the plan row has its figure.
        rt.block_on(poll_copilot_personal(&app));
        {
            let mut state = app.usage.lock().unwrap();
            assert_eq!(state.copilot_personal_mut().login, "example-user");
            assert_eq!(state.copilot_plan_mut().login, "example-user");
        }
        let card = copilot_card(&app);
        let row = plan_row(&card).expect("the plan row");
        assert_eq!(row["label"], "Copilot \u{b7} Business");
        assert_eq!(row["metrics"][0]["value"], "$12.35 / $39.00 \u{b7} 32%");
        assert!(plan_warning(&card).is_none());
        // The billing read failed on its own: its warning is its own.
        let footer = card["footer"]["text"].as_str().unwrap();
        assert!(
            footer.contains("Additional usage \u{b7} billed to"),
            "{footer}"
        );
        assert!(!footer.contains("\u{26a0} Copilot"), "{footer}");

        // 500: says nothing about the figure, so it stays beside the warning.
        *seat.lock().unwrap() = (500, "");
        rt.block_on(poll_copilot_personal(&app));
        let card = copilot_card(&app);
        let row = plan_row(&card).expect("the plan row");
        assert_eq!(row["metrics"][0]["value"], "$12.35 / $39.00 \u{b7} 32%");
        assert!(plan_warning(&card).expect("a warning").contains("GitHub"));

        // 404: the seat or the endpoint is gone, so the old limit is dropped.
        *seat.lock().unwrap() = (404, "");
        rt.block_on(poll_copilot_personal(&app));
        let card = copilot_card(&app);
        let row = plan_row(&card).expect("the plan row stays, as a dash");
        assert_eq!(row["value"], "\u{2014}");
        assert!(row["metrics"].as_array().unwrap().is_empty());
        assert!(plan_warning(&card)
            .expect("a warning")
            .contains("no Copilot plan or seat"));
    }

    /// A key the store refused is unsaved, and nothing else in the walk ran.
    #[test]
    fn a_key_the_store_refuses_answers_unsaved_and_changes_nothing_else() {
        for (kind, other_part) in [("anthropic", "local"), ("openai", "subscription")] {
            for (held, ticked, typed) in [
                (None, parts(&["api", other_part]), Some("sk-admin-x")),
                (Some("sk-admin-x"), parts(&[other_part]), None),
            ] {
                let (_dir, _rt, app) = test_app_over(WriteRefusingCredentialStore(held));
                let refusal = save_source_in(&app, kind, &ticked, typed, false).unwrap_err();
                assert!(refusal.contains("rejected the write"), "{kind}: {refusal}");
                let store = app.store.lock().unwrap();
                assert!(!store.settings().claude_local_logs_enabled, "{kind}");
                assert!(!store.settings().codex_plan_usage_enabled, "{kind}");
            }
        }
    }

    #[test]
    fn actions_billing_saves_its_own_token_wakes_its_loop_and_never_echoes_the_token() {
        const SECRET: &str = "github_pat_billing_secret_x";
        let (dir, _rt, app) = test_app();
        let typed = vec![("org".to_owned(), " acme ".to_owned())];
        save_source_with_in(
            &app,
            "actionsBilling",
            None,
            &parts(&["billing"]),
            Some(SECRET),
            &typed,
            true,
        )
        .unwrap();
        assert!(
            woken(&app.actions_billing_wake),
            "the Actions billing loop heard of the save"
        );
        assert_eq!(
            app.credentials
                .secret(SecretKey::ActionsBillingToken)
                .unwrap()
                .as_deref(),
            Some(SECRET)
        );
        assert_eq!(
            app.credentials
                .secret(SecretKey::GitHubAccessToken)
                .unwrap(),
            None,
            "the account token is a different item"
        );
        {
            let store = app.store.lock().unwrap();
            assert_eq!(store.settings().actions_billing_org, "acme");
            assert!(store
                .dashboard()
                .is_some_and(|layout| layout.tiles.iter().any(|t| t.source == "actionsBilling")));
        }
        // The token is in no payload the frontend can read, and not on disk.
        let vm = settings_payload(&app);
        let row = vm["connections"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == "actionsBilling")
            .cloned()
            .expect("a saved token and org is a row");
        assert_eq!(row["status"]["text"], "Configured");
        assert!(!vm.to_string().contains(SECRET));
        assert!(!actions_billing_unscoped(&app).to_string().contains(SECRET));
        let on_disk = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .collect::<String>();
        assert!(on_disk.contains("acme") && !on_disk.contains(SECRET));

        // The org is required of a ticked part, and refused in its own words
        // before anything is written.
        let refused = save_source_in(&app, "actionsBilling", &parts(&["billing"]), None, false);
        assert_eq!(
            refused.unwrap_err(),
            "Enter the GitHub organization whose Actions billing to read."
        );
        assert_eq!(
            app.store.lock().unwrap().settings().actions_billing_org,
            "acme"
        );
        save_source_in(&app, "actionsBilling", &parts(&[]), None, true).unwrap();
        assert_eq!(
            app.credentials
                .secret(SecretKey::ActionsBillingToken)
                .unwrap(),
            None
        );
        assert_eq!(app.store.lock().unwrap().settings().actions_billing_org, "");
    }

    /// Azure Cost has no key: finishing its steps writes the export location and
    /// the budget, wakes the Azure loop (four hours is too long to learn that a
    /// typo was fixed) and the status pages (a configured export is what makes
    /// Azure a watched vendor), and writes nothing to the credential store.
    #[test]
    fn azure_cost_saves_through_its_steps_and_wakes_its_loop_and_the_status_pages() {
        let (_dir, _rt, app) = test_app();
        let typed = vec![
            ("account".to_owned(), " acmestorage ".to_owned()),
            ("container".to_owned(), "cost-exports".to_owned()),
            ("budgetUsd".to_owned(), "250".to_owned()),
        ];
        save_source_with_in(
            &app,
            "azure",
            None,
            &parts(&["export", "budget"]),
            None,
            &typed,
            true,
        )
        .unwrap();
        assert!(woken(&app.azure_wake), "the Azure loop heard of the save");
        {
            let store = app.store.lock().unwrap();
            let settings = store.settings();
            assert_eq!(settings.azure_storage_account, "acmestorage");
            assert_eq!(settings.azure_cost_container, "cost-exports");
            assert_eq!(settings.azure_monthly_budget_usd, 250.0);
            assert!(store
                .dashboard()
                .is_some_and(|layout| layout.tiles.iter().any(|tile| tile.source == "azureCost")));
        }
        let vm = settings_payload(&app);
        let row = vm["connections"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == "azure")
            .cloned()
            .expect("a saved export is a row");
        assert_eq!(row["status"]["text"], "Uses Azure CLI");

        let refused = save_source_in(&app, "azure", &parts(&["export"]), None, false);
        assert_eq!(
            refused.unwrap_err(),
            "Enter the storage account that holds the cost export."
        );
        assert_eq!(
            app.store.lock().unwrap().settings().azure_storage_account,
            "acmestorage",
            "a refusal changes nothing"
        );

        save_source_in(&app, "azure", &parts(&[]), None, false).unwrap();
        let store = app.store.lock().unwrap();
        assert_eq!(store.settings().azure_storage_account, "");
        assert_eq!(store.settings().azure_monthly_budget_usd, 0.0);
    }

    /// "Is this source added" has answers that can't share a function: the
    /// Sources row names each part, Service health avoids the keychain where it
    /// can, and the tile reads what the last pass found. This is what holds them
    /// together, because a part added to one and not the others lists a source
    /// whose tile asks to be set up, or drops a status row someone is relying on.
    /// Each of the five parts is on or off by itself, so an answer that read the
    /// other vendor's part disagrees somewhere.
    #[test]
    fn every_answer_to_whether_a_source_is_added_agrees() {
        for bits in 0..32_u8 {
            let on = |bit: u8| bits & (1 << bit) != 0;
            let (anthropic_key, claude_plan, local_logs, openai_key, codex_plan) =
                (on(0), on(1), on(2), on(3), on(4));
            let (_dir, rt, app) = test_app();
            {
                let mut store = app.store.lock().unwrap();
                let settings = store.settings_mut();
                settings.service_health_enabled = true;
                settings.claude_plan_usage_enabled = claude_plan;
                settings.codex_plan_usage_enabled = codex_plan;
                settings.claude_local_logs_enabled = local_logs;
            }
            let app = Arc::new(app);
            let context = format!(
                "Anthropic key {anthropic_key}, Claude plan {claude_plan}, local logs \
                 {local_logs}, OpenAI key {openai_key}, Codex plan {codex_plan}"
            );
            let anthropic_added = anthropic_key || claude_plan || local_logs;
            let vendors = [
                (anthropic_key, anthropic_added),
                (openai_key, openai_key || codex_plan),
            ];

            // Both keys are in place before either vendor is read, so one
            // answering from the other's key is caught as well.
            for ((_, key, _, _), (keyed, _)) in KEYED_SOURCES.into_iter().zip(vendors) {
                if keyed {
                    app.credentials.set_secret(key, "sk-admin-x").unwrap();
                }
            }
            for (_, key, spend, _) in KEYED_SOURCES {
                rt.block_on(poll_api_spend(&app, key, spend, |_| {
                    Some(std::future::ready(Ok(::usage::ApiSpendSummary::Unmeasured)))
                }));
            }
            // The pass reads Copilot's token too; this store never stored one.
            rt.block_on(poll_copilot_personal(&app));

            // One tile holds both vendors, so what each vendor contributes to it
            // is checked per vendor, and its one setup sentence is checked once.
            let tile = usage::ai_usage_view(
                &app.usage.lock().unwrap(),
                plan_inputs(&app.store),
                panel::now_unix(),
            );
            for ((kind, _, _, api_id), (keyed, added)) in KEYED_SOURCES.into_iter().zip(vendors) {
                let listed = settings_payload(&app)["connections"]["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|row| row["kind"] == kind);
                assert_eq!(listed, added, "{kind}'s Sources row, {context}");
                assert_eq!(
                    card_has_spend(&tile, api_id),
                    keyed,
                    "{kind}'s spend on the tile, {context}"
                );
            }
            let setup = settings::none_added_message();
            assert_eq!(
                tile["message"].to_string().contains(&setup),
                !vendors.iter().any(|(_, added)| *added),
                "the tile's setup sentence, {context}"
            );

            let store = app.store.lock().unwrap();
            let vendors = services::active_vendors(&store, &*app.credentials);
            assert_eq!(
                vendors
                    .iter()
                    .any(|vendor| vendor.service == services::ServiceId::Anthropic),
                anthropic_added,
                "Anthropic's status row, {context}"
            );
        }
    }

    /// The doc on `store::source_save::save_source` promises this. The key is written before the
    /// save fails, so the second Finish has no key to type and must still land.
    #[test]
    fn finish_is_safe_to_repeat_after_a_save_that_failed() {
        let (_dir, _rt, app) = test_app();
        let ticked = parts(&["api", "local"]);
        break_store_saves(&app);
        save_source_in(&app, "anthropic", &ticked, Some("sk-ant-admin01-x"), false).unwrap_err();
        assert!(
            !app.store
                .lock()
                .unwrap()
                .settings()
                .claude_local_logs_enabled
        );

        let path = app.store.lock().unwrap().path().to_path_buf();
        std::fs::remove_dir_all(&path).unwrap();
        assert_eq!(
            save_source_in(&app, "anthropic", &ticked, None, false).unwrap(),
            "Anthropic saved."
        );
        assert!(
            app.store
                .lock()
                .unwrap()
                .settings()
                .claude_local_logs_enabled
        );
        assert_eq!(
            app.credentials
                .secret(SecretKey::AnthropicAdminKey)
                .unwrap()
                .as_deref(),
            Some("sk-ant-admin01-x")
        );
    }

    /// An account is created at Finish by the one save table, wakes the GitHub
    /// pass, and its removal reports what it cost: the repos left unattributed.
    #[test]
    fn a_github_account_is_created_and_removed_through_the_save_table() {
        let (_dir, _rt, app) = test_app();
        let typed = vec![
            ("name".to_owned(), "work".to_owned()),
            ("orgs".to_owned(), "acme".to_owned()),
        ];
        save_source_with_in(
            &app,
            "account",
            None,
            &parts(&["token", "orgs"]),
            Some("ghp_fixture"),
            &typed,
            false,
        )
        .unwrap();
        assert!(woken(&app.github_wake), "the GitHub pass heard of the save");
        let id = {
            let mut store = app.store.lock().unwrap();
            let [account] = store.accounts() else {
                panic!("one account");
            };
            let id = account.id;
            let mut repo = store::TrackedRepo::new("acme/widget");
            repo.account_id = Some(id);
            store.upsert_repo(repo);
            id
        };
        assert_eq!(
            app.credentials
                .secret(SecretKey::VendorToken(id))
                .unwrap()
                .as_deref(),
            Some("ghp_fixture")
        );
        let receipt = save_source_with_in(
            &app,
            "account",
            Some(&id.to_string()),
            &parts(&[]),
            None,
            &[],
            false,
        )
        .unwrap();
        assert!(receipt.starts_with("Removed work."), "{receipt}");
        assert!(receipt.contains("acme/widget"), "{receipt}");
        assert!(app.store.lock().unwrap().accounts().is_empty());
        assert!(app
            .credentials
            .secret(SecretKey::VendorToken(id))
            .unwrap()
            .is_none());
    }

    /// With nothing added there is no card and so no panel body, and a Full
    /// view must not be a title over nothing: the overview's sentence comes with
    /// it. A tile with a card has a body and carries no sentence.
    #[test]
    fn a_machines_tile_with_no_card_says_so_in_its_full_view() {
        let (_dir, _rt, app) = test_app();
        tile_in(&app, "t-all", "hosts", "all", false);
        let with_card = cockpit_for_tile(1400.0, &app, "t-all").unwrap();
        assert!(with_card.get("tileEmpty").is_none());

        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .local_monitoring_enabled = false;
        let none = cockpit_for_tile(1400.0, &app, "t-all").unwrap();
        assert!(none["hosts"].as_array().unwrap().is_empty());
        assert_eq!(
            none["tileEmpty"],
            "No hosts configured. Add This machine or a remote host in Settings → Sources."
        );
    }

    /// The Admin keys decide whether a source exists, so a store that won't
    /// answer stays apart from one that has none.
    #[test]
    fn stored_secrets_keeps_an_unreadable_admin_key_apart_from_a_missing_one() {
        let unread = stored_secrets(&UnreadableCredentialStore, &[], &[]);
        assert_eq!(unread.anthropic_admin, settings::StoredKey::Unread);
        assert_eq!(unread.openai_admin, settings::StoredKey::Unread);
        let absent = stored_secrets(&MemoryCredentialStore::new(), &[], &[]);
        assert_eq!(absent.anthropic_admin, settings::StoredKey::Absent);
    }

    /// A source that was not added has no card, and adding it brings one.
    #[test]
    fn this_machine_has_a_card_only_while_it_is_added() {
        let (_dir, _rt, app) = test_app();
        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .local_monitoring_enabled = false;
        assert!(cockpit_frame(&app).cards.is_empty());
        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .local_monitoring_enabled = true;
        assert_eq!(cockpit_frame(&app).cards.len(), 1);
    }

    /// Pausing This machine keeps its row and stops its card; resuming brings the
    /// card back; a store without This machine refuses and writes nothing.
    #[test]
    fn pausing_this_machine_keeps_its_row_and_stops_its_card() {
        let (_dir, _rt, app) = test_app();
        assert_eq!(cockpit_frame(&app).cards.len(), 1);
        woken(&app.containers_wake);

        let off = set_local_enabled_in(&app, false);
        assert_eq!(off["status"], "Saved.");
        assert!(cockpit_frame(&app).cards.is_empty());
        assert!(woken(&app.containers_wake));
        let row = |payload: &Value| {
            payload["connections"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["kind"] == "local")
                .cloned()
        };
        let paused = row(&settings_payload(&app)).expect("the row stays");
        assert_eq!(paused["status"]["text"], "Paused");
        assert_eq!(paused["enabled"], false);

        woken(&app.containers_wake);
        let on = set_local_enabled_in(&app, true);
        assert_eq!(on["status"], "Saved.");
        assert!(woken(&app.containers_wake), "resuming wakes it too");
        assert_eq!(cockpit_frame(&app).cards.len(), 1);
        assert_eq!(row(&settings_payload(&app)).unwrap()["enabled"], true);
    }

    #[test]
    fn pausing_a_this_machine_that_is_not_added_is_refused_and_writes_nothing() {
        let (_dir, _rt, app) = test_app();
        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .local_monitoring_enabled = false;
        let before = app.store.lock().unwrap().settings().clone();
        woken(&app.containers_wake);
        for enabled in [false, true] {
            let answer = set_local_enabled_in(&app, enabled);
            assert_eq!(
                answer["status"],
                "Skipped \u{2014} This machine isn't added."
            );
        }
        assert!(!woken(&app.containers_wake), "a refusal wakes nothing");
        assert_eq!(*app.store.lock().unwrap().settings(), before);
        assert!(cockpit_frame(&app).cards.is_empty());
    }

    /// Sentry with both parts on, and the wake permits the save left drained.
    fn sentry_app_checked() -> (tempfile::TempDir, tokio::runtime::Runtime, App) {
        let (dir, rt, app) = test_app();
        let typed = vec![("orgSlug".to_owned(), "acme".to_owned())];
        save_source_with_in(
            &app,
            "sentry",
            None,
            &parts(&["usage", "crons"]),
            Some("sntrys_secret_x"),
            &typed,
            false,
        )
        .unwrap();
        woken(&app.crons_wake);
        woken(&app.usage_wake);
        woken(&app.services_wake);
        app.usage_providers_due
            .store(false, std::sync::atomic::Ordering::SeqCst);
        (dir, rt, app)
    }

    /// A Check wakes the loops that read the source, and when the wait runs out
    /// first it answers "still reading" for every part, never the OK an earlier
    /// read left.
    #[test]
    fn a_check_that_times_out_says_still_reading_and_not_ok() {
        let (_dir, rt, app) = sentry_app_checked();
        // An earlier read left its sentence behind; the answer must not repeat it.
        app.usage
            .lock()
            .unwrap()
            .sentry_mut()
            .failed("An earlier failure.".to_owned());
        let reply = rt.block_on(check_source_in(
            &app,
            "sentry",
            std::time::Duration::from_millis(30),
        ));
        assert!(woken(&app.crons_wake), "the crons loop was woken");
        assert!(woken(&app.usage_wake), "the usage loop was woken");
        assert!(
            !woken(&app.services_wake),
            "a Check changes no watched status page"
        );
        let check = &reply["check"];
        assert_eq!(check["pending"], true);
        let ids: Vec<&str> = check["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| part["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["usage", "crons"]);
        assert!(!check.to_string().contains("earlier failure"), "{check}");
        // The payload beside it is the whole refreshed Settings.
        assert!(reply["settings"]["connections"]["catalog"].is_array());
    }

    /// When the forced passes finish, a failed read answers with the stored
    /// sentence, and the walk's own `lastRead` carries the same one.
    #[test]
    fn a_check_answers_with_the_stored_failure_once_the_pass_finishes() {
        let (_dir, rt, app) = sentry_app_checked();
        let app = &app;
        let loops = async {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            app.read_passes.providers.begin();
            app.usage
                .lock()
                .unwrap()
                .sentry_mut()
                .failed("Sentry refused the token.".to_owned());
            app.read_passes.providers.end();
            app.read_passes.crons.begin();
            {
                let mut crons = app.crons.lock().unwrap();
                crons.begin();
                crons.failed("Sentry refused the token.".to_owned());
            }
            app.read_passes.crons.end();
        };
        let (reply, ()) = rt.block_on(futures_util::future::join(
            check_source_in(app, "sentry", std::time::Duration::from_secs(5)),
            loops,
        ));
        let check = &reply["check"];
        assert_eq!(check["pending"], false);
        for part in check["parts"].as_array().unwrap() {
            assert_eq!(part["line"]["text"], "Sentry refused the token.", "{part}");
            assert_eq!(part["line"]["attention"], true);
        }
        let sentry = reply["settings"]["connections"]["catalog"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["kind"] == "sentry")
            .unwrap();
        assert_eq!(
            sentry["walk"]["parts"][0]["lastRead"]["text"],
            "Sentry refused the token."
        );
    }

    /// With no vendor source on (This machine is) a Check answers no part and wakes no loop, and a
    /// kind that reads no vendor is refused in Rust's words.
    #[test]
    fn a_check_with_nothing_on_answers_no_part_and_wakes_nothing() {
        let (_dir, rt, app) = test_app();
        for kind in ["openai", "neon", "vercel"] {
            let reply = rt.block_on(check_source_in(
                &app,
                kind,
                std::time::Duration::from_millis(10),
            ));
            assert_eq!(reply["check"]["parts"], json!([]), "{kind}");
            assert!(!woken(&app.usage_wake), "{kind} woke the usage loop");
            assert!(!woken(&app.plan_usage_wake), "{kind} woke the plan loop");
        }
        // A source that does not read a vendor is refused in Rust's words.
        for kind in ["local", "services", "account", "nonsense"] {
            let reply = rt.block_on(check_source_in(
                &app,
                kind,
                std::time::Duration::from_millis(10),
            ));
            assert_eq!(reply["status"], settings::CHECK_UNKNOWN_SOURCE, "{kind}");
            assert!(reply.get("check").is_none());
        }
    }

    /// The OpenAI plan opt-in ON: alone, a Check wakes nothing (the plan loop
    /// is never forced, and no other loop reads it) and does not say it
    /// checked; beside `api` it wakes the usage loop but still not the plan
    /// loop.
    #[test]
    fn a_check_never_wakes_the_plan_loop_with_the_opt_in_on_alone_or_beside_api() {
        let (_dir, rt, app) = test_app();
        app.store
            .lock()
            .unwrap()
            .settings_mut()
            .codex_plan_usage_enabled = true;
        let drain = |app: &App| {
            woken(&app.usage_wake);
            woken(&app.plan_usage_wake);
            woken(&app.services_wake);
        };
        drain(&app);
        let reply = rt.block_on(check_source_in(
            &app,
            "openai",
            std::time::Duration::from_millis(10),
        ));
        assert!(!woken(&app.plan_usage_wake), "the plan loop was forced");
        assert!(!woken(&app.usage_wake), "nothing reads the opt-in alone");
        // No plan read is recorded here, so the part is dropped and the
        // summary says nothing was read on request.
        assert_eq!(reply["check"]["parts"], json!([]));
        assert_eq!(
            reply["check"]["summary"],
            "Nothing was read: these parts are read on their own schedule."
        );

        save_source_with_in(
            &app,
            "openai",
            None,
            &parts(&["api", "subscription"]),
            Some("sk-admin-fixture"),
            &[],
            false,
        )
        .unwrap();
        drain(&app);
        let reply = rt.block_on(check_source_in(
            &app,
            "openai",
            std::time::Duration::from_millis(10),
        ));
        assert!(woken(&app.usage_wake), "api is read by the usage loop");
        assert!(!woken(&app.plan_usage_wake), "the plan loop was forced");
        assert_eq!(reply["check"]["pending"], true, "api did not finish");
    }

    /// A real `App` over a throwaway store: the same constructor startup uses,
    /// so the wake and cadence wiring under test is the wiring that ships.
    /// The runtime and directory are returned to keep them alive.
    fn test_app() -> (tempfile::TempDir, tokio::runtime::Runtime, App) {
        test_app_over(MemoryCredentialStore::new())
    }

    fn test_app_over(
        credentials: impl CredentialStore + Send + Sync + 'static,
    ) -> (tempfile::TempDir, tokio::runtime::Runtime, App) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_in(dir.path(), false).unwrap();
        store.settings_mut().local_monitoring_enabled = true;
        let rt = tokio::runtime::Runtime::new().unwrap();
        let reporting = start_crash_reporting(&store);
        let app = new_app(store, credentials, rt.handle().clone(), reporting);
        (dir, rt, app)
    }

    /// Whether the `Notify` holds a stored permit (consumes it).
    fn woken(notify: &tokio::sync::Notify) -> bool {
        futures_util::FutureExt::now_or_never(notify.notified()).is_some()
    }

    fn windows_of(app: &App) -> (u64, u64, u64) {
        (
            app.github.lock().unwrap().stale_after_secs(),
            app.usage.lock().unwrap().claude_stale_after_secs(),
            app.services.lock().unwrap().stale_after_secs(),
        )
    }

    /// The usage loop's clocks, in whole seconds: `(rollups cadence, since the
    /// rollups last finished, providers cadence, since the providers did)`.
    fn usage_clocks(r: u64, since_r: Option<u64>, p: u64, since_p: Option<u64>) -> UsageClocks {
        use std::time::Duration as D;
        UsageClocks {
            rollups_every: D::from_secs(r),
            since_rollups: since_r.map(D::from_secs),
            providers_every: D::from_secs(p),
            since_providers: since_p.map(D::from_secs),
            providers_rollover_in: None,
        }
    }

    /// #635: the loop sleeps until whichever half is due next, so neither
    /// cadence is rounded up to a multiple of the other's. At the 300s provider
    /// floor, a 240s or 600s rollups cadence must not stretch the provider gap
    /// to 480s / 600s, and a 1h rollups cadence is not cut to the providers'.
    #[test]
    fn the_usage_loop_wakes_for_whichever_half_is_due_next() {
        use std::time::Duration as D;
        let sleep = |r, since_r, p, since_p| usage_clocks(r, since_r, p, since_p).sleep();
        assert_eq!(sleep(240, Some(0), 300, Some(240)), D::from_secs(60));
        assert_eq!(sleep(600, Some(0), 300, Some(0)), D::from_secs(300));
        assert_eq!(sleep(60, Some(0), 3_600, Some(0)), D::from_secs(60));
        assert_eq!(sleep(3_600, Some(300), 300, Some(0)), D::from_secs(300));
        assert_eq!(
            sleep(3_600, Some(0), 300, Some(900)),
            D::ZERO,
            "overdue means due now"
        );
        assert_eq!(
            sleep(60, None, 300, None),
            D::ZERO,
            "never run means due now"
        );
    }

    /// The seat's rollover is one deadline: due its grace after the reset
    /// while the last providers pass started before then, and never again once
    /// a pass has started after it, whatever that pass returned.
    #[test]
    fn the_seat_rollover_is_due_once_after_its_reset() {
        use std::time::Duration as D;
        const RESET: i64 = 1_796_083_200; // 2026-12-01T00:00:00Z
        let reset = RESET.unsigned_abs();
        let due = reset + SEAT_ROLLOVER_GRACE_SECS;
        let before = Some(reset - 60);
        assert_eq!(
            seat_rollover_in(Some(RESET), before, reset - 600),
            Some(D::from_secs(600 + SEAT_ROLLOVER_GRACE_SECS)),
            "read before the reset: the loop wakes for it"
        );
        assert_eq!(
            seat_rollover_in(Some(RESET), before, due),
            Some(D::ZERO),
            "due at the grace's end"
        );
        assert_eq!(
            seat_rollover_in(Some(RESET), before, due + 3_000),
            Some(D::ZERO),
            "overdue (the machine slept through it) is due now"
        );
        assert_eq!(
            seat_rollover_in(Some(RESET), Some(reset + 60), due),
            Some(D::ZERO),
            "a pass inside the grace may have read the old period: one more"
        );
        assert_eq!(
            seat_rollover_in(Some(RESET), Some(due), due + 10),
            None,
            "a pass that started after the grace read the new period, or failed to: \
             not again, or a failing read would repeat every turn"
        );
        assert_eq!(seat_rollover_in(None, before, due), None, "no reset stated");
        assert_eq!(
            seat_rollover_in(Some(RESET), None, due),
            None,
            "no pass yet"
        );
        assert_eq!(seat_rollover_in(Some(-1), before, due), None, "not a time");
    }

    /// A due rollover runs the providers and not the Claude walk, and a
    /// pending one shortens the sleep to it, never lengthens it.
    #[test]
    fn a_seat_rollover_runs_the_providers_and_bounds_the_sleep() {
        use std::time::Duration as D;
        let with = |rollover: Option<u64>| UsageClocks {
            providers_rollover_in: rollover.map(D::from_secs),
            ..usage_clocks(3_600, Some(10), 3_600, Some(10))
        };
        assert_eq!(
            with(Some(0)).turn(false, false),
            UsageTurn {
                rollups: false,
                providers: true,
            }
        );
        assert!(!with(Some(1)).turn(false, false).providers, "not yet");
        assert!(!with(None).turn(false, false).providers);
        assert_eq!(with(Some(120)).sleep(), D::from_secs(120));
        assert_eq!(
            with(Some(86_400)).sleep(),
            D::from_secs(3_590),
            "a reset weeks away never stretches the cadence"
        );
        assert_eq!(with(None).sleep(), D::from_secs(3_590));
    }

    /// End to end over the loop's own clock read: a seat read last month is
    /// due once its reset has passed by the grace, through the usage state the
    /// pass writes, and a pass that started after that clears it.
    #[test]
    fn the_usage_loop_reads_the_seat_again_once_its_period_rolls_over() {
        let (_dir, _rt, app) = test_app();
        let now = panel::now_unix();
        let reset = now - SEAT_ROLLOVER_GRACE_SECS - 1;
        let just_finished = Some(std::time::Instant::now());
        let providers_due = |started: Option<u64>| {
            usage_clocks_now(&app, just_finished, just_finished, started)
                .turn(false, false)
                .providers
        };
        assert!(!providers_due(Some(now - 3_600)), "no seat reading");
        app.usage.lock().unwrap().copilot_plan_mut().read.succeeded(
            ::copilotusage::Seat {
                plan: Some("business".into()),
                used: ::copilotusage::Credits::from_f64(8_500.0).unwrap(),
                allowance: ::copilotusage::Allowance::Capped(
                    ::copilotusage::Credits::from_f64(8_500.0).unwrap(),
                ),
                resets_at: i64::try_from(reset).ok(),
                reset_unreadable: false,
            },
            now - 3_600,
            None,
        );
        assert!(
            providers_due(Some(now - 3_600)),
            "read before the reset, the hourly cadence not yet due"
        );
        assert!(!providers_due(Some(now)), "the pass after the rollover");
        app.usage.lock().unwrap().copilot_plan_mut().unconfigure();
        assert!(
            !providers_due(Some(now - 3_600)),
            "the Personal part off: nothing to roll over"
        );
    }

    /// #635: each half runs only on its own clock or a forced wake. The Claude
    /// walk re-reads every session log, so it must not ride on the providers'
    /// turn: a 1h rollups cadence beside 300s providers walks hourly, not every
    /// five minutes.
    #[test]
    fn each_usage_half_runs_only_when_its_own_clock_says_so() {
        let turn = |clocks: UsageClocks, force_r, force_p| clocks.turn(force_r, force_p);
        let both = UsageTurn {
            rollups: true,
            providers: true,
        };
        let rollups = UsageTurn {
            rollups: true,
            providers: false,
        };
        let providers = UsageTurn {
            rollups: false,
            providers: true,
        };
        let neither = UsageTurn {
            rollups: false,
            providers: false,
        };

        assert_eq!(
            turn(usage_clocks(60, None, 300, None), false, false),
            both,
            "first turn"
        );
        assert_eq!(
            turn(usage_clocks(60, Some(60), 300, Some(60)), false, false),
            rollups
        );
        assert_eq!(
            turn(usage_clocks(3_600, Some(300), 300, Some(300)), false, false),
            providers,
            "the providers' turn does not walk the logs"
        );
        assert_eq!(
            turn(usage_clocks(3_600, Some(10), 300, Some(10)), false, false),
            neither,
            "a cadence edit's wake recomputes and runs nothing early"
        );
        assert_eq!(
            turn(usage_clocks(3_600, Some(10), 300, Some(10)), false, true),
            providers,
            "a saved credential forces the providers only"
        );
        assert_eq!(
            turn(usage_clocks(3_600, Some(10), 300, Some(10)), true, true),
            both,
            "resume forces both"
        );
    }

    /// #635, end to end over the clocks: drive the loop's own decision through
    /// many cycles at legal cadence pairs, with passes that take real time:
    /// Claude walks of 5s and 25s, and provider passes up to all four requests
    /// at their 30s timeout. Which alignments it reaches depends on the
    /// cadences, so the worst one is pinned separately, below.
    ///
    /// Three properties: neither half starts again sooner than its cadence
    /// after it last finished, and a provider reading, stamped as its read
    /// completes, is never older than its staleness window when the next one
    /// lands. With constant durations every provider's stamps sit at a fixed
    /// offset into the pass, so the gap between two stamps is the gap between
    /// two pass starts.
    #[test]
    fn the_usage_loop_holds_both_cadences_over_many_cycles() {
        use std::time::Duration as D;
        for walk in [5, 25] {
            for rollups in [30, 60, 240, 600, 3_600, 14_400] {
                for providers in [300, 3_600, 7_200, 21_600] {
                    for provider_pass in [3, 120] {
                        let horizon = 20 * rollups.max(providers);
                        let (mut t, mut rollups_last, mut providers_last) = (0u64, None, None);
                        let (mut walks, mut passes) = (Vec::new(), Vec::new());
                        let clocks = |t: u64, rl: Option<u64>, pl: Option<u64>| {
                            usage_clocks(rollups, rl.map(|l| t - l), providers, pl.map(|l| t - l))
                        };
                        while t < horizon {
                            let turn = clocks(t, rollups_last, providers_last).turn(false, false);
                            if turn.rollups {
                                walks.push((t, t + walk));
                                t += walk;
                                rollups_last = Some(t);
                            }
                            if turn.providers {
                                passes.push((t, t + provider_pass));
                                t += provider_pass;
                                providers_last = Some(t);
                            }
                            let sleep = clocks(t, rollups_last, providers_last).sleep();
                            assert!(
                                turn != (UsageTurn {
                                    rollups: false,
                                    providers: false
                                }) || sleep > D::ZERO,
                                "a turn that ran nothing must sleep"
                            );
                            t += sleep.as_secs();
                        }
                        let at = format!(
                            "walk {walk}s, rollups {rollups}s, providers {providers}s, \
                             pass {provider_pass}s"
                        );
                        for pair in walks.windows(2) {
                            assert!(
                                pair[1].0 - pair[0].1 >= rollups,
                                "walked early ({at}): {pair:?}"
                            );
                        }
                        for pair in passes.windows(2) {
                            assert!(
                                pair[1].0 - pair[0].1 >= providers,
                                "polled early ({at}): {pair:?}"
                            );
                            let age = pair[1].0 - pair[0].0;
                            assert!(
                                age <= usage::provider_stale_after_secs(providers),
                                "a healthy loop went stale ({at}): {age}s between readings"
                            );
                        }
                        // Neither half stopped: the last run of each ended no
                        // further from the horizon than one gap of its own.
                        let (last_walk, last_pass) =
                            (walks.last().unwrap(), passes.last().unwrap());
                        assert!(
                            last_walk.1 + rollups + provider_pass >= horizon,
                            "walks stopped ({at})"
                        );
                        assert!(
                            last_pass.1 + providers + walk >= horizon,
                            "polls stopped ({at})"
                        );
                    }
                }
            }
        }
    }

    /// The alignment the many-cycles test reaches only by chance: the walk and
    /// the providers fall due in the same turn, `usage_loop` runs the walk
    /// first (an order this test states but cannot observe: it lives in the
    /// loop, not in `UsageClocks`), and the providers' pass waits out all of
    /// it. At the 300s floor,
    /// with all four requests at their 30s timeout, a walk of up to 30s still
    /// lands the next reading inside the window (the footer warns only past
    /// it). A walk that falls due a second earlier runs alone, and the
    /// providers, due while it ran, go next with no sleep.
    #[test]
    fn a_walk_due_with_the_providers_still_fits_the_floor_window() {
        use std::time::Duration as D;
        const PASS: u64 = 120;
        let window = usage::provider_stale_after_secs(300);
        let only = |rollups, providers| UsageTurn { rollups, providers };
        for walk in [5, 25, 30] {
            // The last provider pass ran 0..120, so the providers fall due at 420.
            let both = usage_clocks(60, Some(60), 300, Some(300));
            assert_eq!(both.turn(false, false), only(true, true), "walk {walk}s");
            let next_pass = PASS + 300 + walk;
            assert!(
                next_pass <= window,
                "walk {walk}s: {next_pass}s between readings against {window}s"
            );

            let first = usage_clocks(60, Some(60), 300, Some(299));
            assert_eq!(first.turn(false, false), only(true, false), "walk {walk}s");
            let after = usage_clocks(60, Some(0), 300, Some(299 + walk));
            assert_eq!(after.sleep(), D::ZERO, "walk {walk}s");
            assert_eq!(after.turn(false, false), only(false, true), "walk {walk}s");
        }
    }

    /// Resume from sleep forces both halves; a saved credential forces only
    /// the providers. `Instant` may not count the sleep, so without the
    /// rollups flag a resume would not reliably find the walk due.
    #[test]
    fn a_resume_forces_the_rollups_and_a_credential_save_does_not() {
        use std::sync::atomic::Ordering;
        let (_dir, _rt, app) = test_app();
        wake_usage(&app, UsageWake::Providers);
        assert!(app.usage_providers_due.swap(false, Ordering::SeqCst));
        assert!(!app.usage_rollups_due.swap(false, Ordering::SeqCst));

        wake_usage(&app, UsageWake::Everything);
        assert!(app.usage_providers_due.swap(false, Ordering::SeqCst));
        assert!(app.usage_rollups_due.swap(false, Ordering::SeqCst));
    }

    /// A resume wakes every slow loop, Sentry Crons included (#635): its
    /// window is 1.5 cycles now, so a loop left to its own timer after a nap
    /// would read stale while healthy. Usage is woken with both halves forced.
    #[test]
    fn a_resume_wakes_every_slow_loop() {
        use std::sync::atomic::Ordering;
        let (_dir, _rt, app) = test_app();
        wake_after_resume(&app);
        let loops: [(&str, &tokio::sync::Notify); 9] = [
            ("github", &app.github_wake),
            ("services", &app.services_wake),
            ("usage", &app.usage_wake),
            ("azure", &app.azure_wake),
            ("actions billing", &app.actions_billing_wake),
            ("containers", &app.containers_wake),
            ("crons", &app.crons_wake),
            ("plan usage", &app.plan_usage_wake),
            ("openclaw", &app.openclaw_wake),
        ];
        for (name, notify) in loops {
            assert!(woken(notify), "a resume did not wake {name}");
        }
        assert!(app.usage_providers_due.load(Ordering::SeqCst));
        assert!(app.usage_rollups_due.load(Ordering::SeqCst));
    }

    /// #635: the Crons and metered-provider footer windows follow their own
    /// cadence at render time, so a save or clear moves them in the same
    /// response, and one panel's cadence never moves the other's.
    #[test]
    fn crons_and_provider_footer_windows_follow_their_own_cadence() {
        // 7000s old: past the 5400s window of the 1h default, inside the 10800s
        // window of a 2h cadence.
        let stale = |v: &Value| !v["footer"].is_null();
        let (_dir, _rt, app) = test_app();
        let now = panel::now_unix();
        *app.crons.lock().unwrap() =
            crons::fixture_state(crons::Fixture::Alerting, now - 7_000, chrono::Utc::now());
        *app.usage.lock().unwrap() =
            usage::fixture_state(usage::Fixture::Measured, now, now - 7_000);
        assert!(stale(&crons_unscoped(&app)) && stale(&usage_unscoped(&app)));

        panel_interval_save_in(&app, "crons", 7_200).unwrap();
        assert!(!stale(&crons_unscoped(&app)), "crons save moves its window");
        assert!(stale(&usage_unscoped(&app)), "providers window untouched");

        panel_interval_clear_in(&app, "crons").unwrap();
        assert!(stale(&crons_unscoped(&app)), "crons clear moves it back");

        panel_interval_save_in(&app, "usage_providers", 7_200).unwrap();
        assert!(
            !stale(&usage_unscoped(&app)),
            "providers save moves its window"
        );
        assert!(stale(&crons_unscoped(&app)), "crons window untouched");

        panel_interval_clear_in(&app, "usage_providers").unwrap();
        assert!(
            stale(&usage_unscoped(&app)),
            "providers clear moves it back"
        );
    }

    /// A save moves the GitHub, Claude-rollup and Services windows before any
    /// pass has run -- through the command's own body, so dropping its
    /// `sync_app_cadences` fails here.
    #[test]
    fn a_cadence_save_moves_its_window_before_any_pass() {
        let (_dir, _rt, app) = test_app();
        assert_eq!(windows_of(&app), (150, 150, 150), "defaults, no pass yet");

        panel_interval_save_in(&app, "github", 300).unwrap();
        assert_eq!(windows_of(&app).0, 750);
        panel_interval_save_in(&app, "claude_rollups", 300).unwrap();
        assert_eq!(windows_of(&app).1, 750);
        panel_interval_save_in(&app, "services", 600).unwrap();
        assert_eq!(windows_of(&app), (750, 750, 1500));
        // Shortened: the window follows at once, not on the next pass.
        panel_interval_save_in(&app, "services", 30).unwrap();
        assert_eq!(windows_of(&app).2, 150);
        assert!(woken(&app.services_wake), "and the save woke its own loop");
    }

    /// …and a clear returns every window to the default's, again before any pass.
    #[test]
    fn a_cadence_clear_moves_its_window_before_any_pass() {
        let (_dir, _rt, app) = test_app();
        for panel in ["github", "claude_rollups", "services"] {
            panel_interval_save_in(&app, panel, 600).unwrap();
        }
        assert_eq!(windows_of(&app), (1500, 1500, 1500));
        for (panel, index) in [("github", 0), ("claude_rollups", 1), ("services", 2)] {
            panel_interval_clear_in(&app, panel).unwrap();
            let windows = windows_of(&app);
            let at = [windows.0, windows.1, windows.2][index];
            assert_eq!(at, 150, "{panel} follows the default again");
        }
    }

    /// Makes the next `Store::save` fail: the store file's path becomes a
    /// directory, so the atomic rename onto it is refused on every platform.
    fn break_store_saves(app: &App) {
        let path = app.store.lock().unwrap().path().to_path_buf();
        let _ = std::fs::remove_file(&path);
        std::fs::create_dir_all(&path).unwrap();
    }

    fn github_secs(app: &App) -> (u32, bool) {
        let store = app.store.lock().unwrap();
        (
            store.settings().panel_interval_secs(PanelInterval::GitHub),
            store
                .settings()
                .panel_interval_is_configured(PanelInterval::GitHub),
        )
    }

    /// A below-floor value is refused in the floor's words before the store is
    /// touched: nothing stored, no window moved, no loop woken (#623).
    #[test]
    fn a_refused_cadence_leaves_the_store_untouched() {
        let (_dir, _rt, app) = test_app();
        let before = github_secs(&app);
        let error = panel_interval_save_in(&app, "github", 0).unwrap_err();
        assert!(!error.is_empty());
        assert_eq!(github_secs(&app), before, "the refusal stored nothing");
        assert!(!github_secs(&app).1, "and did not mark it configured");
        assert_eq!(windows_of(&app), (150, 150, 150));
        assert!(!woken(&app.github_wake), "a refusal wakes nothing");
    }

    /// A value over the largest storable cadence is refused in Rust's sentence,
    /// not serde's, with nothing stored and no loop woken (#649).
    #[test]
    fn a_cadence_above_the_largest_storable_is_refused_in_rusts_words() {
        let (_dir, _rt, app) = test_app();
        let before = github_secs(&app);
        for asked in [u64::from(u32::MAX) + 1, 10_000_000_000, 1u64 << 53] {
            let error = panel_interval_save_in(&app, "github", asked).unwrap_err();
            assert!(error.starts_with("Not saved"), "{error}");
            assert!(
                error.contains("largest cadence that can be stored"),
                "{error}"
            );
            assert!(!error.contains("invalid value"), "{error}");
            assert_eq!(github_secs(&app), before, "the refusal stored nothing");
            assert_eq!(windows_of(&app), (150, 150, 150));
            assert!(!woken(&app.github_wake), "a refusal wakes nothing");
        }
    }

    /// Typed text is read on `interval_label`'s ladder: a duration saves its
    /// seconds, and text that is not one is refused in Rust's words with nothing
    /// stored (#860).
    #[test]
    fn a_typed_cadence_is_read_as_a_duration() {
        let (_dir, _rt, app) = test_app();
        panel_interval_save_text_in(&app, "github", "15 minutes").unwrap();
        assert_eq!(github_secs(&app), (900, true));
        panel_interval_save_text_in(&app, "github", "5M").unwrap();
        assert_eq!(github_secs(&app), (300, true));
        for text in ["", "300", "1.5 hours", "-5 minutes", "4 weeks"] {
            let error = panel_interval_save_text_in(&app, "github", text).unwrap_err();
            assert!(error.starts_with("Not saved"), "{error}");
            assert!(error.contains("15 minutes"), "{error}");
            assert_eq!(github_secs(&app), (300, true), "{text:?} stored nothing");
        }
        let error = panel_interval_save_text_in(&app, "github", "99999999999 hours").unwrap_err();
        assert!(
            error.contains("largest cadence that can be stored"),
            "{error}"
        );
        let error = panel_interval_save_text_in(&app, "nonesuch", "5 minutes").unwrap_err();
        assert!(error.contains("unknown panel"), "{error}");
    }

    /// A failed disk write puts the previous cadence back, for a save and a
    /// clear alike, and wakes nothing (#623).
    #[test]
    fn a_failed_cadence_save_rolls_back_and_wakes_nothing() {
        let (_dir, _rt, app) = test_app();
        panel_interval_save_in(&app, "github", 300).unwrap();
        assert!(woken(&app.github_wake), "the successful save woke its loop");
        break_store_saves(&app);

        let error = panel_interval_save_in(&app, "github", 600).unwrap_err();
        assert!(
            error.starts_with("Could not save the poll cadence"),
            "{error}"
        );
        assert_eq!(github_secs(&app), (300, true), "the save rolled back");
        assert_eq!(windows_of(&app).0, 750, "the window kept the saved cadence");
        assert!(!woken(&app.github_wake), "a failed save wakes nothing");

        let error = panel_interval_clear_in(&app, "github").unwrap_err();
        assert!(
            error.starts_with("Could not save the poll cadence"),
            "{error}"
        );
        assert_eq!(github_secs(&app), (300, true), "the clear rolled back");
        assert!(!woken(&app.github_wake), "a failed clear wakes nothing");
    }

    /// The wake follows a success and only a success, on its own loop (#623).
    #[test]
    fn a_cadence_change_wakes_its_loop_only_on_success() {
        let (_dir, _rt, app) = test_app();
        panel_interval_save_in(&app, "github", 300).unwrap();
        assert!(woken(&app.github_wake));
        assert!(!woken(&app.services_wake), "and no neighbour");
        panel_interval_clear_in(&app, "github").unwrap();
        assert!(woken(&app.github_wake), "a clear wakes it too");
    }

    /// A panel id the shell does not know is refused by both commands, with
    /// nothing changed and nothing woken (#623).
    #[test]
    fn an_unknown_cadence_panel_is_refused() {
        let (_dir, _rt, app) = test_app();
        let before = github_secs(&app);
        let error = panel_interval_save_in(&app, "nonesuch", 300).unwrap_err();
        assert!(error.contains("unknown panel"), "{error}");
        let error = panel_interval_clear_in(&app, "nonesuch").unwrap_err();
        assert!(error.contains("unknown panel"), "{error}");
        assert_eq!(github_secs(&app), before);
        for target in [
            WakeTarget::Containers,
            WakeTarget::GitHub,
            WakeTarget::Services,
            WakeTarget::Usage,
            WakeTarget::Azure,
            WakeTarget::ActionsBilling,
            WakeTarget::Crons,
            WakeTarget::PlanUsage,
        ] {
            assert!(!woken(wake_notify(&app, target)), "{target:?}");
        }
    }

    /// The Containers footer judges staleness by the cadence the store holds
    /// *now*: a save or clear moves the window before any pass (#633), through
    /// the command's own render body.
    #[test]
    fn the_containers_window_moves_with_a_save_and_a_clear() {
        let (_dir, _rt, app) = test_app();
        const NOW: u64 = 1_700_000_000;
        app.containers.lock().unwrap().apply_local(
            vec![containers::parse::LocalRuntime::Docker],
            containers::parse::merge(
                vec![(containers::parse::LocalRuntime::Docker, Ok(Vec::new()))],
                std::collections::BTreeMap::new(),
            ),
            NOW - 100,
        );
        let stale = |app: &App| !containers_view_in(app, NOW)["footer"].is_null();
        assert!(stale(&app), "100s old is stale at the 10s default (30s)");
        panel_interval_save_in(&app, "containers", 60).unwrap();
        assert!(!stale(&app), "60s cadence -> 150s window, at once");
        panel_interval_save_in(&app, "containers", 5).unwrap();
        assert!(stale(&app), "shortened: the window follows at once");
        panel_interval_save_in(&app, "containers", 600).unwrap();
        assert!(!stale(&app));
        panel_interval_clear_in(&app, "containers").unwrap();
        assert!(stale(&app), "cleared: back to the default's 30s");
    }

    const ALL_WAKE_TARGETS: [WakeTarget; 8] = [
        WakeTarget::Containers,
        WakeTarget::GitHub,
        WakeTarget::Services,
        WakeTarget::Usage,
        WakeTarget::Azure,
        WakeTarget::ActionsBilling,
        WakeTarget::Crons,
        WakeTarget::PlanUsage,
    ];

    /// A clear wakes exactly its own loop, through `panel_interval_clear_in`
    /// itself (#633): dropping its `wake_panel` or aiming it elsewhere fails here.
    #[test]
    fn a_cadence_clear_wakes_only_its_own_loop() {
        // Every row saves a value that is NOT the panel's default, so the clear
        // really changes the effective cadence (Azure's default is 14_400).
        for (panel, kind, secs, expected) in [
            ("github", PanelInterval::GitHub, 14_400, WakeTarget::GitHub),
            (
                "claude_rollups",
                PanelInterval::ClaudeRollups,
                14_400,
                WakeTarget::Usage,
            ),
            (
                "usage_providers",
                PanelInterval::UsageProviders,
                7_200,
                WakeTarget::Usage,
            ),
            (
                "azure_cost",
                PanelInterval::AzureCost,
                21_600,
                WakeTarget::Azure,
            ),
            (
                "actions_billing",
                PanelInterval::ActionsBilling,
                7_200,
                WakeTarget::ActionsBilling,
            ),
            (
                "containers",
                PanelInterval::Containers,
                14_400,
                WakeTarget::Containers,
            ),
            (
                "services",
                PanelInterval::Services,
                14_400,
                WakeTarget::Services,
            ),
            ("crons", PanelInterval::Crons, 7_200, WakeTarget::Crons),
            (
                "plan_usage",
                PanelInterval::PlanUsage,
                1_800,
                WakeTarget::PlanUsage,
            ),
        ] {
            let (_dir, _rt, app) = test_app();
            panel_interval_save_in(&app, panel, secs).unwrap();
            assert_eq!(panel_interval(&app.store, kind).as_secs(), secs);
            // Drain the save's permit so only the clear can be what we see.
            for target in ALL_WAKE_TARGETS {
                woken(wake_notify(&app, target));
            }
            panel_interval_clear_in(&app, panel).unwrap();
            assert_ne!(
                panel_interval(&app.store, kind).as_secs(),
                secs,
                "clearing {panel} must change the effective cadence"
            );
            for target in ALL_WAKE_TARGETS {
                assert_eq!(
                    woken(wake_notify(&app, target)),
                    target == expected,
                    "clearing {panel}: {target:?}"
                );
            }
        }
    }

    /// A save wakes exactly its own loop's `Notify` and no other, through
    /// `wake_panel` itself (#627): hardcoding a target, or ignoring
    /// `wake_target`, leaves every other test green.
    #[test]
    fn a_cadence_save_wakes_only_its_own_loop() {
        for (panel, expected) in [
            ("github", WakeTarget::GitHub),
            ("claude_rollups", WakeTarget::Usage),
            ("azure_cost", WakeTarget::Azure),
            ("actions_billing", WakeTarget::ActionsBilling),
            ("services", WakeTarget::Services),
        ] {
            let (_dir, _rt, app) = test_app();
            panel_interval_save_in(&app, panel, 14_400).unwrap();
            for target in [
                WakeTarget::Containers,
                WakeTarget::GitHub,
                WakeTarget::Services,
                WakeTarget::Usage,
                WakeTarget::Azure,
                WakeTarget::ActionsBilling,
                WakeTarget::Crons,
                WakeTarget::PlanUsage,
            ] {
                assert_eq!(
                    woken(wake_notify(&app, target)),
                    target == expected,
                    "saving {panel}: {target:?}"
                );
            }
        }
    }

    /// Each target's `Notify` is its own loop's field, not a neighbour's
    /// (#627): `wake_target` can be right while the arm under it is wrong.
    #[test]
    fn each_wake_target_fires_its_own_notify() {
        let (_dir, _rt, app) = test_app();
        let expected: [(WakeTarget, &tokio::sync::Notify); 8] = [
            (WakeTarget::Containers, &app.containers_wake),
            (WakeTarget::GitHub, &app.github_wake),
            (WakeTarget::Services, &app.services_wake),
            (WakeTarget::Usage, &app.usage_wake),
            (WakeTarget::Azure, &app.azure_wake),
            (WakeTarget::ActionsBilling, &app.actions_billing_wake),
            (WakeTarget::Crons, &app.crons_wake),
            (WakeTarget::PlanUsage, &app.plan_usage_wake),
        ];
        for (target, notify) in expected {
            assert!(
                std::ptr::eq(wake_notify(&app, target), notify),
                "{target:?}"
            );
        }
    }

    /// A just-saved shorter cadence moves every cached staleness window before
    /// the next pass runs (#627): `sync_cadences` is what `panel_interval_save`
    /// calls ahead of its re-render.
    #[test]
    fn a_saved_cadence_moves_every_staleness_window_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mutex::new(Store::open_in(dir.path(), false).unwrap());
        let github = Mutex::new(GitHubState::new());
        let usage = Mutex::new(UsageState::new());
        let services = Mutex::new(services::ServiceStatuses::new());
        let windows = || {
            (
                github.lock().unwrap().stale_after_secs(),
                usage.lock().unwrap().claude_stale_after_secs(),
                services.lock().unwrap().stale_after_secs(),
            )
        };

        {
            let mut store = store.lock().unwrap();
            let settings = store.settings_mut();
            settings.set_panel_interval_secs(PanelInterval::GitHub, 300);
            settings.set_panel_interval_secs(PanelInterval::ClaudeRollups, 300);
            settings.set_panel_interval_secs(PanelInterval::Services, 300);
        }
        sync_cadences(&store, &github, &usage, &services);
        assert_eq!(windows(), (750, 750, 750));

        // Shortened, then synced with no pass in between.
        {
            let mut store = store.lock().unwrap();
            let settings = store.settings_mut();
            settings.set_panel_interval_secs(PanelInterval::GitHub, 30);
            settings.set_panel_interval_secs(PanelInterval::ClaudeRollups, 30);
            settings.set_panel_interval_secs(PanelInterval::Services, 30);
        }
        sync_cadences(&store, &github, &usage, &services);
        assert_eq!(windows(), (150, 150, 150));

        // A cleared override follows the default again.
        {
            let mut store = store.lock().unwrap();
            let settings = store.settings_mut();
            settings.set_panel_interval_secs(PanelInterval::Services, 600);
        }
        sync_cadences(&store, &github, &usage, &services);
        assert_eq!(services.lock().unwrap().stale_after_secs(), 1500);
        store
            .lock()
            .unwrap()
            .settings_mut()
            .clear_panel_interval(PanelInterval::Services);
        sync_cadences(&store, &github, &usage, &services);
        let default = u64::from(store::settings::DEFAULT_REFRESH_INTERVAL_SECS);
        assert_eq!(
            services.lock().unwrap().stale_after_secs(),
            panel::stale_after_for_cadence(default)
        );
    }

    /// The fix itself, asserted against the real `call_once` rather than a
    /// mock of it: our claim must land first, and the plugin's own call must
    /// then be refused.
    ///
    /// What this pins is the *mechanism*, which is the only part a test can
    /// reach. Whether macOS then renders the banner is not observable from
    /// here — that is the manual smoke step in `app/README.md`, and the
    /// measurement that motivated this fix is recorded there.
    ///
    /// **This is the only test in this binary that may call
    /// `set_application`.** It is a process-global `Once` with no reset, and
    /// cargo runs a crate's tests as threads in ONE process — so a second test
    /// touching it would silently make both meaningless, in whichever order
    /// they happened to run.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_plugin_cannot_claim_terminal_after_us() {
        // Exactly what the `setup` hook does.
        claim_notification_identity("app.solador.desktop");

        // And now the plugin's line, verbatim from `tauri-plugin-notification`'s
        // desktop `show()`, on the `is_dev()` branch this repo always takes.
        let refused = mac_notification_sys::set_application("com.apple.Terminal")
            .expect_err("the plugin must not be able to set the identity after our claim");

        assert!(
            refused.to_string().contains("can only be set once"),
            "expected the AlreadySet refusal that makes our claim stick, got: {refused}"
        );
    }

    /// [`cockpit_cards`] / [`cockpit_payload`] / [`dump_cockpit`] with the
    /// **default** look (stacking, the default core rows) — what every test
    /// that is not about the tab bar or the core rows wants. The tab-bar tests
    /// call the real functions with `HostOverflowMode::Tabs`.
    fn stacked_view(
        local: Option<Value>,
        hosts: &[Arc<Mutex<HostState>>],
        available: f64,
    ) -> Value {
        cockpit_payload(CockpitInput {
            cards: cockpit_cards(local, hosts),
            remote_count: hosts.len(),
            available,
            look: HostLook {
                overflow: HostOverflowMode::Stack,
                core_row_span: viewmodel::layout::CORE_ROW_SPAN_DEFAULT,
            },
        })
    }

    fn stacked_payload(cards: Vec<Value>, remote_count: usize, available: f64) -> Value {
        cockpit_payload(CockpitInput {
            cards,
            remote_count,
            available,
            look: HostLook::default(),
        })
    }

    /// The tabbed twin of [`stacked_payload`] — the core row span defaults
    /// here too, so a test that is about tabs says nothing about core grids.
    fn tabbed_payload(cards: Vec<Value>, remote_count: usize, available: f64) -> Value {
        cockpit_payload(CockpitInput {
            cards,
            remote_count,
            available,
            look: HostLook {
                overflow: HostOverflowMode::Tabs,
                core_row_span: viewmodel::layout::CORE_ROW_SPAN_DEFAULT,
            },
        })
    }

    fn stacked_dump(available: f64, hosts: usize) -> Value {
        dump_cockpit(available, hosts, HostOverflowMode::Stack)
    }

    fn fixture() -> wire::Snapshot {
        const FIXTURE: &str = include_str!("../../../crates/wire/tests/fixtures/snapshot.json");
        serde_json::from_str(FIXTURE).unwrap()
    }

    fn state_with(
        latest: Option<wire::Snapshot>,
        error: Option<&str>,
        last_success: Option<Instant>,
    ) -> HostState {
        named_state("test-host", latest, error, last_success)
    }

    fn named_state(
        name: &str,
        latest: Option<wire::Snapshot>,
        error: Option<&str>,
        last_success: Option<Instant>,
    ) -> HostState {
        HostState {
            id: format!("id-{name}"),
            name: name.to_string(),
            histories: HostHistories::new(),
            latest,
            error: error.map(str::to_string),
            last_success,
            consecutive_failures: if error.is_some() {
                FAILURE_THRESHOLD
            } else {
                0
            },
            error_kind: None,
            sampler_stale: None,
            sample_age_seconds: None,
            version: None,
            plain_refused: false,
        }
    }

    /// A host whose agent has answered `/v1/health` with this verdict — what
    /// [`record_health`] would have written. Built through the real recorder
    /// rather than by setting the fields, so a test cannot pin a combination
    /// the health poll could never produce.
    fn with_health(mut state: HostState, stale: Option<bool>, age: Option<u64>) -> HostState {
        let info = wire::Health {
            // The agent's own pairing: `/v1/health` answers "degraded" exactly
            // when it sets `samplerStale` (agent/src/server.rs).
            status: if stale == Some(true) {
                "degraded".to_string()
            } else {
                "ok".to_string()
            },
            hostname: state.name.clone(),
            version: Some("0.0.0-test".to_string()),
            sample_age_seconds: age,
            sampler_stale: stale,
        };
        record_health(&mut state, Ok(info));
        state
    }

    fn live_state() -> HostState {
        state_with(Some(fixture()), None, Some(Instant::now()))
    }

    fn shared(state: HostState) -> Arc<Mutex<HostState>> {
        Arc::new(Mutex::new(state))
    }

    // MARK: tile-scoped panel commands

    fn tile_in(app: &App, id: &str, source: &str, scope: &str, hidden: bool) {
        let mut layout = app
            .store
            .lock()
            .unwrap()
            .dashboard()
            .cloned()
            .unwrap_or_else(dashboard::default_layout);
        let mut tile = layout.tiles[0].clone();
        tile.id = id.into();
        tile.source = source.into();
        tile.scope = scope.into();
        tile.hidden = hidden;
        layout.tiles.push(tile);
        app.store.lock().unwrap().save_dashboard(layout).unwrap();
    }

    /// An App with `n` remote hosts (ids `Uuid::from_u128(1..=n)`), each
    /// holding the fixture snapshot.
    fn app_with_remotes(n: u128) -> (tempfile::TempDir, tokio::runtime::Runtime, App) {
        let (dir, rt, app) = test_app();
        for i in 1..=n {
            let key = HostKey {
                id: Uuid::from_u128(i),
                base_url: "http://127.0.0.1:1".into(),
                tls_fingerprint: None,
            };
            // Built by hand, with a task that does nothing: a real poll task
            // would overwrite the state set here with its own failure.
            let mut state = named_state(&format!("remote-{i}"), None, None, None);
            state.id = key.id.to_string();
            // The fixture's /boot is 92% full, which would raise attention on
            // its own and hide the limits under test.
            let mut snapshot = fixture();
            snapshot.volumes.clear();
            state.latest = Some(snapshot);
            state.last_success = Some(Instant::now());
            let polled = PolledHost {
                client: Arc::new(agent_client(&key, String::new())),
                key,
                state: shared(state),
                token_available: true,
                task: app.runtime.spawn(async {}),
            };
            app.hosts.lock().unwrap().push(polled);
        }
        (dir, rt, app)
    }

    fn keep_of(ids: &[String]) -> BTreeSet<String> {
        ids.iter().cloned().collect()
    }

    fn card_ids(payload: &Value) -> Vec<String> {
        payload["hosts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn scoping_hosts_filters_cards_before_layout() {
        let (_dir, _rt, app) = app_with_remotes(2);
        // Wide enough that three cards would lay out in three columns.
        let keep = keep_of(&["local".to_owned()]);
        let payload = cockpit_with(3600.0, &app, Some(&keep));
        assert_eq!(card_ids(&payload), ["local"]);
        assert_eq!(payload["hostColumns"], 1, "layout saw one card");
        assert!(
            payload["empty"].is_null(),
            "two hosts are configured, so the scope dropping them is not an empty setup: {}",
            payload["empty"]
        );
    }

    #[test]
    fn a_remote_scoped_machines_tile_keeps_both_remotes() {
        let (_dir, _rt, app) = app_with_remotes(2);
        let remotes: Vec<String> = (1..=2).map(|i| Uuid::from_u128(i).to_string()).collect();
        let payload = cockpit_with(1400.0, &app, Some(&keep_of(&remotes)));
        assert_eq!(card_ids(&payload), remotes);
    }

    #[test]
    fn a_scope_that_keeps_no_machine_renders_no_cards() {
        let (_dir, _rt, app) = app_with_remotes(2);
        let payload = cockpit_with(1400.0, &app, Some(&BTreeSet::new()));
        assert!(card_ids(&payload).is_empty());
        assert!(
            payload["empty"].is_null(),
            "two hosts are configured, so the scope dropping them is not an empty setup: {}",
            payload["empty"]
        );
    }

    /// The other half of the rule above: with no remote configured, the setup
    /// line is true, and a scope must not hide it either.
    #[test]
    fn a_store_with_no_remotes_says_so_scoped_or_not() {
        let (_dir, _rt, app) = app_with_remotes(0);
        let message = json!({ "message": "No hosts configured. Add This machine or a remote host in Settings → Sources." });
        let local = keep_of(&["local".to_owned()]);
        for (case, keep) in [
            ("unscoped", None),
            ("this machine", Some(&local)),
            ("nothing kept", Some(&BTreeSet::new())),
        ] {
            let payload = cockpit_with(1400.0, &app, keep);
            assert_eq!(payload["empty"], message, "{case}");
        }
    }

    /// A Machines tile scoped `all` with no `selectedRepos` keeps every card, so
    /// its Full view is the Machines panel itself, through the command's path.
    #[test]
    fn a_machines_tile_scoped_all_gets_the_cockpit_payload_unchanged() {
        let (_dir, _rt, app) = app_with_remotes(2);
        tile_in(&app, "t-all", "hosts", "all", false);
        let tile = tile_from_store(&app, "t-all", "hosts").unwrap();
        assert!(tile.selected_repos.is_empty(), "no repo selection");
        assert_eq!(
            cockpit_for_tile(1400.0, &app, "t-all").unwrap(),
            cockpit_with(1400.0, &app, None)
        );
    }

    #[test]
    fn a_panel_command_refuses_a_hidden_tile() {
        let (_dir, _rt, app) = test_app();
        tile_in(&app, "t-services", "services", "all", true);
        tile_in(&app, "t-hosts", "hosts", "all", true);
        assert_eq!(
            scope_to_tile(&app, "services", Some("t-services"), || json!({"rows": []})),
            Err(tile_scope::TILE_HIDDEN.to_owned())
        );
        assert_eq!(
            tile_from_store(&app, "t-hosts", "hosts").unwrap_err(),
            tile_scope::TILE_HIDDEN
        );
        assert_eq!(
            scope_to_tile(&app, "services", Some("nope"), || json!({})),
            Err(tile_scope::TILE_GONE.to_owned())
        );
        assert_eq!(
            scope_to_tile(&app, "services", None, || json!({"rows": [1]})),
            Ok(json!({"rows": [1]}))
        );
    }

    /// A refused tile builds nothing (#641). Every panel command passes its
    /// `X_unscoped(&state)` as the builder, and that function is what prints the
    /// panel's `FIRST_*_REQUEST` line, so a builder that never runs is a notice
    /// that never fires for a tile the command refuses.
    #[test]
    fn a_refused_tile_never_builds_its_payload() {
        let (_dir, _rt, app) = test_app();
        tile_in(&app, "t-hidden", "services", "all", true);
        tile_in(&app, "t-hosts", "hosts", "all", false);
        tile_in(&app, "t-services", "services", "all", false);
        let built = std::cell::Cell::new(0);
        let build = || {
            built.set(built.get() + 1);
            json!({"rows": []})
        };
        for (id, refusal) in [
            ("nope", tile_scope::TILE_GONE),
            ("t-hidden", tile_scope::TILE_HIDDEN),
            // Foreign: a Machines tile asked for as Services.
            ("t-hosts", tile_scope::TILE_WRONG_SOURCE),
        ] {
            assert_eq!(
                scope_to_tile(&app, "services", Some(id), build),
                Err(refusal.to_owned()),
                "{id}"
            );
            assert_eq!(built.get(), 0, "{id} was refused, so nothing was built");
        }
        // Controls: a kept tile, and no tile at all, do build.
        assert!(scope_to_tile(&app, "services", Some("t-services"), build).is_ok());
        assert_eq!(built.get(), 1, "a kept tile builds once");
        assert!(scope_to_tile(&app, "services", None, build).is_ok());
        assert_eq!(built.get(), 2, "no tile builds once");
    }

    /// Every panel command asks `find_tile` for the source its tile must show,
    /// and nothing but that call's literal says which (#645). Tauri's `State`
    /// cannot be built outside a running app, so the commands themselves cannot
    /// be called here; this reads each one's body from this file and pins the
    /// literal, that the command hands on its own `tile`, and that it builds
    /// with its own `*_unscoped` builder (`cockpit` with its own `Some(id)` arm).
    /// A command that names a neighbour's source, drops its tile or borrows a
    /// neighbour's builder, which the frontend's double and `scope_to_tile`'s
    /// own tests would all accept, fails here. So does a twelfth command that
    /// scopes a tile without a row in the table.
    #[test]
    fn each_panel_command_scopes_its_tile_to_its_own_source() {
        // Command, the function whose body makes the call, and the call's text.
        let table: [(&str, &str, &str); 11] = [
            ("cockpit", "cockpit_for_tile", "tile_from_store(app, id, \""),
            ("repos", "repos", "scope_to_tile(&state, \""),
            ("runners", "runners", "scope_to_tile(&state, \""),
            ("containers", "containers", "scope_to_tile(&state, \""),
            ("services", "services", "scope_to_tile(&state, \""),
            ("crons", "crons", "scope_to_tile(&state, \""),
            ("usage", "usage", "scope_to_tile(&state, \""),
            ("ai_usage", "ai_usage", "scope_to_tile(&state, \""),
            ("azure_cost", "azure_cost", "scope_to_tile(&state, \""),
            (
                "actions_billing",
                "actions_billing_read",
                "scope_to_tile(state, \"",
            ),
            ("openclaw", "openclaw", "scope_to_tile(&state, \""),
        ];
        let expected = [
            ("cockpit", "hosts"),
            ("repos", "ghWorkflows"),
            ("runners", "ghRunners"),
            ("containers", "containers"),
            ("services", "services"),
            ("crons", "sentryCrons"),
            ("usage", "usage"),
            ("ai_usage", "aiUsage"),
            ("azure_cost", "azureCost"),
            ("actions_billing", "actionsBilling"),
            ("openclaw", "openclawAgents"),
        ];
        // Only the code above this module: its own table must not be read back.
        let whole = include_str!("main.rs").replace("\r\n", "\n");
        let source = whole.split("#[cfg(test)]\nmod tests {").next().unwrap();
        fn body_of<'a>(source: &'a str, function: &str) -> &'a str {
            let start = source
                .find(&format!("\nfn {function}("))
                .unwrap_or_else(|| panic!("no `fn {function}`"));
            let body = &source[start..];
            &body[..body.find("\n}\n").expect("function ends")]
        }
        for ((command, function, call), (named, want)) in table.iter().zip(expected) {
            assert_eq!(*command, named, "table rows line up");
            let body = body_of(source, function);
            let at = body
                .find(call)
                .unwrap_or_else(|| panic!("`{function}` makes no `{call}…` call"));
            let literal = &body[at + call.len()..];
            let got = &literal[..literal.find('"').expect("literal ends")];
            assert_eq!(got, want, "the {command} command scopes its tile to {got}");
            if *command == "cockpit" {
                continue;
            }
            assert!(
                literal[got.len()..].starts_with("\", tile.as_deref(),")
                    || literal[got.len()..].starts_with("\", tile,"),
                "the {command} command hands its own tile to `scope_to_tile`"
            );
            // `actions_billing_read` is the command's body (it adds the Full
            // view's trend), so its builder is the command's `_unscoped`.
            let builder = format!("{}_unscoped(", function.trim_end_matches("_read"));
            assert!(
                body.contains(&builder),
                "the {command} command builds with `{builder}`"
            );
        }
        // `actions_billing`'s row reads `actions_billing_read`, so the command's
        // own hand-off is pinned here: a `None` or any other value drops the
        // tile and every Full view loses its trend (#782).
        assert!(
            body_of(source, "actions_billing")
                .contains("actions_billing_read(&state, tile.as_deref())"),
            "the actions_billing command hands its own tile to `actions_billing_read`"
        );
        // `cockpit` reaches `cockpit_for_tile`, the row above, only with its own tile.
        let cockpit = body_of(source, "cockpit");
        assert!(
            cockpit.contains("match tile.as_deref() {")
                && cockpit.contains("Some(id) => cockpit_for_tile("),
            "the cockpit command scopes a Machines tile with its own tile"
        );
        // The eleven are all of them. Every function that calls into the scoping
        // is a row above, `cockpit`, or the scoping itself, whatever it calls its
        // tile: a twelfth command that scopes one is a new row here.
        let mut callers = std::collections::BTreeSet::new();
        let mut current = "";
        for line in source.lines() {
            let decl = line.trim_start();
            let decl = decl.strip_prefix("pub(crate) ").unwrap_or(decl);
            let decl = decl.strip_prefix("pub ").unwrap_or(decl);
            let decl = decl.strip_prefix("async ").unwrap_or(decl);
            if let Some(rest) = decl.strip_prefix("fn ") {
                current = &rest[..rest.find(['(', '<']).expect("fn name ends")];
            } else if ["scope_to_tile(", "tile_from_store(", "cockpit_for_tile("]
                .iter()
                .any(|call| line.contains(call))
            {
                callers.insert(current);
            }
        }
        let mut want: std::collections::BTreeSet<&str> =
            table.iter().map(|(_, function, _)| *function).collect();
        want.extend(["cockpit", "scope_to_tile"]);
        assert_eq!(callers, want, "only the table's commands scope a tile");
        // And the other way in, which the callers check cannot see: a command
        // that takes `tile: Option<String>`, the argument the frontend's `{tile}`
        // binds to, and never scopes it. This counts that one spelling only.
        assert_eq!(
            source.matches("tile: Option<String>").count(),
            table.len(),
            "every command taking `tile: Option<String>` is in the table"
        );
    }

    /// One poll of a scoped Machines tile builds the cards once, although it
    /// lays them out twice (#641). The build is what [`cockpit_cards`] counts.
    #[test]
    fn a_scoped_machines_tile_builds_the_cards_once_per_poll() {
        let (_dir, _rt, app) = app_with_remotes(2);
        tile_in(&app, "t-local", "hosts", "local", false);
        tile_in(&app, "t-all", "hosts", "all", false);
        for id in ["t-local", "t-all"] {
            let before = CARD_BUILDS.with(std::cell::Cell::get);
            let scoped = cockpit_for_tile(1400.0, &app, id).unwrap();
            assert_eq!(
                CARD_BUILDS.with(std::cell::Cell::get) - before,
                1,
                "{id}: one build"
            );
            if id == "t-local" {
                assert_eq!(card_ids(&scoped), ["local"], "control: the scope applied");
            }
        }
    }

    #[test]
    fn a_machines_tile_scoped_to_attention_keeps_the_cards_it_shows() {
        let (_dir, _rt, app) = app_with_remotes(1);
        let remote = Uuid::from_u128(1).to_string();
        tile_in(&app, "t-attention", "hosts", "attention", false);
        let tile = tile_from_store(&app, "t-attention", "hosts").unwrap();
        let keeps_remote = |app: &App| {
            let payload = cockpit_with(1400.0, app, None);
            kept_hosts(&tile, &payload)
                .expect("attention filters")
                .contains(&remote)
        };
        assert!(!keeps_remote(&app), "within the default limits");
        // Nothing needs attention, so the Machines tile says so itself:
        // `scope_payload` skips hosts, and this function stamps the sentence.
        let none = cockpit_for_tile(1400.0, &app, "t-attention").unwrap();
        assert_eq!(
            none["tileEmpty"], "No attention items in available readings.",
            "a scope that keeps no card carries the tile's sentence"
        );
        // The stored RAM limit now sits under the host's reading.
        machine_alerts::save(
            &mut app.store.lock().unwrap(),
            None,
            Some(&json!({"cpuWarning":50,"cpuCritical":60,"ramWarning":1,"ramCritical":2})),
        )
        .unwrap();
        assert!(keeps_remote(&app), "over the stored limit");
        let scoped = cockpit_for_tile(1400.0, &app, "t-attention").unwrap();
        assert!(card_ids(&scoped).contains(&remote));
        assert!(
            scoped.get("tileEmpty").is_none(),
            "a scope that keeps a card adds no sentence: {scoped}"
        );
        let keep = kept_hosts(&tile, &cockpit_with(1400.0, &app, None)).unwrap();
        assert_eq!(
            card_ids(&scoped).into_iter().collect::<BTreeSet<_>>(),
            keep,
            "the scoped payload holds exactly the kept cards"
        );
    }

    /// A Machines tile pinned to a host that is gone keeps no card and says why
    /// in the tile's own words (#656).
    #[test]
    fn a_machines_tile_pinned_to_a_gone_host_says_so() {
        let (_dir, _rt, app) = app_with_remotes(1);
        tile_in(&app, "t-gone", "hosts", "item:no-such-host", false);
        let scoped = cockpit_for_tile(1400.0, &app, "t-gone").unwrap();
        assert!(card_ids(&scoped).is_empty());
        assert_eq!(
            scoped["tileEmpty"],
            "This resource has no current reading. Review its source or choose another scope."
        );
    }

    #[test]
    fn dashboard_view_never_scopes() {
        let (_dir, _rt, app) = app_with_remotes(1);
        tile_in(&app, "t-local", "hosts", "local", false);
        let view = dashboard_view_in(1400.0, &app);
        let hosts = view["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "hosts")
            .unwrap();
        let rows = hosts["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "this machine and the remote");
    }

    /// The overview carries the window-size readout only while Preferences
    /// asks for it: the page has nothing else to go on once Settings closes.
    #[test]
    fn dashboard_view_carries_the_window_size_readout_only_when_asked() {
        let (_dir, _rt, app) = app_with_remotes(0);
        assert!(dashboard_view_in(1400.0, &app)["windowSize"].is_null());
        app.store
            .lock()
            .expect("store poisoned")
            .settings_mut()
            .show_window_size = true;
        assert_eq!(
            dashboard_view_in(1400.0, &app)["windowSize"],
            json!({ "label": "Window size" })
        );
    }

    /// A tile's row gap is the tile's own, carried on `dashboard_view`, so a
    /// tile's Full view has it before any `cockpit` response (#646, #647). Zero
    /// travels as a value: the frontend only paints a finite key. Two tiles of
    /// one source carry two gaps, and the gap between cards stays the constant.
    #[test]
    fn dashboard_view_carries_each_tiles_own_row_gap() {
        let (_dir, _rt, app) = app_with_remotes(0);
        let flush = dashboard_view_in(1400.0, &app);
        assert_eq!(flush["spacing"], SPACING);
        for tile in flush["tiles"].as_array().unwrap() {
            assert_eq!(tile["rowGapPx"], 0, "{}", tile["id"]);
        }
        let mut layout = dashboard::default_layout();
        layout.tiles[0].row_gap_px = 10;
        layout.tiles[1].row_gap_px = 4;
        app.store.lock().unwrap().save_dashboard(layout).unwrap();
        let widened = dashboard_view_in(1400.0, &app);
        let gap = |i: usize| widened["tiles"][i]["rowGapPx"].clone();
        assert_eq!((gap(0), gap(1), gap(2)), (json!(10), json!(4), json!(0)));
    }

    /// Two Machines tiles with different CPU core rows and overflow modes lay
    /// their Full views out differently, and the read that names no tile takes
    /// the defaults: nothing reads a global (#647).
    #[test]
    fn each_machines_tile_lays_its_full_view_out_by_its_own_settings() {
        let (_dir, _rt, app) = app_with_remotes(1);
        tile_in(&app, "t-tall", "hosts", "all", false);
        tile_in(&app, "t-tabs", "hosts", "all", false);
        let mut layout = app.store.lock().unwrap().dashboard().cloned().unwrap();
        for tile in &mut layout.tiles {
            match tile.id.as_str() {
                "t-tall" => tile.core_row_span = 4,
                "t-tabs" => tile.host_overflow = HostOverflowMode::Tabs,
                _ => {}
            }
        }
        app.store.lock().unwrap().save_dashboard(layout).unwrap();
        // 1000pt: two hosts stack, so tabs have something to collapse.
        let tall = cockpit_for_tile(1000.0, &app, "t-tall").unwrap();
        let tabs = cockpit_for_tile(1000.0, &app, "t-tabs").unwrap();
        let plain = cockpit_with(1000.0, &app, None);
        assert!(tall["hostTabs"].is_null() && plain["hostTabs"].is_null());
        assert!(
            !tabs["hostTabs"].is_null(),
            "the tabs tile collapses its cards"
        );
        let block = |v: &Value| v["hosts"][0]["coreBlockHeight"].clone();
        assert_eq!(block(&plain), json!(220.0), "the default is two rows");
        assert_eq!(block(&tall), json!(440.0), "four rows of the core unit");
        assert_eq!(block(&tabs), block(&plain));
    }

    /// A panel's Full view fills the window, so the columns it affords come from
    /// `panel_columns` over the window's width and ride the payload as data:
    /// narrow is one column, wide is the panel's maximum.
    #[test]
    fn the_cockpit_payload_carries_each_panels_columns_for_the_window() {
        let (_dir, _rt, app) = app_with_remotes(0);
        let narrow = cockpit_with(400.0, &app, None);
        let wide = cockpit_with(3000.0, &app, None);
        for kind in viewmodel::cockpit::PanelKind::ALL {
            assert_eq!(narrow["panelColumns"][kind.id()], json!(1), "{kind:?}");
            assert_eq!(
                wide["panelColumns"][kind.id()],
                json!(viewmodel::cockpit::PANEL_MAX_COLUMNS),
                "{kind:?}"
            );
        }
        // The Repos Full view's cards: how many share a row and which columns
        // they keep, from the same width (`repo_cards`).
        assert_eq!(narrow["repoCards"]["columns"], json!(1));
        assert_eq!(
            wide["repoCards"]["columns"],
            json!(viewmodel::cockpit::REPO_CARD_MAX_COLUMNS)
        );
        assert_eq!(
            wide["repoCards"]["fields"],
            json!(viewmodel::cockpit::REPO_CARD_FIELDS)
        );
    }
    /// The overview carries the waiting update's version, and only while an
    /// update is offered (#866): checking, up to date, installing and applied
    /// all read null, and the gear's words are Rust's.
    #[test]
    fn the_overview_marks_the_gear_only_while_an_update_is_offered() {
        let (_dir, _rt, app) = app_with_remotes(0);
        let set = |f: &dyn Fn(&mut UpdateState)| f(&mut app.update.lock().unwrap());
        let mark = || dashboard_view_in(1400.0, &app)["updateAvailable"].clone();
        assert_eq!(mark(), Value::Null, "a fresh state is still checking");
        set(&|u| u.found("2026.8.114".to_string(), None));
        assert_eq!(mark(), json!("2026.8.114"));
        let view = dashboard_view_in(1400.0, &app);
        assert_eq!(
            view["labels"]["settingsUpdate"],
            update::WAITING_SETTINGS_LABEL
        );
        set(&|u| u.installing());
        assert_eq!(mark(), Value::Null, "installing");
        set(&|u| u.installed());
        assert_eq!(mark(), Value::Null, "applied");
        set(&|u| u.up_to_date());
        assert_eq!(mark(), Value::Null, "up to date");
    }

    /// Every sentence the page shows when one of its two reads fails is Rust's:
    /// the overview's own failure rides the `cockpit` payload (a failed
    /// `dashboard_view` has no words of its own), and the `cockpit` failure
    /// rides the dashboard's labels (#646).
    #[test]
    fn each_read_carries_the_sentence_for_the_others_failure() {
        let (_dir, _rt, app) = app_with_remotes(0);
        let cockpit = cockpit_with(1400.0, &app, None);
        assert_eq!(
            cockpit["overviewLoadFailed"],
            dashboard::OVERVIEW_LOAD_FAILED
        );
        let view = dashboard_view_in(1400.0, &app);
        assert_eq!(
            view["labels"]["cockpitFailed"],
            dashboard::COCKPIT_LOAD_FAILED
        );
        assert_eq!(
            view["labels"]["tileReadFailed"],
            dashboard::TILE_READ_FAILED
        );
        assert_eq!(view["labels"]["settings"], settings::OPEN_LABEL);
        for words in [
            dashboard::OVERVIEW_LOAD_FAILED,
            dashboard::COCKPIT_LOAD_FAILED,
            dashboard::TILE_READ_FAILED,
        ] {
            assert!(
                !words.to_lowercase().contains("below"),
                "{words:?} points at a view that is going away"
            );
        }
    }

    /// The fixture's CPU reading as a card renders it. Derived from the
    /// parsed fixture rather than written out as `"34%"`, so editing
    /// `snapshot.json` can't leave a literal behind that has to be chased
    /// across this file.
    fn fixture_cpu_value() -> String {
        format!("{}%", fixture().cpu.total_usage.round() as i64)
    }

    // MARK: cadences

    /// Which clock each data source runs on, pinned against the original service
    /// that owns it.
    ///
    /// Every source except the 1s host poll and the event-driven OpenClaw
    /// session polls on a [`PanelInterval`] the operator owns (#615 retired the
    /// shared Refresh Interval that used to govern the two GitHub panels, the
    /// Services pass and the Claude rollups together), each with its own floor
    /// and reason. Wiring a loop to the wrong one would be a real bug that no
    /// other test would catch. A 4h Azure export polled every 30s is 480
    /// pointless blob listings an hour; a 1s host poll slowed to 300s is a dead
    /// chart axis, since one history sample is one fixed time slice.
    ///
    /// The constants below remain what an unconfigured store polls on: this
    /// test pins the constants, and
    /// `each_panels_default_cadence_is_the_constant_this_crate_declares` pins
    /// that the store still hands them back.
    ///
    /// | source | cadence | the original |
    /// |---|---|---|
    /// | Hosts (local + remote) | 1s | `RemoteHostMetricsService` |
    /// | Containers | 10s default | `LocalContainerService` |
    /// | Repos + Runners | 60s default (`PanelInterval::GitHub`) | app entry point |
    /// | Services | 60s default (`PanelInterval::Services`) | app entry point |
    /// | Claude rollups | 60s default (`PanelInterval::ClaudeRollups`) | app entry point |
    /// | Neon + Sentry | 1h default | `NeonUsageService` |
    /// | Sentry crons | 1h default | no counterpart — `crons_loop` |
    /// | Azure Cost | 4h default | `AzureCostService` |
    /// | OpenClaw | none — event-driven | `OpenClawService` |
    ///
    /// The three 60s rows are not constants of this file: they are the retired
    /// shared interval's default, and are pinned in the store beside their
    /// floors. What is pinned here for them is that no *fixed* cadence is
    /// confusable with that default, below.
    ///
    /// The crons row shared `PROVIDER_POLL_INTERVAL_SECS` with the Sentry read
    /// inside `usage_loop` rather than declaring a second hour of its own — same
    /// API, same rhythm, and two constants would have been free to drift. #300
    /// gave it a setting of its own whose default is still that hour, so they
    /// part only on an explicit edit. The consequence to accept either way is
    /// that a newly-red monitor can be invisible for up to an hour — this is a
    /// *persistence* watch, not a real-time alarm, and the daily Slack digest
    /// remains the prompt signal.
    #[test]
    fn every_data_source_polls_on_its_original_services_cadence() {
        let cadences: [(&str, u64, u64); 4] = [
            ("hosts", POLL_INTERVAL.as_secs(), 1),
            ("containers", containers::POLL_INTERVAL_SECS, 10),
            ("neon + sentry", usage::PROVIDER_POLL_INTERVAL_SECS, 60 * 60),
            (
                "azure cost",
                azurecost::POLL_INTERVAL.as_secs(),
                4 * 60 * 60,
            ),
        ];
        for (source, cadence, expected) in cadences {
            assert_eq!(
                cadence, expected,
                "{source} drifted from its documented cadence"
            );
        }

        // The three per-source cadences the retired shared interval became
        // (#615), all defaulting to its 60s. Pinned because a changed default
        // silently changes what an unconfigured store polls on, and the values
        // the old control offered must stay legal for each.
        assert_eq!(store::settings::DEFAULT_REFRESH_INTERVAL_SECS, 60);
        for panel in [
            PanelInterval::GitHub,
            PanelInterval::Services,
            PanelInterval::ClaudeRollups,
        ] {
            assert_eq!(panel.spec().default_secs, 60, "{panel:?}");
        }

        // No fixed cadence may coincide with those defaults: that is what would
        // let a loop be wired to the wrong clock and still look correct out of
        // the box.
        for (source, cadence, _) in cadences {
            assert_ne!(
                cadence,
                u64::from(store::settings::DEFAULT_REFRESH_INTERVAL_SECS),
                "{source}'s fixed cadence must not be confusable with the default GitHub, Services or rollup cadence"
            );
        }
    }

    /// An unconfigured store still polls on the constants above.
    ///
    /// `crates/store` states each default as a literal beside its floor and
    /// tests it there, but it cannot import these constants — it is the
    /// dependency, not the dependent. This is the only place the two halves can
    /// be compared, so it is the only thing that would notice
    /// `containers::POLL_INTERVAL_SECS` moving to 15 while the store kept
    /// handing every loop the old 10.
    #[test]
    fn each_panels_default_cadence_is_the_constant_this_crate_declares() {
        let (_dir, store) = scratch_store();
        let store = Mutex::new(store);
        let defaults: [(&str, PanelInterval, u64); 5] = [
            (
                "containers",
                PanelInterval::Containers,
                containers::POLL_INTERVAL_SECS,
            ),
            (
                "neon + sentry",
                PanelInterval::UsageProviders,
                usage::PROVIDER_POLL_INTERVAL_SECS,
            ),
            (
                "azure cost",
                PanelInterval::AzureCost,
                azurecost::POLL_INTERVAL.as_secs(),
            ),
            // Crons has no constant of its own: it shared the Sentry read's
            // hour before it had a setting, and its default still is that hour.
            (
                "sentry crons",
                PanelInterval::Crons,
                usage::PROVIDER_POLL_INTERVAL_SECS,
            ),
            (
                "plan usage",
                PanelInterval::PlanUsage,
                plan_usage::RECOMMENDED_POLL_INTERVAL_SECS,
            ),
        ];
        for (panel, kind, constant) in defaults {
            assert_eq!(
                panel_interval(&store, kind),
                std::time::Duration::from_secs(constant),
                "{panel}: an unconfigured store must poll on this crate's constant"
            );
        }
    }

    /// The whole of #301: the cadence is read from the store on the pass that
    /// is about to sleep, so an edit applies on the next tick.
    ///
    /// Asserting only the first read would pass against the bug this fixes — a
    /// `tokio::time::interval` built once at spawn returns the right number
    /// too, and then goes on returning it for up to four hours after the
    /// operator changed it. So every panel is read, changed, and read again.
    #[test]
    fn a_changed_panel_interval_is_picked_up_on_the_next_pass() {
        let (_dir, store) = scratch_store();
        let store = Mutex::new(store);

        for panel in PanelInterval::ALL {
            let before = panel_interval(&store, panel);
            // Default plus floor: above the floor and above the default, for
            // every panel, by construction — so neither a clamp nor a loop that
            // ignored the store could produce this number by accident. (Twice
            // the floor is not enough: on Containers that is exactly the 10s
            // default, and the assertion below would hold against the bug.)
            let spec = panel.spec();
            let asked = spec.default_secs + spec.floor_secs;
            assert_ne!(
                before,
                std::time::Duration::from_secs(u64::from(asked)),
                "{panel:?}: the new cadence must differ from the old one for this to prove anything"
            );

            let outcome = store
                .lock()
                .expect("store poisoned")
                .settings_mut()
                .set_panel_interval_secs(panel, asked);
            assert_eq!(outcome, ClampOutcome::Applied(asked), "{panel:?}");

            assert_eq!(
                panel_interval(&store, panel),
                std::time::Duration::from_secs(u64::from(asked)),
                "{panel:?}: read from the store each pass, never captured at spawn"
            );
        }
    }

    /// The floor is enforced where the loop reads it, not only where Settings
    /// writes it.
    ///
    /// `panel_intervals` is a plain map in `store.json`, so a hand-edited `1`
    /// reaches the loop without going through the setter at all — and on the
    /// Azure row a bypassed floor is a spend decision, not a tidiness one. This
    /// pins that what the loop sleeps on has been through the clamp.
    #[test]
    fn a_hand_edited_sub_floor_cadence_is_floored_where_the_loop_reads_it() {
        let (_dir, store) = scratch_store();
        let store = Mutex::new(store);

        for panel in PanelInterval::ALL {
            store
                .lock()
                .expect("store poisoned")
                .settings_mut()
                .panel_intervals
                .insert(panel.spec().key.to_owned(), 1);
            assert_eq!(
                panel_interval(&store, panel),
                std::time::Duration::from_secs(u64::from(panel.spec().floor_secs)),
                "{panel:?}: a below-floor store value must not reach the loop"
            );
        }
    }

    // MARK: view_for

    #[test]
    fn live_when_a_snapshot_exists_and_the_last_poll_succeeded() {
        let s = state_with(Some(fixture()), None, Some(Instant::now()));
        let vm = view_for(&s);
        assert_eq!(vm["connection"]["state"], "live");
        assert_eq!(
            vm["connection"]["color"],
            viewmodel::color::hex(viewmodel::color::GREEN)
        );
        assert!(vm["connection"]["message"].is_null());
        assert_eq!(vm["cpuValue"], fixture_cpu_value());
    }

    /// CRITICAL 1's exact regression case: a snapshot exists, but the most
    /// recent poll failed. The old `(Some(snap), _) => host_card(...,
    /// &Connection::Live)` wildcard landed here too and reported "live"
    /// forever. Reintroducing that wildcard must fail this test — see the
    /// task report for the round where that was confirmed by hand.
    ///
    /// A host we can no longer reach now renders **blank**, not as its last
    /// snapshot behind a badge — the same defect one step further.
    ///
    /// This asserted the opposite until ubu-01 went down during the
    /// 2026-08-06 GitHub outage and the card sat there showing four-minute-old
    /// numbers as if they were now. Every figure on a host card is a
    /// present-tense claim, and at a glance the numbers are what you read while
    /// the badge is what you do not — so the whole card goes, which is the
    /// em-dash rule applied at card scale rather than per figure.
    #[test]
    fn an_unreachable_host_blanks_its_card_and_dates_the_outage() {
        let s = state_with(
            Some(fixture()),
            Some("Couldn't reach the agent. Check the host is up and the agent is running."),
            Some(Instant::now()),
        );
        let vm = view_for(&s);
        assert_eq!(vm["connection"]["state"], "unreachable");
        assert_eq!(
            vm["connection"]["color"],
            viewmodel::color::hex(viewmodel::color::RED)
        );

        // Not one figure survives: the card is an error, not a reading.
        let live = view_for(&state_with(Some(fixture()), None, Some(Instant::now())));
        assert!(!live["cpuValue"].is_null(), "the live card has figures");
        for field in ["cpuValue", "cores", "volumes", "memValue"] {
            assert!(
                vm[field].is_null(),
                "{field} is a present-tense claim about a host that is not answering"
            );
        }

        let msg = vm["error"]["message"].as_str().expect("error message");
        assert!(msg.contains("Couldn't reach the agent"), "{msg:?}");
        assert!(
            msg.contains("last update") && msg.contains("ago"),
            "when it went quiet is the one fact still true: {msg:?}"
        );
        assert_eq!(vm["error"]["hostName"], "test-host");
    }

    /// …and the loss is only on screen. `latest` and `histories` stay in state,
    /// so the sparklines come back intact with the host rather than restarting
    /// from an empty buffer.
    #[test]
    fn blanking_the_card_does_not_discard_the_state_behind_it() {
        let s = state_with(
            Some(fixture()),
            Some("Couldn't reach the agent."),
            Some(Instant::now()),
        );
        assert!(
            s.latest.is_some(),
            "the snapshot is retained, just not shown"
        );

        let recovered = state_with(Some(fixture()), None, Some(Instant::now()));
        let vm = view_for(&recovered);
        assert!(
            !vm["cpuValue"].is_null(),
            "and returns the moment it answers"
        );
    }

    #[test]
    fn failed_when_never_connected_and_the_last_attempt_failed() {
        let s = state_with(None, Some("Couldn't reach the agent."), None);
        let vm = view_for(&s);
        assert_eq!(vm["connection"]["state"], "failed");
        assert_eq!(
            vm["connection"]["color"],
            viewmodel::color::hex(viewmodel::color::RED)
        );
        assert_eq!(vm["error"]["message"], "Couldn't reach the agent.");
        assert_eq!(vm["error"]["hostName"], "test-host");
        assert!(
            vm.get("cpuValue").is_none(),
            "a host that never connected must never carry data fields"
        );
    }

    #[test]
    fn connecting_when_never_connected_and_still_waiting() {
        let s = state_with(None, None, None);
        let vm = view_for(&s);
        assert_eq!(vm["connection"]["state"], "connecting");
        assert_eq!(
            vm["connection"]["color"],
            viewmodel::color::hex(viewmodel::color::AMBER)
        );
        assert_eq!(vm["error"]["message"], "waiting for first sample…");
        assert!(vm.get("cpuValue").is_none());
    }

    /// Every card carries its host's store id. The frontend keys its DOM
    /// nodes on this, and the display name cannot stand in for it: names are
    /// user-editable and nothing stops two hosts sharing one.
    #[test]
    fn every_card_carries_its_host_id_whatever_its_connection_state() {
        for state in [
            state_with(Some(fixture()), None, Some(Instant::now())),
            state_with(Some(fixture()), Some("down"), Some(Instant::now())),
            state_with(None, Some("down"), None),
            state_with(None, None, None),
        ] {
            assert_eq!(view_for(&state)["id"], "id-test-host");
        }
    }

    // MARK: sampler staleness (#182)

    /// The defect, exactly: every poll succeeds, so all four `(latest, error)`
    /// states say "live" — while the agent is serving whatever its dead sampler
    /// last produced, or `empty_snapshot()`'s zeros if it never produced one.
    /// A green dot over that is the cockpit lying at its most confident.
    #[test]
    fn a_stalled_sampler_is_stale_not_live_even_though_every_poll_succeeded() {
        let s = with_health(live_state(), Some(true), Some(300));
        let vm = view_for(&s);

        assert_eq!(vm["connection"]["state"], "stale");
        assert_eq!(
            vm["connection"]["color"],
            viewmodel::color::hex(viewmodel::color::RED)
        );
        let msg = vm["connection"]["message"].as_str().unwrap();
        assert!(msg.contains("sampler"), "got {msg:?}");

        // Dated by the AGENT's clock. This side's last successful request is a
        // second old — the number that would make five-minute-old data read as
        // current — so a badge saying anything but "5m" here is measuring the
        // wrong thing.
        assert!(msg.contains("5m ago"), "got {msg:?}");

        // Real data, kept: the numbers are whatever last arrived, identical to
        // what the live arm would have painted. Staleness changes the badge.
        let live = view_for(&live_state());
        assert_eq!(vm["cpuValue"], live["cpuValue"]);
        assert_eq!(vm["cores"], live["cores"]);
        assert_ne!(vm["connection"], live["connection"]);
    }

    /// Only `Some(true)` may redden a card. `Some(false)` is a healthy agent
    /// and `None` is "no health poll has landed yet" — and a cockpit that
    /// treated the second as a stall would paint every host red for the first
    /// ten seconds after launch.
    #[test]
    fn a_healthy_or_unheard_from_sampler_leaves_the_card_live() {
        for (stale, label) in [(Some(false), "healthy"), (None, "not yet heard from")] {
            let s = with_health(live_state(), stale, Some(1));
            assert_eq!(
                view_for(&s)["connection"]["state"],
                "live",
                "a {label} sampler must not redden a card"
            );
        }
        // …and the untouched state — no health poll at all — is the same case.
        assert_eq!(view_for(&live_state())["connection"]["state"], "live");
    }

    /// The critical negative from #182: `/v1/health` is a second request to a
    /// host whose data is arriving fine, and a probe nobody asked for must not
    /// be able to redden the card. Whole-payload equality rather than a badge
    /// check, because "changes nothing visible" is a claim about the entire
    /// view-model — a failure that quietly blanked a figure would pass a
    /// narrower assertion.
    #[test]
    fn a_failed_health_poll_changes_nothing_visible_while_snapshots_flow() {
        let mut s = live_state();
        let before = view_for(&s);

        for err in [
            AgentError::Unreachable("connection refused".into()),
            AgentError::AuthFailed,
            AgentError::HttpStatus(503),
            AgentError::DecodeFailed("expected value".into()),
        ] {
            record_health(&mut s, Err(err));
            assert_eq!(
                view_for(&s),
                before,
                "a failed health poll repainted a card whose snapshots are fine"
            );
        }

        // …and none of the snapshot loop's own state moved, so the *next*
        // failed snapshot poll is still the first of its streak rather than the
        // one that trips the debounce.
        assert!(s.error.is_none());
        assert_eq!(s.consecutive_failures, 0);
        assert!(s.latest.is_some());
    }

    /// Withheld is not reset. A health poll that fails is not evidence the
    /// sampler recovered, and putting the green dot back over frozen numbers on
    /// the strength of a request we could not make would reintroduce the defect
    /// on any flappy link.
    #[test]
    fn a_failed_health_poll_does_not_clear_a_known_stall() {
        let mut s = with_health(live_state(), Some(true), Some(300));
        assert_eq!(view_for(&s)["connection"]["state"], "stale");

        record_health(&mut s, Err(AgentError::Unreachable("blip".into())));
        assert_eq!(
            view_for(&s)["connection"]["state"],
            "stale",
            "a health poll we could not make said nothing about the sampler"
        );

        // Recovery arrives the one way it can: a health poll that lands and
        // says so.
        let s = with_health(s, Some(false), Some(1));
        assert_eq!(view_for(&s)["connection"]["state"], "live");
    }

    /// (#489) The version rides the same lifecycle as `sampler_stale`: unknown
    /// until a health read lands, kept through a failed one, and overwritten —
    /// `None` included — by the next that succeeds.
    #[test]
    fn the_hosts_version_follows_the_health_poll_and_survives_a_failed_one() {
        let mut s = live_state();
        assert_eq!(s.version, None, "nobody has told us yet");

        let health = |version: Option<&str>| wire::Health {
            status: "ok".into(),
            hostname: "ubu-01".into(),
            version: version.map(str::to_owned),
            sample_age_seconds: None,
            sampler_stale: None,
        };
        record_health(&mut s, Ok(health(Some("2026.10.13"))));
        assert_eq!(s.version.as_deref(), Some("2026.10.13"));

        record_health(&mut s, Err(AgentError::Unreachable("blip".into())));
        assert_eq!(
            s.version.as_deref(),
            Some("2026.10.13"),
            "a request we could not make is not evidence the host changed"
        );

        // An agent rolled back to a build that cannot name itself no longer has
        // the version we last heard.
        record_health(&mut s, Ok(health(None)));
        assert_eq!(s.version, None);
    }

    /// (#489) Each outcome of the lookup becomes its own view state; only a
    /// verified feed is a verdict, nothing published is neutral, and every other
    /// error carries `user_message()` and nothing the transport said.
    #[test]
    fn an_agent_release_lookup_maps_to_one_state_per_outcome() {
        use viewmodel::agent_release::Latest;
        assert_eq!(
            agent_release_outcome(Ok(agentrelease::Latest {
                version: "2026.11.2".into()
            })),
            Latest::Published("2026.11.2".into())
        );
        assert_eq!(
            agent_release_outcome(Err(agentrelease::Error::NotPublished)),
            Latest::NonePublished
        );
        for err in [
            agentrelease::Error::Unreachable,
            agentrelease::Error::Status(503),
            agentrelease::Error::Unsigned,
            agentrelease::Error::SignatureRejected,
            agentrelease::Error::Malformed,
            agentrelease::Error::TrustSet,
        ] {
            assert_eq!(
                agent_release_outcome(Err(err.clone())),
                Latest::Failed(err.user_message()),
                "{err:?}"
            );
        }
    }

    /// (#489) The cadence is a fixed hour — not an operator setting — and sits
    /// well above the 10s health poll it is not a part of.
    #[test]
    fn the_agent_release_check_is_hourly() {
        assert_eq!(AGENT_RELEASE_CHECK_INTERVAL.as_secs(), 3600);
    }

    /// When the link itself is down, the transport failure is the more
    /// proximate cause *and* the fresher fact — `sampler_stale` is by then up
    /// to a health cadence old. Naming the sampler would send an operator to
    /// restart a daemon they cannot reach.
    #[test]
    fn a_poll_failure_names_the_link_even_when_the_sampler_was_last_seen_stalled() {
        let s = with_health(
            state_with(
                Some(fixture()),
                Some("Couldn't reach the agent. Check the host is up and the agent is running."),
                Some(Instant::now()),
            ),
            Some(true),
            Some(300),
        );
        let vm = view_for(&s);
        assert_eq!(vm["connection"]["state"], "unreachable");
        // The blanked card carries the reason in `error`, not in the badge.
        let msg = vm["error"]["message"].as_str().unwrap().to_string();
        assert!(msg.contains("Couldn't reach the agent"), "got {msg:?}");
        assert!(!msg.contains("sampler"), "got {msg:?}");
    }

    /// A host with no snapshot has nothing to freeze, so a stalled sampler must
    /// not conjure a card for it: "connecting" and "failed" are still the whole
    /// truth, and inventing a data card here would be the zeros-behind-a-badge
    /// version of the same bug.
    #[test]
    fn a_stalled_sampler_never_fabricates_a_card_for_a_host_with_no_snapshot() {
        let connecting = with_health(state_with(None, None, None), Some(true), Some(300));
        assert_eq!(view_for(&connecting)["connection"]["state"], "connecting");
        assert!(view_for(&connecting).get("cpuValue").is_none());

        let failed = with_health(
            state_with(None, Some("Couldn't reach the agent."), None),
            Some(true),
            Some(300),
        );
        assert_eq!(view_for(&failed)["connection"]["state"], "failed");
        assert!(view_for(&failed).get("cpuValue").is_none());
    }

    /// An agent too old to report the flag (pre-#35) must decode and be
    /// believed about what it *did* say: nothing. It stays live, and if it is
    /// ever reported stalled without an age the badge says "unknown" rather
    /// than a fabricated `0s`.
    #[test]
    fn an_agent_that_reports_no_sampler_fields_is_not_treated_as_stalled() {
        let quiet = with_health(live_state(), None, None);
        assert_eq!(view_for(&quiet)["connection"]["state"], "live");

        let ageless = with_health(live_state(), Some(true), None);
        let msg = view_for(&ageless)["connection"]["message"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(msg.contains("last update unknown"), "got {msg:?}");
        assert!(!msg.contains("0s ago"), "got {msg:?}");
    }

    /// The health poll is a second cadence over the same hosts, and its whole
    /// justification is being cheap: at the snapshot cadence it would double
    /// the cockpit's tailnet traffic to learn a flag that moves on the order of
    /// minutes. It is also not any panel's cadence — this is a
    /// correctness probe, not a panel.
    #[test]
    fn the_health_poll_is_slower_than_the_snapshot_poll_and_is_not_the_users_interval() {
        assert!(
            HEALTH_POLL_INTERVAL > POLL_INTERVAL,
            "a health probe on the metrics cadence is a request per host per second"
        );
        assert_eq!(HEALTH_POLL_INTERVAL.as_secs(), 10);
        assert_ne!(
            HEALTH_POLL_INTERVAL.as_secs(),
            u64::from(store::settings::DEFAULT_REFRESH_INTERVAL_SECS)
        );
    }

    // MARK: record_poll

    #[test]
    fn a_successful_poll_records_the_snapshot_its_history_and_the_success_time() {
        let mut s = state_with(None, Some("Couldn't reach the agent."), None);
        let at = Instant::now();
        record_poll(&mut s, Ok(fixture()), at);
        assert!(s.latest.is_some());
        assert_eq!(s.last_success, Some(at));
        assert!(s.error.is_none(), "a success must clear the prior error");
        assert_eq!(s.histories.cpu.len(), 1);
        assert_eq!(view_for(&s)["connection"]["state"], "live");
    }

    /// Parity with `RemoteHostMetricsService.failureThreshold`: one missed
    /// poll is a blip, not an outage. A card that flipped red on the first
    /// failure would strobe on any flappy link, which is exactly why the
    /// original side debounces.
    #[test]
    fn one_failed_poll_does_not_flip_a_live_host() {
        let mut s = state_with(None, None, None);
        record_poll(&mut s, Ok(fixture()), Instant::now());

        record_poll(
            &mut s,
            Err(AgentError::Unreachable("connection refused".into())),
            Instant::now(),
        );
        assert_eq!(s.consecutive_failures, 1);
        assert!(s.error.is_none(), "one failure must not publish an error");
        assert_eq!(view_for(&s)["connection"]["state"], "live");

        record_poll(
            &mut s,
            Err(AgentError::Unreachable("connection refused".into())),
            Instant::now(),
        );
        assert_eq!(s.consecutive_failures, FAILURE_THRESHOLD);
        assert_eq!(view_for(&s)["connection"]["state"], "unreachable");
    }

    /// The debounce must not survive a success: a host that flaps
    /// fail/succeed/fail must never accumulate its way to "down" on two
    /// failures that were never consecutive.
    #[test]
    fn a_success_resets_the_failure_streak() {
        let mut s = state_with(None, None, None);
        record_poll(&mut s, Ok(fixture()), Instant::now());
        record_poll(
            &mut s,
            Err(AgentError::Unreachable("blip".into())),
            Instant::now(),
        );
        record_poll(&mut s, Ok(fixture()), Instant::now());
        assert_eq!(s.consecutive_failures, 0);

        record_poll(
            &mut s,
            Err(AgentError::Unreachable("blip".into())),
            Instant::now(),
        );
        assert!(
            s.error.is_none(),
            "two non-consecutive failures must not read as an outage"
        );
        assert_eq!(view_for(&s)["connection"]["state"], "live");
    }

    /// A never-connected host stays "connecting" through its first failure
    /// too — the debounce applies before the first sample, exactly as the
    /// original service starts in `.connecting` and only flips on the streak.
    #[test]
    fn a_never_connected_host_stays_connecting_through_one_failure() {
        let mut s = state_with(None, None, None);
        record_poll(
            &mut s,
            Err(AgentError::Unreachable("no route".into())),
            Instant::now(),
        );
        assert_eq!(view_for(&s)["connection"]["state"], "connecting");
        record_poll(
            &mut s,
            Err(AgentError::Unreachable("no route".into())),
            Instant::now(),
        );
        assert_eq!(view_for(&s)["connection"]["state"], "failed");
    }

    /// A host that goes down stays down: the poll loop keeps ticking and each
    /// failure runs the same `Err` arm. `last_success` must record when we
    /// last actually heard from the host, not when we last tried, so the
    /// stale badge's age keeps GROWING across a run of failures. One failure
    /// is not enough to prove that — an implementation that stamped
    /// `last_success` on every poll, or cleared it on failure, passes a
    /// single-failure test and breaks here.
    #[test]
    fn last_success_survives_a_run_of_consecutive_poll_failures() {
        let mut s = state_with(None, None, None);
        let first_success = Instant::now();
        record_poll(&mut s, Ok(fixture()), first_success);

        for i in 1..=5 {
            record_poll(
                &mut s,
                Err(AgentError::Unreachable("connection refused".into())),
                Instant::now(),
            );
            assert_eq!(
                s.last_success,
                Some(first_success),
                "failure {i} moved last_success off the last real sample"
            );
            assert!(
                s.latest.is_some(),
                "failure {i} discarded the retained snapshot"
            );
            assert_eq!(
                s.histories.cpu.len(),
                1,
                "failure {i} recorded a sample it never received"
            );
        }

        // …so the blanked card still dates the outage instead of falling back
        // to the "unknown" branch `view_for` reserves for a missing
        // `last_success`.
        let vm = view_for(&s);
        assert_eq!(vm["connection"]["state"], "unreachable");
        let msg = vm["error"]["message"].as_str().unwrap();
        assert!(msg.contains("ago"), "expected a relative age, got {msg:?}");
        assert!(
            !msg.contains("unknown"),
            "the age is known -- a run of failures must not erase it: {msg:?}"
        );
        // The snapshot is retained in state, so recovery is instant -- it is
        // simply not rendered while the host is unreachable.
        assert!(
            vm["cpuValue"].is_null(),
            "the card is blanked, not stale-badged"
        );
        assert!(s.latest.is_some(), "…and the reading behind it survives");
    }

    #[test]
    fn a_success_after_failures_clears_the_error_and_re_dates_the_host() {
        let mut s = state_with(None, None, None);
        let first_success = Instant::now();
        record_poll(&mut s, Ok(fixture()), first_success);
        record_poll(&mut s, Err(AgentError::AuthFailed), Instant::now());
        record_poll(&mut s, Err(AgentError::AuthFailed), Instant::now());
        assert_eq!(view_for(&s)["connection"]["state"], "unreachable");

        let recovered = Instant::now();
        record_poll(&mut s, Ok(fixture()), recovered);
        assert_eq!(s.last_success, Some(recovered));
        assert!(s.error.is_none());
        assert_eq!(view_for(&s)["connection"]["state"], "live");
    }

    /// A missing token is a locally-known configuration fact, not a flapping
    /// link, so it publishes on the first tick rather than waiting out the
    /// debounce.
    #[test]
    fn a_missing_token_reports_immediately_and_names_the_right_layer() {
        let mut s = state_with(None, None, None);
        record_token_unavailable(&mut s, MISSING_HOST_TOKEN_MESSAGE);
        let vm = view_for(&s);
        assert_eq!(vm["connection"]["state"], "failed");
        assert_eq!(
            vm["error"]["message"],
            "No agent token configured for this host. Add one in Settings."
        );
    }

    /// The card the bug produced: a credential store that would not answer used
    /// to render as a host nobody had configured, sending the operator to add a
    /// token that is already there. Same immediacy, different layer named.
    #[test]
    fn an_unreadable_token_reports_the_store_and_never_claims_the_host_is_unconfigured() {
        let mut s = state_with(None, None, None);
        record_token_unavailable(&mut s, HOST_TOKEN_UNREADABLE_MESSAGE);
        let vm = view_for(&s);
        assert_eq!(vm["connection"]["state"], "failed");
        let message = vm["error"]["message"].as_str().expect("a message");
        assert_eq!(message, HOST_TOKEN_UNREADABLE_MESSAGE);
        assert!(
            message.contains("credential store"),
            "the operator has to be told which layer to look at: {message:?}"
        );
        assert_ne!(message, MISSING_HOST_TOKEN_MESSAGE);
    }

    // MARK: the cockpit payload

    #[test]
    fn the_cockpit_payload_carries_one_card_per_host_in_order() {
        let hosts = vec![
            shared(named_state(
                "alpha",
                Some(fixture()),
                None,
                Some(Instant::now()),
            )),
            shared(named_state(
                "beta",
                Some(fixture()),
                None,
                Some(Instant::now()),
            )),
        ];
        let vm = stacked_view(None, &hosts, 2000.0);
        let cards = vm["hosts"].as_array().expect("hosts array");
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0]["hostName"], "alpha");
        assert_eq!(cards[1]["hostName"], "beta");
        assert_eq!(cards[0]["id"], "id-alpha");
    }

    /// Per-host failure isolation, at the level the frontend actually reads:
    /// one dead host must render its own error card while every other host
    /// keeps its live numbers. A shared error field (or one shared lock held
    /// across a poll) is what this would catch.
    #[test]
    fn one_dead_host_does_not_disturb_the_others() {
        let hosts = vec![
            shared(named_state(
                "alpha",
                Some(fixture()),
                None,
                Some(Instant::now()),
            )),
            shared(named_state(
                "beta",
                Some(fixture()),
                Some("Couldn't reach the agent."),
                Some(Instant::now()),
            )),
            shared(named_state(
                "gamma",
                None,
                Some("Agent returned HTTP 503."),
                None,
            )),
        ];
        let vm = stacked_view(None, &hosts, 3000.0);
        let cards = vm["hosts"].as_array().expect("hosts array");

        assert_eq!(cards[0]["connection"]["state"], "live");
        assert_eq!(cards[0]["cpuValue"], fixture_cpu_value());

        assert_eq!(cards[1]["connection"]["state"], "unreachable");
        assert!(
            cards[1]["cpuValue"].is_null(),
            "an unreachable host shows no figures at all -- see \
             `an_unreachable_host_blanks_its_card_and_dates_the_outage`"
        );
        assert_eq!(cards[1]["error"]["hostName"], "beta");

        assert_eq!(cards[2]["connection"]["state"], "failed");
        assert_eq!(cards[2]["error"]["message"], "Agent returned HTTP 503.");
        assert!(
            cards[2].get("cpuValue").is_none(),
            "a host that never connected must never borrow another host's data"
        );
    }

    /// The grid decision is Rust's, and it is the tested breakpoint math —
    /// not a CSS `auto-fit` restating the same rule with its own numbers.
    #[test]
    fn the_payload_decides_the_column_count_from_the_available_width() {
        let hosts: Vec<_> = ["a", "b", "c"]
            .iter()
            .map(|n| shared(named_state(n, Some(fixture()), None, Some(Instant::now()))))
            .collect();

        // 3 * 900 + 2 * 16 = 2732
        assert_eq!(stacked_view(None, &hosts, 2732.0)["hostColumns"], 3);
        assert_eq!(stacked_view(None, &hosts, 2731.0)["hostColumns"], 2);
        assert_eq!(stacked_view(None, &hosts, 1000.0)["hostColumns"], 1);
        // Unknown width stacks rather than assuming wide -- assuming wide is
        // what let a dead measurement masquerade as a deliberate layout.
        assert_eq!(stacked_view(None, &hosts, 0.0)["hostColumns"], 1);
    }

    // MARK: reserved volume slots

    /// N cards carrying only volume counts — enough of a card for
    /// [`volume_slots`], which reads nothing else.
    fn volume_cards(counts: &[usize]) -> Vec<Value> {
        counts
            .iter()
            .map(|n| json!({ "volumes": vec![json!({ "mount": "/" }); *n] }))
            .collect()
    }

    /// Hiding volumes re-derives the reservation from what is left: a card
    /// padded for mounts nobody can see would be dead space with no reason.
    #[test]
    fn hidden_volumes_leave_the_cards_and_the_reservation() {
        let cards = vec![
            json!({"id": "local", "volumes": [{"mount": "/"}, {"mount": "/a"}, {"mount": "/b"}]}),
            json!({"id": "other", "volumes": [{"mount": "/"}]}),
        ];
        let mut payload = stacked_payload(cards, 1, 2732.0);
        assert_eq!(payload["volumeSlots"], 3);

        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_in(dir.path(), false).unwrap();
        volumes::set_hidden(&mut store, volumes::LOCAL, "/a", true).unwrap();
        volumes::set_hidden(&mut store, volumes::LOCAL, "/b", true).unwrap();
        hide_volumes(&mut payload, &volumes::Hidden::from_store(&store));

        assert_eq!(payload["hosts"][0]["volumes"], json!([{"mount": "/"}]));
        assert_eq!(payload["volumeSlots"], 1);
    }

    /// End to end through the dashboard: a full volume the operator hid names
    /// nothing, colours nothing and raises no attention.
    #[test]
    fn a_hidden_full_volume_never_reaches_the_dashboard() {
        let mut snapshot: wire::Snapshot =
            serde_json::from_str(include_str!("../../../tests/fixtures/snapshot_mac.json"))
                .unwrap();
        let volume = |mount: &str, used_gb: f64| wire::Volume {
            mount: mount.into(),
            used_gb,
            total_gb: 100.0,
            fstype: None,
        };
        snapshot.volumes = vec![volume("/", 41.0), volume("/srv", 97.0)];
        let mut card = host_card(
            "studio",
            &snapshot,
            &HostHistories::new(),
            &Connection::Live,
        );
        card["id"] = json!(volumes::LOCAL);

        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_in(dir.path(), false).unwrap();
        let host_row = |store: &Store| {
            let mut payload = stacked_payload(vec![card.clone()], 0, 1200.0);
            apply_machine_preferences(
                &mut payload,
                &volumes::Hidden::from_store(store),
                &store.settings().machine_alerts,
            );
            payload["id"] = json!("hosts");
            let view = dashboard::view(&dashboard::default_layout(), &[payload]);
            let hosts = view["sources"]
                .as_array()
                .unwrap()
                .iter()
                .find(|source| source["id"] == "hosts")
                .unwrap()
                .clone();
            hosts["rows"][0].clone()
        };

        let shown = host_row(&store);
        assert_eq!(shown["value"], "/srv at 97%", "control: visible, it alerts");
        assert_eq!(shown["attention"], true);

        volumes::set_hidden(&mut store, volumes::LOCAL, "/srv", true).unwrap();
        let hidden = host_row(&store);
        assert_eq!(hidden["attention"], false);
        assert_ne!(hidden["value"], "/srv at 97%");
        let disk = hidden["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|metric| metric["header"] == "Disk")
            .unwrap();
        assert_eq!(disk["label"], "/");
        assert_eq!(hidden["hiddenVolumes"], json!(["/srv"]));
    }

    /// Side by side, every card reserves the busiest card's volume count — the
    /// whole point: a 1-volume card and an 8-volume card render the same number
    /// of tiles, so the sections below the block start at the same height.
    #[test]
    fn side_by_side_cards_reserve_the_busiest_cards_volume_count() {
        let cards = volume_cards(&[1, 8, 3]);
        // 3 * 900 + 2 * 16 = 2732, wide enough for all three abreast.
        let payload = stacked_payload(cards, 2, 2732.0);
        assert_eq!(payload["hostColumns"], 3);
        assert_eq!(payload["volumeSlots"], 8);
    }

    /// Stacked, nothing is reserved: cards in one column never share a row, so
    /// padding a short card would be dead space for an alignment nobody sees.
    #[test]
    fn a_stacked_column_reserves_no_volume_slots() {
        let payload = stacked_payload(volume_cards(&[1, 8, 3]), 2, 1000.0);
        assert_eq!(payload["hostColumns"], 1);
        assert_eq!(payload["volumeSlots"], 0);
    }

    /// Tabs show one card at a time, and `host_tabs` can only fire at
    /// `columns <= 1` — so the column test covers this case too, and this pins
    /// that it really does rather than leaving it to the reader.
    #[test]
    fn tabbed_cards_reserve_no_volume_slots() {
        let payload = tabbed_payload(volume_cards(&[1, 8, 3]), 2, 1000.0);
        assert!(!payload["hostTabs"].is_null(), "expected the tab bar");
        assert_eq!(payload["volumeSlots"], 0);
    }

    /// A card whose volumes key is missing or empty counts as zero rather than
    /// vanishing from the maximum — an unreachable host still has to line up
    /// with its neighbours.
    #[test]
    fn cards_without_volumes_count_as_zero_and_still_take_the_reservation() {
        let mut cards = volume_cards(&[0, 5]);
        cards.push(json!({ "error": { "hostName": "nuc-spare" } }));
        let payload = stacked_payload(cards, 2, 2732.0);
        assert_eq!(payload["volumeSlots"], 5);
    }

    // MARK: the shared core block

    /// N cards carrying only core arrays and a ladder, which is all
    /// [`align_core_ladders`] reads or rewrites.
    fn core_cards(counts: &[usize]) -> Vec<Value> {
        counts
            .iter()
            .map(|n| {
                json!({
                    "cores": vec![json!({"label": "Core 0"}); *n],
                    "coreBlockHeight": 220.0,
                    "coreLadder": [],
                })
            })
            .collect()
    }

    /// The height each card's ladder reports at `width`. Cards with no ladder
    /// — an unreachable host reports no cores — contribute no reading rather
    /// than a fabricated one.
    fn block_at(payload: &Value, width: f64) -> Vec<f64> {
        payload["hosts"]
            .as_array()
            .expect("hosts")
            .iter()
            .filter_map(|card| {
                card["coreLadder"]
                    .as_array()?
                    .iter()
                    .rfind(|r| r["minWidth"].as_f64().expect("minWidth") <= width)
                    .map(|r| r["height"].as_f64().expect("height"))
            })
            .collect()
    }

    /// The case this exists for: a 10-core Mac beside the 36-core ubu-01.
    /// Alone the Mac's block is 220 and ubu's is 334; sharing a row they are
    /// both 334, so every section below the block starts at the same height.
    #[test]
    fn side_by_side_cards_share_the_busiest_cards_core_block() {
        // 2 * 900 + 16 = 1816, the width two cards need to sit abreast.
        let payload = stacked_payload(core_cards(&[10, 36]), 1, 1816.0);
        assert_eq!(payload["hostColumns"], 2);
        let heights = block_at(&payload, 899.0);
        assert_eq!(heights, vec![334.0, 334.0], "both cards take ubu's block");
    }

    /// Stacked, each card keeps its own answer — there is no neighbour to line
    /// up with, and padding a short card would be dead space.
    #[test]
    fn a_stacked_column_leaves_each_core_block_alone() {
        let payload = stacked_payload(core_cards(&[10, 36]), 1, 1000.0);
        assert_eq!(payload["hostColumns"], 1);
        assert_eq!(block_at(&payload, 899.0), vec![220.0, 334.0]);
    }

    /// Tabs show one card at a time; same reasoning as stacked.
    #[test]
    fn tabbed_cards_leave_each_core_block_alone() {
        let payload = tabbed_payload(core_cards(&[10, 36]), 1, 1000.0);
        assert!(!payload["hostTabs"].is_null(), "expected the tab bar");
        assert_eq!(block_at(&payload, 899.0), vec![220.0, 334.0]);
    }

    /// A card with no cores — an unreachable host — contributes nothing to the
    /// maximum and keeps a ladder-free base height rather than breaking the
    /// rewrite for its neighbours.
    #[test]
    fn a_coreless_card_neither_lifts_nor_breaks_the_shared_block() {
        let mut cards = core_cards(&[10, 36]);
        cards.push(json!({ "error": { "hostName": "nuc-spare" } }));
        let payload = stacked_payload(cards, 2, 2732.0);
        let hosts = payload["hosts"].as_array().expect("hosts");
        assert_eq!(hosts[2]["coreBlockHeight"], 220.0);
        assert!(hosts[2]["coreLadder"].is_null(), "no cores, no ladder");
        assert_eq!(block_at(&payload, 899.0), vec![334.0, 334.0]);
    }

    /// The core row span was persisted and editable but never reached the card
    /// — `host_card` hardcoded the default. It arrives through the same rewrite
    /// that carries the shared height, from the tile's `look`.
    #[test]
    fn the_core_row_span_preference_reaches_the_block() {
        let payload = cockpit_payload(CockpitInput {
            cards: core_cards(&[8]),
            remote_count: 0,
            available: 1000.0,
            look: HostLook {
                overflow: HostOverflowMode::Stack,
                core_row_span: 3,
            },
        });
        let card = &payload["hosts"][0];
        assert_eq!(card["coreBlockHeight"], 330.0, "3 * CORE_ROW_UNIT");
        let tallest = card["coreLadder"]
            .as_array()
            .expect("ladder")
            .iter()
            .map(|r| r["height"].as_f64().expect("height"))
            .fold(0.0_f64, f64::max);
        assert!(
            tallest >= 330.0,
            "the span raises the block, not just the base"
        );
    }

    // MARK: the tab-bar decision

    /// N host cards, named, in payload order — enough of a card for the tab
    /// bar, which reads only `id` and the host name.
    fn tab_cards(names: &[&str]) -> Vec<Value> {
        names
            .iter()
            .map(|name| json!({ "id": *name, "hostName": *name }))
            .collect()
    }

    /// The mode's whole purpose: below the side-by-side breakpoint, `tabs`
    /// produces a tab bar where `stack` produces nothing — with the *same*
    /// cards and the same width, so nothing but the preference moved.
    #[test]
    fn the_tabs_preference_collapses_the_stacked_grid_into_a_tab_bar() {
        let cards = tab_cards(&["mac-studio", "ubu-01", "nuc-spare"]);

        let tabbed = tabbed_payload(cards.clone(), 2, 1000.0);
        assert_eq!(tabbed["hostColumns"], 1, "1000pt cannot pair 900pt cards");
        let tabs = tabbed["hostTabs"]["tabs"].as_array().expect("tabs");
        // One per card, in payload order, so this machine leads the bar exactly
        // as it leads the grid.
        assert_eq!(
            tabs.iter()
                .map(|tab| tab["label"].as_str().expect("label"))
                .collect::<Vec<_>>(),
            vec!["mac-studio", "ubu-01", "nuc-spare"]
        );
        assert_eq!(tabs[1]["id"], "ubu-01");
        // The container's floor is Rust's, matching HostsPanel's
        // `.frame(minHeight: 780)`: only one card is on screen at a time, so
        // nothing else is sizing it.
        assert_eq!(tabbed["hostTabs"]["minHeight"], 780.0);

        // Stack is the default and is unchanged — every card stays on the page.
        let stacked = stacked_payload(cards, 2, 1000.0);
        assert!(stacked["hostTabs"].is_null());
        assert_eq!(stacked["hostColumns"], 1);
    }

    /// Above the breakpoint the preference is inert: the cards fit side by
    /// side, so there is no overflow to resolve. A frontend deciding this for
    /// itself would be `host_tabs` re-implemented in JS.
    #[test]
    fn the_tabs_preference_does_nothing_while_the_cards_still_fit() {
        let cards = tab_cards(&["mac-studio", "ubu-01"]);
        // 2 * 900 + 16 = 1816: exactly enough for two cards.
        let paired = tabbed_payload(cards.clone(), 1, 1816.0);
        assert_eq!(paired["hostColumns"], 2);
        assert!(paired["hostTabs"].is_null());

        // One point narrower and they stack — which is where tabs take over.
        let narrow = tabbed_payload(cards, 1, 1815.0);
        assert_eq!(narrow["hostColumns"], 1);
        assert!(!narrow["hostTabs"].is_null());
    }

    /// A tab bar over a single card is chrome around nothing — and a store
    /// with only This machine added is exactly that: the local card, alone.
    #[test]
    fn a_lone_host_gets_no_tab_bar_however_narrow_the_window() {
        let vm = tabbed_payload(tab_cards(&["mac-studio"]), 0, 320.0);
        assert_eq!(vm["hostColumns"], 1);
        assert!(vm["hostTabs"].is_null());
    }

    /// A host that never connected carries its name under `error`, not at the
    /// top level. Labelling from the wrong key leaves the tab blank for
    /// precisely the host you opened the cockpit to find.
    #[test]
    fn a_failed_host_still_gets_a_labelled_tab() {
        let mut failed = pending_card("nuc-spare", &Pending::Failed("down".to_owned()));
        failed["id"] = json!("nuc-spare");
        assert!(failed.get("hostName").is_none(), "the shape this guards");

        let cards = vec![json!({ "id": "local", "hostName": "mac-studio" }), failed];
        let vm = tabbed_payload(cards, 1, 1000.0);
        let tabs = vm["hostTabs"]["tabs"].as_array().expect("tabs");
        assert_eq!(tabs[1]["label"], "nuc-spare");
        assert_eq!(tabs[1]["id"], "nuc-spare");
    }

    #[test]
    fn the_payload_carries_the_card_sizing_and_none_of_the_arrangement() {
        let vm = stacked_payload(vec![], 0, 1000.0);
        assert_eq!(vm["hostCardMinWidth"], 900.0);
        // Nothing arranges panels any more (#647), and the gaps are the
        // dashboard's. The payload is exactly the host cards' sizing, the
        // columns each panel affords the window, the Repos Full view's cards
        // at this width, the overview's empty line and its load-failure
        // sentence.
        let mut keys: Vec<&str> = vm
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "empty",
                "hostCardMinWidth",
                "hostColumns",
                "hostTabs",
                "hosts",
                "overviewLoadFailed",
                "panelColumns",
                "repoCards",
                "volumeSlots",
            ]
        );
    }

    /// No hosts is a configuration state, not a broken app — so it arrives as
    /// a sentence made here, like every other string the frontend paints.
    #[test]
    fn an_empty_cockpit_says_so_instead_of_rendering_nothing() {
        let vm = stacked_payload(vec![], 0, 1000.0);
        assert!(vm["hosts"].as_array().expect("hosts array").is_empty());
        assert_eq!(
            vm["empty"]["message"],
            "No hosts configured. Add This machine or a remote host in Settings → Sources."
        );

        let populated = stacked_payload(vec![view_for(&state_with(None, None, None))], 1, 1000.0);
        assert!(
            populated["empty"].is_null(),
            "a populated cockpit must not carry an empty-state message"
        );
    }

    // MARK: display order

    #[test]
    fn hosts_render_sorted_by_name_with_the_disabled_ones_dropped() {
        let mut zed = Host::new("zed", "10.0.0.3");
        let mut off = Host::new("aardvark", "10.0.0.9");
        off.enabled = false;
        zed.enabled = true;
        let hosts = vec![
            zed,
            Host::new("mac-mini", "10.0.0.1"),
            off,
            Host::new("ubu-01", "10.0.0.2"),
        ];
        let names: Vec<&str> = display_order(&hosts)
            .iter()
            .map(|h| h.name.as_str())
            .collect();
        assert_eq!(names, vec!["mac-mini", "ubu-01", "zed"]);
    }

    // MARK: SOLADOR_SEED_HOST

    #[test]
    fn a_seed_string_parses_the_documented_way() {
        assert_eq!(
            parse_seed_host("ubu-01|100.100.100.100|9000|tok"),
            Some(SeedHost {
                name: "ubu-01".into(),
                address: "100.100.100.100".into(),
                port: 9000,
                token: "tok".into(),
            })
        );
        // Port and token are both optional, and an unparseable port falls
        // back to the agent default rather than rejecting the whole seed.
        assert_eq!(
            parse_seed_host("ubu-01|100.100.100.100"),
            Some(SeedHost {
                name: "ubu-01".into(),
                address: "100.100.100.100".into(),
                port: store::DEFAULT_AGENT_PORT,
                token: String::new(),
            })
        );
        assert_eq!(
            parse_seed_host("ubu-01|100.100.100.100|not-a-port|tok")
                .expect("seed")
                .port,
            store::DEFAULT_AGENT_PORT
        );
        // An empty port field keeps the empty token field addressable -- the
        // The original split does not omit empty subsequences, and neither does this.
        assert_eq!(
            parse_seed_host("ubu-01|100.100.100.100||tok")
                .expect("seed")
                .token,
            "tok"
        );
    }

    #[test]
    fn a_seed_string_missing_a_name_or_address_is_rejected() {
        for raw in ["", "just-a-name", "|100.100.100.100", "ubu-01|", "|"] {
            assert_eq!(parse_seed_host(raw), None, "raw {raw:?}");
        }
    }

    fn scratch_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let store = Store::open_in(dir.path(), false).expect("open");
        (dir, store)
    }

    /// Settings' Add Host and the command-line hand-off both go through this:
    /// the row is saved pinned, the token is keyed by the minted id, and the
    /// token never reaches the store file.
    #[test]
    fn adding_a_host_saves_it_pinned_with_its_token_beside_the_file() {
        let (dir, mut store) = scratch_store();
        let credentials = MemoryCredentialStore::new();
        let pin = certpin::format(&[0x33; certpin::DIGEST_LEN]);
        let host = add_host_connection(
            &mut store,
            &credentials,
            (" agent-1 ", " 192.168.1.2 ", 7878),
            "lan-token",
            Some(pin.clone()),
        )
        .expect("added");
        assert_eq!(
            (host.name.as_str(), host.address.as_str()),
            ("agent-1", "192.168.1.2")
        );
        let reopened = Store::open_in(dir.path(), false).unwrap();
        assert_eq!(reopened.host(host.id).unwrap().tls_fingerprint, Some(pin));
        assert_eq!(
            credentials
                .secret(SecretKey::HostToken(host.id))
                .unwrap()
                .as_deref(),
            Some("lan-token")
        );
        assert!(!std::fs::read_to_string(store.path())
            .unwrap()
            .contains("lan-token"));
    }

    /// A row the file does not hold must not linger in memory, where the next
    /// unrelated save would persist it after all; and its token is not stored.
    #[test]
    fn a_failed_add_takes_the_row_back_out_and_stores_no_token() {
        let (_dir, mut store) = scratch_store();
        let credentials = MemoryCredentialStore::new();
        store.save().unwrap();
        std::fs::remove_file(store.path()).unwrap();
        std::fs::create_dir(store.path()).unwrap();
        let result = add_host_connection(
            &mut store,
            &credentials,
            ("ubu", "192.168.1.2", 7878),
            "lan-token",
            None,
        );
        assert!(result.unwrap_err().starts_with("Failed:"));
        assert!(store.hosts().is_empty());
        assert!(credentials.accounts().is_empty());
    }

    #[test]
    fn adding_a_host_without_a_name_or_address_changes_nothing() {
        let (_dir, mut store) = scratch_store();
        let credentials = MemoryCredentialStore::new();
        for (name, address) in [("", "192.168.1.2"), ("ubu", "  ")] {
            assert!(add_host_connection(
                &mut store,
                &credentials,
                (name, address, 7878),
                "t",
                None
            )
            .is_err());
        }
        assert!(store.hosts().is_empty());
        assert!(credentials.accounts().is_empty());
    }

    #[test]
    fn host_connection_edits_keep_the_existing_token_until_explicitly_replaced() {
        let (dir, mut store) = scratch_store();
        let credentials = MemoryCredentialStore::new();
        let host = Host::new("before", "old.example");
        let id = host.id;
        store.upsert_host(host);
        credentials
            .set_secret(SecretKey::HostToken(id), "old-token")
            .unwrap();
        assert_eq!(
            save_host_connection(
                &mut store,
                &credentials,
                id,
                ("after", "new.example", "9000"),
                "",
                None,
            ),
            Ok(false)
        );
        assert_eq!(
            credentials
                .secret(SecretKey::HostToken(id))
                .unwrap()
                .as_deref(),
            Some("old-token")
        );
        let reopened = Store::open_in(dir.path(), false).unwrap();
        assert_eq!(reopened.host(id).unwrap().address, "new.example");
        assert_eq!(reopened.hosts().len(), 1);
        assert_eq!(
            save_host_connection(
                &mut store,
                &credentials,
                id,
                ("after", "new.example", "9000"),
                "replacement-token",
                None,
            ),
            Ok(true)
        );
        assert_eq!(
            credentials
                .secret(SecretKey::HostToken(id))
                .unwrap()
                .as_deref(),
            Some("replacement-token")
        );
        assert!(!std::fs::read_to_string(store.path())
            .unwrap()
            .contains("replacement-token"));
    }

    /// The pin is only ever changed by the Trust path (#448): an ordinary edit
    /// — a rename, a new address — leaves it alone, and one that carries a
    /// confirmed fingerprint replaces it (Re-pair), in the canonical form.
    #[test]
    fn a_host_edit_leaves_its_pin_alone_and_a_repair_replaces_it() {
        let (dir, mut store) = scratch_store();
        let credentials = MemoryCredentialStore::new();
        let mut host = Host::new("before", "old.example");
        let first = certpin::format(&[0x11; certpin::DIGEST_LEN]);
        let second = certpin::format(&[0x22; certpin::DIGEST_LEN]);
        host.tls_fingerprint = Some(first.clone());
        let id = host.id;
        store.upsert_host(host);

        save_host_connection(
            &mut store,
            &credentials,
            id,
            ("renamed", "new.example", "9000"),
            "",
            None,
        )
        .expect("plain edit");
        assert_eq!(store.host(id).unwrap().tls_fingerprint, Some(first));

        // Re-pair: the operator confirmed a new fingerprint (any notation).
        save_host_connection(
            &mut store,
            &credentials,
            id,
            ("renamed", "new.example", "9000"),
            "",
            Some(&second.to_lowercase()),
        )
        .expect("re-pair");
        let reopened = Store::open_in(dir.path(), false).unwrap();
        assert_eq!(reopened.host(id).unwrap().tls_fingerprint, Some(second));
        assert!(reopened
            .host(id)
            .unwrap()
            .base_url()
            .starts_with("https://"));
    }

    /// Something that is not a fingerprint is refused before anything is
    /// stored — it must not become a pin that matches nothing and looks like
    /// one that matters — and the previous host is untouched.
    #[test]
    fn a_pin_that_is_not_a_fingerprint_is_refused_and_changes_nothing() {
        let (_dir, mut store) = scratch_store();
        let credentials = MemoryCredentialStore::new();
        let host = Host::new("before", "old.example");
        let id = host.id;
        store.upsert_host(host.clone());

        let result = save_host_connection(
            &mut store,
            &credentials,
            id,
            ("after", "new.example", "9000"),
            "",
            Some("not a fingerprint"),
        );

        assert!(result.is_err());
        assert_eq!(store.host(id), Some(&host));
    }

    #[test]
    fn a_failed_host_connection_write_preserves_the_old_host_and_credential() {
        let (_dir, mut store) = scratch_store();
        let credentials = MemoryCredentialStore::new();
        let original = Host::new("before", "old.example");
        let id = original.id;
        store.upsert_host(original.clone());
        store.save().unwrap();
        credentials
            .set_secret(SecretKey::HostToken(id), "old-token")
            .unwrap();
        std::fs::remove_file(store.path()).unwrap();
        std::fs::create_dir(store.path()).unwrap();
        assert!(save_host_connection(
            &mut store,
            &credentials,
            id,
            ("after", "new.example", "9000"),
            "replacement-token",
            None,
        )
        .is_err());
        assert_eq!(store.host(id), Some(&original));
        assert_eq!(
            credentials
                .secret(SecretKey::HostToken(id))
                .unwrap()
                .as_deref(),
            Some("old-token")
        );
    }

    #[test]
    fn seeding_adds_the_host_and_files_its_token_under_the_new_id() {
        let (_dir, mut store) = scratch_store();
        let credentials = MemoryCredentialStore::new();

        let id = seed_from_env(
            &mut store,
            &credentials,
            Some("ubu-01|100.100.100.100|9000|agent-token"),
        )
        .expect("seed")
        .expect("a host was added");

        assert_eq!(store.hosts().len(), 1);
        let host = &store.hosts()[0];
        assert_eq!(host.name, "ubu-01");
        assert_eq!(host.address, "100.100.100.100");
        assert_eq!(host.port, 9000);
        assert_eq!(host.id.to_string(), id);

        assert_eq!(
            credentials
                .secret(SecretKey::HostToken(host.id))
                .expect("read token")
                .as_deref(),
            Some("agent-token"),
            "the token must be filed under the id the store just minted"
        );
        // …and nowhere near the store file.
        let raw = std::fs::read_to_string(store.path()).expect("read store file");
        assert!(!raw.contains("agent-token"));
    }

    /// The no-op that makes `SOLADOR_SEED_HOST` safe to leave exported:
    /// relaunching must not accumulate duplicate hosts. Address, not name, is
    /// the identity — the name is the field the user edits.
    #[test]
    fn seeding_an_address_that_is_already_configured_is_a_no_op() {
        let (_dir, mut store) = scratch_store();
        let credentials = MemoryCredentialStore::new();
        let seed = "ubu-01|100.100.100.100|7878|agent-token";

        seed_from_env(&mut store, &credentials, Some(seed)).expect("first seed");
        let first = store.hosts()[0].clone();

        // Same address, different name and token: still a no-op.
        assert_eq!(
            seed_from_env(
                &mut store,
                &credentials,
                Some("renamed|100.100.100.100|7878|other-token"),
            )
            .expect("second seed"),
            None
        );
        assert_eq!(store.hosts().len(), 1);
        assert_eq!(store.hosts()[0], first);
        assert_eq!(
            credentials
                .secret(SecretKey::HostToken(first.id))
                .expect("read token")
                .as_deref(),
            Some("agent-token"),
            "a no-op seed must not overwrite the configured token"
        );
    }

    #[test]
    fn no_seed_variable_means_no_host_and_no_credential() {
        let (_dir, mut store) = scratch_store();
        let credentials = MemoryCredentialStore::new();
        assert_eq!(
            seed_from_env(&mut store, &credentials, None).expect("seed"),
            None
        );
        // A malformed value is equally inert -- it must not half-create a host.
        assert_eq!(
            seed_from_env(&mut store, &credentials, Some("no-address")).expect("seed"),
            None
        );
        assert!(store.hosts().is_empty());
        assert!(credentials.accounts().is_empty());
    }

    #[test]
    fn a_seed_without_a_token_writes_no_credential() {
        let (_dir, mut store) = scratch_store();
        let credentials = MemoryCredentialStore::new();
        seed_from_env(&mut store, &credentials, Some("ubu-01|100.100.100.100")).expect("seed");
        assert_eq!(store.hosts().len(), 1);
        assert!(
            credentials.accounts().is_empty(),
            "an absent token must not write an empty credential"
        );
    }

    #[test]
    fn a_seeded_host_survives_a_reopen() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let credentials = MemoryCredentialStore::new();
        {
            let mut store = Store::open_in(dir.path(), false).expect("open");
            seed_from_env(&mut store, &credentials, Some("ubu-01|100.100.100.100")).expect("seed");
        }
        let reopened = Store::open_in(dir.path(), false).expect("reopen");
        assert_eq!(reopened.hosts().len(), 1);
        assert_eq!(reopened.hosts()[0].name, "ubu-01");
    }

    // MARK: - attributing a newly tracked repo
    //
    // `settings_add_repo` is a Tauri command and cannot be called from a test,
    // so these exercise the two lines it is made of — `settings::new_repo`
    // followed by `Store::upsert_repo` — against a real store file.

    /// The repos screen searches what the account's discovery walk found, and
    /// before that walk lands there is nothing to search: the answer says it
    /// is pending rather than "nothing matches".
    #[test]
    fn search_before_discovery_is_pending() {
        let (_dir, _rt, app) = test_app();
        let account = VendorAccount::new(VendorKind::GitHub, "work", "");
        let id = account.id;
        app.store.lock().unwrap().upsert_account(account);
        let answer = search_repos(&app, &id.to_string(), "acme");
        assert_eq!(answer["pending"], json!(true));
        assert_eq!(answer["query"], "acme");
        assert!(
            answer["countLabel"].is_null(),
            "no list, no count: {answer}"
        );
        // A list that never arrived (a failed walk) still lets a full
        // owner/name be added by name, as the retired modal's field did.
        let by_name = search_repos(&app, &id.to_string(), "globex/ledger");
        assert_eq!(by_name["pending"], json!(true));
        assert_eq!(by_name["addByName"]["slug"], "globex/ledger");
        let unknown = search_repos(&app, "not-a-uuid", "acme");
        assert_eq!(unknown["reason"], UNKNOWN_ACCOUNT_MESSAGE);
        let missing = search_repos(&app, &Uuid::from_u128(77).to_string(), "acme");
        assert_eq!(missing["reason"], UNKNOWN_ACCOUNT_MESSAGE);
    }

    #[test]
    fn search_reads_the_discovered_list() {
        let (_dir, _rt, app) = test_app();
        let account = VendorAccount::new(VendorKind::GitHub, "work", "");
        let id = account.id;
        app.store.lock().unwrap().upsert_account(account);
        let repo = |name: &str| github::RepoRef {
            full_name: name.into(),
            owner_login: "acme".into(),
            owner_is_org: true,
            archived: false,
        };
        app.discovered.lock().unwrap().insert(
            id,
            github::AccessibleRepos {
                repos: vec![repo("acme/claims-web"), repo("acme/billing")],
                truncated: false,
            },
        );
        let answer = search_repos(&app, &id.to_string(), "claims");
        let slugs: Vec<&str> = answer["results"]
            .as_array()
            .expect("results")
            .iter()
            .map(|r| r["slug"].as_str().unwrap())
            .collect();
        assert_eq!(slugs, ["acme/claims-web"]);
        assert_eq!(answer["countLabel"], "1 of 2 match");
    }

    /// A scratch store carrying `count` GitHub accounts, each pointing at its
    /// own credential item exactly as `store::source_save` mints them.
    fn store_with_accounts(count: usize) -> (tempfile::TempDir, Store) {
        let (dir, mut store) = scratch_store();
        for n in 0..count {
            let account = VendorAccount::new(VendorKind::GitHub, format!("account-{n}"), "");
            store.upsert_account(VendorAccount {
                secret_account: SecretKey::VendorToken(account.id).account(),
                ..account
            });
        }
        (dir, store)
    }

    /// `settings_add_repo`'s body, minus the lock and the status line.
    fn add_repo(store: &mut Store, slug: &str) {
        // Read before the mutable borrow, which is also why the command holds
        // one lock rather than two.
        let repo = settings::new_repo(slug, store.accounts());
        store.upsert_repo(repo);
    }

    /// With one account there is nothing to ask: the repo provably belongs to
    /// it, and a picker with a single option is a question with one answer.
    #[test]
    fn a_new_repo_is_attributed_automatically_when_there_is_only_one_account() {
        let (_dir, mut store) = store_with_accounts(1);
        let only = store.accounts()[0].id;
        add_repo(&mut store, "acme/new");
        assert_eq!(store.repos().last().expect("a repo").account_id, Some(only));
    }

    /// The load-bearing one. With two accounts there is no correct default —
    /// not the first, not the most recently added, not the enabled one — so the
    /// repo is stored unattributed and the Portfolio row's picker asks.
    /// Inventing an owner here would silently undo #290, which is what keeps a
    /// repo from being fetched with somebody else's token.
    #[test]
    fn a_new_repo_with_two_accounts_is_not_guessed() {
        let (_dir, mut store) = store_with_accounts(2);
        add_repo(&mut store, "acme/new");
        assert_eq!(store.repos().last().expect("a repo").account_id, None);
    }

    /// A store with no account at all is the v1 shape, and `None` is what
    /// `plan_github_pass` reads as "the v1 credential's". Attributing here
    /// would have nothing to attribute to.
    #[test]
    fn a_new_repo_in_a_store_with_no_accounts_stays_unattributed() {
        let (_dir, mut store) = store_with_accounts(0);
        add_repo(&mut store, "acme/new");
        assert_eq!(store.repos().last().expect("a repo").account_id, None);
    }

    /// …and it survives the round-trip: attribution is a decision recorded in
    /// the file at add time, not one re-derived on every launch from however
    /// many accounts happen to exist then.
    #[test]
    fn an_automatic_attribution_is_persisted_rather_than_re_derived() {
        let (dir, mut store) = store_with_accounts(1);
        let only = store.accounts()[0].id;
        add_repo(&mut store, "acme/new");
        store.save().expect("save");

        let reopened = Store::open_in(dir.path(), false).expect("reopen");
        assert_eq!(
            reopened.repos().last().expect("a repo").account_id,
            Some(only)
        );
    }

    // MARK: what a credential read learned, and what each answer is allowed to
    // claim
    //
    // Three answers, and the middle one is the whole point: a store that would
    // not answer used to be collapsed into "there is nothing stored", which is
    // the one thing this process cannot know when the read failed.

    /// A credential store that fails every read — a keychain that will not
    /// unlock, or the consolidated item (#223) refusing to parse.
    /// `CorruptBlob` because it needs no `keyring::Error` to construct and is
    /// value-free by design: it carries an account name and nothing else.
    struct UnreadableCredentialStore;

    impl UnreadableCredentialStore {
        fn refusal() -> SecretError {
            SecretError::CorruptBlob {
                account: "solador-secrets".to_owned(),
            }
        }
    }

    impl CredentialStore for UnreadableCredentialStore {
        fn secret(&self, _key: SecretKey) -> Result<Option<String>, SecretError> {
            Err(Self::refusal())
        }

        fn set_secret(&self, _key: SecretKey, _value: &str) -> Result<(), SecretError> {
            unreachable!("no path under test writes a credential")
        }

        fn delete_secret(&self, _key: SecretKey) -> Result<(), SecretError> {
            unreachable!("no path under test deletes a credential")
        }

        fn secret_bytes(&self, _key: SecretKey) -> Result<Option<Vec<u8>>, SecretError> {
            Err(Self::refusal())
        }

        fn set_secret_bytes(&self, _key: SecretKey, _value: &[u8]) -> Result<(), SecretError> {
            unreachable!("no path under test writes a credential")
        }
    }

    /// A credential store that answers reads, holding `self.0` under every key,
    /// and refuses every write.
    struct WriteRefusingCredentialStore(Option<&'static str>);

    impl WriteRefusingCredentialStore {
        fn refusal() -> SecretError {
            SecretError::CorruptBlob {
                account: "solador-secrets".to_owned(),
            }
        }
    }

    impl CredentialStore for WriteRefusingCredentialStore {
        fn secret(&self, _key: SecretKey) -> Result<Option<String>, SecretError> {
            Ok(self.0.map(str::to_owned))
        }

        fn set_secret(&self, _key: SecretKey, _value: &str) -> Result<(), SecretError> {
            Err(Self::refusal())
        }

        fn delete_secret(&self, _key: SecretKey) -> Result<(), SecretError> {
            Err(Self::refusal())
        }

        fn secret_bytes(&self, _key: SecretKey) -> Result<Option<Vec<u8>>, SecretError> {
            Ok(None)
        }

        fn set_secret_bytes(&self, _key: SecretKey, _value: &[u8]) -> Result<(), SecretError> {
            Err(Self::refusal())
        }
    }

    fn store_holding(key: SecretKey, value: &str) -> MemoryCredentialStore {
        let credentials = MemoryCredentialStore::new();
        credentials.set_secret(key, value).expect("write");
        credentials
    }

    #[test]
    fn a_credential_read_keeps_there_is_none_apart_from_we_could_not_ask() {
        assert!(matches!(
            read_credential(&MemoryCredentialStore::new(), SecretKey::GitHubAccessToken),
            Credential::Absent
        ));
        assert!(matches!(
            read_credential(
                &store_holding(SecretKey::GitHubAccessToken, "ghp_stored"),
                SecretKey::GitHubAccessToken,
            ),
            Credential::Present(token) if token == "ghp_stored"
        ));
        // A stored blank is the zero-setup state too — a token of spaces
        // authenticates nothing, and every consumer would have to re-check.
        assert!(matches!(
            read_credential(
                &store_holding(SecretKey::GitHubAccessToken, "   "),
                SecretKey::GitHubAccessToken,
            ),
            Credential::Absent
        ));
        assert!(matches!(
            read_credential(&UnreadableCredentialStore, SecretKey::GitHubAccessToken),
            Credential::Unreadable
        ));
    }

    // MARK: the GitHub token's three branches

    /// The Repos and GitHub Runners payloads a pass would leave on screen.
    fn github_views(state: &GitHubState) -> (Value, Value) {
        (
            github::repos_view(state, github::now_utc()),
            github::runners_view(state, &[], panel::now_unix()),
        )
    }

    fn populated_github_state() -> GitHubState {
        github::fixture_state(github::now_utc())
    }

    /// A v1 store: a portfolio and no account at all.
    fn v1_repos() -> Vec<TrackedRepo> {
        vec![TrackedRepo::new("acme/widget")]
    }

    /// One GitHub account owning the repos it is handed.
    fn account_owning(label: &str, slugs: &[&str]) -> (VendorAccount, Vec<TrackedRepo>) {
        let account = VendorAccount::new(
            VendorKind::GitHub,
            label,
            // Every account created after the v1 migration reads its own
            // `vendor-<uuid>` item; this is that spelling.
            String::new(),
        );
        let account = VendorAccount {
            secret_account: SecretKey::VendorToken(account.id).account(),
            ..account
        };
        let repos = slugs
            .iter()
            .map(|slug| TrackedRepo {
                account_id: Some(account.id),
                ..TrackedRepo::new(*slug)
            })
            .collect();
        (account, repos)
    }

    #[test]
    fn a_github_token_the_store_hands_over_polls_on_with_the_panels_untouched() {
        let mut state = populated_github_state();
        let (repos_before, runners_before) = github_views(&state);

        let pass = plan_github_pass(
            &store_holding(SecretKey::GitHubAccessToken, "ghp_stored"),
            &[],
            &v1_repos(),
            "",
        );
        apply_pass_credential(pass.credential, &mut state);

        assert_eq!(pass.credential, PassCredential::Present);
        assert_eq!(
            pass.fetches
                .iter()
                .map(|fetch| fetch.token.as_str())
                .collect::<Vec<_>>(),
            vec!["ghp_stored"]
        );
        let (repos_after, runners_after) = github_views(&state);
        assert_eq!(repos_after, repos_before, "a good read changes nothing");
        assert_eq!(runners_after, runners_before);
    }

    #[test]
    fn no_stored_github_token_clears_the_panels_and_asks_for_one() {
        let mut state = populated_github_state();
        let pass = plan_github_pass(&MemoryCredentialStore::new(), &[], &v1_repos(), "");
        apply_pass_credential(pass.credential, &mut state);

        assert!(pass.fetches.is_empty(), "there is nothing to poll with");
        assert!(
            pass.reports.is_empty(),
            "a v1 store has no account to blame — the panel's own setup line is the whole story"
        );
        let (repos, runners) = github_views(&state);
        assert_eq!(repos["message"]["text"], github::UNAUTHENTICATED_MESSAGE);
        assert_eq!(runners["message"]["text"], github::UNAUTHENTICATED_MESSAGE);
        assert!(runners["rows"].as_array().expect("rows").is_empty());
    }

    /// The bug, from the shell's side: the same collapse used to run
    /// `apply_unauthenticated` here, so one locked keychain wiped both panels
    /// and told the operator to connect a token that was already connected.
    #[test]
    fn an_unreadable_github_credential_keeps_the_panels_and_names_the_store() {
        let mut state = populated_github_state();
        let (_, runners_before) = github_views(&state);

        let pass = plan_github_pass(&UnreadableCredentialStore, &[], &v1_repos(), "");
        apply_pass_credential(pass.credential, &mut state);

        assert!(pass.fetches.is_empty(), "there is nothing to poll with");
        let (repos, runners) = github_views(&state);
        assert_eq!(repos["message"]["text"], CREDENTIAL_UNREADABLE_MESSAGE);
        assert_eq!(runners["message"]["text"], CREDENTIAL_UNREADABLE_MESSAGE);
        assert_ne!(repos["message"]["text"], github::UNAUTHENTICATED_MESSAGE);
        assert_eq!(
            runners["rows"], runners_before["rows"],
            "a read that never happened is not news about the runners"
        );
        assert_eq!(runners["stats"], runners_before["stats"]);
    }

    // MARK: one credential per account (#290)

    /// The migrated account keeps reading the pre-existing item rather than a
    /// `vendor-<uuid>` one — no keychain item is ever renamed, because a
    /// renamed item orphans the credential in it.
    #[test]
    fn the_migrated_account_reads_the_item_the_v1_store_already_had() {
        let account = VendorAccount::new(
            VendorKind::GitHub,
            "GitHub",
            SecretKey::GitHubAccessToken.account(),
        );
        let repos = vec![TrackedRepo {
            account_id: Some(account.id),
            ..TrackedRepo::new("acme/widget")
        }];
        let pass = plan_github_pass(
            &store_holding(SecretKey::GitHubAccessToken, "ghp_migrated"),
            &[account],
            &repos,
            "",
        );
        assert_eq!(pass.credential, PassCredential::Present);
        assert_eq!(pass.fetches.len(), 1);
        assert_eq!(pass.fetches[0].token, "ghp_migrated");
        assert_eq!(pass.fetches[0].repos.len(), 1);
    }

    /// Each account fetches with **its own** token, and a repo is only ever in
    /// the fetch list of the account that owns it.
    #[test]
    fn every_account_fetches_its_own_repos_with_its_own_token() {
        let (work, work_repos) = account_owning("work", &["work/one"]);
        let (personal, personal_repos) = account_owning("personal", &["personal/two"]);
        let credentials = MemoryCredentialStore::new();
        credentials
            .set_secret(SecretKey::VendorToken(work.id), "ghp_work")
            .expect("write");
        credentials
            .set_secret(SecretKey::VendorToken(personal.id), "ghp_personal")
            .expect("write");
        let repos = [work_repos, personal_repos].concat();

        let pass = plan_github_pass(&credentials, &[work, personal], &repos, "");

        let fetched: Vec<(&str, Vec<&str>)> = pass
            .fetches
            .iter()
            .map(|fetch| {
                (
                    fetch.token.as_str(),
                    fetch.repos.iter().map(|(slug, _)| slug.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            fetched,
            vec![
                ("ghp_work", vec!["work/one"]),
                ("ghp_personal", vec!["personal/two"]),
            ],
            "no repo is ever fetched with another account's token"
        );
        assert!(pass.reports.is_empty(), "nothing to report: {pass:?}");
    }

    /// One account's missing credential is that account's failure. The other
    /// still fetches, and the panel still renders its rows.
    #[test]
    fn one_account_without_a_token_does_not_stop_the_others() {
        let (work, work_repos) = account_owning("work", &["work/one"]);
        let (personal, personal_repos) = account_owning("personal", &["personal/two"]);
        let personal_id = personal.id;
        let credentials = store_holding(SecretKey::VendorToken(work.id), "ghp_work");
        let repos = [work_repos, personal_repos].concat();

        let pass = plan_github_pass(&credentials, &[work, personal], &repos, "");

        assert_eq!(
            pass.credential,
            PassCredential::Present,
            "one good token is enough"
        );
        assert_eq!(pass.fetches.len(), 1);
        assert_eq!(pass.fetches[0].label, "work");
        assert!(
            matches!(
                pass.reports.as_slice(),
                [github::AccountResult::Failed { account, label, reason, slugs }]
                    if *account == Some(personal_id)
                        && label == "personal"
                        && reason == ACCOUNT_TOKEN_MISSING_MESSAGE
                        && slugs == &["personal/two"]
            ),
            "{pass:?}"
        );
    }

    /// Settings' repo discovery already sits in Settings, so its no-token
    /// sentence points at the card's button, not at "Settings".
    #[test]
    fn discovery_no_token_reason_names_the_cards_button() {
        let reason = account_token_missing_in_settings_message();
        assert!(
            reason != ACCOUNT_TOKEN_MISSING_MESSAGE,
            "the Settings sentence should differ from the panel's"
        );
        assert!(
            reason.contains(settings::ACCOUNT_EDIT_LABEL),
            "the Settings sentence should name the card's button"
        );
    }

    /// A disabled account is not polled — and its repos are still named, so
    /// they do not simply vanish off the panel.
    #[test]
    fn a_disabled_accounts_repos_are_reported_rather_than_dropped() {
        let (account, repos) = account_owning("work", &["work/one"]);
        let account = VendorAccount {
            enabled: false,
            ..account
        };
        let credentials = store_holding(SecretKey::VendorToken(account.id), "ghp_work");

        let pass = plan_github_pass(&credentials, &[account], &repos, "");

        assert!(pass.fetches.is_empty(), "a disabled account is not polled");
        assert_eq!(
            pass.credential,
            PassCredential::Unlooked,
            "nothing was read, so the panels claim nothing"
        );
        assert!(matches!(
            pass.reports.as_slice(),
            [github::AccountResult::Failed { label, reason, slugs, .. }]
                if label == "work" && reason == ACCOUNT_DISABLED_MESSAGE && slugs == &["work/one"]
        ));
    }

    /// An account naming a credential item this build cannot resolve is
    /// refused, not resolved to whatever is nearest. Reading the *other*
    /// account's item is the "somebody else's token" this whole change exists
    /// to make impossible.
    #[test]
    fn an_account_pointing_at_an_unknown_credential_item_is_refused() {
        let (other, _) = account_owning("other", &[]);
        let (account, repos) = account_owning("work", &["work/one"]);
        // Hand-edited to point at another account's keychain item.
        let account = VendorAccount {
            secret_account: SecretKey::VendorToken(other.id).account(),
            ..account
        };
        let credentials = store_holding(SecretKey::VendorToken(other.id), "ghp_other");

        assert_eq!(account_secret_key(&account), None);
        let pass = plan_github_pass(&credentials, &[account], &repos, "");
        assert!(pass.fetches.is_empty(), "no token is borrowed: {pass:?}");
        assert!(matches!(
            pass.reports.as_slice(),
            [github::AccountResult::Failed { reason, .. }]
                if reason == ACCOUNT_CREDENTIAL_UNKNOWN_MESSAGE
        ));
    }

    /// A repo naming an account that no longer exists is reported, never
    /// re-homed on whichever account happens to remain.
    #[test]
    fn a_repo_naming_a_removed_account_is_unattributed() {
        let (account, repos) = account_owning("work", &["work/one"]);
        let orphan = TrackedRepo {
            account_id: Some(Uuid::from_u128(999)),
            ..TrackedRepo::new("gone/orphan")
        };
        let credentials = store_holding(SecretKey::VendorToken(account.id), "ghp_work");

        let pass = plan_github_pass(
            &credentials,
            &[account],
            &[repos, vec![orphan]].concat(),
            "",
        );

        assert_eq!(
            pass.fetches[0]
                .repos
                .iter()
                .map(|(slug, _)| slug.as_str())
                .collect::<Vec<_>>(),
            vec!["work/one"],
            "the orphan is not swept into the surviving account's fetch"
        );
        assert!(pass.reports.contains(&github::AccountResult::Unattributed {
            slugs: vec!["gone/orphan".to_owned()],
        }));
    }

    /// A disabled *repo* is not on the board, so it is neither fetched nor
    /// reported as missing an account.
    #[test]
    fn a_disabled_repo_is_not_reported_as_unattributed() {
        let (account, _) = account_owning("work", &[]);
        let credentials = store_holding(SecretKey::VendorToken(account.id), "ghp_work");
        let repos = vec![TrackedRepo {
            enabled: false,
            ..TrackedRepo::new("acme/retired")
        }];
        let pass = plan_github_pass(&credentials, &[account], &repos, "");
        assert!(pass.reports.is_empty(), "{pass:?}");
    }

    /// With no account configured, the v1 credential is the one identity there
    /// is and every repo naming no account belongs to it — the same proof the
    /// store's own v1 → v2 migration relies on.
    #[test]
    fn a_store_with_no_accounts_polls_the_v1_credential_for_every_repo() {
        let pass = plan_github_pass(
            &store_holding(SecretKey::GitHubAccessToken, "ghp_stored"),
            &[],
            &v1_repos(),
            "",
        );
        assert_eq!(pass.fetches.len(), 1);
        assert_eq!(pass.fetches[0].account, None);
        assert_eq!(
            pass.fetches[0]
                .repos
                .iter()
                .map(|(slug, _)| slug.as_str())
                .collect::<Vec<_>>(),
            vec!["acme/widget"]
        );
        assert!(pass.reports.is_empty());
    }

    /// …and once an account exists, a repo that names none is **not** quietly
    /// handed to it. An invented owner is the fabrication rule applied to
    /// configuration; #292 is what asks the operator instead.
    #[test]
    fn an_unattributed_repo_is_not_adopted_by_the_only_account() {
        let (account, repos) = account_owning("work", &["work/one"]);
        let credentials = store_holding(SecretKey::VendorToken(account.id), "ghp_work");
        let repos = [repos, vec![TrackedRepo::new("acme/added-today")]].concat();

        let pass = plan_github_pass(&credentials, &[account], &repos, "");

        assert_eq!(pass.fetches[0].repos.len(), 1, "{pass:?}");
        assert!(pass.reports.contains(&github::AccountResult::Unattributed {
            slugs: vec!["acme/added-today".to_owned()],
        }));
    }

    /// The two halves of #292 meeting the pass. Added under one account the
    /// repo is fetched by it without anyone being asked; added under two it is
    /// reported instead of being handed to either token.
    #[test]
    fn what_the_add_form_attributed_is_what_the_pass_fetches() {
        let (work, _) = account_owning("work", &[]);
        let (personal, _) = account_owning("personal", &[]);
        let credentials = MemoryCredentialStore::new();
        for account in [&work, &personal] {
            credentials
                .set_secret(SecretKey::VendorToken(account.id), "ghp_token")
                .expect("write");
        }

        let one = [work.clone()];
        let pass = plan_github_pass(
            &credentials,
            &one,
            &[settings::new_repo("acme/new", &one)],
            "",
        );
        assert_eq!(
            pass.fetches[0]
                .repos
                .iter()
                .map(|(slug, _)| slug.as_str())
                .collect::<Vec<_>>(),
            vec!["acme/new"],
        );
        assert!(pass.reports.is_empty(), "{pass:?}");

        let two = [work, personal];
        let pass = plan_github_pass(
            &credentials,
            &two,
            &[settings::new_repo("acme/new", &two)],
            "",
        );
        assert!(
            pass.fetches.iter().all(|fetch| fetch.repos.is_empty()),
            "neither token may fetch a repo nobody has attributed: {pass:?}"
        );
        assert!(pass.reports.contains(&github::AccountResult::Unattributed {
            slugs: vec!["acme/new".to_owned()],
        }));
    }

    /// A keychain that would not answer for one account is never "there is no
    /// token" for the panels — unreadable outranks absent, exactly as it does
    /// for the single credential.
    #[test]
    fn an_unreadable_account_credential_outranks_a_missing_one() {
        let (work, work_repos) = account_owning("work", &["work/one"]);
        let (personal, personal_repos) = account_owning("personal", &["personal/two"]);
        let repos = [work_repos, personal_repos].concat();
        // `UnreadableCredentialStore` refuses every read, so `work` reads as
        // unreadable and `personal` never gets the chance to read as absent.
        let pass = plan_github_pass(&UnreadableCredentialStore, &[work, personal], &repos, "");
        assert_eq!(pass.credential, PassCredential::Unreadable);

        let mut state = GitHubState::new();
        apply_pass_credential(pass.credential, &mut state);
        state.apply_repo_accounts(&pass.reports, panel::now_unix());
        let (repos_view, _) = github_views(&state);
        assert_eq!(repos_view["message"]["text"], CREDENTIAL_UNREADABLE_MESSAGE);
    }

    /// A non-GitHub account is never handed to the GitHub client. There is one
    /// vendor today, so this guards the filter rather than an existing bug.
    #[test]
    fn only_github_accounts_are_polled_for_github() {
        let github = VendorAccount::new(VendorKind::GitHub, "work", "vendor-x");
        let identities = github_identities(std::slice::from_ref(&github), "");
        assert_eq!(identities.len(), 1);
        assert!(identities.iter().all(|identity| !identity.is_legacy()));
        assert_eq!(
            github_identities(&[], "").len(),
            1,
            "a store with no account still has the v1 credential"
        );
    }

    // MARK: per-account org selection rides the pass

    #[test]
    fn an_accounts_selected_orgs_ride_its_own_fetch() {
        let (work, work_repos) = account_owning("work", &["work/one"]);
        let work = VendorAccount {
            orgs: Some(vec!["acme".into(), "   ".into(), "beta".into()]),
            ..work
        };
        let credentials = store_holding(SecretKey::VendorToken(work.id), "ghp_work");

        let pass = plan_github_pass(&credentials, std::slice::from_ref(&work), &work_repos, "");

        assert_eq!(pass.fetches.len(), 1);
        assert_eq!(
            pass.fetches[0].orgs,
            vec!["acme", "beta"],
            "trimmed, blank entries dropped — a stray space is not an organization"
        );
        assert!(pass.blocked_orgs.is_empty());
    }

    /// Without this plumb-through, every not-yet-migrated store's Runners
    /// panel would go dark between the v3 upgrade and its migration
    /// completing. Self-eliminating: the migration clears `github_org`.
    #[test]
    fn the_legacy_identity_still_carries_the_unmigrated_global_org() {
        let pass = plan_github_pass(
            &store_holding(SecretKey::GitHubAccessToken, "ghp_stored"),
            &[],
            &v1_repos(),
            "Sassy-Dog",
        );
        assert_eq!(pass.fetches.len(), 1);
        assert_eq!(pass.fetches[0].orgs, vec!["Sassy-Dog"]);
    }

    /// The runners-side sibling of "a disabled account's repos are reported
    /// rather than dropped": a selected org that quietly stops being polled is
    /// the same silence, one panel over.
    #[test]
    fn a_blocked_accounts_orgs_are_reported_rather_than_silently_unpolled() {
        let (work, work_repos) = account_owning("work", &["work/one"]);
        let work = VendorAccount {
            orgs: Some(vec!["acme".into()]),
            enabled: false,
            ..work
        };

        let pass = plan_github_pass(
            &MemoryCredentialStore::new(),
            std::slice::from_ref(&work),
            &work_repos,
            "",
        );

        assert!(pass.fetches.is_empty());
        assert_eq!(
            pass.blocked_orgs,
            vec![BlockedOrg {
                org: "acme".into(),
                label: "work".into(),
                reason: ACCOUNT_DISABLED_MESSAGE.into(),
            }]
        );
    }

    // MARK: a host's token, same three branches

    #[test]
    fn a_host_token_the_store_hands_over_is_what_the_loop_polls_with() {
        let id = Uuid::from_u128(7);
        let credentials = store_holding(SecretKey::HostToken(id), "agent-token");
        assert!(matches!(
            host_token(&credentials, id),
            HostToken::Ready(token) if token == "agent-token"
        ));
    }

    #[test]
    fn a_host_with_no_stored_token_is_told_to_configure_one() {
        let id = Uuid::from_u128(7);
        let HostToken::Blocked(message) = host_token(&MemoryCredentialStore::new(), id) else {
            panic!("an empty store must not yield a token");
        };
        assert_eq!(message, MISSING_HOST_TOKEN_MESSAGE);
    }

    /// The host half of the bug: an unreadable store used to produce a card
    /// asserting nobody had configured this host.
    #[test]
    fn a_host_token_the_store_will_not_read_blames_the_store_not_the_operator() {
        let id = Uuid::from_u128(7);
        let HostToken::Blocked(message) = host_token(&UnreadableCredentialStore, id) else {
            panic!("a failed read must not yield a token");
        };
        assert_eq!(message, HOST_TOKEN_UNREADABLE_MESSAGE);
        assert_ne!(message, MISSING_HOST_TOKEN_MESSAGE);
    }

    // MARK: applying a settings edit to the live poll set

    fn key(id: u128, base_url: &str) -> HostKey {
        HostKey {
            id: Uuid::from_u128(id),
            base_url: base_url.to_owned(),
            tls_fingerprint: None,
        }
    }

    /// A re-pair changes the fingerprint and nothing else: the URL was already
    /// `https://`. If the key ignored the pin the reconcile would keep the old
    /// task — polling with the old client, and the old pin — after the
    /// operator replaced it.
    #[test]
    fn re_pairing_a_host_restarts_its_task_and_only_its_task() {
        let mut old = key(1, "https://10.0.0.1:7878");
        old.tls_fingerprint = Some("AA".into());
        let mut repaired = old.clone();
        repaired.tls_fingerprint = Some("BB".into());
        let other = key(2, "http://10.0.0.2:7878");

        let plan = reconcile(&[old.clone(), other.clone()], &[repaired, other]);

        assert_eq!(plan, vec![None, Some(1)]);
    }

    /// A pairing failure is tagged on the card (#448) so the dashboard can tell
    /// it from the network being down without reading a sentence; an ordinary
    /// failure carries no tag; and recovery clears it with the error.
    #[test]
    fn a_pairing_failure_is_tagged_on_the_card_and_recovery_clears_the_tag() {
        let mut s = live_state();
        for _ in 0..FAILURE_THRESHOLD {
            record_poll(&mut s, Err(AgentError::CertificateChanged), Instant::now());
        }
        let card = view_for(&s);
        assert_eq!(
            card["error"]["kind"],
            viewmodel::card::ERROR_KIND_CERTIFICATE_CHANGED
        );
        assert!(card["error"]["message"]
            .as_str()
            .unwrap()
            .contains(&AgentError::CertificateChanged.user_message()));

        // The same host, now answering plain HTTP.
        for _ in 0..FAILURE_THRESHOLD {
            record_poll(&mut s, Err(AgentError::NoTls), Instant::now());
        }
        assert_eq!(
            view_for(&s)["error"]["kind"],
            viewmodel::card::ERROR_KIND_NO_TLS
        );

        // An unpaired host off loopback and the tailnet (#449): its own kind.
        for _ in 0..FAILURE_THRESHOLD {
            record_poll(&mut s, Err(refused_error()), Instant::now());
        }
        assert_eq!(
            view_for(&s)["error"]["kind"],
            viewmodel::card::ERROR_KIND_PLAIN_HTTP_REFUSED
        );
        assert!(view_for(&s)["error"]["message"]
            .as_str()
            .unwrap()
            .contains(&refused_error().user_message()));

        // An ordinary failure replaces it, and is untagged.
        for _ in 0..FAILURE_THRESHOLD {
            record_poll(
                &mut s,
                Err(AgentError::Unreachable("x".into())),
                Instant::now(),
            );
        }
        assert!(view_for(&s)["error"]["kind"].is_null());

        // Pairing failure again, then the host recovers: no error, no tag.
        for _ in 0..FAILURE_THRESHOLD {
            record_poll(&mut s, Err(AgentError::CertificateChanged), Instant::now());
        }
        record_poll(&mut s, Ok(fixture()), Instant::now());
        let card = view_for(&s);
        assert!(card["error"].is_null(), "{card}");
    }

    /// A refusal to hand to `record_poll`, as the guard would for a LAN host.
    fn refused_error() -> AgentError {
        AgentError::PlainHttpRefused(agentclient::Refused::new(
            Some("agent.lan".into()),
            vec!["192.168.1.20".parse().unwrap()],
        ))
    }

    /// #461: the first refused poll is the only one that logs. Later refused
    /// polls say nothing, and a host that leaves the state and is refused
    /// again is logged again.
    #[test]
    fn a_refusal_logs_once_on_entry_and_again_only_after_it_clears() {
        let mut s = live_state();
        let refused = refused_error();
        let first = refusal_transition(&mut s, Some(&refused));
        let line = first.expect("entering the refused state logs");
        assert!(line.contains(&s.name), "{line}");
        assert!(line.contains("192.168.1.20"), "{line}");
        assert!(line.contains("agent.lan"), "{line}");
        for _ in 0..25 {
            assert_eq!(refusal_transition(&mut s, Some(&refused)), None);
        }
        // A success ends the state; the next refusal is a new entry.
        assert_eq!(refusal_transition(&mut s, None), None);
        assert!(refusal_transition(&mut s, Some(&refused)).is_some());
        // So does a different failure in between.
        let other = AgentError::Unreachable("x".into());
        assert_eq!(refusal_transition(&mut s, Some(&other)), None);
        assert!(refusal_transition(&mut s, Some(&refused)).is_some());
    }

    /// The same, through `record_poll` itself, which is what owns the flag.
    #[test]
    fn record_poll_tracks_the_refused_state_and_leaves_the_card_words_alone() {
        let mut s = live_state();
        record_poll(&mut s, Err(refused_error()), Instant::now());
        assert!(s.plain_refused);
        record_poll(&mut s, Ok(fixture()), Instant::now());
        assert!(!s.plain_refused);
        for _ in 0..FAILURE_THRESHOLD {
            record_poll(&mut s, Err(refused_error()), Instant::now());
        }
        assert!(s.plain_refused);
        assert_eq!(
            s.error_kind,
            Some(viewmodel::card::ERROR_KIND_PLAIN_HTTP_REFUSED)
        );
        assert_eq!(s.error, Some(refused_error().user_message()));
    }

    /// An address-less refusal (a name that resolved to nothing) and a literal
    /// host each read sensibly.
    #[test]
    fn the_log_line_names_a_literal_and_an_empty_answer() {
        let literal = agentclient::Refused::new(None, vec!["10.0.0.5".parse().unwrap()]);
        let line = refusal_log_line("nas", &literal);
        assert!(line.contains("nas") && line.contains("10.0.0.5"), "{line}");
        let empty = agentclient::Refused::new(Some("gone.example".into()), vec![]);
        let line = refusal_log_line("nas", &empty);
        assert!(line.contains("gone.example"), "{line}");
        assert!(line.contains("no addresses"), "{line}");
    }

    /// #461: a real client built with a known token, refused for real, and the
    /// line made from that refusal never holds the token.
    #[tokio::test]
    async fn the_log_line_never_contains_the_token() {
        const TOKEN: &str = "tok-461-do-not-log";
        let client = AgentClient::new("http://192.168.1.20:7878", TOKEN);
        let err = client.health().await.unwrap_err();
        let AgentError::PlainHttpRefused(refused) = &err else {
            panic!("expected a refusal, got {err:?}");
        };
        let line = refusal_log_line("nas", refused);
        assert!(line.contains("192.168.1.20"), "{line}");
        assert!(!line.contains(TOKEN), "{line}");
        assert!(!format!("{err:?}").contains(TOKEN));
    }

    /// The debounce applies to pairing failures like any other: the card keeps
    /// what it had until the streak means something, so the tag cannot appear
    /// ahead of the sentence it describes.
    #[test]
    fn the_tag_is_published_with_the_error_and_not_before() {
        let mut s = live_state();
        for _ in 0..FAILURE_THRESHOLD - 1 {
            record_poll(&mut s, Err(AgentError::CertificateChanged), Instant::now());
        }
        assert_eq!(s.error_kind, None);
        assert_eq!(s.error, None);
    }

    /// The point of reconciling instead of rebuilding: an edit to one host
    /// must leave every other host's task — and therefore its sparkline
    /// history, its failure streak, its last-success time — untouched.
    #[test]
    fn adding_a_host_keeps_every_existing_task() {
        let a = key(1, "http://10.0.0.1:7878");
        let b = key(2, "http://10.0.0.2:7878");
        let existing = vec![a.clone()];
        let desired = vec![a, b];
        assert_eq!(reconcile(&existing, &desired), vec![Some(0), None]);
    }

    #[test]
    fn removing_or_disabling_a_host_drops_only_that_task() {
        let a = key(1, "http://10.0.0.1:7878");
        let b = key(2, "http://10.0.0.2:7878");
        let c = key(3, "http://10.0.0.3:7878");
        let existing = vec![a.clone(), b, c.clone()];
        // `b` left the enabled set; the survivors keep their own tasks even
        // though their positions shifted.
        let plan = reconcile(&existing, &[a, c]);
        assert_eq!(plan, vec![Some(0), Some(2)]);
        // Index 1 is claimed by nobody, which is exactly what the caller
        // aborts.
        assert!(!plan.contains(&Some(1)));
    }

    /// A task polling the old address would keep reporting numbers under the
    /// right host's name — the worst shape of this bug, since the card looks
    /// fine. The endpoint is part of the key precisely so that cannot happen.
    #[test]
    fn moving_a_host_to_a_new_address_replaces_its_task() {
        let before = key(1, "http://10.0.0.1:7878");
        let after = key(1, "http://10.0.0.1:9000");
        assert_eq!(reconcile(&[before], &[after]), vec![None]);
    }

    #[test]
    fn an_unchanged_set_starts_nothing_and_stops_nothing() {
        let hosts = vec![
            key(1, "http://10.0.0.1:7878"),
            key(2, "http://10.0.0.2:7878"),
        ];
        assert_eq!(reconcile(&hosts, &hosts), vec![Some(0), Some(1)]);
    }

    #[test]
    fn a_first_reload_spawns_everything_and_an_emptied_set_keeps_nothing() {
        let a = key(1, "http://10.0.0.1:7878");
        assert_eq!(reconcile(&[], std::slice::from_ref(&a)), vec![None]);
        assert!(reconcile(std::slice::from_ref(&a), &[]).is_empty());
    }

    // MARK: the dumped fixtures the Playwright suite runs against

    #[test]
    fn the_single_host_dump_is_a_cockpit_payload_with_one_live_card() {
        let vm = dump_single(&Connection::Live);
        let cards = vm["hosts"].as_array().expect("hosts array");
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["connection"]["state"], "live");
        assert_eq!(vm["hostColumns"], 1);
        assert!(vm["empty"].is_null());
    }

    /// The multi-host fixture must actually be mixed — three live cards would
    /// let the frontend's per-card state handling regress unnoticed — and the
    /// local card must lead it, because that is where the live payload puts it.
    #[test]
    fn the_cockpit_dump_leads_with_the_local_card_then_three_remote_states() {
        let vm = stacked_dump(3.0 * HOST_CARD_MIN_WIDTH + 2.0 * SPACING, 3);
        let cards = vm["hosts"].as_array().expect("hosts array");
        assert_eq!(cards.len(), 4, "one local card plus three remotes");
        // Four cards, three columns' worth of width: the count is the grid's,
        // not the payload's.
        assert_eq!(vm["hostColumns"], 3);

        let states: Vec<&str> = cards
            .iter()
            .map(|c| c["connection"]["state"].as_str().expect("state"))
            .collect();
        assert_eq!(states, vec!["live", "live", "unreachable", "failed"]);

        let ids: Vec<&str> = cards
            .iter()
            .map(|c| c["id"].as_str().expect("id"))
            .collect();
        assert_eq!(ids, vec![local::CARD_ID, "ubu-01", "mac-mini", "nuc-spare"]);

        // The local card carries the em dashes the shipped one does where a
        // producer cannot answer — this fixture has no memory-pressure level
        // and no GPU — so the Playwright suite exercises that rule against
        // Rust's own output.
        assert_eq!(cards[0]["pressureText"], "Pressure: —");
        assert_eq!(cards[0]["gpuValue"], "—");
        assert_eq!(cards[0]["vramText"], "VRAM: —");
        // …and everything the sampler *did* measure is still a number.
        assert_eq!(cards[0]["cpuValue"], "22%");
        assert_eq!(cards[0]["diskRead"], "3.2 MB/s");

        // The same payload at a narrow width is the stacked fixture -- same
        // cards, one column, so the frontend's grid can be tested both ways
        // against numbers Rust produced.
        assert_eq!(stacked_dump(1000.0, 3)["hostColumns"], 1);

        // The same cards, the same width, and the tabs preference: the fixture
        // the Playwright suite drives the tab bar with. If this ever stopped
        // producing one, that suite would be asserting against a stacked grid
        // and passing.
        let tabs = dump_cockpit(1000.0, 3, HostOverflowMode::Tabs);
        assert_eq!(tabs["hostColumns"], 1);
        assert_eq!(
            tabs["hostTabs"]["tabs"]
                .as_array()
                .expect("the tabs fixture must carry a tab bar")
                .len(),
            4,
            "one tab per card, the local one included"
        );

        // …and no *remote* hosts at all is the unconfigured cockpit: the local
        // card still leads it, because the dump has This machine added.
        let none = stacked_dump(1000.0, 0);
        let cards = none["hosts"].as_array().expect("hosts array");
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["id"], local::CARD_ID);
        assert_eq!(
            none["empty"]["message"],
            "No hosts configured. Add This machine or a remote host in Settings → Sources."
        );
    }

    /// The fixture must reproduce byte-for-byte on any machine, or the
    /// Playwright suite is asserting against whatever the dumping box happened
    /// to be doing.
    #[test]
    fn the_local_fixture_card_does_not_vary_per_run() {
        assert_eq!(dump_local_card(), dump_local_card());
        assert_eq!(dump_local_card()["hostName"], "mac-studio");
    }

    /// The showcase carries both plans (and Copilot's) on the AI Usage tile and the Vercel
    /// reading on Usage (#685): the plan condition in `dump_plan_inputs` must
    /// hold for `Showcase`, or the README's full image silently loses its plan
    /// rows.
    #[test]
    fn the_showcase_dumps_have_each_plan_and_three_providers() {
        let ai_usage = dump_ai_usage(usage::Fixture::Showcase, false);
        // Claude's, Codex's, Copilot's and Antigravity's own-limit rows.
        assert_eq!(ai_usage["plans"].as_array().expect("plans").len(), 4);
        let usage = dump_usage(usage::Fixture::Showcase, false, SHOWCASE_USAGE_QUOTA);
        assert_eq!(usage["providers"].as_array().expect("providers").len(), 3);
    }

    /// The showcase is what solador.app and the README show, and its claim is
    /// the product's: a grid where exactly one thing is not right. Held here
    /// rather than eyeballed in a PNG, so a fixture edit that adds a second
    /// anomaly — or loses the first — fails a test instead of shipping a
    /// screenshot that contradicts the copy beside it.
    ///
    /// Attention and colour are separate rules (a running build is amber and
    /// needs no attention), so both are checked: one attention source, and no
    /// amber or red anywhere but the failing repo's row.
    #[test]
    fn the_showcase_dashboard_has_exactly_one_tile_out_of_true() {
        let vm = dump_showcase_dashboard();
        assert_eq!(
            vm,
            dump_showcase_dashboard(),
            "the fixture must not vary per run"
        );

        let attention = vm["attention"].as_array().expect("attention list");
        assert_eq!(attention.len(), 1, "{attention:?}");
        assert_eq!(attention[0]["source"], "ghWorkflows");

        let warm = [
            Value::from(viewmodel::color::hex(viewmodel::color::RED)),
            Value::from(viewmodel::color::hex(viewmodel::color::AMBER)),
        ];
        let flagged: Vec<String> = vm["sources"]
            .as_array()
            .expect("sources")
            .iter()
            .flat_map(|source| {
                source["rows"]
                    .as_array()
                    .expect("rows")
                    .iter()
                    .filter(|row| {
                        row["attention"] == true
                            || warm.contains(&row["color"])
                            || warm.contains(&row["valueColor"])
                    })
                    .map(move |row| format!("{}/{}", source["id"], row["id"]))
            })
            .collect();
        assert_eq!(flagged, vec![r#""ghWorkflows"/"acme/gadget""#]);
    }

    /// The settings fixture must be stable across dumps (ids the Playwright
    /// suite can address) and mixed (both sides of every badge), or the specs
    /// it drives are only ever exercising one branch.
    #[test]
    fn the_settings_dump_is_stable_and_covers_both_sides_of_every_badge() {
        let vm = dump_settings();
        assert_eq!(vm, dump_settings(), "the fixture must not vary per run");

        let rows = vm["hosts"]["rows"].as_array().expect("host rows");
        assert_eq!(rows.len(), 3);
        // (#489) The Playwright suite paints these three: behind (amber), at
        // the newest verified release, and a host that has reported nothing.
        let states: Vec<&str> = rows
            .iter()
            .map(|row| row["agentRelease"]["state"].as_str().expect("state"))
            .collect();
        assert_eq!(states, ["behind", "up-to-date", "host-unknown"]);
        assert_eq!(rows[0]["tokenStored"], true);
        assert_eq!(rows[0]["enabled"], true);
        assert_eq!(rows[1]["tokenStored"], false);
        assert_eq!(rows[1]["enabled"], false);

        assert!(vm["github"].is_null(), "the GitHub tab stays retired");
        assert!(vm["azure"].is_null(), "Azure Cost has no tab of its own");

        // Both states of the org list, same rule as the account badges below:
        // one account watching an org, one watching none.
        let account_rows = vm["accounts"]["rows"].as_array().expect("account rows");
        assert!(account_rows
            .iter()
            .any(|row| row["orgs"] == serde_json::json!(["acme"])));
        assert!(account_rows
            .iter()
            .any(|row| row["orgs"] == serde_json::json!([])));

        // Both homes a repo can have, for the reason the rules fixture below
        // carries every action: the Playwright suite must not be able to pass
        // against a payload that quietly lost one of them. The Portfolio tab
        // retired into the Accounts tab, so the two readings are "under a
        // card" and "in the unattributed section".
        assert!(account_rows.iter().any(|row| row["repos"]
            .as_array()
            .is_some_and(|repos| !repos.is_empty())));
        assert!(
            !vm["accounts"]["unattributed"]
                .as_array()
                .expect("unattributed rows")
                .is_empty(),
            "the fixture must carry an orphaned repo"
        );
        assert!(vm["portfolio"].is_null(), "the Portfolio tab stays retired");
        assert_eq!(
            vm["accounts"]["accountOptions"]
                .as_array()
                .expect("picker options")
                .len(),
            dump_accounts().len() + 1,
            "every account, plus the unattributed state"
        );
    }

    /// The rules half of the same fixture, and for the same reason: the
    /// Playwright suite must not be able to pass against a payload that
    /// quietly lost the rendering it claims to exercise. Between them these
    /// rows carry every action, both sides of the Collapse-only fields, an
    /// expectation set and unset, an unscoped rule, and a scope naming a host
    /// that is not configured.
    #[test]
    fn the_containers_fixture_covers_every_rule_rendering_the_editor_has() {
        let rows = dump_containers(false)["ruleEditor"]["rows"]
            .as_array()
            .expect("rule rows")
            .clone();

        let actions: Vec<&str> = rows
            .iter()
            .map(|row| row["action"].as_str().expect("action"))
            .collect();
        for action in store::ContainerRuleAction::ALL {
            assert!(
                actions.contains(&action.as_str()),
                "no {} rule in the fixture",
                action.as_str()
            );
        }

        // Collapse-only fields show for Collapse and for nothing else.
        for row in &rows {
            assert_eq!(
                row["collapseOnly"],
                row["action"] == "collapse",
                "collapseOnly disagrees with the action on {row}"
            );
        }

        // The expected-count field, both ways: a set expectation is a string
        // (never a number), and an unset one is empty (never "0").
        assert!(
            rows.iter().any(|row| row["expected"] == "4"),
            "no rule carries an expected count"
        );
        assert!(
            rows.iter().any(|row| row["expected"] == ""),
            "every rule carries an expected count"
        );

        // An unscoped rule, a scoped one, and one whose host no longer exists —
        // the case `rule_host_options` grows an extra option for, and the one
        // where a picker renders blank if it doesn't.
        assert!(rows.iter().any(|row| row["host"] == ""), "none unscoped");
        let orphan = rows
            .iter()
            .find(|row| row["host"] == "retired-box")
            .expect("no orphaned host scope in the fixture");
        let options: Vec<&str> = orphan["hostOptions"]
            .as_array()
            .expect("host options")
            .iter()
            .map(|option| option["value"].as_str().expect("value"))
            .collect();
        assert!(
            options.contains(&"retired-box"),
            "the orphaned scope is missing from its own picker: {options:?}"
        );
    }

    /// The Playwright suite renders the Services tab from this fixture, so a
    /// fixture that quietly lost one of the row's two states would leave that
    /// half of the tab covered by nothing at all.
    #[test]
    fn the_settings_fixture_covers_both_states_of_a_status_vendor_row() {
        let rows = dump_settings()["services"]["rows"]
            .as_array()
            .expect("vendor rows")
            .clone();
        assert!(
            rows.iter().any(|row| row["enabled"] == true),
            "no watched vendor in the fixture"
        );
        assert!(
            rows.iter().any(|row| row["enabled"] == false),
            "no paused vendor in the fixture"
        );
        for row in &rows {
            // Both halves of the component reach the row: the id it is polled
            // by is the identity the delete button addresses, and the label is
            // what the operator recognises.
            assert!(row["id"].as_str().is_some_and(|id| !id.is_empty()), "{row}");
            assert!(
                row["component"].as_str().is_some_and(|c| !c.is_empty()),
                "{row}"
            );
        }
    }

    /// The Playwright suite renders the Accounts tab from this fixture, so it
    /// has to carry both sides of the credential badge *and* both sides of the
    /// removal prompt — a fixture where every account looks alike leaves half
    /// the tab covered by nothing.
    #[test]
    fn the_settings_fixture_covers_both_states_of_an_account_row() {
        let view = dump_settings();
        let rows = view["accounts"]["rows"]
            .as_array()
            .expect("account rows")
            .clone();
        let steps: Vec<Value> = view["connections"]["rows"]
            .as_array()
            .expect("source rows")
            .iter()
            .filter(|row| row["kind"] == "account")
            .map(|row| row["walk"].clone())
            .collect();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter().any(|row| row["stored"] == true),
            "no account with a token in the fixture"
        );
        assert!(
            rows.iter().any(|row| row["stored"] == false),
            "no account without a token in the fixture"
        );
        assert!(
            steps.iter().any(|walk| walk["removeHelp"].is_string()),
            "no account whose removal would orphan a repo"
        );
        assert!(
            steps.iter().any(|walk| walk["removeHelp"].is_null()),
            "no account whose removal costs nothing"
        );
    }

    /// The badge reads the item the account *names*, not the one its id would
    /// derive. The account `migrate_v1_to_v2` mints still points at the v1
    /// `github_access_token` item, and probing `vendor-<uuid>` for it would
    /// report "No token" over a token sitting right there.
    #[test]
    fn the_account_badge_reads_the_credential_item_the_account_names() {
        let migrated = VendorAccount::new(
            VendorKind::GitHub,
            "migrated",
            SecretKey::GitHubAccessToken.account(),
        );
        let own = VendorAccount {
            secret_account: SecretKey::VendorToken(Uuid::from_u128(7)).account(),
            id: Uuid::from_u128(7),
            ..VendorAccount::new(VendorKind::GitHub, "own", "")
        };
        let stranger = VendorAccount::new(VendorKind::GitHub, "stranger", "vendor-somebody-else");

        let credentials = MemoryCredentialStore::default();
        credentials
            .set_secret(SecretKey::GitHubAccessToken, "ghp_legacy")
            .expect("store the legacy token");
        credentials
            .set_secret(SecretKey::VendorToken(own.id), "ghp_own")
            .expect("store the account's own token");

        let stored = stored_secrets(
            &credentials,
            &[],
            &[migrated.clone(), own.clone(), stranger.clone()],
        );
        assert_eq!(stored.account_key(migrated.id), settings::StoredKey::Stored);
        assert_eq!(stored.account_key(own.id), settings::StoredKey::Stored);
        assert_eq!(
            stored.account_key(stranger.id),
            settings::StoredKey::Absent,
            "an item name this build cannot resolve must not read as a stored token"
        );
    }

    /// A failed read is `Unread` on the account's steps, not "no token": the
    /// badge set stays the weaker claim, and an item name this build cannot
    /// resolve is `Absent`, so the repair path still asks for a token.
    #[test]
    fn an_unreadable_credential_store_reads_as_unread_for_the_account_steps() {
        let own = VendorAccount {
            secret_account: SecretKey::VendorToken(Uuid::from_u128(9)).account(),
            id: Uuid::from_u128(9),
            ..VendorAccount::new(VendorKind::GitHub, "own", "")
        };
        let stray = VendorAccount::new(VendorKind::GitHub, "stray", "vendor-somebody-else");
        let stored = stored_secrets(
            &UnreadableCredentialStore,
            &[],
            &[own.clone(), stray.clone()],
        );
        assert_eq!(stored.account_key(own.id), settings::StoredKey::Unread);
        assert_eq!(stored.account_key(stray.id), settings::StoredKey::Absent);
    }

    #[test]
    fn the_dump_flags_override_their_defaults() {
        let args: Vec<String> = [
            "app",
            "--dump-cockpit",
            "out.json",
            "--width",
            "1000",
            "--hosts",
            "0",
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        assert_eq!(value_flag(&args, "--width", 2732.0), 1000.0);
        assert_eq!(value_flag(&args, "--hosts", 3), 0);

        let bare: Vec<String> = ["app", "--dump-cockpit", "out.json"]
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(value_flag(&bare, "--width", 2732.0), 2732.0);
        assert_eq!(value_flag(&bare, "--hosts", 3), 3);
    }
}
