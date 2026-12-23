//! Compact views over the same readings as the detailed panels. This module
//! owns scope, severity, truncation, and copy; the webview only arranges them.
//! Attention is computed once per source, before tile visibility or filtering.

use serde_json::{json, Value};
use std::collections::BTreeSet;
use store::dashboard::{TileRangeField, TileReadError};
use store::settings::{CORE_ROW_SPAN_RANGE, DEFAULT_CORE_ROW_SPAN, ROW_GAP_PX_RANGE};
use store::{DashboardLayout, DashboardTile, HostOverflowMode};
use viewmodel::card;
use viewmodel::cockpit::SPACING;
use viewmodel::color;

/// What the page says when `dashboard_view` itself cannot be read. The failed
/// call has no words of its own, so the sentence rides the `cockpit` payload
/// (`overviewLoadFailed`), which is a different command. It names what failed
/// and nothing else: no panel is promised as a substitute.
pub const OVERVIEW_LOAD_FAILED: &str = "Could not load the overview.";

/// What the overview says when the `cockpit` call fails. That call feeds the
/// Machines Full view's host cards and nothing on the overview, which reads its
/// own rows; the overview stays up and this is its `labels.cockpitFailed`.
pub const COCKPIT_LOAD_FAILED: &str = "Could not load the machine cards for the Full view.";

/// What a tile's Full view says in place of its loading line when the backend
/// refuses the tile's read (`tile_from_store`: the tile is gone, hidden or of
/// another source). No panel renderer paints a failure, so the body stays
/// hidden and this is its `labels.tileReadFailed`, beside `cockpitFailed`,
/// which is Machines' own. Both are dashboard labels, not `crates/fault`
/// words: neither is a vendor's failure (#656).
pub const TILE_READ_FAILED: &str = "Could not read this tile\u{2019}s data for the Full view.";

pub const SOURCES: [(&str, &str); 11] = [
    ("hosts", "Machines"),
    ("ghWorkflows", "GitHub Repos"),
    ("ghRunners", "GitHub Runners"),
    ("services", "Service Health"),
    ("sentryCrons", "Sentry Crons"),
    ("containers", "Containers / VMs"),
    ("aiUsage", "AI Usage"),
    ("usage", "Usage"),
    ("azureCost", "Azure Cost"),
    ("actionsBilling", "Actions billing"),
    ("openclawAgents", "OpenClaw"),
];

// Preserve brand/acronym casing, but capitalize every word in saved custom
// titles as well as defaults. Presentation only: never rewrite stored names.
pub(crate) fn title_case(title: &str) -> String {
    let mut start = true;
    title
        .chars()
        .flat_map(|c| {
            let upper = start;
            start = c.is_whitespace();
            if upper {
                c.to_uppercase().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect()
}

/// The overview a store that never configured one shows. The shape is the
/// store's (`DashboardLayout::shipped`, which the upgrade copy also needs); the
/// titles are `SOURCES`', and a test keeps the two equal.
pub fn default_layout() -> DashboardLayout {
    DashboardLayout::shipped()
}

/// `layout` with a tile of `source` appended, sized like Add a tile's draft, or
/// `None` when it already has one. A hidden tile counts: the operator hid it,
/// and a second one would undo that.
pub fn with_source_tile(layout: &DashboardLayout, source: &str) -> Option<DashboardLayout> {
    if layout.tiles.iter().any(|tile| tile.source == source) {
        return None;
    }
    let title = SOURCES
        .iter()
        .find(|(id, _)| *id == source)
        .map_or(source, |(_, title)| *title);
    let taken = |id: &str| layout.tiles.iter().any(|tile| tile.id == id);
    let id = (1..)
        .map(|n| format!("added-{source}-{n}"))
        .find(|id| !taken(id))
        .expect("an unbounded range holds a free id");
    let mut tile = DashboardTile::new(id, source, title, "all");
    if source == "hosts" {
        tile.width = "medium".into();
    }
    let mut next = layout.clone();
    next.tiles.push(tile);
    Some(next)
}

/// `layout` without the tiles whose ids are in `ids`, or `None` when it has none
/// of them: the inverse of [`with_source_tile`]. A hidden tile goes like any
/// other. The caller says which tiles may go; this only takes them out.
pub fn without_tiles(layout: &DashboardLayout, ids: &[String]) -> Option<DashboardLayout> {
    let mut next = layout.clone();
    next.tiles.retain(|tile| !ids.contains(&tile.id));
    (next.tiles.len() != layout.tiles.len()).then_some(next)
}

/// The most tiles an edit may leave a dashboard with.
pub const MAX_TILES: usize = 48;

/// Refuses an edit that grows a dashboard past [`MAX_TILES`].
///
/// A check on the edit rather than on the layout: the upgrade that splits a
/// Usage tile never drops one to fit, so a full dashboard can land past the
/// limit, and a layout check would then refuse every later save, including the
/// removal that gets it back under.
pub fn check_tile_count(saved: usize, edited: usize) -> Result<(), String> {
    if edited > MAX_TILES && edited > saved {
        return Err(format!("A dashboard can contain up to {MAX_TILES} tiles."));
    }
    Ok(())
}

/// Reject the entire edit rather than silently broadening an invalid scope or
/// dropping a tile. Unknown resource IDs remain valid, so a disconnected or
/// removed resource does not turn its tile into an unfiltered one.
pub fn validate(layout: &DashboardLayout) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    for tile in &layout.tiles {
        if tile.id.is_empty()
            || tile.id.len() > 80
            || !tile
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || !ids.insert(&tile.id)
        {
            return Err("Every tile needs its own valid identity.".into());
        }
        if !SOURCES.iter().any(|(id, _)| *id == tile.source) {
            return Err("That tile type is not supported.".into());
        }
        if tile.title.trim().is_empty()
            || tile.title.chars().count() > 64
            || tile.title.chars().any(char::is_control)
        {
            return Err("Use a tile name between 1 and 64 characters.".into());
        }
        if !["summary", "detailed"].contains(&tile.presentation.as_str())
            || DashboardTile::normalize_width(&tile.width).is_none()
            || tile.widths.iter().any(|(bp, w)| {
                !["compact", "standard", "wide"].contains(&bp.as_str())
                    || DashboardTile::normalize_width(w).is_none()
            })
        {
            return Err("Choose one of the supported tile sizes and presentations.".into());
        }
        validate_view_settings(tile)?;
        let fixed = fixed_scopes(&tile.source)
            .iter()
            .any(|(v, _)| *v == tile.scope);
        if !["auto", "5", "10", "20", "50", "all"].contains(&tile.row_limit.as_str())
            || !["name", "issues", "ready", "prs", "dependabot", "status"]
                .contains(&tile.sort_by.as_str())
            || !["list", "grouped"].contains(&tile.runner_view.as_str())
            || (tile.runner_view == "grouped" && tile.source != "ghRunners")
            || (!tile.show_disk && tile.source != "hosts")
            || (!tile.selected_repos.is_empty() && tile.source != "ghWorkflows")
            || tile.selected_repos.len() > 1000
            || tile
                .selected_repos
                .iter()
                .any(|id| id.is_empty() || id.len() > 512 || id.chars().any(char::is_control))
        {
            return Err("Choose supported row, repository and runner display options.".into());
        }
        let resource = tile.scope.strip_prefix("item:").is_some_and(|id| {
            !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control)
        });
        if !fixed && !resource {
            return Err("Choose a supported scope for this tile.".into());
        }
    }
    Ok(())
}

/// The per-view options a tile carries (#647). Refused rather than clamped, so
/// an edit no picker can produce is told so. In a hand-edited `store.json` a
/// `coreRowSpan` or `rowGapPx` that serde reads as a `u8` is clamped into
/// range on read instead (`DashboardTile`'s `read_ranged`), `null` reads the
/// default, and anything else fails the store's parse.
fn validate_view_settings(tile: &DashboardTile) -> Result<(), String> {
    let hosts = tile.source == "hosts";
    if !CORE_ROW_SPAN_RANGE.contains(&tile.core_row_span)
        || (!hosts && tile.core_row_span != DEFAULT_CORE_ROW_SPAN)
    {
        return Err(core_rows_refusal());
    }
    if !hosts && tile.host_overflow != HostOverflowMode::Stack {
        return Err("Only a Machines tile chooses how host cards overflow.".into());
    }
    if !ROW_GAP_PX_RANGE.contains(&tile.row_gap_px) {
        return Err(row_gap_refusal());
    }
    let table_or_list = |value: &str| ["table", "list"].contains(&value);
    if !table_or_list(&tile.detail_view) || !table_or_list(&tile.runner_full_view) {
        return Err("Choose Table or List for a view.".into());
    }
    if tile.source != "ghRunners" && tile.runner_full_view != "table" {
        return Err("Only a GitHub Runners tile has a Full view of its own to lay out.".into());
    }
    // Cards is every tile's default, so only a Repos tile may hold anything
    // else — and only one of the two layouts its views can paint.
    if !REPO_LAYOUTS.contains(&tile.repo_layout.as_str())
        || (tile.source != "ghWorkflows" && tile.repo_layout != REPO_LAYOUTS[0])
    {
        return Err("Choose Cards or Sections for a GitHub Repos tile.".into());
    }
    Ok(())
}

/// A GitHub Repos tile's two layouts, the default first.
const REPO_LAYOUTS: [&str; 2] = ["cards", "sections"];

/// The tile "Add tile" starts from for `source`: `DashboardTile::new`'s defaults,
/// the scope the source opens on, and Machines one width wider. One source of
/// every default, so a field added to the tile cannot be forgotten here.
fn default_tile(source: &str, title: &str) -> Value {
    let scope = if source == "sentryCrons" {
        "active"
    } else {
        "all"
    };
    let mut tile = DashboardTile::new("draft", source, title, scope);
    if source == "hosts" {
        tile.width = "medium".into();
    }
    serde_json::to_value(&tile).expect("a tile serialises")
}

fn tile_row_span_refusal() -> String {
    "Choose 1 or 2 rows for a tile\u{2019}s height.".into()
}

fn core_rows_refusal() -> String {
    "Choose between 1 and 4 CPU core rows, on a Machines tile.".into()
}

fn row_gap_refusal() -> String {
    format!(
        "Choose a row spacing between {} and {} px.",
        ROW_GAP_PX_RANGE.start(),
        ROW_GAP_PX_RANGE.end()
    )
}

/// Reads a layout arriving over IPC (`dashboard_save`). The strict read, which
/// refuses an out-of-range view setting instead of clamping it as a hand-edited
/// `store.json` is, lives in `crates/store` (`DashboardLayout::from_ipc_value`);
/// this only words the refusal, and [`validate`] checks the rest.
pub fn layout_from_ipc(raw: Value) -> Result<DashboardLayout, String> {
    DashboardLayout::from_ipc_value(raw).map_err(|e| match e {
        TileReadError::OutOfRange(TileRangeField::RowSpan) => tile_row_span_refusal(),
        TileReadError::OutOfRange(TileRangeField::CoreRowSpan) => core_rows_refusal(),
        TileReadError::OutOfRange(TileRangeField::RowGapPx) => row_gap_refusal(),
        TileReadError::Unreadable => "That dashboard edit could not be read.".to_string(),
    })
}

fn fixed_scopes(source: &str) -> Vec<(&'static str, &'static str)> {
    let mut choices = vec![("all", "All resources"), ("attention", "Needs Attention")];
    match source {
        "hosts" => choices.extend([("local", "This machine"), ("remote", "Remote Machines")]),
        "ghWorkflows" => choices.push(("healthy", "Healthy repos")),
        "ghRunners" => choices.extend([
            ("MACOS", "macOS runners"),
            ("LINUX", "Linux Runners"),
            ("WINDOWS", "Windows runners"),
        ]),
        "sentryCrons" => choices.push(("active", "Active issues")),
        "aiUsage" => choices.extend([
            ("plans", "Subscription plans"),
            ("claude", crate::usage::CLAUDE_CODE_LABEL),
            ("anthropic", "Anthropic"),
            ("openai", "OpenAI"),
            ("copilot", "GitHub Copilot"),
            ("antigravity", "Google Antigravity"),
        ]),
        _ => (),
    }
    choices
}

fn string<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}
fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map(Vec::as_slice).unwrap_or_default()
}
fn red(v: &Value) -> bool {
    v.as_str() == Some(color::hex(color::RED).as_str())
}
fn amber(v: &Value) -> bool {
    v.as_str() == Some(color::hex(color::AMBER).as_str())
}
fn tint(v: &Value) -> Value {
    if v.is_string() {
        v.clone()
    } else {
        json!(color::hex(color::MUTED))
    }
}
/// The AI Usage tile's one row for this machine's Claude Code rollups. Its Full
/// view keeps the panel's token counts, projects and heading with it.
pub(crate) const CLAUDE_TODAY_ID: &str = "claude-today";

/// The AI Usage plan rows, in body order: the rows the `plans` scope speaks for.
pub(crate) const PLAN_ROW_IDS: [&str; 4] = [
    crate::plan_usage::CLAUDE_ID,
    crate::plan_usage::CODEX_ID,
    crate::usage::COPILOT_PLAN_ID,
    crate::plan_usage::ANTIGRAVITY_ID,
];

/// The AI Usage rows, in body order. Its plans are [`PLAN_ROW_IDS`], indexed in
/// because a const array cannot splice one in;
/// `plan_row_ids_lead_the_ai_rows` fails if the two drift.
pub(crate) const AI_ROW_IDS: [&str; 9] = [
    PLAN_ROW_IDS[0],
    PLAN_ROW_IDS[1],
    PLAN_ROW_IDS[2],
    PLAN_ROW_IDS[3],
    crate::usage::ANTHROPIC_API_ID,
    crate::usage::OPENAI_API_ID,
    crate::usage::COPILOT_ORG_ID,
    crate::usage::COPILOT_PERSONAL_ID,
    CLAUDE_TODAY_ID,
];

/// The rows an AI Usage scope speaks for, which decide whose header lines,
/// loading and setup sentence a tile carries. Derived from the scope and not
/// from the rows that exist, because a row that is not there yet (a key still
/// unread) is exactly what holds a tile loading. `attention` and `all` speak
/// for every row; an unknown `item:` speaks for none. One plan card
/// (`item:claude-plan:…`) is not a row here: [`ai_line_in_scope`] knows it.
fn ai_scope_rows(scope: &str) -> Vec<&'static str> {
    use crate::usage::{COPILOT_ORG_ID, COPILOT_PERSONAL_ID, COPILOT_PLAN_ID};
    let vendor = |v: &str| {
        AI_ROW_IDS
            .into_iter()
            .filter(|id| vendor_of(id) == Some(v))
            .collect()
    };
    match scope {
        // The Copilot card is a plan, and it carries both billing halves, so
        // their sources speak for it too.
        "plans" => PLAN_ROW_IDS
            .into_iter()
            .chain([COPILOT_ORG_ID, COPILOT_PERSONAL_ID])
            .collect(),
        "claude" => vec![CLAUDE_TODAY_ID],
        "anthropic" => vendor("anthropic"),
        "openai" => vendor("openai"),
        "copilot" => vendor("copilot"),
        "antigravity" => vendor("antigravity"),
        other => match other.strip_prefix("item:") {
            // The one Copilot card carries both billing halves, so all three
            // of its sources speak for it.
            Some(COPILOT_PLAN_ID) => vendor("copilot"),
            Some(id) => AI_ROW_IDS.into_iter().filter(|row| *row == id).collect(),
            None => AI_ROW_IDS.to_vec(),
        },
    }
}

/// Whether an AI Usage tile scoped to `scope` speaks for the line `line_id`. A
/// plan card's line answers to every scope its provider's row does, and to its
/// own `item:`.
pub(crate) fn ai_line_in_scope(line_id: &str, scope: &str) -> bool {
    let row = plan_row_id(line_id);
    scope.strip_prefix("item:") == Some(line_id) || ai_scope_rows(scope).contains(&row)
}

/// The plan row a card belongs to (`claude-plan` for `claude-plan:…`). Any other
/// id is its own row.
fn plan_row_id(id: &str) -> &str {
    match crate::plan_usage::from_section_id(id) {
        Some(provider) => crate::plan_usage::section_id(provider),
        None => id,
    }
}

/// The vendor scope (`anthropic`, `openai`, `copilot`, or `antigravity`) an AI
/// Usage row answers to, beside the block scopes `plans` and `claude`. Plan
/// rows come from [`crate::plan_usage::meta`]; a row id this does not know (a
/// saved `item:` for a source no longer there) belongs to no vendor.
pub(crate) fn vendor_of(row_id: &str) -> Option<&'static str> {
    use crate::usage::{
        ANTHROPIC_API_ID, COPILOT_ORG_ID, COPILOT_PERSONAL_ID, COPILOT_PLAN_ID, OPENAI_API_ID,
    };
    if let Some(provider) = crate::plan_usage::from_section_id(row_id) {
        return Some(crate::plan_usage::meta(provider).vendor_scope);
    }
    match row_id {
        ANTHROPIC_API_ID | CLAUDE_TODAY_ID => Some("anthropic"),
        OPENAI_API_ID => Some("openai"),
        COPILOT_ORG_ID | COPILOT_PERSONAL_ID | COPILOT_PLAN_ID => Some("copilot"),
        _ => None,
    }
}

/// The Settings → Sources title for an AI Usage vendor scope (`anthropic`,
/// `openai`, `copilot`, or `antigravity`). Plan vendors come from
/// [`crate::plan_usage::meta`].
pub(crate) fn vendor_title(vendor: &str) -> &'static str {
    if let Some(provider) = subscription::Provider::ALL
        .into_iter()
        .find(|p| crate::plan_usage::meta(*p).vendor_scope == vendor)
    {
        return crate::plan_usage::meta(provider).settings_title;
    }
    match vendor {
        "copilot" => crate::settings::COPILOT_TITLE,
        _ => crate::settings::OPENAI_TITLE,
    }
}

fn row(id: &str, label: &str, value: &str, color: Value, attention: bool) -> Value {
    json!({"id": id, "label": label, "value": value, "color": color, "valueColor": color, "attention": attention, "detail": "", "scopes": [], "metrics": [], "url": null})
}
fn add_scope(row: &mut Value, scope: &str) {
    row["scopes"]
        .as_array_mut()
        .expect("row scopes")
        .push(json!(scope));
}
fn field(label: &str, value: &Value) -> Value {
    json!({"label":label, "value":value, "fraction":null})
}

/// Which volume the Machines tile's Disk strip stands for: the fullest one the
/// operator has not hidden. The card lists volumes fullest-first, with an
/// unmeasurable one last, so that is the first — the volume closest to filling
/// up, and the same one the status line names when it warns.
fn disk_volume(volumes: &[Value]) -> Option<&Value> {
    volumes.first()
}

fn host_rows(p: &Value) -> Vec<Value> {
    list(p, "hosts")
        .iter()
        .map(|h| {
            let name = h["hostName"]
                .as_str()
                .or(h["error"]["hostName"].as_str())
                .unwrap_or("Machine");
            let connection = string(&h["connection"], "state");
            let pending = connection == "connecting";
            let down = !h["error"].is_null();
            let problem = !pending && (down || connection != "live");
            let volumes = list(h, "volumes");
            let volume_warning = volumes
                .iter()
                .find(|v| red(&v["tint"]))
                .or_else(|| volumes.iter().find(|v| amber(&v["tint"])));
            let metric_colors = [&h["cpuValueColor"], &h["memValueColor"], &h["thermalColor"]];
            let metric_warning = metric_colors.iter().any(|v| red(v) || amber(v));
            // Acknowledgement affects only this metric's warning. Actual colours
            // remain visible; critical and unrelated problems always demand attention.
            let metric_attention = [
                (&h["cpuValueColor"], h["cpuWarningAcknowledged"] == true),
                (&h["memValueColor"], h["memWarningAcknowledged"] == true),
                (&h["thermalColor"], false),
            ].iter().any(|(color, acknowledged)| red(color) || (amber(color) && !acknowledged));
            let thermal_badge = Some(&h["thermalColor"])
                .filter(|v| red(v) || amber(v))
                .and_then(|_| h["thermalText"].as_str())
                .filter(|t| !t.is_empty());
            let status = if pending {
                "Connecting".to_owned()
            } else if down {
                // The pairing failures (#448) are their own states: the machine
                // answered, and "Unreachable" sends the operator to the
                // network for a problem that is the certificate.
                match pairing_kind(h) {
                    Some(card::ERROR_KIND_CERTIFICATE_CHANGED) => "Cert changed",
                    Some(card::ERROR_KIND_NO_TLS) => "No TLS",
                    Some(card::ERROR_KIND_PLAIN_HTTP_REFUSED) => "Not paired",
                    _ => "Unreachable",
                }
                .to_owned()
            } else if problem {
                "Stale / unavailable".into()
            } else if let Some(v) = volume_warning {
                v["fraction"].as_f64().map_or_else(
                    || format!("{} · check disk space", string(v, "mount")),
                    |fraction| format!("{} at {:.0}%", string(v, "mount"), fraction * 100.0),
                )
            } else if let Some(badge) = thermal_badge {
                // A CPU/RAM breach keeps reading "Connected": the meters already
                // carry it. Thermal state is on no meter, so the word names it.
                format!("Thermal: {badge}")
            } else {
                "Connected".into()
            };
            let mut r = row(
                string(h, "id"),
                name,
                &status,
                if problem || pending {
                    tint(&h["connection"]["color"])
                } else if metric_colors.iter().any(|v| red(v)) {
                    json!(color::hex(color::RED))
                } else if let Some(v) = volume_warning {
                    tint(&v["tint"])
                } else if metric_warning {
                    json!(color::hex(color::AMBER))
                } else {
                    tint(&h["connection"]["color"])
                },
                problem || volume_warning.is_some() || metric_attention,
            );
            add_scope(
                &mut r,
                if h["id"] == "local" {
                    "local"
                } else {
                    "remote"
                },
            );
            r["detail"] = json!(if down {
                string(&h["error"], "message").to_owned()
            } else {
                [string(h, "cpuModel"), string(&h["connection"], "message")]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ")
            });
            // Keep the same reading slots through connection transitions. Unknown
            // values preserve the layout without presenting old data as current.
            // An absent thermal badge is an empty string on a host card.
            // Detail fields use null so both Table and List display `—`.
            let reading = |key: &str| {
                if down || h[key].as_str() == Some("") {
                    &Value::Null
                } else {
                    &h[key]
                }
            };
            // Layout B: CPU · RAM over GPU · GPU memory, then one full-width
            // Disk strip. GPU memory and Disk keep a fixed `header` for Detail's
            // columns while their tile label names what they are: the
            // volume's mount on the strip. GPU memory always reads VRAM; on
            // Apple Silicon a tooltip on it and on RAM says the two are one pool.
            let disk = (!down).then(|| disk_volume(list(h, "volumes"))).flatten();
            let disk_measured = disk.filter(|v| string(v, "percent") != card::UNKNOWN);
            r["metrics"] = json!([
                field("CPU", reading("cpuValue")),
                field("RAM", reading("memValue")),
                field("GPU", reading("gpuValue")),
                field("VRAM", reading("vramValue")),
                field(disk.map_or("Disk", |v| string(v, "mount")), &disk.map_or(Value::Null, |v| v["percent"].clone())),
            ]);
            r["metrics"][3]["header"] = json!("GPU mem");
            if h["unifiedMemory"] == true {
                for index in [1, 3] {
                    r["metrics"][index]["title"] = json!(UNIFIED_MEMORY_TITLE);
                }
            }
            r["metrics"][4]["header"] = json!("Disk");
            r["metrics"][4]["span"] = json!("full");
            if let Some(v) = disk {
                // The tile's Hide control names the volume by this, never by
                // the label it happens to share.
                r["metrics"][4]["mount"] = v["mount"].clone();
                r["metrics"][4]["title"] = json!(format!("{} · {}", string(v, "mount"), string(v, "detail")));
            }
            if let Some(v) = disk_measured {
                r["metrics"][4]["fraction"] = v["fraction"].clone();
                r["metrics"][4]["color"] = v["tint"].clone();
            }
            for (index, metric, label, tint, preference) in [
                (0, "cpu", "CPU", "cpuValueColor", "cpuWarningAcknowledged"),
                (1, "ram", "RAM", "memValueColor", "memWarningAcknowledged"),
            ] {
                let acknowledged = h[preference] == true;
                let warning = !down && amber(&h[tint]);
                let critical = !down && red(&h[tint]);
                r["metrics"][index]["acknowledgement"] = json!({
                    "metric": metric,
                    "acknowledged": acknowledged,
                    "available": acknowledged || warning,
                    "badge": if acknowledged && warning { "Acknowledged" } else { "" },
                    "actionLabel": if acknowledged { format!("Clear {label} acknowledgement") } else { format!("Acknowledge {label} warning") },
                    "help": if acknowledged && critical {
                        format!("{label} is critical and needs attention. Only warnings are acknowledged.")
                    } else if acknowledged {
                        format!("{label} warnings acknowledged until cleared; critical alerts remain enabled.")
                    } else {
                        format!("Acknowledge this machine's {label} warnings until cleared. Critical alerts remain enabled.")
                    },
                });
            }
            if !down {
                for (index, fraction, color) in [
                    (0, "cpuFraction", "cpuValueColor"),
                    (1, "memFraction", "memValueColor"),
                    (2, "gpuFraction", "gpuValueColor"),
                    (3, "vramFraction", "gpuValueColor"),
                ] {
                    r["metrics"][index]["fraction"] = h[fraction].clone();
                    r["metrics"][index]["color"] = h[color].clone();
                }
            }
            r["details"] = json!([
                field("Disk read", reading("diskRead")),
                field("Disk write", reading("diskWrite")),
                field("Network down", reading("netDown")),
                field("Network up", reading("netUp")),
                field("Thermal", reading("thermalText")),
            ]);
            if !down {
                let mut volumes = list(h, "volumes").to_vec();
                volumes.sort_by(|a, b| string(a, "mount").cmp(string(b, "mount")));
                r["volumes"] = json!(volumes);
            }
            // Listed even while the machine is down: undoing a hide must not
            // wait for the host to answer.
            r["hiddenVolumes"] = h["hiddenVolumes"].as_array().map_or_else(|| json!([]), |m| json!(m));
            r
        })
        .collect()
}

/// A card's pairing failure (#448), if that is what its `error` is: the
/// `error.kind` tag `main.rs` sets from the typed `AgentError` — never
/// recovered from the sentence.
fn pairing_kind(h: &Value) -> Option<&str> {
    h["error"]["kind"].as_str().filter(|k| {
        matches!(
            *k,
            card::ERROR_KIND_CERTIFICATE_CHANGED
                | card::ERROR_KIND_NO_TLS
                | card::ERROR_KIND_PLAIN_HTTP_REFUSED
        )
    })
}

/// True when every **remote** host card is down in the same frame: at least
/// two remote cards (the local card, `"id": "local"`, never counts), each
/// carrying the non-null `error` that `host_rows`' own `down` test reads
/// (`down` above), and none still `connecting`. A single down remote is
/// exactly what that card's own `Unreachable` status already says — this is
/// a distinct, stronger claim, so it takes at least two before it fires.
///
/// **A host whose failure is its pairing does not count as down here** (#448):
/// a certificate that is not the pinned one, or a pinned host answering plain
/// HTTP, means the machine *answered*; and an unpaired host the cockpit refused
/// to send its token to over plain HTTP (#449) was never dialled at all, so
/// nothing was learned about the network from it. The hint asks whether this machine's
/// network or VPN is up, and for those hosts the honest answer is "yes" — so
/// counting them would send the operator to check a VPN that is fine. Since
/// the hint claims *every* remote is unreachable, one such host also silences
/// it: the claim would be false. Each of those cards says its own state.
///
/// Pure over the payload and recomputed every frame: nothing is carried
/// forward, so this clears on the very next frame in which any remote host
/// answers, same as every other reading here.
fn all_remote_hosts_unreachable(p: &Value) -> bool {
    let remotes: Vec<&Value> = list(p, "hosts")
        .iter()
        .filter(|h| h["id"] != "local")
        .collect();
    remotes.len() >= 2
        && remotes.iter().all(|h| {
            !h["error"].is_null()
                && pairing_kind(h).is_none()
                && string(&h["connection"], "state") != "connecting"
        })
}

/// The tooltip on a Machines tile's RAM and VRAM meters where the producer
/// said the GPU's memory is system RAM: on Apple Silicon the two meters read
/// one pool, and VRAM is part of the RAM figure beside it.
const UNIFIED_MEMORY_TITLE: &str =
    "Unified memory: the CPU and GPU share one pool, so VRAM is part of RAM";

/// The Repos columns a summary row carries *on* the row, between the name and
/// the status, as `7 issues · 3 ready · 2 PRs`: the backlog at a glance. Each
/// entry is the table's header and the two words the strip prints for it —
/// one thing and several — chosen here by the value, so the frontend never
/// pluralises. Named by header so the detailed table stays the one place a
/// column's position is decided.
///
/// On the row rather than under it (the way a machine's CPU/RAM sit) because
/// five two-line rows are what stops the default overview fitting a 1024×768
/// laptop — the e2e suite measures that.
///
/// DEP's word is a placeholder the strip never paints: the row's accessible
/// name reads its `title` (`3 from Dependabot`) instead, which Rust sets
/// whenever the count is known.
const ROW_COUNTS: [(&str, &str, &str); 4] = [
    (crate::github::COL_ISSUES, "issue", "issues"),
    (crate::github::COL_READY, "ready", "ready"),
    (crate::github::COL_PRS, "PR", "PRs"),
    (crate::github::COL_DEP, "dep", "dep"),
];

/// The widest word each strip column prints, in characters, and the widest
/// status word beside it. `app/ui/dashboard.css` reserves exactly these —
/// `.db-count[data-header=…] > span { width: Nch }` and
/// `.db-item.db-item-tabular > .db-value { width: 10ch }` — so a longer word
/// here would overflow its slot on every row without moving a number the
/// e2e alignment test could see. The test below is the link.
#[cfg(test)]
const ROW_COUNT_SLOT_CH: [(&str, usize); 4] = [
    (crate::github::COL_ISSUES, 6),
    (crate::github::COL_READY, 5),
    (crate::github::COL_PRS, 3),
    (crate::github::COL_DEP, 3),
];
#[cfg(test)]
const ROW_STATUS_SLOT_CH: usize = 10;

/// One entry of a repo row's count strip: the value verbatim from the cell,
/// the word the strip prints beside it (singular for exactly `1`, plural for
/// everything else including `0` and `—`), and the table header the inspector
/// lists it under so the eight numbers read in one vocabulary there.
fn count(header: &str, one: &str, many: &str, value: &Value) -> Value {
    let word = if value.as_str() == Some("1") {
        one
    } else {
        many
    };
    json!({"label": word, "header": header, "value": value, "fraction": null})
}

/// One row per vendor whose API spend is on, in the payload's order. Each has
/// only its vendor's scope: `all` shows it, `item:` picks it, and `plans` and
/// `claude` are the other blocks.
fn api_rows(p: &Value) -> Vec<Value> {
    list(p, "apis")
        .iter()
        .map(|api| {
            let mut r = row(
                string(api, "id"),
                string(api, "label"),
                string(api, "value"),
                tint(&api["valueColor"]),
                false,
            );
            r["detail"] = json!(string(api, "note"));
            add_vendor_scope(&mut r);
            r
        })
        .collect()
}

/// Adds the row's vendor scope, when its id has one.
fn add_vendor_scope(r: &mut Value) {
    if let Some(vendor) = vendor_of(string(r, "id")) {
        add_scope(r, vendor);
    }
}

/// One row per plan card, carrying the Machines tile's meters. Its id is the plan
/// section's, never built from its label, which carries a plan name that can
/// change (Anthropic renamed Max 20x to Ultra). A card with an id of its own also
/// answers to its provider's (`item:claude-plan`), so a tile saved for the one
/// Claude plan keeps every Claude card. Only red asks for attention:
/// amber is a pace, and a pace is a forecast. The plans are Claude's, Codex's
/// and Copilot's (`copilot-plan`): the one Copilot card, whose seat meter and
/// billing `halves` are one row. It answers to the `plans` scope *and* the
/// `copilot` vendor scope, so a tile scoped `plans` shows it once any Copilot
/// part is set up (`plans` means every plan limit). **Billing halves never ask
/// for attention**: the billing reads state spend and no limit, so there is no
/// figure to be red about; only the seat's red meter does, and a failed or
/// stale read is a warning line, which lights the amber chip.
fn plan_rows(p: &Value) -> Vec<Value> {
    list(p, "plans")
        .iter()
        .map(|plan| {
            let mut r = row(
                string(plan, "id"),
                string(plan, "label"),
                string(plan, "value"),
                tint(&plan["color"]),
                red(&plan["color"]),
            );
            r["valueColor"] = tint(&plan["valueColor"]);
            r["detail"] = json!(string(plan, "detail"));
            if let Some(reason) = plan["reason"].as_str() {
                r["reason"] = json!(reason);
            }
            r["metrics"] = plan["metrics"].clone();
            // The Copilot card's billing halves; absent on a plan with none.
            if !plan["halves"].is_null() {
                r["halves"] = plan["halves"].clone();
            }
            // Rust's sentence under the card's title: where the figures are from
            // when they are not this machine's own plan read (a host's agent,
            // or Claude Code's status line), and that the keychain refused when
            // this machine reads the saved file instead, its own reads included
            // (#953). Absent on a plan with neither (#808).
            if !plan["source"].is_null() {
                r["source"] = plan["source"].clone();
            }
            add_scope(&mut r, "plans");
            add_vendor_scope(&mut r);
            let id = string(plan, "id");
            if plan_row_id(id) != id {
                add_scope(&mut r, &format!("item:{}", plan_row_id(id)));
            }
            r
        })
        .collect()
}

fn choice(id: &str, label: &str) -> Value {
    json!({"value":format!("item:{id}"),"label":label})
}

/// Offers the one row a saved tile keeps, when [`item_scopes`] does not: a plan
/// card picked while its provider had several and now the only one left. Without
/// it the tile would show the card and call it no longer available. The
/// provider's own item, which had the lone card's name, is then named for what it
/// keeps, as it is beside several.
fn offer_saved_row(source: &mut Value, tile: &DashboardTile) {
    let Some(id) = tile.scope.strip_prefix("item:") else {
        return;
    };
    if list(source, "scopes")
        .iter()
        .any(|s| s["value"] == tile.scope)
    {
        return;
    }
    let saved = list(source, "rows")
        .iter()
        .find(|r| r["id"] == id)
        .map(|r| choice(id, string(r, "label")));
    if let (Some(saved), Some(scopes)) = (saved, source["scopes"].as_array_mut()) {
        let plan = all_plans_choice(plan_row_id(id));
        if let Some(own) = scopes.iter_mut().find(|s| s["value"] == plan["value"]) {
            *own = plan;
        }
        scopes.push(saved);
    }
}

/// The item that keeps every card of the provider whose plan row is `plan`, when
/// a card of its own is offered beside it.
fn all_plans_choice(plan: &str) -> Value {
    let name = crate::usage::section_name(plan, crate::usage::NameOf::default());
    choice(plan, &format!("All {name} plans"))
}

/// The single rows a tile can be scoped to: each row by its id.
///
/// A plan's cards are offered under their provider's own item, as they were when
/// a provider had one: it survives an account switch, and a lone card needs no
/// other. With more than one card that item keeps them all, so it is named for
/// that, and each card with an id of its own is offered after it.
fn item_scopes(rows: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    let mut plans = BTreeSet::new();
    for r in rows {
        let (id, label) = (string(r, "id"), string(r, "label"));
        let plan = plan_row_id(id);
        let several = crate::plan_usage::from_section_id(id).is_some()
            && rows
                .iter()
                .filter(|r| plan_row_id(string(r, "id")) == plan)
                .count()
                > 1;
        if !several {
            out.push(choice(plan, label));
            continue;
        }
        if plans.insert(plan) {
            out.push(all_plans_choice(plan));
        }
        if id != plan {
            out.push(choice(id, label));
        }
    }
    out
}

fn source_rows(id: &str, p: &Value) -> Vec<Value> {
    match id {
        "hosts" => host_rows(p),
        "ghWorkflows" => list(p, "rows")
            .iter()
            .map(|v| {
                let status = string(v, "statusLabel");
                let mut r = row(
                    string(v, "repo"),
                    string(v, "name"),
                    status,
                    tint(&v["dotColor"]),
                    v["attention"].as_bool().unwrap_or(false),
                );
                r["url"] = v["url"].clone();
                r["sortValues"] = v["sortValues"].clone();
                // Detail lists each owner's repos under its name.
                r["owner"] = v["owner"].clone();
                // A run parked at a gate: the pulse that tells "a human must
                // act" from "a machine is working" (both are amber), and the
                // click target Rust chose for it. Copied verbatim; the webview
                // decides nothing, and only this state carries a target.
                r["blinking"] = v["blinking"].clone();
                r["approvalUrl"] = v["approvalUrl"].clone();
                if v["status"] == "healthy" {
                    add_scope(&mut r, "healthy");
                }
                // Every numeric column of the detailed table, keyed by its
                // header. The first column is REPO, which the row's label
                // already carries.
                let cells: Vec<(&str, &Value)> = list(p, "columns")
                    .iter()
                    .skip(1)
                    .zip(list(v, "cells"))
                    .map(|(column, cell)| (string(column, "label"), &cell["text"]))
                    .collect();
                let cell = |label: &str| {
                    cells
                        .iter()
                        .find(|(l, _)| *l == label)
                        .map_or(&Value::Null, |(_, text)| *text)
                };
                // The tooltip's words are Rust's: a waiting repo is prefixed with
                // what the human is being asked to do, keeping the rest.
                // An unreadable repo has no runs to time, so its detail says
                // why it could not be read instead (Rust's words, carried as
                // `unreadableReason`).
                r["detail"] = if v["status"] == "unreadable" {
                    json!(match v["unreadableReason"].as_str() {
                        Some(reason) => format!("{} · {reason}", string(v, "repo")),
                        None => string(v, "repo").to_owned(),
                    })
                } else {
                    json!(format!(
                        "{}{} · longest running: {}",
                        if v["status"] == "approval" {
                            "Approval needed · "
                        } else {
                            ""
                        },
                        string(v, "repo"),
                        cell(crate::github::COL_LONGEST).as_str().unwrap_or("—")
                    ))
                };
                // The backlog at a glance rides on the row in every
                // presentation. Verbatim from the cells: an unknown count
                // arrives as the em dash Rust already chose for it, never
                // re-derived here.
                r["counts"] = json!(ROW_COUNTS
                    .iter()
                    .map(|(column, one, many)| count(column, one, many, cell(column)))
                    .collect::<Vec<_>>());
                // The PRS cell's tooltip (who opened them) rides with its
                // count, verbatim.
                let prs_title = list(p, "columns")
                    .iter()
                    .skip(1)
                    .zip(list(v, "cells"))
                    .find(|(column, _)| string(column, "label") == crate::github::COL_PRS)
                    .map(|(_, cell)| cell["title"].clone())
                    .filter(Value::is_string);
                if let (Some(title), Some(entry)) = (
                    prs_title,
                    r["counts"]
                        .as_array_mut()
                        .and_then(|c| c.iter_mut().find(|c| c["header"] == crate::github::COL_PRS)),
                ) {
                    entry["title"] = title;
                }
                // DEP's bare number, said in words for a screen reader and a
                // tooltip — only over a count that was read.
                if let Some(entry) = r["counts"]
                    .as_array_mut()
                    .and_then(|c| c.iter_mut().find(|c| c["header"] == crate::github::COL_DEP))
                {
                    if let Some(n) = entry["value"].as_str().filter(|v| v.parse::<u32>().is_ok()) {
                        entry["title"] = json!(format!("{n} from Dependabot"));
                    }
                }
                // …and what is left is Detailed's extra, so the counts are
                // never printed twice on one row.
                let details: Vec<Value> = cells
                    .iter()
                    .filter(|(label, _)| !ROW_COUNTS.iter().any(|(column, _, _)| column == label))
                    .map(|(label, text)| field(label, text))
                    .collect();
                r["details"] = json!(details);
                r
            })
            .collect(),
        "ghRunners" => list(p, "rows")
            .iter()
            .map(|v| {
                let key = format!("{}/{}", string(v, "org"), string(v, "name"));
                let mut r = row(
                    &key,
                    string(v, "name"),
                    string(v, "status"),
                    tint(&v["dotColor"]),
                    v["attention"].as_bool().unwrap_or(false),
                );
                r["detail"] = json!(format!("{} · {}", string(v, "org"), string(v, "os")));
                let mut labels = field("Labels", &v["labelsText"]);
                labels["chips"] = v["labelChips"].clone();
                if v["labelChips"].is_null() {
                    // "— not recorded" is a statement about the roster, not a
                    // label, so it must not read like one.
                    labels["color"] = json!(color::hex(color::MUTED));
                }
                r["details"] = json!([
                    field("Organization", &v["org"]),
                    field("OS", &v["os"]),
                    field("Architecture", &v["architecture"]),
                    labels
                ]);
                // The group is copied, never recomputed: the payload row's is
                // the one the Full panel and Detail filter by.
                for key in [
                    "os",
                    "architecture",
                    "runnerState",
                    "labels",
                    "groupId",
                    "groupLabel",
                    "groupRank",
                    "groupMatch",
                    "groupSplit",
                ] {
                    r[key] = v[key].clone();
                }
                add_scope(&mut r, string(v, "os"));
                r
            })
            .collect(),
        "services" => list(p, "rows")
            .iter()
            .map(|v| {
                let mut r = row(
                    string(v, "id"),
                    string(v, "label"),
                    string(v, "state"),
                    tint(&v["color"]),
                    v["degraded"] == true || v["unknown"] == true || v["readFailed"] == true,
                );
                r["detail"] = v["detail"].clone();
                if v["readFailed"] == true {
                    r["value"] = json!(format!("Last known: {}", string(v, "state")));
                }
                r
            })
            .collect(),
        "sentryCrons" => list(p, "rows")
            .iter()
            .map(|v| {
                let active = v["suppressed"] != true;
                let mut r = row(
                    string(v, "id"),
                    string(v, "label"),
                    string(v, "age"),
                    tint(&v["color"]),
                    active,
                );
                r["valueColor"] = v["ageColor"].clone();
                r["detail"] = v["detail"].clone();
                r["explanation"] = v["title"].clone();
                if let Some(reason) = v["reason"].as_str() {
                    r["reason"] = json!(reason);
                }
                r["compactDetail"] =
                    json!(string(v, "detail").split(" · ").next().unwrap_or_default());
                if active {
                    add_scope(&mut r, "active");
                }
                r
            })
            .collect(),
        "containers" => list(p, "sections")
            .iter()
            .flat_map(|section| {
                list(section, "rows").iter().map(|v| {
                    let key = format!("{}|{}", string(section, "host"), string(v, "name"));
                    let mut r = row(
                        &key,
                        string(v, "name"),
                        string(v, "status"),
                        tint(&v["dotColor"]),
                        v["attention"].as_bool().unwrap_or(false),
                    );
                    r["detail"] = json!(format!(
                        "{} · {}",
                        string(section, "label"),
                        string(v, "runtime")
                    ));
                    r
                })
            })
            .collect(),
        "aiUsage" => {
            // The plans lead, as they do on the panel: a share of a limit is
            // the figure an operator acts on. API spend follows.
            let mut rows = plan_rows(p);
            rows.extend(api_rows(p));
            // This machine's rollups are one line on the tile; the panel
            // keeps the 5-hour and 7-day counts and the projects under its
            // "This machine" heading. The figure is the bare `claudeToday`:
            // the row is labelled Claude Code, so `trailing`'s own prefix
            // would say it twice.
            //
            // The row follows the operator's switch (`claudeLogsOn`), never
            // whether a figure happens to exist (#913): while the logs are
            // loading, missing or measured an empty week, the figure is `—` and
            // the row carries the rollups' own reason in `detail`, so the
            // tile's `⚠ Claude Code: …` warning names a block that is on screen.
            // With the switch off there is no row.
            if p["claudeLogsOn"] == true {
                let today = string(p, "claudeToday");
                let mut r = row(
                    CLAUDE_TODAY_ID,
                    crate::usage::CLAUDE_CODE_LABEL,
                    if today.is_empty() { "\u{2014}" } else { today },
                    json!(color::hex(color::MUTED)),
                    false,
                );
                if today.is_empty() {
                    let why = string(&p["rollupsMessage"], "text");
                    r["detail"] = json!(why);
                    // Why the figure is `—`: painted on the summary card (#925).
                    if !why.is_empty() {
                        r["reason"] = json!(why);
                    }
                }
                add_scope(&mut r, "claude");
                add_vendor_scope(&mut r);
                rows.push(r);
            }
            rows
        }
        "usage" => {
            let mut rows = Vec::new();
            for provider in list(p, "providers") {
                for v in list(provider, "rows") {
                    let mut r = row(
                        &format!("{}:{}", string(provider, "id"), string(v, "label")),
                        string(v, "label"),
                        string(v, "value"),
                        tint(&v["valueColor"]),
                        red(&v["valueColor"])
                            || red(&provider["bar"]["color"])
                            || amber(&provider["bar"]["color"]),
                    );
                    if red(&provider["bar"]["color"]) || amber(&provider["bar"]["color"]) {
                        r["color"] = provider["bar"]["color"].clone();
                    }
                    r["detail"] = json!(string(provider, "id"));
                    rows.push(r);
                }
            }
            rows
        }
        "azureCost" => {
            let mut rows = Vec::new();
            if let Some(value) = p["headline"]["value"].as_str() {
                let mut r = row(
                    "mtd",
                    "Month to date",
                    value,
                    tint(&p["headline"]["valueColor"]),
                    red(&p["headline"]["valueColor"]),
                );
                r["detail"] = p["headline"]["caption"].clone();
                rows.push(r);
            }
            for v in list(p, "stats") {
                rows.push(row(
                    &format!("cost-{}", string(v, "label")),
                    string(v, "label"),
                    string(v, "value"),
                    tint(&v["valueColor"]),
                    red(&v["valueColor"]),
                ));
            }
            if !p["budget"].is_null() {
                rows.push(row(
                    "budget",
                    string(&p["budget"], "label"),
                    string(&p["budget"], "value"),
                    tint(&p["budget"]["bar"]["color"]),
                    red(&p["budget"]["bar"]["color"]) || amber(&p["budget"]["bar"]["color"]),
                ));
            }
            rows
        }
        "actionsBilling" => {
            let mut rows = Vec::new();
            if let Some(value) = p["headline"]["value"].as_str() {
                let mut r = row(
                    "mtd",
                    "Month to date",
                    value,
                    tint(&p["headline"]["valueColor"]),
                    red(&p["headline"]["valueColor"]),
                );
                // The caption names the month; the report's own lag is a plain
                // line beside it, never a warning.
                r["detail"] = p["headline"]["caption"].clone();
                rows.push(r);
            }
            for v in list(p, "stats") {
                rows.push(row(
                    &format!("stat-{}", string(v, "label")),
                    string(v, "label"),
                    string(v, "value"),
                    tint(&v["valueColor"]),
                    red(&v["valueColor"]),
                ));
            }
            // Flags exactly as Azure's budget row does: a bar that is red or
            // amber raises the tile and feeds the Needs Attention chips. No
            // budget, and a bar with no fraction, flag nothing.
            if !p["budget"].is_null() {
                rows.push(row(
                    "budget",
                    string(&p["budget"], "label"),
                    string(&p["budget"], "value"),
                    tint(&p["budget"]["bar"]["color"]),
                    red(&p["budget"]["bar"]["color"]) || amber(&p["budget"]["bar"]["color"]),
                ));
            } else if let Some(note) = p["budgetNote"]["text"].as_str() {
                rows.push(row(
                    "budget",
                    "Budget",
                    note,
                    tint(&p["budgetNote"]["color"]),
                    false,
                ));
            }
            // The Billing alerts rules (#770): a tripped rule is a red row, so
            // it raises the tile and feeds the Needs Attention chips exactly as
            // the budget bar does. A rule that could not be judged is a muted
            // row and flags nothing. No `deliver_banners` path is involved.
            for v in list(p, "alerts") {
                let mut r = row(
                    string(v, "id"),
                    string(v, "label"),
                    string(v, "value"),
                    tint(&v["color"]),
                    red(&v["color"]),
                );
                r["detail"] = v["detail"].clone();
                if let Some(reason) = v["reason"].as_str() {
                    r["reason"] = json!(reason);
                }
                rows.push(r);
            }
            rows
        }
        "openclawAgents" => {
            let mut rows = Vec::new();
            for runtime in list(p, "runtimes") {
                let runtime_id = string(runtime, "id");
                for v in list(&runtime["agents"], "rows") {
                    let mut r = row(
                        &format!("{runtime_id}:agent:{}", string(v, "id")),
                        string(v, "name"),
                        string(v, "status"),
                        tint(&v["dot"]["color"]),
                        matches!(string(v, "status"), "error" | "unknown"),
                    );
                    r["detail"] = v["detail"].clone();
                    rows.push(r);
                }
                for key in ["connection", "hint", "pairing", "cron"] {
                    let v = &runtime[key];
                    if v.is_null() {
                        continue;
                    }
                    let text = v["text"]
                        .as_str()
                        .or(v["title"].as_str())
                        .or(v["summary"].as_str())
                        .unwrap_or_default();
                    let color = if key == "pairing" || key == "connection" {
                        tint(&v["dotColor"])
                    } else if key == "cron" {
                        tint(&v["dot"]["color"])
                    } else {
                        tint(&v["color"])
                    };
                    let attention = key == "pairing" || red(&color);
                    let mut r = row(&format!("{runtime_id}-{key}"), key, text, color, attention);
                    r["detail"] = if key == "pairing" {
                        v["command"].clone()
                    } else {
                        v["error"]["text"].clone()
                    };
                    rows.push(r);
                }
                for v in list(&runtime["channels"], "rows") {
                    rows.push(row(
                        &format!("{runtime_id}:channel:{}", string(v, "id")),
                        string(v, "name"),
                        string(v, "status"),
                        tint(&v["dot"]["color"]),
                        matches!(string(v, "status"), "error" | "unknown"),
                    ));
                }
            }
            rows
        }
        _ => vec![],
    }
}

fn source_view(id: &str, title: &str, payload: &Value) -> Value {
    let rows = source_rows(id, payload);
    let mut warnings = Vec::new();
    for key in ["footer", "freshness"] {
        if let Some(text) = payload[key]["text"].as_str().filter(|s| !s.is_empty()) {
            warnings.push(json!({"text":text,"color":tint(&payload[key]["color"])}));
        }
    }
    // Amber, because it's a question ("is the VPN up?"), not a finding — each
    // card keeps its own red `Unreachable`. Names no vendor: Tailscale is
    // optional.
    if id == "hosts" && all_remote_hosts_unreachable(payload) {
        warnings.push(json!({
            "text": "All remote hosts unreachable — is this machine's network or VPN up?",
            "color": color::hex(color::AMBER),
        }));
    }
    let message = payload["message"]["text"]
        .as_str()
        .or(payload["empty"]["message"].as_str())
        .or(payload["empty"].as_str())
        .unwrap_or_default();
    if red(&payload["message"]["color"]) {
        warnings.push(payload["message"].clone());
    }
    let mut scopes: Vec<Value> = fixed_scopes(id)
        .into_iter()
        .map(|(value, label)| json!({"value":value,"label":label}))
        .collect();
    scopes.extend(item_scopes(&rows));
    let attention = rows.iter().filter(|r| r["attention"] == true).count();
    let severity = rows
        .iter()
        .filter(|r| r["attention"] == true)
        .chain(warnings.iter());
    let attention_color = if severity.clone().any(|r| red(&r["color"])) {
        color::RED
    } else if severity.clone().any(|r| amber(&r["color"])) {
        color::AMBER
    } else {
        color::MUTED
    };
    let attention_label = if attention > 0 {
        format!("{title} · {attention}")
    } else {
        format!("{title} · check readings")
    };
    let hint = match id {
        "hosts" => "This machine and connected remote hosts",
        "ghWorkflows" => "Repositories watched by your GitHub accounts",
        "ghRunners" => "Self-hosted runners in watched GitHub organizations",
        "services" => "Connected providers and custom status pages",
        "sentryCrons" => "Scheduled jobs from your Sentry source",
        "containers" => "Containers and virtual machines on monitored hosts",
        "aiUsage" => {
            "Claude, Codex, Copilot and Antigravity plan limits, API spend, Copilot's additional usage and Claude Code logs"
        }
        "usage" => "Neon, Sentry and Vercel usage and spend",
        "azureCost" => "Cost exports from your Azure source",
        "actionsBilling" => "Hosted Actions minutes, spend and budget for your GitHub organization",
        "openclawAgents" => "Activity from your OpenClaw gateway",
        _ => "",
    };
    let mut source = json!({"id":id,"title":title,"detailColumns":detail_columns(id, &rows),"rows":rows,"message":message,"loading":payload["loading"]==true,"warnings":warnings,"scopes":scopes,"attentionCount":attention,"attentionColor":color::hex(attention_color),"attentionLabel":attention_label,"trailing":payload["trailing"],"hint":hint,
        "defaultTile":default_tile(id, title)});
    if id == "aiUsage" {
        // What a narrowed tile (any scope but `all` and `attention`) rebuilds its
        // header lines, loading and message from (`tile_scope::ai_header`): the
        // per-row `lines`, whose entries carry each key's state, and the rollups'
        // own message. Rides on the source because only a tile knows its scope.
        source["ai"] = json!({"lines":payload["lines"],"rollupsMessage":payload["rollupsMessage"],"footer":payload["footer"]});
    }
    if id == "hosts" {
        // The shared limits editor (#612): shared by every Machines tile, so
        // it rides on the source, never on a tile.
        source["machineAlerts"] = payload["machineAlerts"].clone();
    }
    if id == "actionsBilling" {
        // The Billing alerts editor is shared by every Actions billing tile, so
        // it rides on the source, never on a tile.
        source["billingAlerts"] = payload["billingAlerts"].clone();
    }
    if id == "ghRunners" {
        // Detail and Full describe the same source-wide group, independent
        // of the tile's scope and row limit.
        source["groups"] = payload["groups"].clone();
        source["emptyGroupMessage"] = payload["emptyGroupMessage"].clone();
        source["groupLabels"] = payload["groupLabels"].clone();
    }
    if !payload["cadences"].is_null() {
        // The poll cadences are the source's, shared by every tile of it and
        // each tile's Full view (#614), so they ride on the source, never on a tile.
        source["cadences"] = payload["cadences"].clone();
    }
    if id == "azureCost" {
        source["costCard"] = azure_cost_card(payload);
    }
    if id == "containers" {
        // The rules decide what every Containers tile and its Full view show.
        source["ruleEditor"] = payload["ruleEditor"].clone();
    }
    source
}

fn detail_columns(id: &str, rows: &[Value]) -> Vec<Value> {
    let name = match id {
        "hosts" => "Machine",
        "ghWorkflows" => "Repo",
        "ghRunners" => "Runner",
        "services" => "Service",
        "sentryCrons" => "Monitor",
        "containers" => "Container / VM",
        _ => "Resource",
    };
    let mut columns = vec![json!({"key":"name", "label":name})];
    for section in ["metrics", "counts", "details"] {
        let mut seen = BTreeSet::new();
        for row in rows {
            for field in list(row, section) {
                let label = field["header"]
                    .as_str()
                    .unwrap_or_else(|| string(field, "label"));
                if seen.insert(label) {
                    columns.push(json!({"key":"field", "section":section, "label":label, "numeric":id != "ghRunners"}));
                }
            }
        }
    }
    let has_fields = columns.len() > 1;
    columns.push(json!({"key":"value", "label":match id {
        "sentryCrons" => "Broken for", "aiUsage" | "usage" | "azureCost" | "actionsBilling" => "Value", _ => "Status"
    }}));
    if !has_fields {
        columns.push(json!({"key":"context", "label":"Details"}));
    }
    for column in &mut columns {
        column["width"] = json!(match string(column, "key") {
            "name" if id == "hosts" => 150,
            "name" => 200,
            "value" if id == "hosts" => 140,
            "value" => 210,
            "context" => 400,
            _ => match string(column, "label") {
                "CPU" | "GPU" | "Disk" => 55,
                "RAM" | "GPU mem" => 130,
                "Disk read" | "Disk write" | "Network down" | "Network up" => 95,
                "Thermal" => 90,
                "Organization" => 180,
                "Labels" => 170,
                "OS" | "Architecture" | "LONGEST" => 120,
                _ => 80,
            },
        });
    }
    columns
}

fn in_scope(row: &Value, scope: &str) -> bool {
    scope == "all"
        || (scope == "attention" && row["attention"] == true)
        || scope
            .strip_prefix("item:")
            .is_some_and(|id| row["id"] == id)
        || list(row, "scopes").iter().any(|s| s == scope)
}

#[cfg(test)]
mod detail_table_tests;

/// What a tile's Full view says until the tile's own first reading arrives.
pub(crate) const FULL_LOADING: &str = "Waiting for this tile\u{2019}s first reading\u{2026}";

/// The page of a tile's Configure that holds the tile's own settings (#647). It
/// is not a view, so it is not in [`TILE_VIEWS`]; the switch lists it first.
pub(crate) const OWN_PAGE: &str = "tile";

/// The view whose Configure page Edit opens from inside a tile's Full view.
pub(crate) const FULL_VIEW: &str = "full";

/// The views a tile can open, in the order they are offered. These are also
/// the pages of its Configure switch, so Configure itself is not one of them.
pub(crate) const TILE_VIEWS: [(&str, &str); 2] = [("detail", "Detail"), (FULL_VIEW, "Full view")];

/// What the tile's View menu offers after its views: Configure, so a setting is
/// one pick from the overview, with no Edit mode first (#820). Not a view of
/// the readings, so it is not a page of Configure's own switch.
pub(crate) const CONFIGURE_ACTION: (&str, &str) = ("configure", "Configure");

/// The Machines tile's Configure setting that lists a machine's volumes, said
/// as `labels.hiddenVolumes`. One value because Settings → Sources points at it
/// by name (`settings::local_help`), and a renamed label must rename both.
pub(crate) const HIDDEN_VOLUMES_LABEL: &str = "Volumes shown";

/// The source rows a tile keeps: its scope and repository selection, applied
/// before sorting, grouping and the row limit.
fn matching_rows<'a>(tile: &DashboardTile, source: &'a Value) -> Vec<&'a Value> {
    list(source, "rows")
        .iter()
        .filter(|r| in_scope(r, &tile.scope))
        .filter(|r| {
            tile.selected_repos.is_empty() || tile.selected_repos.iter().any(|id| r["id"] == *id)
        })
        .collect()
}

/// A tile filters only by a scope other than `all` or a repository selection.
fn filters_rows(tile: &DashboardTile) -> bool {
    tile.scope != "all" || !tile.selected_repos.is_empty()
}

/// The ids of the rows a tile keeps, or `None` when it keeps every row (so its
/// source payload is used unchanged). An empty set means a filter that matches
/// nothing, which is not the same as no filter.
pub(crate) fn scoped_row_ids(tile: &DashboardTile, payload: &Value) -> Option<BTreeSet<String>> {
    if !filters_rows(tile) {
        return None;
    }
    let title = SOURCES
        .iter()
        .find(|(id, _)| *id == tile.source)
        .map_or("", |(_, title)| *title);
    let source = source_view(&tile.source, title, payload);
    Some(
        matching_rows(tile, &source)
            .iter()
            .map(|r| string(r, "id").to_owned())
            .collect(),
    )
}

/// Every row id `source_rows` gives `source`'s payload, in row order. Only
/// `tile_scope`'s drift test reads it: that module rebuilds each of these ids
/// from the same payload, and nothing else notices when the two stop agreeing.
#[cfg(test)]
pub(crate) fn all_row_ids(source: &str, payload: &Value) -> Vec<String> {
    source_rows(source, payload)
        .iter()
        .map(|r| string(r, "id").to_owned())
        .collect()
}

/// The sentence a tile's Full view shows when its scope keeps nothing: the same
/// one its overview tile shows (`tile_view`'s `empty`). `None` when the tile
/// keeps a row, filters nothing, or has only the loading line or the source's
/// own `message` to say, which its panel body already paints (#656).
pub(crate) fn scoped_empty(tile: &DashboardTile, payload: &Value) -> Option<String> {
    if !filters_rows(tile) {
        return None;
    }
    let title = SOURCES
        .iter()
        .find(|(id, _)| *id == tile.source)
        .map_or("", |(_, title)| *title);
    let source = source_view(&tile.source, title, payload);
    if !matching_rows(tile, &source).is_empty() {
        return None;
    }
    // Drop the two sentences the panel body already paints, which would show
    // twice: the loading line (no action) and the source's own `message`
    // (`manage` with a non-empty message). Everything else is carried: the
    // scope's own sentences (`configure`) and the stock "No readings are
    // available yet.", which no panel paints for a payload with no message.
    let narrowed = ai_narrowed_source(tile, &source);
    let (sentence, action) = empty_state(tile, narrowed.as_ref().unwrap_or(&source), true);
    // The message the panel paints is the narrowed one for a narrowed AI Usage
    // tile, so its sentence is not said a second time as `tileEmpty`.
    let painted = narrowed.as_ref().unwrap_or(&source);
    let panel_paints =
        action.is_none() || (action == Some("manage") && !string(painted, "message").is_empty());
    (!panel_paints).then(|| sentence.to_owned())
}

/// Says a tile's Full view is narrowed. `None` exactly when `scoped_row_ids` is.
///
/// The totals clause is left off for Machines: its panel is cards and nothing
/// else, so there is no total for the clause to be about.
fn scope_note(tile: &DashboardTile, source_title: &str, scope_label: &str) -> Option<String> {
    if !filters_rows(tile) {
        return None;
    }
    let scope = if tile.scope == "all" {
        match tile.selected_repos.len() {
            1 => "1 selected repo".to_owned(),
            n => format!("{n} selected repos"),
        }
    } else {
        scope_label.to_owned()
    };
    let totals = if tile.source == "hosts" {
        String::new()
    } else {
        format!(" Totals still cover all of {source_title}.")
    };
    Some(format!("Scope: {scope}.{totals}"))
}

/// Why a tile shows no rows, and the action that fixes it. One home for the
/// overview tile's `empty` and for the sentence its Full view shows when the
/// scope keeps nothing, so the two cannot say different things.
fn empty_state<'a>(
    tile: &DashboardTile,
    source: &'a Value,
    matching_empty: bool,
) -> (&'a str, Option<&'static str>) {
    if source["loading"] == true && list(source, "rows").is_empty() {
        ("Waiting for the first reading…", None)
    } else if source["aiNarrowed"] == true
        && matching_empty
        && !string(source, "message").is_empty()
    {
        // An AI Usage tile whose own vendor has nothing to show says why, in the
        // words its Full view uses, rather than "no resources match".
        (string(source, "message"), Some("manage"))
    } else if tile.scope.starts_with("item:") && matching_empty {
        (
            "This resource has no current reading. Review its source or choose another scope.",
            Some("configure"),
        )
    } else if !tile.selected_repos.is_empty() && matching_empty {
        (
            "None of the selected repositories has a reading in this scope. Review the repository selection or scope.",
            Some("configure"),
        )
    } else if tile.scope != "all" && !list(source, "rows").is_empty() {
        (
            if ["attention", "active"].contains(&tile.scope.as_str())
                && list(source, "warnings").is_empty()
            {
                "No attention items in available readings."
            } else {
                "No resources match this scope."
            },
            Some("configure"),
        )
    } else if string(source, "message").is_empty() {
        ("No readings are available yet.", Some("manage"))
    } else {
        (string(source, "message"), Some("manage"))
    }
}

/// The warnings a tile's card carries: the source's. Except that an AI Usage
/// tile narrowed by its scope (`tile_scope::ai_header`) has two entries built
/// as `source_view` builds them: the source's `footer` (every configured
/// source's `\u{26a0}` warning, tile-wide whatever the scope) and then its own
/// `freshness`, the kept rows' clocks, the same line its Full view paints.
fn tile_warnings(tile: &DashboardTile, source: &Value) -> Value {
    if tile.source != "aiUsage" {
        return source["warnings"].clone();
    }
    let Some(header) = crate::tile_scope::ai_header(&source["ai"], &tile.scope) else {
        return source["warnings"].clone();
    };
    let mut warnings = Vec::new();
    for line in [&source["ai"]["footer"], &header.freshness] {
        if let Some(text) = line["text"].as_str().filter(|s| !s.is_empty()) {
            warnings.push(json!({"text":text,"color":tint(&line["color"])}));
        }
    }
    json!(warnings)
}

/// [`tile_warnings`] for a tile that shows no rows and whose `empty` sentence
/// is the source's own red `message`: that one entry is left out, so the error
/// shows once. The source's `warnings` are untouched (the Needs Attention
/// chip, the trouble panel, Detail and Full view still carry it). With rows
/// shown the message stays, and so does any other warning.
fn tile_warnings_shown(tile: &DashboardTile, source: &Value, no_rows: bool, empty: &str) -> Value {
    let warnings = tile_warnings(tile, source);
    if !no_rows || empty.is_empty() || empty != string(source, "message") {
        return warnings;
    }
    let kept: Vec<Value> = warnings
        .as_array()
        .map(|all| {
            all.iter()
                .filter(|w| !(w["text"] == empty && red(&w["color"])))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    json!(kept)
}

/// `source` with an AI Usage tile's own `loading` and `message`, when its scope
/// narrows it (`tile_scope::ai_header`): the one function the Full view and the
/// overview's empty text both ask, so they cannot say different things. `None`
/// for every other tile, and for `all` and `attention`.
fn ai_narrowed_source(tile: &DashboardTile, source: &Value) -> Option<Value> {
    if tile.source != "aiUsage" {
        return None;
    }
    let header = crate::tile_scope::ai_header(&source["ai"], &tile.scope)?;
    let mut narrowed = source.clone();
    // Only the tile's own rows, so another vendor's rows never choose its
    // loading text or action in `empty_state`.
    narrowed["rows"] = json!(matching_rows(tile, source));
    narrowed["loading"] = json!(header.loading);
    narrowed["message"] = json!(header.message["text"].as_str().unwrap_or_default());
    narrowed["aiNarrowed"] = json!(true);
    Some(narrowed)
}

#[cfg(test)]
fn tile_view(tile: &DashboardTile, source: &Value) -> Value {
    tile_view_at_width_bp(tile, source, None, store::LayoutBreakpoints::default())
}

#[cfg(test)]
fn tile_view_at_width(tile: &DashboardTile, source: &Value, overview_width: Option<f64>) -> Value {
    tile_view_at_width_bp(
        tile,
        source,
        overview_width,
        store::LayoutBreakpoints::default(),
    )
}

fn tile_view_at_width_bp(
    tile: &DashboardTile,
    source: &Value,
    overview_width: Option<f64>,
    breakpoints: store::LayoutBreakpoints,
) -> Value {
    let bp = breakpoints.breakpoint_for_width(overview_width);
    let effective_width = tile.effective_width(bp);
    let wide_min_px = f64::from(breakpoints.sanitized().wide_min_px);
    let mut matching = matching_rows(tile, source);
    if tile.source == "ghWorkflows" {
        viewmodel::dashboard::sort_repos(&mut matching, &tile.sort_by, tile.sort_descending);
    }
    let resource_count = matching.len();
    let problems = matching.iter().filter(|r| r["attention"] == true).count();
    let grouped = tile.source == "ghRunners" && tile.runner_view == "grouped";
    let groups = if grouped {
        viewmodel::dashboard::group_runners(&matching)
    } else {
        vec![]
    };
    if grouped {
        matching = groups.iter().collect();
    }
    let limit = if tile.row_limit == "all" {
        usize::MAX
    } else if let Ok(limit) = tile.row_limit.parse::<usize>() {
        limit
    } else if tile.presentation == "summary" {
        if tile.source == "hosts" {
            4
        } else {
            5
        }
    } else {
        12
    };
    // A Repos tile groups by owner, and its limit applies to each owner, so
    // every owner in scope keeps its header (`owner_groups`).
    let by_owner = (tile.source == "ghWorkflows").then(|| {
        owner_groups(
            effective_width,
            &matching,
            limit,
            overview_width,
            wide_min_px,
        )
    });
    // Default ordering is stable. Explicit column sorts follow current values.
    let mut shown: Vec<_> = match &by_owner {
        Some(owners) => owners.shown.iter().map(|&i| matching[i].clone()).collect(),
        None => matching.iter().take(limit).copied().cloned().collect(),
    };
    // Only this tile's copies lose the strip: Detail reads the source rows, and
    // the status line and attention were derived before this point.
    if tile.source == "hosts" && !tile.show_disk {
        for row in &mut shown {
            if let Some(metrics) = row["metrics"].as_array_mut() {
                metrics.retain(|m| m["span"] != "full");
            }
        }
    }
    // A Repos tile's overflow is each owner's own more line, so the tile adds
    // none of its own.
    let hidden = if by_owner.is_some() {
        0
    } else {
        matching.len().saturating_sub(limit)
    };
    let hidden_attention: u64 = matching
        .iter()
        .skip(limit)
        .map(|r| {
            if grouped {
                r["attentionCount"].as_u64().unwrap_or(0)
            } else {
                u64::from(r["attention"] == true)
            }
        })
        .sum();
    let more = if grouped {
        let noun = if hidden == 1 { "group" } else { "groups" };
        if hidden_attention > 0 {
            format!("{hidden} more {noun} · {hidden_attention} runners need attention →")
        } else {
            format!("{hidden} more {noun} →")
        }
    } else if hidden_attention > 0 {
        format!("{hidden} more · {hidden_attention} need attention →")
    } else {
        format!("{hidden} more →")
    };
    let scope_label = list(source, "scopes")
        .iter()
        .find(|s| s["value"] == tile.scope)
        .map(|s| string(s, "label").to_owned())
        .unwrap_or_else(|| "Resource no longer available".into());
    let narrowed = ai_narrowed_source(tile, source);
    let (empty, empty_action) = empty_state(
        tile,
        narrowed.as_ref().unwrap_or(source),
        matching.is_empty(),
    );
    let warnings = tile_warnings_shown(tile, source, shown.is_empty(), empty);
    let warning_action = if warnings.as_array().is_some_and(|w| !w.is_empty()) {
        json!({"action":"manage","source":tile.source,"label":MANAGE_LABEL})
    } else {
        Value::Null
    };
    let footer = if grouped {
        let noun = if shown.len() == 1 { "group" } else { "groups" };
        format!(
            "{} {noun} shown · {resource_count} runners · {problems} need attention",
            shown.len()
        )
    } else {
        format!("{} shown · {problems} need attention", shown.len())
    };
    let full_note = scope_note(tile, string(source, "title"), &scope_label);
    let card_counts = match &by_owner {
        Some(o) if o.narrow => json!(REPO_CARD_COUNTS),
        _ => Value::Null,
    };
    let (owner_groups, card_order, card_columns) = by_owner
        .map(|o| (json!(o.groups), json!(o.card_order), json!(o.card_columns)))
        .unwrap_or((Value::Null, Value::Null, Value::Null));
    let sort_columns = if tile.source == "ghWorkflows" {
        json!([
            {"key":"name","label":"Repo","header":null},{"key":"issues","label":"Issues","header":crate::github::COL_ISSUES},
            {"key":"ready","label":"Ready","header":crate::github::COL_READY},{"key":"prs","label":"PRs","header":crate::github::COL_PRS},
            {"key":"dependabot","label":"Dep","header":crate::github::COL_DEP},{"key":"status","label":"Status","header":null}
        ])
    } else {
        json!([])
    };
    let mut view = json!({"ownerGroups":owner_groups,"cardOrder":card_order,"cardColumns":card_columns,"cardCounts":card_counts,
        "id":tile.id,"source":tile.source,"title":title_case(&tile.title),"width":effective_width,"presentation":tile.presentation,"scopeLabel":scope_label,"rows":shown,"empty":empty,"emptyAction":empty_action,"warnings":warnings,"moreLabel":more,"moreCount":hidden,"footer":footer,
        "rowLimit":tile.row_limit,"runnerView":tile.runner_view,"showDisk":tile.show_disk,"sortBy":tile.sort_by,"sortDescending":tile.sort_descending,"selectedRepos":tile.selected_repos,
        "coreRowSpan":tile.core_row_span,"hostOverflow":tile.host_overflow.as_str(),"rowGapPx":tile.row_gap_px,"detailView":tile.detail_view,"runnerFullView":tile.runner_full_view,"repoLayout":tile.repo_layout,
        "fullLoading":FULL_LOADING,"views":TILE_VIEWS.iter().chain(std::iter::once(&CONFIGURE_ACTION)).map(|(id, label)| json!({"id":id,"label":label})).collect::<Vec<_>>(),"fullNote":full_note,
        "sortColumns":sort_columns});
    // Set apart: keeps the `json!` literal well under the macro recursion limit.
    view["rowSpan"] = json!(tile.row_span);
    view["warningAction"] = warning_action;
    if tile.source == "azureCost"
        && tile.scope == "all"
        && tile.presentation == "summary"
        && !shown.is_empty()
        && !source["costCard"].is_null()
    {
        view["costCard"] = source["costCard"].clone();
    }
    view
}

/// Overview card payload for an unscoped Azure Cost Summary tile: headline MTD,
/// budget (or prior-month) meter with month-progress pace tick, compact
/// Projected + Prior Month pair, and optional daily spend bar chart.
fn azure_cost_card(p: &Value) -> Value {
    let Some(value) = p["headline"]["value"].as_str() else {
        return Value::Null;
    };
    let budget = &p["budget"];
    let meter = if !budget.is_null() && !budget["mtdBar"].is_null() {
        json!({
            "label": budget["mtdLabel"].as_str().unwrap_or("Budget"),
            "value": budget["mtdValue"].as_str().unwrap_or_default(),
            "fraction": budget["mtdBar"]["fraction"],
            "color": budget["mtdBar"]["color"],
            "pace": budget["mtdBar"]["pace"],
            "note": budget["mtdBar"]["note"],
            "span": "full",
        })
    } else if !p["priorComparison"].is_null() {
        let cmp = &p["priorComparison"];
        json!({
            "label": cmp["label"],
            "value": cmp["value"],
            "fraction": cmp["fraction"],
            "color": cmp["color"],
            "pace": cmp["pace"],
            "note": cmp["note"],
            "span": "full",
        })
    } else {
        Value::Null
    };
    let budget_color = (!budget.is_null())
        .then(|| tint(&budget["bar"]["color"]))
        .filter(|c| red(c) || amber(c));
    let headline_color = tint(&p["headline"]["valueColor"]);
    let dot_color = budget_color
        .clone()
        .unwrap_or_else(|| headline_color.clone());
    let mut stats = Vec::new();
    for s in list(p, "stats") {
        let label = string(s, "label");
        let pretty = if label.eq_ignore_ascii_case("PROJECTED") {
            "Projected"
        } else if label.eq_ignore_ascii_case("PRIOR MONTH") {
            "Prior month"
        } else {
            label
        };
        let color = if label.eq_ignore_ascii_case("PROJECTED") {
            budget_color
                .clone()
                .unwrap_or_else(|| tint(&s["valueColor"]))
        } else {
            tint(&s["valueColor"])
        };
        stats.push(json!({
            "label": pretty,
            "value": string(s, "value"),
            "color": color,
        }));
    }
    // Put Projected before Prior month so the pace-critical number sits left.
    stats.sort_by_key(|s| if s["label"] == "Projected" { 0 } else { 1 });
    let caption = p["headline"]["caption"].as_str().unwrap_or_default();
    let caption_shown = !caption.is_empty() && caption != "month-to-date";
    json!({
        "label": "Month to date",
        "value": value,
        "valueColor": headline_color,
        "dotColor": dot_color,
        "caption": if caption_shown { json!(caption) } else { Value::Null },
        "captionColor": tint(&p["headline"]["captionColor"]),
        "meter": meter,
        "stats": stats,
        "dailyTrend": p["dailyTrend"],
    })
}

/// The counts a narrow Repos card keeps, by slot (`cardCounts`): the spec's
/// card columns (REPO, ISSUES, PRS, DEP; JOBS and LONGEST are the Full
/// view's). A tile whose every card and split column is at least a small tile
/// wide keeps the whole strip, READY and the status word included, and
/// `cardCounts` is null. In a narrow card the row's dot carries the status,
/// and its accessible name still says it.
const REPO_CARD_COUNTS: [&str; 3] = [
    crate::github::COL_ISSUES,
    crate::github::COL_PRS,
    crate::github::COL_DEP,
];

/// A Repos tile's rows grouped by owner, as [`tile_view`] lays them out.
struct OwnerGroups {
    /// One entry per owner in scope, in name order.
    groups: Vec<Value>,
    /// Indices into the matching rows, in the order the tile shows them:
    /// owner by owner, each owner's rows in the tile's sort, up to the limit.
    shown: Vec<usize>,
    card_order: Vec<usize>,
    card_columns: usize,
    /// The tile paints a card or split column narrower than a small tile:
    /// every card keeps [`REPO_CARD_COUNTS`] only, so the columns line up.
    narrow: bool,
}

/// Groups a Repos tile's matching rows (already scoped and sorted) by owner.
/// The limit applies per owner; totals and the dot cover every matching row,
/// the hidden ones included, and nothing outside the scope.
fn owner_groups(
    effective_width: &str,
    matching: &[&Value],
    limit: usize,
    overview_width: Option<f64>,
    wide_min_px: f64,
) -> OwnerGroups {
    use viewmodel::repo_owners::{
        card_columns_at, card_is_narrow, card_order, group_by_owner, owner_card_columns_at,
        owner_row, totals_text, CARD_SPAN_ROWS,
    };
    let rows: Vec<_> = matching
        .iter()
        .map(|r| owner_row(r, string(r, "id")))
        .collect();
    // A spanning owner splits into every column the tile width and overview
    // width allow; the row of small owners takes no more columns than it has owners.
    let split_columns = owner_card_columns_at(effective_width, overview_width, wide_min_px);
    let mut shown = Vec::new();
    let mut shown_counts = Vec::new();
    let number = |v: Option<u64>| v.map_or_else(|| "—".to_owned(), |n| n.to_string());
    let groups = group_by_owner(&rows)
        .into_iter()
        .map(|group| {
            let visible: Vec<usize> = group.members.iter().copied().take(limit).collect();
            let hidden = group.members.len() - visible.len();
            let hidden_attention = group.members[visible.len()..]
                .iter()
                .filter(|&&i| rows[i].attention)
                .count();
            let spans = visible.len() > CARD_SPAN_ROWS;
            shown.extend(&visible);
            shown_counts.push(visible.len());
            let totals = &group.totals;
            let count = |header: &str, value: String| json!({"header": header, "value": value});
            // The source's label, which every member row carries
            // (`github::attach_owners`), rather than the first spelling in
            // this tile's sort: the page matches rows to owners by it.
            let owner = matching[group.members[0]]["owner"]
                .as_str()
                .unwrap_or(&group.owner);
            json!({
                "owner": owner,
                "color": matching[group.worst]["color"],
                "attentionCount": group.attention,
                "totalsText": totals_text(totals),
                "counts": [
                    count(crate::github::COL_ISSUES, number(totals.issues)),
                    count(crate::github::COL_READY, String::new()),
                    count(crate::github::COL_PRS, number(totals.prs)),
                    count(crate::github::COL_DEP, number(totals.dependabot)),
                ],
                "runningLabel": (totals.running > 0).then(|| format!("{} running", totals.running)),
                "rows": visible.iter().map(|&i| matching[i]).collect::<Vec<_>>(),
                "hidden": hidden,
                "moreLabel": (hidden > 0).then(|| if hidden_attention > 0 {
                    format!("{hidden} more · {hidden_attention} need attention →")
                } else {
                    format!("{hidden} more →")
                }),
                "spans": spans,
                "splitColumns": if spans { split_columns } else { 1 },
            })
        })
        .collect();
    let small_owners = shown_counts
        .iter()
        .filter(|&&n| n <= CARD_SPAN_ROWS)
        .count();
    let columns = card_columns_at(effective_width, small_owners, overview_width, wide_min_px);
    // The narrowest card the tile paints: a spanning owner's split columns
    // when one spans, so its quarter-window columns drop READY like the rest.
    let any_spans = small_owners < shown_counts.len();
    let narrowest = columns.max(if any_spans { split_columns } else { 1 });
    OwnerGroups {
        groups,
        shown,
        card_order: card_order(&shown_counts)
            .into_iter()
            .map(|(i, _)| i)
            .collect(),
        card_columns: columns,
        narrow: card_is_narrow(effective_width, narrowest),
    }
}

/// Same scope and truncation rules as a saved tile, using cached readings only.
pub fn preview(tile: &DashboardTile, snapshot: &Value) -> Result<Value, String> {
    preview_at_width_bp(tile, snapshot, None, store::LayoutBreakpoints::default())
}

/// [`preview`] sized for the current overview width and breakpoints.
pub fn preview_at_width_bp(
    tile: &DashboardTile,
    snapshot: &Value,
    overview_width: Option<f64>,
    breakpoints: store::LayoutBreakpoints,
) -> Result<Value, String> {
    validate(&DashboardLayout {
        revision: 0,
        legacy_detail_views: Default::default(),
        tiles: vec![tile.clone()],
    })?;
    let source = list(snapshot, "sources")
        .iter()
        .find(|s| s["id"] == tile.source)
        .ok_or("That tile type is not available.")?;
    Ok(tile_view_at_width_bp(
        tile,
        source,
        overview_width,
        breakpoints,
    ))
}

pub fn view(layout: &DashboardLayout, payloads: &[Value]) -> Value {
    view_with_setup(layout, payloads, None)
}

/// The id the "Sources · N" chip goes by in `attention`: not one of
/// [`SOURCES`], because it counts configured sources rather than a tile's.
pub const SETUP_CHIP: &str = "setup";

/// [`view`] with the sources that need setup (#871). `setup` is the rows
/// [`crate::settings::setup_rows`] answers from the cached credential snapshot,
/// or `None` while that snapshot has not been filled: unknown is not "0 need
/// setup", so `None` and an empty list both add no chip.
pub fn view_with_setup(
    layout: &DashboardLayout,
    payloads: &[Value],
    setup: Option<&[Value]>,
) -> Value {
    view_for_width_bp(
        layout,
        payloads,
        setup,
        None,
        store::LayoutBreakpoints::default(),
    )
}

/// [`view_with_setup`] sized for the current overview width and breakpoints.
pub fn view_for_width_bp(
    layout: &DashboardLayout,
    payloads: &[Value],
    setup: Option<&[Value]>,
    overview_width: Option<f64>,
    breakpoints: store::LayoutBreakpoints,
) -> Value {
    let bp = breakpoints.sanitized();
    let active_bp = bp.breakpoint_for_width(overview_width);
    let sources: Vec<_> = SOURCES
        .iter()
        .map(|(id, title)| {
            let payload = payloads
                .iter()
                .find(|v| v["id"] == *id)
                .unwrap_or(&Value::Null);
            let mut source = source_view(id, title, payload);
            for tile in layout.tiles.iter().filter(|t| t.source == *id) {
                offer_saved_row(&mut source, tile);
            }
            source
        })
        .collect();
    let (hidden_tiles, tiles): (Vec<_>, Vec<_>) = layout
        .tiles
        .iter()
        .filter_map(|tile| {
            sources.iter().find(|s| s["id"] == tile.source).map(|s| {
                (
                    tile.hidden,
                    tile_view_at_width_bp(tile, s, overview_width, bp),
                )
            })
        })
        .partition(|(hidden, _)| *hidden);
    let tiles: Vec<_> = tiles.into_iter().map(|(_, tile)| tile).collect();
    let hidden_tiles: Vec<_> = hidden_tiles.into_iter().map(|(_, tile)| tile).collect();
    let mut attention: Vec<_> = sources
        .iter()
        .filter(|s| {
            s["attentionCount"].as_u64().unwrap_or(0) > 0 || !list(s, "warnings").is_empty()
        })
        .map(|s| {
            let tiles: Vec<&DashboardTile> = layout
                .tiles
                .iter()
                .filter(|t| !t.hidden && t.source == s["id"])
                .collect();
            json!({"source":s["id"],"label":s["attentionLabel"],"color":s["attentionColor"],"target":chip_target(s, &tiles)})
        })
        .collect();
    // After the source chips, so within amber it sorts last: it is about
    // configuration, not about a reading.
    if let Some(count) = setup.map(<[Value]>::len).filter(|n| *n > 0) {
        attention.push(setup_chip(count));
    }
    // Severity first: red, then amber, then the rest; a stable sort keeps the
    // source order within a colour.
    attention.sort_by_key(|a| {
        if red(&a["color"]) {
            0
        } else if amber(&a["color"]) {
            1
        } else {
            2
        }
    });
    let attention_all = attention_all(&attention);
    let breakpoints_json = json!({
        "active": active_bp,
        "compactMaxPx": bp.compact_max_px,
        "wideMinPx": bp.wide_min_px,
        "tiers": [
            { "id": "compact", "label": "Compact", "range": format!("< {} px", bp.compact_max_px) },
            { "id": "standard", "label": "Standard", "range": format!("{}–{} px", bp.compact_max_px, bp.wide_min_px.saturating_sub(1)) },
            { "id": "wide", "label": "Wide", "range": format!("≥ {} px", bp.wide_min_px) },
        ],
    });
    json!({"layout":layout,"tiles":tiles,"hiddenTiles":hidden_tiles,"presets":presets(),"sources":sources,"attention":attention,"attentionAll":attention_all,"labels":labels(),"configure":configure(),
        "breakpoints": breakpoints_json,
        // The gap between host cards, which a Machines tile's Full view needs
        // before any `cockpit` answer. (The gap between rows of a list is each
        // tile's own `rowGapPx`.)
        "spacing":SPACING})
}

/// The "Sources · N" chip. It opens Settings, so its target is the route to open
/// rather than a tile or a trouble panel; the Sources page answers which rows.
fn setup_chip(count: usize) -> Value {
    json!({"source":SETUP_CHIP,"label":crate::settings::setup_chip_label(count),
        "color":color::hex(color::AMBER),
        "target":{"settings":{"source":crate::settings::SETUP_ROUTE}}})
}

/// The sentence on every Manage source button.
const MANAGE_LABEL: &str = "Manage source";

/// The panel behind the chip row's `+N more` button: every chip, in the order
/// the row paints them. Each entry opens its own chip's target.
fn attention_all(attention: &[Value]) -> Value {
    let items: Vec<Value> = attention
        .iter()
        .map(|a| json!({"source":a["source"],"label":a["label"],"color":a["color"]}))
        .collect();
    json!({"title":"Needs Attention","intro":"Every source that needs attention, most severe first. Choose one to see why.","items":items})
}

/// Where an attention chip leads: `{"tile": id}` when exactly one visible tile
/// of the source keeps every row needing attention (the rows `in_scope` and the
/// tile's repository selection keep, the same ones its Detail shows), and
/// otherwise `{"trouble": {..}}`, a panel built for the chip. A source's chip
/// never leads to a hidden tile or to a source-wide panel. (The one chip that
/// is not a source's, `Sources · N`, opens Settings: [`setup_chip`].)
///
/// `tiles` are the source's visible tiles, in overview order. A source whose
/// trouble is only a warning has no row to miss, so any tile shows it: its
/// Detail paints the source's whole `warnings`, whatever the tile's scope. The
/// chip may therefore target a narrowed tile (an AI Usage tile scoped to one
/// vendor, say) whose own card shows nothing, because that tile's Detail says
/// why.
fn chip_target(source: &Value, tiles: &[&DashboardTile]) -> Value {
    let needing: Vec<&Value> = list(source, "rows")
        .iter()
        .filter(|r| r["attention"] == true)
        .collect();
    let covering: Vec<&DashboardTile> = tiles
        .iter()
        .copied()
        .filter(|t| {
            let kept = matching_rows(t, source);
            needing
                .iter()
                .all(|r| kept.iter().any(|k| k["id"] == r["id"]))
        })
        .collect();
    if let [only] = covering.as_slice() {
        return json!({"tile": only.id});
    }
    let title = string(source, "title");
    let mut items: Vec<Value> = needing
        .iter()
        .map(|r| json!({"label":r["label"],"value":r["value"],"color":r["color"]}))
        .collect();
    items.extend(
        list(source, "warnings")
            .iter()
            .map(|w| json!({"label":w["text"],"value":"","color":w["color"]})),
    );
    let (intro, add) = match (tiles.len(), covering.len()) {
        (0, _) => (
            format!("No tile on the overview shows {title}."),
            Some(json!({"source":source["id"],"label":"Add tile"})),
        ),
        (1, _) => (
            format!("{} does not show every item.", title_case(&tiles[0].title)),
            None,
        ),
        (n, 0) => (
            format!("None of the {n} {title} tiles shows every item."),
            None,
        ),
        (n, _) => (
            format!("More than one of the {n} {title} tiles shows every item."),
            None,
        ),
    };
    let links: Vec<Value> = tiles
        .iter()
        .map(|t| json!({"id":t.id,"label":format!("Open {} Detail", title_case(&t.title))}))
        .collect();
    json!({"trouble":{"title":format!("{title} needs attention"),"intro":intro,"items":items,"tiles":links,"add":add,
        "manage":{"source":source["id"],"label":MANAGE_LABEL}}})
}

#[cfg(test)]
mod chip_target_tests;

fn presets() -> Value {
    json!([
        {
            "id":"remote-machines",
            "hint":"Keep remote hosts together, with CPU and memory at a glance.",
            "tile":DashboardTile { id:"draft".into(), source:"hosts".into(), title:"Remote Machines".into(), scope:"remote".into(), presentation:"summary".into(), width:"medium".into(), hidden:false, row_limit:"auto".into(), selected_repos:vec![], sort_by:"name".into(), sort_descending:false, runner_view:"list".into(), show_disk:true, ..DashboardTile::new("", "", "", "") }
        },
        {
            "id":"repos-attention",
            "hint":"Focus on repositories with issues in their available readings.",
            "tile":DashboardTile { id:"draft".into(), source:"ghWorkflows".into(), title:"Repos Needing Attention".into(), scope:"attention".into(), presentation:"summary".into(), width:"medium".into(), hidden:false, row_limit:"auto".into(), selected_repos:vec![], sort_by:"name".into(), sort_descending:false, runner_view:"list".into(), show_disk:true, ..DashboardTile::new("", "", "", "") }
        },
        {
            "id":"linux-runners",
            "hint":"See Linux runner availability in one compact tile.",
            "tile":DashboardTile { id:"draft".into(), source:"ghRunners".into(), title:"Linux Runners".into(), scope:"LINUX".into(), presentation:"summary".into(), width:"small".into(), hidden:false, row_limit:"auto".into(), selected_repos:vec![], sort_by:"name".into(), sort_descending:false, runner_view:"grouped".into(), show_disk:true, ..DashboardTile::new("", "", "", "") }
        }
    ])
}

/// What a Configure says about its four ways of saving (#852): the tile's own
/// **Apply** saves this tile and Undo takes it back; a shared control saves
/// apart from it, on its own button (cadence, machine thresholds, a group
/// label's Add) or as soon as it changes (container rules, the group labels'
/// list actions, billing alerts, volume ticks), and Undo never takes it back.
const APPLY_NOTE: &str = "Apply saves this tile\u{2019}s settings from any page, and Undo takes them back. A setting marked shared saves apart from Apply: on its own button, or as soon as you change it (container rules, group label lists, billing alerts, volume ticks). Undo does not take a shared setting back.";

/// Shown inside a shared section whose typed value is not saved when the
/// tile's Apply is pressed. It names no button: the section's own may read
/// Save cadence now, Save thresholds now or Add.
const UNAPPLIED_SHARED: &str = "This section has a change that is not saved yet, and the tile\u{2019}s Apply does not save it. Save it with this section\u{2019}s own button, or clear it, then Apply the tile.";

/// Heads the group of settings every tile of a source shares (#849). They save
/// apart from the tile's Apply, which the note under the tile's own fields
/// explains; the group says whose they are.
const SHARED_HEADING: &str = "Shared with every {source} tile: saved apart from Apply";

/// Sources whose view pages hold two fields or fewer in all (#849): their
/// Configure shows those fields on the tile's own page with no switch. Derived
/// from `pageFields`, so a view or field added there needs no list kept here.
fn single_page_sources(page_fields: &Value) -> Vec<&'static str> {
    SOURCES
        .iter()
        .filter(|(id, _)| {
            let count = page_fields
                .as_object()
                .into_iter()
                .flat_map(|pages| pages.values())
                .flat_map(|fields| fields.as_array().into_iter().flatten())
                .filter(|f| match f["sources"].as_array() {
                    None => true,
                    Some(only) => only.iter().any(|s| s == id),
                })
                .count();
            count <= 2
        })
        .map(|(id, _)| *id)
        .collect()
}

/// The settings list's **Tiles** group: a page per tile on the dashboard in its
/// order, then the hidden ones, then one per type that has no tile although a
/// source in `fed` feeds it. `fed` is `None` until the credentials have been
/// read: unknown is not "set up", so no type is listed then.
pub fn tiles_group(tiles: &[crate::settings::OverviewTile], fed: Option<&[&str]>) -> Value {
    let page = |tile: &crate::settings::OverviewTile, note: Value| json!({"page": format!("tile:{}", tile.id), "title": title_case(&tile.title), "note": note});
    let (hidden, shown): (Vec<_>, Vec<_>) = tiles.iter().partition(|tile| tile.hidden);
    let mut items: Vec<Value> = shown.into_iter().map(|t| page(t, Value::Null)).collect();
    items.extend(hidden.into_iter().map(|t| page(t, json!("Hidden"))));
    items.extend(
        SOURCES
            .iter()
            .filter(|(id, _)| fed.is_some_and(|fed| fed.contains(id)))
            .filter(|(id, _)| !tiles.iter().any(|tile| tile.source == *id))
            .map(|(id, title)| {
                json!({"page": format!("tile-type:{id}"), "title": title_case(title), "note": "Not on dashboard"})
            }),
    );
    json!({"id": "tiles", "heading": "Tiles", "sections": [], "items": items})
}

/// One tile setting on its page. `sources` empty means every tile has it.
fn page_field(
    id: &str,
    label: &str,
    kind: &str,
    sources: &[&str],
    undo_name: &str,
    options: &[(Value, &str)],
    help: &str,
) -> Value {
    let options: Vec<Value> = options
        .iter()
        .map(|(value, label)| json!({"value": value, "label": label}))
        .collect();
    let sources = (!sources.is_empty()).then_some(sources);
    json!({"id": id, "label": label, "kind": kind, "sources": sources, "undoName": undo_name,
        "options": options, "help": help})
}

/// A tile page's own settings, in the order and under the headings it shows
/// them. The page paints this and saves each field on its own; `options` empty
/// on a select means its choices come from the reading (what to show, position).
fn page_sections() -> Value {
    let table_list = [(json!("table"), "Table"), (json!("list"), "List")];
    let number = |mut field: Value, range: std::ops::RangeInclusive<u8>| {
        field["min"] = json!(range.start());
        field["max"] = json!(range.end());
        field
    };
    json!([
        {"id": "display", "heading": "Display", "fields": [
            page_field("title", "Tile name", "text", &[], "name", &[], ""),
            page_field("scope", "Show", "select", &[], "what it shows", &[], ""),
            page_field("selectedRepos", "Repositories in this tile", "checks", &["ghWorkflows"], "repositories", &[],
                "Leave all unchecked to include every repo in this scope, including new repos."),
            page_field("presentation", "Presentation", "select", &[], "presentation",
                &[(json!("summary"), "Summary"), (json!("detailed"), "Detailed")], ""),
            page_field("rowLimit", "Rows to show", "select", &["ghWorkflows", "ghRunners"], "rows to show",
                &[(json!("auto"), "Automatic"), (json!("5"), "5"), (json!("10"), "10"), (json!("20"), "20"),
                  (json!("50"), "50"), (json!("all"), "All")], ""),
            page_field("showDisk", "Disk strip", "select", &["hosts"], "Disk strip",
                &[(json!(true), "Show"), (json!(false), "Hide")], ""),
            page_field("runnerView", "Runner view", "select", &["ghRunners"], "runner view",
                &[(json!("list"), "Individual runners"), (json!("grouped"), "By OS, architecture and group labels")], ""),
            page_field("repoLayout", "Layout", "select", &["ghWorkflows"], "layout",
                &[(json!(REPO_LAYOUTS[0]), "Cards"), (json!(REPO_LAYOUTS[1]), "Sections")],
                "Cards gives each owner its own box; Sections lists every owner in one table. The tile and its Full view both use it."),
        ]},
        {"id": "layout", "heading": "Layout", "fields": [
            page_field("width", "Width", "select", &[], "width",
                &[(json!("tiny"), "Tiny (1/4)"), (json!("small"), "Small (1/3)"), (json!("medium"), "Medium (1/2)"),
                  (json!("large"), "Large (2/3)"), (json!("xlarge"), "X-Large (3/4)"), (json!("wide"), "Full")], ""),
            page_field("rowSpan", "Height", "select", &[], "height",
                &[(json!(1), "1 row"), (json!(2), "2 rows")], ""),
            page_field("position", "Position", "select", &[], "position", &[], ""),
        ]},
        {"id": "detail", "heading": "Detail", "fields": [
            page_field("detailView", "Detail layout", "select", &[], "Detail layout", &table_list,
                "Whether this tile\u{2019}s Detail lists its rows as a table or as a list."),
        ]},
        {"id": "full", "heading": "Full view", "fields": [
            number(page_field("coreRowSpan", "CPU core rows", "number", &["hosts"], "CPU core rows", &[],
                "How many rows tall the per-core CPU grid is on every host card in this tile\u{2019}s Full view."), CORE_ROW_SPAN_RANGE),
            page_field("hostOverflow", "When host cards don\u{2019}t fit", "select", &["hosts"], "host card layout",
                &[(json!("stack"), crate::settings::host_overflow_label(HostOverflowMode::Stack)),
                  (json!("tabs"), crate::settings::host_overflow_label(HostOverflowMode::Tabs))],
                "What this tile\u{2019}s Full view does when the window is too narrow to show host cards side by side."),
            page_field("runnerFullView", "Full view layout", "select", &["ghRunners"], "Full view layout", &table_list,
                "Whether this tile\u{2019}s Full view lists runners as a table or as a list. Detail has its own choice."),
            number(page_field("rowGapPx", "Row spacing (px)", "number", &[], "row spacing", &[],
                "Space between two rows of the same list in this tile\u{2019}s views. 0 sits them flush, which is the default: it decides how many rows fit on screen."), ROW_GAP_PX_RANGE),
        ]},
    ])
}

/// The words and structure of a tile's Configure switch (#647): which pages it
/// has, which view settings each page holds and for which sources, and the
/// label, range and help of each. The pages are `TILE_VIEWS` behind **This
/// tile**, so a view added there appears in the View menu and here together;
/// the frontend lays out what this hands it and composes no sentence.
fn configure() -> Value {
    let mut pages = vec![json!({"id":OWN_PAGE,"label":"This tile"})];
    pages.extend(
        TILE_VIEWS
            .iter()
            .map(|(id, label)| json!({"id":id,"label":label})),
    );
    let page_fields = json!({
        "detail": [{"field":"detailView","sources":null}],
        "full": [
            {"field":"coreRowSpan","sources":["hosts"]},
            {"field":"hostOverflow","sources":["hosts"]},
            {"field":"runnerFullView","sources":["ghRunners"]},
            {"field":"rowGapPx","sources":null},
        ],
    });
    let table_list = json!([{"id":"table","label":"Table"},{"id":"list","label":"List"}]);
    json!({
        "sections": page_sections(),
        "previewHeading": "Preview",
        "otherViewsHeading": "Other views",
        "sharedByHeading": "Every {source} tile",
        "sharedNote": "Saved as you change it. Undo does not cover these.",
        "switchLabel": "Settings for",
        "everyViewHeading": "Every view of this tile",
        // Heads the settings every tile of a source shares, laid out after the
        // tile's own (#849). `{source}` is the source's title, filled in by the
        // frontend. A section shared across two sources names its tiles itself.
        "sharedHeading": SHARED_HEADING,
        "singlePageSources": single_page_sources(&page_fields),
        "applyNote": APPLY_NOTE,
        "pages": pages,
        // The page that holds the tile's own fields, and the page Edit opens
        // from inside a tile's Full view. Both name an entry of `pages`.
        "ownPage": OWN_PAGE,
        "editFromFullPage": FULL_VIEW,
        // Which settings each view page holds. `sources` is null for every
        // source. `This tile` holds the settings the editor already shows.
        "pageFields": page_fields,
        "detailView": {"label":"Detail layout","options":table_list,"help":"Whether this tile\u{2019}s Detail lists its rows as a table or as a list."},
        "runnerFullView": {"label":"Full view layout","options":table_list,"help":"Whether this tile\u{2019}s Full view lists runners as a table or as a list. Detail has its own choice."},
        // On This tile's page rather than one view's: the overview tile and
        // its Full view both follow it. Only the sources listed show it.
        "repoLayout": {
            "label":"Layout",
            "options":[{"id":REPO_LAYOUTS[0],"label":"Cards"},{"id":REPO_LAYOUTS[1],"label":"Sections"}],
            "help":"Cards gives each owner its own box; Sections lists every owner in one table. The tile and its Full view both use it.",
            "sources":["ghWorkflows"],
        },
        "coreRowSpan": {"label":"CPU core rows","min":CORE_ROW_SPAN_RANGE.start(),"max":CORE_ROW_SPAN_RANGE.end(),"help":"How many rows tall the per-core CPU grid is on every host card in this tile\u{2019}s Full view."},
        "hostOverflow": {
            "label":"When host cards don\u{2019}t fit",
            "options":[
                {"id":"stack","label":crate::settings::host_overflow_label(HostOverflowMode::Stack)},
                {"id":"tabs","label":crate::settings::host_overflow_label(HostOverflowMode::Tabs)},
            ],
            "help":"What this tile\u{2019}s Full view does when the window is too narrow to show host cards side by side.",
        },
        "rowGapPx": {"label":"Row spacing (px)","min":ROW_GAP_PX_RANGE.start(),"max":ROW_GAP_PX_RANGE.end(),"help":"Space between two rows of the same list in this tile\u{2019}s views. 0 sits them flush, which is the default: it decides how many rows fit on screen."},
    })
}

pub(crate) fn labels() -> Value {
    let entries = [
        ("subtitle", "Overview"),
        ("settings", crate::settings::OPEN_LABEL),
        ("settingsUpdate", crate::update::WAITING_SETTINGS_LABEL),
        ("cockpitFailed", COCKPIT_LOAD_FAILED),
        ("tileReadFailed", TILE_READ_FAILED),
        ("fitHeight", "Fit window to tiles"),
        ("edit", "Edit dashboard"),
        ("done", "Done editing"),
        ("add", "Add tile"),
        ("undo", "Undo"),
        // Undo says what it takes back. `{field}` is a page field's `undoName`.
        ("undoNamed", "Undo {title} {field}"),
        ("undoAdded", "Undo adding {title}"),
        ("undoRemoved", "Undo removing {title}"),
        ("undoHidden", "Undo hiding {title}"),
        ("undoShown", "Undo showing {title}"),
        ("undoMoved", "Undo moving {title}"),
        ("undoSorted", "Undo sorting {title}"),
        ("showTile", "Show on dashboard"),
        ("volumeMachine", "Machine"),
        ("addToDashboard", "Add to dashboard"),
        ("attention", "Needs Attention"),
        ("quiet", "No attention items in available readings."),
        (
            "editHint",
            "Drag tiles or use the arrows. Hiding a tile keeps its source monitored.",
        ),
        ("empty", "No tiles in this view. Add a tile or restore a hidden one."),
        ("view", "View"),
        ("table", "Table"),
        ("detailList", "List"),
        ("detailView", "Detail view"),
        ("volume", "Volume"),
        ("used", "Used"),
        ("total", "Total"),
        ("use", "Use"),
        ("hideVolume", "Hide"),
        ("unhideVolume", "Unhide"),
        ("hiddenVolume", "Hidden"),
        ("hideVolumeHelp", "Hide this volume: it stays measured, but leaves the Disk meter, the status line and attention."),
        ("volumeHidden", "Volume hidden. It no longer counts toward Disk or attention."),
        ("volumeUnhidden", "Volume shown again."),
        ("volumeHideFailed", "Could not save the volume change. Nothing was changed."),
        ("groupLabelsFailed", "Could not save the group labels. Nothing was changed."),
        ("noContainerRules", "No rules \u{2014} every container is listed as it is."),
        ("cadenceFailed", "Could not save the poll cadence. Nothing was changed."),
        ("containerRulesFailed", "Could not save the container rules. Nothing was changed."),
        ("machineAlertsFailed", "Could not save the machine alert limits. Nothing was changed."),
        ("billingAlertsFailed", "Could not save the billing alerts. Nothing was changed."),
        ("hiddenVolumes", HIDDEN_VOLUMES_LABEL),
        ("hiddenVolumesHelp", "Unticked volumes are still measured, but they are left off the Machines tile and the Hosts panel, and a full one raises no attention. Hide and Unhide on the Disk strip and in Detail change the same list."),
        ("hiddenVolumesNone", "No volumes reported yet."),
        ("expandDetails", "Expand or collapse resource details"),
        ("configure", "Configure"),
        ("hide", "Hide"),
        ("earlier", "Move earlier"),
        ("later", "Move later"),
        ("move", "Move"),
        ("close", "Close"),
        ("apply", "Apply"),
        ("discard", "Discard"),
        ("discardPrompt", "Discard changes to {title}?"),
        ("unappliedShared", UNAPPLIED_SHARED),
        ("warningAcknowledged", "Warning acknowledged. Critical alerts remain enabled."),
        ("warningAcknowledgementCleared", "Acknowledgement cleared. Warnings need attention again."),
        ("warningAcknowledgementFailed", "Could not save the warning acknowledgement. Your previous choice is still active."),
        ("duplicate", "Duplicate tile"),
        ("name", "Tile name"),
        ("scope", "Show"),
        ("presentation", "Presentation"),
        ("width", "Width"),
        ("rowSpan", "Height"),
        ("rowSpan1", "1 row"),
        ("rowSpan2", "2 rows"),
        ("rowLimit", "Rows to show"),
        ("auto", "Automatic"),
        ("all", "All"),
        ("runnerView", "Runner view"),
        ("list", "Individual runners"),
        ("grouped", "By OS, architecture and group labels"),
        ("showDisk", "Disk strip"),
        ("diskShown", "Show"),
        ("diskHidden", "Hide"),
        ("selectedRepos", "Repositories in this tile"),
        ("reposHint", "Leave all unchecked to include every repo in this scope, including new repos."),
        ("ascending", "Ascending"),
        ("descending", "Descending"),
        ("position", "Position"),
        ("positionCurrent", "Keep current position"),
        ("positionStart", "At the beginning"),
        ("positionEnd", "At the end"),
        ("positionAfter", "After {title}"),
        ("placementPreview", "Dashboard placement"),
        (
            "placementHint",
            "Preview the order and widths. Your tile is highlighted.",
        ),
        ("positionMissing", "Position no longer available"),
        (
            "positionUnavailable",
            "That tile is no longer visible. Choose another position.",
        ),
        ("summary", "Summary"),
        ("detailed", "Detailed"),
        ("tiny", "Tiny (1/4)"),
        ("tinyShort", "1/4"),
        ("small", "Small (1/3)"),
        ("smallShort", "1/3"),
        ("medium", "Medium (1/2)"),
        ("mediumShort", "1/2"),
        ("large", "Large (2/3)"),
        ("largeShort", "2/3"),
        ("xlarge", "X-Large (3/4)"),
        ("xlargeShort", "3/4"),
        ("wide", "Full"),
        ("wideShort", "Full"),
        ("editBreakpoint", "Sizing for {label} ({range})."),
        ("catalog", "Add a tile"),
        ("presets", "Start with a preset"),
        ("presetsHint", "Customize its name, scope and placement before adding."),
        ("allSources", "All tiles"),
        (
            "catalogHint",
            "Choose what to monitor, then set this tile's scope and size.",
        ),
        ("restore", "Restore"),
        ("restored", "Tile restored in its saved position."),
        ("hiddenTiles", "Hidden tiles"),
        ("hiddenCount", "Hidden tiles · {count}"),
        ("hiddenHint", "Saved here with their scope, size and position. Select a tile to preview its current readings."),
        ("hiddenEmpty", "No hidden tiles. Tiles you hide will be saved here to restore later."),
        ("hideSaved", "Tile hidden. Restore it from Hidden tiles, or Undo."),
        ("remove", "Remove tile"),
        ("removeNote", "Removing a tile keeps its source and monitoring. Undo brings the tile back."),
        ("removed", "Tile removed. Its source is still monitored. Undo restores the tile."),
        ("fullView", "Full view"),
        // The panel commands' own refusal: a tile's Full view that loses its
        // tile says what they would.
        ("tileGone", crate::tile_scope::TILE_GONE),
        ("back", "Overview"),
        ("manage", MANAGE_LABEL),
        ("attentionMore", "+{count} more"),
        ("editScope", "Choose scope"),
        ("tilePreview", "Tile preview"),
        (
            "previewHint",
            "Current readings · saves in your chosen position",
        ),
        ("previewLoading", "Updating preview…"),
        (
            "previewFailed",
            "Preview unavailable. Your draft is still here.",
        ),
        ("openRepo", "Open on GitHub"),
        ("saved", "Dashboard saved."),
        (
            "failed",
            "Could not save the dashboard. Your previous layout is still active.",
        ),
        ("loading", "Loading overview…"),
        (
            "loadFailed",
            "Could not refresh the overview. Displayed readings may be out of date.",
        ),
        ("retry", "Retry"),
        ("hidden", "hidden"),
        ("preview", "Sample data · changes are not saved"),
        (
            "noSave",
            "This preview cannot save changes. Open Solador to edit your dashboard.",
        ),
        ("duplicateSuffix", " copy"),
        ("missingScope", "Resource no longer available"),
        (
            "missingReading",
            "No current reading is available for this resource.",
        ),
        (
            "scopeNote",
            "This tile has its own scope; other tiles and sources are unchanged.",
        ),
    ];
    Value::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), json!(value)))
            .collect(),
    )
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod tile_scope_ids_tests;
