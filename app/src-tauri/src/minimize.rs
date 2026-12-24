//! Which tiles and sections are minimized, and which repos that keeps unnamed.
//!
//! The state is per tile and lives in the settings, apart from the dashboard
//! layout: a layout save cannot change it and Undo does not reach it.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use store::{DashboardLayout, DashboardTile, Minimized, Store};

/// The tiles whose first-level boxes minimize on their own.
const SECTIONED: [&str; 3] = ["ghWorkflows", "hosts", "aiUsage"];

/// The key an owner is kept under: a fixed hash (64-bit FNV-1a) of its name in
/// lower case, since owners are one owner whatever their case. The key sits in
/// the page beside a line that may name nobody, so it is not the name; it is
/// stored, so the hash must never change.
pub(crate) fn owner_key(owner: &str) -> String {
    let hash = owner
        .to_lowercase()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("owner-{hash:016x}")
}

fn owner_of(repo: &str) -> &str {
    repo.split('/').next().unwrap_or(repo)
}

/// What a tile's minimized owners are called when it shows nothing of them.
const UNNAMED_OWNER: &str = "Minimized";

/// Minimizes or opens a tile (`item` is `None`) or one of its sections, by its
/// `minimizeKey`, and saves it. A refusal or a failed save changes nothing.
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
    match item {
        None => entry.tile = on,
        Some(id) if on => drop(entry.items.insert(id.to_owned())),
        Some(id) => drop(entry.items.remove(id)),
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
    let repos = view["sources"]
        .as_array()
        .and_then(|sources| sources.iter().find(|s| s["id"] == "ghWorkflows"));
    let repo_warnings = repos.map_or(Value::Null, |source| source["warnings"].clone());
    let known = repos.map(|s| owner_names(&s["rows"])).unwrap_or_default();
    for list in ["tiles", "hiddenTiles"] {
        for view in view[list].as_array_mut().into_iter().flatten() {
            let Some(tile) = layout.tiles.iter().find(|t| view["id"] == t.id) else {
                continue;
            };
            let state = minimized.get(&tile.id).unwrap_or(&none);
            view["minimizeLabel"] = json!(arrow_label(text(view, "title"), state.tile));
            view["minimized"] = json!(state.tile);
            match tile.source.as_str() {
                "ghWorkflows" => {
                    let owners = Owners::of(tile, state, &known);
                    unname_scope(view, tile, &owners);
                    apply_owners(view, &owners, &repo_warnings);
                }
                source if SECTIONED.contains(&source) => apply_rows(view, state),
                _ => {}
            }
        }
    }
    apply_alerts(
        view,
        |repo| held_back(layout, minimized, repo),
        |owner| known.contains(&owner.to_lowercase()) && unnamed_owner(layout, minimized, owner),
    );
}

/// The owners of `rows`, in lower case.
fn owner_names(rows: &Value) -> BTreeSet<String> {
    let rows = rows.as_array().into_iter().flatten();
    rows.map(|row| text(row, "owner").to_lowercase()).collect()
}

/// The panel a GitHub Repos alert opens when no one tile shows every repo in
/// it: the repos `held` keeps back are one line that counts them.
fn apply_alerts(
    view: &mut Value,
    held: impl Fn(&str) -> bool,
    unnamed_owner: impl Fn(&str) -> bool,
) {
    let alerts = view["attention"].as_array_mut().into_iter().flatten();
    for alert in alerts.filter(|a| a["source"] == "ghWorkflows") {
        let Some(items) = alert
            .pointer_mut("/target/trouble/items")
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        let (mut repos, mut notes) = (Vec::new(), Vec::new());
        let mut unnamed: Vec<Value> = Vec::new();
        for mut item in std::mem::take(items) {
            match item.as_object_mut().and_then(|i| i.remove("id")) {
                Some(id) if held(id.as_str().unwrap_or_default()) => unnamed.push(item),
                Some(_) => repos.push(item),
                None => {
                    item["label"] = json!(redact(text(&item, "label"), &held, &unnamed_owner));
                    notes.push(item);
                }
            }
        }
        if let Some(first) = unnamed.first() {
            let red = json!(viewmodel::color::hex(viewmodel::color::RED));
            let worst = unnamed.iter().find(|i| i["color"] == red).unwrap_or(first);
            let label = match unnamed.len() {
                1 => "1 repo needs attention".to_owned(),
                n => format!("{n} repos need attention"),
            };
            repos.push(json!({"label": label, "value": "", "color": worst["color"]}));
        }
        repos.append(&mut notes);
        *items = repos;
    }
}

/// `text` with every `owner/name` that `repo` hides, and every name that is an
/// owner `owner` hides, said without the name, wherever it is written: in a
/// URL or a list too. Only a whole name counts, not a word that contains it.
fn redact(text: &str, repo: impl Fn(&str) -> bool, owner: impl Fn(&str) -> bool) -> String {
    // A run of these is one name, or names between slashes. An apostrophe is
    // one of them, or `don't` would hold an owner called `don`.
    let part =
        |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '\'' | '\u{2019}');
    let mut said = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(part) {
        said.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.find(|c| !part(c)).unwrap_or(rest.len());
        redact_path(&rest[..end], &repo, &owner, &mut said);
        rest = &rest[end..];
    }
    said.push_str(rest);
    said
}

/// [`redact`] for one run. Every two neighbours are tried as `owner/name`, not
/// every other pair: in `repos/acme/api` the owner is the second segment, and a
/// minimized tile shuts whatever stands where an owner could.
fn redact_path(
    path: &str,
    repo: &impl Fn(&str) -> bool,
    owner: &impl Fn(&str) -> bool,
    said: &mut String,
) {
    let segments: Vec<&str> = path.split('/').collect();
    let hidden = |at: usize| {
        let (_, name, _) = bare(segments[at]);
        // No owner has a dot in its name, and a URL's host does: it is passed
        // over unless it and one more name are all there is, with no repo to
        // leave behind.
        let alone = || at == 0 && segments.iter().skip(2).all(|s| trim_end(s).0.is_empty());
        if name.is_empty() || name.contains('.') && !alone() {
            return false;
        }
        // A repo's name may start with a dot (`.github`), so only its end is
        // trimmed; one asked about by its exact name is found before `.git` too.
        segments.get(at + 1).is_some_and(|next| {
            let (short, _) = trim_end(next);
            !short.is_empty()
                && (repo(&format!("{name}/{short}"))
                    || short
                        .strip_suffix(".git")
                        .is_some_and(|short| repo(&format!("{name}/{short}"))))
        })
    };
    let mut at = 0;
    while at < segments.len() {
        if at > 0 {
            said.push('/');
        }
        let (before, name, after) = bare(segments[at]);
        if hidden(at) {
            // Pairs that overlap are said once.
            let mut last = at + 1;
            while hidden(last) {
                last += 1;
            }
            said.extend([before, "a minimized repo", trim_end(segments[last]).1]);
            at = last;
        } else if !name.is_empty() && owner(name) {
            said.extend([before, UNNAMED_OWNER, after]);
        } else {
            said.push_str(segments[at]);
        }
        at += 1;
    }
}

/// `segment` without what trails a name (a quote, a full stop, a possessive),
/// and what that was.
fn trim_end(segment: &str) -> (&str, &str) {
    let mark = |c: char| matches!(c, '.' | '\'' | '\u{2019}');
    let mut name = segment.trim_end_matches(mark);
    name = name
        .strip_suffix("'s")
        .or_else(|| name.strip_suffix("\u{2019}s"))
        .unwrap_or(name);
    segment.split_at(name.len())
}

/// `segment` as the punctuation before an owner's name, the name, and what
/// trails it. A single dot is part of the name: `.github` is no owner.
fn bare(segment: &str) -> (&str, &str, &str) {
    let unquoted = segment.trim_start_matches(['\'', '\u{2019}']);
    let name = if unquoted.starts_with("..") {
        unquoted.trim_start_matches('.')
    } else {
        unquoted
    };
    let (before, rest) = segment.split_at(segment.len() - name.len());
    let (name, after) = trim_end(rest);
    (before, name, after)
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

/// Which of a Repos tile's owners are minimized, and whether they are named. A
/// tile minimized as a whole minimizes them all, for the views that show it
/// anyway, and only the tile's own arrow opens them.
struct Owners<'a> {
    state: &'a Minimized,
    /// The owners there are, in lower case: a tile minimized as a whole hides
    /// these from a warning, and leaves its other words alone.
    known: &'a BTreeSet<String>,
    named: bool,
}

impl<'a> Owners<'a> {
    fn of(tile: &DashboardTile, state: &'a Minimized, known: &'a BTreeSet<String>) -> Self {
        Owners {
            state,
            known,
            named: tile.minimized_owners != "nothing",
        }
    }

    fn shut(&self, owner: &str) -> bool {
        self.state.tile || self.state.items.contains(&owner_key(owner))
    }

    /// Marks `group` (its name under `owner`) and answers whether it is
    /// minimized; the caller drops what is under it.
    fn mark(&self, group: &mut Value) -> bool {
        let owner = text(group, "owner").to_owned();
        let on = self.shut(&owner);
        let unnamed = on && !self.named;
        group["minimizeKey"] = json!(owner_key(&owner));
        group["minimized"] = json!(on);
        group["minimizeLabel"] = if self.state.tile {
            Value::Null
        } else if unnamed {
            json!("Open minimized owner")
        } else {
            json!(arrow_label(&owner, on))
        };
        if unnamed {
            group["owner"] = json!(UNNAMED_OWNER);
            group["totalsText"] = Value::Null;
        }
        on
    }

    fn redact(&self, text: &str) -> String {
        redact(
            text,
            |repo| self.shut(owner_of(repo)),
            |word| {
                !self.named
                    && (self.state.items.contains(&owner_key(word))
                        || self.state.tile && self.known.contains(&word.to_lowercase()))
            },
        )
    }

    fn redact_all(&self, warnings: &mut Value) {
        for warning in warnings.as_array_mut().into_iter().flatten() {
            warning["text"] = json!(self.redact(text(warning, "text")));
        }
    }
}

/// A tile for one repo names it as its scope.
fn unname_scope(view: &mut Value, tile: &DashboardTile, owners: &Owners) {
    let repo = tile.scope.strip_prefix("item:");
    if !repo.is_some_and(|repo| owners.shut(owner_of(repo))) {
        return;
    }
    const ONE: &str = "One repository";
    let label = text(view, "scopeLabel").to_owned();
    if let Some(note) = view["fullNote"].as_str() {
        view["fullNote"] = json!(note.replacen(&format!(": {label}"), &format!(": {ONE}"), 1));
    }
    view["scopeLabel"] = json!(ONE);
}

fn apply_owners(tile: &mut Value, owners: &Owners, source_warnings: &Value) {
    // The owners Detail leaves out of the source's rows, and the group that
    // says so in their place.
    let mut held = serde_json::Map::new();
    let groups = tile["ownerGroups"].as_array_mut().into_iter().flatten();
    for (index, group) in groups.enumerate() {
        let owner = text(group, "owner").to_owned();
        if !owners.mark(group) {
            continue;
        }
        group["rows"] = json!([]);
        group["hidden"] = json!(0);
        group["moreLabel"] = Value::Null;
        if !owners.named {
            group["runningLabel"] = Value::Null;
            for count in group["counts"].as_array_mut().into_iter().flatten() {
                count["value"] = json!("");
            }
        }
        held.insert(owner, json!(index));
    }
    tile["heldOwners"] = Value::Object(held);
    if let Some(rows) = tile["rows"].as_array_mut() {
        rows.retain(|row| !owners.shut(text(row, "owner")));
    }
    owners.redact_all(&mut tile["warnings"]);
    tile["detailWarnings"] = source_warnings.clone();
    owners.redact_all(&mut tile["detailWarnings"]);
}

/// The Repos panel's own payload as a tile's Full view: narrowed to the tile,
/// then [`apply`]'s marks on it.
pub(crate) fn apply_full(
    payload: &mut Value,
    tile: &DashboardTile,
    minimized: &BTreeMap<String, Minimized>,
) {
    let none = Minimized::default();
    // Before the narrowing: the footer is left whole, so it can name an owner
    // the tile keeps no repo of.
    let known = owner_names(&payload["rows"]);
    *payload = crate::tile_scope::scope_payload(tile, payload.take());
    let owners = Owners::of(tile, minimized.get(&tile.id).unwrap_or(&none), &known);
    if let Some(rows) = payload["rows"].as_array_mut() {
        rows.retain(|row| !owners.shut(text(row, "owner")));
    }
    for group in payload["owners"].as_array_mut().into_iter().flatten() {
        if !owners.mark(group) {
            continue;
        }
        group["rowIds"] = json!([]);
        if !owners.named {
            for cell in group["cells"].as_array_mut().into_iter().flatten() {
                cell["text"] = json!("");
            }
        }
    }
    if payload["footer"].is_object() {
        payload["footer"]["text"] = json!(owners.redact(text(&payload["footer"], "text")));
    }
}

/// `repo` (`owner/name`), which is in trouble, is kept unnamed outside the
/// tiles: it is on the dashboard, and every tile there that shows it has its
/// owner minimized or is minimized itself. A hidden tile has no say, and with
/// no tile showing the repo there is nothing minimized to respect. Nor does an
/// open Healthy tile count as showing it: a repo in trouble is not in one.
pub(crate) fn held_back(
    layout: &DashboardLayout,
    minimized: &BTreeMap<String, Minimized>,
    repo: &str,
) -> bool {
    let shut = |t: &&DashboardTile| owner_shut(minimized, t, owner_of(repo));
    let mut showing = layout.tiles.iter().filter(|t| includes(t, repo));
    let mut open = showing.clone().filter(|t| t.scope != "healthy");
    showing.any(|t| shut(&t)) && open.all(|t| shut(&t))
}

/// `owner` is kept unnamed outside the tiles: every visible Repos tile has it
/// minimized and shows nothing of a minimized owner.
fn unnamed_owner(
    layout: &DashboardLayout,
    minimized: &BTreeMap<String, Minimized>,
    owner: &str,
) -> bool {
    let shows = |t: &&DashboardTile| t.source == "ghWorkflows" && !t.hidden;
    let mut tiles = layout.tiles.iter().filter(shows).peekable();
    tiles.peek().is_some()
        && tiles.all(|t| t.minimized_owners == "nothing" && owner_shut(minimized, t, owner))
}

fn owner_shut(minimized: &BTreeMap<String, Minimized>, tile: &DashboardTile, owner: &str) -> bool {
    minimized
        .get(&tile.id)
        .is_some_and(|m| m.tile || m.items.contains(&owner_key(owner)))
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
