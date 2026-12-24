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
    assert_eq!(saved, Ok(format!("Saved. {UNREACHABLE}")));
    let refused = rt
        .block_on(save_host_in(&f.app, id, ("renamed", "", &port), "", None))
        .expect_err("an empty address is refused");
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
    assert_eq!(unknown, Err("Skipped — unknown host.".to_owned()));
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
    assert_eq!(saved, Ok(format!("Saved. {HOST_TOKEN_UNREADABLE_MESSAGE}")));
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
    // The page keeps a refused name in its box, so it must be told.
    assert_eq!(v["saved"], false);
    assert_eq!(run_bounded(&f.app, &b_id, "globex", true)["saved"], true);
    assert_eq!(
        run_bounded(&f.app, "nobody", "globex", true)["saved"],
        false
    );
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

/// GitHub logins ignore case, so a second spelling is the same organization:
/// stored twice, its runners would be fetched and listed twice.
#[test]
fn an_organization_already_watched_in_another_case_is_not_added_twice() {
    let work = account("work", Some(vec!["acme"]));
    let id = work.id;
    let f = fixture(vec![work]);
    let status = apply_account_org(&f.app, id, "Acme", true);
    assert_eq!(status, Ok(Some("Saved.".to_owned())));
    let store = f.app.store.lock().unwrap();
    assert_eq!(
        store.account(id).unwrap().orgs,
        Some(vec!["acme".to_owned()])
    );
}
