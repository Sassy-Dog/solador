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
            || !["small", "medium", "wide"].contains(&tile.width.as_str())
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
/// for every row; an unknown `item:` speaks for none.
pub(crate) fn ai_scope_rows(scope: &str) -> Vec<&'static str> {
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

/// The vendor scope (`anthropic`, `openai` or `copilot`) an AI Usage row answers
/// to, beside the block scopes `plans` and `claude`. The ids are the payload's
/// (`plan_usage::CLAUDE_ID`, `usage::ANTHROPIC_API_ID` and their OpenAI and
/// Copilot counterparts); a row id this does not know (a saved `item:` for a
/// source no longer there) belongs to no vendor.
pub(crate) fn vendor_of(row_id: &str) -> Option<&'static str> {
    use crate::plan_usage::{ANTIGRAVITY_ID, CLAUDE_ID, CODEX_ID};
    use crate::usage::{
        ANTHROPIC_API_ID, COPILOT_ORG_ID, COPILOT_PERSONAL_ID, COPILOT_PLAN_ID, OPENAI_API_ID,
    };
    match row_id {
        CLAUDE_ID | ANTHROPIC_API_ID | CLAUDE_TODAY_ID => Some("anthropic"),
        CODEX_ID | OPENAI_API_ID => Some("openai"),
        COPILOT_ORG_ID | COPILOT_PERSONAL_ID | COPILOT_PLAN_ID => Some("copilot"),
        ANTIGRAVITY_ID => Some("antigravity"),
        _ => None,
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

/// One row per plan, carrying the Machines tile's meters. Its id is the plan
/// section's, never built from its label, which carries a plan name that can
/// change (Anthropic renamed Max 20x to Ultra). Only red asks for attention:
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
            r["metrics"] = plan["metrics"].clone();
            // The Copilot card's billing halves; absent on a plan with none.
            if !plan["halves"].is_null() {
                r["halves"] = plan["halves"].clone();
            }
            // Rust's sentence on where the figures are from when they are not
            // the plan read's (Claude Code's status line, while Anthropic
            // refuses the read); absent on a plan with none (#808).
            if !plan["source"].is_null() {
                r["source"] = plan["source"].clone();
            }
            add_scope(&mut r, "plans");
            add_vendor_scope(&mut r);
            r
        })
        .collect()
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
                    r["detail"] = json!(string(&p["rollupsMessage"], "text"));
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
    scopes.extend(
        rows.iter()
            .map(|r| json!({"value":format!("item:{}",string(r,"id")),"label":string(r,"label")})),
    );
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
            "Claude, Codex and Copilot plan limits, API spend, Copilot's additional usage and Claude Code logs"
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
mod detail_table_tests {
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
        let rows = vec![
            json!({"details":[{"label":"Labels","value":"self-hosted, macOS, ARM64, xcode-16"}]}),
        ];
        let columns = detail_columns("ghRunners", &rows);
        let labels = columns.iter().find(|c| c["label"] == "Labels").unwrap();
        assert_eq!(labels["width"], 170);
    }
}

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

fn tile_view(tile: &DashboardTile, source: &Value) -> Value {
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
    let by_owner = (tile.source == "ghWorkflows").then(|| owner_groups(tile, &matching, limit));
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
        "id":tile.id,"source":tile.source,"title":title_case(&tile.title),"width":tile.width,"presentation":tile.presentation,"scopeLabel":scope_label,"rows":shown,"empty":empty,"emptyAction":empty_action,"warnings":warnings,"moreLabel":more,"moreCount":hidden,"footer":footer,
        "rowLimit":tile.row_limit,"runnerView":tile.runner_view,"showDisk":tile.show_disk,"sortBy":tile.sort_by,"sortDescending":tile.sort_descending,"selectedRepos":tile.selected_repos,
        "coreRowSpan":tile.core_row_span,"hostOverflow":tile.host_overflow.as_str(),"rowGapPx":tile.row_gap_px,"detailView":tile.detail_view,"runnerFullView":tile.runner_full_view,"repoLayout":tile.repo_layout,
        "fullLoading":FULL_LOADING,"views":TILE_VIEWS.iter().chain(std::iter::once(&CONFIGURE_ACTION)).map(|(id, label)| json!({"id":id,"label":label})).collect::<Vec<_>>(),"fullNote":full_note,
        "sortColumns":sort_columns});
    // Set apart: keeps the `json!` literal well under the macro recursion limit.
    view["rowSpan"] = json!(tile.row_span);
    view["warningAction"] = warning_action;
    view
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
fn owner_groups(tile: &DashboardTile, matching: &[&Value], limit: usize) -> OwnerGroups {
    use viewmodel::repo_owners::{
        card_columns, card_is_narrow, card_order, group_by_owner, owner_card_columns, owner_row,
        totals_text, CARD_SPAN_ROWS,
    };
    let rows: Vec<_> = matching
        .iter()
        .map(|r| owner_row(r, string(r, "id")))
        .collect();
    // A spanning owner splits into every column the tile width allows; the
    // row of small owners takes no more columns than it has owners.
    let split_columns = owner_card_columns(&tile.width);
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
    let columns = card_columns(&tile.width, small_owners);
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
        narrow: card_is_narrow(&tile.width, narrowest),
    }
}

/// Same scope and truncation rules as a saved tile, using cached readings only.
pub fn preview(tile: &DashboardTile, snapshot: &Value) -> Result<Value, String> {
    validate(&DashboardLayout {
        revision: 0,
        legacy_detail_views: Default::default(),
        tiles: vec![tile.clone()],
    })?;
    let source = list(snapshot, "sources")
        .iter()
        .find(|s| s["id"] == tile.source)
        .ok_or("That tile type is not available.")?;
    Ok(tile_view(tile, source))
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
    let sources: Vec<_> = SOURCES
        .iter()
        .map(|(id, title)| {
            let payload = payloads
                .iter()
                .find(|v| v["id"] == *id)
                .unwrap_or(&Value::Null);
            source_view(id, title, payload)
        })
        .collect();
    let (hidden_tiles, tiles): (Vec<_>, Vec<_>) = layout
        .tiles
        .iter()
        .filter_map(|tile| {
            sources
                .iter()
                .find(|s| s["id"] == tile.source)
                .map(|s| (tile.hidden, tile_view(tile, s)))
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
    json!({"layout":layout,"tiles":tiles,"hiddenTiles":hidden_tiles,"presets":presets(),"sources":sources,"attention":attention,"attentionAll":attention_all,"labels":labels(),"configure":configure(),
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
        ("title", "Solador"),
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
        ("attention", "Needs Attention"),
        ("attentionNote", "All sources, even without a tile"),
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
        ("small", "Small"),
        ("medium", "Medium"),
        ("wide", "Wide"),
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
mod tests {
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
        let runners = tile_view(&configured_tile("ghRunners", json!({})), &owners_source());
        assert_eq!(runners["cardCounts"], Value::Null);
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
            let draft: DashboardTile =
                serde_json::from_value(source["defaultTile"].clone()).unwrap();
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
            serde_json::from_str(include_str!("../../../tests/fixtures/snapshot_mac.json"))
                .unwrap();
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
            string(waiting, "detail")
                .starts_with("Approval needed · acme/flywheel · longest running:"),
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
        let payload = crate::usage::ai_usage_view(&state, crate::plan_usage::PlanInputs::OFF, 1);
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
            let payload = ai_usage_view(state, logs, now);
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
        let payload = ai_usage_view(&measured, logs, now);
        let source = source_view("aiUsage", "AI Usage", &payload);
        let r = list(&source, "rows")
            .iter()
            .find(|r| string(r, "id") == CLAUDE_TODAY_ID)
            .unwrap();
        assert_eq!(r["value"], "1.2M today");
        assert_eq!(r["detail"], "");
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
        let payload = crate::usage::ai_usage_view(&state, crate::usage::FIXTURE_PLANS, now);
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
            let payload = crate::usage::ai_usage_view(&state, inputs, now);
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
                crate::usage::ai_usage_view(state, crate::plan_usage::PlanInputs::OFF, now);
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
            let payload = crate::usage::ai_usage_view(state, inputs, now);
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
            let payload = crate::usage::ai_usage_view(state, inputs, now);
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
        let late =
            json!({"footer":{"text":"stale","color":color::hex(color::AMBER)},"freshness":null});
        let source = source_view("actionsBilling", "Actions billing", &late);
        assert_eq!(list(&source, "warnings").len(), 1);
    }

    #[test]
    fn warnings_keep_severity_and_runtime_failures_survive_the_overview() {
        let warning = json!({"budget":{"label":"Budget","value":"85%","bar":{"color":color::hex(color::AMBER)}}});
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
}

#[cfg(test)]
mod tile_scope_ids_tests {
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
            Some(
                "This resource has no current reading. Review its source or choose another scope."
            )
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
}
