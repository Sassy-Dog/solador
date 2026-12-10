use super::*;
use store::{CredentialStore, MemoryCredentialStore, SecretError, StatusVendor, VendorAccount};
use uuid::Uuid;

/// The watched set of a fully-configured store: this build's five, in the
/// order the panel lists them.
fn builtins() -> Vec<ActiveVendor> {
    ServiceId::ALL
        .iter()
        .filter_map(|&id| ActiveVendor::builtin(id))
        .collect()
}

fn reading(status: Option<ComponentStatus>) -> Reading<'static> {
    Reading {
        service: ServiceId::GitHub,
        label: "GitHub",
        subject: "GitHub Actions",
        status,
        incident: None,
        component: None,
    }
}

#[test]
fn the_first_known_reading_only_seeds() {
    let mut watch = StatusWatch::new();
    assert!(watch
        .observe(&[reading(Some(ComponentStatus::MajorOutage))], true)
        .is_empty());
}

/// Launching mid-outage says nothing; the recovery an hour later is the
/// banner worth having.
#[test]
fn a_recovery_after_an_outage_fires_once() {
    let mut watch = StatusWatch::new();
    watch.observe(&[reading(Some(ComponentStatus::MajorOutage))], true);

    let notices = watch.observe(&[reading(Some(ComponentStatus::Operational))], true);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].title, "GitHub · recovered");
    assert_eq!(
        notices[0].body,
        "GitHub Actions is operational again, after major outage."
    );

    // …and the next identical pass is silent.
    assert!(watch
        .observe(&[reading(Some(ComponentStatus::Operational))], true)
        .is_empty());
}

#[test]
fn going_down_fires_too_and_names_the_incident() {
    let mut watch = StatusWatch::new();
    watch.observe(&[reading(Some(ComponentStatus::Operational))], true);

    let notices = watch.observe(
        &[Reading {
            incident: Some("Incident with Actions"),
            ..reading(Some(ComponentStatus::MajorOutage))
        }],
        true,
    );
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].title, "GitHub · major outage");
    assert_eq!(
        notices[0].body,
        "GitHub Actions: major outage. Incident: Incident with Actions."
    );
}

/// Escalation inside an outage is still news — `partial_outage` becoming
/// `major_outage` is the moment to stop waiting and go and look.
#[test]
fn a_worsening_status_is_its_own_transition() {
    let mut watch = StatusWatch::new();
    watch.observe(&[reading(Some(ComponentStatus::PartialOutage))], true);
    let notices = watch.observe(&[reading(Some(ComponentStatus::MajorOutage))], true);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].title, "GitHub · major outage");
}

/// The rule this module exists to get right. A statuspage we could not read
/// is not a status: it must neither fire on the way in nor, when the page
/// comes back saying the same thing it said before, fire on the way out.
#[test]
fn an_unreadable_page_is_not_a_transition_in_either_direction() {
    let mut watch = StatusWatch::new();
    watch.observe(&[reading(Some(ComponentStatus::MajorOutage))], true);

    assert!(
        watch.observe(&[reading(None)], true).is_empty(),
        "losing the page is not a recovery"
    );
    assert!(
        watch
            .observe(&[reading(Some(ComponentStatus::MajorOutage))], true)
            .is_empty(),
        "…and getting it back, unchanged, is not a new outage"
    );

    // The real recovery still lands.
    assert_eq!(
        watch
            .observe(&[reading(Some(ComponentStatus::Operational))], true)
            .len(),
        1
    );
}

/// …and an unknown *first* reading must not seed, or the first real status
/// would look like a change.
#[test]
fn an_unknown_first_reading_seeds_nothing() {
    let mut watch = StatusWatch::new();
    assert!(watch.observe(&[reading(None)], true).is_empty());
    assert!(
        watch
            .observe(&[reading(Some(ComponentStatus::MajorOutage))], true)
            .is_empty(),
        "the first status we actually know is still a seed"
    );
}

/// Adding a vendor whose page is already amber must not fire a
/// notification for a state that was true before it was added — the same
/// seeding rule [`crate::github::notify::ApprovalWatch`] follows for
/// approval gates.
///
/// The vendor here is one the watch has held a baseline for before, which
/// is what a vendor removed in Settings and later re-added is. Its state
/// while nobody was watching is **unknown**, not the last thing we saw, so
/// the pass that brings it back is a seed.
#[test]
fn a_newly_added_vendors_first_reading_seeds_and_does_not_alert() {
    let mut watch = StatusWatch::new();
    // Watched, then removed in Settings…
    watch.observe(&[reading(Some(ComponentStatus::Operational))], true);
    assert!(
        watch.observe(&[], true).is_empty(),
        "removing a vendor is not an event"
    );

    // …and added back while its page is already amber.
    let first = watch.observe(&[reading(Some(ComponentStatus::DegradedPerformance))], true);
    assert!(
        first.is_empty(),
        "first sight of a vendor is a baseline, not an event: {first:?}"
    );

    let second = watch.observe(&[reading(Some(ComponentStatus::MajorOutage))], true);
    assert_eq!(
        second.len(),
        1,
        "a real change after the baseline does alert"
    );
}

/// The boundary the rule above must not cross. Membership is presence in
/// the pass; the reading in it is a separate question. A vendor whose page
/// could not be read is still being watched, so its baseline stays put and
/// the recovery that follows is still announced — dropping it here would
/// swallow exactly the banner this module exists for.
#[test]
fn a_vendor_present_but_unreadable_keeps_its_baseline() {
    let mut watch = StatusWatch::new();
    watch.observe(&[reading(Some(ComponentStatus::MajorOutage))], true);
    assert!(watch.observe(&[reading(None)], true).is_empty());

    let notices = watch.observe(&[reading(Some(ComponentStatus::Operational))], true);
    assert_eq!(
        notices.len(),
        1,
        "an unreadable pass is not a removal, so the recovery still fires"
    );
    assert_eq!(notices[0].title, "GitHub · recovered");
}

/// Turning notifications off must not queue a backlog: the baseline keeps
/// moving, so re-enabling reports the world as it is, not as it was.
#[test]
fn disabled_passes_still_advance_the_baseline() {
    let mut watch = StatusWatch::new();
    watch.observe(&[reading(Some(ComponentStatus::Operational))], true);

    assert!(watch
        .observe(&[reading(Some(ComponentStatus::MajorOutage))], false)
        .is_empty());
    assert!(
        watch
            .observe(&[reading(Some(ComponentStatus::MajorOutage))], true)
            .is_empty(),
        "re-enabling must not replay the outage that began while it was off"
    );
}

/// The seam `poll_github_status` sits on, which is otherwise only exercised
/// by I/O: a decoded `ServiceStatus` becomes a `Reading`, and the
/// outage→recovery pair produces exactly one banner naming the incident on
/// the way in and none on the way back to steady state.
///
/// Built from `parse_summary` rather than hand-assembled `ComponentStatus`
/// values, so a change to the payload shape fails here too.
#[test]
fn a_decoded_payload_drives_the_watch_end_to_end() {
    const ACTIONS: &str = github::status::ACTIONS_COMPONENT_ID;
    let page = |actions: &str, incidents: &str| {
        format!(
            r#"{{"components":[{{"id":"{}","name":"Actions","status":"{actions}"}}],
                "incidents":[{incidents}]}}"#,
            ACTIONS
        )
    };
    let outage = servicestatus::statuspage::parse_summary(
        &page(
            "major_outage",
            r#"{"name":"Incident with Actions","impact":"critical"}"#,
        ),
        ACTIONS,
    )
    .expect("decodes");
    let healthy = servicestatus::statuspage::parse_summary(&page("operational", ""), ACTIONS)
        .expect("decodes");

    // A nested `fn`, not a closure: the returned `Reading` borrows from its
    // argument, and only elision on a real signature expresses that.
    fn as_reading(s: &servicestatus::ServiceStatus) -> Reading<'_> {
        Reading {
            service: ServiceId::GitHub,
            label: "GitHub",
            subject: "GitHub Actions",
            status: s.component,
            incident: s.incident.as_ref().map(|i| i.name.as_str()),
            component: None,
        }
    }

    let mut watch = StatusWatch::new();
    assert!(
        watch.observe(&[as_reading(&healthy)], true).is_empty(),
        "launching into a healthy world says nothing"
    );

    let down = watch.observe(&[as_reading(&outage)], true);
    assert_eq!(down.len(), 1);
    assert_eq!(down[0].title, "GitHub · major outage");
    assert!(
        down[0].body.contains("Incident with Actions"),
        "{:?}",
        down[0]
    );

    let up = watch.observe(&[as_reading(&healthy)], true);
    assert_eq!(up.len(), 1);
    assert_eq!(up[0].title, "GitHub · recovered");

    assert!(
        watch.observe(&[as_reading(&healthy)], true).is_empty(),
        "and it settles"
    );
}

// MARK: - the Services panel

#[test]
fn the_panel_renders_one_row_per_vendor_in_a_fixed_order() {
    let vm = view(&fixture_statuses(), true);
    let ids: Vec<&str> = vm["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| r["id"].as_str().expect("id"))
        .collect();
    assert_eq!(
        ids,
        ServiceId::ALL.iter().map(|s| s.id()).collect::<Vec<_>>(),
        "a list that re-sorted itself as things broke would be unreadable"
    );
    assert_eq!(vm["id"], "services");
    assert_eq!(vm["title"], "Services");
}

/// Azure's feed lists incidents and never publishes health, so its healthy
/// reading is a *weaker* claim than everyone else's and has to be worded
/// as one. Both are green; only one says "Operational".
#[test]
fn azures_quiet_feed_reads_as_no_incidents_not_operational() {
    let vm = view(&fixture_statuses(), true);
    let row = |id: &str| {
        vm["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|r| r["id"] == id)
            .expect("row")
            .clone()
    };
    assert_eq!(row("azure")["state"], "No Incidents");
    assert_eq!(row("github")["state"], "Operational");
    assert_ne!(
        row("azure")["state"],
        row("github")["state"],
        "two different claims must not share one word"
    );
    // Both healthy, so both green — the wording carries the difference.
    assert_eq!(row("azure")["color"], row("github")["color"]);
    assert_eq!(row("azure")["degraded"], false);
}

/// GitHub's health is painted twice — as a Services row, and as the
/// availability chip beside the Repos and Runners titles — and both must
/// use the same word for it.
///
/// They are two renderings of one `ComponentStatus`, so a screen calling it
/// *GitHub OK* in the header while the row beneath called it *Operational*
/// invited the reading that the two measure different things. This pins the
/// two literals together across the crate boundary, which is the only place
/// they can be compared: `crates/github` cannot see the app, and the app's
/// own table is a `match` arm rather than a shared constant.
#[test]
fn the_chip_and_the_services_row_call_a_healthy_github_the_same_thing() {
    let vm = view(&fixture_statuses(), true);
    let github = vm["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|r| r["id"] == "github")
        .expect("github row")
        .clone();
    assert_eq!(github["state"], github::status::ALL_GOOD_LABEL);
    // And in the same green, or one would read as the weaker claim. The
    // row carries the rendered hex, not the raw channel value.
    assert_eq!(github["color"], color::hex(color::GREEN_DIM));
}

/// A vendor nobody has read yet is muted and says so. Never green: a check
/// that cannot answer must not report the happy path.
#[test]
fn an_unread_vendor_is_unknown_and_never_green() {
    let vm = view(&fixture_statuses(), true);
    let neon = vm["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|r| r["id"] == "neon")
        .expect("neon");
    assert_eq!(neon["state"], "Unknown");
    assert_eq!(neon["color"], color::hex(color::MUTED));
    assert_eq!(neon["degraded"], false, "unknown is not degraded either");
}

#[test]
fn the_trailing_count_agrees_with_the_rows_under_it() {
    let vm = view(&fixture_statuses(), true);
    let degraded = vm["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .filter(|r| r["degraded"] == json!(true))
        .count();
    assert_eq!(
        degraded, 2,
        "the fixture carries an outage and a degradation"
    );
    assert_eq!(vm["trailing"], "2 degraded");

    let mut calm = ServiceStatuses::new();
    calm.watching(builtins());
    for &s in &ServiceId::ALL {
        calm.succeeded(
            s,
            ServiceStatus {
                component: Some(ComponentStatus::Operational),
                incident: None,
            },
        );
    }
    assert_eq!(
        view(&calm, true)["trailing"],
        "all clear",
        "never \"0 degraded\""
    );
}

/// A failed refresh explains why a row is not newer; it never replaces the
/// row, because the last good reading still stands.
#[test]
fn a_failed_refresh_keeps_the_row_and_says_why_it_is_stale() {
    let mut statuses = fixture_statuses();
    statuses.failed(ServiceId::GitHub, "couldn't reach the status page");
    let vm = view(&statuses, true);
    let github = vm["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|r| r["id"] == "github")
        .expect("github");
    assert_eq!(
        github["state"], "Operational",
        "the last good reading stands"
    );
    assert!(
        github["detail"]
            .as_str()
            .expect("detail")
            .contains("couldn't reach"),
        "…and the row explains why it is not newer: {github}"
    );
}

/// …and that same failure makes the *watch* see nothing, so a page that
/// comes back saying something new still fires. The panel and the notifier
/// want different things from one state.
#[test]
fn a_failed_refresh_reports_no_reading_to_the_watch() {
    let mut statuses = fixture_statuses();
    statuses.failed(ServiceId::GitHub, "couldn't reach the status page");
    let reading = statuses
        .readings()
        .into_iter()
        .find(|r| r.service == ServiceId::GitHub)
        .expect("github");
    assert_eq!(
        reading.status, None,
        "a retained value is not a fresh observation"
    );
}

// MARK: - an operator-added vendor, all the way through a pass (#375)

/// One pass, as `poll_service_status` runs it: declare the watched set,
/// fold in what each page said, then hand the readings to the watch.
/// Nothing here is the shell's own arithmetic, which is why the shell is
/// not needed to exercise it.
fn pass(
    statuses: &mut ServiceStatuses,
    watch: &mut StatusWatch,
    vendors: Vec<ActiveVendor>,
    reads: &[(ServiceId, ComponentStatus)],
) -> Vec<StatusNotice> {
    statuses.watching(vendors);
    for &(service, component) in reads {
        statuses.succeeded(
            service,
            ServiceStatus {
                component: Some(component),
                incident: None,
            },
        );
    }
    watch.observe(&statuses.readings(), true)
}

fn railway() -> StatusVendor {
    StatusVendor::new("Railway", "https://status.railway.app", "abc123", "API")
}

/// One Services pass over a single operator-added vendor: declare the set,
/// fold the read in (`None` is a failed read), then diff it, as
/// `poll_service_status` does.
fn pass_over_one_vendor(
    statuses: &mut ServiceStatuses,
    watch: &mut StatusWatch,
    vendor: &StatusVendor,
    read: Option<ComponentStatus>,
) -> Vec<StatusNotice> {
    let id = ServiceId::Custom(vendor.id);
    statuses.watching(vec![ActiveVendor::from_record(vendor)]);
    match read {
        Some(component) => statuses.succeeded(
            id,
            ServiceStatus {
                component: Some(component),
                incident: None,
            },
        ),
        None => statuses.failed(id, "unreachable"),
    }
    watch.observe(&statuses.readings(), true)
}

/// A changed component keeps the row's id, and with it the key the baseline
/// and the last reading live under. The new component never had the old
/// one's outage, so its first read must seed and say nothing, and the panel
/// must not paint the old component's status under it.
#[test]
fn a_changed_component_seeds_afresh_and_never_inherits_the_old_status() {
    let mut vendor = railway();
    let mut statuses = ServiceStatuses::new();
    let mut watch = StatusWatch::new();
    pass_over_one_vendor(
        &mut statuses,
        &mut watch,
        &vendor,
        Some(ComponentStatus::MajorOutage),
    );

    vendor.component_id = "def456".to_owned();
    vendor.component_label = "Builds".to_owned();

    // The first read of the new component fails: the panel has nothing to
    // show for it, not the old component's outage.
    pass_over_one_vendor(&mut statuses, &mut watch, &vendor, None);
    assert!(
        statuses
            .get(ServiceId::Custom(vendor.id))
            .and_then(|entry| entry.status.as_ref())
            .is_none(),
        "the old component's status is not the new one's"
    );

    // It then reads operational: a seed, not "recovered after major outage".
    let notices = pass_over_one_vendor(
        &mut statuses,
        &mut watch,
        &vendor,
        Some(ComponentStatus::Operational),
    );
    assert!(notices.is_empty(), "false banner: {notices:?}");

    // And from there it is watched like any other.
    let notices = pass_over_one_vendor(
        &mut statuses,
        &mut watch,
        &vendor,
        Some(ComponentStatus::MajorOutage),
    );
    assert_eq!(notices.len(), 1);
}

#[test]
fn a_changed_component_seeds_afresh_even_when_its_first_read_succeeds() {
    let mut vendor = railway();
    let mut statuses = ServiceStatuses::new();
    let mut watch = StatusWatch::new();
    pass_over_one_vendor(
        &mut statuses,
        &mut watch,
        &vendor,
        Some(ComponentStatus::MajorOutage),
    );

    vendor.component_id = "def456".to_owned();
    let notices = pass_over_one_vendor(
        &mut statuses,
        &mut watch,
        &vendor,
        Some(ComponentStatus::Operational),
    );
    assert!(notices.is_empty(), "false banner: {notices:?}");
}

/// Only the component is the identity: a rename watches the same thing, so
/// the baseline stays and a real transition afterwards still notifies.
#[test]
fn a_name_only_change_keeps_the_baseline() {
    let mut vendor = railway();
    let mut statuses = ServiceStatuses::new();
    let mut watch = StatusWatch::new();
    pass_over_one_vendor(
        &mut statuses,
        &mut watch,
        &vendor,
        Some(ComponentStatus::Operational),
    );

    vendor.label = "Railway Prod".to_owned();
    let notices = pass_over_one_vendor(
        &mut statuses,
        &mut watch,
        &vendor,
        Some(ComponentStatus::MajorOutage),
    );
    assert_eq!(notices.len(), 1, "a real transition still notifies");
    assert_eq!(notices[0].title, "Railway Prod · major outage");
}
/// The bug this slice fixes. Adding a status page in Settings stored it,
/// probed it and validated it — and the panel then ignored it forever,
/// because the poll pass walked [`ServiceId::ALL`] and both renderers
/// filtered on [`ServiceId::label`], which answers `None` for a
/// [`ServiceId::Custom`] by design.
#[test]
fn an_operator_added_vendor_reaches_both_the_panel_and_the_watch() {
    let vendor = railway();
    let id = vendor.id;
    let mut statuses = fixture_statuses();
    let mut watched = builtins();
    watched.push(ActiveVendor::from_record(&vendor));
    statuses.watching(watched);
    statuses.succeeded(
        ServiceId::Custom(id),
        ServiceStatus {
            component: Some(ComponentStatus::PartialOutage),
            incident: None,
        },
    );

    let vm = view(&statuses, true);
    let rows = vm["rows"].as_array().expect("rows");
    let row = rows
        .iter()
        .find(|r| r["id"] == format!("vendor-{id}"))
        .expect("the operator's vendor has a row");
    // Named by its record, never by this build and never by its bare id.
    assert_eq!(row["label"], "Railway");
    assert_eq!(row["state"], "Partial Outage");
    assert_eq!(row["degraded"], true);
    assert_eq!(
        row["detail"], "Railway API",
        "the component is qualified by the vendor, like every built-in subject"
    );
    assert_eq!(vm["trailing"], "3 degraded", "and it is counted");

    // …and the watch sees it under the same name, so a banner can be worded.
    let reading = statuses
        .readings()
        .into_iter()
        .find(|r| r.service == ServiceId::Custom(id))
        .expect("the watch is handed the operator's vendor too");
    assert_eq!(reading.label, "Railway");
    assert_eq!(reading.subject, "Railway API");
}

/// The other half of the acceptance: removing it in Settings removes the
/// row on the next pass, and takes its retained reading with it.
#[test]
fn removing_an_operator_added_vendor_removes_its_row() {
    let vendor = railway();
    let id = vendor.id;
    let mut statuses = fixture_statuses();
    let mut watched = builtins();
    watched.push(ActiveVendor::from_record(&vendor));
    statuses.watching(watched);
    statuses.succeeded(
        ServiceId::Custom(id),
        ServiceStatus {
            component: Some(ComponentStatus::MajorOutage),
            incident: None,
        },
    );
    assert!(view(&statuses, true)["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .any(|r| r["id"] == format!("vendor-{id}")));

    // Removed in Settings: the next pass derives the built-ins alone.
    statuses.watching(builtins());
    let vm = view(&statuses, true);
    assert!(
        !vm["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .any(|r| r["id"] == format!("vendor-{id}")),
        "a removed vendor keeps no row: {vm}"
    );
    assert!(
        statuses.get(ServiceId::Custom(id)).is_none(),
        "…and no retained reading either, or re-adding it would render a \
         stale outage as though it had just been read"
    );
}

/// A re-added vendor is read afresh rather than from the value it carried
/// when it left — the panel's counterpart to
/// [`StatusWatch`]'s seeding rule, and the reason
/// [`ServiceStatuses::watching`] forgets rather than merely hides.
#[test]
fn a_re_added_vendor_does_not_render_the_status_it_had_when_it_left() {
    let vendor = railway();
    let id = vendor.id;
    let active = ActiveVendor::from_record(&vendor);
    let mut statuses = ServiceStatuses::new();
    statuses.watching(vec![active.clone()]);
    statuses.succeeded(
        ServiceId::Custom(id),
        ServiceStatus {
            component: Some(ComponentStatus::MajorOutage),
            incident: None,
        },
    );

    statuses.watching(Vec::new());
    statuses.watching(vec![active]);
    let row = view(&statuses, true)["rows"].as_array().expect("rows")[0].clone();
    assert_eq!(
        row["state"], "Unknown",
        "what a page said while nobody was watching is unknown, not the last value we held"
    );
}

/// #297's rule, now that a vendor can genuinely join a pass mid-session:
/// a vendor added while its page is *already* amber is **seeded**, not
/// alerted on. Nothing changed on our watch, so there is nothing to say.
#[test]
fn a_vendor_entering_the_watched_set_seeds_rather_than_alerting() {
    let vendor = railway();
    let id = vendor.id;
    let custom = ActiveVendor::from_record(&vendor);
    let mut statuses = ServiceStatuses::new();
    let mut watch = StatusWatch::new();

    // A settled pass over the built-ins alone.
    pass(
        &mut statuses,
        &mut watch,
        builtins(),
        &[(ServiceId::GitHub, ComponentStatus::Operational)],
    );

    // The operator adds a vendor whose page is already degraded.
    let mut watched = builtins();
    watched.push(custom.clone());
    let notices = pass(
        &mut statuses,
        &mut watch,
        watched.clone(),
        &[(ServiceId::Custom(id), ComponentStatus::DegradedPerformance)],
    );
    assert!(
        notices.is_empty(),
        "first sight of a vendor is a baseline, not an event: {notices:?}"
    );

    // A real change *after* that baseline does alert, worded from the record.
    let notices = pass(
        &mut statuses,
        &mut watch,
        watched,
        &[(ServiceId::Custom(id), ComponentStatus::MajorOutage)],
    );
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].title, "Railway · major outage");
    assert_eq!(notices[0].body, "Railway API: major outage.");

    // Removed, then added back while still in a major outage: seeded again,
    // because its state while nobody was looking is unknown.
    pass(&mut statuses, &mut watch, builtins(), &[]);
    let notices = pass(
        &mut statuses,
        &mut watch,
        vec![custom],
        &[(ServiceId::Custom(id), ComponentStatus::MajorOutage)],
    );
    assert!(
        notices.is_empty(),
        "re-adding a vendor re-seeds rather than re-announcing: {notices:?}"
    );
}

/// The regression guard on the built-ins: adding a vendor appends, and
/// changes neither the content nor the order of the five rows that were
/// already there.
#[test]
fn the_five_built_ins_are_unchanged_by_an_operator_adding_a_vendor() {
    let before = view(&fixture_statuses(), true);

    let vendor = railway();
    let mut statuses = fixture_statuses();
    let mut watched = builtins();
    watched.push(ActiveVendor::from_record(&vendor));
    statuses.watching(watched);
    let after = view(&statuses, true);

    let rows = |vm: &Value| vm["rows"].as_array().expect("rows").clone();
    assert_eq!(
        rows(&after)[..5],
        rows(&before)[..],
        "the built-ins keep their content and their order"
    );
    assert_eq!(rows(&after).len(), 6, "the operator's vendor is appended");
    assert_eq!(after["rows"][5]["id"], format!("vendor-{}", vendor.id));
}

// MARK: - the panel's three states

/// Before a pass has derived the watched set the panel has genuinely not
/// looked, and must say so. "all clear" over an empty body is the empty
/// green panel this area exists to make impossible — and a defaulted state
/// is as much a fabrication as a defaulted number.
#[test]
fn before_the_first_pass_the_panel_says_it_is_reading_rather_than_all_clear() {
    let vm = view(&ServiceStatuses::new(), true);
    assert_eq!(vm["rows"].as_array().expect("rows").len(), 0);
    assert_eq!(vm["trailing"], "");
    assert_eq!(vm["empty"]["message"], LOADING_MESSAGE);
    assert_eq!(vm["loading"], true);
}

/// "Vendors appear as you configure them" is false while Service health is
/// not added: nothing would appear, however much the operator configured.
#[test]
fn a_source_never_added_says_how_to_add_it_rather_than_to_wait() {
    let mut statuses = ServiceStatuses::new();
    statuses.watching(Vec::new());
    let vm = view(&statuses, false);
    assert_eq!(
        vm["empty"]["message"],
        "Service health isn\u{2019}t set up \u{2014} add it in Settings \u{2192} Sources \u{2192} Add source"
    );
    assert_eq!(vm["trailing"], "");
}

/// A status page is its own catalog entry, so it is watched with Service
/// health off, and a panel with rows has no setup sentence to show.
#[test]
fn rows_outrank_the_setup_sentence() {
    let vm = view(&fixture_statuses(), false);
    assert!(vm["empty"].is_null());
    assert!(!vm["rows"].as_array().expect("rows").is_empty());
}

/// The first pass has not looked yet, whichever way the source stands.
#[test]
fn a_source_never_added_still_loads_until_a_pass_has_looked() {
    let vm = view(&ServiceStatuses::new(), false);
    assert_eq!(vm["empty"]["message"], LOADING_MESSAGE);
}

/// …and a pass that *has* looked and found nothing to watch says a
/// different thing again: the watched set is derived from configuration
/// (#284), so an unconfigured cockpit watches nothing, and that is not the
/// same claim as "everything we watch is fine".
#[test]
fn a_pass_that_watches_nothing_says_so_rather_than_all_clear() {
    let mut statuses = ServiceStatuses::new();
    statuses.watching(Vec::new());
    let vm = view(&statuses, true);
    assert_eq!(vm["rows"].as_array().expect("rows").len(), 0);
    assert_eq!(vm["trailing"], "");
    assert_eq!(vm["empty"]["message"], NOTHING_WATCHED_MESSAGE);
    assert_ne!(
        vm["empty"]["message"], LOADING_MESSAGE,
        "\"we have not looked\" and \"there is nothing to look at\" are different facts"
    );
    assert_eq!(vm["loading"], false);
}

/// A populated panel carries no empty sentence and is not loading — the
/// third of the three, pinned so the pair above cannot start firing on a
/// working cockpit.
#[test]
fn a_populated_panel_carries_no_empty_sentence() {
    let vm = view(&fixture_statuses(), true);
    assert!(vm["empty"].is_null(), "{vm}");
    assert_eq!(vm["loading"], false);
    assert_eq!(vm["trailing"], "2 degraded");
}

// MARK: - the staleness footer (#627)

const FOOTER_NOW: u64 = 1_000_000;

fn footer_text(statuses: &ServiceStatuses, now: u64) -> Option<String> {
    view_at(statuses, now, true)["footer"]["text"]
        .as_str()
        .map(str::to_owned)
}

/// Before any pass there is no age to state: the loading line speaks and the
/// footer is absent, never "updated 0s ago".
#[test]
fn no_footer_before_the_first_pass() {
    let statuses = ServiceStatuses::new();
    let vm = view_at(&statuses, FOOTER_NOW, true);
    assert!(vm["footer"].is_null());
    assert_eq!(vm["empty"]["message"], LOADING_MESSAGE);
}

/// The window is the last success against the Services cadence's 2.5 cycles.
#[test]
fn the_footer_goes_stale_after_two_and_a_half_cadences_of_the_last_success() {
    let mut statuses = ServiceStatuses::new();
    statuses.watching(builtins());
    statuses.set_cadence_secs(300);
    statuses.pass_finished(FOOTER_NOW, 5, 0);
    assert_eq!(
        footer_text(&statuses, FOOTER_NOW + 750),
        None,
        "at the edge"
    );
    let text = footer_text(&statuses, FOOTER_NOW + 751).expect("stale");
    assert!(text.starts_with("⚠ stale · updated "), "{text}");
    // The same age under a 30s cadence is stale much sooner.
    statuses.set_cadence_secs(30);
    assert!(footer_text(&statuses, FOOTER_NOW + 151).is_some());
    assert_eq!(footer_text(&statuses, FOOTER_NOW + 150), None);
}

/// One vendor down is on its own row; it must not turn the panel amber.
#[test]
fn a_partly_failed_pass_still_counts_as_a_success() {
    let mut statuses = ServiceStatuses::new();
    statuses.watching(builtins());
    statuses.pass_finished(FOOTER_NOW, 4, 1);
    assert_eq!(footer_text(&statuses, FOOTER_NOW + 1), None);
}

/// A pass that read nothing is not a success: the clock stays where it was
/// and the footer says so with `last ok`.
#[test]
fn a_pass_that_read_nothing_keeps_the_clock_and_says_why() {
    let mut statuses = ServiceStatuses::new();
    statuses.watching(builtins());
    statuses.pass_finished(FOOTER_NOW, 5, 0);
    statuses.pass_finished(FOOTER_NOW + 60, 0, 5);
    let text = footer_text(&statuses, FOOTER_NOW + 120).expect("error footer");
    assert!(text.contains(PASS_FAILED_MESSAGE), "{text}");
    assert!(
        text.contains("last ok 2m"),
        "last ok counts from the success: {text}"
    );
    // Before any success there is no `last ok` to claim.
    let mut never = ServiceStatuses::new();
    never.watching(builtins());
    never.pass_finished(FOOTER_NOW, 0, 5);
    let text = footer_text(&never, FOOTER_NOW).expect("error footer");
    assert!(!text.contains("last ok"), "{text}");
    // Recovery clears it.
    statuses.pass_finished(FOOTER_NOW + 180, 5, 0);
    assert_eq!(footer_text(&statuses, FOOTER_NOW + 181), None);
}

/// A cockpit that watches nothing completes passes fine, and keeps its
/// unchanged sentence.
#[test]
fn a_pass_with_nothing_to_watch_is_a_success_and_keeps_its_sentence() {
    let mut statuses = ServiceStatuses::new();
    statuses.watching(Vec::new());
    statuses.pass_finished(FOOTER_NOW, 0, 0);
    let vm = view_at(&statuses, FOOTER_NOW + 1, true);
    assert!(vm["footer"].is_null());
    assert_eq!(vm["empty"]["message"], NOTHING_WATCHED_MESSAGE);
    assert!(
        footer_text(&statuses, FOOTER_NOW + 10_000).is_some(),
        "and still goes stale"
    );
}

/// Enter, stay and recover (#627): one line on the way in, none while it
/// persists, and the recovery is its own edge.
#[test]
fn the_log_transition_fires_on_entry_and_recovery_only() {
    assert_eq!(
        pass_transition(false, true, false),
        Some(PassTransition::Entered)
    );
    assert_eq!(pass_transition(true, true, false), None, "stay");
    assert_eq!(
        pass_transition(true, false, true),
        Some(PassTransition::Recovered)
    );
    assert_eq!(pass_transition(false, false, true), None, "healthy");

    let mut statuses = ServiceStatuses::new();
    statuses.watching(builtins());
    assert_eq!(
        statuses.pass_finished(FOOTER_NOW, 0, 5),
        Some(PassTransition::Entered)
    );
    assert_eq!(statuses.pass_finished(FOOTER_NOW + 60, 0, 5), None);
    assert_eq!(
        statuses.pass_finished(FOOTER_NOW + 120, 1, 4),
        Some(PassTransition::Recovered)
    );
    assert_eq!(statuses.pass_finished(FOOTER_NOW + 180, 5, 0), None);
}

/// Failing, then the operator removes the last vendor: the footer clears
/// (nothing is failing) but the log must not claim a page was read.
#[test]
fn failing_then_watching_nothing_does_not_log_a_recovery() {
    let mut statuses = ServiceStatuses::new();
    statuses.watching(builtins());
    assert_eq!(
        statuses.pass_finished(FOOTER_NOW, 0, 5),
        Some(PassTransition::Entered)
    );
    statuses.watching(Vec::new());
    assert_eq!(statuses.pass_finished(FOOTER_NOW + 60, 0, 0), None);
    assert_eq!(footer_text(&statuses, FOOTER_NOW + 61), None);
    // And a later failure is a fresh entry, not a stay.
    statuses.watching(builtins());
    assert_eq!(
        statuses.pass_finished(FOOTER_NOW + 120, 0, 5),
        Some(PassTransition::Entered)
    );
}

#[test]
fn the_failure_line_names_the_count_and_each_kind() {
    let line = pass_failed_log_line(
        2,
        &[
            ("GitHub".to_owned(), "unreachable"),
            ("Azure".to_owned(), "http-status"),
        ],
    );
    assert!(line.contains("all 2 watched"), "{line}");
    assert!(line.contains("GitHub: unreachable") && line.contains("Azure: http-status"));
    assert!(!line.contains("http://") && !line.contains("https://"));
}

// MARK: - hosts

fn host(id: &str, state: Option<Reachability>) -> HostReading<'_> {
    HostReading {
        id,
        name: id,
        state,
    }
}

#[test]
fn a_host_going_quiet_and_coming_back_fires_once_each_way() {
    let mut watch = HostWatch::new();
    assert!(
        watch
            .observe(&[host("ubu-01", Some(Reachability::Reachable))], true)
            .is_empty(),
        "the first verdict only seeds"
    );

    let down = watch.observe(&[host("ubu-01", Some(Reachability::Unreachable))], true);
    assert_eq!(down.len(), 1);
    assert_eq!(down[0].title, "ubu-01 · unreachable");

    assert!(
        watch
            .observe(&[host("ubu-01", Some(Reachability::Unreachable))], true)
            .is_empty(),
        "…and does not repeat every sixty seconds"
    );

    let up = watch.observe(&[host("ubu-01", Some(Reachability::Reachable))], true);
    assert_eq!(up.len(), 1);
    assert_eq!(up[0].title, "ubu-01 · back online");
}

/// Before a host's first poll settles there is no verdict, and an absent
/// verdict must not read as either state.
#[test]
fn a_host_with_no_verdict_yet_is_not_a_transition() {
    let mut watch = HostWatch::new();
    watch.observe(&[host("ubu-01", Some(Reachability::Reachable))], true);
    assert!(watch.observe(&[host("ubu-01", None)], true).is_empty());
    assert!(
        watch
            .observe(&[host("ubu-01", Some(Reachability::Reachable))], true)
            .is_empty(),
        "and the state it returns to is the one it left"
    );
}

/// A host removed in Settings has not gone down. Forgetting it is what
/// stops a re-add from firing a "back online" for an event nobody had.
#[test]
fn a_host_that_leaves_the_payload_is_forgotten_not_reported() {
    let mut watch = HostWatch::new();
    watch.observe(&[host("ubu-01", Some(Reachability::Unreachable))], true);
    assert!(
        watch.observe(&[], true).is_empty(),
        "removal is not an event"
    );

    assert!(
        watch
            .observe(&[host("ubu-01", Some(Reachability::Reachable))], true)
            .is_empty(),
        "re-adding it seeds again rather than announcing a recovery"
    );
}

#[test]
fn each_host_is_tracked_on_its_own() {
    let mut watch = HostWatch::new();
    watch.observe(
        &[
            host("mac-w26h", Some(Reachability::Reachable)),
            host("ubu-01", Some(Reachability::Reachable)),
        ],
        true,
    );
    let notices = watch.observe(
        &[
            host("mac-w26h", Some(Reachability::Reachable)),
            host("ubu-01", Some(Reachability::Unreachable)),
        ],
        true,
    );
    assert_eq!(notices.len(), 1, "one host's trouble is not the other's");
    assert_eq!(notices[0].title, "ubu-01 · unreachable");
}

/// Opening the lid must not banner. The tailnet takes a few seconds to
/// come back, so the first polls after a resume fail — and without the
/// re-seed that is an "unreachable" followed by a "back online" for every
/// host, every time.
#[test]
fn a_reset_makes_the_next_reading_seed_rather_than_fire() {
    let mut watch = HostWatch::new();
    watch.observe(&[host("ubu-01", Some(Reachability::Reachable))], true);

    watch.reset();
    assert!(
        watch
            .observe(&[host("ubu-01", Some(Reachability::Unreachable))], true)
            .is_empty(),
        "the first reading after a resume is a seed, not a transition"
    );
    // …and the watch is live again straight afterwards, so a host that
    // really did die during the nap is still reported once it settles.
    let notices = watch.observe(&[host("ubu-01", Some(Reachability::Reachable))], true);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].title, "ubu-01 · back online");
}

#[test]
fn disabled_host_passes_still_advance_the_baseline() {
    let mut watch = HostWatch::new();
    watch.observe(&[host("ubu-01", Some(Reachability::Reachable))], true);
    assert!(watch
        .observe(&[host("ubu-01", Some(Reachability::Unreachable))], false)
        .is_empty());
    assert!(
        watch
            .observe(&[host("ubu-01", Some(Reachability::Unreachable))], true)
            .is_empty(),
        "re-enabling must not replay an outage that began while it was off"
    );
}

// MARK: - the derived vendor list

/// A store and a credential store, held together with the temp dir they
/// live in. `Store` reads a real file rather than a mock, the way
/// `crates/store`'s own tests do.
struct Fixture {
    _dir: tempfile::TempDir,
    store: Store,
    credentials: MemoryCredentialStore,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        // `false`: nothing is stored yet, so `migrate_v1_to_v2` has no
        // token to mint an account for. Each fixture below adds what it
        // needs afterwards.
        let mut store = Store::open_in(dir.path(), false).expect("open");
        // Service health added: what it derives is these tests' subject.
        store.settings_mut().service_health_enabled = true;
        Fixture {
            _dir: dir,
            store,
            credentials: MemoryCredentialStore::new(),
        }
    }

    fn vendors(&self) -> Vec<ActiveVendor> {
        active_vendors(&self.store, &self.credentials)
    }

    fn labels(&self) -> Vec<String> {
        self.vendors()
            .into_iter()
            .map(|vendor| vendor.label)
            .collect()
    }

    fn store_secret(&self, key: SecretKey, value: &str) {
        self.credentials.set_secret(key, value).expect("write");
    }
}

fn empty_store() -> Fixture {
    Fixture::new()
}

/// `n` GitHub accounts, each with the credential it owns — the v2 shape
/// (#288), one `VendorAccount` per identity rather than one token per
/// vendor.
fn store_with_github_accounts(n: usize) -> Fixture {
    let mut fixture = Fixture::new();
    for index in 0..n {
        let mut account = VendorAccount::new(VendorKind::GitHub, format!("account-{index}"), "");
        account.secret_account = SecretKey::VendorToken(account.id).account();
        fixture.store_secret(SecretKey::VendorToken(account.id), "github-pat");
        fixture.store.upsert_account(account);
    }
    fixture
}

/// Everything the five shipped vendors are derived from, all configured —
/// the machine the hardcoded list was written on.
fn store_with_all_credentials() -> Fixture {
    let mut fixture = store_with_github_accounts(1);
    fixture.store_secret(SecretKey::VercelApiToken, "vercel-token");
    fixture.store_secret(SecretKey::NeonApiKey, "neon-key");
    let mut settings = fixture.store.settings().clone();
    settings.azure_storage_account = "stexample".to_owned();
    settings.azure_cost_container = "cost-exports".to_owned();
    settings.claude_local_logs_enabled = true;
    fixture.store.set_settings(settings);
    fixture
}

/// The rule this list exists for. A store nobody has configured watches
/// **nothing**, because the five vendors this file used to ship were one
/// operator's stack — the same error `docs/APP-INTERNALS.md` records for container
/// grouping, where a shipped example rule groups a stranger's containers by
/// a rule they never wrote.
#[test]
fn a_store_with_no_credentials_derives_no_vendors() {
    assert!(
        empty_store().vendors().is_empty(),
        "a first-run store must not watch one operator's vendors on everyone's behalf"
    );
}

#[test]
fn one_github_credential_derives_exactly_one_github_tile() {
    let fixture = store_with_github_accounts(1);
    let vendors = fixture.vendors();
    assert_eq!(vendors.len(), 1);
    assert_eq!(vendors[0].service, ServiceId::GitHub);
    assert_eq!(vendors[0].label, "GitHub");
}

/// Derivation is per **vendor**, not per account: a status page is one page
/// however many credentials point at it.
#[test]
fn three_github_accounts_still_derive_one_tile() {
    assert_eq!(
        store_with_github_accounts(3).vendors().len(),
        1,
        "three accounts are three credentials and one status page"
    );
}

/// The regression guard. Removing the hardcoded list changes what the
/// current operator sees after upgrading, so the derived rule reproducing
/// today's five is asserted rather than assumed.
#[test]
fn a_fully_configured_store_derives_the_five_vendors_shipped_today() {
    let labels = store_with_all_credentials().labels();
    for expected in ["GitHub", "Anthropic", "Vercel", "Neon", "Azure"] {
        assert!(labels.contains(&expected.to_owned()), "missing {expected}");
    }
    assert_eq!(labels.len(), 5, "…and nothing beyond them: {labels:?}");
}

/// …in the order the panel lists them, so upgrading does not reshuffle the
/// rows either.
#[test]
fn the_derived_order_is_the_one_the_panel_lists_today() {
    let services: Vec<ServiceId> = store_with_all_credentials()
        .vendors()
        .into_iter()
        .map(|vendor| vendor.service)
        .collect();
    assert_eq!(services, ServiceId::ALL.to_vec());
}

/// A disabled account *"stays configured but is not polled"*, so a vendor
/// whose every account is switched off has nothing in the cockpit. The
/// credential is still sitting in the keychain, and must not resurrect the
/// tile behind the operator's back.
#[test]
fn a_vendor_whose_every_account_is_disabled_is_not_watched() {
    let mut fixture = store_with_github_accounts(2);
    let ids: Vec<Uuid> = fixture
        .store
        .accounts()
        .iter()
        .map(|account| account.id)
        .collect();
    for id in &ids {
        fixture.store.account_mut(*id).expect("account").enabled = false;
    }
    assert!(fixture.vendors().is_empty());

    // …and one of them coming back is enough, because one page is one page.
    fixture.store.account_mut(ids[0]).expect("account").enabled = true;
    assert_eq!(fixture.labels(), vec!["GitHub".to_owned()]);
}

/// A v1 store that has not migrated yet has no account, so the derivation
/// falls back to the credential the migration is waiting on. Without that
/// fallback an operator upgrading mid-flight loses their GitHub tile until
/// the next launch.
#[test]
fn a_v1_store_still_derives_github_from_the_token_its_migration_has_not_read() {
    let fixture = empty_store();
    fixture.store_secret(SecretKey::GitHubAccessToken, "github-pat");
    assert!(
        fixture.store.accounts().is_empty(),
        "the fixture opens with no token in sight, so no account is minted"
    );
    assert_eq!(fixture.labels(), vec!["GitHub".to_owned()]);
}

/// Adding any part of Anthropic is the evidence: the operator named it, so
/// the status page is worth watching whichever part they chose.
#[test]
fn anthropic_is_watched_once_any_part_of_it_is_added() {
    assert!(empty_store().vendors().is_empty());
    let mut logs = empty_store();
    logs.store.settings_mut().claude_local_logs_enabled = true;
    assert_eq!(logs.labels(), vec!["Anthropic".to_owned()]);
    let mut plan = empty_store();
    plan.store.settings_mut().claude_plan_usage_enabled = true;
    assert_eq!(plan.labels(), vec!["Anthropic".to_owned()]);
    let key = empty_store();
    key.store_secret(SecretKey::AnthropicAdminKey, "sk-ant-admin01-x");
    assert_eq!(key.labels(), vec!["Anthropic".to_owned()]);
}

/// A store from before the switches keeps its local logs on, so it has the
/// row whether or not this machine ever ran Claude Code. Unticking Local
/// usage is what takes it away.
#[test]
fn an_upgraded_store_has_the_row_until_local_usage_is_unticked() {
    let mut upgraded = empty_store();
    *upgraded.store.settings_mut() = serde_json::from_str("{}").expect("deserialize");
    assert_eq!(upgraded.labels(), vec!["Anthropic".to_owned()]);
    upgraded.store.settings_mut().claude_local_logs_enabled = false;
    assert!(upgraded.vendors().is_empty());
}

/// Service health is a source like any other, so a new store watches
/// nothing derived until it is added. A status page the operator added by
/// hand is its own source and keeps being watched.
#[test]
fn with_service_health_off_only_added_status_pages_are_watched() {
    let mut fixture = store_with_all_credentials();
    fixture.store.settings_mut().service_health_enabled = false;
    assert!(fixture.vendors().is_empty());
}

/// A locked keychain says nothing about the Admin key either way.
#[test]
fn an_unreadable_admin_key_is_not_a_tile_but_a_setting_still_is() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut store = Store::open_in(dir.path(), false).expect("open");
    store.settings_mut().service_health_enabled = true;
    assert!(active_vendors(&store, &UnreadableCredentialStore).is_empty());
    store.settings_mut().claude_plan_usage_enabled = true;
    assert_eq!(
        active_vendors(&store, &UnreadableCredentialStore)[0].service,
        ServiceId::Anthropic
    );
}

/// Azure stores no credential — the panel mints a container-scoped SAS per
/// poll from the operator's own `az` session — so its trigger is the
/// export's address, and **both halves** of it: `poll_azure` gates on the
/// pair, so an account without a container is a panel with no data in it.
#[test]
fn azure_is_derived_from_the_export_address_and_needs_both_halves() {
    let mut fixture = empty_store();
    let mut settings = fixture.store.settings().clone();
    settings.azure_storage_account = "stexample".to_owned();
    fixture.store.set_settings(settings.clone());
    assert!(
        fixture.vendors().is_empty(),
        "half an address reads no export, so there is nothing to watch yet"
    );

    settings.azure_cost_container = "cost-exports".to_owned();
    fixture.store.set_settings(settings);
    assert_eq!(fixture.labels(), vec!["Azure".to_owned()]);
}

/// Operator-added vendors (#294) are appended, carrying the page and the
/// component **they** picked — this build ships no adapter for them and
/// invents no name for them.
#[test]
fn an_operator_added_vendor_is_appended_with_the_page_it_was_given() {
    let mut fixture = store_with_github_accounts(1);
    let vendor = StatusVendor::new("Railway", "https://status.railway.app", "abc123", "API");
    let id = vendor.id;
    fixture.store.upsert_status_vendor(vendor);

    let vendors = fixture.vendors();
    assert_eq!(vendors.len(), 2, "appended, not merged: {vendors:?}");
    assert_eq!(vendors[0].service, ServiceId::GitHub, "derived ones lead");
    assert_eq!(vendors[1].service, ServiceId::Custom(id));
    assert_eq!(vendors[1].label, "Railway");
    assert_eq!(
        vendors[1].source,
        VendorSource::Statuspage {
            base_url: "https://status.railway.app".to_owned(),
            component_id: "abc123".to_owned(),
        }
    );
}

/// A disabled vendor stays configured and is not polled — the same rule
/// `StatusVendor::enabled` states, applied where the pass is assembled.
#[test]
fn a_disabled_operator_added_vendor_is_not_watched() {
    let mut fixture = empty_store();
    let mut vendor = StatusVendor::new("Railway", "https://status.railway.app", "abc123", "API");
    vendor.enabled = false;
    fixture.store.upsert_status_vendor(vendor);
    assert!(fixture.vendors().is_empty());
}

/// A credential store that fails every read — a keychain that will not
/// unlock. Value-free by construction, like `SecretError` itself.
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

/// `Unknown` is not `Absent`. A locked credential store has not told us
/// there is no GitHub token, so no GitHub tile is invented — and, equally,
/// the vendors that need no credential are still derived, because that
/// answer never depended on the keychain.
///
/// A store with no GitHub account at all is exactly the case that has to
/// ask, because a keychain that refuses is also what stops
/// `migrate_v1_to_v2` from minting one: no account here means "we do not
/// know yet", never "there is no GitHub".
#[test]
fn an_unreadable_credential_store_derives_only_what_it_did_not_need_to_ask_about() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut store = Store::open_in(dir.path(), false).expect("open");
    store.settings_mut().service_health_enabled = true;
    store.settings_mut().claude_local_logs_enabled = true;
    assert_eq!(
        active_vendors(&store, &UnreadableCredentialStore),
        vec![ActiveVendor {
            service: ServiceId::Anthropic,
            label: "Anthropic".to_owned(),
            subject: "the Claude API".to_owned(),
            source: VendorSource::Builtin,
        }],
        "a credential we could not read is unknown, and unknown is not a tile"
    );
}

/// Each service seeds on its own first reading. A vendor added to the map
/// three passes late must not have that first reading read as a change —
/// which is why there is no global `seeded` flag.
#[test]
fn each_service_seeds_independently() {
    let mut watch = StatusWatch::new();
    watch.observe(&[reading(Some(ComponentStatus::Operational))], true);
    // A second service appearing for the first time, alongside a settled one.
    let notices = watch.observe(
        &[
            reading(Some(ComponentStatus::Operational)),
            reading(Some(ComponentStatus::MajorOutage)),
        ],
        true,
    );
    // Same service twice in one pass is the closest this can get until more
    // variants exist: the second entry is a genuine change, the first is not.
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].title, "GitHub · major outage");
}
