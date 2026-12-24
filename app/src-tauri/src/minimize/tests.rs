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
    let acme = owner_key("acme");
    set(&mut store, "r", None, true).unwrap();
    set(&mut store, "r", Some(&acme), true).unwrap();
    assert_eq!(store.dashboard().cloned(), before);
    let saved = on_disk(&dir).minimized["r"].clone();
    assert!(saved.tile);
    assert!(saved.items.contains(&acme));

    set(&mut store, "r", None, false).unwrap();
    set(&mut store, "r", Some(&acme), false).unwrap();
    assert!(on_disk(&dir).minimized.is_empty());
}

#[test]
fn owners_match_without_case() {
    let (_dir, mut store) = store_with(vec![repos("r")]);
    set(&mut store, "r", Some(&owner_key("Acme-Co")), true).unwrap();
    let layout = store.dashboard().cloned().unwrap();
    assert!(held_back(
        &layout,
        &store.settings().minimized,
        "ACME-co/api"
    ));
    set(&mut store, "r", Some(&owner_key("acme-CO")), false).unwrap();
    assert!(store.settings().minimized.is_empty());
}

/// Nothing here reads which repos exist, so an owner whose last repo goes and
/// comes back is still minimized, and so is a repo that joins it.
#[test]
fn an_owner_stays_minimized_while_it_has_no_repos() {
    let (_dir, mut store) = store_with(vec![repos("r")]);
    set(&mut store, "r", Some(&owner_key("acme")), true).unwrap();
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
    set(&mut store, "r", Some(&owner_key("acme")), true).unwrap();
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
        items: [owner_key(name)].into(),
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
    let shut = owners(&state("repos-all", false, &[&owner_key("acme")]));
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

/// The key is stored and sits in the page, so it is a fixed hash that names
/// nobody. A changed hash would open every minimized owner.
#[test]
fn an_owners_key_is_stable_and_names_nobody() {
    assert_eq!(owner_key("acme"), owner_key("ACME"));
    assert_ne!(owner_key("acme"), owner_key("globex"));
    assert_eq!(owner_key("a"), "owner-af63dc4c8601ec8c");
}

/// [`owners`] with the first tile's owners set to show nothing.
fn owners_showing_nothing(minimized: &State) -> Value {
    let mut view = crate::dump_owners_dashboard();
    let mut layout: DashboardLayout = serde_json::from_value(view["layout"].clone()).unwrap();
    layout.tiles[0].minimized_owners = "nothing".into();
    apply(&mut view, &layout, minimized);
    view
}

/// Every string in `value` that contains `word`, whatever its case.
fn naming(value: &Value, word: &str) -> Vec<String> {
    match value {
        Value::String(text) if text.to_lowercase().contains(word) => vec![text.clone()],
        Value::Array(items) => items.iter().flat_map(|v| naming(v, word)).collect(),
        Value::Object(map) => map.values().flat_map(|v| naming(v, word)).collect(),
        _ => vec![],
    }
}

#[test]
fn nothing_leaves_the_owner_out_of_its_line() {
    let view = owners_showing_nothing(&state("repos-all", false, &[&owner_key("acme")]));
    let group = &view["tiles"][0]["ownerGroups"][0];
    assert_eq!(group["owner"], "Minimized");
    assert_eq!(group["minimizeLabel"], "Open minimized owner");
    assert!(group["totalsText"].is_null());
    assert!(group["runningLabel"].is_null());
    assert!(group["counts"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["value"] == ""));
    let open = owners(&State::new());
    assert_eq!(group["color"], open["tiles"][0]["ownerGroups"][0]["color"]);
    // What the page paints of the tile. `heldOwners` is how Detail finds the
    // rows to leave out, and is not painted.
    let mut tile = view["tiles"][0].clone();
    tile.as_object_mut().unwrap().remove("heldOwners");
    assert_eq!(naming(&tile, "acme"), Vec::<String>::new());
    assert!(!naming(&view["tiles"][1], "acme").is_empty(), "open there");
}

#[test]
fn detail_is_told_which_owners_to_leave_out() {
    let view = owners(&state("repos-all", false, &[&owner_key("globex")]));
    assert_eq!(view["tiles"][0]["heldOwners"], json!({"globex": 1}));
    assert_eq!(view["tiles"][1]["heldOwners"], json!({}));
}

#[test]
fn a_warning_or_scope_does_not_name_what_is_minimized() {
    let shut = state("r", false, &[&owner_key("acme")]);
    let text =
        "\u{26a0} no account claims acme/api, Globex/x (Acme/web) \u{b7} Acme: token refused";
    let one = DashboardTile {
        scope: "item:acme/api".into(),
        ..repos("r")
    };
    let layout = layout(0, vec![one]);
    let view = || {
        json!({"tiles": [{"id": "r", "title": "R", "scopeLabel": "api", "fullNote": "Scope: api. More.",
                "warnings": [{"text": text, "color": "#fff"}], "ownerGroups": [], "rows": []}],
            "sources": [{"id": "ghWorkflows", "warnings": [{"text": text, "color": "#fff"}]}]})
    };
    let mut totals = view();
    apply(&mut totals, &layout, &shut);
    let tile = &totals["tiles"][0];
    let said = "\u{26a0} no account claims a minimized repo, Globex/x (a minimized repo) \u{b7} Acme: token refused";
    assert_eq!(tile["warnings"][0]["text"], said);
    assert_eq!(tile["detailWarnings"][0]["text"], said);
    assert_eq!(tile["scopeLabel"], "One repository");
    assert_eq!(tile["fullNote"], "Scope: One repository. More.");

    let mut layout = layout;
    layout.tiles[0].minimized_owners = "nothing".into();
    let mut nothing = view();
    apply(&mut nothing, &layout, &shut);
    assert_eq!(
        nothing["tiles"][0]["warnings"][0]["text"],
        said.replace("Acme: token", "Minimized: token")
    );
}

#[test]
fn the_alert_panel_counts_what_it_does_not_name() {
    let trouble = |minimized: &State| {
        // No single tile shows every repo, so the chip opens the panel.
        let some = |id: &str, repo: &str| DashboardTile {
            selected_repos: vec![repo.into()],
            ..repos(id)
        };
        let layout = layout(0, vec![some("a", "acme/api"), some("g", "globex/x")]);
        let item = |repo: &str, color: &str| json!({"id": repo, "label": repo, "value": "Failed", "color": color});
        let mut view = json!({"attention": [{"source": "ghWorkflows", "target": {"trouble": {"items": [
            item("acme/api", "#amber"), item("globex/x", "#red"), {"label": "no account claims acme/api", "value": "", "color": "#w"},
        ]}}}]});
        apply(&mut view, &layout, minimized);
        view["attention"][0]["target"]["trouble"]["items"].clone()
    };
    let open = trouble(&State::new());
    assert_eq!(
        open[0],
        json!({"label": "acme/api", "value": "Failed", "color": "#amber"})
    );
    let one = trouble(&state("a", false, &[&owner_key("acme")]));
    assert_eq!(
        one,
        json!([
            {"label": "globex/x", "value": "Failed", "color": "#red"},
            {"label": "1 repo needs attention", "value": "", "color": "#amber"},
            {"label": "no account claims a minimized repo", "value": "", "color": "#w"},
        ])
    );
    let mut both = state("a", true, &[]);
    both.extend(state("g", true, &[]));
    assert_eq!(trouble(&both)[0]["label"], "2 repos need attention");
}

#[test]
fn the_full_view_leaves_out_a_minimized_owners_repos() {
    let mut tile = repos("r");
    let full = |tile: &DashboardTile, minimized: &State| {
        let mut payload = crate::dump_github_owners();
        apply_full(&mut payload, tile, minimized);
        payload
    };
    let shut = state("r", false, &[&owner_key("acme")]);
    let open = full(&tile, &State::new());
    assert_eq!(open["owners"][0]["minimizeLabel"], "Minimize acme");
    let totals = full(&tile, &shut);
    let (was, now) = (&open["owners"][0], &totals["owners"][0]);
    assert_eq!(now["minimized"], true);
    assert_eq!(now["minimizeKey"], owner_key("acme"));
    assert_eq!(now["rowIds"], json!([]));
    assert_eq!(now["totalsText"], was["totalsText"]);
    assert!(naming(&totals["rows"], "acme").is_empty());
    assert_eq!(totals["trailing"], open["trailing"]);

    tile.minimized_owners = "nothing".into();
    let nothing = full(&tile, &shut);
    assert_eq!(nothing["owners"][0]["owner"], "Minimized");
    assert_eq!(naming(&nothing, "acme"), Vec::<String>::new());
    assert!(full(&tile, &state("r", true, &[]))["rows"] == json!([]));
}

/// The whole tile minimized hides every owner it has, and no other word.
#[test]
fn a_whole_minimized_tiles_warning_stays_readable() {
    let text = "\u{26a0} 1 repo has no account: acme/x \u{b7} Globex: token expired";
    let mut layout = layout(0, vec![repos("r")]);
    let said = |layout: &DashboardLayout| {
        let mut view = json!({
            "tiles": [{"id": "r", "title": "R", "warnings": [{"text": text}], "ownerGroups": [], "rows": []}],
            "sources": [{"id": "ghWorkflows", "warnings": [], "rows": [{"id": "globex/y", "owner": "globex"}]}],
        });
        apply(&mut view, layout, &state("r", true, &[]));
        view["tiles"][0]["warnings"][0]["text"].clone()
    };
    let named = "\u{26a0} 1 repo has no account: a minimized repo \u{b7} Globex: token expired";
    assert_eq!(said(&layout), named);
    layout.tiles[0].minimized_owners = "nothing".into();
    assert_eq!(said(&layout), named.replace("Globex", "Minimized"));
}

#[test]
fn a_short_repo_name_leaves_the_whole_scope_note() {
    let one = DashboardTile {
        scope: "item:acme/cop".into(),
        ..repos("r")
    };
    let mut view = json!({"tiles": [{"id": "r", "title": "R", "scopeLabel": "cop",
        "fullNote": "Scope: cop. More.", "warnings": [], "ownerGroups": [], "rows": []}]});
    apply(&mut view, &layout(0, vec![one]), &state("r", true, &[]));
    assert_eq!(view["tiles"][0]["fullNote"], "Scope: One repository. More.");
}

#[test]
fn the_full_views_footer_does_not_name_what_is_minimized() {
    let mut payload = crate::dump_github_owners();
    payload["footer"] = json!({"text": "1 repo has no account: acme/orphan \u{b7} globex: token refused", "color": "#fff"});
    let mut tile = repos("r");
    let said = |tile: &DashboardTile, minimized: &State| {
        let mut payload = payload.clone();
        apply_full(&mut payload, tile, minimized);
        payload["footer"]["text"].clone()
    };
    let named = "1 repo has no account: a minimized repo \u{b7} globex: token refused";
    assert_eq!(
        said(&tile, &state("r", false, &[&owner_key("acme")])),
        named
    );
    tile.minimized_owners = "nothing".into();
    assert_eq!(
        said(&tile, &state("r", true, &[])),
        named.replace("globex", "Minimized")
    );
}

/// The alert's items as the dashboard builds them, not as this file thinks.
#[test]
fn the_real_alert_panel_leaves_out_a_minimized_repo() {
    let trouble = |minimized: &State, show: &str| {
        let mut payload = crate::dump_github_owners();
        payload["footer"] = json!({"text": "globex: token refused", "color": "#fff"});
        let tiles = ["a", "b"].map(|id| DashboardTile {
            minimized_owners: show.into(),
            ..repos(id)
        });
        let layout = layout(0, tiles.into());
        let mut view = crate::dashboard::view_with_setup(&layout, &[payload], None);
        apply(&mut view, &layout, minimized);
        view["attention"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["source"] == "ghWorkflows")
            .unwrap()["target"]["trouble"]["items"]
            .clone()
    };
    assert_eq!(
        naming(&trouble(&State::new(), "totals"), "caliper").len(),
        1
    );
    let key = owner_key("globex");
    let mut both = state("a", false, &[&key]);
    both.extend(state("b", false, &[&key]));
    let named = trouble(&both, "totals");
    assert_eq!(naming(&named, "caliper"), Vec::<String>::new());
    assert_eq!(naming(&named, "globex").len(), 1);
    let nothing = trouble(&both, "nothing");
    assert_eq!(naming(&nothing, "globex"), Vec::<String>::new());
    assert_eq!(naming(&nothing, "token refused").len(), 1);

    let one = state("a", false, &[&key]);
    assert_eq!(
        naming(&trouble(&one, "nothing"), "globex: token refused").len(),
        1
    );
    // Whole tiles hide every owner there is, and no other word.
    let mut whole = state("a", true, &[]);
    whole.extend(state("b", true, &[]));
    let nothing = trouble(&whole, "nothing");
    assert_eq!(naming(&nothing, "minimized: token refused").len(), 1);
}

/// Only a repo in trouble is ever asked about, and Healthy never shows one.
#[test]
fn a_healthy_tile_does_not_name_a_repo_in_trouble() {
    let healthy = DashboardTile {
        scope: "healthy".into(),
        ..repos("h")
    };
    let layout = layout(0, vec![repos("r"), healthy]);
    let key = owner_key("acme");
    assert!(held_back(&layout, &state("r", false, &[&key]), "acme/x"));
    assert!(!held_back(&layout, &state("h", false, &[&key]), "acme/x"));
}

/// A name is a name wherever it is written: in a URL, in a list with no
/// spaces, before a `'s`. A word that only contains it is not.
#[test]
fn a_name_is_hidden_however_it_is_spelled() {
    let shut = |repo: &str| repo.split('/').next().unwrap().eq_ignore_ascii_case("acme");
    let owner = |word: &str| word.eq_ignore_ascii_case("acme");
    for (text, said) in [
        (
            "for url (https://api.github.com/repos/acme/api/runs?q=1)",
            "for url (https://api.github.com/repos/a minimized repo/runs?q=1)",
        ),
        (
            "https://github.com/Acme/api.git.",
            "https://github.com/a minimized repo.",
        ),
        ("https://github.com/acme", "https://github.com/Minimized"),
        (
            "acme/api,globex/x,acme/web",
            "a minimized repo,globex/x,a minimized repo",
        ),
        ("globex,acme;jdoe", "globex,Minimized;jdoe"),
        (
            "org:acme repo:acme/api",
            "org:Minimized repo:a minimized repo",
        ),
        (
            "Acme's token, acme\u{2019}s too",
            "Minimized's token, Minimized\u{2019}s too",
        ),
    ] {
        assert_eq!(redact(text, shut, owner), said);
    }
    for text in [
        "acmeco and/or my-acme, acme_2, acme.com, x@acme.io",
        "https://acme.github.io/globex/acmeco",
        "the acme-api/build step",
    ] {
        assert_eq!(redact(text, shut, owner), text);
    }
    // A short name inside a contraction is not that owner.
    let short = |word: &str| word == "don";
    assert_eq!(redact("don't, don", |_| false, short), "don't, Minimized");
}

/// `.github` is a repo's name like any other, wherever it is written, whether
/// the tile still names the owner or shows nothing of it.
#[test]
fn a_repo_whose_name_starts_with_a_dot_is_hidden() {
    for show in ["totals", "nothing"] {
        let tile = DashboardTile {
            minimized_owners: show.into(),
            ..repos("r")
        };
        let shut = state("r", false, &[&owner_key("acme")]);
        let owners_known = BTreeSet::new();
        let owners = Owners::of(&tile, &shut["r"], &owners_known);
        for (text, said) in [
            ("acme/.github", "a minimized repo"),
            (
                "no account for acme/.github.",
                "no account for a minimized repo.",
            ),
            (
                "\"acme/.github\" and 'acme/.github'",
                "\"a minimized repo\" and 'a minimized repo'",
            ),
            (
                "acme/.github,acme/.github-private",
                "a minimized repo,a minimized repo",
            ),
            (
                "https://github.com/acme/.github",
                "https://github.com/a minimized repo",
            ),
            (
                "https://github.com/acme/.github/actions/runs/1",
                "https://github.com/a minimized repo/actions/runs/1",
            ),
        ] {
            assert_eq!(owners.redact(text), said, "{show}");
        }
    }
}

/// Spellings a warning or an alert may use, each leaving no part of the name.
#[test]
fn a_repo_is_hidden_beside_what_follows_it() {
    let shut = |repo: &str| owner_of(repo).eq_ignore_ascii_case("acme");
    for (text, said) in [
        (
            "acme/site.io acme/a.b.c",
            "a minimized repo a minimized repo",
        ),
        ("acme/api#123", "a minimized repo#123"),
        ("acme/api@9f3c1e2", "a minimized repo@9f3c1e2"),
        ("acme/api:main", "a minimized repo:main"),
        (
            "acme/api/ and /acme/api",
            "a minimized repo/ and /a minimized repo",
        ),
        ("ACME/Api", "a minimized repo"),
        ("acme/api.git", "a minimized repo"),
        ("...acme/api", "...a minimized repo"),
        ("acme/api's run", "a minimized repo's run"),
        (
            "(acme/_x), [acme/-y];",
            "(a minimized repo), [a minimized repo];",
        ),
    ] {
        assert_eq!(redact(text, shut, |_| false), said);
    }
    // A repo asked about by its exact name is found with `.git` after it.
    let exact = |repo: &str| repo == "acme/api";
    let said = redact("acme/api.git acme/api.github", exact, |_| false);
    assert_eq!(said, "a minimized repo acme/api.github");
    // A dot-name is nobody's owner.
    let owner = |word: &str| word == "github";
    assert_eq!(
        redact("globex/.github .github", |_| false, owner),
        "globex/.github .github"
    );
}

/// With the whole tile minimized every owner is shut, so a host or a route word
/// in front of the owner must not be read as one and leave the repo behind.
#[test]
fn a_whole_tile_minimized_leaves_no_repo_behind_a_url() {
    let known = BTreeSet::from(["acme".to_owned()]);
    for show in ["totals", "nothing"] {
        let tile = DashboardTile {
            minimized_owners: show.into(),
            ..repos("r")
        };
        let shut = state("r", true, &[]);
        let owners = Owners::of(&tile, &shut["r"], &known);
        for text in [
            "acme/cogwheel",
            "https://github.com/acme/cogwheel",
            "https://github.com/acme/cogwheel/actions/runs/1",
            "git@github.com:acme/cogwheel.git",
            "api.github.com/repos/acme/cogwheel",
            "https://api.github.com/repos/acme/cogwheel/actions/runs/1",
            "github.com/orgs/acme/cogwheel",
            "orgs/acme/cogwheel",
            "host/api/v3/repos/acme/cogwheel",
            "x/acme/cogwheel",
        ] {
            let said = owners.redact(text);
            assert!(!said.contains("cogwheel"), "{show}: {text} -> {said}");
            if show == "nothing" {
                assert!(!said.contains("acme"), "{show}: {text} -> {said}");
            }
        }
        assert_eq!(
            owners.redact("https://github.com/acme/cogwheel."),
            "https://github.com/a minimized repo."
        );
        // Two names and nothing after them are still hidden whole, a dot or not.
        assert_eq!(owners.redact("github.com/acme."), "a minimized repo.");
    }
}
