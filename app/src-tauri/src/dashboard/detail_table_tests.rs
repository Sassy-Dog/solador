use super::*;

#[test]
fn volume_detail_order_is_by_mount_without_changing_the_warning() {
    let rows = host_rows(&json!({"hosts":[{
        "id":"test", "hostName":"Test", "connection":{"state":"live"},
        "volumes":[
            {"mount":"/boot", "fraction":0.95, "tint":color::hex(color::RED)},
            {"mount":"/data/models"}, {"mount":"/"}, {"mount":"/boot/efi"}
        ]
    }]}));
    let mounts: Vec<_> = list(&rows[0], "volumes")
        .iter()
        .map(|v| string(v, "mount"))
        .collect();
    assert_eq!(mounts, ["/", "/boot", "/boot/efi", "/data/models"]);
    assert_eq!(rows[0]["value"], "/boot at 95%");
}

/// The IPC payload as the frontend sends it: camelCase JSON. Goes through
/// `layout_from_ipc` and then the save path, as `dashboard_save` does.
#[test]
fn an_out_of_range_view_setting_over_ipc_is_refused_not_clamped() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = store::Store::open_in(dir.path(), false).unwrap();
    let saved = crate::persist_dashboard(&mut store, default_layout(), 0).unwrap();
    let original = std::fs::read(store.path()).unwrap();
    for (key, value, reason) in [
        ("rowSpan", json!(0), tile_row_span_refusal()),
        ("rowSpan", json!(3), tile_row_span_refusal()),
        ("rowSpan", json!("2"), tile_row_span_refusal()),
        ("coreRowSpan", json!(9), core_rows_refusal()),
        ("coreRowSpan", json!(0), core_rows_refusal()),
        ("coreRowSpan", json!(300), core_rows_refusal()),
        ("coreRowSpan", json!(-1), core_rows_refusal()),
        ("rowGapPx", json!(40), row_gap_refusal()),
        ("rowGapPx", json!(17), row_gap_refusal()),
        ("rowGapPx", json!("8"), row_gap_refusal()),
    ] {
        let mut payload = serde_json::to_value(&saved).unwrap();
        payload["tiles"][0][key] = value.clone();
        let refused = layout_from_ipc(payload)
            .and_then(|layout| crate::persist_dashboard(&mut store, layout, 1).map(|_| ()))
            .unwrap_err();
        assert_eq!(refused, reason, "{key} = {value}");
        assert_eq!(
            std::fs::read(store.path()).unwrap(),
            original,
            "{key} = {value}"
        );
        assert_eq!(store.dashboard(), Some(&saved));
    }
    // In range, the same path saves it.
    let mut payload = serde_json::to_value(&saved).unwrap();
    payload["tiles"][0]["coreRowSpan"] = json!(4);
    payload["tiles"][0]["rowGapPx"] = json!(16);
    let layout = layout_from_ipc(payload).unwrap();
    let persisted = crate::persist_dashboard(&mut store, layout, 1).unwrap();
    assert_eq!(
        (
            persisted.tiles[0].core_row_span,
            persisted.tiles[0].row_gap_px
        ),
        (4, 16)
    );
}

#[test]
fn view_settings_default_and_are_validated_per_tile() {
    let ok = |edit: &dyn Fn(&mut DashboardTile)| {
        let mut layout = default_layout();
        let hosts = layout
            .tiles
            .iter_mut()
            .find(|t| t.source == "hosts")
            .unwrap();
        edit(hosts);
        validate(&layout)
    };
    let t = default_layout().tiles.remove(0);
    assert_eq!(
        (t.core_row_span, t.row_gap_px, t.detail_view.as_str()),
        (2, 0, "table")
    );
    assert_eq!(t.host_overflow, HostOverflowMode::Stack);
    assert!(ok(&|t| t.core_row_span = 4).is_ok());
    assert!(ok(&|t| t.core_row_span = 5).is_err());
    assert!(ok(&|t| t.core_row_span = 0).is_err());
    assert!(ok(&|t| t.host_overflow = HostOverflowMode::Tabs).is_ok());
    assert!(ok(&|t| t.row_gap_px = 16).is_ok());
    assert!(ok(&|t| t.row_gap_px = 17).is_err());
    assert!(ok(&|t| t.detail_view = "list".into()).is_ok());
    assert!(ok(&|t| t.detail_view = "cards".into()).is_err());
    assert!(ok(&|t| t.runner_full_view = "list".into()).is_err());

    // Machines-only and Runners-only options are refused elsewhere.
    let mut layout = default_layout();
    let repos = layout
        .tiles
        .iter_mut()
        .find(|t| t.source == "ghWorkflows")
        .unwrap();
    repos.core_row_span = 3;
    assert!(validate(&layout).is_err());
    let mut layout = default_layout();
    let repos = layout
        .tiles
        .iter_mut()
        .find(|t| t.source == "ghWorkflows")
        .unwrap();
    repos.host_overflow = HostOverflowMode::Tabs;
    assert!(validate(&layout).is_err());
    let mut layout = default_layout();
    let runners = layout
        .tiles
        .iter_mut()
        .find(|t| t.source == "ghRunners")
        .unwrap();
    runners.runner_full_view = "list".into();
    runners.detail_view = "list".into();
    assert!(validate(&layout).is_ok());
}

#[test]
fn the_shipped_overview_titles_are_the_sources_titles() {
    for (tile, (source, title)) in default_layout().tiles.iter().zip(SOURCES) {
        assert_eq!((tile.source.as_str(), tile.title.as_str()), (source, title));
    }
    assert_eq!(default_layout().tiles.len(), store::SHIPPED_TILES.len());
}

/// Cards or Sections, on a GitHub Repos tile only — any other source
/// keeps the default it cannot use, so a hand-edited value never sits on
/// a tile that ignores it.
#[test]
fn repo_layout_is_cards_or_sections_on_repos_tiles_only() {
    let with = |source: &str, layout: &str| {
        let mut tile = DashboardTile::new("t", source, "T", "all");
        tile.repo_layout = layout.into();
        validate(&DashboardLayout {
            revision: 0,
            legacy_detail_views: Default::default(),
            tiles: vec![tile],
        })
    };
    assert!(with("ghWorkflows", "cards").is_ok());
    assert!(with("ghWorkflows", "sections").is_ok());
    let refusal = "Choose Cards or Sections for a GitHub Repos tile.";
    assert_eq!(with("ghWorkflows", "grid"), Err(refusal.to_owned()));
    assert_eq!(with("hosts", "sections"), Err(refusal.to_owned()));
    assert!(with("hosts", "cards").is_ok());
}

#[test]
fn configure_defines_the_repo_layout_choice() {
    let c = configure();
    let ids: Vec<&str> = c["repoLayout"]["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["cards", "sections"]);
    assert_eq!(c["repoLayout"]["label"], "Layout");
    assert_eq!(c["repoLayout"]["sources"], json!(["ghWorkflows"]));
}

#[test]
fn a_tile_carries_its_view_settings_to_the_page() {
    let mut layout = default_layout();
    let runners = layout
        .tiles
        .iter_mut()
        .find(|t| t.source == "ghRunners")
        .unwrap();
    runners.row_gap_px = 6;
    runners.detail_view = "list".into();
    runners.runner_full_view = "list".into();
    let view = view(&layout, &[]);
    let tiles = view["tiles"].as_array().unwrap();
    let tile = tiles.iter().find(|t| t["source"] == "ghRunners").unwrap();
    assert_eq!(tile["rowGapPx"], 6);
    assert_eq!(tile["detailView"], "list");
    assert_eq!(tile["runnerFullView"], "list");
    assert_eq!(view["spacing"], SPACING);
    let repos = tiles.iter().find(|t| t["source"] == "ghWorkflows").unwrap();
    assert_eq!(repos["repoLayout"], "cards");
    let tile = tiles.iter().find(|t| t["source"] == "hosts").unwrap();
    assert_eq!(tile["coreRowSpan"], 2);
    assert_eq!(tile["hostOverflow"], "stack");
}

/// The Configure switch is the View menu's views (`TILE_VIEWS`, not
/// `CONFIGURE_ACTION`) behind **This tile**, so a view added to `TILE_VIEWS`
/// is in both without touching either control.
#[test]
fn configure_pages_are_this_tile_then_every_tile_view() {
    let configure = configure();
    let ids: Vec<&str> = configure["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    let want: Vec<&str> = std::iter::once("tile")
        .chain(TILE_VIEWS.iter().map(|(id, _)| *id))
        .collect();
    assert_eq!(ids, want);
    // The two pages the frontend must not hard-code are named, and are pages.
    assert_eq!(configure["ownPage"], "tile");
    assert_eq!(configure["editFromFullPage"], "full");
    assert_eq!(
        configure["sharedHeading"],
        "Shared with every {source} tile: saved apart from Apply"
    );
    for key in ["ownPage", "editFromFullPage"] {
        assert!(ids.contains(&configure[key].as_str().unwrap()), "{key}");
    }
    // Every page that holds settings is a page, and names a field with words.
    for (page, fields) in configure["pageFields"].as_object().unwrap() {
        assert!(ids.contains(&page.as_str()), "{page}");
        for field in fields.as_array().unwrap() {
            let name = field["field"].as_str().unwrap();
            assert!(!configure[name].is_null(), "{name} has no label");
        }
    }
}

/// Only Machines and GitHub Runners have enough view fields to need the
/// switch; every other source shows them on the tile's own page (#849).
#[test]
fn exactly_hosts_and_gh_runners_are_multi_page() {
    let single: Vec<String> = configure()["singlePageSources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_owned())
        .collect();
    for (id, _) in SOURCES {
        let multi = ["hosts", "ghRunners"].contains(&id);
        assert_eq!(single.iter().any(|s| s == id), !multi, "{id}");
    }
}

/// "Source" is what Settings calls a thing that feeds a tile, so a tile's
/// own words must not call it a connection, or call the kind of tile a
/// source. A real network connection is a reading, not a label, and never
/// appears here.
#[test]
fn tile_labels_use_the_settings_word_for_a_source() {
    let labels = labels();
    for (key, value) in labels.as_object().unwrap() {
        let text = value.as_str().unwrap_or_default();
        assert!(!text.to_lowercase().contains("connection"), "{key}: {text}");
    }
    assert_eq!(labels["manage"], "Manage source");
    assert_eq!(labels["allSources"], "All tiles");
}

#[test]
fn detail_columns_align_sparse_readings_without_repeating_headers() {
    let rows = vec![
        json!({"counts":[{"header":"ISSUES","value":"—"}]}),
        json!({"counts":[{"header":"ISSUES","value":"4"},{"header":"READY","value":"2"}],"details":[{"label":"JOBS","value":"1"}]}),
    ];
    let columns = detail_columns("ghWorkflows", &rows);
    let labels: Vec<_> = columns
        .iter()
        .map(|c| c["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["Repo", "ISSUES", "READY", "JOBS", "Status"]);
    assert_eq!(columns[1]["section"], "counts");
    assert_eq!(columns[3]["section"], "details");
    assert_eq!(detail_columns("sentryCrons", &[])[1]["label"], "Broken for");
    assert_eq!(detail_columns("azureCost", &[])[1]["label"], "Value");
}

#[test]
fn the_labels_column_has_its_own_width_without_crowding_out_status() {
    // A base width, not a fit: the table grows its columns in proportion,
    // and the chips lead with the labels that tell runners apart, so a
    // narrow cell gives up the ones OS and Architecture already say.
    let rows =
        vec![json!({"details":[{"label":"Labels","value":"self-hosted, macOS, ARM64, xcode-16"}]})];
    let columns = detail_columns("ghRunners", &rows);
    let labels = columns.iter().find(|c| c["label"] == "Labels").unwrap();
    assert_eq!(labels["width"], 170);
}
