//! Narrows one source's panel payload to what a tile's scope keeps, so a tile's
//! Full view shows the tile's rows and nothing else.
//!
//! The kept ids come from `dashboard::scoped_row_ids`, which derives them from
//! `dashboard::source_rows`; each filter here rebuilds the same id `source_rows`
//! gives that row. Only the rows are filtered. Every other key (`trailing`,
//! `stats`, `chips`, `footer`, `freshness`, `message`, `health`, section header
//! counts) is the source-wide total the scope note refers to and is left as is.
//! The exceptions: AI Usage's `trailing` and `claudeToday`, which speak for the
//! rollups and go when the tile does not keep `claude-today`; its `freshness`,
//! `loading` and `message`, which a narrowed tile (any scope but `all` and
//! `attention`) has rebuilt from its own rows by `ai_header`, with `lines` cut to
//! those rows and `rollupsMessage` removed. **A scope picks figures only:** its
//! `footer`, every configured source's `\u{26a0}` warning, is left whole, and
//! shows on every AI Usage tile; and the
//! Repos owner groups (`owners`, `cardOrder`), rebuilt from the kept rows so
//! each owner's header counts exactly the repos under it.
//!
//! **Nothing here writes through `IndexMut`.** `value["key"]` on a `&mut Value`
//! inserts a missing key and turns a `null` into an object, so a runtime whose
//! `agents` was `null` came back as `{"rows": null}` and the OpenClaw panel
//! painted empty AGENTS and CHANNELS sections under its pairing banner. Every
//! write goes through [`field_mut`], and a key that is absent or `null` stays
//! exactly as it was.

use crate::dashboard::{ai_line_in_scope, scoped_empty, scoped_row_ids, CLAUDE_TODAY_ID};
use serde_json::Value;
use std::collections::BTreeSet;
use store::{DashboardLayout, DashboardTile};

pub(crate) const TILE_GONE: &str = "That tile is no longer on the overview.";
pub(crate) const TILE_HIDDEN: &str = "That tile is hidden, so it has no views.";
pub(crate) const TILE_WRONG_SOURCE: &str = "That tile shows something else.";

/// The tile a Full view was asked for, or why it has none. Checked in order:
/// missing, hidden, then a different source.
pub(crate) fn find_tile<'a>(
    layout: &'a DashboardLayout,
    id: &str,
    source: &str,
) -> Result<&'a DashboardTile, &'static str> {
    let tile = layout.tiles.iter().find(|t| t.id == id).ok_or(TILE_GONE)?;
    if tile.hidden {
        return Err(TILE_HIDDEN);
    }
    if tile.source != source {
        return Err(TILE_WRONG_SOURCE);
    }
    Ok(tile)
}

/// `payload` with every item the tile's scope does not keep removed. A tile
/// that keeps everything gets the payload back unchanged; one that keeps
/// nothing gets an empty panel, never the whole list.
pub(crate) fn scope_payload(tile: &DashboardTile, mut payload: Value) -> Value {
    // Before the early return below: a tile that keeps every repo still lays
    // its owners out its own way. Replaced, never added: `repos_view` always
    // carries the key, and nothing here invents one (see the module note).
    if tile.source == "ghWorkflows" {
        if let Some(layout) = field_mut(&mut payload, "layout") {
            *layout = Value::String(tile.repo_layout.clone());
        }
    }
    let Some(kept) = scoped_row_ids(tile, &payload) else {
        return payload;
    };
    // Hosts are cards, filtered (and stamped) by `cockpit_for_tile`.
    let empty = scoped_empty(tile, &payload).filter(|_| tile.source != "hosts");
    match tile.source.as_str() {
        "ghWorkflows" => {
            retain_rows(&mut payload, |v| str_of(v, "repo").to_owned(), &kept);
            if payload.get("owners").is_some() {
                crate::github::attach_owners(&mut payload);
            }
        }
        "ghRunners" => retain_rows(
            &mut payload,
            |v| format!("{}/{}", str_of(v, "org"), str_of(v, "name")),
            &kept,
        ),
        "services" | "sentryCrons" => {
            retain_rows(&mut payload, |v| str_of(v, "id").to_owned(), &kept);
        }
        "containers" => scope_containers(&mut payload, &kept),
        "aiUsage" => scope_ai_usage(&mut payload, &kept, &tile.scope),
        "usage" => scope_groups(&mut payload, "providers", &kept),
        "azureCost" => scope_azure(&mut payload, &kept),
        "actionsBilling" => scope_actions_billing(&mut payload, &kept),
        "openclawAgents" => scope_openclaw(&mut payload, &kept),
        // Hosts are filtered before layout (they are cards, not rows).
        _ => {}
    }
    stamp_empty(&mut payload, empty);
    payload
}

/// Adds the tile's own sentence for a scope that keeps nothing, as `tileEmpty`.
/// Only a payload that is an object takes it, and an absent sentence adds no
/// key (see the module note on writes).
pub(crate) fn stamp_empty(payload: &mut Value, empty: Option<String>) {
    if let (Some(map), Some(sentence)) = (payload.as_object_mut(), empty) {
        map.insert("tileEmpty".into(), Value::String(sentence));
    }
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

/// `container[key]` when `container` is an object holding `key`, never
/// inserting either (see the module note).
fn field_mut<'a>(container: &'a mut Value, key: &str) -> Option<&'a mut Value> {
    container.as_object_mut()?.get_mut(key)
}

/// The array at `container[key]`, if there is one.
fn array_mut<'a>(container: &'a mut Value, key: &str) -> Option<&'a mut Vec<Value>> {
    field_mut(container, key)?.as_array_mut()
}

/// Sets `container[key]` to `null` when the key is there. An absent key stays
/// absent.
fn clear(container: &mut Value, key: &str) {
    if let Some(v) = field_mut(container, key) {
        *v = Value::Null;
    }
}

/// Keeps the entries of `container[key]` whose id is in `kept`. An absent,
/// `null` or non-array key, or a container that is not an object, is left
/// alone.
fn retain_in(
    container: &mut Value,
    key: &str,
    id: impl Fn(&Value) -> String,
    kept: &BTreeSet<String>,
) {
    if let Some(items) = array_mut(container, key) {
        items.retain(|v| kept.contains(&id(v)));
    }
}

fn retain_rows(payload: &mut Value, id: impl Fn(&Value) -> String, kept: &BTreeSet<String>) {
    retain_in(payload, "rows", id, kept);
}

fn has_rows(v: &Value) -> bool {
    v["rows"].as_array().is_some_and(|r| !r.is_empty())
}

fn scope_containers(payload: &mut Value, kept: &BTreeSet<String>) {
    let Some(sections) = array_mut(payload, "sections") else {
        return;
    };
    for section in sections.iter_mut() {
        let host = str_of(section, "host").to_owned();
        retain_in(
            section,
            "rows",
            |v| format!("{host}|{}", str_of(v, "name")),
            kept,
        );
    }
    sections.retain(has_rows);
}

/// Retains the `{group.id}:{label}` rows of each group under `key`, then drops
/// the groups left with none.
fn scope_groups(payload: &mut Value, key: &str, kept: &BTreeSet<String>) {
    let Some(groups) = array_mut(payload, key) else {
        return;
    };
    for group in groups.iter_mut() {
        let gid = str_of(group, "id").to_owned();
        retain_in(
            group,
            "rows",
            |v| format!("{gid}:{}", str_of(v, "label")),
            kept,
        );
    }
    groups.retain(has_rows);
}

/// A plan is kept by its section id, the id `source_rows` gives its row.
fn plan_id(plan: &Value) -> String {
    str_of(plan, "id").to_owned()
}

/// AI Usage keeps each plan and each API spend block by its row id, and the
/// rollups by `claude-today`. The vendor scopes (`anthropic`, `openai`) and the
/// block scopes (`plans`, `claude`) were already turned into ids by
/// `source_rows`, so this never reads a scope.
fn scope_ai_usage(payload: &mut Value, kept: &BTreeSet<String>, scope: &str) {
    retain_in(payload, "plans", plan_id, kept);
    retain_in(payload, "apis", plan_id, kept);
    // The scope picks figures only. `footer` (every row's warning) is left as the
    // whole tile has it; `freshness`, `loading` and the body `message` are the
    // scope's rows' alone, and so is what the payload carries per row: `lines` is
    // cut to those rows and `rollupsMessage` is gone.
    let narrowed = if let Some(header) = ai_header(payload, scope) {
        if let Some(map) = payload.as_object_mut() {
            map.insert("freshness".into(), header.freshness);
            map.insert("loading".into(), Value::Bool(header.loading));
            map.insert("message".into(), header.message);
            map.remove("rollupsMessage");
        }
        if let Some(lines) = array_mut(payload, "lines") {
            lines.retain(|l| ai_line_in_scope(str_of(l, "id"), scope));
        }
        true
    } else {
        false
    };
    // The rollups, their projects and their heading are the `claude-today`
    // row's, kept or dropped together. Matched exactly: `claude-plan` also
    // starts with `claude-`, and a plans-only tile once kept the projects.
    if kept.contains(CLAUDE_TODAY_ID) {
        return;
    }
    if let Some(windows) = array_mut(payload, "windows") {
        windows.clear();
    }
    if let Some(map) = payload.as_object_mut() {
        map.remove("projects");
        map.remove("machineHeading");
    }
    // The header's Claude Code figure is the row's too: a tile that does not
    // keep the row must not still name this machine's Claude usage.
    clear_text(payload, "trailing");
    clear_text(payload, "claudeToday");
    // A narrowed tile's `message` was rebuilt above. An `attention` tile keeps the
    // whole tile's, which speaks for the rollups this tile left out: with nothing
    // else on the panel it stays, or a Full view that keeps no row is blank.
    if narrowed {
        return;
    }
    let shows_a_block = ["plans", "apis"]
        .into_iter()
        .any(|key| array_mut(payload, key).is_some_and(|rows| !rows.is_empty()));
    if shows_a_block {
        clear(payload, "message");
    }
}

/// What a narrowed AI Usage tile rebuilds from its own rows. `None` for `all`
/// and `attention`, which keep the whole-tile values, and for a payload carrying
/// no `lines` (a setup or error state).
///
/// **A tile's scope picks only which figures it shows.** Every `\u{26a0}` warning
/// from a configured AI source (every plan card, a host's included; both Admin keys; both Copilot billing halves; the Claude Code logs,
/// and a key the credential store would not read) shows on every AI Usage tile,
/// named by `section_name` (the id only scopes it): the payload's `footer` and an overview card's `\u{26a0}`
/// entry are the whole tile's, whatever the scope. Only three things follow
/// the scope's **relevant rows** (`ai_line_in_scope`), never another vendor's:
/// `freshness` (the kept rows' clocks, merged as the whole tile's are),
/// `loading` (a relevant row loading, or a relevant key unread), and the body
/// `message`, which is, in order: (1) the loading line if a relevant key is
/// unread, else (2) the rollups' own line (`rollupsMessage`, such as "reading
/// logs\u{2026}") when the Claude Code logs are relevant and on but have no data yet
/// (both are said even beside a kept plan with content), else, only when no
/// relevant part is on, (3) `settings::not_set_up_message` for each vendor with
/// a relevant part off (every relevant key read and absent), or
/// `settings::awaiting_hosts_message` for one whose plan a host may yet report
/// (a relevant line's `awaiting`), else (4) none. A
/// key's failure is never the message: it is said once, as its warning. The
/// whole-tile "No AI usage yet" sentence is never used here. An overview card
/// takes its clock entry from `freshness`, so the card and the Full view match.
pub(crate) struct AiHeader {
    pub freshness: Value,
    pub loading: bool,
    pub message: Value,
}

pub(crate) fn ai_header(inputs: &Value, scope: &str) -> Option<AiHeader> {
    if matches!(scope, "all" | "attention") {
        return None;
    }
    let lines = inputs["lines"].as_array()?;
    let mine: Vec<&Value> = lines
        .iter()
        .filter(|l| ai_line_in_scope(str_of(l, "id"), scope))
        .collect();
    let segments = |key: &str| -> Vec<Value> { mine.iter().map(|l| l[key].clone()).collect() };
    let rollups_on = mine
        .iter()
        .any(|l| l["on"] == true && str_of(l, "id") == CLAUDE_TODAY_ID);
    let message = if mine.is_empty() {
        Value::Null
    } else if mine.iter().any(|l| l["undecided"] == true) {
        crate::usage::state_message(crate::usage::PROVIDERS_LOADING_MESSAGE)
    } else if rollups_on && !inputs["rollupsMessage"].is_null() {
        inputs["rollupsMessage"].clone()
    } else if mine
        .iter()
        .any(|l| l["on"] == true || l["unreadable"] == true)
    {
        // Something to show, or a key that is not known to be absent: its
        // failure is its warning, not a sentence here.
        Value::Null
    } else {
        // Every relevant part is off and its key, if it has one, was read and is
        // absent: name only the vendors of those parts, in body order.
        // A vendor whose plan a host may yet report is not known to be absent.
        let mut vendors: Vec<(&'static str, Option<&str>)> = Vec::new();
        for l in &mine {
            let Some(vendor) = crate::dashboard::vendor_of(str_of(l, "id")) else {
                continue;
            };
            let awaiting = l["awaiting"].as_str();
            match vendors.iter_mut().find(|(v, _)| *v == vendor) {
                Some((_, hosts)) => *hosts = hosts.or(awaiting),
                None => vendors.push((vendor, awaiting)),
            }
        }
        let sentences: Vec<String> = vendors
            .iter()
            .map(|(vendor, awaiting)| {
                let title = crate::dashboard::vendor_title(vendor);
                match awaiting {
                    Some(hosts) => crate::settings::awaiting_hosts_message(title, hosts),
                    None => crate::settings::not_set_up_message(title),
                }
            })
            .collect();
        crate::usage::state_message(&sentences.join(" "))
    };
    Some(AiHeader {
        freshness: crate::panel::merged_freshness(&segments("clock")),
        loading: mine.iter().any(|l| l["loading"] == true),
        message,
    })
}

/// Sets `container[key]` to `""` when the key is a string. Anything else, and
/// an absent key, stays as it was (see the module note).
fn clear_text(container: &mut Value, key: &str) {
    if let Some(v) = field_mut(container, key).filter(|v| v.is_string()) {
        *v = Value::String(String::new());
    }
}

fn scope_azure(payload: &mut Value, kept: &BTreeSet<String>) {
    if !kept.contains("mtd") {
        clear(payload, "headline");
    }
    retain_in(
        payload,
        "stats",
        |v| format!("cost-{}", str_of(v, "label")),
        kept,
    );
    if !kept.contains("budget") {
        clear(payload, "budget");
    }
}

/// The rows `source_rows` builds for Actions billing are `mtd`, one `stat-…` per
/// stat, `budget` (the bar, or the note that there is no budget) and one per
/// tripped or unjudged Billing alerts rule. The
/// breakdowns, the report's lag and the message stay: they describe the whole
/// panel and have no row of their own.
fn scope_actions_billing(payload: &mut Value, kept: &BTreeSet<String>) {
    if !kept.contains("mtd") {
        clear(payload, "headline");
    }
    retain_in(
        payload,
        "stats",
        |v| format!("stat-{}", str_of(v, "label")),
        kept,
    );
    // The rule rows (#770) are each a row of their own, by their payload id.
    retain_in(payload, "alerts", |v| str_of(v, "id").to_owned(), kept);
    if !kept.contains("budget") {
        clear(payload, "budget");
        clear(payload, "budgetNote");
    }
    // The trend (#771) is not a row anyone can pick, so a tile that picked
    // rows does not show it. Only a tile that keeps everything does.
    clear(payload, "trend");
    clear(payload, "trendNote");
}

fn scope_openclaw(payload: &mut Value, kept: &BTreeSet<String>) {
    let Some(runtimes) = array_mut(payload, "runtimes") else {
        return;
    };
    for runtime in runtimes.iter_mut() {
        let rid = str_of(runtime, "id").to_owned();
        // A runtime that is pairing or erroring has `agents: null` and
        // `channels: null`, and `openclaw.js` reads a non-null one as a section
        // to paint: they must stay `null`.
        for (key, kind) in [("agents", "agent"), ("channels", "channel")] {
            if let Some(section) = field_mut(runtime, key) {
                retain_in(
                    section,
                    "rows",
                    |v| format!("{rid}:{kind}:{}", str_of(v, "id")),
                    kept,
                );
            }
        }
        for key in ["connection", "hint", "pairing", "cron"] {
            if !kept.contains(&format!("{rid}-{key}")) {
                clear(runtime, key);
            }
        }
    }
    runtimes.retain(|r| {
        has_rows(&r["agents"])
            || has_rows(&r["channels"])
            || ["connection", "hint", "pairing", "cron"]
                .iter()
                .any(|k| !r[*k].is_null())
    });
}

#[cfg(test)]
mod tests;
