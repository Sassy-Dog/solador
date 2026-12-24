//! Which tiles and sections are minimized, and which repos that keeps unnamed.
//!
//! The state is per tile and lives in the settings, apart from the dashboard
//! layout: a layout save cannot change it and Undo does not reach it.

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
