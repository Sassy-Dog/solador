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
    let status = save_source_in(&app, "anthropic", &parts(&["subscription"]), None, false).unwrap();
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
        assert!(status.ends_with("saved."), "{kind}: unexpected save status");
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
    // The banner paths themselves, over `main.rs` (tests live here in
    // `main_tests.rs`, so `main.rs` carries no test-module body).
    let source = include_str!("main.rs").replace("\r\n", "\n");
    let source = source.as_str();
    assert_eq!(banner_path_errors(source), Vec::<String>::new());
    // Negative controls: a second `.notification()` and a fourth
    // `deliver_banners(` call each fail the same check.
    let extra_call = format!(
        "{source}\nfn billing_banner(app: &App) {{ deliver_banners(app, \"billing\", &[]); }}\n"
    );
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
        let refusal = save_source_in(&app, kind, &ticked, Some("sk-admin-x"), true).unwrap_err();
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
    let refusal = save_source_in(&app, "not-a-source", &parts(&["api"]), None, true).unwrap_err();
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
    let on = usage::ai_usage_view(&app.usage.lock().unwrap(), inputs(&app), &[], 1);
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
    let again = usage::ai_usage_view(&app.usage.lock().unwrap(), inputs(&app), &[], 1);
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
            &[],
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
        &[],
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
        let card = usage::ai_usage_view(&state, inputs, &[], panel::now_unix());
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
        &[],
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
            &[],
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
    assert!(
        receipt.starts_with("Removed work."),
        "receipt should start with Removed work."
    );
    assert!(
        receipt.contains("acme/widget"),
        "receipt should name orphaned repo"
    );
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

#[test]
fn checking_antigravity_forces_only_antigravity_and_leaves_claude_and_codex_waiting() {
    let (_dir, rt, app) = test_app();
    app.store
        .lock()
        .unwrap()
        .settings_mut()
        .antigravity_plan_usage_enabled = true;
    // Pretend both Claude and Antigravity already have active schedules so we
    // can assert Check clears only Antigravity's wait.
    let now = 1_700_000_000;
    {
        let mut usage = app.usage.lock().expect("usage state poisoned");
        let wait = subscription::schedule::Schedule {
            last_attempt: Some(now),
            not_before: Some(now + 600),
            rate_limited: 1,
            last_was_rate_limited: true,
            ..Default::default()
        };
        let mut schedules = subscription::schedule::Schedules::default();
        schedules.set(subscription::Provider::Claude, wait);
        schedules.set(subscription::Provider::Antigravity, wait);
        plan_usage::restore(&mut usage, &schedules, now, 15 * 60);
    }
    woken(&app.plan_usage_wake);

    let reply = rt.block_on(check_source_in(
        &app,
        "antigravity",
        std::time::Duration::from_millis(10),
    ));
    assert!(
        woken(&app.plan_usage_wake),
        "antigravity check wakes the plan loop"
    );
    assert_eq!(reply["check"]["pending"], true);
    let usage = app.usage.lock().expect("usage state poisoned");
    assert_eq!(
        plan_usage::gate(
            true,
            usage.plan(subscription::Provider::Antigravity),
            now,
            15 * 60
        ),
        plan_usage::Gate::Due,
        "antigravity wait was cleared for the explicit check"
    );
    assert_eq!(
        plan_usage::gate(
            true,
            usage.plan(subscription::Provider::Claude),
            now,
            15 * 60
        ),
        plan_usage::Gate::Wait(600),
        "claude's schedule was untouched"
    );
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
                    let (last_walk, last_pass) = (walks.last().unwrap(), passes.last().unwrap());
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
    let loops: [(&str, &tokio::sync::Notify); 10] = [
        ("github", &app.github_wake),
        ("services", &app.services_wake),
        ("usage", &app.usage_wake),
        ("azure", &app.azure_wake),
        ("actions billing", &app.actions_billing_wake),
        ("containers", &app.containers_wake),
        ("crons", &app.crons_wake),
        ("plan usage", &app.plan_usage_wake),
        ("host plans", &app.host_plans_wake),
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
    *app.usage.lock().unwrap() = usage::fixture_state(usage::Fixture::Measured, now, now - 7_000);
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
        error.starts_with("Could not save the refresh rate"),
        "{error}"
    );
    assert_eq!(github_secs(&app), (300, true), "the save rolled back");
    assert_eq!(windows_of(&app).0, 750, "the window kept the saved cadence");
    assert!(!woken(&app.github_wake), "a failed save wakes nothing");

    let error = panel_interval_clear_in(&app, "github").unwrap_err();
    assert!(
        error.starts_with("Could not save the refresh rate"),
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

/// The Refresh rates page is painted from what a save answers with.
#[test]
fn saving_a_rate_answers_with_the_new_one() {
    let (_dir, _rt, app) = app_with_remotes(1);
    panel_interval_save_in(&app, "services", 120).unwrap();
    let view = dashboard_view_in(1400.0, &app);
    let rows = view["refreshRates"]["rows"].as_array().unwrap();
    let services = rows.iter().find(|r| r["id"] == "services").unwrap();
    assert_eq!(services["valueText"], "2 minutes");
    assert_eq!(services["configured"], true);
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
fn stacked_view(local: Option<Value>, hosts: &[Arc<Mutex<HostState>>], available: f64) -> Value {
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
        plans: HostPlans::Unknown,
        plans_failure_logged: false,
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
    // `tests` lives here in `main_tests.rs`, so `main.rs` carries only
    // production code and never reads this table back.
    let whole = include_str!("main.rs").replace("\r\n", "\n");
    let source = whole.as_str();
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

/// The overview carries the window-size readout only while Settings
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

/// Autosize is off until asked for, travels on the overview's own reading,
/// and a drag that turns it off is saved, so a relaunch does not bring it back.
#[test]
fn autosize_is_saved_on_and_a_drag_saves_it_off() {
    let (dir, _rt, app) = app_with_remotes(0);
    let on_disk = || {
        let text = std::fs::read_to_string(dir.path().join("store.json")).unwrap();
        serde_json::from_str::<Value>(&text).unwrap()["settings"]["autosize_window"].clone()
    };
    assert_eq!(dashboard_view_in(1400.0, &app)["autosize"], false);
    set_autosize(&app, true).unwrap();
    assert_eq!(dashboard_view_in(1400.0, &app)["autosize"], true);
    assert_eq!(on_disk(), true);
    autosize_dragged_off(&app);
    assert_eq!(dashboard_view_in(1400.0, &app)["autosize"], false);
    assert_eq!(on_disk(), false);
}

/// A save that fails leaves the setting as it was, except after a drag: the
/// window has stopped following, so the page must hear that.
#[test]
fn autosize_that_cannot_be_saved_still_matches_the_window() {
    let (_dir, _rt, app) = app_with_remotes(0);
    set_autosize(&app, true).unwrap();
    break_store_saves(&app);
    let refused = set_autosize(&app, false).unwrap_err();
    assert!(
        refused.starts_with("Could not save the autosize setting: "),
        "{refused}"
    );
    assert_eq!(dashboard_view_in(1400.0, &app)["autosize"], true);
    autosize_dragged_off(&app);
    assert_eq!(dashboard_view_in(1400.0, &app)["autosize"], false);
}

/// Minimizing is apart from the layout: saving a layout, Undo's included,
/// never opens a tile again.
#[test]
fn a_layout_save_keeps_what_is_minimized() {
    let (_dir, _rt, app) = app_with_remotes(0);
    tile_in(&app, "r", "ghWorkflows", "all", false);
    let mut store = app.store.lock().unwrap();
    let acme = minimize::owner_key("acme");
    minimize::set(&mut store, "r", Some(&acme), true).unwrap();
    let layout = store.dashboard().cloned().unwrap();
    let revision = layout.revision;
    persist_dashboard(&mut store, layout, revision).unwrap();
    assert!(store.settings().minimized["r"].items.contains(&acme));
}

/// A copy starts as minimized as its original, or it would show the names the
/// original keeps back. A save that fails leaves no entry behind.
#[test]
fn a_duplicate_copies_what_is_minimized() {
    let (_dir, _rt, app) = app_with_remotes(0);
    tile_in(&app, "r", "ghWorkflows", "all", false);
    let copy_of = |store: &Store, id: &str| {
        let mut layout = store.dashboard().cloned().unwrap();
        let mut tile = layout.tiles.iter().find(|t| t.id == "r").unwrap().clone();
        tile.id = id.into();
        layout.tiles.push(tile);
        layout
    };
    {
        let mut store = app.store.lock().unwrap();
        let acme = minimize::owner_key("acme");
        minimize::set(&mut store, "r", Some(&acme), true).unwrap();
        let layout = copy_of(&store, "copy");
        let revision = layout.revision;
        persist_dashboard_copying(&mut store, layout, revision, Some("r")).unwrap();
        let minimized = &store.settings().minimized;
        assert_eq!(minimized["copy"], minimized["r"]);
    }
    break_store_saves(&app);
    let mut store = app.store.lock().unwrap();
    let layout = copy_of(&store, "second");
    let revision = layout.revision;
    persist_dashboard_copying(&mut store, layout, revision, Some("r")).unwrap_err();
    assert!(!store.settings().minimized.contains_key("second"));
}

/// Before the first layout save the default tiles are the dashboard's own, not
/// copies, so duplicating one leaves the others as they were.
#[test]
fn a_duplicate_on_a_never_saved_dashboard_leaves_the_other_tiles_alone() {
    let (_dir, _rt, app) = app_with_remotes(0);
    let mut store = app.store.lock().unwrap();
    assert!(store.dashboard().is_none());
    let mut layout = dashboard::default_layout();
    let first = layout.tiles[0].clone();
    minimize::set(&mut store, &first.id, None, true).unwrap();
    layout.tiles.push(store::DashboardTile {
        id: "copy".into(),
        ..first.clone()
    });
    persist_dashboard_copying(&mut store, layout, 0, Some(&first.id)).unwrap();
    let minimized: Vec<&String> = store.settings().minimized.keys().collect();
    assert_eq!(minimized, ["copy", first.id.as_str()]);
}

/// The poller's own path to an approval notification, on the default dashboard
/// and on a saved one.
#[test]
fn an_approval_for_a_minimized_repo_is_announced_without_its_name() {
    use ::github::workflows::{health, RepoCounts, WorkflowRun};
    let now = chrono::Utc::now();
    let run = WorkflowRun {
        id: 1,
        name: "Release".into(),
        event: "push".into(),
        status: "waiting".into(),
        html_url: "https://github.com/acme/widget/actions/runs/1".into(),
        created_at: now.to_rfc3339(),
        head_branch: Some("main".into()),
        conclusion: None,
        run_started_at: None,
        display_title: None,
    };
    let parked = [health(
        "acme/widget",
        &[run],
        None,
        RepoCounts::default(),
        now,
    )];
    for saved in [false, true] {
        let (_dir, _rt, app) = app_with_remotes(0);
        let mut layout = dashboard::default_layout();
        let tile = layout.tiles.iter_mut().find(|t| t.source == "ghWorkflows");
        let id = tile.map(|t| {
            t.id = if saved { "mine".into() } else { t.id.clone() };
            t.id.clone()
        });
        if saved {
            app.store.lock().unwrap().save_dashboard(layout).unwrap();
        }
        let acme = minimize::owner_key("acme");
        minimize::set(
            &mut app.store.lock().unwrap(),
            &id.unwrap(),
            Some(&acme),
            true,
        )
        .unwrap();
        assert!(
            approval_notices(&app, &[]).is_empty(),
            "the first only seeds"
        );
        let notices = approval_notices(&app, &parked);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].title, "A repo needs approval", "saved: {saved}");
    }
}

/// The two answers the page paints repos from: the overview and a tile's Full
/// view, through the functions the commands call.
#[test]
fn what_the_page_is_sent_leaves_out_a_minimized_owners_repos() {
    let (_dir, _rt, app) = app_with_remotes(0);
    tile_in(&app, "r", "ghWorkflows", "all", false);
    *app.github.lock().unwrap() = github::owners_fixture_state(chrono::Utc::now());
    let sent = || {
        let view = dashboard_view_in(1400.0, &app);
        let tile = view["tiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == "r")
            .unwrap()
            .clone();
        let full = scope_to_tile(&app, "ghWorkflows", Some("r"), || repos_unscoped(&app)).unwrap();
        (tile.to_string(), full.to_string())
    };
    let (tile, full) = sent();
    assert!(tile.contains("cogwheel") && full.contains("cogwheel"));
    let acme = minimize::owner_key("acme");
    minimize::set(&mut app.store.lock().unwrap(), "r", Some(&acme), true).unwrap();
    let (tile, full) = sent();
    assert!(!tile.contains("cogwheel") && !full.contains("cogwheel"));
    assert!(tile.contains("caliper") && full.contains("caliper"));
}

/// The footer is left whole by a tile's scope, so it can name an owner the
/// tile keeps no repo of. Minimizing the tile hides that name too.
#[test]
fn a_full_views_footer_hides_an_owner_outside_the_tiles_repos() {
    let (_dir, _rt, app) = app_with_remotes(0);
    tile_in(&app, "r", "ghWorkflows", "all", false);
    let mut layout = app.store.lock().unwrap().dashboard().cloned().unwrap();
    let tile = layout.tiles.iter_mut().find(|t| t.id == "r").unwrap();
    tile.selected_repos = vec!["acme/cogwheel".into()];
    tile.minimized_owners = "nothing".into();
    app.store.lock().unwrap().save_dashboard(layout).unwrap();
    *app.github.lock().unwrap() = github::owners_fixture_state(chrono::Utc::now());
    minimize::set(&mut app.store.lock().unwrap(), "r", None, true).unwrap();
    let full = scope_to_tile(&app, "ghWorkflows", Some("r"), || {
        let mut payload = repos_unscoped(&app);
        payload["footer"] = json!({"text": "globex: token refused", "color": "#fff"});
        payload
    })
    .unwrap();
    assert_eq!(full["footer"]["text"], "Minimized: token refused");
}

/// A source's tile id is the lowest free one, so a source added again takes
/// the id its removed tile had. The new tile is not the old one. A tile already
/// there keeps what is minimized on it.
#[test]
fn a_source_added_again_brings_an_open_tile() {
    let (_dir, _rt, app) = test_app();
    let minimized = |app: &App, id: &str| {
        let store = app.store.lock().unwrap();
        store.settings().minimized.contains_key(id)
    };
    let has = |app: &App| minimized(app, "added-usage-1");
    save_source_in(&app, "neon", &parts(&["neon"]), Some("nk"), true).unwrap();
    for id in ["added-usage-1", "overview-hosts"] {
        minimize::set(&mut app.store.lock().unwrap(), id, None, true).unwrap();
    }
    save_source_removing_in(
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
    assert!(has(&app), "kept until something takes the id");
    save_source_in(&app, "neon", &parts(&["neon"]), Some("nk"), true).unwrap();
    assert!(!has(&app));
    assert!(minimized(&app, "overview-hosts"));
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

// MARK: hosts' plan limits

const PLANS_HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// What an agent answers with one Claude reading `age` seconds old.
fn claude_plans(age: u64) -> wire::Plans {
    serde_json::from_value(json!({ "plans": [{
        "provider": "claude",
        "fingerprint": PLANS_HEX,
        "intervalSeconds": 900,
        "reading": {
            "ageSeconds": age,
            "plan": "Ultra",
            "windows": [{ "spanMinutes": 10_080, "usedPercent": 31.0 }],
        },
    }]}))
    .unwrap()
}

/// [`record_host_plans`] for a reply that lands in the second it was asked for.
fn record_at(
    s: &mut HostState,
    result: Result<Option<wire::Plans>, AgentError>,
    at: u64,
) -> Option<String> {
    record_host_plans(s, result, at, at)
}

/// When the one reading in `plans` was taken, on this machine's clock.
fn read_at(plans: &HostPlans) -> Option<u64> {
    match plans {
        HostPlans::Reported(reports) => Some(reports[0].reading.as_ref()?.read_at),
        HostPlans::Unknown | HostPlans::NotAsked | HostPlans::Unsupported => None,
    }
}

#[test]
fn a_failed_plans_read_keeps_the_last_one_and_it_goes_on_ageing() {
    let mut s = live_state();
    assert_eq!(s.plans, HostPlans::Unknown, "nobody has told us yet");
    record_at(&mut s, Ok(Some(claude_plans(60))), 10_000);
    assert_eq!(read_at(&s.plans), Some(9_940));

    for err in [
        AgentError::Unreachable("blip".into()),
        AgentError::AuthFailed,
        AgentError::HttpStatus(503),
        AgentError::DecodeFailed("skew".into()),
    ] {
        record_at(&mut s, Err(err), 12_000);
        assert_eq!(read_at(&s.plans), Some(9_940), "an error moved the reading");
    }
}

/// An agent rolled back to a build without the route no longer says what the
/// newer one said, and an opted-out one says it reports none.
#[test]
fn an_older_agent_and_an_empty_list_each_replace_the_last_answer() {
    let mut s = live_state();
    record_at(&mut s, Ok(Some(claude_plans(60))), 10_000);
    record_at(&mut s, Ok(None), 10_060);
    assert_eq!(s.plans, HostPlans::Unsupported);
    record_at(&mut s, Err(AgentError::HttpStatus(500)), 10_120);
    assert_eq!(s.plans, HostPlans::Unsupported);
    record_at(&mut s, Ok(Some(wire::Plans::default())), 10_180);
    assert_eq!(s.plans, HostPlans::Reported(vec![]));
}

/// Received at T and 60 s old, then the lid closed for 8 h. `received_at` is
/// the wall clock, which the sleep moved.
#[test]
fn a_reading_received_before_a_long_sleep_is_not_current() {
    const T: u64 = 1_792_843_200;
    let mut s = live_state();
    record_at(&mut s, Ok(Some(claude_plans(60))), T);
    let HostPlans::Reported(reports) = &s.plans else {
        panic!("the reply was not kept");
    };
    let source = plan_usage::host_source(&Uuid::nil(), "studio-mac", &reports[0]);
    assert!(viewmodel::plan_sources::is_current(&source, T));
    assert!(!viewmodel::plan_sources::is_current(
        &source,
        T + 8 * 60 * 60
    ));
}

#[test]
fn only_a_round_trip_no_awake_machine_takes_was_slept_through() {
    const T: u64 = 1_792_843_200;
    let limit = HOST_PLANS_MAX_ROUND_TRIP_SECS;
    assert_eq!(limit, 2 * agentclient::REQUEST_TIMEOUT.as_secs());
    assert!(!slept_through(T, T));
    assert!(!slept_through(
        T,
        T + agentclient::REQUEST_TIMEOUT.as_secs()
    ));
    assert!(!slept_through(T, T + limit));
    assert!(slept_through(T, T + limit + 1));
    assert!(slept_through(T, T + 8 * 60 * 60));
    // A clock set back while the request was out.
    assert!(!slept_through(T, T - 3_600));
    assert!(!slept_through(u64::MAX, 0));
}

/// The reply was in the socket when the lid closed. Dated by the wake, an
/// 8-hour-old reading would pass for a minute old.
#[test]
fn a_plans_reply_the_machine_slept_through_keeps_the_last_answer() {
    const T: u64 = 1_792_843_200;
    const WOKE: u64 = T + 8 * 60 * 60;
    let mut s = live_state();
    for late in [Some(claude_plans(60)), None] {
        record_at(&mut s, Ok(Some(claude_plans(60))), T - 60);
        assert_eq!(record_host_plans(&mut s, Ok(late), T, WOKE), None);
        assert_eq!(
            read_at(&s.plans),
            Some(T - 120),
            "the late reply was believed"
        );
    }
    // With nothing held, nothing is known yet.
    let mut s = live_state();
    record_host_plans(&mut s, Ok(Some(claude_plans(60))), T, WOKE);
    assert_eq!(s.plans, HostPlans::Unknown);
    // The next pass, after the wake, is an ordinary one.
    record_host_plans(&mut s, Ok(Some(claude_plans(60))), WOKE, WOKE + 1);
    assert_eq!(read_at(&s.plans), Some(WOKE + 1 - 60));
}

/// A second request to a host whose data is arriving fine must not be able to
/// redden its card, as with the health poll.
#[test]
fn a_failed_plans_read_changes_nothing_else_about_the_host() {
    let mut s = live_state();
    let before = view_for(&s);
    for _ in 0..3 {
        for err in [
            AgentError::Unreachable("refused".into()),
            AgentError::AuthFailed,
            AgentError::CertificateChanged,
            AgentError::HttpStatus(503),
        ] {
            record_at(&mut s, Err(err), 10_000);
        }
    }
    assert_eq!(view_for(&s), before);
    assert!(s.error.is_none() && s.error_kind.is_none());
    assert_eq!(s.consecutive_failures, 0);
}

/// What only this request can show is said once per streak. A host that is
/// down, or that refuses the token or the pairing, says so on its own card.
#[test]
fn a_plans_route_that_fails_is_logged_once_until_it_answers() {
    let mut s = live_state();
    for err in [
        AgentError::Unreachable("MARKER".into()),
        AgentError::AuthFailed,
        AgentError::CertificateChanged,
        AgentError::NoTls,
    ] {
        assert_eq!(record_at(&mut s, Err(err), 1), None);
    }
    let line = record_at(&mut s, Err(AgentError::DecodeFailed("MARKER".into())), 1)
        .expect("the first unreadable answer is logged");
    assert!(
        line.contains("test-host") && !line.contains("MARKER"),
        "{line}"
    );
    assert_eq!(record_at(&mut s, Err(AgentError::HttpStatus(500)), 2), None);
    assert_eq!(
        record_at(&mut s, Err(AgentError::Unreachable("x".into())), 3),
        None
    );
    assert_eq!(
        record_at(&mut s, Err(AgentError::HttpStatus(500)), 4),
        None,
        "still the same streak"
    );
    assert_eq!(record_at(&mut s, Ok(Some(claude_plans(1))), 5), None);
    assert!(record_at(&mut s, Err(AgentError::HttpStatus(500)), 6).is_some());
}

/// A stand-in agent whose `/v1/plans` answers `template`.
fn plans_agent(
    rt: &tokio::runtime::Runtime,
    template: wiremock::ResponseTemplate,
) -> wiremock::MockServer {
    rt.block_on(async {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::path("/v1/plans"))
            .respond_with(template)
            .mount(&server)
            .await;
        server
    })
}

fn plans_reply(age: u64) -> wiremock::ResponseTemplate {
    wiremock::ResponseTemplate::new(200).set_body_json(claude_plans(age))
}

/// Files `server` as a watched host, with a token unless `token` is empty.
fn watch_host(app: &App, name: &str, server: &wiremock::MockServer, token: &str) -> Uuid {
    let mut host = Host::new(name, "127.0.0.1");
    host.port = server.address().port();
    let id = host.id;
    app.store.lock().unwrap().upsert_host(host);
    if !token.is_empty() {
        app.credentials
            .set_secret(SecretKey::HostToken(id), token)
            .unwrap();
    }
    reload_hosts(app);
    id
}

fn plans_requests(rt: &tokio::runtime::Runtime, server: &wiremock::MockServer) -> usize {
    rt.block_on(server.received_requests())
        .unwrap()
        .iter()
        .filter(|request| request.url.path() == "/v1/plans")
        .count()
}

#[test]
fn a_plans_pass_asks_every_host_and_reports_in_settings_order() {
    let (_dir, rt, app) = test_app();
    let app = Arc::new(app);
    let server = plans_agent(&rt, plans_reply(60));
    let old = plans_agent(&rt, wiremock::ResponseTemplate::new(404));
    // Settings lists hosts as they were added; the cockpit sorts them by name.
    let studio = watch_host(&app, "studio-mac", &server, "t");
    let build = watch_host(&app, "build-mac", &old, "t");
    let no_token = watch_host(&app, "attic-mac", &server, "");

    let before = panel::now_unix();
    rt.block_on(poll_host_plans(&app));
    let after = panel::now_unix();

    let reports = host_plan_reports(&app);
    let order: Vec<(Uuid, &str)> = reports.iter().map(|(id, n, _)| (*id, n.as_str())).collect();
    assert_eq!(
        order,
        [
            (studio, "studio-mac"),
            (build, "build-mac"),
            (no_token, "attic-mac")
        ]
    );
    let read = read_at(&reports[0].2).expect("the answer was kept");
    assert!((before - 60..=after - 60).contains(&read));
    assert_eq!(reports[1].2, HostPlans::Unsupported);
    assert_eq!(reports[2].2, HostPlans::NotAsked);
    assert_eq!(plans_requests(&rt, &server), 1, "no token, no request");
}

#[test]
fn a_removed_host_takes_its_plans_with_it() {
    let (_dir, rt, app) = test_app();
    let app = Arc::new(app);
    let server = plans_agent(&rt, plans_reply(60));
    let gone = watch_host(&app, "studio-mac", &server, "t");
    let kept = watch_host(&app, "build-mac", &server, "t");
    rt.block_on(poll_host_plans(&app));
    assert_eq!(host_plan_reports(&app).len(), 2);

    remove_host_response(&app, &gone.to_string());
    let left = host_plan_reports(&app);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].0, kept);
    assert!(
        read_at(&left[0].2).is_some(),
        "the other host keeps its own"
    );
}

/// From the agent's reply to the tile, with every switch of this machine's off.
#[test]
fn a_hosts_plan_reaches_the_ai_usage_tile() {
    let (_dir, rt, app) = test_app();
    let app = Arc::new(app);
    let server = plans_agent(&rt, plans_reply(60));
    let id = watch_host(&app, "studio-mac", &server, "t");
    assert!(ai_usage_unscoped(&app)["plans"]
        .as_array()
        .unwrap()
        .is_empty());
    rt.block_on(poll_host_plans(&app));
    let payload = ai_usage_unscoped(&app);
    assert_eq!(payload["plans"].as_array().unwrap().len(), 1);
    assert_eq!(payload["plans"][0]["label"], "Claude · Ultra");
    let note = payload["plans"][0]["source"].as_str().unwrap();
    assert!(note.starts_with("from studio-mac · 1m"), "{note}");

    remove_host_response(&app, &id.to_string());
    assert!(ai_usage_unscoped(&app)["plans"]
        .as_array()
        .unwrap()
        .is_empty());
}

/// A host that cannot be read has not said it reads no plans, so the tile waits
/// for it and says so, through a failed first request too; an answer ends that,
/// and a host that is never asked never starts it.
#[test]
fn the_setup_sentence_waits_for_every_host_that_is_asked() {
    let setup = settings::none_added_message();
    let waiting = "No AI usage yet \u{2014} studio-mac hasn\u{2019}t answered";
    let empty = wiremock::ResponseTemplate::new(200).set_body_json(wire::Plans { plans: vec![] });
    for (what, reply, token, before, after) in [
        (
            "a 404",
            wiremock::ResponseTemplate::new(404),
            "t",
            waiting,
            setup.as_str(),
        ),
        ("an empty list", empty.clone(), "t", waiting, setup.as_str()),
        (
            "a failed first request",
            wiremock::ResponseTemplate::new(500),
            "t",
            waiting,
            waiting,
        ),
        ("no token", empty, "", setup.as_str(), setup.as_str()),
    ] {
        let (_dir, rt, app) = test_app();
        let app = Arc::new(app);
        {
            let mut usage = app.usage.lock().unwrap();
            usage.anthropic_api_mut().unconfigure();
            usage.openai_api_mut().unconfigure();
        }
        let server = plans_agent(&rt, reply);
        let id = watch_host(&app, "studio-mac", &server, token);
        let says = || ai_usage_unscoped(&app)["message"]["text"].clone();
        assert_eq!(says(), before, "{what}, before");
        rt.block_on(poll_host_plans(&app));
        assert_eq!(says(), after, "{what}, after");

        // Disabled, it is not asked either.
        app.store.lock().unwrap().host_mut(id).unwrap().enabled = false;
        reload_hosts(&app);
        assert_eq!(says(), setup, "{what}, disabled");
    }
}

/// A reply belongs to the host as it was when it was asked. Each edit lands
/// while the reply is on its way, and the answer must not be filed under what
/// the row says now.
#[test]
fn a_reply_to_a_host_that_changed_meanwhile_is_dropped() {
    type Edit = fn(&Arc<App>, Uuid);
    let edits: [(&str, Edit); 4] = [
        ("removed", |app, id| {
            remove_host_response(app, &id.to_string());
        }),
        ("address", |app, id| {
            let mut store = app.store.lock().unwrap();
            store.host_mut(id).unwrap().address = "localhost".into();
            drop(store);
            reload_hosts(app);
        }),
        ("token", |app, id| {
            app.credentials
                .set_secret(SecretKey::HostToken(id), "replaced")
                .unwrap();
            restart_host_task(app, id);
            reload_hosts(app);
        }),
        ("pin", |app, id| {
            let mut store = app.store.lock().unwrap();
            store.host_mut(id).unwrap().tls_fingerprint =
                Some(certpin::format(&[0x11; certpin::DIGEST_LEN]));
            drop(store);
            reload_hosts(app);
        }),
    ];
    for (what, edit) in edits {
        let (_dir, rt, app) = test_app();
        let app = Arc::new(app);
        let slow = plans_reply(60).set_delay(std::time::Duration::from_millis(600));
        let server = plans_agent(&rt, slow);
        let id = watch_host(&app, "studio-mac", &server, "t");

        let pass = rt.spawn({
            let app = Arc::clone(&app);
            async move { poll_host_plans(&app).await }
        });
        // The request has arrived, so it is in flight; its reply is not due yet.
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while plans_requests(&rt, &server) == 0 {
            assert!(Instant::now() < deadline, "{what}: never asked");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        edit(&app, id);
        rt.block_on(pass).unwrap();

        assert!(
            host_plan_reports(&app)
                .iter()
                .all(|(_, _, plans)| *plans == HostPlans::Unknown),
            "{what}: the old host's answer was kept"
        );
    }
}

/// A rename is not another host: the answer stays, under the new name.
#[test]
fn a_renamed_host_keeps_its_plans() {
    let (_dir, rt, app) = test_app();
    let app = Arc::new(app);
    let server = plans_agent(&rt, plans_reply(60));
    let id = watch_host(&app, "studio-mac", &server, "t");
    rt.block_on(poll_host_plans(&app));
    app.store.lock().unwrap().host_mut(id).unwrap().name = "den-mac".into();
    reload_hosts(&app);
    let reports = host_plan_reports(&app);
    assert_eq!(reports[0].1, "den-mac");
    assert!(read_at(&reports[0].2).is_some());
}

/// The plan loop's question, from the agent's reply to Settings' sentence.
#[test]
fn a_hosts_reading_leaves_this_machines_to_it() {
    let (_dir, rt, app) = test_app();
    let app = Arc::new(app);
    let server = plans_agent(&rt, plans_reply(60));
    let id = watch_host(&app, "studio-mac", &server, "t");
    let claude = subscription::Provider::Claude;
    let identity = subscription::identity::Identity {
        fingerprint: subscription::identity::Fingerprint::parse(PLANS_HEX),
        since: Some(0),
    };
    assert!(!plan_left_to_a_host(&app, claude, identity), "not answered");
    rt.block_on(poll_host_plans(&app));
    assert!(plan_left_to_a_host(&app, claude, identity));
    assert!(!plan_left_to_a_host(
        &app,
        subscription::Provider::Codex,
        identity
    ));
    app.usage
        .lock()
        .unwrap()
        .plan_mut(claude)
        .note(claude, identity.fingerprint, 0);
    assert_eq!(part_reads(&app).left_to[0].2.host, "studio-mac");

    remove_host_response(&app, &id.to_string());
    assert!(!plan_left_to_a_host(&app, claude, identity));
    assert!(part_reads(&app).left_to.is_empty());
}

/// The loop asks once at launch and again as soon as it is woken, not a minute
/// later.
#[test]
fn a_wake_asks_the_hosts_at_once() {
    let (_dir, rt, app) = test_app();
    let app = Arc::new(app);
    let server = plans_agent(&rt, plans_reply(60));
    watch_host(&app, "studio-mac", &server, "t");
    let running = rt.spawn(host_plans_loop(Arc::clone(&app)));
    let wait_for = |count: usize| {
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while plans_requests(&rt, &server) < count {
            assert!(Instant::now() < deadline, "request {count} never came");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    wait_for(1);
    wake_after_resume(&app);
    wait_for(2);
    running.abort();
    assert_eq!(HOST_PLANS_INTERVAL.as_secs(), 60);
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
        serde_json::from_str(include_str!("../../../tests/fixtures/snapshot_mac.json")).unwrap();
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
        assert!(
            add_host_connection(&mut store, &credentials, (name, address, 7878), "t", None)
                .is_err()
        );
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
/// sentence points at the account page's Setup, not at "Settings".
#[test]
fn discovery_no_token_reason_names_the_pages_section() {
    let reason = account_token_missing_in_settings_message();
    assert!(
        reason != ACCOUNT_TOKEN_MISSING_MESSAGE,
        "the Settings sentence should differ from the panel's"
    );
    assert!(
        reason.contains(settings::SETUP_HEADING),
        "the Settings sentence should name the page's section"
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

/// The showcase overview is the hero on solador.app and in the README, and it
/// shows what an operator can build beyond the defaults: GitHub Repos across
/// the row, AI Usage's provider cards, and the Azure Cost card. The shipped
/// default a fresh install opens on is not bent to suit the picture.
#[test]
fn the_showcase_layout_goes_beyond_the_defaults() {
    let vm = dump_showcase_dashboard();
    let tiles = vm["tiles"].as_array().expect("tiles");
    let tile = |source: &str| {
        tiles
            .iter()
            .find(|t| t["source"] == source)
            .unwrap_or_else(|| panic!("a {source} tile in the showcase"))
    };
    assert_eq!(tile("ghWorkflows")["width"], "wide");
    tile("aiUsage");
    tile("azureCost");
    // "One an operator could build": the layout passes the same check an edit
    // from the overview's editor must, so a mistyped width or source fails here.
    dashboard::validate(&showcase_layout())
        .expect("the showcase layout is one an operator could save");

    // Literal, not `SHIPPED_TILES`: `default_layout()` is built from that list,
    // so comparing the two could never fail.
    let shipped: Vec<String> = dashboard::default_layout()
        .tiles
        .iter()
        .map(|t| t.source.clone())
        .collect();
    assert_eq!(
        shipped,
        [
            "hosts",
            "ghWorkflows",
            "ghRunners",
            "services",
            "sentryCrons"
        ],
        "the shipped default a fresh install opens on is not bent to suit the hero"
    );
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

/// The `--plan-hosts` fixture is the case the feature exists for: this machine's
/// Claude sign-in has expired and its figures are old, a host has current ones for
/// the same subscription, and another host is signed in to a second one with the
/// same plan name.
#[test]
fn the_plan_hosts_dump_has_two_claude_cards_from_two_hosts_and_no_warning() {
    let vm = dump_ai_usage(usage::Fixture::PlanHosts, false);
    let plans = vm["plans"].as_array().expect("plans");
    let field =
        |key: &str| -> Vec<&str> { plans.iter().map(|p| p[key].as_str().expect(key)).collect() };
    assert_eq!(
        field("label"),
        [
            "Claude \u{b7} Ultra \u{b7} studio-mac",
            "Claude \u{b7} Ultra \u{b7} build-box"
        ]
    );
    assert_eq!(
        field("source"),
        [
            "from studio-mac \u{b7} 4m ago",
            "from build-box \u{b7} 11m ago"
        ]
    );
    let ids = field("id");
    assert_ne!(ids[0], ids[1]);
    assert!(ids.iter().all(|id| id.starts_with("claude-plan:")));
    assert!(vm["footer"].is_null() && vm["freshness"].is_null());
    // The expired sign-in is real in the fixture: with the hosts left out it
    // is what the tile warns of.
    let alone = usage::ai_usage_view(
        &dump_usage_state(usage::Fixture::PlanHosts, false),
        dump_plan_inputs(usage::Fixture::PlanHosts),
        &[],
        USAGE_DUMP_NOW,
    );
    assert!(alone["footer"].to_string().contains("has expired"));
}

/// The overview's `--plan-hosts` tile is one saved for Claude's plan before it
/// could have two cards, and it keeps both.
#[test]
fn the_plan_hosts_dashboard_tile_saved_for_claudes_plan_keeps_both_cards() {
    let vm = dump_plan_hosts_dashboard();
    let tile = vm["tiles"]
        .as_array()
        .expect("tiles")
        .iter()
        .find(|t| t["source"] == "aiUsage")
        .expect("the AI Usage tile");
    let saved = vm["layout"]["tiles"]
        .as_array()
        .expect("layout")
        .iter()
        .find(|t| t["id"] == tile["id"])
        .expect("its stored entry");
    assert_eq!(saved["scope"], "item:claude-plan");
    assert_eq!(tile["rows"].as_array().expect("rows").len(), 2);
}

/// The settings fixture must be stable across dumps (ids the Playwright
/// suite can address) and mixed (both sides of every badge), or the specs
/// it drives are only ever exercising one branch.
#[test]
fn the_settings_dump_is_stable_and_covers_both_sides_of_every_badge() {
    let vm = dump_settings(false);
    assert_eq!(
        vm,
        dump_settings(false),
        "the fixture must not vary per run"
    );

    let rows = vm["hosts"]["rows"].as_array().expect("host rows");
    assert_eq!(rows.len(), 3);
    // (#489) The Playwright suite paints these three: behind (amber), at
    // the newest verified release, and a host that has reported nothing.
    let states: Vec<&str> = rows
        .iter()
        .map(|row| row["agentRelease"]["state"].as_str().expect("state"))
        .collect();
    assert_eq!(states, ["behind", "up-to-date", "host-unknown"]);
    // One host reports plans, one of them failing in the host's own words, and
    // the others report none.
    assert_eq!(
        rows[0]["plans"],
        "Plan limits: Claude (Claude Code's sign-in has expired — run it to refresh \
         on the host), Codex"
    );
    assert!(rows[1]["plans"].is_null() && rows[2]["plans"].is_null());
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
    let rows = dump_settings(false)["services"]["rows"]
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
    let view = dump_settings(false);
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

/// The settings list repaints its tiles from the dashboard's own answers while
/// a tile page is open, so the two must send the same group.
#[test]
fn the_settings_list_and_the_dashboard_send_the_same_tiles_group() {
    let (_dir, _rt, app) = app_with_remotes(1);
    let settings = settings_payload(&app);
    let group = &settings["nav"]["groups"][0];
    assert_eq!(group["id"], "tiles");
    assert_eq!(*group, dashboard_view_in(1400.0, &app)["tilesGroup"]);
}
