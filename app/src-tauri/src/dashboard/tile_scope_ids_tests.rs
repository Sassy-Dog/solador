use super::*;

fn tile(source: &str, scope: &str) -> DashboardTile {
    let mut t = default_layout()
        .tiles
        .into_iter()
        .find(|t| t.source == source)
        .unwrap();
    t.scope = scope.into();
    t
}

fn repos_payload() -> Value {
    let repo = |name: &str, status: &str| {
        json!({"repo":format!("o/{name}"),"name":name,"status":status,
            "statusLabel":status,"attention":status != "healthy","cells":[]})
    };
    json!({"columns":[],"rows":[repo("a","healthy"),repo("b","failing"),repo("c","healthy")]})
}

fn ids(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

/// The operator hid it on purpose, and a second tile would undo that.
#[test]
fn a_hidden_tile_already_counts_as_having_one() {
    let mut layout = default_layout();
    let mut hidden = DashboardTile::new("mine", "aiUsage", "Mine", "all");
    hidden.hidden = true;
    layout.tiles.push(hidden);
    assert!(with_source_tile(&layout, "aiUsage").is_none());
}

/// The inverse of `with_source_tile`: it takes out what it is told to, hidden
/// tiles included, and says nothing changed when none of the ids is there.
#[test]
fn tiles_come_out_by_id_and_a_missing_id_changes_nothing() {
    let mut layout = default_layout();
    let mut hidden = DashboardTile::new("mine", "aiUsage", "Mine", "all");
    hidden.hidden = true;
    layout.tiles.push(hidden);
    let before = layout.tiles.len();
    let next = without_tiles(&layout, &["mine".to_owned()]).unwrap();
    assert_eq!(next.tiles.len(), before - 1);
    assert!(next.tiles.iter().all(|tile| tile.id != "mine"));
    validate(&next).unwrap();
    assert!(without_tiles(&layout, &["gone".to_owned()]).is_none());
    assert!(without_tiles(&layout, &[]).is_none());
}

#[test]
fn an_added_tile_is_valid_titled_and_takes_a_free_id() {
    let mut layout = default_layout();
    layout.tiles.retain(|tile| tile.source != "hosts");
    let taken = DashboardTile::new("added-aiUsage-1", "usage", "Usage", "all");
    layout.tiles.push(taken);

    let next = with_source_tile(&layout, "aiUsage").unwrap();
    let added = next.tiles.last().unwrap();
    assert_eq!(added.title, "AI Usage");
    assert_eq!(added.id, "added-aiUsage-2");
    validate(&next).unwrap();

    let next = with_source_tile(&layout, "hosts").unwrap();
    assert_eq!(next.tiles.last().unwrap().width, "medium");
    validate(&next).unwrap();
}

#[test]
fn an_all_scope_tile_scopes_nothing() {
    assert_eq!(
        scoped_row_ids(&tile("ghWorkflows", "all"), &repos_payload()),
        None
    );
}

#[test]
fn scoped_ids_are_the_rows_the_tile_matches_before_its_row_limit() {
    let mut t = tile("ghWorkflows", "healthy");
    t.row_limit = "1".into();
    assert_eq!(
        scoped_row_ids(&t, &repos_payload()),
        Some(ids(&["o/a", "o/c"]))
    );
}

#[test]
fn selected_repos_scope_by_repo() {
    let mut t = tile("ghWorkflows", "all");
    t.selected_repos = vec!["o/b".into()];
    assert_eq!(scoped_row_ids(&t, &repos_payload()), Some(ids(&["o/b"])));
}

#[test]
fn a_scope_that_matches_nothing_is_an_empty_set_not_none() {
    assert_eq!(
        scoped_row_ids(&tile("ghWorkflows", "item:o/gone"), &repos_payload()),
        Some(ids(&[]))
    );
}

#[test]
fn every_tile_lists_its_views_in_order() {
    let v = tile_view(
        &tile("services", "all"),
        &source_view("services", "Service Health", &Value::Null),
    );
    assert_eq!(
        v["views"],
        json!([
            {"id":"detail","label":"Detail"},
            {"id":"full","label":"Full view"},
            {"id":"configure","label":"Configure"}
        ])
    );
}

#[test]
fn the_full_note_names_the_scope_only_when_it_filters() {
    let src = source_view("ghWorkflows", "GitHub Repos", &repos_payload());
    assert_eq!(
        tile_view(&tile("ghWorkflows", "all"), &src)["fullNote"],
        Value::Null
    );
    assert_eq!(
        tile_view(&tile("ghWorkflows", "healthy"), &src)["fullNote"],
        "Scope: Healthy repos. Totals still cover all of GitHub Repos."
    );
    let mut t = tile("ghWorkflows", "all");
    t.selected_repos = vec!["o/a".into(), "o/b".into()];
    assert_eq!(
        tile_view(&t, &src)["fullNote"],
        "Scope: 2 selected repos. Totals still cover all of GitHub Repos."
    );
    t.selected_repos.truncate(1);
    assert_eq!(
        tile_view(&t, &src)["fullNote"],
        "Scope: 1 selected repo. Totals still cover all of GitHub Repos."
    );
}

/// A scope that keeps nothing says why in the tile's own words, the ones its
/// overview tile shows, and a scope that keeps a row says nothing (#640).
#[test]
fn a_scope_that_keeps_nothing_has_the_tiles_own_sentence() {
    let payload = repos_payload();
    let src = source_view("ghWorkflows", "GitHub Repos", &payload);
    let gone = tile("ghWorkflows", "item:o/gone");
    assert_eq!(
        scoped_empty(&gone, &payload).as_deref(),
        tile_view(&gone, &src)["empty"].as_str()
    );
    assert_eq!(
        scoped_empty(&gone, &payload).as_deref(),
        Some("This resource has no current reading. Review its source or choose another scope.")
    );
    // Everything healthy: `attention` keeps nothing.
    let healthy = json!({"columns":[],"rows":[
        {"repo":"o/a","name":"a","status":"healthy","statusLabel":"healthy","attention":false,"cells":[]}]});
    assert_eq!(
        scoped_empty(&tile("ghWorkflows", "attention"), &healthy).as_deref(),
        Some("No attention items in available readings.")
    );
    // Kept rows, or no filter at all: no sentence.
    assert_eq!(
        scoped_empty(&tile("ghWorkflows", "attention"), &payload),
        None
    );
    assert_eq!(scoped_empty(&tile("ghWorkflows", "all"), &payload), None);
}

/// A filtering scope that is not `item:` over a source with no rows reaches
/// `empty_state`'s source-derived branches. The panel body paints the
/// loading line and the source's own message, so the tile adds nothing for
/// those; the stock "no readings" sentence no panel paints, so it is carried
/// rather than leaving the Full view blank (#656).
#[test]
fn a_scope_leaves_the_sources_own_message_to_the_panel() {
    let attention = tile("ghWorkflows", "attention");
    let loading = json!({"loading":true,"columns":[],"rows":[]});
    assert_eq!(scoped_empty(&attention, &loading), None, "loading");
    let setup = json!({"message":{"text":"Add a token in Settings"},"columns":[],"rows":[]});
    assert_eq!(scoped_empty(&attention, &setup), None, "source message");
    let bare = json!({"columns":[],"rows":[]});
    assert_eq!(
        scoped_empty(&attention, &bare).as_deref(),
        Some("No readings are available yet."),
        "no message: the stock sentence is carried"
    );
}

/// Machines has no totals to cover, so its note is the scope alone.
#[test]
fn a_machines_note_names_the_scope_and_claims_no_totals() {
    let src = source_view("hosts", "Machines", &json!({"hosts": []}));
    assert_eq!(
        tile_view(&tile("hosts", "local"), &src)["fullNote"],
        "Scope: This machine."
    );
    assert_eq!(
        tile_view(&tile("hosts", "attention"), &src)["fullNote"],
        "Scope: Needs Attention."
    );
    assert_eq!(
        tile_view(&tile("hosts", "all"), &src)["fullNote"],
        Value::Null
    );
    // Every other source keeps the clause.
    let src = source_view("services", "Service Health", &Value::Null);
    assert_eq!(
        tile_view(&tile("services", "attention"), &src)["fullNote"],
        "Scope: Needs Attention. Totals still cover all of Service Health."
    );
}

#[test]
fn a_non_all_scope_wins_over_selected_repos_in_the_note() {
    let src = source_view("ghWorkflows", "GitHub Repos", &repos_payload());
    let mut t = tile("ghWorkflows", "healthy");
    t.selected_repos = vec!["o/a".into()];
    assert_eq!(
        tile_view(&t, &src)["fullNote"],
        "Scope: Healthy repos. Totals still cover all of GitHub Repos."
    );
}
