use super::*;

fn configured_tile(source: &str, options: Value) -> DashboardTile {
    let tile = default_layout()
        .tiles
        .into_iter()
        .find(|t| t.source == source)
        .unwrap();
    let mut value = serde_json::to_value(tile).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .extend(options.as_object().unwrap().clone());
    serde_json::from_value(value).unwrap()
}

/// #852: "Apply" is the tile's button alone. Every shared save names what it
/// saves and when, and no sentence here hard-codes a button name that could
/// change.
#[test]
fn only_the_tiles_button_is_called_apply() {
    let labels = labels();
    let apply = labels["apply"].as_str().unwrap();
    let cadence = crate::cadence::section_for(
        &store::Settings::default(),
        store::settings::PanelInterval::ALL[0],
        Some("containers"),
        &["T"],
    );
    let thresholds = crate::machine_alerts::settings(&Default::default(), None);
    assert_eq!(cadence["applyLabel"], "Save cadence now");
    assert_eq!(thresholds["saveLabel"], "Save thresholds now");
    for shared in [&cadence["applyLabel"], &thresholds["saveLabel"]] {
        assert_ne!(shared.as_str().unwrap(), apply);
        assert!(!shared.as_str().unwrap().eq_ignore_ascii_case("apply"));
    }
    assert_eq!(labels["discard"], "Discard");
    assert!(labels["discardPrompt"]
        .as_str()
        .unwrap()
        .contains("{title}"));
    // Generic on purpose: it must stay true under any shared button's name.
    let shared = labels["unappliedShared"].as_str().unwrap();
    for name in ["Save cadence now", "Save thresholds now"] {
        assert!(!shared.contains(name), "{name}");
    }
}

/// The note is true of all four save models it names (#852).
#[test]
fn the_apply_note_names_all_four_save_models() {
    let note = configure()["applyNote"].as_str().unwrap().to_owned();
    // The tile's own Apply, undoable.
    assert!(note.starts_with("Apply saves this tile"));
    assert!(note.contains("Undo takes them back"));
    // A shared control's own button.
    assert!(note.contains("on its own button"));
    // What saves as soon as it changes, by name.
    for on_change in [
        "container rules",
        "group label lists",
        "billing alerts",
        "volume ticks",
    ] {
        assert!(note.contains(on_change), "{on_change}");
    }
    // None of the shared ones is undone.
    assert!(note.contains("Undo does not take a shared setting back"));
    assert!(!note.contains("when you click them"));
}

#[test]
fn repo_selection_and_numeric_sort_happen_before_the_row_limit() {
    // One owner, so the sort is visible across every row.
    let rows = json!([
        {"id":"o/a","label":"Alpha","sortValues":{"issues":2}},
        {"id":"o/b","label":"Beta","sortValues":{"issues":10}},
        {"id":"o/c","label":"Charlie","sortValues":{"issues":null}},
        {"id":"o/d","label":"Delta","sortValues":{"issues":100}}
    ]);
    let source = json!({"rows":rows,"scopes":[]});
    for (descending, expected) in [
        (false, vec!["o/a", "o/b", "o/c"]),
        (true, vec!["o/b", "o/a", "o/c"]),
    ] {
        let tile = configured_tile(
            "ghWorkflows",
            json!({"rowLimit":"all", "selectedRepos":["o/a","o/b","o/c"], "sortBy":"issues", "sortDescending":descending}),
        );
        let view = tile_view(&tile, &source);
        let ids: Vec<_> = list(&view, "rows")
            .iter()
            .map(|r| string(r, "id"))
            .collect();
        assert_eq!(ids, expected);
    }
}

/// The Repos source over three owners of 4, 2 and 18 repos.
fn owners_source() -> Value {
    let now = chrono::DateTime::from_timestamp(1_780_056_300, 0).unwrap();
    let p = crate::github::repos_view(&crate::github::owners_fixture_state(now), now);
    source_view("ghWorkflows", "GitHub Repos", &p)
}

fn group_names(view: &Value) -> Vec<String> {
    list(view, "ownerGroups")
        .iter()
        .map(|g| string(g, "owner").to_owned())
        .collect()
}

fn group<'a>(view: &'a Value, owner: &str) -> &'a Value {
    list(view, "ownerGroups")
        .iter()
        .find(|g| g["owner"] == owner)
        .unwrap()
}

/// A limit of 5 is 5 per owner: every owner keeps its header, and the
/// overflow collapses inside the owner it belongs to.
#[test]
fn every_owner_shows_its_header_under_a_per_owner_limit() {
    let tile = configured_tile("ghWorkflows", json!({"rowLimit":"5"}));
    let view = tile_view(&tile, &owners_source());
    assert_eq!(group_names(&view), ["acme", "globex", "jdoe"]);
    assert_eq!(list(group(&view, "acme"), "rows").len(), 4);
    assert_eq!(group(&view, "acme")["hidden"], 0);
    assert!(group(&view, "acme")["moreLabel"].is_null());
    assert_eq!(list(group(&view, "jdoe"), "rows").len(), 2);
    assert_eq!(list(group(&view, "globex"), "rows").len(), 5);
    assert_eq!(group(&view, "globex")["hidden"], 13);
    assert_eq!(group(&view, "globex")["moreLabel"], "13 more →");
    assert_eq!(list(&view, "rows").len(), 11);
    assert!(string(&view, "footer").starts_with("11 shown · "));
    // The overflow lives in each owner's own more line, so the tile adds
    // none of its own.
    assert_eq!(view["moreCount"], 0);
}

/// A hidden repo that needs attention is named in its owner's more line.
#[test]
fn an_owners_more_line_names_hidden_attention() {
    let tile = configured_tile("ghWorkflows", json!({"rowLimit":"2"}));
    let view = tile_view(&tile, &owners_source());
    // globex/caliper failed and sorts fourth by name.
    assert_eq!(
        group(&view, "globex")["moreLabel"],
        "16 more · 1 need attention →"
    );
}

/// The tile's sort reorders repos inside each owner and never moves one.
#[test]
fn the_tiles_sort_orders_repos_within_each_owner() {
    let tile = configured_tile(
        "ghWorkflows",
        json!({"rowLimit":"all","sortBy":"issues","sortDescending":true}),
    );
    let view = tile_view(&tile, &owners_source());
    assert_eq!(group_names(&view), ["acme", "globex", "jdoe"]);
    for g in list(&view, "ownerGroups") {
        let issues: Vec<u64> = list(g, "rows")
            .iter()
            .map(|r| r["sortValues"]["issues"].as_u64().unwrap())
            .collect();
        let mut sorted = issues.clone();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(issues, sorted, "{}", g["owner"]);
    }
}

/// An owner's totals cover every repo the scope matches, the ones the
/// limit hides included.
#[test]
fn owner_totals_cover_hidden_rows_in_scope() {
    let tile = configured_tile("ghWorkflows", json!({"rowLimit":"5"}));
    let view = tile_view(&tile, &owners_source());
    let globex = group(&view, "globex");
    assert_eq!(
        string(globex, "totalsText"),
        "90 issues · 40 PRs · 21 Dependabot · 1 running"
    );
    let counts: Vec<(&str, &str)> = list(globex, "counts")
        .iter()
        .map(|c| (string(c, "header"), string(c, "value")))
        .collect();
    assert_eq!(
        counts,
        [
            ("ISSUES", "90"),
            ("READY", ""),
            ("PRS", "40"),
            ("DEP", "21")
        ]
    );
    assert_eq!(globex["runningLabel"], "1 running");
    assert!(group(&view, "jdoe")["runningLabel"].is_null());
    // The failed repo's colour is the owner's dot.
    assert_eq!(globex["color"], json!(color::hex(color::RED)));
}

/// A scope that keeps none of an owner's repos drops that owner's header;
/// a scope that keeps nothing leaves the tile its empty state.
#[test]
fn a_scope_that_matches_none_of_an_owner_drops_its_header() {
    let tile = configured_tile("ghWorkflows", json!({"scope":"healthy","rowLimit":"all"}));
    let mut source = owners_source();
    // Fail jdoe's two repos: a Healthy tile then has nothing of jdoe's.
    for row in source["rows"].as_array_mut().unwrap() {
        if string(row, "id").starts_with("jdoe/") {
            row["scopes"] = json!([]);
        }
    }
    let view = tile_view(&tile, &source);
    assert_eq!(group_names(&view), ["acme", "globex"]);
    let selected = configured_tile("ghWorkflows", json!({"selectedRepos":["gone/repo"]}));
    let view = tile_view(&selected, &source);
    assert_eq!(list(&view, "ownerGroups").len(), 0);
    assert!(!string(&view, "empty").is_empty());
}

/// Cards: small owners share a row, a big one spans it and splits its
/// rows into as many columns as the tile holds cards. Spanning follows the
/// rows a card shows, because that is what decides the wasted space.
#[test]
fn a_big_owner_spans_and_splits_into_the_cards_columns() {
    let order = |view: &Value| -> Vec<String> {
        list(view, "cardOrder")
            .iter()
            .map(|i| {
                string(
                    &list(view, "ownerGroups")[usize::try_from(i.as_u64().unwrap()).unwrap()],
                    "owner",
                )
                .to_owned()
            })
            .collect()
    };
    let medium = configured_tile("ghWorkflows", json!({"rowLimit":"all","width":"medium"}));
    let view = tile_view(&medium, &owners_source());
    assert_eq!(view["cardColumns"], 2);
    assert_eq!(group(&view, "globex")["spans"], true);
    assert_eq!(group(&view, "globex")["splitColumns"], 2);
    assert_eq!(group(&view, "acme")["splitColumns"], 1);
    assert_eq!(order(&view), ["acme", "jdoe", "globex"]);
    // Two small owners share a wide tile's row in two columns, not three
    // with one left empty; the spanning owner still splits into three.
    let wide = configured_tile("ghWorkflows", json!({"rowLimit":"all","width":"wide"}));
    let view = tile_view(&wide, &owners_source());
    assert_eq!(view["cardColumns"], 2);
    assert_eq!(group(&view, "globex")["splitColumns"], 3);
    // At 1028px half-screen (1004px overview width), a wide Repos tile splits
    // spanning owners into 2 columns rather than 3 so repo names stay readable.
    let half_screen = tile_view_at_width(&wide, &owners_source(), Some(1004.0));
    assert_eq!(group(&half_screen, "globex")["splitColumns"], 2);
    let desktop = tile_view_at_width(&wide, &owners_source(), Some(1416.0));
    assert_eq!(group(&desktop, "globex")["splitColumns"], 3);
    let five = configured_tile("ghWorkflows", json!({"rowLimit":"5","width":"medium"}));
    let view = tile_view(&five, &owners_source());
    assert_eq!(group(&view, "globex")["spans"], false);
    assert_eq!(order(&view), ["acme", "globex", "jdoe"]);
}

/// Detail lists each owner's repos under its name, so the rows carry it.
#[test]
fn repo_rows_carry_their_owner() {
    let source = owners_source();
    let row = list(&source, "rows")
        .iter()
        .find(|r| r["id"] == "jdoe/homelab")
        .unwrap();
    assert_eq!(row["owner"], "jdoe");
}

/// DEP sorts like any count, and the header names its slot for the CSS.
#[test]
fn only_a_narrow_repo_card_drops_ready_and_the_status_word() {
    // A medium tile with two cards per row: a quarter of the window, the
    // half-width mockup's ISSUES, PRS and DEP. The dot carries the status.
    let narrow = configured_tile("ghWorkflows", json!({"rowLimit":"5","width":"medium"}));
    let view = tile_view(&narrow, &owners_source());
    assert_eq!(view["cardColumns"], 2);
    assert_eq!(view["cardCounts"], json!(["ISSUES", "PRS", "DEP"]));
    // A third of the window or more keeps the whole strip, as every Repos
    // row always has: null means no narrowing.
    let wide = configured_tile("ghWorkflows", json!({"rowLimit":"5","width":"wide"}));
    assert_eq!(
        tile_view(&wide, &owners_source())["cardCounts"],
        Value::Null
    );
    let small = configured_tile("ghWorkflows", json!({"rowLimit":"5","width":"small"}));
    assert_eq!(
        tile_view(&small, &owners_source())["cardCounts"],
        Value::Null
    );
    // A tiny tile (3 of 12 columns = 1/4 width) is narrower than a small tile,
    // so it narrows to ISSUES, PRS and DEP just like a quarter-window card.
    let tiny = configured_tile("ghWorkflows", json!({"rowLimit":"5","width":"tiny"}));
    assert_eq!(
        tile_view(&tiny, &owners_source())["cardCounts"],
        json!(["ISSUES", "PRS", "DEP"])
    );
    assert!(validate(&DashboardLayout {
        revision: 0,
        legacy_detail_views: Default::default(),
        tiles: vec![tiny],
    })
    .is_ok());
    assert_eq!(labels()["tiny"], "Tiny (1/4)");
    assert_eq!(labels()["large"], "Large (2/3)");
    assert_eq!(labels()["xlarge"], "X-Large (3/4)");
    assert_eq!(labels()["wide"], "Full");
    for size in ["tiny", "small", "medium", "large", "xlarge", "wide"] {
        let sized = configured_tile("services", json!({"width": size}));
        assert!(
            validate(&DashboardLayout {
                revision: 0,
                legacy_detail_views: Default::default(),
                tiles: vec![sized],
            })
            .is_ok(),
            "width {size} should be valid"
        );
    }
    let runners = tile_view(&configured_tile("ghRunners", json!({})), &owners_source());
    assert_eq!(runners["cardCounts"], Value::Null);
}

#[test]
fn per_breakpoint_widths_and_azure_cost_card_render_from_rust() {
    let mut tile = configured_tile("services", json!({"width":"small"}));
    tile.widths.insert("wide".into(), "tiny".into());
    tile.widths.insert("compact".into(), "wide".into());
    let bp = store::LayoutBreakpoints {
        compact_max_px: 800,
        wide_min_px: 1360,
    };
    let src = source_view("services", "Service Health", &json!({"rows":[]}));
    assert_eq!(
        tile_view_at_width_bp(&tile, &src, Some(700.0), bp)["width"],
        "wide"
    );
    assert_eq!(
        tile_view_at_width_bp(&tile, &src, Some(1004.0), bp)["width"],
        "small"
    );
    assert_eq!(
        tile_view_at_width_bp(&tile, &src, Some(1500.0), bp)["width"],
        "tiny"
    );

    let azure_state = crate::azure::fixture_state(crate::azure::Fixture::Measured, 1_700_000_000);
    let azure_payload = crate::azure::view(&azure_state, 2_000.0, 4 * 3_600, 1_700_000_000);
    let azure_source = source_view("azureCost", "Azure Cost", &azure_payload);
    let azure_tile = DashboardTile::new("azure-1", "azureCost", "Azure Cost", "all");
    let view = tile_view(&azure_tile, &azure_source);
    let card = &view["costCard"];
    assert_eq!(card["label"], "Month to date");
    assert_eq!(card["value"], "$1,284.55");
    assert!(card["meter"]["pace"].as_f64().is_some());
    assert!(card["dailyTrend"]["points"].as_array().unwrap().len() >= 2);
    // Detailed presentation falls back to individual rows rather than the summary card.
    let mut detailed = DashboardTile::new("azure-2", "azureCost", "Azure Cost", "all");
    detailed.presentation = "detailed".into();
    assert!(tile_view(&detailed, &azure_source)["costCard"].is_null());
}

#[test]
fn a_sole_small_owner_fills_its_tile() {
    let acme = configured_tile(
        "ghWorkflows",
        json!({"width":"medium","selectedRepos":["acme/widget","acme/gadget"]}),
    );
    let view = tile_view(&acme, &owners_source());
    assert_eq!(list(&view, "ownerGroups").len(), 1);
    assert_eq!(view["cardColumns"], 1);
    assert_eq!(view["cardCounts"], Value::Null);
}

/// A spanning owner splits into the tile's columns even when the small
/// owners take only one, so on a medium tile its quarter-window columns
/// narrow the tile's cards; one strip per tile keeps the columns aligned.
#[test]
fn a_spanning_owners_split_columns_narrow_the_cards() {
    let globex: Vec<Value> = list(&owners_source(), "rows")
        .iter()
        .filter(|r| r["owner"] == "globex")
        .map(|r| r["id"].clone())
        .collect();
    assert_eq!(globex.len(), 18);
    let mut with_one_small = globex.clone();
    with_one_small.push(json!("acme/widget"));
    for selected in [globex, with_one_small] {
        let tile = configured_tile(
            "ghWorkflows",
            json!({"rowLimit":"all","width":"medium","selectedRepos":selected}),
        );
        let view = tile_view(&tile, &owners_source());
        assert_eq!(group(&view, "globex")["splitColumns"], 2);
        assert_eq!(view["cardCounts"], json!(["ISSUES", "PRS", "DEP"]));
    }
}

/// The page paints an owner's rows by matching each row's `owner` to the
/// group's label, so the label is the rows' own whatever the tile's sort:
/// here `acme/zephyr` sorts first, and neither repo may go unpainted.
#[test]
fn a_mixed_case_owner_keeps_every_row_under_one_label() {
    let now = chrono::DateTime::from_timestamp(1_780_056_300, 0).unwrap();
    let p = crate::github::repos_view(&crate::github::mixed_case_owner_state(now), now);
    let source = source_view("ghWorkflows", "GitHub Repos", &p);
    let tile = configured_tile(
        "ghWorkflows",
        json!({"rowLimit":"all","sortBy":"issues","sortDescending":true}),
    );
    let view = tile_view(&tile, &source);
    assert_eq!(group_names(&view), ["Acme"]);
    assert_eq!(list(&view, "rows").len(), 2);
    for row in list(&view, "rows") {
        assert_eq!(row["owner"], "Acme", "{}", row["id"]);
    }
    // Detail heads its rows from the source's, so they carry it too.
    for row in list(&source, "rows") {
        assert_eq!(row["owner"], "Acme", "{}", row["id"]);
    }
}

#[test]
fn repos_sort_by_dependabot_and_name_each_header_slot() {
    let tile = configured_tile("ghWorkflows", json!({"sortBy":"dependabot"}));
    assert!(validate(&DashboardLayout {
        revision: 0,
        legacy_detail_views: Default::default(),
        tiles: vec![tile.clone()],
    })
    .is_ok());
    let view = tile_view(&tile, &owners_source());
    let headers: Vec<&Value> = list(&view, "sortColumns")
        .iter()
        .map(|c| &c["header"])
        .collect();
    assert_eq!(
        headers,
        [
            &Value::Null,
            &json!("ISSUES"),
            &json!("READY"),
            &json!("PRS"),
            &json!("DEP"),
            &Value::Null
        ]
    );
}

#[test]
fn all_rows_can_exceed_both_summary_and_detailed_caps() {
    let source = json!({"rows":(0..30).map(|i| json!({"id":i.to_string(),"label":i.to_string()})).collect::<Vec<_>>()});
    for source_id in ["ghWorkflows", "ghRunners"] {
        for presentation in ["summary", "detailed"] {
            let tile = configured_tile(
                source_id,
                json!({"rowLimit":"all","presentation":presentation,"runnerView":"list"}),
            );
            let view = tile_view(&tile, &source);
            assert_eq!(list(&view, "rows").len(), 30);
            assert_eq!(view["moreCount"], 0);
        }
    }
}

#[test]
fn runners_default_to_grouped_everywhere_a_tile_is_born_but_a_stored_tile_keeps_its_choice() {
    for tile in default_layout().tiles {
        let want = if tile.source == "ghRunners" {
            "grouped"
        } else {
            "list"
        };
        assert_eq!(tile.runner_view, want, "{}", tile.source);
    }
    assert!(validate(&default_layout()).is_ok());
    let snapshot = crate::dump_dashboard();
    for source in list(&snapshot, "sources") {
        let draft: DashboardTile = serde_json::from_value(source["defaultTile"].clone()).unwrap();
        let want = if source["id"] == "ghRunners" {
            "grouped"
        } else {
            "list"
        };
        assert_eq!(draft.runner_view, want, "{}", source["id"]);
        assert_eq!(source["defaultTile"]["runnerView"], want);
        // Every default comes from `DashboardTile::new`; only the scope the
        // source opens on and Machines' wider width differ.
        let id = source["id"].as_str().unwrap();
        let mut expected = DashboardTile::new(
            "draft",
            id,
            source["title"].as_str().unwrap(),
            if id == "sentryCrons" { "active" } else { "all" },
        );
        if id == "hosts" {
            expected.width = "medium".into();
        }
        assert_eq!(draft, expected, "{id}");
        assert!(validate(&DashboardLayout {
            revision: 0,
            legacy_detail_views: Default::default(),
            tiles: vec![draft]
        })
        .is_ok());
    }
    let stored = json!({"id":"s","source":"ghRunners","title":"R","scope":"all","presentation":"summary","width":"small","runnerView":"list"});
    let tile: DashboardTile = serde_json::from_value(stored).unwrap();
    assert_eq!(tile.runner_view, "list");
    let bare = json!({"id":"s","source":"ghRunners","title":"R","scope":"all","presentation":"summary","width":"small"});
    let tile: DashboardTile = serde_json::from_value(bare).unwrap();
    assert_eq!(
        tile.runner_view, "list",
        "a stored tile without the key was a list"
    );
}

#[test]
fn old_tile_settings_keep_defaults_and_invalid_new_options_are_refused() {
    let old = json!({"id":"old","source":"ghWorkflows","title":"Repos","scope":"all","presentation":"summary","width":"medium"});
    let tile: DashboardTile = serde_json::from_value(old).unwrap();
    // One owner, as every repo row has: the limit is per owner.
    let source = json!({"rows":(0..8).map(|i| json!({"id":format!("o/{i}"),"label":i.to_string()})).collect::<Vec<_>>()});
    assert_eq!(list(&tile_view(&tile, &source), "rows").len(), 5);
    assert_eq!(tile.sort_by, "name");
    assert_eq!(tile.runner_view, "list");
    assert!(
        tile.show_disk,
        "a stored tile without the key showed its Disk strip"
    );
    for options in [
        json!({"rowLimit":"0"}),
        json!({"showDisk":false}),
        json!({"sortBy":"unknown"}),
        json!({"runnerView":"grouped"}),
        json!({"selectedRepos":["\n"]}),
    ] {
        assert!(validate(&DashboardLayout {
            revision: 0,
            legacy_detail_views: Default::default(),
            tiles: vec![configured_tile("ghWorkflows", options)]
        })
        .is_err());
    }
    let missing = configured_tile("ghWorkflows", json!({"selectedRepos":["removed/repo"]}));
    let view = tile_view(&missing, &source);
    assert!(list(&view, "rows").is_empty());
    assert_eq!(view["emptyAction"], "configure");
}

#[test]
fn a_machines_tile_can_drop_its_disk_strip_without_touching_the_source() {
    let rows = host_rows(&json!({"hosts":[{
        "id":"local", "hostName":"mac", "connection":{"state":"live"},
        "volumes":[{"mount":"/data","percent":"95%","fraction":0.95,"tint":color::hex(color::RED),"detail":"95 / 100 GB"}]
    }]}));
    assert_eq!(rows[0]["metrics"][4]["mount"], "/data");
    let source = json!({"rows":rows});
    let shown = tile_view(&configured_tile("hosts", json!({})), &source);
    assert_eq!(
        list(&shown, "rows")[0]["metrics"].as_array().unwrap().len(),
        5
    );
    let tile = configured_tile("hosts", json!({"showDisk":false}));
    assert!(validate(&DashboardLayout {
        revision: 0,
        legacy_detail_views: Default::default(),
        tiles: vec![tile.clone()]
    })
    .is_ok());
    let view = tile_view(&tile, &source);
    assert_eq!(view["showDisk"], false);
    let row = &list(&view, "rows")[0];
    assert_eq!(row["metrics"].as_array().unwrap().len(), 4);
    assert!(list(row, "metrics").iter().all(|m| m["span"] != "full"));
    // The volume still speaks through the row's status and attention.
    assert_eq!(row["value"], "/data at 95%");
    assert_eq!(row["attention"], true);
    assert_eq!(source["rows"][0]["metrics"].as_array().unwrap().len(), 5);
}

#[test]
fn machine_bars_use_numeric_readings_and_hide_disconnected_values() {
    let rows = host_rows(&json!({"hosts":[{
        "id":"local", "connection":{"state":"live"},
        "cpuValue":"24%", "cpuFraction":0.24, "cpuValueColor":"#00ff00",
        "memValue":"12 / 16 GB", "memFraction":0.75, "memValueColor":"#ffaa00"
    }]}));
    assert_eq!(rows[0]["metrics"][0]["fraction"], 0.24);
    assert_eq!(rows[0]["metrics"][1]["fraction"], 0.75);
    assert_eq!(rows[0]["metrics"][1]["color"], "#ffaa00");
}

#[test]
fn runner_detail_groups_share_full_counts_and_row_identities() {
    let payload = crate::dump_github(false, true);
    let source = source_view("ghRunners", "Runners", &payload);
    assert_eq!(source["groups"], payload["groups"]);
    assert_eq!(source["emptyGroupMessage"], payload["emptyGroupMessage"]);
    assert!(!list(&source, "groups").is_empty());
    for group in list(&source, "groups") {
        let members = list(&source, "rows")
            .iter()
            .filter(|r| r["groupId"] == group["id"])
            .count();
        assert_eq!(group["summary"]["total"], members);
    }
}

/// A grouped tile's groups are the payload rows' own: the tile's group id
/// is what inline Detail and its Full view filter the source rows by, so
/// a tile that regrouped by OS · architecture under a label split would
/// open every split group onto nothing.
#[test]
fn a_grouped_tile_keeps_the_label_split_its_rows_carry() {
    let large = (
        "group:LINUX:X64:label:runner-large",
        "LINUX · X64 · runner-large",
        0,
    );
    let other = ("group:LINUX:X64:other", "LINUX · X64 · other", 1);
    let row = |name: &str, (id, label, rank): (&str, &str, u64)| {
        json!({"org":"acme","name":name,"status":"idle","dotColor":"#34C759","attention":false,
            "os":"LINUX","architecture":"X64","runnerState":"idle",
            "groupId":id,"groupLabel":label,"groupRank":rank})
    };
    let payload = json!({"id":"ghRunners","rows":[
        row("small-1", other), row("large-1", large), row("large-2", large)
    ]});
    let source = source_view("ghRunners", "Runners", &payload);
    let tile = configured_tile(
        "ghRunners",
        json!({"runnerView":"grouped","rowLimit":"all"}),
    );
    let view = tile_view(&tile, &source);
    let groups: Vec<_> = list(&view, "rows")
        .iter()
        .map(|g| {
            (
                string(g, "id"),
                string(g, "label"),
                g["summary"]["total"].clone(),
            )
        })
        .collect();
    assert_eq!(
        groups,
        vec![(large.0, large.1, json!(2)), (other.0, other.1, json!(1)),]
    );
}

#[test]
fn grouped_runners_count_states_after_scope_filtering() {
    let source = json!({"rows":[
        {"id":"a","os":"LINUX","architecture":"ARM64","runnerState":"busy","scopes":["LINUX"]},
        {"id":"b","os":"LINUX","architecture":"ARM64","runnerState":"idle","scopes":["LINUX"]},
        {"id":"c","os":"LINUX","architecture":"ARM64","runnerState":"offline","scopes":["LINUX"]},
        {"id":"d","os":"LINUX","architecture":"ARM64","runnerState":"missing","attention":true,"scopes":["LINUX"]},
        {"id":"e","os":"LINUX","architecture":"X64","runnerState":"recycling","scopes":["LINUX"]},
        {"id":"f","os":"MACOS","architecture":null,"runnerState":"busy","scopes":["MACOS"]}
    ]});
    let tile = configured_tile(
        "ghRunners",
        json!({"runnerView":"grouped","scope":"LINUX","rowLimit":"all"}),
    );
    let view = tile_view(&tile, &source);
    assert_eq!(list(&view, "rows").len(), 2);
    let arm = &view["rows"][0];
    assert_eq!(arm["label"], "LINUX · ARM64");
    assert_eq!(
        arm["summary"],
        json!({"total":4,"busy":1,"idle":1,"offline":1,"missing":1,"recycling":0,"unknown":0,"notRecorded":0})
    );
    assert_eq!(view["rows"][1]["summary"]["recycling"], 1);
    assert!(string(&view, "footer").contains("5 runners"));
}

#[test]
fn truncated_groups_count_hidden_runners_needing_attention() {
    let mut rows: Vec<_> = ["LINUX", "MACOS", "WINDOWS"]
        .into_iter()
        .flat_map(|os| {
            ["ARM64", "X64"]
                .into_iter()
                .map(move |arch| json!({"os":os,"architecture":arch,"runnerState":"idle"}))
        })
        .collect();
    rows[5]["attention"] = json!(true);
    rows[5]["runnerState"] = json!("missing");
    rows.push(rows[5].clone());
    let tile = configured_tile("ghRunners", json!({"runnerView":"grouped","rowLimit":"5"}));
    let view = tile_view(&tile, &json!({"rows":rows}));
    assert_eq!(view["moreCount"], 1);
    assert_eq!(
        view["moreLabel"],
        "1 more group · 2 runners need attention →"
    );
}

#[test]
fn the_grouped_footer_counts_groups() {
    let rows: Vec<_> = ["ARM64", "X64", "X86"]
        .into_iter()
        .map(|arch| json!({"os":"LINUX","architecture":arch,"runnerState":"idle"}))
        .collect();
    let view = |rows: &[Value], limit: &str| {
        let tile = configured_tile(
            "ghRunners",
            json!({"runnerView":"grouped","rowLimit":limit}),
        );
        tile_view(&tile, &json!({ "rows": rows }))
    };
    assert_eq!(
        view(&rows, "all")["footer"],
        "3 groups shown · 3 runners · 0 need attention"
    );
    assert_eq!(view(&rows, "2")["moreLabel"], "1 more group →");
    let mut more = rows.clone();
    more.push(json!({"os":"MACOS","architecture":"ARM64","runnerState":"idle"}));
    assert_eq!(view(&more, "2")["moreLabel"], "2 more groups →");
    assert_eq!(
        view(&rows[..1], "all")["footer"],
        "1 group shown · 1 runners · 0 need attention"
    );
}

/// Detail's Labels column is a field like OS and Architecture, carrying
/// the chips beside the text; unrecorded labels say so, muted.
/// Configure reads the label editor off the source, so the dashboard
/// copies it rather than asking a second command for it.
#[test]
fn the_runners_source_carries_the_group_label_editor() {
    let editor = json!({"heading":"Group by labels","rows":[],"seen":["gpu"]});
    let payload = json!({"id":"ghRunners","rows":[],"groupLabels":editor});
    assert_eq!(
        source_view("ghRunners", "Runners", &payload)["groupLabels"],
        editor
    );
}

#[test]
fn a_runner_row_details_carry_labels_with_chips() {
    let chips = json!([
        {"text":"self-hosted","kind":"standard"},
        {"text":"runner-large","kind":"match"}
    ]);
    let payload = json!({"id":"ghRunners","rows":[
        {"org":"acme","name":"large-1","status":"idle","dotColor":"#34C759","attention":false,
         "os":"LINUX","architecture":"X64","runnerState":"idle",
         "labels":["self-hosted","runner-large"],"labelsText":"self-hosted, runner-large",
         "labelChips":chips,
         "groupId":"group:LINUX:X64:label:runner-large","groupLabel":"LINUX · X64 · runner-large",
         "groupRank":0,"groupMatch":"runner-large","groupSplit":true},
        {"org":"acme","name":"old","status":"missing 3d","dotColor":"#FF3B30","attention":true,
         "os":"LINUX","architecture":"X64","runnerState":"missing",
         "labels":null,"labelsText":"— not recorded","labelChips":null,
         "groupId":"group:LINUX:X64:other","groupLabel":"LINUX · X64 · other","groupRank":1,
         "groupMatch":null,"groupSplit":true}
    ]});
    let source = source_view("ghRunners", "Runners", &payload);
    let large = &source["rows"][0];
    assert_eq!(
        large["details"][3],
        json!({"label":"Labels","value":"self-hosted, runner-large","fraction":null,"chips":chips})
    );
    for key in ["labels", "groupMatch", "groupSplit"] {
        assert_eq!(large[key], payload["rows"][0][key], "{key} is copied");
    }
    let old = &source["rows"][1]["details"][3];
    assert_eq!(old["value"], "— not recorded");
    assert_eq!(old["chips"], Value::Null);
    assert_eq!(old["color"], color::hex(color::MUTED));
    assert!(list(&source, "detailColumns")
        .iter()
        .any(|c| c["label"] == "Labels"));
}

/// One list kept in two places. `PanelKind::ALL` drives `panelColumns` and
/// `SOURCES` drives tiles, and a kind in only one of them compiles and shows
/// nothing wrong until a panel loses its columns or a tile its source.
#[test]
fn panel_kinds_and_tile_sources_are_one_list() {
    let mut kinds: Vec<_> = viewmodel::cockpit::PanelKind::ALL
        .iter()
        .map(|kind| kind.id())
        .collect();
    let mut sources: Vec<_> = SOURCES.iter().map(|(id, _)| *id).collect();
    kinds.sort_unstable();
    sources.sort_unstable();
    assert_eq!(kinds, sources);
}

#[test]
fn the_default_tile_names_are_the_operators_settled_names() {
    let titles: Vec<_> = SOURCES.iter().map(|(_, t)| *t).collect();
    assert_eq!(
        titles,
        [
            "Machines",
            "GitHub Repos",
            "GitHub Runners",
            "Service Health",
            "Sentry Crons",
            "Containers / VMs",
            "AI Usage",
            "Usage",
            "Azure Cost",
            "Actions billing",
            "OpenClaw",
        ]
    );
}

/// The upgrade splits each Usage tile and never drops one to fit, so a full
/// dashboard can land past the limit. Refusing it there would refuse every
/// later edit, including the removal that gets it back under.
#[test]
fn a_dashboard_past_the_tile_limit_saves_until_it_grows() {
    let tiles = |count: usize| {
        let mut layout = default_layout();
        let first = layout.tiles[0].clone();
        layout.tiles = (0..count)
            .map(|i| DashboardTile {
                id: format!("t{i}"),
                ..first.clone()
            })
            .collect();
        layout
    };
    let dir = tempfile::tempdir().unwrap();
    let mut store = store::Store::open_in(dir.path(), false).unwrap();

    let refused = crate::persist_dashboard(&mut store, tiles(49), 0).unwrap_err();
    assert_eq!(refused, "A dashboard can contain up to 48 tiles.");
    crate::persist_dashboard(&mut store, tiles(48), 0).unwrap();

    // What the upgrade leaves behind, which no save could have written.
    store.save_dashboard(tiles(50)).unwrap();
    let same = store.dashboard().unwrap().revision;
    crate::persist_dashboard(&mut store, tiles(50), same).unwrap();
    crate::persist_dashboard(&mut store, tiles(49), same + 1).unwrap();
    let refused = crate::persist_dashboard(&mut store, tiles(50), same + 2).unwrap_err();
    assert_eq!(refused, "A dashboard can contain up to 48 tiles.");
}

#[test]
fn a_saved_tile_titled_with_an_old_default_keeps_that_title() {
    let payload = crate::dump_github(false, true);
    let source = source_view("ghRunners", "GitHub Runners", &payload);
    for (kind, old) in [("ghRunners", "Runners"), ("sentryCrons", "Scheduled Jobs")] {
        let tile = DashboardTile::new("saved", kind, old, "all");
        assert_eq!(tile_view(&tile, &source)["title"], old);
    }
}

#[test]
fn tile_titles_capitalize_words_without_lowercasing_brands() {
    assert_eq!(title_case("GitHub repos"), "GitHub Repos");
    assert_eq!(title_case("my GPU / VMs"), "My GPU / VMs");
    assert_eq!(title_case("équipe machines"), "Équipe Machines");
}

use store::Store;

#[test]
fn a_thermal_breach_names_itself_and_a_cpu_ram_breach_stays_connected() {
    let amber = color::hex(color::AMBER);
    let red_hex = color::hex(color::RED);
    let host = |cpu: &str, thermal: &str, badge: &str| {
        json!({"hosts": [{
            "id":"remote", "hostName":"remote", "connection":{"state":"live"},
            "cpuValueColor":cpu, "memValueColor":color::hex(color::GREEN),
            "thermalColor":thermal, "thermalText":badge
        }]})
    };
    let green = color::hex(color::GREEN);
    // CPU/RAM alone: the word is Connected, the dot and attention still follow.
    let r = &host_rows(&host(&red_hex, &green, "Normal"))[0];
    assert_eq!(r["value"], "Connected");
    assert_eq!(r["color"], red_hex);
    assert_eq!(r["attention"], true);
    // Thermal wins over a CPU/RAM breach, taking the card's own badge.
    let r = &host_rows(&host(&red_hex, &amber, "Hot"))[0];
    assert_eq!(r["value"], "Thermal: Hot");
    assert_eq!(r["color"], red_hex);
    let r = &host_rows(&host(&green, &amber, "Hot"))[0];
    assert_eq!(r["value"], "Thermal: Hot");
    assert_eq!(r["color"], amber);
    let r = &host_rows(&host(&green, &red_hex, "Critical"))[0];
    assert_eq!(r["value"], "Thermal: Critical");
    assert_eq!(r["color"], red_hex);
    assert_eq!(r["attention"], true);
    // A disk-volume warning still outranks the thermal word.
    let mut h = host(&green, &red_hex, "Critical");
    h["hosts"][0]["volumes"] =
        json!([{"mount":"/","fraction":0.91,"tint":color::hex(color::AMBER)}]);
    assert_eq!(host_rows(&h)[0]["value"], "/ at 91%");
    // No thermal reading never reaches the thermal rung.
    let r = &host_rows(&host(&green, &amber, ""))[0];
    assert_eq!(r["value"], "Connected");
}

#[test]
fn host_thermal_readings_preserve_measured_states_and_normalize_missing_badges() {
    for (badge, expected) in [
        (json!("Normal"), json!("Normal")),
        (json!("Hot"), json!("Hot")),
        (json!(""), Value::Null),
        (Value::Null, Value::Null),
    ] {
        let rows = host_rows(&json!({"hosts": [{
            "id":"remote", "hostName":"remote", "connection":{"state":"live"},
            "thermalText":badge
        }]}));
        let thermal = list(&rows[0], "details")
            .iter()
            .find(|field| field["label"] == "Thermal")
            .unwrap();
        assert_eq!(thermal["value"], expected);
    }
}

/// Layout B end to end from a real card: GPU and GPU memory meters, a Disk
/// strip naming the fullest visible volume, and a hidden volume that is
/// filling up gone from the strip, the status line and attention alike.
#[test]
fn machines_rows_carry_gpu_memory_and_the_fullest_visible_volume() {
    let mut snapshot: wire::Snapshot =
        serde_json::from_str(include_str!("../../../../tests/fixtures/snapshot_mac.json")).unwrap();
    snapshot.gpu = wire::Gpu {
        usage: Some(41.0),
        vram_used_gb: Some(21.4),
        vram_total_gb: Some(64.0),
        unified_memory: Some(true),
    };
    let volume = |mount: &str, used_gb: f64| wire::Volume {
        mount: mount.into(),
        used_gb,
        total_gb: 100.0,
        fstype: None,
    };
    snapshot.volumes = vec![volume("/", 71.0), volume("/srv", 97.0)];
    let mut card = card::host_card(
        "studio",
        &snapshot,
        &card::HostHistories::new(),
        &card::Connection::Live,
    );
    card["id"] = json!("local");

    let rows = host_rows(&json!({"hosts": [card.clone()]}));
    let metrics = list(&rows[0], "metrics");
    assert_eq!(metrics[2]["value"], "41%");
    assert_eq!(metrics[2]["fraction"], 0.41);
    assert_eq!(metrics[3]["label"], "VRAM");
    assert_eq!(metrics[3]["header"], "GPU mem");
    assert_eq!(metrics[3]["value"], "21.4 / 64 GB");
    for index in [1, 3] {
        assert_eq!(
            metrics[index]["title"], UNIFIED_MEMORY_TITLE,
            "metric {index}"
        );
    }
    assert_eq!(metrics[4]["label"], "/srv", "the fullest volume");
    assert_eq!(metrics[4]["header"], "Disk");
    assert_eq!(metrics[4]["span"], "full");
    assert_eq!(metrics[4]["color"], color::hex(color::RED));
    assert_eq!(rows[0]["value"], "/srv at 97%");
    assert_eq!(rows[0]["attention"], true);

    card::hide_volumes(&mut card, &["/srv".to_owned()]);
    let rows = host_rows(&json!({"hosts": [card]}));
    let metrics = list(&rows[0], "metrics");
    assert_eq!(metrics[4]["label"], "/");
    assert_eq!(metrics[4]["value"], "71%");
    assert_eq!(rows[0]["value"], "Connected");
    assert_eq!(
        rows[0]["attention"], false,
        "a hidden volume raises nothing"
    );
    assert_eq!(rows[0]["hiddenVolumes"], json!(["/srv"]));
    assert_eq!(list(&rows[0], "volumes").len(), 1);
}

/// Only a producer that said its GPU memory is system RAM gets the
/// unified tooltip; the label is VRAM either way.
#[test]
fn only_unified_memory_carries_the_unified_tooltip() {
    for (unified, titled) in [(true, true), (false, false)] {
        let rows = host_rows(&json!({"hosts": [{
            "id":"m", "hostName":"m", "connection":{"state":"live"},
            "unifiedMemory": unified
        }]}));
        let metrics = list(&rows[0], "metrics");
        assert_eq!(metrics[3]["label"], "VRAM");
        for index in [1, 3] {
            assert_eq!(
                metrics[index]["title"].is_string(),
                titled,
                "unified {unified}, metric {index}"
            );
        }
        assert!(metrics[0]["title"].is_null() && metrics[2]["title"].is_null());
    }
}

#[test]
fn disconnected_hosts_keep_unknown_metric_slots() {
    let rows = host_rows(&json!({"hosts": [{
        "id": "remote", "connection": {"state":"unreachable"},
        "error": {"hostName":"remote", "message":"Connection failed"},
        "cpuValue":"99%", "memValue":"31 GB", "memWarningAcknowledged":true
    }]}));
    let metrics = rows[0]["metrics"].as_array().unwrap();
    assert_eq!(metrics.len(), 5);
    for (metric, label) in metrics.iter().zip(["CPU", "RAM", "GPU", "VRAM", "Disk"]) {
        assert_eq!(metric["label"], label);
        assert!(metric["value"].is_null());
        assert!(metric["fraction"].is_null());
    }
    for metric in &metrics[..2] {
        assert_eq!(metric["acknowledgement"]["badge"], "");
    }
    assert!(
        metrics[2..].iter().all(|m| m["acknowledgement"].is_null()),
        "only CPU and RAM warnings can be acknowledged"
    );
    assert_eq!(metrics[0]["acknowledgement"]["available"], false);
    assert_eq!(metrics[1]["acknowledgement"]["available"], true);
    assert_eq!(rows[0]["attention"], true);
    assert_eq!(rows[0]["details"].as_array().unwrap().len(), 5);
    assert!(rows[0]["details"]
        .as_array()
        .unwrap()
        .iter()
        .all(|m| m["value"].is_null()));
}

/// A remote host entry, down or not, connecting or not — the three
/// fields [`all_remote_hosts_unreachable`] reads. `down` sets the
/// non-null `error` `host_rows`' own `down` test reads; `connecting`
/// overrides the connection state regardless of `down`, matching
/// [`viewmodel::card::pending_card`]'s `Connecting` arm, which carries a
/// non-null `error` too.
fn remote(id: &str, down: bool, connecting: bool) -> Value {
    let state = if connecting {
        "connecting"
    } else if down {
        "unreachable"
    } else {
        "live"
    };
    json!({
        "id": id,
        "connection": {"state": state},
        "error": if down || connecting {
            json!({"hostName": id, "message": "down"})
        } else {
            Value::Null
        },
    })
}
fn local_card(down: bool) -> Value {
    json!({
        "id": "local",
        "connection": {"state": if down {"unreachable"} else {"live"}},
        "error": if down { json!({"hostName":"local","message":"down"}) } else { Value::Null },
    })
}

#[test]
fn all_remote_hosts_unreachable_fires_with_two_or_more_remotes_all_down() {
    let p = json!({"hosts": [
        local_card(false),
        remote("r1", true, false),
        remote("r2", true, false),
    ]});
    assert!(all_remote_hosts_unreachable(&p));
}

#[test]
fn all_remote_hosts_unreachable_is_absent_when_one_of_two_remotes_is_up() {
    let p = json!({"hosts": [
        local_card(false),
        remote("r1", false, false),
        remote("r2", true, false),
    ]});
    assert!(!all_remote_hosts_unreachable(&p));
}

#[test]
fn all_remote_hosts_unreachable_is_absent_with_only_a_single_remote_down() {
    let p = json!({"hosts": [local_card(false), remote("r1", true, false)]});
    assert!(!all_remote_hosts_unreachable(&p));
}

#[test]
fn all_remote_hosts_unreachable_is_absent_while_one_down_remote_is_still_connecting() {
    let p = json!({"hosts": [
        local_card(false),
        remote("r1", true, false),
        remote("r2", true, true),
    ]});
    assert!(!all_remote_hosts_unreachable(&p));
}

/// A remote whose `error` is a pairing failure (#448): down by
/// `host_rows`' own test (a non-null `error`), but not a network failure.
fn paired_badly(id: &str, kind: &str) -> Value {
    json!({
        "id": id,
        "connection": {"state": "unreachable"},
        "error": {"hostName": id, "message": "certificate changed", "kind": kind},
    })
}

/// The hint asks "is this machine's network or VPN up?". A host whose
/// certificate changed or that stopped speaking TLS *answered*, so counting
/// it would send the operator to a VPN that is fine — and the hint says
/// EVERY remote is unreachable, which is false if one of them is not.
#[test]
fn a_pairing_failure_is_not_the_network_being_down() {
    for kind in [
        card::ERROR_KIND_CERTIFICATE_CHANGED,
        card::ERROR_KIND_NO_TLS,
        card::ERROR_KIND_PLAIN_HTTP_REFUSED,
    ] {
        // Every remote failing on pairing: no network claim at all.
        let all_pairing = json!({"hosts": [
            local_card(false),
            paired_badly("r1", kind),
            paired_badly("r2", kind),
        ]});
        assert!(!all_remote_hosts_unreachable(&all_pairing), "{kind}");

        // One genuinely unreachable beside one pairing failure: the claim
        // "every remote is unreachable" is false, so it does not fire.
        let mixed = json!({"hosts": [
            local_card(false),
            remote("r1", true, false),
            paired_badly("r2", kind),
        ]});
        assert!(!all_remote_hosts_unreachable(&mixed), "{kind}");
    }
    // …and the unchanged case still fires: two ordinary network failures.
    assert!(all_remote_hosts_unreachable(&json!({"hosts": [
        remote("r1", true, false),
        remote("r2", true, false),
    ]})));
    // A `kind` this build does not know is not a pairing failure: the hint
    // does not silently stop counting a host for an unfamiliar tag.
    let unknown = json!({"hosts": [
        paired_badly("r1", "something-new"),
        paired_badly("r2", "something-new"),
    ]});
    assert!(all_remote_hosts_unreachable(&unknown));
}

/// The Machines row names the state, not "Unreachable".
#[test]
fn a_pairing_failure_has_its_own_status_on_the_machines_row() {
    let rows = host_rows(&json!({"hosts": [
        paired_badly("changed", card::ERROR_KIND_CERTIFICATE_CHANGED),
        paired_badly("plain", card::ERROR_KIND_NO_TLS),
        paired_badly("unpaired", card::ERROR_KIND_PLAIN_HTTP_REFUSED),
        remote("dead", true, false),
    ]}));
    assert_eq!(rows[0]["value"], "Cert changed");
    assert_eq!(rows[1]["value"], "No TLS");
    assert_eq!(rows[2]["value"], "Not paired");
    assert_eq!(rows[3]["value"], "Unreachable");
    // Still a problem row (red, attention) — only the word differs — and
    // still blanked: a host we cannot verify has no readings to show.
    for row in &rows {
        assert_eq!(row["attention"], true, "{row}");
    }
    assert_eq!(rows[0]["detail"], "certificate changed");
    assert!(rows[0]["metrics"][0]["value"].is_null());
}

#[test]
fn all_remote_hosts_unreachable_is_absent_when_only_the_local_card_is_down() {
    let p = json!({"hosts": [local_card(true)]});
    assert!(!all_remote_hosts_unreachable(&p));
}

#[test]
fn hosts_source_view_carries_the_amber_all_remote_unreachable_warning() {
    let payload = json!({"id": "hosts", "hosts": [
        local_card(false),
        remote("r1", true, false),
        remote("r2", true, false),
    ]});
    let source = source_view("hosts", "Machines", &payload);
    let warning = list(&source, "warnings")
        .iter()
        .find(|w| {
            w["text"]
                .as_str()
                .unwrap_or_default()
                .starts_with("All remote hosts unreachable")
        })
        .expect("the all-remote-unreachable warning");
    assert_eq!(warning["color"], color::hex(color::AMBER));
    // Names no vendor: Tailscale is optional.
    assert!(!warning["text"]
        .as_str()
        .unwrap()
        .to_lowercase()
        .contains("tailscale"));

    let dashboard = view(&default_layout(), &[payload]);
    assert!(list(&dashboard, "attention")
        .iter()
        .any(|a| a["source"] == "hosts"));
}

#[test]
fn the_all_remote_unreachable_warning_clears_the_next_frame_any_remote_answers() {
    let down = json!({"id": "hosts", "hosts": [
        local_card(false),
        remote("r1", true, false),
        remote("r2", true, false),
    ]});
    assert!(list(&source_view("hosts", "Machines", &down), "warnings")
        .iter()
        .any(|w| w["text"]
            .as_str()
            .unwrap_or_default()
            .starts_with("All remote hosts unreachable")));

    let recovered = json!({"id": "hosts", "hosts": [
        local_card(false),
        remote("r1", false, false),
        remote("r2", true, false),
    ]});
    assert!(
        !list(&source_view("hosts", "Machines", &recovered), "warnings")
            .iter()
            .any(|w| w["text"]
                .as_str()
                .unwrap_or_default()
                .starts_with("All remote hosts unreachable"))
    );
}

#[test]
fn filtered_empty_tiles_do_not_reuse_an_unrelated_source_message() {
    let source = source_view(
        "ghWorkflows",
        "GitHub Repos",
        &json!({"message":{"text":"Source-wide message"},"rows":[
            {"repo":"acme/ok","name":"ok","status":"healthy","attention":false}
        ]}),
    );
    let mut tile = default_layout().tiles.remove(1);
    tile.scope = "attention".into();
    let empty = tile_view(&tile, &source);
    assert_eq!(empty["empty"], "No attention items in available readings.");
    assert_eq!(empty["emptyAction"], "configure");
    tile.scope = "item:acme/removed".into();
    let missing = tile_view(&tile, &source);
    assert!(list(&missing, "rows").is_empty());
    assert!(string(&missing, "empty").contains("no current reading"));
    let pending = source_view("ghWorkflows", "GitHub Repos", &json!({"loading":true}));
    assert!(tile_view(&tile, &pending)["emptyAction"].is_null());
}

#[test]
fn preview_uses_saved_tile_rules_without_mutating_the_dashboard() {
    let snapshot = crate::dump_dashboard();
    let before = snapshot.clone();
    let mut tile = default_layout().tiles.remove(0);
    tile.scope = "remote".into();
    tile.width = "wide".into();
    let preview = preview(&tile, &snapshot).unwrap();
    assert_eq!(preview["width"], "wide");
    assert_eq!(list(&preview, "rows").len(), 3);
    assert!(list(&preview, "rows").iter().all(|r| r["id"] != "local"));
    assert_eq!(snapshot, before);
    tile.scope = "invalid".into();
    assert!(super::preview(&tile, &snapshot).is_err());
}

#[test]
fn hiding_duplicating_or_removing_tiles_cannot_change_attention() {
    let baseline = crate::dump_dashboard();
    let payload = crate::dump_crons(crate::crons::Fixture::Alerting, false);
    let mut layout = default_layout();
    // The chips themselves; where each leads depends on the tiles, by design.
    let chips = |v: &Value| -> Vec<Value> {
        list(v, "attention")
            .iter()
            .map(|a| json!({"source":a["source"],"label":a["label"],"color":a["color"]}))
            .collect()
    };
    let attention = chips(&view(&layout, std::slice::from_ref(&payload)));
    layout.tiles.iter_mut().for_each(|t| t.hidden = true);
    assert!(list(&view(&layout, std::slice::from_ref(&payload)), "tiles").is_empty());
    assert_eq!(
        chips(&view(&layout, std::slice::from_ref(&payload))),
        attention
    );
    let mut duplicate = layout.tiles[4].clone();
    duplicate.id = "another-cron-view".into();
    duplicate.hidden = false;
    layout.tiles.push(duplicate);
    assert_eq!(
        chips(&view(&layout, std::slice::from_ref(&payload))),
        attention
    );
    layout.tiles.clear();
    let removed = view(&layout, &[payload]);
    assert_eq!(chips(&removed), attention);
    assert!(list(&removed, "tiles").is_empty());
    assert!(list(&removed, "hiddenTiles").is_empty());
    assert!(list(&baseline, "sources")
        .iter()
        .any(|s| s["id"] == "azureCost"));
}

#[test]
fn hidden_library_preserves_the_same_scoped_readings_and_saved_slot() {
    let mut layout = default_layout();
    layout.tiles[4].scope = "attention".into();
    layout.tiles[4].width = "wide".into();
    let payload = crate::dump_crons(crate::crons::Fixture::Alerting, true);
    let visible = view(&layout, std::slice::from_ref(&payload));
    layout.tiles[4].hidden = true;
    let hidden = view(&layout, &[payload]);
    assert_eq!(hidden["hiddenTiles"][0], visible["tiles"][4]);
    assert_eq!(list(&hidden, "tiles").len(), 4);
    assert_eq!(hidden["layout"]["tiles"][4]["id"], "overview-sentryCrons");
    assert!(!list(&hidden["hiddenTiles"][0], "warnings").is_empty());
}

#[test]
fn presets_are_valid_scoped_drafts_and_do_not_create_measured_states() {
    let snapshot = crate::dump_dashboard();
    let unmeasured = view(&default_layout(), &[]);
    let mut ids = BTreeSet::new();
    for preset in presets().as_array().unwrap() {
        assert!(ids.insert(preset["id"].as_str().unwrap().to_owned()));
        let tile: DashboardTile = serde_json::from_value(preset["tile"].clone()).unwrap();
        assert!(!tile.hidden);
        assert_ne!(tile.scope, "all");
        let projected = preview(&tile, &snapshot).unwrap();
        assert!(!list(&projected, "rows").is_empty());
        for row in list(&projected, "rows") {
            if tile.runner_view == "grouped" {
                // Group rows are OS + architecture; the preset's scope is the OS.
                assert!(string(row, "label").starts_with(&tile.scope));
            } else {
                assert!(in_scope(row, &tile.scope));
            }
        }
        let empty = preview(&tile, &unmeasured).unwrap();
        assert!(list(&empty, "rows").is_empty());
        assert_ne!(empty["empty"], "No attention items in available readings.");
    }
    assert_eq!(snapshot["layout"], json!(default_layout()));
}

#[test]
fn scopes_are_independent_and_missing_resources_never_broaden() {
    let snapshot = crate::dump_dashboard();
    let source = list(&snapshot, "sources")
        .iter()
        .find(|s| s["id"] == "hosts")
        .unwrap();
    let mut t = default_layout().tiles.remove(0);
    t.scope = "local".into();
    let local = tile_view(&t, source);
    assert_eq!(list(&local, "rows").len(), 1);
    assert_eq!(local["rows"][0]["id"], "local");
    t.scope = "remote".into();
    assert_eq!(list(&tile_view(&t, source), "rows").len(), 3);
    t.scope = "item:retired-machine".into();
    assert!(list(&tile_view(&t, source), "rows").is_empty());
    assert_eq!(
        tile_view(&t, source)["scopeLabel"],
        "Resource no longer available"
    );
}

#[test]
fn approximate_ages_suppression_and_stale_clocks_survive_summary() {
    let payload = crate::dump_crons(crate::crons::Fixture::Alerting, true);
    let vm = view(&default_layout(), &[payload]);
    let s = list(&vm, "sources")
        .iter()
        .find(|s| s["id"] == "sentryCrons")
        .unwrap();
    assert_eq!(s["attentionCount"], 3);
    assert_eq!(list(s, "warnings").len(), 2);
    let approximate = list(s, "rows")
        .iter()
        .find(|r| r["label"] == "nightly-rollup")
        .unwrap();
    assert_eq!(approximate["value"], "≈ 0d 22h");
    assert_eq!(approximate["valueColor"], color::hex(color::AMBER));
    let suppressed = list(s, "rows")
        .iter()
        .find(|r| r["label"] == "legacy-sweeper")
        .unwrap();
    assert_eq!(suppressed["attention"], false);
    let tile = list(&vm, "tiles")
        .iter()
        .find(|t| t["source"] == "sentryCrons")
        .unwrap();
    assert_eq!(list(tile, "rows").len(), 3);
}

#[test]
fn setup_is_not_failure_and_failed_or_blind_reads_are_not_healthy() {
    for kind in [crate::crons::Fixture::Failed, crate::crons::Fixture::Blind] {
        let s = source_view(
            "sentryCrons",
            "Scheduled Jobs",
            &crate::dump_crons(kind, false),
        );
        assert!(!list(&s, "warnings").is_empty());
    }
    let s = source_view(
        "sentryCrons",
        "Scheduled Jobs",
        &crate::dump_crons(crate::crons::Fixture::Unconfigured, false),
    );
    assert!(list(&s, "warnings").is_empty());
    assert!(!string(&s, "message").is_empty());
    let p = json!({"hosts":[{"id":"pending","error":{"hostName":"new host","message":"waiting for first sample…"},"connection":{"state":"connecting","color":color::hex(color::AMBER)}}]});
    let row = &host_rows(&p)[0];
    assert_eq!(row["attention"], false);
    assert_eq!(row["value"], "Connecting");
    assert_eq!(list(row, "metrics").len(), 5);
    assert!(list(row, "metrics").iter().all(|m| m["value"].is_null()));
}

#[test]
fn unknown_and_approval_need_attention_but_running_does_not() {
    let p = crate::dump_github(false, false);
    let rows = source_rows("ghWorkflows", &p);
    let get = |name| rows.iter().find(|r| r["label"] == name).unwrap();
    assert_eq!(get("toolkit")["attention"], true);
    assert_eq!(get("flywheel")["attention"], true);
    assert_eq!(get("pipe-fitting")["attention"], false);
    let services = crate::services::view(&crate::services::fixture_statuses(), true);
    let rows = source_rows("services", &services);
    assert_eq!(
        rows.iter().find(|r| r["label"] == "Neon").unwrap()["attention"],
        true
    );
}

/// Every presentation paints `counts` on the row itself, so the three
/// backlog numbers ride there — verbatim from the detailed table's cells,
/// em dash included — and never in `metrics`, whose stat grid would put a
/// second line under five rows and push the overview off a laptop.
/// `details` is what is left, so Detailed does not print the three twice.
#[test]
fn repo_rows_carry_issues_ready_and_prs_on_the_row() {
    let p = crate::dump_github(false, false);
    let rows = source_rows("ghWorkflows", &p);
    let get = |name| rows.iter().find(|r| r["label"] == name).unwrap();
    let labels = |row: &Value, key: &str| -> Vec<String> {
        list(row, key)
            .iter()
            .map(|m| string(m, "label").to_owned())
            .collect()
    };
    let values = |row: &Value| -> Vec<String> {
        list(row, "counts")
            .iter()
            .map(|m| m["value"].as_str().unwrap_or("?").to_owned())
            .collect()
    };
    for row in &rows {
        assert_eq!(
            list(row, "counts")
                .iter()
                .map(|c| string(c, "header").to_owned())
                .collect::<Vec<_>>(),
            ["ISSUES", "READY", "PRS", "DEP"]
        );
        assert!(
            list(row, "metrics").is_empty(),
            "{}: a repo row stays one line",
            row["label"]
        );
        assert!(
            !labels(row, "details")
                .iter()
                .any(|l| ["ISSUES", "READY", "PRS", "DEP"].contains(&l.as_str())),
            "{}: details repeat a metric",
            row["label"]
        );
    }
    // pipe-fitting: 9 inclusive − 2 PRs, 3 Ready, 2 PRs.
    // …and 1 of those 2 PRs from Dependabot.
    assert_eq!(values(get("pipe-fitting")), ["7", "3", "2", "1"]);
    assert_eq!(
        labels(get("pipe-fitting"), "counts"),
        ["issues", "ready", "PRs", "dep"]
    );
    // A genuine zero is "0", not an em dash — and plural, like the dash.
    assert_eq!(values(get("widget")), ["4", "0", "0", "0"]);
    assert_eq!(
        labels(get("widget"), "counts"),
        ["issues", "ready", "PRs", "dep"]
    );
    // Exactly one is singular; `ready` and `dep` have no plural.
    assert_eq!(values(get("flywheel")), ["1", "0", "1", "0"]);
    assert_eq!(
        labels(get("flywheel"), "counts"),
        ["issue", "ready", "PR", "dep"]
    );
    // cogwheel's PAT could not read any side count; toolkit's runs failed.
    assert_eq!(values(get("cogwheel")), ["—", "—", "—", "—"]);
    assert_eq!(
        labels(get("cogwheel"), "counts"),
        ["issues", "ready", "PRs", "dep"]
    );
    assert_eq!(values(get("toolkit")), ["—", "—", "—", "—"]);
    // The detail line still names the longest run, found by column label
    // rather than a cell index that moves when a column joins.
    assert!(
        get("pipe-fitting")["detail"]
            .as_str()
            .unwrap()
            .contains("longest running: 1h35m"),
        "{}",
        get("pipe-fitting")["detail"]
    );
    // An unreadable repo says why it could not be read where the others
    // say how long a run has been going, and never prints the empty tail.
    let unreadable = string(get("toolkit"), "detail");
    assert_eq!(
        unreadable,
        format!(
            "acme/toolkit · {}",
            github::GitHubError::HttpStatus(403).user_message()
        )
    );
    assert!(!unreadable.contains("longest running"), "{unreadable}");
    // The waiting repo's row carries what Rust decided: the pulse, the run
    // page to open, and a tooltip prefixed (not replaced) by the ask. No
    // other row has any of them.
    let waiting = get("flywheel");
    assert_eq!(waiting["value"], "Waiting");
    assert_eq!(waiting["blinking"], true);
    assert_eq!(
        waiting["approvalUrl"],
        "https://github.com/acme/flywheel/actions/runs/3"
    );
    assert!(
        string(waiting, "detail").starts_with("Approval needed · acme/flywheel · longest running:"),
        "{}",
        waiting["detail"]
    );
    for row in rows.iter().filter(|r| r["id"] != "acme/flywheel") {
        assert_ne!(row["blinking"], true, "{row}");
        assert!(row["approvalUrl"].is_null(), "{row}");
        assert!(!string(row, "detail").contains("Approval needed"), "{row}");
    }
    assert_eq!(
        labels(get("widget"), "details"),
        ["REMOTE", "LOCAL", "WT", "JOBS", "LONGEST"]
    );
    // Who opened the PRs: a tooltip on the PRs count and a Detail field,
    // both verbatim from the Repos view; nothing over an unknown count.
    let prs = |name: &'static str| list(get(name), "counts")[2].clone();
    assert_eq!(prs("gadget")["title"], "5 open PRs · 3 from Dependabot");
    assert_eq!(prs("flywheel")["title"], "1 open PR · none from Dependabot");
    assert!(prs("cogwheel")["title"].is_null());
    // Dependabot's share is a count of its own, verbatim from the DEP
    // cell, worded for a screen reader by Rust; nothing over an unknown.
    let dep = |name: &'static str| list(get(name), "counts")[3].clone();
    assert_eq!(dep("gadget")["value"], "3");
    assert_eq!(dep("gadget")["title"], "3 from Dependabot");
    assert_eq!(dep("cogwheel")["value"], "—");
    assert!(dep("cogwheel")["title"].is_null());
    assert_eq!(dep("toolkit")["value"], "—");
}

/// The CSS slots are hand-copied numbers; this is what ties them to the
/// words. A word longer than its slot overflows into the separator on
/// every row alike, which the alignment test cannot see.
#[test]
fn every_strip_word_and_status_fits_the_slot_the_css_reserves() {
    for (column, one, many) in ROW_COUNTS {
        let (_, slot) = ROW_COUNT_SLOT_CH
            .iter()
            .find(|(c, _)| *c == column)
            .expect("every column has a slot");
        assert!(
            one.len() <= *slot && many.len() <= *slot,
            "{column}: {one}/{many} in {slot}ch"
        );
    }
    let p = crate::dump_github(false, false);
    for row in list(&p, "rows") {
        let status = string(row, "statusLabel");
        assert!(
            status.len() <= ROW_STATUS_SLOT_CH,
            "{status} in {ROW_STATUS_SLOT_CH}ch"
        );
    }
    assert!(
        list(&p, "rows")
            .iter()
            .any(|r| r["statusLabel"] == "Unreadable"),
        "the widest status is in the fixture, so the bound is exercised"
    );
}

/// The mixed row: READY alone refused beside counts that came back — the
/// shape a PAT without the Projects permission produces on every repo.
/// The dash is the cell's own, carried verbatim, and plural like a zero.
#[test]
fn a_refused_ready_beside_known_counts_keeps_the_cells_own_dash() {
    let mut p = crate::dump_github(false, false);
    let ready = list(&p, "columns")
        .iter()
        .position(|c| c["label"] == crate::github::COL_READY)
        .expect("READY column")
        - 1; // cells omit the REPO column
    for row in p["rows"].as_array_mut().expect("rows") {
        if row["name"] == "pipe-fitting" {
            row["cells"][ready]["text"] = json!("—");
        }
    }
    let rows = source_rows("ghWorkflows", &p);
    let row = rows.iter().find(|r| r["label"] == "pipe-fitting").unwrap();
    let strip: Vec<String> = list(row, "counts")
        .iter()
        .map(|c| format!("{} {}", c["value"].as_str().unwrap(), string(c, "label")))
        .collect();
    assert_eq!(strip, ["7 issues", "— ready", "2 PRs", "1 dep"]);
}

/// A plan is one AI Usage row under its own scope, carrying its meters, and
/// the plans lead the tile. Only red needs attention: amber is a pace, a
/// forecast. The token windows are not rows; `claude-today` stands for them.
#[test]
fn plans_are_usage_rows_with_meters_under_their_own_scope() {
    let red = color::hex(color::RED);
    let amber = color::hex(color::AMBER);
    let muted = color::hex(color::MUTED);
    let week = json!({"label": "Week", "value": "100%", "fraction": 1.0, "color": red,
        "pace": null, "note": "limit reached · resets in 1h 0m"});
    let payload = json!({
        "trailing": "Claude Code · 1.2M today",
        "claudeToday": "1.2M today",
        "claudeLogsOn": true,
        "windows": [{"label": "LAST 5H", "value": "820k"}, {"label": "LAST 7D", "value": "4.3M"}],
        "plans": [
            {"id": "claude-plan", "label": "Claude · Ultra", "value": "limit reached",
             "valueColor": red, "color": red,
             "detail": "Week is at 100% until its reset in 1h 0m.", "metrics": [week]},
            {"id": "codex-plan", "label": "Codex · Plus", "value": "out in ~1d 1h",
             "valueColor": amber, "color": amber, "detail": "…", "metrics": []}
        ],
        "apis": [
            {"id": "anthropic-api", "label": "Anthropic API spend (MTD)", "value": "$412.80",
             "valueColor": muted, "note": "counted 3h ago"},
            {"id": "openai-api", "label": "OpenAI API spend (MTD)", "value": "$1.50",
             "valueColor": muted, "note": null}
        ]
    });
    let source = source_view("aiUsage", "AI Usage", &payload);
    let rows = list(&source, "rows");
    let ids: Vec<&str> = rows.iter().map(|r| string(r, "id")).collect();
    assert_eq!(
        ids,
        [
            "claude-plan",
            "codex-plan",
            "anthropic-api",
            "openai-api",
            CLAUDE_TODAY_ID
        ]
    );
    assert_eq!(rows[0]["label"], "Claude · Ultra");
    assert_eq!(rows[0]["scopes"], json!(["plans", "anthropic"]));
    assert_eq!(rows[0]["attention"], true);
    assert_eq!(rows[0]["valueColor"], red);
    assert_eq!(
        rows[0]["detail"],
        "Week is at 100% until its reset in 1h 0m."
    );
    assert_eq!(rows[0]["metrics"], json!([week]));
    assert_eq!(rows[1]["scopes"], json!(["plans", "openai"]));
    assert_eq!(rows[1]["attention"], false, "amber is a forecast");
    assert_eq!(rows[1]["color"], amber);
    assert_eq!(rows[2]["label"], "Anthropic API spend (MTD)");
    assert_eq!(rows[2]["value"], "$412.80");
    assert_eq!(rows[2]["detail"], "counted 3h ago");
    assert_eq!(rows[2]["attention"], false);
    assert_eq!(rows[3]["label"], "OpenAI API spend (MTD)");
    assert_eq!(rows[3]["value"], "$1.50");
    assert_eq!(rows[4]["label"], crate::usage::fixture_name("claude-today"));
    // The bare figure: the row is labelled Claude Code, so the header's
    // own "Claude Code · " prefix would say it twice.
    assert_eq!(rows[4]["value"], "1.2M today");
    assert!(list(&source, "scopes")
        .iter()
        .any(|s| s["value"] == "plans"));
    assert_eq!(source["attentionCount"], 1);
}

/// With local usage off the tile has no Claude Code line: the operator's own
/// request. The row follows the switch, not the figure (#913).
#[test]
fn local_usage_off_is_no_claude_code_row() {
    let source = source_view(
        "aiUsage",
        "AI Usage",
        &json!({"trailing": "", "claudeToday": "", "claudeLogsOn": false, "plans": [], "apis": []}),
    );
    assert!(list(&source, "rows").is_empty());
    let state = crate::usage::UsageState::new();
    let payload = crate::usage::ai_usage_view(&state, crate::plan_usage::PlanInputs::OFF, &[], 1);
    let source = source_view("aiUsage", "AI Usage", &payload);
    assert!(list(&source, "rows")
        .iter()
        .all(|r| string(r, "id") != CLAUDE_TODAY_ID));
}

/// With local usage on, the Claude Code row is always painted (#913): `—` with
/// Rust's own reason while the logs are loading, missing or measured an empty
/// week, never `0 today`, and `<n> today` once there is data. The header's
/// `trailing` stays empty in every no-data state, the tile's warning still
/// names the row's label, and a saved `item:claude-today` scope still selects
/// the row.
#[test]
fn local_usage_on_always_paints_the_claude_code_row() {
    use crate::usage::{
        ai_usage_view, fixture_state, Fixture, UsageState, UsageSummary, EMPTY_MESSAGE,
        LOADING_MESSAGE, NO_DATA_MESSAGE,
    };
    let now = 1_700_000_000;
    let logs = crate::plan_usage::PlanInputs {
        claude_local_logs: true,
        ..crate::plan_usage::PlanInputs::OFF
    };
    let loading = UsageState::new();
    let missing = fixture_state(Fixture::MissingLogs, now, now);
    let mut empty = UsageState::new();
    empty.apply_claude(Some(UsageSummary::default()), now, None);
    for (state, reason, name) in [
        (&loading, LOADING_MESSAGE, "loading"),
        (&missing, NO_DATA_MESSAGE, "missing"),
        (&empty, EMPTY_MESSAGE, "empty"),
    ] {
        let payload = ai_usage_view(state, logs, &[], now);
        assert_eq!(payload["trailing"], "", "{name}: no header figure");
        let source = source_view("aiUsage", "AI Usage", &payload);
        let rows = list(&source, "rows");
        let claude: Vec<&Value> = rows
            .iter()
            .filter(|r| string(r, "id") == CLAUDE_TODAY_ID)
            .collect();
        assert_eq!(claude.len(), 1, "{name}: one Claude Code row");
        let r = claude[0];
        assert_eq!(r["label"], crate::usage::CLAUDE_CODE_LABEL, "{name}");
        assert_eq!(r["value"], "\u{2014}", "{name}: no fabricated figure");
        assert_eq!(r["detail"], reason, "{name}: Rust's reason");
        assert_eq!(r["reason"], reason, "{name}: the painted reason");
        assert_eq!(r["attention"], false, "{name}");
        assert_eq!(r["scopes"], json!(["claude", "anthropic"]), "{name}");
        // The warning names the block a reader can now see.
        let warns = list(&source, "warnings");
        if name == "missing" {
            assert!(!warns.is_empty(), "{name}: the missing logs warn");
            assert!(
                string(&warns[0], "text").contains(crate::usage::CLAUDE_CODE_LABEL),
                "{name}: the warning names the row's label"
            );
        } else {
            // Loading and a measured empty week are not failures: no warning.
            assert!(warns.is_empty(), "{name}: no warning line");
        }
        // A scope saved on a tile before this change still selects it.
        let t = DashboardTile::new("t", "aiUsage", "AI Usage", "item:claude-today");
        let view = tile_view(&t, &source);
        let ids: Vec<&str> = list(&view, "rows")
            .iter()
            .map(|r| string(r, "id"))
            .collect();
        assert_eq!(ids, [CLAUDE_TODAY_ID], "{name}: item scope");
    }
    // With data, the figure replaces the dash and the reason.
    let measured = fixture_state(Fixture::Measured, now, now);
    let payload = ai_usage_view(&measured, logs, &[], now);
    let source = source_view("aiUsage", "AI Usage", &payload);
    let r = list(&source, "rows")
        .iter()
        .find(|r| string(r, "id") == CLAUDE_TODAY_ID)
        .unwrap();
    assert_eq!(r["value"], "1.2M today");
    assert_eq!(r["detail"], "");
    assert!(r.get("reason").is_none(), "a figure has no reason");
}

/// #925: a `—` row's `reason` is copied from Rust's producers into the
/// dashboard row, and a row without one gets none.
#[test]
fn a_reason_is_copied_onto_the_overview_row() {
    let payload = json!({
        "plans": [
            {"id": "a", "label": "A", "value": "\u{2014}", "detail": "No limit was reported.", "reason": "No limit was reported.", "metrics": []},
            {"id": "b", "label": "B", "value": "ok", "detail": "fine", "metrics": []}
        ],
    });
    let source = source_view("aiUsage", "AI Usage", &payload);
    let rows = list(&source, "rows");
    assert_eq!(rows[0]["reason"], "No limit was reported.");
    assert!(rows[1].get("reason").is_none());
    // Claude Code's `—` with no rollups text has no reason to paint.
    let silent = json!({"plans": [], "claudeLogsOn": true, "claudeToday": "", "rollupsMessage": {"text": ""}});
    let source = source_view("aiUsage", "AI Usage", &silent);
    let claude = list(&source, "rows")
        .iter()
        .find(|r| string(r, "id") == CLAUDE_TODAY_ID)
        .unwrap()
        .clone();
    assert!(claude.get("reason").is_none());
    let billing = json!({"alerts": [
        {"id": "spike-unknown", "label": "SPIKE CHECK", "value": "\u{2014}", "detail": "d", "reason": "d", "color": "#888888"},
        {"id": "spike:r:d", "label": "SPIKE", "value": "9x", "detail": "d", "color": "#e05a4f"}
    ]});
    let source = source_view("actionsBilling", "Actions billing", &billing);
    let rows = list(&source, "rows");
    let by = |id: &str| rows.iter().find(|r| string(r, "id") == id).unwrap();
    assert_eq!(by("spike-unknown")["reason"], "d");
    assert!(by("spike:r:d").get("reason").is_none());
}

/// Both vendors' spend is a row each, an offered item, so a tile can be
/// narrowed to either alone.
#[test]
fn each_vendors_spend_is_its_own_row_and_offered_item() {
    let payload = json!({
        "plans": [{"id": "codex-plan", "label": "Codex · Plus", "value": "ok", "metrics": []}],
        "apis": [
            {"id": "anthropic-api", "label": "Anthropic API spend (MTD)", "value": "$9.00"},
            {"id": "openai-api", "label": "OpenAI API spend (MTD)", "value": "$1.50"}
        ],
    });
    let source = source_view("aiUsage", "AI Usage", &payload);
    let rows = list(&source, "rows");
    let ids: Vec<&str> = rows.iter().map(|r| string(r, "id")).collect();
    assert_eq!(ids, ["codex-plan", "anthropic-api", "openai-api"]);
    for id in ["item:openai-api", "item:anthropic-api"] {
        assert!(
            list(&source, "scopes").iter().any(|s| s["value"] == id),
            "{id}"
        );
    }
}

/// An AI Usage card's warnings: the `⚠` entry is the source's whatever the
/// scope (every configured source's warning, source-wide tint), and the
/// clock entry follows the scope, naming only the rows the tile keeps and
/// matching its Full view's `freshness`. `all` keeps the source's array.
#[test]
fn an_ai_usage_card_carries_every_warning_but_only_its_own_clock() {
    use crate::usage::{fixture_state, Fixture};
    let now = 1_700_000_000;
    let mut state = fixture_state(Fixture::Measured, now - 3_600, now - 7 * 3_600);
    state
        .anthropic_api_mut()
        .failed("Anthropic key rejected".into());
    state.openai_api_mut().failed("OpenAI key rejected".into());
    let payload = crate::usage::ai_usage_view(&state, crate::usage::FIXTURE_PLANS, &[], now);
    let source = source_view("aiUsage", "AI Usage", &payload);
    let want = source["warnings"].clone();
    let warns = list(&source, "warnings");
    assert_eq!(warns.len(), 2, "a warning line and a clock line");
    assert!(string(&warns[0], "text").contains(&crate::usage::fixture_name("anthropic-api")));
    assert!(string(&warns[0], "text").contains(&crate::usage::fixture_name("claude-today")));
    let all_ids = ["claude-plan", "codex-plan", "anthropic-api", "openai-api"];
    for id in all_ids {
        assert!(
            string(&warns[1], "text").contains(&crate::usage::fixture_name(id)),
            "the source clock names {id}"
        );
    }
    let all = tile_view(
        &DashboardTile::new("t", "aiUsage", "AI Usage", "all"),
        &source,
    );
    assert_eq!(all["warnings"], want);
    // (scope, the rows whose clock it may name)
    let cases: [(&str, &[&str]); 10] = [
        ("openai", &["codex-plan", "openai-api"]),
        ("item:codex-plan", &["codex-plan"]),
        ("anthropic", &["claude-plan", "anthropic-api"]),
        ("plans", &["claude-plan", "codex-plan"]),
        ("item:openai-api", &["openai-api"]),
        ("claude", &[]),
        ("item:claude-plan", &["claude-plan"]),
        ("item:anthropic-api", &["anthropic-api"]),
        ("item:claude-today", &[]),
        ("item:gone", &[]),
    ];
    for (scope, clocks) in cases {
        let t = DashboardTile::new("t", "aiUsage", "AI Usage", scope);
        let view = tile_view(&t, &source);
        let got = list(&view, "warnings");
        // The `⚠` entry: the source's, text and tint.
        assert_eq!(got[0], warns[0], "{scope} warning entry");
        // The clock entry is the Full view's `freshness`.
        let full = crate::tile_scope::scope_payload(&t, payload.clone());
        match full["freshness"]["text"].as_str() {
            Some(text) => {
                assert_eq!(got.len(), 2, "{scope}");
                assert_eq!(string(&got[1], "text"), text, "{scope} clock");
                assert_eq!(got[1]["color"], full["freshness"]["color"], "{scope} tint");
                for id in clocks {
                    assert!(
                        text.contains(&crate::usage::fixture_name(id)),
                        "{scope} clock names {id}"
                    );
                }
                for id in all_ids.iter().filter(|id| !clocks.contains(id)) {
                    assert!(
                        !text.contains(&crate::usage::fixture_name(id)),
                        "{scope} clock must not name {id}"
                    );
                }
            }
            None => {
                assert!(clocks.is_empty(), "{scope} has no clock");
                assert_eq!(got.len(), 1, "{scope}");
            }
        }
    }
}

/// A key the credential store would not read warns on every tile's card, in
/// the source-wide tint, and its reason is not also the tile's empty text.
/// It has a footer now, so it lights the amber Needs Attention chip and
/// nothing red, as any `⚠` line does.
#[test]
fn an_unreadable_key_warns_on_every_overview_card_once() {
    use crate::plan_usage::PlanInputs;
    use crate::usage::UsageState;
    let now = 1_700_000_000;
    let mut state = UsageState::new();
    state
        .anthropic_api_mut()
        .unreadable("keychain locked".into());
    state.openai_api_mut().unconfigure();
    for inputs in [
        PlanInputs::OFF,
        PlanInputs {
            claude: true,
            ..PlanInputs::OFF
        },
    ] {
        let payload = crate::usage::ai_usage_view(&state, inputs, &[], now);
        let source = source_view("aiUsage", "AI Usage", &payload);
        assert!(list(&source, "warnings").iter().any(|w| {
            string(w, "text").contains("\u{26a0} Anthropic API spend: keychain locked")
        }));
        for scope in ["all", "anthropic", "openai", "item:codex-plan"] {
            let t = DashboardTile::new("t", "aiUsage", "AI Usage", scope);
            let view = tile_view(&t, &source);
            assert_eq!(view["warnings"], source["warnings"], "{scope}");
            let said = list(&view, "warnings")
                .iter()
                .map(|w| string(w, "text").matches("keychain locked").count())
                .sum::<usize>()
                + string(&view, "empty").matches("keychain locked").count();
            assert_eq!(said, 1, "{scope}: the reason is said {said} times");
        }
        // The Needs Attention chip: amber, never red.
        let mut layout = default_layout();
        layout.tiles = vec![DashboardTile::new("t", "aiUsage", "AI Usage", "all")];
        let overview = view(&layout, &[payload]);
        let chip = list(&overview, "attention")
            .iter()
            .find(|c| c["source"] == "aiUsage")
            .cloned()
            .expect("an unreadable key lights a chip");
        assert_eq!(chip["color"], color::hex(color::AMBER));
        assert_eq!(chip["label"], "AI Usage \u{b7} check readings");
    }
}

/// A plan's `source` sentence (Claude Code's status line, while Anthropic
/// refuses the plan read) is carried onto its overview row, verbatim, so the
/// tile and Detail say where the figures are from (#808); a plan with none
/// gets a row without the key.
#[test]
fn a_plan_row_carries_the_status_line_source_note_only_when_the_plan_has_one() {
    let rows_of = |kind: crate::usage::Fixture| {
        let payload = crate::dump_ai_usage(kind, false);
        let source = source_view("aiUsage", "AI Usage", &payload);
        (payload, list(&source, "rows").to_vec())
    };

    let (payload, rows) = rows_of(crate::usage::Fixture::StatusLine);
    let plan = list(&payload, "plans")
        .iter()
        .find(|p| string(p, "id") == "claude-plan")
        .expect("the Claude plan");
    let note = string(plan, "source");
    assert!(
        note.starts_with("Figures from Claude Code's status line, written "),
        "the plan carries Rust's sentence: {note}"
    );
    let row = rows
        .iter()
        .find(|r| string(r, "id") == "claude-plan")
        .expect("the Claude row");
    assert_eq!(row["source"], plan["source"], "carried verbatim");

    let (_, rows) = rows_of(crate::usage::Fixture::Measured);
    let plans: Vec<_> = rows
        .iter()
        .filter(|r| {
            r["scopes"]
                .as_array()
                .is_some_and(|s| s.contains(&json!("plans")))
        })
        .collect();
    assert!(!plans.is_empty());
    for row in plans {
        assert!(
            row.get("source").is_none(),
            "{} has no source note, so its row has no key",
            string(row, "id")
        );
    }
}

/// The Copilot plan row is a plan row: used up, its meter is red and the row
/// asks for attention through `plan_rows`, with no Copilot attention code. An
/// unlimited seat is not red. It answers to `plans` and `copilot`, and
/// `item:copilot-plan` picks it alone.
#[test]
fn a_copilot_plan_at_its_limit_is_a_red_attention_row_and_unlimited_is_not() {
    use crate::plan_usage::PlanInputs;
    use crate::usage::UsageState;
    let now = 1_700_000_000;
    let credits = |c: f64| copilotusage::Credits::from_f64(c).expect("credits");
    let state_with = |used: f64, allowance: copilotusage::Allowance| {
        let mut state = UsageState::new();
        state.anthropic_api_mut().unconfigure();
        state.openai_api_mut().unconfigure();
        state.copilot_personal_mut().unconfigure();
        state.copilot_plan_mut().login = "example-user".into();
        state.copilot_plan_mut().read.succeeded(
            copilotusage::Seat {
                plan: Some("business".into()),
                used: credits(used),
                allowance,
                resets_at: Some(i64::try_from(now).unwrap() + 86_400),
                reset_unreadable: false,
            },
            now,
            None,
        );
        let payload = crate::usage::ai_usage_view(
            &state,
            PlanInputs {
                copilot_personal: crate::usage::CopilotPersonalReads::BOTH,
                ..PlanInputs::OFF
            },
            &[],
            now,
        );
        source_view("aiUsage", "AI Usage", &payload)
    };
    let plan_row = |source: &Value| {
        list(source, "rows")
            .iter()
            .find(|r| string(r, "id") == "copilot-plan")
            .cloned()
            .expect("the plan row")
    };

    let capped = copilotusage::Allowance::Capped(credits(3_900.0));
    let full = state_with(3_900.0, capped);
    let row = plan_row(&full);
    assert_eq!(row["attention"], true);
    assert_eq!(row["scopes"], json!(["plans", "copilot"]));
    assert_eq!(row["label"], "Copilot \u{b7} Business");
    assert_eq!(full["attentionCount"], 1);
    assert_eq!(full["attentionColor"], color::hex(color::RED));
    let ids_in = |scope: &str| -> Vec<String> {
        let t = DashboardTile::new("t", "aiUsage", "AI Usage", scope);
        let view = tile_view(&t, &full);
        list(&view, "rows")
            .iter()
            .map(|r| string(r, "id").to_owned())
            .collect()
    };
    assert_eq!(ids_in("item:copilot-plan"), ["copilot-plan"]);
    for scope in ["plans", "copilot"] {
        assert!(
            ids_in(scope).contains(&"copilot-plan".to_owned()),
            "{scope}"
        );
    }
    assert!(!ids_in("anthropic").contains(&"copilot-plan".to_owned()));

    // Under the red edge it is a plan like any other: no attention.
    let some = state_with(1_000.0, capped);
    assert_eq!(plan_row(&some)["attention"], false);

    let unlimited = state_with(5_000.0, copilotusage::Allowance::Unlimited);
    let row = plan_row(&unlimited);
    assert_eq!(row["attention"], false);
    assert_eq!(row["value"], "$50.00 spent");
}

/// The Copilot billing halves never ask for attention, so they cannot raise
/// the red chip; a Copilot `⚠` line shows on every AI Usage card whatever its
/// scope, named by `section_name`, and lights the amber chip like any
/// warning.
#[test]
fn a_copilot_warning_shows_on_every_ai_card_and_lights_only_the_amber_chip() {
    use crate::plan_usage::PlanInputs;
    use crate::usage::UsageState;
    let now = 1_700_000_000;
    let mut state = UsageState::new();
    state.anthropic_api_mut().unconfigure();
    state.openai_api_mut().unconfigure();
    state.copilot_personal_mut().login = "example-user".into();
    state
        .copilot_personal_mut()
        .read
        .failed("GitHub rejected the credential".into());
    let payload = crate::usage::ai_usage_view(
        &state,
        PlanInputs {
            copilot_personal: crate::usage::CopilotPersonalReads::BOTH,
            ..PlanInputs::OFF
        },
        &[],
        now,
    );
    let source = source_view("aiUsage", "AI Usage", &payload);

    let copilot: Vec<&Value> = list(&source, "rows")
        .iter()
        .filter(|r| string(r, "id").starts_with("copilot-"))
        .collect();
    assert_eq!(copilot.len(), 1, "the half that is set up is the one card");
    assert_eq!(string(copilot[0], "id"), "copilot-plan");
    assert_eq!(copilot[0]["attention"], false);
    assert_eq!(copilot[0]["scopes"], json!(["plans", "copilot"]));
    assert_eq!(
        copilot[0]["halves"][0]["id"], "copilot-personal",
        "the half rides the card"
    );

    assert!(list(&source, "warnings").iter().any(|w| string(w, "text")
        .contains("\u{26a0} Additional usage \u{b7} billed to example-user: GitHub rejected")));
    for scope in ["all", "anthropic", "openai", "item:codex-plan", "copilot"] {
        let t = DashboardTile::new("t", "aiUsage", "AI Usage", scope);
        let view = tile_view(&t, &source);
        assert_eq!(view["warnings"], source["warnings"], "{scope}");
    }

    let mut layout = default_layout();
    layout.tiles = vec![DashboardTile::new("t", "aiUsage", "AI Usage", "anthropic")];
    let overview = view(&layout, &[payload]);
    let chip = list(&overview, "attention")
        .iter()
        .find(|c| c["source"] == "aiUsage")
        .cloned()
        .expect("a Copilot warning lights a chip");
    assert_eq!(chip["color"], color::hex(color::AMBER));
    assert_eq!(chip["label"], "AI Usage \u{b7} check readings");
}

/// The overview tile's empty text is its Full view's message, narrowed to the
/// tile's own vendor: never another vendor's sentence and never another
/// vendor's wait. A key's failure is its warning, not the empty text.
#[test]
fn an_ai_usage_tiles_empty_text_is_its_own_vendors() {
    use crate::usage::UsageState;
    let now = 1_700_000_000;
    let empty = |state: &UsageState, scope: &str| -> String {
        let payload =
            crate::usage::ai_usage_view(state, crate::plan_usage::PlanInputs::OFF, &[], now);
        let source = source_view("aiUsage", "AI Usage", &payload);
        let t = DashboardTile::new("t", "aiUsage", "AI Usage", scope);
        string(&tile_view(&t, &source), "empty").to_owned()
    };
    let openai_off = crate::settings::not_set_up_message(crate::settings::OPENAI_TITLE);
    let anthropic_off = crate::settings::not_set_up_message(crate::settings::ANTHROPIC_TITLE);

    // Anthropic's key unreadable, OpenAI's absent.
    let mut state = UsageState::new();
    state
        .anthropic_api_mut()
        .unreadable("keychain locked".into());
    state.openai_api_mut().unconfigure();
    for scope in ["openai", "item:openai-api", "item:codex-plan"] {
        assert_eq!(empty(&state, scope), openai_off, "{scope}");
    }
    assert!(!empty(&state, "anthropic").contains("keychain locked"));

    // Anthropic's key unread, OpenAI's absent: OpenAI's tile is not waiting.
    let mut state = UsageState::new();
    state.openai_api_mut().unconfigure();
    let text = empty(&state, "openai");
    assert_ne!(text, "Waiting for the first reading\u{2026}");
    assert_eq!(text, openai_off);
    assert_eq!(
        empty(&state, "anthropic"),
        "Waiting for the first reading\u{2026}"
    );

    // Mirror.
    let mut state = UsageState::new();
    state.anthropic_api_mut().unconfigure();
    state.openai_api_mut().unreadable("keychain locked".into());
    assert_eq!(empty(&state, "claude"), anthropic_off);
    assert!(!empty(&state, "openai").contains("keychain locked"));
    // The whole tile keeps its own sentence.
    let mut state = UsageState::new();
    state.anthropic_api_mut().unconfigure();
    state.openai_api_mut().unconfigure();
    state.copilot_personal_unconfigure();
    assert_eq!(empty(&state, "all"), crate::settings::none_added_message());
}

/// An overview tile's empty text depends on its own vendor only: another
/// vendor's rows neither pick its loading text nor its action. And the same
/// holds for every narrowing scope, not only the vendor ones.
#[test]
fn an_ai_usage_tiles_empty_text_ignores_the_other_vendors_rows() {
    use crate::plan_usage::PlanInputs;
    use crate::usage::UsageState;
    let now = 1_700_000_000;
    let empty = |state: &UsageState, inputs: PlanInputs, scope: &str| -> (String, Value) {
        let payload = crate::usage::ai_usage_view(state, inputs, &[], now);
        let source = source_view("aiUsage", "AI Usage", &payload);
        let t = DashboardTile::new("t", "aiUsage", "AI Usage", scope);
        let view = tile_view(&t, &source);
        (
            string(&view, "empty").to_owned(),
            view["emptyAction"].clone(),
        )
    };
    let waiting = "Waiting for the first reading\u{2026}";
    // OpenAI's key unread and Codex off. Claude's plan on or off must not
    // change what OpenAI's tile says.
    let mut state = UsageState::new();
    state.anthropic_api_mut().unconfigure();
    let claude_on = PlanInputs {
        claude: true,
        ..PlanInputs::OFF
    };
    let off = empty(&state, PlanInputs::OFF, "openai");
    let on = empty(&state, claude_on, "openai");
    assert_eq!(off, on, "Claude's plan changes OpenAI's tile");
    assert_eq!(on.0, waiting);
    assert_eq!(empty(&state, claude_on, "item:openai-api").0, waiting);
    // Mirror: Anthropic's key unread, Codex on.
    let mut state = UsageState::new();
    state.openai_api_mut().unconfigure();
    let codex_on = PlanInputs {
        codex: true,
        ..PlanInputs::OFF
    };
    assert_eq!(empty(&state, codex_on, "anthropic").0, waiting);
    assert_eq!(empty(&state, PlanInputs::OFF, "anthropic").0, waiting);
}

/// Every narrowing scope's empty text is its own message: the plans, one
/// row of either vendor, and the Claude Code row.
#[test]
fn every_narrowing_ai_scope_says_its_own_vendors_sentence_on_the_overview() {
    use crate::plan_usage::PlanInputs;
    use crate::usage::UsageState;
    let now = 1_700_000_000;
    let empty = |state: &UsageState, inputs: PlanInputs, scope: &str| -> String {
        let payload = crate::usage::ai_usage_view(state, inputs, &[], now);
        let source = source_view("aiUsage", "AI Usage", &payload);
        let t = DashboardTile::new("t", "aiUsage", "AI Usage", scope);
        string(&tile_view(&t, &source), "empty").to_owned()
    };
    let off = |v: &str| crate::settings::not_set_up_message(v);
    let (a, o) = (
        off(crate::settings::ANTHROPIC_TITLE),
        off(crate::settings::OPENAI_TITLE),
    );
    let mut state = UsageState::new();
    state.anthropic_api_mut().unconfigure();
    state.openai_api_mut().unconfigure();
    let none = PlanInputs::OFF;
    // Personal's two parts ticked, as a store from before they were split
    // reads: their token is what the Copilot tiles wait on.
    let personal = PlanInputs {
        copilot_personal: crate::usage::CopilotPersonalReads::BOTH,
        ..none
    };
    // `plans` is every plan limit, Copilot's included, so it waits on
    // Copilot's token as well until a pass has read it.
    assert_eq!(
        empty(&state, personal, "plans"),
        "Waiting for the first reading\u{2026}"
    );
    // Until Copilot's token has been read, only Copilot's tiles wait: no
    // other vendor's row does.
    let waiting = "Waiting for the first reading\u{2026}";
    assert_eq!(empty(&state, personal, "copilot"), waiting);
    assert_eq!(empty(&state, personal, "item:copilot-plan"), waiting);
    // The seat row is in the `copilot` scope and could hold it alone, so the
    // billing source is asserted on its own: it waits on the same token.
    assert_eq!(empty(&state, personal, "item:copilot-personal"), waiting);
    assert_eq!(empty(&state, personal, "item:claude-plan"), a);
    // A personal part that is off waits on nothing: the token it would
    // read is not its to wait for, and its flag already says it is not set
    // up, as the organization half's does.
    let c = off(crate::settings::COPILOT_TITLE);
    let g = off(crate::settings::ANTIGRAVITY_TITLE);
    for scope in ["item:copilot-plan", "item:copilot-personal"] {
        assert_eq!(empty(&state, none, scope), c, "{scope}");
    }
    state.copilot_personal_unconfigure();
    assert_eq!(empty(&state, none, "plans"), format!("{a} {o} {c} {g}"));
    assert_eq!(empty(&state, none, "antigravity"), g);
    assert_eq!(empty(&state, none, "item:antigravity-plan"), g);
    assert_eq!(empty(&state, none, "item:claude-plan"), a);
    assert_eq!(empty(&state, none, "item:anthropic-api"), a);
    assert_eq!(empty(&state, none, "item:claude-today"), a);
    assert_eq!(empty(&state, none, "item:codex-plan"), o);
    // With the other vendor on, still only its own.
    let codex_on = PlanInputs {
        codex: true,
        ..none
    };
    assert_eq!(empty(&state, codex_on, "item:claude-plan"), a);
    assert_eq!(empty(&state, codex_on, "item:claude-today"), a);
    let claude_on = PlanInputs {
        claude: true,
        ..none
    };
    assert_eq!(empty(&state, claude_on, "item:codex-plan"), o);
    assert_eq!(empty(&state, claude_on, "item:openai-api"), o);
    // Copilot's own sentence, once its token has been read and is absent.
    // (Until then the tiles that ride that token wait, which the assertions
    // before the unconfigure show; the organization row goes by its flag, so
    // with the flag off it never waits.)
    assert_eq!(empty(&state, none, "item:copilot-plan"), c);
    assert_eq!(empty(&state, none, "copilot"), c);
    assert_eq!(empty(&state, none, "item:copilot-personal"), c);
    assert_eq!(empty(&state, none, "item:copilot-org"), c);
}

/// The plan rows are the first rows of the body, and the `plans` scope
/// speaks for them and for the two billing sources the Copilot card, one of
/// the plans, carries.
#[test]
fn plan_row_ids_lead_the_ai_rows() {
    assert_eq!(AI_ROW_IDS[..PLAN_ROW_IDS.len()], PLAN_ROW_IDS);
    let mut want = PLAN_ROW_IDS.to_vec();
    want.extend([
        crate::usage::COPILOT_ORG_ID,
        crate::usage::COPILOT_PERSONAL_ID,
    ]);
    assert_eq!(ai_scope_rows("plans"), want);
}

/// Every AI row carries its vendor's scope, and the fixed scopes the picker
/// offers are exactly the ones a row can answer to.
#[test]
fn every_ai_row_carries_its_vendor_scope() {
    let payload = json!({
        "claudeToday": "1k today",
        "claudeLogsOn": true,
        "plans": [
            {"id": "claude-plan", "label": "Claude", "value": "ok", "metrics": []},
            {"id": "codex-plan", "label": "Codex", "value": "ok", "metrics": []},
            {"id": "copilot-plan", "label": "Copilot", "value": "ok", "metrics": [],
              "halves": [
                {"id": "copilot-org", "label": "Additional usage", "value": "$1"},
                {"id": "copilot-personal", "label": "Additional usage", "value": "$1"}
             ]}
        ],
        "apis": [
            {"id": "anthropic-api", "label": "A", "value": "$1"},
            {"id": "openai-api", "label": "O", "value": "$1"}
        ],
    });
    let source = source_view("aiUsage", "AI Usage", &payload);
    let scopes: Vec<(String, Vec<String>)> = list(&source, "rows")
        .iter()
        .map(|r| {
            (
                string(r, "id").to_owned(),
                list(r, "scopes")
                    .iter()
                    .map(|s| s.as_str().unwrap().to_owned())
                    .collect(),
            )
        })
        .collect();
    let want = [
        ("claude-plan", &["plans", "anthropic"][..]),
        ("codex-plan", &["plans", "openai"]),
        // A plan row, so `plans`; Copilot's vendor scope, so `copilot` too.
        ("copilot-plan", &["plans", "copilot"]),
        ("anthropic-api", &["anthropic"]),
        ("openai-api", &["openai"]),
        ("claude-today", &["claude", "anthropic"]),
    ];
    assert_eq!(scopes.len(), want.len());
    for ((id, got), (want_id, want_scopes)) in scopes.iter().zip(want) {
        assert_eq!(id, want_id);
        assert_eq!(got, want_scopes, "{id}");
        // The vendor scope is the one `vendor_of` names.
        assert_eq!(vendor_of(id), got.last().map(String::as_str), "{id}");
    }
    // Each scope a row carries is one the picker offers, so a saved scope
    // always passes `validate`.
    let fixed: Vec<&str> = fixed_scopes("aiUsage").iter().map(|(v, _)| *v).collect();
    for (_, got) in &scopes {
        for scope in got {
            assert!(fixed.contains(&scope.as_str()), "{scope}");
        }
    }
    assert_eq!(vendor_of("neon:Compute"), None);
    // The billing halves are not rows: they ride the card.
    let card = list(&source, "rows")
        .iter()
        .find(|r| r["id"] == "copilot-plan")
        .expect("the card");
    assert_eq!(card["halves"].as_array().unwrap().len(), 2);
    for half in ["copilot-org", "copilot-personal"] {
        assert!(!scopes.iter().any(|(id, _)| id == half), "{half}");
        assert_eq!(vendor_of(half), Some("copilot"));
    }
    assert!(!in_scope(card, "item:codex-plan"));
}

/// `item:copilot-plan`, the one Copilot card's row (a saved
/// `item:copilot-org` or `item:copilot-personal` is rewritten to it when the
/// store is read), is labelled by the card and speaks for all three Copilot
/// sources.
#[test]
fn the_copilot_card_scope_shows_the_card_under_its_label() {
    use crate::plan_usage::PlanInputs;
    use crate::usage::UsageState;
    let now = 1_700_000_000;
    let mut state = UsageState::new();
    state.anthropic_api_mut().unconfigure();
    state.openai_api_mut().unconfigure();
    state.copilot_personal_mut().login = "example-user".into();
    state.copilot_personal_mut().read.succeeded(
        crate::usage::CopilotUsage {
            credits: copilotusage::Usage {
                used: Some(10.0),
                included: None,
                billed_usd: Some(1.5),
                products: vec![],
            },
            premium: None,
        },
        now,
        None,
    );
    let payload = crate::usage::ai_usage_view(
        &state,
        PlanInputs {
            copilot_personal: crate::usage::CopilotPersonalReads::BOTH,
            ..PlanInputs::OFF
        },
        &[],
        now,
    );
    let source = source_view("aiUsage", "AI Usage", &payload);
    let scope = "item:copilot-plan";
    let t = DashboardTile::new("t", "aiUsage", "AI Usage", scope);
    let tile = tile_view(&t, &source);
    assert_eq!(string(&tile, "scopeLabel"), "Copilot");
    let rows = list(&tile, "rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["halves"][0]["label"], "Additional usage");
    assert_eq!(rows[0]["halves"][0]["value"], "$1.50");
    assert_eq!(tile["footer"], "1 shown \u{b7} 0 need attention");
    assert_eq!(
        ai_scope_rows(scope),
        ["copilot-plan", "copilot-org", "copilot-personal"]
    );
    // Only the seat's red meter asks for attention, never a half.
    let all = DashboardTile::new("t", "aiUsage", "AI Usage", "all");
    assert_eq!(
        string(&tile_view(&all, &source), "footer"),
        "1 shown \u{b7} 0 need attention"
    );
}

/// A tile's hint is the catalog's one-line description of the source.
#[test]
fn the_ai_tile_says_it_also_carries_api_spend() {
    let source = source_view("aiUsage", "AI Usage", &json!({}));
    assert!(string(&source, "hint").contains("API spend"));
}

/// The Actions billing budget row flags exactly as Azure's does: a bar that
/// is red or amber raises the tile and feeds the Needs Attention chips, a
/// green bar, no budget and a healthy tile flag nothing. The report's lag
/// (`dataThrough`) is not a warning in any of them.
#[test]
fn the_actions_billing_budget_row_flags_amber_and_red_and_nothing_else() {
    let bar = |color: u32| {
        json!({"budget":{"label":"BUDGET","value":"$1.00 / $2.00",
            "bar":{"color":color::hex(color)}},
            "dataThrough":{"text":"usage through Nov 14 19:00 UTC","color":color::hex(color::MUTED)},
            "footer":null,"freshness":null})
    };
    for (shade, flagged) in [(color::GREEN, 0), (color::AMBER, 1), (color::RED, 1)] {
        let source = source_view("actionsBilling", "Actions billing", &bar(shade));
        assert_eq!(source["attentionCount"], flagged, "{shade:#x}");
        assert!(list(&source, "warnings").is_empty(), "{shade:#x}");
    }
    let red = source_view("actionsBilling", "Actions billing", &bar(color::RED));
    assert_eq!(red["attentionColor"], color::hex(color::RED));
    let amber = source_view("actionsBilling", "Actions billing", &bar(color::AMBER));
    assert_eq!(amber["attentionColor"], color::hex(color::AMBER));

    // Spend over a zero budget: the panel's own payload carries the full red
    // bar, so the row is flagged red through the same path.
    let zero = crate::actions_billing::Fixture::ZeroBudgetOver;
    let over = crate::dump_actions_billing(zero, false);
    let source = source_view("actionsBilling", "Actions billing", &over);
    assert_eq!(source["attentionCount"], 1);
    assert_eq!(source["attentionColor"], color::hex(color::RED));
    assert!(list(&source, "warnings").is_empty());
    let none = json!({"budget": null,
        "budgetNote":{"text":"no Actions budget set","color":color::hex(color::MUTED)},
        "headline":{"value":"$4.00","caption":"c","valueColor":color::hex(color::GREEN)}});
    let source = source_view("actionsBilling", "Actions billing", &none);
    assert_eq!(source["attentionCount"], 0);
    let ids: Vec<&str> = list(&source, "rows")
        .iter()
        .map(|r| string(r, "id"))
        .collect();
    assert_eq!(ids, ["mtd", "budget"]);
}

/// The Billing alerts rules (#770): a tripped rule is a red row that raises
/// the tile and the Needs Attention chips; a rule that could not be judged
/// is a muted row that flags nothing; no rows, nothing flagged.
#[test]
fn a_tripped_billing_alert_rule_is_a_red_attention_row() {
    for (fixture, want) in [
        (crate::actions_billing::Fixture::Spike, 1),
        (crate::actions_billing::Fixture::MacosOnSelfHosted, 2),
        (crate::actions_billing::Fixture::Measured, 0),
    ] {
        let payload = crate::dump_actions_billing(fixture, false);
        let source = source_view("actionsBilling", "Actions billing", &payload);
        let flagged: Vec<&Value> = list(&source, "rows")
            .iter()
            .filter(|r| {
                string(r, "id").starts_with("spike:") || string(r, "id").starts_with("macos:")
            })
            .collect();
        assert_eq!(flagged.len(), want, "{fixture:?}");
        assert!(
            flagged.iter().all(|r| r["attention"] == true),
            "{fixture:?}"
        );
        assert!(list(&source, "warnings").is_empty(), "{fixture:?}");
        if want > 0 {
            assert_eq!(source["attentionCount"], want, "{fixture:?}");
            assert_eq!(source["attentionColor"], color::hex(color::RED));
        }
    }
    // The editor rides on the source, for every tile of it.
    let payload = crate::dump_actions_billing(crate::actions_billing::Fixture::Measured, false);
    let source = source_view("actionsBilling", "Actions billing", &payload);
    assert_eq!(source["billingAlerts"]["heading"], "Billing alerts");
}

/// The daily trend (#771) is the Full view's alone: the overview tile and
/// its Detail are built from the source's rows, and no row carries it.
#[test]
fn the_daily_trend_is_in_no_overview_row() {
    for fixture in [
        crate::actions_billing::Fixture::Measured,
        crate::actions_billing::Fixture::FirstDay,
    ] {
        let payload = crate::dump_actions_billing(fixture, false);
        let source = source_view("actionsBilling", "Actions billing", &payload);
        let text = source.to_string();
        assert!(!text.contains("PER DAY"), "{fixture:?}");
        assert!(!text.contains("trend"), "{fixture:?}");
    }
}

#[test]
fn an_unjudged_billing_alert_rule_is_listed_but_flags_nothing() {
    let payload = json!({"alerts":[{"id":"spike-unknown","label":"SPIKE CHECK","value":"\u{2014}",
        "detail":"baseline unknown","color":color::hex(color::MUTED)}]});
    let source = source_view("actionsBilling", "Actions billing", &payload);
    assert_eq!(source["attentionCount"], 0);
    let rows = list(&source, "rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["detail"], "baseline unknown");
    assert_eq!(rows[0]["attention"], false);
}

/// The newest day is the 1st and the previous month is unreadable: with a
/// self-hosted list, the macOS check for the day before is unknown. Its row
/// is muted and the tile raises no Needs Attention for it (#770).
#[test]
fn an_unreadable_month_makes_a_muted_macos_check_row_that_flags_nothing() {
    use crate::actions_billing as ab;
    let item = actionsbilling::UsageItem {
        date: chrono::DateTime::parse_from_rfc3339("2023-11-01T05:00:00Z")
            .unwrap()
            .into(),
        product: "actions".to_owned(),
        sku: "Actions Linux".to_owned(),
        unit_type: "Minutes".to_owned(),
        quantity: 5.0,
        gross_amount: 0.0,
        discount_amount: 0.0,
        net_amount: 0.0,
        repository_name: "repo-m".to_owned(),
    };
    let mut state = ab::ActionsBillingState::new();
    state.record(
        actionsbilling::MonthRead {
            period: ab::FIXTURE_PERIOD,
            previous: actionsbilling::PreviousMonth::Failed(
                actionsbilling::ActionsBillingError::Unreachable,
            ),
            usage: Ok(actionsbilling::summarize_usage(&[item])),
            budget: Ok(actionsbilling::BudgetStatus::Absent),
        },
        1_700_000_000,
    );
    let alerts = |list: &[&str]| store::actions_billing_alerts::ActionsBillingAlerts {
        self_hosted_repos: list.iter().map(|n| (*n).to_owned()).collect(),
        ..Default::default()
    };
    let ids = |source: &Value| -> Vec<String> {
        list(source, "rows")
            .iter()
            .map(|r| string(r, "id").to_owned())
            .filter(|id| id.ends_with("-unknown"))
            .collect()
    };
    let p = ab::view(&state, &alerts(&["repo-m"]), 3_600, 1_700_000_000);
    let source = source_view("actionsBilling", "Actions billing", &p);
    assert_eq!(ids(&source), ["spike-unknown", "macos-unknown"]);
    let macos = list(&source, "rows")
        .iter()
        .find(|r| string(r, "id") == "macos-unknown")
        .unwrap();
    assert_eq!(macos["attention"], false);
    assert_eq!(macos["color"], color::hex(color::MUTED));
    assert_eq!(source["attentionCount"], 0);
    // An empty list is the rule off: no macOS row at all.
    let p = ab::view(&state, &alerts(&[]), 3_600, 1_700_000_000);
    let source = source_view("actionsBilling", "Actions billing", &p);
    assert_eq!(ids(&source), ["spike-unknown"]);
}

/// A poller warning is a tile warning; a lagging report alone is not.
#[test]
fn a_footer_or_clock_on_actions_billing_is_a_tile_warning() {
    let late = json!({"footer":{"text":"stale","color":color::hex(color::AMBER)},"freshness":null});
    let source = source_view("actionsBilling", "Actions billing", &late);
    assert_eq!(list(&source, "warnings").len(), 1);
}

#[test]
fn warnings_keep_severity_and_runtime_failures_survive_the_overview() {
    let warning =
        json!({"budget":{"label":"Budget","value":"85%","bar":{"color":color::hex(color::AMBER)}}});
    let source = source_view("azureCost", "Azure Cost", &warning);
    assert_eq!(source["attentionCount"], 1);
    assert_eq!(source["attentionColor"], color::hex(color::AMBER));
    for (fixture, severity) in [
        (crate::openclaw::Fixture::Disconnected, color::RED),
        (crate::openclaw::Fixture::Pairing, color::AMBER),
    ] {
        let source = source_view("openclawAgents", "OpenClaw", &crate::dump_openclaw(fixture));
        assert!(source["attentionCount"].as_u64().unwrap() > 0);
        assert_eq!(source["attentionColor"], color::hex(severity));
    }
}

/// A failing source with no rows says its error once on the tile (the
/// sentence is `empty`), and the source keeps it; with rows it stays a
/// warning. `warningAction` follows the tile's own warnings.
#[test]
fn a_failing_source_says_its_error_once_and_a_warning_links_to_its_source() {
    let red = json!({"text":"Token rejected","color":color::hex(color::RED)});
    let failed = json!({"message":red,"rows":[]});
    let source = source_view("services", "Services", &failed);
    let t = default_layout().tiles.remove(3);
    let tile = tile_view(&t, &source);
    assert_eq!(tile["empty"], "Token rejected");
    assert!(list(&tile, "warnings").is_empty());
    assert_eq!(tile["warningAction"], Value::Null);
    assert_eq!(list(&source, "warnings").len(), 1);
    assert_eq!(source["attentionColor"], color::hex(color::RED));
    let (count, tint) = (
        source["attentionCount"].clone(),
        source["attentionColor"].clone(),
    );

    let mut with_rows = source.clone();
    with_rows["rows"] = json!([row(
        "a",
        "Vendor",
        "Status",
        json!(color::hex(color::GREEN)),
        false
    )]);
    let tile = tile_view(&t, &with_rows);
    assert_eq!(list(&tile, "warnings").len(), 1);
    // Only the tile's copy changed; the source's own counts did not.
    assert_eq!(
        (
            source["attentionCount"].clone(),
            source["attentionColor"].clone()
        ),
        (count, tint)
    );
    assert_eq!(
        tile["warningAction"],
        json!({"action":"manage","source":t.source,"label":"Manage source"})
    );
}

#[test]
fn resource_scopes_follow_identity_when_openclaw_rows_move() {
    let mut payload = crate::dump_openclaw(crate::openclaw::Fixture::Connected);
    let before = source_rows("openclawAgents", &payload);
    let agents = payload["runtimes"][0]["agents"]["rows"]
        .as_array_mut()
        .unwrap();
    assert!(agents.len() > 1);
    agents.reverse();
    let after = source_rows("openclawAgents", &payload);
    for original in before {
        let moved = after
            .iter()
            .find(|row| row["id"] == original["id"])
            .unwrap();
        assert_eq!(moved["label"], original["label"]);
    }
}

#[test]
fn truncation_names_problems_outside_the_visible_rows() {
    let mut source = source_view("services", "Services", &json!({}));
    source["rows"] = json!((0..8)
        .map(|i| row(
            &i.to_string(),
            "Vendor",
            "Status",
            json!(color::hex(color::RED)),
            i >= 5
        ))
        .collect::<Vec<_>>());
    let t = default_layout().tiles.remove(3);
    let tile = tile_view(&t, &source);
    assert_eq!(tile["moreCount"], 3);
    assert_eq!(tile["moreLabel"], "3 more · 3 need attention →");
    assert_eq!(list(&tile, "rows").len(), 5);
}

#[test]
fn save_round_trips_without_changing_connections() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open_in(dir.path(), false).unwrap();
    store.upsert_host(store::Host::new("remote", "10.0.0.2"));
    let before = store.data().clone();
    let mut layout = default_layout();
    layout.tiles[1].row_limit = "all".into();
    layout.tiles[1].selected_repos = vec!["acme/toolkit".into(), "acme/widget".into()];
    layout.tiles[1].sort_by = "ready".into();
    layout.tiles[1].sort_descending = true;
    layout.tiles[2].runner_view = "grouped".into();
    layout.tiles[1].detail_view = "list".into();
    layout.tiles.reverse();
    layout.tiles[0].hidden = true;
    let saved = crate::persist_dashboard(&mut store, layout, 0).unwrap();
    assert_eq!(saved.revision, 1);
    let reopened = Store::open_in(dir.path(), false).unwrap();
    assert_eq!(reopened.dashboard(), Some(&saved));
    assert_eq!(reopened.data().hosts, before.hosts);
    assert_eq!(reopened.data().settings, before.settings);
    let conflict = crate::persist_dashboard(&mut store, default_layout(), 0).unwrap_err();
    assert!(conflict.contains("changed"));
    assert_eq!(store.dashboard(), Some(&saved));
    let empty = DashboardLayout {
        revision: 0,
        legacy_detail_views: Default::default(),
        tiles: vec![],
    };
    crate::persist_dashboard(&mut store, empty, 1).unwrap();
    assert!(Store::open_in(dir.path(), false)
        .unwrap()
        .dashboard()
        .unwrap()
        .tiles
        .is_empty());
}

#[test]
fn failed_write_rolls_back_and_invalid_edits_never_reach_disk() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open_in(dir.path(), false).unwrap();
    let saved = crate::persist_dashboard(&mut store, default_layout(), 0).unwrap();
    let original = std::fs::read(store.path()).unwrap();
    let mut invalid = saved.clone();
    invalid.tiles[0].scope = "LINUX".into();
    assert!(crate::persist_dashboard(&mut store, invalid, 1).is_err());
    assert_eq!(std::fs::read(store.path()).unwrap(), original);
    std::fs::remove_file(store.path()).unwrap();
    std::fs::create_dir(store.path()).unwrap();
    assert!(crate::persist_dashboard(&mut store, default_layout(), 1).is_err());
    assert_eq!(store.dashboard(), Some(&saved));
}

fn overview_tile(
    id: &str,
    source: &str,
    title: &str,
    hidden: bool,
) -> crate::settings::OverviewTile {
    crate::settings::OverviewTile {
        id: id.into(),
        title: title.into(),
        source: source.into(),
        hidden,
    }
}

#[test]
fn the_tiles_group_lists_shown_then_hidden_then_types_with_no_tile() {
    let tiles = [
        overview_tile("a", "hosts", "Machines", true),
        overview_tile("b", "ghWorkflows", "my repos", false),
        overview_tile("c", "ghRunners", "Runners", false),
    ];
    let group = tiles_group(&tiles, Some(&["hosts", "ghWorkflows", "services"]));
    assert_eq!(group["id"], "tiles");
    assert_eq!(group["sections"], json!([]));
    // A name reads as its tile paints it. A type is listed only when its source
    // is set up and it has no tile, a hidden one included.
    assert_eq!(
        group["items"],
        json!([
            {"page": "tile:b", "title": "My Repos", "note": null},
            {"page": "tile:c", "title": "Runners", "note": null},
            {"page": "tile:a", "title": "Machines", "note": "Hidden"},
            {"page": "tile-type:services", "title": "Service Health", "note": "Not on dashboard"},
        ])
    );
}

#[test]
fn no_tile_type_is_listed_until_the_sources_are_known() {
    assert_eq!(tiles_group(&[], None)["items"], json!([]));
}

/// The page is the only place a tile is edited, so a setting added to the tile
/// and to no section would be unreachable.
#[test]
fn every_tile_setting_has_exactly_one_field() {
    let configure = configure();
    let mut fields: Vec<String> = list(&configure, "sections")
        .iter()
        .flat_map(|section| list(section, "fields"))
        .map(|field| string(field, "id").to_owned())
        .collect();
    // Where it sits is the layout's order, not a field of the tile's.
    fields.retain(|id| id != "position");
    fields.sort();
    let tile = serde_json::to_value(DashboardTile::new("a", "hosts", "Machines", "all")).unwrap();
    // The rest is identity, the header's Hide, and the sort its columns set.
    let elsewhere = [
        "id",
        "source",
        "hidden",
        "widths",
        "sortBy",
        "sortDescending",
    ];
    let mut settings: Vec<String> = tile
        .as_object()
        .unwrap()
        .keys()
        .filter(|key| !elsewhere.contains(&key.as_str()))
        .cloned()
        .collect();
    settings.sort();
    assert_eq!(fields, settings);
}

#[test]
fn every_field_is_labelled_named_for_undo_and_offers_what_it_accepts() {
    let configure = configure();
    for field in list(&configure, "sections")
        .iter()
        .flat_map(|section| list(section, "fields"))
    {
        let id = string(field, "id");
        assert!(!string(field, "label").is_empty(), "{id} has no label");
        assert!(
            !string(field, "undoName").is_empty(),
            "{id} has no undo name"
        );
        let sources = field["sources"].as_array();
        for source in sources.into_iter().flatten() {
            assert!(SOURCES.iter().any(|(s, _)| source == s), "{id}: {source}");
        }
        // Each choice is one `validate` takes, on a tile that has the field.
        let on = sources.map_or("hosts", |s| s[0].as_str().unwrap());
        for option in list(field, "options") {
            let mut tile =
                serde_json::to_value(DashboardTile::new("a", on, "Tile", "all")).unwrap();
            tile[id] = option["value"].clone();
            let layout = json!({"revision": 0, "tiles": [tile]});
            let read = layout_from_ipc(layout).unwrap_or_else(|e| panic!("{id} {option}: {e}"));
            validate(&read).unwrap_or_else(|e| panic!("{id} {option}: {e}"));
        }
    }
}
