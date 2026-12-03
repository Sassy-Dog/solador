//! The Containers / VMs panel: local runtimes plus every remote agent's
//! `/v1/containers`, grouped by host, with a standing presence row for the
//! ephemeral entities that recycle out of discovery between jobs.
//!
//! Port of `ContainersPanel` and the
//! services beneath it. Same discipline as `crate::settings` and
//! `crates/viewmodel`: **every string and colour the panel paints is made
//! here**, so the frontend only lays them out and cannot invent a label the
//! original app never had.
//!
//! The rules-editing UI is deliberately *not* in this slice (the original keeps it in
//! Settings → Hosts): the engine and its seeds ship now, editing follows.

pub mod group;
pub mod local;
pub mod parse;
pub mod presence;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};
use store::{
    records_for_host, ContainerGroupRule, ContainerPresenceRecord, DEFAULT_GRACE_SECS,
    LOCAL_HOST_SCOPE,
};
use viewmodel::cockpit::PanelKind;
use viewmodel::color;

use group::{DisplayRow, Partition};
use parse::{LocalRuntime, MergeOutcome};

/// The shortest window without a successful local poll before the footer says
/// so: `PanelStatusFooter(..., staleAfter: 30)` in the original, and exactly
/// what the 10s default cadence has always had. It is a floor now, not the
/// window: see [`stale_after_for_cadence`].
pub const MIN_STALE_AFTER_SECS: u64 = 30;

/// The staleness window for a Containers panel polling every `cadence_secs`:
/// 2.5 cycles (the multiplier `panel::stale_after_for_cadence` uses, so one
/// missed pass is not yet a warning), never under [`MIN_STALE_AFTER_SECS`].
///
/// Not the shared function, whose 150s floor would loosen detection five-fold
/// at the 10s default (#633). At 10s and at the 5s floor this is the 30s it has
/// always been; at 60s it is 150s, so a healthy poll is never stale between
/// two passes at any cadence the operator can set (there is no ceiling).
#[must_use]
pub fn stale_after_for_cadence(cadence_secs: u64) -> u64 {
    cadence_secs
        .saturating_mul(5)
        .div_ceil(2)
        .max(MIN_STALE_AFTER_SECS)
}

/// Poll cadence for containers, local and remote alike — the original's
/// `LocalContainerService.start(interval: 10)` and the remote container task's
/// own 10s loop. Deliberately slower than the 1s metrics tick: a container
/// list changes on human timescales, and `docker ps` is a process spawn.
///
/// **`containers_loop` no longer reads this.** Since #301 the cadence comes
/// from the store, and these ten seconds are its *default*, declared in
/// `store::settings::PanelInterval::spec` — the only place that can hold it,
/// since `crates/store` cannot import this crate. What stays here is this
/// source's own recommendation, the role `azurecost::POLL_INTERVAL` plays for
/// the cost export, and `cfg(test)` because the mirror test is now its only
/// reader: editing this number moves no cadence, it makes the test say the two
/// have parted.
#[cfg(test)]
pub const POLL_INTERVAL_SECS: u64 = 10;

/// The sentence before the first `docker ps` has returned.
///
/// Not "no containers detected", which is a finding. This panel starts with
/// every list empty, so until a pass completes those empties are the absence of
/// a measurement rather than a measurement of absence.
pub const LOADING_MESSAGE: &str = "looking for containers…";

/// Neither this machine nor any host is added, so there is nothing to look at.
fn no_machine_message() -> String {
    use crate::settings::{ADD_SOURCE_LABEL, OPEN_LABEL, SOURCES_LABEL};
    format!(
        "No machine to look at \u{2014} add one in \
         {OPEN_LABEL} \u{2192} {SOURCES_LABEL} \u{2192} {ADD_SOURCE_LABEL}"
    )
}

/// Seconds since the UNIX epoch — [`crate::panel::now_unix`], re-exported here
/// because this panel's callers already reach for it under this name.
pub use crate::panel::now_unix;

/// Everything the panel renders from, and the memory that survives one bad
/// poll.
///
/// The clocks in here are wall-clock unix seconds rather than `Instant`s
/// because they are compared against presence records that outlive the
/// process.
#[derive(Debug, Default)]
pub struct ContainersState {
    /// This machine's containers, merged across runtimes (fresh + retained).
    local: Vec<wire::Container>,
    /// Runtimes actually installed here. Empty means "no container runtimes",
    /// which is a different sentence from "no containers".
    detected: Vec<LocalRuntime>,
    /// Per-runtime last-known lists, so one failing tool cannot blank its rows.
    last_known: BTreeMap<LocalRuntime, Vec<wire::Container>>,
    /// When the local poll last *completed*, whether or not it learned
    /// anything. `None` means no pass has run, which is what separates "there
    /// are no containers" from "we have not looked".
    local_last_updated: Option<u64>,
    /// When the local poll last completed **without a failing runtime**.
    ///
    /// Separate from `local_last_updated` because [`crate::panel::status_footer`]
    /// renders its argument as `last ok {age}`. Feeding it "when we last looked"
    /// made a Docker that had never once answered report
    /// `⚠ couldn't read docker · last ok 0s ago` (now `⚠ this machine: docker exited with
    /// an error`) — a reassurance about a reading that never happened.
    local_last_success: Option<u64>,
    local_error: Option<String>,
    /// This machine is not a source, so it has no section.
    local_is_off: bool,
    /// Hosts the last pass was told about. Not `remote.len()`, which holds only
    /// the ones that have answered.
    configured_hosts: usize,
    /// Remote sections, keyed by host name and only ever written on a
    /// *successful* fetch — a failed poll leaves the previous list in place
    /// rather than emptying the section (`RemoteHostsCoordinator`, the original).
    remote: BTreeMap<String, Vec<wire::Container>>,
    /// Per-section last **successful** poll. In-memory only, exactly as in
    /// The original: after a relaunch no absent row appears until we have actually
    /// looked at that host again, so a restart cannot manufacture an alarm.
    last_success: BTreeMap<String, u64>,
}

impl ContainersState {
    pub fn new() -> Self {
        Self::default()
    }

    /// The last-known lists to feed the next local merge.
    pub fn last_known(&self) -> BTreeMap<LocalRuntime, Vec<wire::Container>> {
        self.last_known.clone()
    }

    /// This machine is not a source, so it has no section and keeps nothing.
    /// Counts as having looked: off is an answer, and a panel waiting on a first
    /// local pass would say it is looking for as long as the source stays off.
    pub fn local_off(&mut self, now: u64) {
        self.local_is_off = true;
        self.local = Vec::new();
        self.last_known = BTreeMap::new();
        self.detected = Vec::new();
        self.local_error = None;
        self.local_last_success = None;
        self.local_last_updated = Some(now);
        self.last_success.remove(LOCAL_HOST_SCOPE);
    }

    /// Records one local discovery pass.
    pub fn apply_local(&mut self, detected: Vec<LocalRuntime>, outcome: MergeOutcome, now: u64) {
        self.local_is_off = false;
        self.local_error = outcome.error_message();
        self.local = outcome.merged;
        self.last_known = outcome.last_known;
        self.detected = detected;
        // Set on every pass, failures included: this is "when we last looked",
        // and it is what tells the panel it may speak at all.
        self.local_last_updated = Some(now);
        // …and this one only when every runtime answered, because the footer
        // renders it as "last ok". A pass where docker failed is not an ok.
        if self.local_error.is_none() {
            self.local_last_success = Some(now);
        }
    }

    /// Records one host's successful container fetch.
    pub fn apply_remote(&mut self, host: String, containers: Vec<wire::Container>) {
        self.remote.insert(host, containers);
    }

    /// Advances a section's successful-poll clock. Absent entities age against
    /// this, so it must only ever be called for a poll that actually heard
    /// something.
    pub fn advance_clock(&mut self, host: &str, now: u64) {
        self.last_success.insert(host.to_owned(), now);
    }

    /// Drops sections (and their clocks) for hosts that are no longer
    /// configured, so a removed host cannot leave a ghost section behind.
    pub fn retain_hosts(&mut self, configured: &BTreeSet<String>) {
        self.configured_hosts = configured.len();
        self.remote.retain(|host, _| configured.contains(host));
        self.last_success
            .retain(|host, _| host == LOCAL_HOST_SCOPE || configured.contains(host));
    }
}

/// One host section, ready to render.
struct Section<'a> {
    host: &'a str,
    containers: &'a [wire::Container],
    /// Only the local section can have *no runtimes at all*; a remote agent
    /// that answered has some, by construction.
    no_runtimes: bool,
}

/// The whole panel payload.
///
/// `now` is the wall clock at render time — the footer's staleness is measured
/// against it, while every *presence* clock is a last-successful-poll time
/// from [`ContainersState`], never this. `cadence_secs` is the operator's
/// Containers cadence *as the store holds it now*, read by the caller at render
/// time: it sets the footer's staleness window ([`stale_after_for_cadence`]).
pub fn view(
    state: &ContainersState,
    rules: &[ContainerGroupRule],
    presence: &BTreeMap<String, ContainerPresenceRecord>,
    now: u64,
    cadence_secs: u64,
) -> Value {
    let mut sections = Vec::new();
    if !state.local_is_off {
        sections.push(Section {
            host: LOCAL_HOST_SCOPE,
            containers: &state.local,
            no_runtimes: state.detected.is_empty(),
        });
    }
    sections.extend(state.remote.iter().map(|(host, containers)| Section {
        host,
        containers,
        no_runtimes: false,
    }));

    let mut rendered = Vec::new();
    let mut missing = 0;
    for section in &sections {
        let partition = group::partition(
            section.containers,
            rules,
            section.host,
            &records_for_host(presence, section.host),
            state.last_success.get(section.host).copied(),
            DEFAULT_GRACE_SECS,
        );
        missing += partition.missing_count();
        rendered.push(section_view(section, &partition));
    }

    // Before the first pass this panel has looked at nothing, so it cannot
    // report that there is nothing — it used to open on "no containers
    // detected" on a machine running twenty of them, because every list starts
    // empty and `empty` never asked whether a poll had happened.
    let looked = state.local_last_updated.is_some();

    // "Nothing here" is one sentence, not an empty grid: an unconfigured panel
    // and a broken one must not look the same.
    let empty = looked
        && state.detected.is_empty()
        && state.local.is_empty()
        && state.remote.values().all(|list| list.is_empty());

    json!({
        "id": PanelKind::Containers.id(),
        "title": PanelKind::Containers.title(),
        // No counts before the first pass: "0 total · 0 up · 0 stopped" is three
        // measurements nobody took. Same rule as the Usage panel's empty
        // trailing string.
        "trailing": if looked { json!(trailing_label(state, missing)) } else { json!("") },
        "empty": match (looked, empty) {
            (false, _) => json!({ "message": LOADING_MESSAGE }),
            (true, true) if state.local_is_off && state.configured_hosts == 0 => {
                json!({ "message": no_machine_message() })
            }
            (true, true) => json!({ "message": "no containers detected" }),
            (true, false) => Value::Null,
        },
        // Sections are dropped entirely in the empty case, matching the original
        // panel: one sentence, not a stack of empty host headings.
        "sections": if empty || !looked { json!([]) } else { json!(rendered) },
        "footer": footer(
            state.local_last_success,
            state.local_error.as_deref(),
            now,
            cadence_secs,
        ),
        // Drives the frontend's refresh cadence while the panel fills in.
        "loading": !looked,
    })
}

/// One host section: its heading, its rows, and the sentence that replaces
/// them when there are none.
fn section_view(section: &Section<'_>, partition: &Partition) -> Value {
    let rows = partition.display_rows();
    let empty = rows.is_empty().then(|| {
        json!({
            "message": if section.no_runtimes { "no container runtimes" } else { "no containers" },
        })
    });

    // Entity rows first, then the rule-driven aggregates — which render even
    // in an "empty" section, because a configured collapse rule is a standing
    // row and `×0` is the fact worth showing.
    let mut row_values: Vec<Value> = rows.iter().map(entity_row).collect();
    row_values.extend(partition.aggregates.iter().map(aggregate_row));

    json!({
        "host": section.host,
        "label": section.host.to_uppercase(),
        "empty": empty.unwrap_or(Value::Null),
        "rows": row_values,
    })
}

/// A present container/VM, or the standing row of one that should be here.
fn entity_row(row: &DisplayRow) -> Value {
    match row {
        DisplayRow::Present(container) => {
            let tint = if container.is_running {
                color::GREEN
            } else {
                color::MUTED
            };
            row_value(
                "present",
                &container.name,
                Some(runtime_label(&container.runtime)),
                tint,
                &container.status_text,
                tint,
            )
        }
        DisplayRow::Absent(absent) => {
            let tint = if absent.state.is_missing() {
                color::RED
            } else {
                color::AMBER
            };
            row_value(
                "absent",
                &absent.name,
                absent.runtime.as_deref().map(runtime_label),
                tint,
                &absent.state.label(),
                tint,
            )
        }
    }
}

/// One collapsed group: the match count sits in the name, the running count
/// where a container's status text would be.
fn aggregate_row(aggregate: &group::Aggregate) -> Value {
    let dot = if aggregate.is_short() {
        color::AMBER
    } else if aggregate.running > 0 {
        color::GREEN
    } else {
        color::MUTED
    };
    let status_tint = if aggregate.running > 0 {
        color::GREEN
    } else {
        color::MUTED
    };
    row_value(
        "aggregate",
        &format!("{} {}", aggregate.label, aggregate.count_text()),
        aggregate.dominant_runtime.as_deref().map(runtime_label),
        dot,
        &format!("{} running", aggregate.running),
        status_tint,
    )
}

fn row_value(
    kind: &str,
    name: &str,
    runtime: Option<String>,
    dot: u32,
    status: &str,
    status_color: u32,
) -> Value {
    json!({
        "kind": kind,
        "attention": dot == color::RED || (kind == "aggregate" && dot == color::AMBER),
        "name": name,
        "runtime": runtime,
        "dotColor": color::hex(dot),
        "status": status,
        "statusColor": color::hex(status_color),
    })
}

/// The runtime tag under a row's name.
///
/// Lower-cased rather than mapped through an enum: the original renders
/// `displayName.lowercased()`, which for docker/podman/tart is the raw value —
/// and a runtime this build has never heard of (an agent taught a new one)
/// must render as itself rather than disappear.
fn runtime_label(runtime: &str) -> String {
    runtime.to_lowercase()
}

/// `"12 total · 5 up · 7 stopped"`, plus `" · 1 missing"` when something
/// expected is absent beyond grace.
///
/// The totals count **everything the runtimes reported**, including containers
/// a rule hid or collapsed — cruft building up (unreaped VMs, exited job
/// containers) has to stay visible in the numbers even once it is out of the
/// rows. Missing entities get their own count because they are exactly what
/// the totals can no longer see.
fn trailing_label(state: &ContainersState, missing: usize) -> String {
    let total = state.local.len() + state.remote.values().map(Vec::len).sum::<usize>();
    let running = state.local.iter().filter(|c| c.is_running).count()
        + state
            .remote
            .values()
            .flatten()
            .filter(|c| c.is_running)
            .count();
    let mut label = format!("{total} total · {running} up · {} stopped", total - running);
    if missing > 0 {
        label.push_str(&format!(" · {missing} missing"));
    }
    label
}

/// The panel's refresh-health line, or `Null` when it is healthy and fresh.
///
/// The ladder itself is [`crate::panel::status_footer`], shared with the
/// GitHub Runners panel; all this adds is *this* panel's staleness window.
///
/// Local-only, matching the original: the original panel footer watches
/// `LocalContainerService`, and a remote host's reachability is the Hosts
/// panel's story to tell, told there with its own error card.
fn footer(last_updated: Option<u64>, error: Option<&str>, now: u64, cadence_secs: u64) -> Value {
    crate::panel::status_footer(
        last_updated,
        error,
        now,
        stale_after_for_cadence(cadence_secs),
    )
}

/// A populated state, for the offline fixtures the Playwright suite renders
/// against (`--dump-containers`) and for the tests below.
///
/// Hand-built rather than polled, so it is byte-stable across regenerations
/// and covers the states a real machine will not reliably produce on demand:
/// a collapsed group, an expected-but-absent VM in both presence states, and a
/// remote section beside the local one.
pub fn fixture_state(
    now: u64,
) -> (
    ContainersState,
    Vec<ContainerGroupRule>,
    BTreeMap<String, ContainerPresenceRecord>,
) {
    use store::{presence_key, ContainerRuleAction};

    let container = |name: &str, status: &str, running: bool, runtime: &str| wire::Container {
        name: name.to_owned(),
        status_text: status.to_owned(),
        is_running: running,
        runtime: runtime.to_owned(),
        image: None,
    };

    let mut state = ContainersState::new();
    state.detected = vec![LocalRuntime::Docker, LocalRuntime::Tart];
    state.local = vec![
        container("acme-db", "Up 3 hours", true, "docker"),
        container("acme-cache", "Exited (0) 2 minutes ago", false, "docker"),
        container("vm-2", "running", true, "tart"),
    ];
    state.local_last_updated = Some(now);
    state.advance_clock(LOCAL_HOST_SCOPE, now);

    state.apply_remote(
        "ubu-01".to_owned(),
        vec![
            container("acme-ci-runner-1", "Up 12 minutes", true, "podman"),
            container(
                "acme-ci-runner-2",
                "Exited (0) 1 minute ago",
                false,
                "podman",
            ),
            container("postgres", "Up 6 days", true, "podman"),
        ],
    );
    state.advance_clock("ubu-01", now);

    let rules = vec![
        ContainerGroupRule::new(
            "acme-ci-runner-*",
            "ghr runners",
            ContainerRuleAction::Collapse,
        )
        .on_host("ubu-01"),
        ContainerGroupRule::new("vm-*", "", ContainerRuleAction::Expect).on_host(LOCAL_HOST_SCOPE),
    ];

    let presence = BTreeMap::from([
        (
            presence_key(LOCAL_HOST_SCOPE, "vm-1"),
            ContainerPresenceRecord {
                last_seen: now - 40,
                runtime: Some("tart".to_owned()),
            },
        ),
        (
            presence_key(LOCAL_HOST_SCOPE, "vm-3"),
            ContainerPresenceRecord {
                last_seen: now - 720,
                runtime: Some("tart".to_owned()),
            },
        ),
    ]);

    (state, rules, presence)
}

/// The marketing counterpart of [`fixture_state`] (`--dump-containers
/// --showcase`): the same machines and the same collapsed runner group, minus
/// the expected-VM rule whose absences are the e2e fixture's red and amber rows.
///
/// Derived from [`fixture_state`] rather than built twice, so the two cannot
/// drift apart on anything but the one difference this names.
pub fn showcase_state(
    now: u64,
) -> (
    ContainersState,
    Vec<ContainerGroupRule>,
    BTreeMap<String, ContainerPresenceRecord>,
) {
    let (state, rules, _presence) = fixture_state(now);
    let rules = rules
        .into_iter()
        .filter(|rule| rule.action != store::ContainerRuleAction::Expect)
        .collect();
    (state, rules, BTreeMap::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use parse::ReadFailure;

    const NOW: u64 = 1_700_000_000;

    fn container(name: &str, running: bool) -> wire::Container {
        wire::Container {
            name: name.to_owned(),
            status_text: if running { "Up 2 hours" } else { "Exited (0)" }.to_owned(),
            is_running: running,
            runtime: "docker".to_owned(),
            image: None,
        }
    }

    fn rows(section: &Value) -> &Vec<Value> {
        section["rows"].as_array().expect("rows")
    }

    fn fixture_view() -> Value {
        let (state, rules, presence) = fixture_state(NOW);
        view(&state, &rules, &presence, NOW, POLL_INTERVAL_SECS)
    }

    /// A state whose local pass has completed and found no runtimes at all.
    ///
    /// The distinction most of these tests need: `ContainersState::new()` is the
    /// frame *before* anyone ran `docker ps`, and it deliberately no longer
    /// renders any finding.
    fn looked() -> ContainersState {
        let mut state = ContainersState::new();
        state.apply_local(vec![], parse::merge(vec![], BTreeMap::new()), NOW);
        state
    }

    /// Off is a finished answer, not a first pass that never lands, or the
    /// panel would say it is looking for as long as the source is off.
    #[test]
    fn with_this_machine_off_the_panel_is_not_looking_and_has_no_local_section() {
        let (mut state, rules, presence) = fixture_state(NOW);
        state.apply_remote("hostA".to_owned(), vec![]);
        state.local_off(NOW);
        let payload = view(&state, &rules, &presence, NOW, POLL_INTERVAL_SECS);
        assert_eq!(payload["loading"], false);
        let hosts: Vec<&str> = payload["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["host"].as_str().unwrap())
            .collect();
        assert!(!hosts.contains(&LOCAL_HOST_SCOPE), "{hosts:?}");
        assert!(payload["footer"].is_null(), "{}", payload["footer"]);
    }

    /// With nothing to look at, the sentence is the setup instruction rather
    /// than a measurement of a machine nobody asked it to look at.
    #[test]
    fn with_no_machine_at_all_the_panel_says_where_to_add_one() {
        let mut state = ContainersState::new();
        state.local_off(NOW);
        let payload = view(&state, &[], &BTreeMap::new(), NOW, POLL_INTERVAL_SECS);
        assert_eq!(payload["empty"]["message"], no_machine_message());
    }

    /// Adding it back starts from the next pass, with nothing stale in hand.
    #[test]
    fn a_local_pass_brings_the_section_back() {
        let mut state = looked();
        state.local_off(NOW);
        state.apply_local(vec![], parse::merge(vec![], BTreeMap::new()), NOW);
        let payload = view(&state, &[], &BTreeMap::new(), NOW, POLL_INTERVAL_SECS);
        assert_eq!(payload["empty"]["message"], "no containers detected");
    }

    /// The reported bug: every list starts empty, so the panel used to open on a
    /// confident "no containers detected" — on a machine running twenty of them
    /// — before the first `docker ps` had returned.
    #[test]
    fn a_panel_that_has_not_looked_yet_says_so_rather_than_reporting_nothing() {
        let payload = view(
            &ContainersState::new(),
            &[],
            &BTreeMap::new(),
            NOW,
            POLL_INTERVAL_SECS,
        );
        assert_eq!(payload["empty"]["message"], LOADING_MESSAGE);
        assert_eq!(payload["loading"], true);
        assert!(payload["sections"].as_array().expect("sections").is_empty());
        assert_eq!(
            payload["trailing"], "",
            "0 total · 0 up · 0 stopped is three measurements nobody took"
        );
        assert_eq!(payload["footer"], Value::Null, "nothing to be stale yet");
    }

    #[test]
    fn an_unconfigured_panel_says_so_instead_of_rendering_nothing() {
        let payload = view(&looked(), &[], &BTreeMap::new(), NOW, POLL_INTERVAL_SECS);
        assert_eq!(payload["empty"]["message"], "no containers detected");
        assert_eq!(payload["loading"], false, "we looked; this is not loading");
        assert!(payload["sections"].as_array().expect("sections").is_empty());
        assert_eq!(payload["trailing"], "0 total · 0 up · 0 stopped");
    }

    #[test]
    fn a_machine_with_no_runtimes_reads_differently_from_one_with_no_containers() {
        // No runtimes at all, but a remote host is reporting: the local
        // section still renders, and it must say which of the two it is.
        let mut state = looked();
        state.apply_remote("ubu-01".to_owned(), vec![container("web", true)]);
        let payload = view(&state, &[], &BTreeMap::new(), NOW, POLL_INTERVAL_SECS);
        let sections = payload["sections"].as_array().expect("sections");
        assert_eq!(sections[0]["host"], LOCAL_HOST_SCOPE);
        assert_eq!(sections[0]["empty"]["message"], "no container runtimes");

        let mut with_runtime = ContainersState::new();
        with_runtime.apply_local(
            vec![LocalRuntime::Docker],
            parse::merge(vec![(LocalRuntime::Docker, Ok(vec![]))], BTreeMap::new()),
            NOW,
        );
        with_runtime.apply_remote("ubu-01".to_owned(), vec![container("web", true)]);
        let payload = view(
            &with_runtime,
            &[],
            &BTreeMap::new(),
            NOW,
            POLL_INTERVAL_SECS,
        );
        assert_eq!(
            payload["sections"][0]["empty"]["message"], "no containers",
            "an installed runtime reporting nothing is a different sentence"
        );
    }

    #[test]
    fn the_local_section_comes_first_and_the_remotes_follow_sorted() {
        let mut state = ContainersState::new();
        state.apply_remote("zulu".to_owned(), vec![container("z", true)]);
        state.apply_remote("alpha".to_owned(), vec![container("a", true)]);
        state.apply_local(
            vec![LocalRuntime::Docker],
            parse::merge(
                vec![(LocalRuntime::Docker, Ok(vec![container("local-1", true)]))],
                BTreeMap::new(),
            ),
            NOW,
        );

        let payload = view(&state, &[], &BTreeMap::new(), NOW, POLL_INTERVAL_SECS);
        let hosts: Vec<&str> = payload["sections"]
            .as_array()
            .expect("sections")
            .iter()
            .map(|s| s["host"].as_str().expect("host"))
            .collect();
        assert_eq!(hosts, vec![LOCAL_HOST_SCOPE, "alpha", "zulu"]);
        assert_eq!(payload["sections"][0]["label"], "THIS MACHINE");
    }

    #[test]
    fn totals_count_every_container_including_the_ones_rules_hid() {
        let mut state = ContainersState::new();
        state.apply_local(
            vec![LocalRuntime::Docker],
            parse::merge(
                vec![(
                    LocalRuntime::Docker,
                    Ok(vec![
                        container("ghcr.io/base", false),
                        container("web", true),
                        container("db", true),
                    ]),
                )],
                BTreeMap::new(),
            ),
            NOW,
        );
        // The test's own rule, not the seed's: nothing is seeded any more, and
        // this test is *about* what a hide rule does to the totals, so the rule
        // doing the hiding belongs in front of the reader.
        let rules = vec![store::ContainerGroupRule::new(
            "ghcr.io/*",
            "",
            store::ContainerRuleAction::Hide,
        )];
        let payload = view(&state, &rules, &BTreeMap::new(), NOW, POLL_INTERVAL_SECS);
        assert_eq!(
            payload["trailing"], "3 total · 2 up · 1 stopped",
            "a hidden container is still cruft on the machine and must stay in the numbers"
        );
        let names: Vec<&str> = rows(&payload["sections"][0])
            .iter()
            .map(|r| r["name"].as_str().expect("name"))
            .collect();
        assert_eq!(names, vec!["db", "web"]);
    }

    #[test]
    fn a_present_row_carries_its_status_and_a_running_colour() {
        let (state, rules, presence) = fixture_state(NOW);
        let payload = view(&state, &rules, &presence, NOW, POLL_INTERVAL_SECS);
        let local = &payload["sections"][0];
        let running = rows(local)
            .iter()
            .find(|r| r["name"] == "acme-db")
            .expect("db row");
        assert_eq!(running["kind"], "present");
        assert_eq!(running["status"], "Up 3 hours");
        assert_eq!(running["runtime"], "docker");
        assert_eq!(running["dotColor"], color::hex(color::GREEN));
        assert_eq!(running["statusColor"], color::hex(color::GREEN));

        let stopped = rows(local)
            .iter()
            .find(|r| r["name"] == "acme-cache")
            .expect("cache row");
        assert_eq!(stopped["status"], "Exited (0) 2 minutes ago");
        assert_eq!(stopped["dotColor"], color::hex(color::MUTED));
    }

    #[test]
    fn absent_expected_rows_are_amber_while_recycling_and_red_once_missing() {
        let payload = fixture_view();
        let local = &payload["sections"][0];
        let recycling = rows(local)
            .iter()
            .find(|r| r["name"] == "vm-1")
            .expect("vm-1");
        assert_eq!(recycling["kind"], "absent");
        assert_eq!(recycling["status"], "recycling 40s");
        assert_eq!(recycling["dotColor"], color::hex(color::AMBER));

        let missing = rows(local)
            .iter()
            .find(|r| r["name"] == "vm-3")
            .expect("vm-3");
        assert_eq!(missing["status"], "missing 12m");
        assert_eq!(missing["dotColor"], color::hex(color::RED));
        assert_eq!(missing["runtime"], "tart");
    }

    #[test]
    fn the_trailing_label_counts_missing_entities_separately() {
        let payload = fixture_view();
        assert_eq!(
            payload["trailing"],
            "6 total · 4 up · 2 stopped · 1 missing"
        );
    }

    #[test]
    fn an_aggregate_row_renders_its_count_and_running_total() {
        let payload = fixture_view();
        let remote = &payload["sections"][1];
        assert_eq!(remote["host"], "ubu-01");
        let names: Vec<&str> = rows(remote)
            .iter()
            .map(|r| r["name"].as_str().expect("name"))
            .collect();
        assert_eq!(
            names,
            vec!["postgres", "ghr runners ×2"],
            "entity rows first, then the rule-driven aggregate"
        );
        let aggregate = rows(remote).last().expect("aggregate");
        assert_eq!(aggregate["kind"], "aggregate");
        assert_eq!(aggregate["status"], "1 running");
        assert_eq!(aggregate["runtime"], "podman");
        assert_eq!(aggregate["dotColor"], color::hex(color::GREEN));
    }

    #[test]
    fn a_standing_aggregate_renders_in_a_section_with_no_entity_rows() {
        let mut state = ContainersState::new();
        state.apply_local(
            vec![LocalRuntime::Docker],
            parse::merge(vec![(LocalRuntime::Docker, Ok(vec![]))], BTreeMap::new()),
            NOW,
        );
        let mut rule = ContainerGroupRule::new(
            "api-*",
            "workflow jobs",
            store::ContainerRuleAction::Collapse,
        );
        rule.expected_count = Some(4);
        let payload = view(&state, &[rule], &BTreeMap::new(), NOW, POLL_INTERVAL_SECS);
        let section = &payload["sections"][0];
        assert_eq!(section["empty"]["message"], "no containers");
        let aggregate = &rows(section)[0];
        assert_eq!(aggregate["name"], "workflow jobs ×0/4");
        assert_eq!(
            aggregate["dotColor"],
            color::hex(color::AMBER),
            "a group short of its expected count warns"
        );
        assert_eq!(aggregate["runtime"], Value::Null);
    }

    #[test]
    fn a_healthy_fresh_panel_renders_no_footer() {
        let payload = fixture_view();
        assert_eq!(payload["footer"], Value::Null);
    }

    #[test]
    fn a_stale_reading_says_so_rather_than_passing_as_current() {
        let (mut state, rules, presence) = fixture_state(NOW);
        state.local_last_success = Some(NOW - 120);
        let payload = view(&state, &rules, &presence, NOW, POLL_INTERVAL_SECS);
        assert_eq!(payload["footer"]["text"], "⚠ stale · updated 2m ago");
        assert_eq!(payload["footer"]["color"], color::hex(color::AMBER));

        state.local_last_success = Some(NOW - MIN_STALE_AFTER_SECS);
        let fresh_enough = view(&state, &rules, &presence, NOW, POLL_INTERVAL_SECS);
        assert_eq!(
            fresh_enough["footer"],
            Value::Null,
            "exactly at the threshold is not yet stale"
        );
    }

    /// The window is 2.5 cycles under a 30s floor (#633): the 10s default and
    /// the 5s floor keep their 30s, and a long cadence is never stale between
    /// two healthy polls.
    #[test]
    fn the_staleness_window_follows_the_cadence() {
        assert_eq!(stale_after_for_cadence(POLL_INTERVAL_SECS), 30, "default");
        assert_eq!(stale_after_for_cadence(5), 30, "the floor");
        assert_eq!(stale_after_for_cadence(12), 30, "30s exactly");
        assert_eq!(stale_after_for_cadence(13), 33);
        assert_eq!(stale_after_for_cadence(60), 150);
        assert_eq!(stale_after_for_cadence(600), 1500);
        assert_eq!(
            stale_after_for_cadence(u64::MAX),
            u64::MAX.div_ceil(2),
            "saturates"
        );
        for cadence in [5, 10, 60, 600, 86_400] {
            let (mut state, rules, presence) = fixture_state(NOW);
            // A healthy loop's worst case: the last poll is a full cadence old.
            state.local_last_success = Some(NOW - cadence);
            let payload = view(&state, &rules, &presence, NOW, cadence);
            assert_eq!(payload["footer"], Value::Null, "cadence {cadence}s");
        }
    }

    /// The same age is stale at a short cadence and healthy at a long one.
    #[test]
    fn the_same_age_is_stale_at_one_cadence_and_fresh_at_another() {
        let (mut state, rules, presence) = fixture_state(NOW);
        state.local_last_success = Some(NOW - 100);
        let short = view(&state, &rules, &presence, NOW, 10);
        assert_eq!(short["footer"]["text"], "⚠ stale · updated 1m ago");
        assert_eq!(
            view(&state, &rules, &presence, NOW, 60)["footer"],
            Value::Null
        );
    }

    /// Before the first pass the footer is absent and the panel is loading:
    /// no age is invented, at any cadence.
    #[test]
    fn before_the_first_pass_there_is_no_footer_age() {
        for cadence in [5, 10, 600] {
            let payload = view(&ContainersState::new(), &[], &BTreeMap::new(), NOW, cadence);
            assert_eq!(payload["footer"], Value::Null);
            assert_eq!(payload["loading"], true);
            assert_eq!(payload["empty"]["message"], LOADING_MESSAGE);
        }
    }

    #[test]
    fn a_failed_runtime_names_itself_in_the_footer_and_keeps_its_rows() {
        let mut state = ContainersState::new();
        // First poll succeeds...
        state.apply_local(
            vec![LocalRuntime::Docker, LocalRuntime::Tart],
            parse::merge(
                vec![
                    (LocalRuntime::Docker, Ok(vec![container("web", true)])),
                    (LocalRuntime::Tart, Ok(vec![container("vm-1", true)])),
                ],
                BTreeMap::new(),
            ),
            NOW - 60,
        );
        // ...then tart breaks.
        let last_known = state.last_known();
        state.apply_local(
            vec![LocalRuntime::Docker, LocalRuntime::Tart],
            parse::merge(
                vec![
                    (LocalRuntime::Docker, Ok(vec![container("web", true)])),
                    (LocalRuntime::Tart, Err(ReadFailure::ExitedWithError)),
                ],
                last_known,
            ),
            NOW,
        );

        let payload = view(&state, &[], &BTreeMap::new(), NOW, POLL_INTERVAL_SECS);
        // A minute, which is when tart last actually answered — not the `0s ago`
        // this asserted while the footer was fed "when we last looked". The
        // failing pass advances that clock, so a permanently broken runtime
        // reported itself as freshly ok on every single poll.
        assert_eq!(
            payload["footer"]["text"],
            "⚠ this machine: tart exited with an error · last ok 1m ago"
        );
        let names: Vec<&str> = rows(&payload["sections"][0])
            .iter()
            .map(|r| r["name"].as_str().expect("name"))
            .collect();
        assert_eq!(
            names,
            vec!["vm-1", "web"],
            "a broken reading must not blank rows for VMs that still exist"
        );
    }

    #[test]
    fn a_removed_host_takes_its_section_and_its_clock_with_it() {
        let mut state = ContainersState::new();
        state.apply_local(
            vec![LocalRuntime::Docker],
            parse::merge(
                vec![(LocalRuntime::Docker, Ok(vec![container("local-1", true)]))],
                BTreeMap::new(),
            ),
            NOW,
        );
        state.apply_remote("ubu-01".to_owned(), vec![container("web", true)]);
        state.advance_clock("ubu-01", NOW);
        state.advance_clock(LOCAL_HOST_SCOPE, NOW);

        state.retain_hosts(&BTreeSet::new());
        let payload = view(&state, &[], &BTreeMap::new(), NOW, POLL_INTERVAL_SECS);
        let sections = payload["sections"].as_array().expect("sections");
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0]["host"], LOCAL_HOST_SCOPE);
        assert!(!state.last_success.contains_key("ubu-01"));
        assert!(
            state.last_success.contains_key(LOCAL_HOST_SCOPE),
            "the local section is never 'unconfigured'"
        );
    }

    /// A runtime that has never once answered has no "last ok" to report, and
    /// `status_footer` drops the suffix rather than inventing one.
    #[test]
    fn a_runtime_that_never_answered_reports_no_last_ok_at_all() {
        let mut state = ContainersState::new();
        state.apply_local(
            vec![LocalRuntime::Docker],
            parse::merge(
                vec![(LocalRuntime::Docker, Err(ReadFailure::NotInstalled))],
                BTreeMap::new(),
            ),
            NOW,
        );
        let payload = view(&state, &[], &BTreeMap::new(), NOW, POLL_INTERVAL_SECS);
        assert_eq!(
            payload["footer"]["text"],
            "⚠ this machine: docker not found — install it and sign in"
        );
        assert_eq!(
            payload["loading"], false,
            "the pass completed — it just did not go well"
        );
    }

    #[test]
    fn a_failed_remote_poll_keeps_the_hosts_previous_rows() {
        // `apply_remote` is only ever called on success, so a failed poll is
        // simply the absence of a call — this pins that the section survives it.
        let mut state = looked();
        state.apply_remote("ubu-01".to_owned(), vec![container("web", true)]);
        state.retain_hosts(&BTreeSet::from(["ubu-01".to_owned()]));
        let payload = view(&state, &[], &BTreeMap::new(), NOW, POLL_INTERVAL_SECS);
        assert_eq!(payload["sections"][1]["rows"][0]["name"], "web");
    }

    #[test]
    fn the_panel_carries_the_shared_title_and_id() {
        let payload = fixture_view();
        assert_eq!(payload["id"], "containers");
        assert_eq!(payload["title"], "Containers / VMs");
    }
}
