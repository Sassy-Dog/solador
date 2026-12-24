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
