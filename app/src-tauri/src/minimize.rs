//! Which tiles and sections are minimized, and which repos that keeps unnamed.
//!
//! The state is per tile and lives in the settings, apart from the dashboard
//! layout: a layout save cannot change it and Undo does not reach it.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use store::{DashboardLayout, DashboardTile, Minimized, Store};

/// The tiles whose first-level boxes minimize on their own.
const SECTIONED: [&str; 3] = ["ghWorkflows", "hosts", "aiUsage"];

/// The key a section is kept under. Owners are one owner whatever their case,
/// as `group_by_owner` groups them; every other section is its row's id.
pub(crate) fn key(source: &str, item: &str) -> String {
    if source == "ghWorkflows" {
        item.to_lowercase()
    } else {
        item.to_owned()
    }
}

/// Minimizes or opens a tile (`item` is `None`) or one of its sections, and
/// saves it. A refusal or a failed save changes nothing.
pub(crate) fn set(
    store: &mut Store,
    tile: &str,
    item: Option<&str>,
    on: bool,
) -> Result<(), String> {
    let layout = store.dashboard();
    let source = layout
        .unwrap_or(&crate::dashboard::default_layout())
        .tiles
        .iter()
        .find(|t| t.id == tile)
        .map(|t| t.source.clone())
        .ok_or("That tile is no longer on the dashboard.")?;
    let named = |id: &str| !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control);
    if item.is_some_and(|id| !SECTIONED.contains(&source.as_str()) || !named(id)) {
        return Err("That section cannot be minimized.".into());
    }
    let mut next = store.settings().minimized.clone();
    let entry = next.entry(tile.to_owned()).or_default();
    match item.map(|id| key(&source, id)) {
        None => entry.tile = on,
        Some(id) if on => drop(entry.items.insert(id)),
        Some(id) => drop(entry.items.remove(&id)),
    }
    if *entry == Minimized::default() {
        next.remove(tile);
    }
    replace(store, next).map_err(|error| format!("Could not save what is minimized: {error}"))
}

/// Drops the entries of tiles that no longer exist. Run at launch, not when a
/// tile is removed, so undoing a removal brings the tile back as it was.
pub(crate) fn forget_gone(store: &mut Store) -> Result<(), store::StoreError> {
    let layout = store
        .dashboard()
        .cloned()
        .unwrap_or_else(crate::dashboard::default_layout);
    let mut kept = store.settings().minimized.clone();
    kept.retain(|id, _| layout.tiles.iter().any(|t| t.id == *id));
    if kept.len() == store.settings().minimized.len() {
        return Ok(());
    }
    replace(store, kept)
}

fn replace(store: &mut Store, next: BTreeMap<String, Minimized>) -> Result<(), store::StoreError> {
    let was = std::mem::replace(&mut store.settings_mut().minimized, next);
    store
        .save()
        .inspect_err(|_| store.settings_mut().minimized = was)
}

/// Paints what is minimized onto a finished `dashboard_view`: a flag and the
/// arrow's words on every tile, and one line for each minimized section, with
/// nothing under it. Dots, totals, footers and alerts were counted before this
/// and are left alone.
pub(crate) fn apply(
    view: &mut Value,
    layout: &DashboardLayout,
    minimized: &BTreeMap<String, Minimized>,
) {
    let none = Minimized::default();
    for list in ["tiles", "hiddenTiles"] {
        for view in view[list].as_array_mut().into_iter().flatten() {
            let Some(tile) = layout.tiles.iter().find(|t| view["id"] == t.id) else {
                continue;
            };
            let state = minimized.get(&tile.id).unwrap_or(&none);
            view["minimizeLabel"] = json!(arrow_label(text(view, "title"), state.tile));
            view["minimized"] = json!(state.tile);
            match tile.source.as_str() {
                "ghWorkflows" => apply_owners(view, state),
                source if SECTIONED.contains(&source) => apply_rows(view, state),
                _ => {}
            }
        }
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn arrow_label(name: &str, minimized: bool) -> String {
    let verb = if minimized { "Open" } else { "Minimize" };
    format!("{verb} {name}")
}

/// A machine or an AI Usage card: its line is the row's own dot, name and value.
/// A row with nothing under that is a line already.
fn apply_rows(tile: &mut Value, state: &Minimized) {
    for row in tile["rows"].as_array_mut().into_iter().flatten() {
        let boxed = |key: &str| row[key].as_array().is_some_and(|parts| !parts.is_empty());
        if !boxed("metrics") && !boxed("halves") {
            continue;
        }
        let id = text(row, "id").to_owned();
        let on = state.items.contains(&id);
        row["minimizeLabel"] = json!(arrow_label(text(row, "label"), on));
        row["minimizeKey"] = json!(id);
        row["minimized"] = json!(on);
        if let (true, Some(row)) = (on, row.as_object_mut()) {
            const LINE: [&str; 11] = [
                "id",
                "label",
                "value",
                "color",
                "valueColor",
                "attention",
                "scopes",
                "url",
                "minimizeKey",
                "minimizeLabel",
                "minimized",
            ];
            row.retain(|key, _| LINE.contains(&key.as_str()));
        }
    }
}

/// The owners of a Repos tile. A tile minimized as a whole minimizes them all,
/// for the views that show it anyway, and only the tile's own arrow opens them.
fn apply_owners(tile: &mut Value, state: &Minimized) {
    let shut = |owner: &str| state.tile || state.items.contains(&key("ghWorkflows", owner));
    for group in tile["ownerGroups"].as_array_mut().into_iter().flatten() {
        let owner = text(group, "owner").to_owned();
        let on = shut(&owner);
        group["minimizeLabel"] = if state.tile {
            Value::Null
        } else {
            json!(arrow_label(&owner, on))
        };
        group["minimizeKey"] = json!(key("ghWorkflows", &owner));
        group["minimized"] = json!(on);
        if on {
            group["rows"] = json!([]);
            group["hidden"] = json!(0);
            group["moreLabel"] = Value::Null;
        }
    }
    if let Some(rows) = tile["rows"].as_array_mut() {
        rows.retain(|row| !shut(text(row, "owner")));
    }
}

/// `repo` (`owner/name`) is kept unnamed outside the tiles: it is on the
/// dashboard, and every tile there that includes it has its owner minimized or
/// is minimized itself. A hidden tile has no say, and with no tile showing the
/// repo there is nothing minimized to respect.
pub(crate) fn held_back(
    layout: &DashboardLayout,
    minimized: &BTreeMap<String, Minimized>,
    repo: &str,
) -> bool {
    let owner = key("ghWorkflows", repo.split('/').next().unwrap_or(repo));
    let mut showing = layout.tiles.iter().filter(|t| includes(t, repo)).peekable();
    showing.peek().is_some()
        && showing.all(|t| {
            minimized
                .get(&t.id)
                .is_some_and(|m| m.tile || m.items.contains(&owner))
        })
}

/// A visible Repos tile that can show `repo`. A scope such as Needs attention
/// goes by the readings, so it counts as able to.
fn includes(tile: &DashboardTile, repo: &str) -> bool {
    tile.source == "ghWorkflows"
        && !tile.hidden
        && (tile.selected_repos.is_empty() || tile.selected_repos.iter().any(|id| id == repo))
        && tile.scope.strip_prefix("item:").is_none_or(|id| id == repo)
}

#[cfg(test)]
mod tests;
