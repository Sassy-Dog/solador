use super::*;

fn layout(revision: u64, tiles: Vec<DashboardTile>) -> DashboardLayout {
    DashboardLayout {
        revision,
        tiles,
        ..DashboardLayout::default()
    }
}

fn store_with(tiles: Vec<DashboardTile>) -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open_in(dir.path(), false).unwrap();
    store.save_dashboard(layout(7, tiles)).unwrap();
    (dir, store)
}

fn repos(id: &str) -> DashboardTile {
    DashboardTile::new(id, "ghWorkflows", "Repos", "all")
}

fn on_disk(dir: &tempfile::TempDir) -> store::Settings {
    Store::open_in(dir.path(), false)
        .unwrap()
        .settings()
        .clone()
}

#[test]
fn minimizing_a_tile_leaves_the_layout_and_its_revision_alone() {
    let (dir, mut store) = store_with(vec![repos("r")]);
    let before = store.dashboard().cloned();
    set(&mut store, "r", None, true).unwrap();
    set(&mut store, "r", Some("acme"), true).unwrap();
    assert_eq!(store.dashboard().cloned(), before);
    let saved = on_disk(&dir).minimized["r"].clone();
    assert!(saved.tile);
    assert!(saved.items.contains("acme"));

    set(&mut store, "r", None, false).unwrap();
    set(&mut store, "r", Some("acme"), false).unwrap();
    assert!(on_disk(&dir).minimized.is_empty());
}

#[test]
fn owners_match_without_case() {
    let (_dir, mut store) = store_with(vec![repos("r")]);
    set(&mut store, "r", Some("Acme-Co"), true).unwrap();
    let layout = store.dashboard().cloned().unwrap();
    assert!(held_back(
        &layout,
        &store.settings().minimized,
        "ACME-co/api"
    ));
    set(&mut store, "r", Some("acme-CO"), false).unwrap();
    assert!(store.settings().minimized.is_empty());
}

/// Nothing here reads which repos exist, so an owner whose last repo goes and
/// comes back is still minimized, and so is a repo that joins it.
#[test]
fn an_owner_stays_minimized_while_it_has_no_repos() {
    let (_dir, mut store) = store_with(vec![repos("r")]);
    set(&mut store, "r", Some("acme"), true).unwrap();
    forget_gone(&mut store).unwrap();
    let layout = store.dashboard().cloned().unwrap();
    assert!(held_back(&layout, &store.settings().minimized, "acme/new"));
}

#[test]
fn only_a_tile_with_sections_minimizes_one() {
    let (_dir, mut store) = store_with(vec![
        repos("r"),
        DashboardTile::new("s", "services", "Services", "all"),
    ]);
    assert!(set(&mut store, "gone", None, true).is_err());
    assert!(set(&mut store, "s", Some("github"), true).is_err());
    assert!(set(&mut store, "r", Some(""), true).is_err());
    assert!(set(&mut store, "r", Some("a\nb"), true).is_err());
    assert!(set(&mut store, "r", Some(&"a".repeat(513)), true).is_err());
    assert!(store.settings().minimized.is_empty());
    set(&mut store, "s", None, true).unwrap();
}

#[test]
fn a_refused_save_changes_nothing() {
    let (dir, mut store) = store_with(vec![repos("r")]);
    set(&mut store, "r", Some("acme"), true).unwrap();
    let before = store.settings().minimized.clone();
    let path = dir.path().join("store.json");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let refused = set(&mut store, "r", None, true).unwrap_err();
    assert!(refused.starts_with("Could not save"), "{refused}");
    assert_eq!(store.settings().minimized, before);
}

/// Removing a tile keeps its entry, so Undo brings the tile back as it was;
/// the next launch is when it goes.
#[test]
fn a_tile_that_is_gone_is_forgotten_at_launch() {
    let (dir, mut store) = store_with(vec![repos("r"), repos("s")]);
    set(&mut store, "r", None, true).unwrap();
    set(&mut store, "s", None, true).unwrap();
    store.save_dashboard(layout(8, vec![repos("s")])).unwrap();
    assert!(store.settings().minimized.contains_key("r"));
    forget_gone(&mut store).unwrap();
    let kept: Vec<_> = on_disk(&dir).minimized.into_keys().collect();
    assert_eq!(kept, ["s"]);
}

#[test]
fn a_repo_is_held_back_only_when_every_tile_that_shows_it_minimizes_it() {
    let owner = |name: &str| Minimized {
        tile: false,
        items: [name.to_owned()].into(),
    };
    let whole = Minimized {
        tile: true,
        items: Default::default(),
    };
    let layout = |tiles| layout(0, tiles);
    let hidden = DashboardTile {
        hidden: true,
        ..repos("h")
    };
    let only_other = DashboardTile {
        selected_repos: vec!["other/api".into()],
        ..repos("o")
    };
    let one_repo = DashboardTile {
        scope: "item:other/api".into(),
        ..repos("i")
    };

    let two = layout(vec![repos("a"), repos("b")]);
    let one_open = [("a".to_owned(), owner("acme"))].into();
    assert!(!held_back(&two, &one_open, "acme/api"), "b still names it");
    let both = [
        ("a".to_owned(), owner("acme")),
        ("b".to_owned(), whole.clone()),
    ]
    .into();
    assert!(held_back(&two, &both, "acme/api"));
    assert!(!held_back(&two, &both, "other/api"), "a names other/api");

    let a = [("a".to_owned(), owner("acme"))].into();
    let beside = |tile| layout(vec![repos("a"), tile]);
    assert!(held_back(&beside(hidden.clone()), &a, "acme/api"));
    assert!(held_back(&beside(only_other), &a, "acme/api"));
    assert!(held_back(&beside(one_repo), &a, "acme/api"));

    let h = [("h".to_owned(), whole)].into();
    assert!(!held_back(&layout(vec![hidden]), &h, "acme/api"));
    assert!(!held_back(&layout(vec![]), &a, "acme/api"));
}

/// Only a Repos tile has owners, so no other tile may hold the setting.
#[test]
fn only_a_repos_tile_says_what_minimized_owners_show() {
    let nothing = |source: &str| {
        let mut tile = DashboardTile::new("t", source, "T", "all");
        tile.minimized_owners = "nothing".into();
        crate::dashboard::validate(&layout(0, vec![tile]))
    };
    assert!(nothing("ghWorkflows").is_ok());
    assert!(nothing("hosts").is_err());
}

type State = BTreeMap<String, Minimized>;

fn state(tile: &str, whole: bool, items: &[&str]) -> State {
    let items = items.iter().map(|i| (*i).to_owned()).collect();
    [(tile.to_owned(), Minimized { tile: whole, items })].into()
}

/// The Rust-dumped overview the page's specs use, with `minimized` applied.
fn overview(tiles: Vec<DashboardTile>, minimized: &State) -> Value {
    let layout = layout(0, tiles);
    let mut view = crate::dump_dashboard_of(&layout);
    apply(&mut view, &layout, minimized);
    view
}

/// The three-owner overview: acme, globex and jdoe.
fn owners(minimized: &State) -> Value {
    let mut view = crate::dump_owners_dashboard();
    let layout = serde_json::from_value(view["layout"].clone()).unwrap();
    apply(&mut view, &layout, minimized);
    view
}

#[test]
fn a_minimized_tile_says_so_and_what_its_arrow_does() {
    let tiles = || vec![DashboardTile::new("s", "services", "Service Health", "all")];
    let open = &overview(tiles(), &State::new())["tiles"][0];
    assert_eq!(open["minimized"], false);
    assert_eq!(open["minimizeLabel"], "Minimize Service Health");
    let view = overview(tiles(), &state("s", true, &[]));
    let shut = &view["tiles"][0];
    assert_eq!(shut["minimized"], true);
    assert_eq!(shut["minimizeLabel"], "Open Service Health");
    assert_eq!(shut["footer"], open["footer"]);
    assert!(
        shut["rows"][0].get("minimizeKey").is_none(),
        "a service is a line"
    );
}

#[test]
fn a_minimized_machine_or_ai_card_keeps_its_line_only() {
    for (source, id) in [("hosts", "ubu-01"), ("aiUsage", "copilot-plan")] {
        let tiles = || vec![DashboardTile::new("t", source, "T", "all")];
        let row = |view: &Value| {
            let rows = view["tiles"][0]["rows"].as_array().unwrap();
            rows.iter().find(|r| r["id"] == id).unwrap().clone()
        };
        let open = row(&overview(tiles(), &State::new()));
        assert_eq!(open["minimizeKey"], id);
        assert_eq!(open["minimized"], false);
        assert!(open["metrics"].as_array().is_some_and(|m| !m.is_empty()));
        let shut = row(&overview(tiles(), &state("t", false, &[id])));
        assert_eq!(shut["minimized"], true);
        for kept in ["label", "value", "color", "valueColor", "attention"] {
            assert_eq!(shut[kept], open[kept], "{source} {kept}");
        }
        for gone in ["metrics", "halves", "details", "detail", "source"] {
            assert!(shut.get(gone).is_none(), "{source} still sends {gone}");
        }
    }
}

#[test]
fn a_minimized_owner_keeps_its_totals_and_sends_no_repos() {
    let open = owners(&State::new());
    let shut = owners(&state("repos-all", false, &["acme"]));
    let (was, now) = (&open["tiles"][0], &shut["tiles"][0]);
    let (before, after) = (&was["ownerGroups"][0], &now["ownerGroups"][0]);
    assert_eq!(before["minimized"], false);
    assert_eq!(before["minimizeLabel"], "Minimize acme");
    assert_eq!(after["minimized"], true);
    assert_eq!(after["minimizeLabel"], "Open acme");
    for kept in ["owner", "color", "attentionCount", "totalsText", "counts"] {
        assert_eq!(after[kept], before[kept], "{kept}");
    }
    assert_eq!(after["rows"], json!([]));
    assert!(after["moreLabel"].is_null());
    let owned = |tile: &Value| {
        let rows = tile["rows"].as_array().unwrap();
        rows.iter().filter(|r| r["owner"] == "acme").count()
    };
    assert!(owned(was) > 0);
    assert_eq!(owned(now), 0);
    // The other tile, where acme is open, still lists it, and nothing that
    // counts a repo stops counting it.
    assert!(owned(&shut["tiles"][1]) > 0);
    assert_eq!(now["footer"], was["footer"]);
    assert_eq!(shut["attention"], open["attention"]);
}

/// The whole tile minimized is every owner minimized, wherever else the tile
/// shows them, and only opening the tile opens them.
#[test]
fn a_minimized_repos_tile_minimizes_each_owner() {
    let view = owners(&state("repos-all", true, &[]));
    let tile = &view["tiles"][0];
    assert_eq!(tile["rows"], json!([]));
    for group in tile["ownerGroups"].as_array().unwrap() {
        assert_eq!(group["minimized"], true);
        assert!(group["minimizeLabel"].is_null(), "no arrow of its own");
    }
}

#[test]
fn a_runner_group_is_a_line_and_has_no_arrow() {
    let view = overview(
        vec![DashboardTile::new("g", "ghRunners", "Runners", "all")],
        &state("g", false, &["anything"]),
    );
    for row in view["tiles"][0]["rows"].as_array().unwrap() {
        assert!(row.get("minimizeKey").is_none());
    }
}

/// Some AI Usage rows are a line already (API spend), so they have no arrow.
#[test]
fn an_ai_row_with_no_meters_is_a_line() {
    let view = overview(
        vec![DashboardTile {
            row_limit: "all".into(),
            ..DashboardTile::new("t", "aiUsage", "T", "all")
        }],
        &state("t", false, &["anthropic-api"]),
    );
    let rows = view["tiles"][0]["rows"].as_array().unwrap();
    let spend = rows.iter().find(|r| r["id"] == "anthropic-api").unwrap();
    assert!(spend.get("minimizeKey").is_none());
    assert!(spend.get("detail").is_some(), "and it keeps what it says");
}
