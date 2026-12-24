//! The overview's "Sources · N" chip (#871): counted from a cached credential
//! snapshot, never from a credential-store read on a dashboard refresh.
//!
//! The snapshot is `None` until launch (or a Settings payload) fills it, and
//! `None` is unknown, so it adds no chip. Every command that can change a row's
//! credential answers with the Settings payload, which refreshes the snapshot;
//! the handoff channel's host add refreshes it itself (`handoff.rs`).

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use store::{MemoryCredentialStore, SecretError};

/// A credential store that counts every read, so a test can say how many a
/// dashboard refresh made.
struct CountingCredentialStore {
    inner: MemoryCredentialStore,
    reads: Arc<AtomicUsize>,
}

impl CredentialStore for CountingCredentialStore {
    fn secret(&self, key: SecretKey) -> Result<Option<String>, SecretError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.secret(key)
    }

    fn set_secret(&self, key: SecretKey, value: &str) -> Result<(), SecretError> {
        self.inner.set_secret(key, value)
    }

    fn delete_secret(&self, key: SecretKey) -> Result<(), SecretError> {
        self.inner.delete_secret(key)
    }

    fn secret_bytes(&self, key: SecretKey) -> Result<Option<Vec<u8>>, SecretError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.secret_bytes(key)
    }

    fn set_secret_bytes(&self, key: SecretKey, value: &[u8]) -> Result<(), SecretError> {
        self.inner.set_secret_bytes(key, value)
    }
}

fn app_over(
    credentials: impl CredentialStore + Send + Sync + 'static,
) -> (tempfile::TempDir, tokio::runtime::Runtime, App) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open_in(dir.path(), false).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let reporting = start_crash_reporting(&store);
    let app = new_app(store, credentials, rt.handle().clone(), reporting);
    (dir, rt, app)
}

fn counting_app() -> (
    tempfile::TempDir,
    tokio::runtime::Runtime,
    App,
    Arc<AtomicUsize>,
) {
    let reads = Arc::new(AtomicUsize::new(0));
    let (dir, rt, app) = app_over(CountingCredentialStore {
        inner: MemoryCredentialStore::new(),
        reads: Arc::clone(&reads),
    });
    (dir, rt, app, reads)
}

/// Neon and Sentry each named, neither with a token: two rows that say
/// "Token needed", the shape of an operator who typed an organization and has
/// not finished.
fn two_sources_needing_setup(app: &App) {
    let mut store = app.store.lock().unwrap();
    store.settings_mut().neon_org_id = "org-fixture".into();
    store.settings_mut().sentry_org_slug = "acme".into();
}

fn chip(view: &Value) -> Option<&Value> {
    list(&view["attention"]).find(|a| a["source"] == dashboard::SETUP_CHIP)
}

fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

fn label(app: &App) -> Option<String> {
    let view = dashboard_view_in(1200.0, app);
    chip(&view).map(|c| c["label"].as_str().unwrap().to_owned())
}

fn parts(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

#[test]
fn no_chip_while_the_snapshot_is_unknown() {
    let (_dir, _rt, app) = app_over(MemoryCredentialStore::new());
    two_sources_needing_setup(&app);
    assert!(app.stored_secrets.lock().unwrap().is_none());
    assert_eq!(label(&app), None, "unknown rendered as a count");
}

#[test]
fn the_launch_fill_makes_the_chip_say_how_many_need_setup() {
    let (_dir, _rt, app) = app_over(MemoryCredentialStore::new());
    two_sources_needing_setup(&app);
    refresh_stored_secrets(&app);
    let view = dashboard_view_in(1200.0, &app);
    let chip = chip(&view).expect("the chip");
    assert_eq!(chip["label"], "Sources \u{b7} 2");
    assert_eq!(
        chip["color"],
        viewmodel::color::hex(viewmodel::color::AMBER)
    );
    assert_eq!(chip["target"], json!({"settings": {"source": "setup"}}));
}

#[test]
fn a_known_snapshot_with_nothing_to_set_up_shows_no_chip() {
    let (_dir, _rt, app) = app_over(MemoryCredentialStore::new());
    refresh_stored_secrets(&app);
    assert_eq!(label(&app), None, "a chip for zero");
}

#[test]
fn the_chip_counts_the_rows_the_sources_page_marks() {
    let (_dir, _rt, app) = app_over(MemoryCredentialStore::new());
    two_sources_needing_setup(&app);
    let payload = settings_payload(&app);
    let marked: Vec<&Value> = list(&payload["connections"]["rows"])
        .filter(|r| r["status"]["attention"] == true)
        .collect();
    assert_eq!(marked.len(), 2);
    assert_eq!(
        setup_rows(&app).expect("filled by the payload").len(),
        marked.len()
    );
    // The page the chip opens lists exactly those rows, and not the others.
    let route = settings::setup_route(payload["connections"]["rows"].as_array().unwrap());
    let ids: Vec<&Value> = list(&route["rows"]).collect();
    assert_eq!(ids, marked.iter().map(|r| &r["id"]).collect::<Vec<_>>());
}

#[test]
fn the_setup_route_leaves_a_row_that_is_set_up_out() {
    let (_dir, _rt, app) = app_over(MemoryCredentialStore::new());
    two_sources_needing_setup(&app);
    app.credentials
        .set_secret(SecretKey::NeonApiKey, "fixture-neon")
        .unwrap();
    let payload = settings_payload(&app);
    let rows = payload["connections"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "both sources are rows");
    let route = settings::setup_route(rows);
    assert_eq!(route["rows"], json!(["sentry"]));
    assert_eq!(route["kinds"], json!([]));
    assert_eq!(route["empty"], "No source needs setup.");
    assert_eq!(route["heading"], "Sources that need setup");
    assert_eq!(
        route["help"],
        "Finish each source below, or remove it. Sources that are set up are on All sources."
    );
    // Through the dispatcher Settings opens with, and an ordinary source
    // still routes as it did.
    let data = app.store.lock().unwrap();
    let setup = settings::ConnectionRoute {
        source: "setup".into(),
        scope: String::new(),
    };
    assert_eq!(settings::view_route(&setup, data.data(), rows), route);
    let hosts = settings::ConnectionRoute {
        source: "hosts".into(),
        scope: "all".into(),
    };
    assert_eq!(
        settings::view_route(&hosts, data.data(), rows)["heading"],
        "Machine sources"
    );
}

#[test]
fn a_dashboard_refresh_reads_no_credential_store() {
    let (_dir, _rt, app, reads) = counting_app();
    two_sources_needing_setup(&app);
    {
        // A gateway with no token, and a host: the rows whose facts are live
        // and whose credentials are separate reads.
        let mut store = app.store.lock().unwrap();
        store.settings_mut().openclaw_gateway_url = "wss://gateway.example".into();
        store.upsert_host(Host::new("ubu-01", "100.100.100.100"));
    }
    refresh_stored_secrets(&app);
    assert!(
        reads.load(Ordering::SeqCst) > 0,
        "the launch fill is the read"
    );
    reads.store(0, Ordering::SeqCst);
    for _ in 0..5 {
        assert!(chip(&dashboard_view_in(1200.0, &app)).is_some());
    }
    assert_eq!(
        reads.load(Ordering::SeqCst),
        0,
        "a dashboard refresh asked the credential store"
    );
}

#[test]
fn an_unfilled_snapshot_costs_no_read_either() {
    let (_dir, _rt, app, reads) = counting_app();
    two_sources_needing_setup(&app);
    for _ in 0..3 {
        dashboard_view_in(1200.0, &app);
    }
    assert_eq!(reads.load(Ordering::SeqCst), 0);
}

// MARK: the refresh points

#[test]
fn opening_settings_refreshes_the_snapshot() {
    let (_dir, _rt, app) = app_over(MemoryCredentialStore::new());
    two_sources_needing_setup(&app);
    refresh_stored_secrets(&app);
    assert_eq!(label(&app).as_deref(), Some("Sources \u{b7} 2"));
    // Changed outside the app, as in Keychain Access: not seen yet.
    app.credentials
        .set_secret(SecretKey::NeonApiKey, "fixture-neon")
        .unwrap();
    assert_eq!(label(&app).as_deref(), Some("Sources \u{b7} 2"));
    // The command Settings opens with.
    let _ = settings_payload(&app);
    assert_eq!(label(&app).as_deref(), Some("Sources \u{b7} 1"));
}

#[test]
fn saving_a_source_refreshes_the_snapshot() {
    let (_dir, _rt, app) = app_over(MemoryCredentialStore::new());
    two_sources_needing_setup(&app);
    refresh_stored_secrets(&app);
    let typed = vec![("orgId".to_owned(), "org-fixture".to_owned())];
    let reply = save_source_response(
        &app,
        "neon",
        None,
        &parts(&["usage"]),
        Some("fixture-neon"),
        &typed,
        false,
        &[],
    );
    assert_eq!(reply["saved"], true, "{}", reply["status"]);
    assert_eq!(label(&app).as_deref(), Some("Sources \u{b7} 1"));
}

#[test]
fn removing_a_source_refreshes_the_snapshot() {
    let (_dir, _rt, app) = app_over(MemoryCredentialStore::new());
    two_sources_needing_setup(&app);
    refresh_stored_secrets(&app);
    let reply = save_source_response(&app, "sentry", None, &[], None, &[], false, &[]);
    assert_eq!(reply["saved"], true, "{}", reply["status"]);
    assert_eq!(label(&app).as_deref(), Some("Sources \u{b7} 1"));
}

#[test]
fn removing_a_token_another_source_reads_raises_the_count() {
    let (_dir, _rt, app) = app_over(MemoryCredentialStore::new());
    // Copilot's organization half reads Actions billing's token and
    // organization, so removing that source leaves Copilot needing it.
    let typed = [("org".to_owned(), "acme".to_owned())];
    for (kind, ids, secret, inputs) in [
        (
            "actionsBilling",
            &["billing"][..],
            Some("fixture-billing"),
            &typed[..],
        ),
        ("copilot", &["org"][..], None, &[][..]),
    ] {
        let reply = save_source_response(&app, kind, None, &parts(ids), secret, inputs, false, &[]);
        assert_eq!(reply["saved"], true, "{kind}: {}", reply["status"]);
    }
    assert_eq!(label(&app), None, "both are set up");
    let reply = save_source_response(&app, "actionsBilling", None, &[], None, &[], false, &[]);
    assert_eq!(reply["saved"], true, "{}", reply["status"]);
    assert_eq!(label(&app).as_deref(), Some("Sources \u{b7} 1"));
}

#[test]
fn adding_and_removing_a_host_refresh_the_snapshot() {
    let (_dir, rt, app) = app_over(MemoryCredentialStore::new());
    refresh_stored_secrets(&app);
    assert_eq!(label(&app), None);
    // No token, so no probe goes out: the row says "Token needed".
    let reply = rt.block_on(add_host_response(
        &app,
        "ubu-01",
        "100.100.100.100",
        "7777",
        "",
        None,
    ));
    assert!(reply["status"].as_str().unwrap().starts_with("Added"));
    assert_eq!(label(&app).as_deref(), Some("Sources \u{b7} 1"));
    let id = app.store.lock().unwrap().hosts()[0].id.to_string();
    let reply = remove_host_response(&app, &id);
    assert_eq!(reply["status"], "Removed ubu-01.");
    assert_eq!(label(&app), None);
}

#[test]
fn a_host_token_stored_outside_settings_shows_after_the_next_refresh() {
    let (_dir, _rt, app) = app_over(MemoryCredentialStore::new());
    let host = Host::new("ubu-01", "100.100.100.100");
    let id = host.id;
    app.store.lock().unwrap().upsert_host(host);
    refresh_stored_secrets(&app);
    assert_eq!(label(&app).as_deref(), Some("Sources \u{b7} 1"));
    app.credentials
        .set_secret(SecretKey::HostToken(id), "fixture-agent")
        .unwrap();
    assert_eq!(label(&app).as_deref(), Some("Sources \u{b7} 1"), "stale");
    refresh_stored_secrets(&app);
    assert_eq!(label(&app), None);
}

/// Pausing a host or This machine changes a row's status, not a credential,
/// so the next dashboard read sees it with no refresh at all.
#[test]
fn a_paused_host_leaves_the_count_at_once() {
    let (_dir, _rt, app) = app_over(MemoryCredentialStore::new());
    let host = Host::new("ubu-01", "100.100.100.100");
    let id = host.id;
    app.store.lock().unwrap().upsert_host(host);
    refresh_stored_secrets(&app);
    assert_eq!(label(&app).as_deref(), Some("Sources \u{b7} 1"));
    let mut paused = app.store.lock().unwrap().hosts()[0].clone();
    assert_eq!(paused.id, id);
    paused.enabled = false;
    app.store.lock().unwrap().upsert_host(paused);
    assert_eq!(label(&app), None);
}

/// Forgetting OpenClaw's bearer token answers through the same payload, so the
/// snapshot follows, and the refusal of an unconfirmed new address changes
/// nothing (#911).
#[test]
fn forgetting_the_openclaw_token_refreshes_the_snapshot_and_a_refusal_changes_nothing() {
    let (_dir, _rt, app) = app_over(MemoryCredentialStore::new());
    let url = |value: &str| vec![("gatewayUrl".to_owned(), value.to_owned())];
    let first = save_source_response(
        &app,
        "openclaw",
        None,
        &parts(&["gateway"]),
        Some("fixture-bearer"),
        &url("ws://saved.invalid"),
        false,
        &[],
    );
    assert_eq!(first["saved"], true, "{}", first["status"]);
    let stored = |app: &App| {
        app.stored_secrets
            .lock()
            .unwrap()
            .as_ref()
            .expect("filled")
            .openclaw
    };
    assert_eq!(stored(&app), settings::StoredKey::Stored);

    // A new address with the token kept and no confirmation: refused.
    let refused = save_source_response(
        &app,
        "openclaw",
        None,
        &parts(&["gateway"]),
        None,
        &url("ws://new.invalid"),
        false,
        &[],
    );
    assert_eq!(refused["saved"], false);
    assert_eq!(stored(&app), settings::StoredKey::Stored);
    assert_eq!(
        app.store.lock().unwrap().settings().openclaw_gateway_url,
        "ws://saved.invalid"
    );

    // Forgetting deletes the token, keeps the source and the address.
    let forgotten = save_source_response_intending(
        &app,
        "openclaw",
        None,
        &parts(&["gateway"]),
        None,
        &url("ws://new.invalid"),
        false,
        &[],
        store::source_save::SaveIntents {
            forget_key: true,
            reuse_url: None,
            add_tiles_for: None,
        },
    );
    assert_eq!(forgotten["saved"], true, "{}", forgotten["status"]);
    assert_eq!(stored(&app), settings::StoredKey::Absent);
    assert_eq!(
        app.store.lock().unwrap().settings().openclaw_gateway_url,
        "ws://new.invalid"
    );
}
