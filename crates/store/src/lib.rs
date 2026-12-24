//! Persistent app state for the cross-platform shell: settings, hosts, tracked
//! repos — plus the credential-store wrappers for the things that must *never*
//! land in that file.
//!
//! The original app splits storage three ways — Keychain for secrets,
//! `@AppStorage` for scalar preferences, its persistence layer for `MonitoredHost` /
//! `TrackedRepo`. Two of those three are non-secret and small, so this crate
//! collapses them into one JSON file and keeps the third exactly where it was:
//! the OS credential store ([`secrets`]). The split that matters is preserved;
//! the split that was an artifact of three Apple frameworks is not.
//!
//! ```no_run
//! # fn main() -> Result<(), store::StoreError> {
//! // Whether the pre-existing GitHub credential holds a token is the caller's
//! // to answer — this crate reads the OS credential store for nobody.
//! let github_token_present = false;
//! let mut store = store::Store::open(github_token_present)?;
//! store.upsert_host(store::Host::new("ubu-01", "100.100.100.100"));
//! store.save()?;
//! # Ok(()) }
//! ```
//!
//! This crate is a pure library: it reads and writes its own file and nothing
//! else. Wiring it into the Tauri shell is a later slice.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub mod accounts;
pub mod actions_billing_alerts;
pub mod containers;
pub mod dashboard;
pub mod hosts;
pub mod machine_alerts;
pub mod repos;
pub mod runners;
pub mod secrets;
pub mod settings;
pub mod source_save;
pub mod statusvendors;

#[cfg(test)]
mod upgrade_tests;

pub use accounts::{VendorAccount, VendorKind};
pub use containers::{
    matches_glob, presence_key, records_for_host, seeded_rules, ContainerGroupRule,
    ContainerPresenceRecord, ContainerRuleAction, DEFAULT_GRACE_SECS, LOCAL_HOST_SCOPE,
};
pub use dashboard::{DashboardLayout, DashboardTile, Minimized, SHIPPED_TILES};
pub use hosts::{Host, DEFAULT_AGENT_PORT};
pub use repos::{seeded_repos, TrackedRepo};
pub use runners::RunnerRosterRecord;
pub use secrets::{CredentialStore, KeyringStore, MemoryCredentialStore, SecretError, SecretKey};
pub use settings::{
    HostOverflowMode, LayoutBreakpoints, Settings, BREAKPOINT_PX_RANGE,
    DEFAULT_COMPACT_BREAKPOINT_PX, DEFAULT_WIDE_BREAKPOINT_PX, MIN_BREAKPOINT_GAP_PX,
};
pub use statusvendors::StatusVendor;

/// Schema version stamped into every file this crate writes.
///
/// The envelope exists so a migration has something to branch on. A file
/// declaring a *higher* version is refused rather than downgraded — see
/// [`StoreError::UnsupportedVersion`].
///
/// - **1** — the original envelope. Exactly one GitHub credential, named by
///   [`SecretKey::GitHubAccessToken`], implicitly owning every tracked repo.
/// - **2** — [`StoreData::accounts`] plus [`TrackedRepo::account_id`], so a
///   repo names the account that fetches it (#283). Reaching 2 is **one-way**:
///   a build that reads 1 refuses a file stamped 2 outright, by the same
///   fail-closed rule that makes this constant worth having. See
///   `migrate_v1_to_v2`.
/// - **3** — the Settings GitHub tab retires into accounts: the standalone
///   token's implicit legacy identity becomes a real [`VendorAccount`], the
///   global `github_org` moves onto [`VendorAccount::orgs`], and every
///   [`RunnerRosterRecord`] names the org it was sighted in. See
///   `migrate_v2_to_v3`.
pub const STORE_VERSION: u32 = 3;

/// Directory under the platform config dir, named for the app's bundle id:
/// `~/Library/Application Support/app.solador.desktop` on macOS,
/// `%APPDATA%\app.solador.desktop` on Windows. An install that predates the
/// rename is adopted once by [`Store::adopt_legacy_dir`].
pub const APP_DIR_NAME: &str = "app.solador.desktop";

/// The data directory this app used before it was renamed.
///
/// Kept so an upgrade does not silently look like a first launch: hosts, the
/// tracked portfolio, the dashboard layout and every container rule live in that
/// one file, and an app that quietly starts empty is indistinguishable from an
/// app that lost them.
pub const LEGACY_APP_DIR_NAME: &str = "com.sassydog.devcanopy.app";

/// The one file the whole store lives in.
pub const STORE_FILE_NAME: &str = "store.json";

/// Seconds since the UNIX epoch.
///
/// A clock behind the epoch yields `0` rather than panicking — a nonsense
/// creation date is not worth taking the process down for.
pub(crate) fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Anything that can go wrong reading or writing the store file.
///
/// Every variant names the path it happened on, because "the store failed" is
/// unactionable when the answer is usually a permissions problem on one file.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// No per-user config directory on this platform (no `HOME`/`%APPDATA%`).
    #[error("this platform has no config directory for the current user")]
    NoConfigDir,
    /// A filesystem operation failed. `action` is a verb phrase, so the
    /// rendered message reads as a sentence.
    #[error("could not {action} {}: {source}", path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// The file exists but is not a store. Deliberately an error and not a
    /// silent reset: clobbering a file we failed to understand is how a
    /// configuration disappears.
    #[error("{} is not a valid Solador store: {source}", path.display())]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    /// Written by a newer build. Fails closed — loading it would mean saving
    /// it back with this build's narrower schema, dropping whatever the newer
    /// build added.
    #[error("{} was written by a newer build (version {found}, this build reads {expected})", path.display())]
    UnsupportedVersion {
        path: PathBuf,
        found: u32,
        expected: u32,
    },
    /// Serialising the in-memory state failed (a non-finite `f64`, say).
    #[error("could not serialize the store: {0}")]
    Serialize(#[source] serde_json::Error),
}

/// The versioned envelope — exactly what lands on disk.
///
/// `#[serde(default)]` on the container is the forward-compatibility rule:
/// a missing section takes its default and an unknown section is ignored, so
/// a file from either side of a schema change still opens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoreData {
    /// Schema version — see [`STORE_VERSION`].
    pub version: u32,
    /// Non-secret scalar preferences.
    #[serde(default = "Settings::before_sources_were_added")]
    pub settings: Settings,
    /// Watched hosts, in user-visible order.
    pub hosts: Vec<Host>,
    /// Tracked repo portfolio, in user-visible order.
    pub repos: Vec<TrackedRepo>,
    /// Vendor accounts, in user-visible order — one credential per *account*,
    /// which is what makes "this repo belongs to my other GitHub login"
    /// representable (#283).
    ///
    /// `#[serde(default)]` so a v1 file still opens; an absent section is what
    /// `migrate_v1_to_v2` fills in, and it is deliberately allowed to stay
    /// empty. There is nothing to seed: an account names a credential, and
    /// this crate never invents one.
    #[serde(default)]
    pub accounts: Vec<VendorAccount>,
    /// Operator-added status vendors, in user-visible order.
    ///
    /// `#[serde(default)]` so a `store.json` written before this key existed
    /// still opens — an absent key is an install that never added one, and
    /// there is nothing to seed: the Services panel derives its tiles rather
    /// than shipping a list (#284), so an empty vec is a complete answer and
    /// not a "never configured" case to keep apart from it.
    #[serde(default)]
    pub status_vendors: Vec<StatusVendor>,
    /// Containers panel grouping rules.
    ///
    /// `None` is "never configured" (an absent, null or unreadable value) and
    /// yields [`containers::seeded_rules`]; `Some(vec![])` is a user who
    /// deliberately cleared every rule and is respected as-is. Collapsing the
    /// two would either resurrect deleted rules on every launch or ship an
    /// unconfigured panel with no grouping at all — see
    /// [`Store::container_rules`].
    #[serde(default, deserialize_with = "containers::lenient_rules")]
    pub container_rules: Option<Vec<ContainerGroupRule>>,
    /// Presence memory for expected containers, keyed `"<host>|<name>"`.
    ///
    /// A `BTreeMap` rather than a `HashMap` so the file's key order is stable
    /// across saves — a map that reorders itself makes every save a diff.
    #[serde(default)]
    pub container_presence: BTreeMap<String, ContainerPresenceRecord>,
    /// Auto-learned self-hosted runner names, so the Runners panel can say
    /// "mac-s2 *should* be here" about a runner that de-registered between
    /// jobs. GitHub's registered list only ever reports what exists right now;
    /// this is the memory that makes an absence visible.
    ///
    /// A plain `Vec` (not a map keyed by name) because `github::roster` owns
    /// the de-duplication and the by-name ordering, and it hands back exactly
    /// this list. An empty list is a perfectly good roster — unlike
    /// [`StoreData::container_rules`] there is nothing to seed, so there is no
    /// "never configured" case to keep apart from it.
    #[serde(default)]
    pub runner_roster: Vec<RunnerRosterRecord>,
    /// The runner labels the operator groups runners by, in priority order. An
    /// OS · architecture splits only where a runner carries one of them: there
    /// a runner joins the group of the first listed label it carries, and one
    /// carrying none — or whose labels were never recorded — is `other`
    /// (`viewmodel::dashboard::runner_group`).
    ///
    /// Empty is the plain OS · architecture grouping, and it is what a store
    /// that never set any holds. Nothing is seeded, for the reason
    /// [`StoreData::container_rules`] seeds nothing: labels are whatever one
    /// operator's fleet uses, and a shipped label would group a stranger's
    /// runners by a rule they never wrote.
    #[serde(default)]
    pub runner_group_labels: Vec<String>,
    /// **Retired (#647): Solador's Full view arrangement, read once and never
    /// written.** Only the first breakpoint's host-overflow mode survives, as the
    /// source of [`Store::open_in`]'s copy onto every Machines tile; the rest of
    /// the arrangement has nothing left to arrange. See [`lenient_layout_overflow`].
    #[serde(
        default,
        rename = "layout",
        skip_serializing,
        deserialize_with = "lenient_layout_overflow"
    )]
    pub legacy_layout_overflow: Option<HostOverflowMode>,
    /// Overview composition.
    #[serde(default)]
    pub dashboard: Option<DashboardLayout>,
}

impl Default for StoreData {
    /// An *empty* store — note `repos` is empty, not seeded. Seeding is a
    /// first-run event owned by [`Store::open_in`], not a property of the
    /// default value, or every "reset to defaults" path would resurrect repos
    /// the user deleted.
    fn default() -> Self {
        StoreData {
            version: STORE_VERSION,
            settings: Settings::default(),
            hosts: Vec::new(),
            repos: Vec::new(),
            accounts: Vec::new(),
            status_vendors: Vec::new(),
            container_rules: None,
            container_presence: BTreeMap::new(),
            runner_roster: Vec::new(),
            runner_group_labels: Vec::new(),
            legacy_layout_overflow: None,
            dashboard: None,
        }
    }
}

impl StoreData {
    /// The one-time upgrade copy of #647: the view settings that were global
    /// move onto the tiles they applied to, then the globals are taken so the
    /// next save drops them.
    ///
    /// * `core_row_span` -> every Machines tile;
    /// * `row_gap_px` -> every tile;
    /// * the first breakpoint's host overflow (else `host_overflow_mode`) ->
    ///   every Machines tile;
    /// * each source's `detailViews` entry -> every tile of that source, and for
    ///   Runners also the tile's own Full view field.
    ///
    /// Idempotent: every legacy field is emptied by the first pass, so a second
    /// load of a store that was not saved in between carries the same values and
    /// a store that was saved carries nothing. When no overview was ever
    /// configured and a value to carry is not the default, the shipped overview
    /// is materialised first, so the value has tiles to land on.
    ///
    /// **A value with no tile to apply to is dropped, on purpose, and its
    /// legacy key is not kept.** That is a configured overview with no Machines
    /// tile (for `core_row_span` and host overflow), an overview with no tiles
    /// at all, and a `detailViews` entry for a source no tile shows. Solador's
    /// Full view, the only other place those values applied, is gone, so there
    /// is nothing left for them to apply to; the next save writes none of the
    /// legacy keys.
    pub fn carry_view_settings_onto_tiles(&mut self) {
        let settings = &mut self.settings;
        let core_row_span = settings.legacy_core_row_span.take();
        let row_gap_px = settings.legacy_row_gap_px.take();
        let settings_overflow = settings.legacy_host_overflow_mode.take();
        let overflow = self.legacy_layout_overflow.take().or(settings_overflow);
        let detail_views = self
            .dashboard
            .as_mut()
            .map(|dashboard| std::mem::take(&mut dashboard.legacy_detail_views))
            .unwrap_or_default();

        let carries_non_default = core_row_span
            .is_some_and(|v| v != settings::DEFAULT_CORE_ROW_SPAN)
            || row_gap_px.is_some_and(|v| v != settings::DEFAULT_ROW_GAP_PX)
            || overflow.is_some_and(|v| v != HostOverflowMode::default());
        if self.dashboard.is_none() && carries_non_default {
            self.dashboard = Some(DashboardLayout::shipped());
        }
        let Some(dashboard) = self.dashboard.as_mut() else {
            return;
        };
        for tile in &mut dashboard.tiles {
            if tile.source == "hosts" {
                if let Some(span) = core_row_span {
                    tile.core_row_span = span;
                }
                if let Some(mode) = overflow {
                    tile.host_overflow = mode;
                }
            }
            if let Some(px) = row_gap_px {
                tile.row_gap_px = px;
            }
            if let Some(view) = detail_views.get(&tile.source) {
                tile.detail_view.clone_from(view);
                if tile.source == "ghRunners" {
                    tile.runner_full_view.clone_from(view);
                }
            }
        }
    }
}

impl StoreData {
    /// A Usage tile scoped to one row (`item:<row id>`) keeps that row after
    /// the Usage rows were regrouped: a plan was one row per limit window
    /// (`claude-plan:CLAUDE PLAN (5H)`) and is now one row carrying a meter
    /// per window (`claude-plan`), and the token windows (`claude-5H`,
    /// `claude-WEEK`) folded into the `claude-today` row. Without this a tile
    /// scoped to either would match nothing and go silently empty.
    ///
    /// Idempotent: no id this writes matches what it reads.
    ///
    /// One-way: the rewrite is many-to-one, so it cannot be undone, and the
    /// next save persists it. An older build opening the file afterwards finds
    /// `item:claude-plan` or `item:claude-today`, which none of its rows carry,
    /// and shows that tile empty until it is re-scoped.
    ///
    /// The ids it writes are the app's (`plan_usage::CLAUDE_ID`, `CODEX_ID`,
    /// `dashboard::CLAUDE_TODAY_ID`), spelled out here because this crate
    /// cannot see that one; `tile_scope.rs` has the test that keeps them equal.
    pub fn carry_usage_item_scopes_onto_plan_rows(&mut self) {
        let Some(dashboard) = self.dashboard.as_mut() else {
            return;
        };
        for tile in &mut dashboard.tiles {
            if tile.source != "claudeUsage" {
                continue;
            }
            let Some(id) = tile.scope.strip_prefix("item:") else {
                continue;
            };
            let carried = ["claude-plan", "codex-plan"]
                .into_iter()
                .find(|plan| {
                    id.strip_prefix(plan)
                        .is_some_and(|rest| rest.starts_with(':'))
                })
                .or_else(|| matches!(id, "claude-5H" | "claude-WEEK").then_some("claude-today"));
            if let Some(row) = carried {
                tile.scope = format!("item:{row}");
            }
        }
    }

    /// One saved Usage tile becomes the tiles that now hold what it showed:
    /// Usage keeps the cloud providers, and AI Usage takes Claude and Codex.
    ///
    /// One-shot by construction, like the function above: it rewrites every
    /// `claudeUsage` tile, and no source it writes is one it reads. That is why
    /// the id changed. Had it stayed, `all` would read the same before and
    /// after, and a removed AI Usage tile would return on the next launch. A
    /// marker in the store would not hold either, because an older build's save
    /// drops keys it does not know, and bumping [`STORE_VERSION`] stops older
    /// builds opening the file.
    ///
    /// The tile keeps its id and place, and what it gains goes right after it,
    /// copied field for field, so a hidden tile's additions stay hidden and
    /// unhiding loses nothing. Nothing is dropped to fit: the app refuses only
    /// growth past its tile limit, so a dashboard this pushes over can still
    /// be saved.
    ///
    /// It writes `aiUsage` directly, never the Anthropic and OpenAI tiles an
    /// earlier build wrote here: those are [`Self::merge_ai_tiles`]'s, which
    /// runs after it.
    ///
    /// One-way. An older build keeps these tiles through a save but shows none
    /// of them, and refuses every dashboard edit, because it knows none of
    /// these sources.
    ///
    /// The source ids and titles are the app's (`dashboard::SOURCES`), spelled
    /// out here because this crate cannot see that one; `tile_scope.rs` has the
    /// test that keeps them equal.
    pub fn split_usage_tiles(&mut self) {
        let Some(dashboard) = self.dashboard.as_mut() else {
            return;
        };
        let mut taken: BTreeSet<String> = dashboard.tiles.iter().map(|t| t.id.clone()).collect();
        let mut tiles = Vec::with_capacity(dashboard.tiles.len());
        for mut tile in std::mem::take(&mut dashboard.tiles) {
            if tile.source != "claudeUsage" {
                tiles.push(tile);
                continue;
            }
            let saved_scope = std::mem::take(&mut tile.scope);
            let (source, scope, added) = split_usage_scope(&saved_scope);
            tile.source = source.into();
            scope.clone_into(&mut tile.scope);
            if tile.title == "Usage" {
                source_title(source).clone_into(&mut tile.title);
            }
            let moved = tile.clone();
            tiles.push(tile);
            if let Some((source, scope)) = added {
                tiles.push(DashboardTile {
                    id: added_tile_id(&moved.id, source, &mut taken),
                    source: source.into(),
                    title: source_title(source).into(),
                    scope: scope.to_owned(),
                    ..moved
                });
            }
        }
        dashboard.tiles = tiles;
    }

    /// The Anthropic and OpenAI tiles an earlier build saved become one AI
    /// Usage tile (`aiUsage`), so no vendor tile is left behind. A leftover one
    /// would make every later save fail: `dashboard::validate` refuses a kind it
    /// does not know, and so does every source save that adds a tile.
    ///
    /// Runs after [`Self::split_usage_tiles`], which now writes `aiUsage`
    /// itself. It reads only the two vendor kinds and writes only `aiUsage`, so
    /// it is idempotent, and a removed AI Usage tile stays removed.
    ///
    /// - The first `anthropic` and the first `openai` tile of the same scope,
    ///   `all` or `attention`, collapse into one. The earlier of the two in
    ///   layout order survives with its id, place and every view setting; it is
    ///   hidden only if both were. Its title stays if the operator chose one,
    ///   else the dropped tile's chosen title is taken, else `AI Usage`.
    /// - Any other vendor tile scoped `all` or `attention` becomes `aiUsage`
    ///   with the same scope, and a default title (`Anthropic`, `OpenAI`)
    ///   becomes `AI Usage`. This widens it deliberately: a lone vendor tile
    ///   now also shows the other vendor's configured parts.
    /// - `anthropic` + `plans` becomes `item:claude-plan`, so it does not widen
    ///   to Codex's plan, which `plans` now also covers.
    /// - Every other scope, `claude` and the `item:*` rows included, is kept as
    ///   it is and keeps its title; `dashboard::validate` decides on one nobody
    ///   recognises, as it does for any hand-edited scope.
    ///
    /// The tile count only shrinks.
    ///
    /// One-way, like the split: an older build does not know `aiUsage` and
    /// refuses every dashboard save once this has run.
    ///
    /// `"aiUsage"` and `"AI Usage"` are the app's (`dashboard::SOURCES`),
    /// spelled out here because this crate cannot see that one;
    /// `tile_scope.rs` has the test that keeps them equal.
    pub fn merge_ai_tiles(&mut self) {
        let Some(dashboard) = self.dashboard.as_mut() else {
            return;
        };
        let mut tiles = std::mem::take(&mut dashboard.tiles);
        let mut dropped = BTreeSet::new();
        for scope in ["all", "attention"] {
            let first = |source: &str| {
                tiles
                    .iter()
                    .position(|t| t.source == source && t.scope == scope)
            };
            let (Some(a), Some(o)) = (first("anthropic"), first("openai")) else {
                continue;
            };
            let (keep, drop) = (a.min(o), a.max(o));
            let chosen = |t: &DashboardTile| {
                (t.title != vendor_default_title(&t.source)).then(|| t.title.clone())
            };
            let title = chosen(&tiles[keep])
                .or_else(|| chosen(&tiles[drop]))
                .unwrap_or_else(|| AI_USAGE_TITLE.to_owned());
            let hidden = tiles[keep].hidden && tiles[drop].hidden;
            tiles[keep].title = title;
            tiles[keep].hidden = hidden;
            dropped.insert(drop);
        }
        dashboard.tiles = tiles
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !dropped.contains(i))
            .map(|(_, mut tile)| {
                if matches!(tile.source.as_str(), "anthropic" | "openai") {
                    if matches!(tile.scope.as_str(), "all" | "attention")
                        && tile.title == vendor_default_title(&tile.source)
                    {
                        tile.title = AI_USAGE_TITLE.to_owned();
                    }
                    if tile.source == "anthropic" && tile.scope == "plans" {
                        tile.scope = "item:claude-plan".to_owned();
                    }
                    tile.source = "aiUsage".to_owned();
                }
                tile
            })
            .collect();
    }
}

impl StoreData {
    /// An AI Usage tile scoped to one Copilot billing half (`item:copilot-org`
    /// or `item:copilot-personal`) keeps working after the halves stopped being
    /// rows of their own: both are now parts of the one Copilot card, whose row
    /// id is `copilot-plan`, so the saved scope becomes `item:copilot-plan`.
    /// Only an `aiUsage` tile is read, and the rewrite is idempotent.
    ///
    /// One-way: two ids become one, and the next save persists it. A build from
    /// before this change opening the file afterwards finds `item:copilot-plan`
    /// and shows that tile as the card's seat row, not the half it was scoped to.
    ///
    /// The id written, `copilot-plan`, is the app's (`usage::COPILOT_PLAN_ID`),
    /// spelled out here because this crate cannot see that module;
    /// `tile_scope.rs` has the test that keeps it equal. The two ids read are
    /// what earlier builds saved and never change.
    pub fn carry_copilot_item_scopes_onto_card(&mut self) {
        let Some(dashboard) = self.dashboard.as_mut() else {
            return;
        };
        for tile in &mut dashboard.tiles {
            if tile.source == "aiUsage"
                && matches!(
                    tile.scope.as_str(),
                    "item:copilot-org" | "item:copilot-personal"
                )
            {
                tile.scope = "item:copilot-plan".to_owned();
            }
        }
    }
}

const AI_USAGE_TITLE: &str = "AI Usage";

/// The title an Anthropic or OpenAI tile had when nobody renamed it.
fn vendor_default_title(source: &str) -> &'static str {
    match source {
        "anthropic" => "Anthropic",
        _ => "OpenAI",
    }
}

/// Where a saved Usage tile goes: its new source and scope, and what is added
/// after it. A scope naming one row stays that row, never broadened to a whole
/// source: AI Usage has `plans`, `claude` and every row id as scopes, so each
/// old scope that named Claude or Codex reads the same there.
fn split_usage_scope(scope: &str) -> (&'static str, &str, Option<(&'static str, &str)>) {
    match scope {
        "all" | "attention" => ("usage", scope, Some(("aiUsage", scope))),
        "providers" => ("usage", "all", None),
        "plans" | "claude" | "item:claude-plan" | "item:claude-today" | "item:codex-plan" => {
            ("aiUsage", scope, None)
        }
        other => ("usage", other, None),
    }
}

fn source_title(source: &str) -> &'static str {
    match source {
        "aiUsage" => AI_USAGE_TITLE,
        _ => "Usage",
    }
}

/// `{id}-{source}`, unused and within the 80 characters `dashboard::validate`
/// allows, because it runs on every save and one bad id would refuse them all.
fn added_tile_id(id: &str, source: &str, taken: &mut BTreeSet<String>) -> String {
    let mut attempt = 1;
    loop {
        let suffix = match attempt {
            1 => format!("-{source}"),
            n => format!("-{source}-{n}"),
        };
        let stem: String = id.chars().take(80 - suffix.len()).collect();
        let candidate = format!("{stem}{suffix}");
        if taken.insert(candidate.clone()) {
            return candidate;
        }
        attempt += 1;
    }
}

/// Reads the retired `layout` key for the one thing that survives it: the first
/// breakpoint's host-overflow mode, the one with the smallest `min_width`.
///
/// Tolerant by the rule the old reader followed: a value this build cannot read,
/// a bare slot array from before breakpoints existed, or an empty or missing mode
/// is "no such answer" (`None`), and the caller falls back to
/// `host_overflow_mode`. A malformed layout must not take the whole store down.
fn lenient_layout_overflow<'de, D>(d: D) -> Result<Option<HostOverflowMode>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(d)?;
    let Some(profiles) = value.as_ref().and_then(serde_json::Value::as_array) else {
        return Ok(None);
    };
    let first = profiles
        .iter()
        .filter(|profile| profile.get("slots").is_some())
        .min_by(|a, b| {
            let width = |p: &serde_json::Value| {
                p.get("min_width")
                    .and_then(serde_json::Value::as_f64)
                    .filter(|w| w.is_finite())
                    .unwrap_or(0.0)
            };
            width(a).total_cmp(&width(b))
        });
    Ok(first
        .and_then(|profile| profile.get("host_overflow"))
        .and_then(serde_json::Value::as_str)
        .filter(|mode| !mode.is_empty())
        .map(|mode| HostOverflowMode::from(mode.to_owned())))
}

/// A store bound to one file, held in memory and written back by [`Store::save`].
///
/// Reads are in-memory and infallible; only [`Store::open_in`] and
/// [`Store::save`] touch the disk. Nothing auto-saves — a caller that mutates
/// and never calls `save` has changed nothing on disk, which is the behaviour
/// a Cancel button wants.
#[derive(Debug, Clone)]
pub struct Store {
    path: PathBuf,
    data: StoreData,
}

impl Store {
    /// The directory the app's store lives in on this platform.
    ///
    /// # Errors
    /// [`StoreError::NoConfigDir`] when the platform exposes no per-user
    /// config directory.
    pub fn default_dir() -> Result<PathBuf, StoreError> {
        dirs::config_dir()
            .map(|dir| dir.join(APP_DIR_NAME))
            .ok_or(StoreError::NoConfigDir)
    }

    /// `SOLADOR_STORE_DIR`, when set: a scratch directory standing in for
    /// [`Store::default_dir`] (the manual smoke runs in `app/README.md`).
    ///
    /// One rule for every process that must agree on it: the app opens its
    /// store here, and `solador-app host` looks here for the running app's
    /// hand-off socket. Two copies of the rule would let a scratch app and a
    /// scratch command disagree, and the command would report the app as not
    /// running.
    #[must_use]
    pub fn dir_override() -> Option<PathBuf> {
        std::env::var_os("SOLADOR_STORE_DIR").map(PathBuf::from)
    }

    /// The directory this process's store is in: [`Store::dir_override`],
    /// else [`Store::default_dir`].
    ///
    /// # Errors
    /// [`StoreError::NoConfigDir`], as [`Store::default_dir`].
    pub fn resolved_dir() -> Result<PathBuf, StoreError> {
        Store::dir_override().map_or_else(Store::default_dir, Ok)
    }

    /// Opens (or first-run creates) the store at its platform default path.
    ///
    /// `github_token_present` is the caller's answer about the *pre-existing*
    /// [`SecretKey::GitHubAccessToken`] item — see [`Store::open_in`], which
    /// this forwards to. This crate never reads the credential store itself.
    ///
    /// # Errors
    /// [`StoreError::NoConfigDir`], plus anything [`Store::open_in`] returns.
    pub fn open(github_token_present: bool) -> Result<Self, StoreError> {
        let dir = Store::default_dir()?;
        if let Some(config) = dirs::config_dir() {
            // Fatal on purpose, and this was the other way round until a review
            // pointed out what "best effort" costs here. `open_in` below
            // *creates and seeds* a store when it finds none, and adoption is
            // then skipped forever because the target exists. So a single
            // transient failure — a permissions blip, a full disk — would
            // masquerade as a first launch permanently, with every host, repo,
            // layout and container rule gone and nothing said about it.
            // Refusing to start is recoverable; silently starting empty is not.
            Store::adopt_legacy_dir(&config.join(LEGACY_APP_DIR_NAME), &dir)?;
        }
        Store::open_in(dir, github_token_present)
    }

    /// Moves a pre-rename store file into `dir`, once.
    ///
    /// Copy-then-leave rather than move: the old file staying put is what makes
    /// this reversible if someone runs an older build afterwards, and an
    /// orphaned JSON file costs nothing. Returns whether anything was adopted.
    ///
    /// Does nothing if `dir` already has a store file — the live store always
    /// wins. That guard is what keeps this idempotent across every launch, not
    /// just the first.
    ///
    /// # Errors
    /// [`StoreError::Io`] if the directory could not be created or the file
    /// could not be copied.
    pub fn adopt_legacy_dir(legacy_dir: &Path, dir: &Path) -> Result<bool, StoreError> {
        let target = dir.join(STORE_FILE_NAME);
        let source = legacy_dir.join(STORE_FILE_NAME);
        if target.exists() || !source.exists() {
            return Ok(false);
        }
        // Read-then-atomic-write rather than `fs::copy`, which writes the
        // target in place: a crash mid-copy would leave a truncated file that
        // `open_in` refuses to parse (deliberately fatal), and adoption would
        // never re-run because the target now exists — bricking every launch
        // until someone deleted it by hand. `write_atomically` renames into
        // place, so the target either does not exist or is whole.
        let contents = fs::read_to_string(&source).map_err(|e| StoreError::Io {
            action: "read the pre-rename store",
            path: source.clone(),
            source: e,
        })?;
        write_atomically(&target, &contents)?;
        Ok(true)
    }

    /// Opens the store in `dir`, creating and seeding it if no store file has
    /// ever existed there.
    ///
    /// The explicit directory is what makes this testable: the platform lookup
    /// in [`Store::default_dir`] is a thin default over this, not a separate
    /// code path.
    ///
    /// **Seed-once**: [`repos::seeded_repos`] is consulted only on that first
    /// creation. It returns nothing today — a portfolio is per-operator, so
    /// there is no defensible default — but the contract is what matters and
    /// outlives the empty seed: once the file exists, its repo list is the
    /// truth, and a later build that reintroduces a seed must never retro-edit
    /// a store that already exists.
    ///
    /// **`github_token_present`** is the one input `migrate_v1_to_v2` needs
    /// and the one thing this crate refuses to find out for itself: it is the
    /// caller's answer to "does the pre-existing
    /// [`SecretKey::GitHubAccessToken`] item hold a token?". Keeping the
    /// keychain read on the caller's side is what lets the migration be unit
    /// tested at all — [`secrets::KeyringStore`] is deliberately never
    /// exercised by tests, because hitting the login keychain prompts locally
    /// and fails on CI.
    ///
    /// # Errors
    /// [`StoreError::Parse`] if the file is not JSON this crate understands,
    /// [`StoreError::UnsupportedVersion`] if a newer build wrote it, or
    /// [`StoreError::Io`] on any filesystem failure.
    pub fn open_in(dir: impl AsRef<Path>, github_token_present: bool) -> Result<Self, StoreError> {
        let path = dir.as_ref().join(STORE_FILE_NAME);
        match fs::read_to_string(&path) {
            Ok(text) => {
                let mut data: StoreData =
                    serde_json::from_str(&text).map_err(|source| StoreError::Parse {
                        path: path.clone(),
                        source,
                    })?;
                if data.version > STORE_VERSION {
                    return Err(StoreError::UnsupportedVersion {
                        path,
                        found: data.version,
                        expected: STORE_VERSION,
                    });
                }
                // The version is re-stamped only once every migration between
                // the file's version and this build's has actually run. A
                // migration that could not complete leaves the stamp alone, so
                // the next launch tries again rather than recording a schema
                // the file never reached: a partial pass must be retryable,
                // not permanent.
                // Stepwise, not a single `>=` guard: each migration runs only
                // on exactly the version it understands, and each stamp is
                // earned separately — a v2 file whose v2→v3 pass cannot finish
                // must not be re-run through the v1→v2 mint.
                if data.version < 2 && migrate_v1_to_v2(&mut data, github_token_present) {
                    data.version = 2;
                }
                if data.version == 2 && migrate_v2_to_v3(&mut data, github_token_present) {
                    data.version = 3;
                }
                // Independent of the version chain above, deliberately: a
                // store stuck below 3 (no token to migrate against) must still
                // keep polling at the cadence its operator chose (#615). What
                // makes it one-shot is the legacy key not being written back,
                // not a version stamp. See
                // `Settings::seed_cadences_from_legacy_refresh_interval`.
                data.settings.seed_cadences_from_legacy_refresh_interval();
                // Same independence, same one-shot: the view settings moved onto
                // the tiles (#647) and are taken here so a save drops them.
                data.carry_view_settings_onto_tiles();
                // Same one-shot shape: a Usage tile scoped to one of the rows
                // plans became one row each.
                data.carry_usage_item_scopes_onto_plan_rows();
                // Last, so it reads the rows that function just settled.
                data.split_usage_tiles();
                // After the split, which writes `aiUsage` itself: this one
                // reads only the Anthropic and OpenAI tiles an earlier build
                // saved, and leaves no vendor tile behind.
                data.merge_ai_tiles();
                // Same one-shot shape: the Copilot billing halves stopped being
                // rows and became the one Copilot card.
                data.carry_copilot_item_scopes_onto_card();
                Ok(Store { path, data })
            }
            Err(source) if source.kind() == io::ErrorKind::NotFound => {
                let store = Store {
                    path,
                    data: StoreData {
                        repos: seeded_repos(),
                        ..StoreData::default()
                    },
                };
                // Persisted immediately so "has never existed" is decided by
                // the filesystem exactly once, rather than re-seeding on every
                // open until something happens to save.
                store.save()?;
                Ok(store)
            }
            Err(source) => Err(StoreError::Io {
                action: "read",
                path,
                source,
            }),
        }
    }

    /// Writes the store back, atomically: a full temp file in the same
    /// directory, flushed to disk, then renamed over the target. A reader
    /// therefore sees either the old file or the new one — never a half-written
    /// one, and never a truncated one if the process dies mid-write.
    ///
    /// # Errors
    /// [`StoreError::Serialize`] if the state will not serialise, or
    /// [`StoreError::Io`] if the directory cannot be created, the temp file
    /// cannot be written, or the rename fails.
    pub fn save(&self) -> Result<(), StoreError> {
        let json = serde_json::to_string_pretty(&self.data).map_err(StoreError::Serialize)?;
        write_atomically(&self.path, &json)
    }

    /// The file this store reads and writes.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The whole in-memory envelope.
    #[must_use]
    pub fn data(&self) -> &StoreData {
        &self.data
    }

    /// The non-secret preferences.
    #[must_use]
    pub fn settings(&self) -> &Settings {
        &self.data.settings
    }

    /// Mutable preferences. Call [`Store::save`] to persist.
    pub fn settings_mut(&mut self) -> &mut Settings {
        &mut self.data.settings
    }

    /// Replaces the preferences wholesale.
    pub fn set_settings(&mut self, settings: Settings) {
        self.data.settings = settings;
    }

    /// Every watched host, in user-visible order.
    #[must_use]
    pub fn hosts(&self) -> &[Host] {
        &self.data.hosts
    }

    /// One host by id.
    #[must_use]
    pub fn host(&self, id: Uuid) -> Option<&Host> {
        self.data.hosts.iter().find(|host| host.id == id)
    }

    /// One host by id, mutable. Call [`Store::save`] to persist.
    pub fn host_mut(&mut self, id: Uuid) -> Option<&mut Host> {
        self.data.hosts.iter_mut().find(|host| host.id == id)
    }

    /// Creates or updates a host, keyed by [`Host::id`].
    ///
    /// One entry point for both, so a caller cannot land two rows sharing an
    /// id — which would mean two hosts pointing at one credential. An update
    /// keeps the host's position in the list.
    pub fn upsert_host(&mut self, host: Host) {
        match self.host_mut(host.id) {
            Some(existing) => *existing = host,
            None => self.data.hosts.push(host),
        }
    }

    /// Removes a host, returning it.
    ///
    /// Does **not** touch the credential store: the caller owns deleting
    /// [`SecretKey::HostToken`] for the same id. Keeping this crate's file I/O
    /// and the OS keychain in separate calls is deliberate — a failed keychain
    /// delete must not decide whether the host row goes away.
    pub fn remove_host(&mut self, id: Uuid) -> Option<Host> {
        let index = self.data.hosts.iter().position(|host| host.id == id)?;
        self.data
            .settings
            .machine_alerts
            .overrides
            .remove(&id.to_string());
        self.data
            .settings
            .machine_alerts
            .acknowledged_warnings
            .remove(&id.to_string());
        Some(self.data.hosts.remove(index))
    }

    /// Every tracked repo, in user-visible order.
    #[must_use]
    pub fn repos(&self) -> &[TrackedRepo] {
        &self.data.repos
    }

    /// One repo by `owner/name` slug.
    #[must_use]
    pub fn repo(&self, slug: &str) -> Option<&TrackedRepo> {
        self.data.repos.iter().find(|repo| repo.slug == slug)
    }

    /// One repo by slug, mutable. Call [`Store::save`] to persist.
    pub fn repo_mut(&mut self, slug: &str) -> Option<&mut TrackedRepo> {
        self.data.repos.iter_mut().find(|repo| repo.slug == slug)
    }

    /// Creates or updates a repo, keyed by slug (the identity, as in the original).
    pub fn upsert_repo(&mut self, repo: TrackedRepo) {
        match self.repo_mut(&repo.slug) {
            Some(existing) => *existing = repo,
            None => self.data.repos.push(repo),
        }
    }

    /// Removes a repo by slug, returning it.
    pub fn remove_repo(&mut self, slug: &str) -> Option<TrackedRepo> {
        let index = self.data.repos.iter().position(|repo| repo.slug == slug)?;
        Some(self.data.repos.remove(index))
    }

    /// Every vendor account, in user-visible order.
    #[must_use]
    pub fn accounts(&self) -> &[VendorAccount] {
        &self.data.accounts
    }

    /// One account by id.
    #[must_use]
    pub fn account(&self, id: Uuid) -> Option<&VendorAccount> {
        self.data.accounts.iter().find(|account| account.id == id)
    }

    /// One account by id, mutable. Call [`Store::save`] to persist.
    pub fn account_mut(&mut self, id: Uuid) -> Option<&mut VendorAccount> {
        self.data
            .accounts
            .iter_mut()
            .find(|account| account.id == id)
    }

    /// Creates or updates an account, keyed by [`VendorAccount::id`].
    ///
    /// One entry point for both, as with [`Store::upsert_host`]: two rows
    /// sharing an id would be two accounts on one credential. An update keeps
    /// the account's position in the list.
    pub fn upsert_account(&mut self, account: VendorAccount) {
        match self.account_mut(account.id) {
            Some(existing) => *existing = account,
            None => self.data.accounts.push(account),
        }
    }

    /// Puts back the account list a failed save changed.
    ///
    /// For a caller that took `accounts().to_vec()` before it edited the list
    /// and must undo the edit as a whole, order included.
    pub fn replace_accounts(&mut self, accounts: Vec<VendorAccount>) {
        self.data.accounts = accounts;
    }

    /// Removes an account, returning it.
    ///
    /// Does **not** touch the credential store, and does **not** rewrite the
    /// repos that named it — for the same reason [`Store::remove_host`] leaves
    /// the keychain alone: a repo whose account is gone is *unattributed*, and
    /// silently reassigning it to whatever account remains is exactly the
    /// invented owner [`TrackedRepo::account_id`] exists to prevent. The
    /// caller owns deleting [`SecretKey::VendorToken`] — or, for the account
    /// `migrate_v1_to_v2` minted, whichever item
    /// [`VendorAccount::secret_account`] actually names.
    pub fn remove_account(&mut self, id: Uuid) -> Option<VendorAccount> {
        let index = self
            .data
            .accounts
            .iter()
            .position(|account| account.id == id)?;
        Some(self.data.accounts.remove(index))
    }

    /// Every operator-added status vendor, in user-visible order.
    #[must_use]
    pub fn status_vendors(&self) -> &[StatusVendor] {
        &self.data.status_vendors
    }

    /// One status vendor by id.
    #[must_use]
    pub fn status_vendor(&self, id: Uuid) -> Option<&StatusVendor> {
        self.data.status_vendors.iter().find(|v| v.id == id)
    }

    /// One status vendor by id, mutable. Call [`Store::save`] to persist.
    pub fn status_vendor_mut(&mut self, id: Uuid) -> Option<&mut StatusVendor> {
        self.data.status_vendors.iter_mut().find(|v| v.id == id)
    }

    /// Creates or updates a status vendor, keyed by [`StatusVendor::id`].
    ///
    /// One entry point for both, as with [`Store::upsert_host`], so a caller
    /// cannot land two rows sharing an id. An update keeps the vendor's
    /// position in the list.
    pub fn upsert_status_vendor(&mut self, vendor: StatusVendor) {
        match self.status_vendor_mut(vendor.id) {
            Some(existing) => *existing = vendor,
            None => self.data.status_vendors.push(vendor),
        }
    }

    /// Removes a status vendor, returning it.
    ///
    /// Nothing else to clean up, unlike [`Store::remove_host`]: this tier
    /// stores no credential, which is the whole reason it scales.
    pub fn remove_status_vendor(&mut self, id: Uuid) -> Option<StatusVendor> {
        let index = self.data.status_vendors.iter().position(|v| v.id == id)?;
        Some(self.data.status_vendors.remove(index))
    }

    /// The Containers panel's grouping rules — the user's, or the seeds when
    /// this store has never carried any.
    ///
    /// Callers get one shape either way and must not re-implement the
    /// fallback: "no rules configured" and "every rule deleted" look identical
    /// from a `&[ContainerGroupRule]`, and only this method knows the
    /// difference.
    #[must_use]
    pub fn container_rules(&self) -> &[ContainerGroupRule] {
        match &self.data.container_rules {
            Some(rules) => rules,
            None => containers::seeded_rules_ref(),
        }
    }

    /// Replaces the grouping rules. An empty list is a decision and is stored
    /// as one — it will **not** re-seed on the next read.
    pub fn set_container_rules(&mut self, rules: Vec<ContainerGroupRule>) {
        self.data.container_rules = Some(rules);
    }

    pub fn dashboard(&self) -> Option<&DashboardLayout> {
        self.data.dashboard.as_ref()
    }

    /// Commit only after the atomic file write succeeds. Unlike a hopeful UI
    /// update, a failed save leaves both readers and the next launch unchanged.
    pub fn save_dashboard(&mut self, layout: DashboardLayout) -> Result<(), StoreError> {
        let previous = self.data.dashboard.replace(layout);
        if let Err(error) = self.save() {
            self.data.dashboard = previous;
            return Err(error);
        }
        Ok(())
    }

    /// Presence memory for expected containers, keyed `"<host>|<name>"`.
    #[must_use]
    pub fn container_presence(&self) -> &BTreeMap<String, ContainerPresenceRecord> {
        &self.data.container_presence
    }

    /// Replaces the presence memory. Call [`Store::save`] to persist.
    pub fn set_container_presence(
        &mut self,
        records: BTreeMap<String, ContainerPresenceRecord>,
    ) -> bool {
        let changed = records != self.data.container_presence;
        self.data.container_presence = records;
        changed
    }

    /// The remembered self-hosted runner names.
    #[must_use]
    pub fn runner_roster(&self) -> &[RunnerRosterRecord] {
        &self.data.runner_roster
    }

    /// Replaces the roster, reporting whether anything actually changed.
    ///
    /// The bool is what keeps a save off the disk on every poll: the roster is
    /// rewritten on each successful fetch, and `last_seen` only moves for names
    /// that were actually registered — so a steady org produces an identical
    /// list poll after poll. Call [`Store::save`] to persist when it returns
    /// `true`.
    pub fn set_runner_roster(&mut self, roster: Vec<RunnerRosterRecord>) -> bool {
        let changed = roster != self.data.runner_roster;
        self.data.runner_roster = roster;
        changed
    }

    /// The runner labels to group by, in priority order. Validation is the
    /// Settings surface's; this is the stored list as it stands.
    #[must_use]
    pub fn runner_group_labels(&self) -> &[String] {
        &self.data.runner_group_labels
    }

    /// Replaces the group-label list. Call [`Store::save`] to persist.
    pub fn set_runner_group_labels(&mut self, labels: Vec<String>) {
        self.data.runner_group_labels = labels;
    }

    /// Replaces one org's records, leaving every other org's memory untouched
    /// — the per-org sibling of [`Store::set_runner_roster`], and the one the
    /// poll uses now that each selected org is fetched on its own: a failed
    /// org's absence clocks must not be rewritten by a neighbour's success.
    ///
    /// The org is stamped onto every stored record rather than trusted from
    /// the caller, and output order is (org, name) — stable across saves, so
    /// a steady fleet writes an identical file. Same change-detection contract
    /// as the whole-list setter: call [`Store::save`] when this returns `true`.
    pub fn set_runner_roster_for_org(
        &mut self,
        org: &str,
        records: Vec<RunnerRosterRecord>,
    ) -> bool {
        let mut roster: Vec<RunnerRosterRecord> = self
            .data
            .runner_roster
            .iter()
            .filter(|record| record.org != org)
            .cloned()
            .chain(records.into_iter().map(|mut record| {
                record.org = org.to_string();
                record
            }))
            .collect();
        roster.sort_by(|a, b| (&a.org, &a.name).cmp(&(&b.org, &b.name)));
        let changed = roster != self.data.runner_roster;
        self.data.runner_roster = roster;
        changed
    }
}

/// Schema 1 → 2: mint the account the single v1 GitHub credential *was*, and
/// attribute every tracked repo to it. Returns whether the migration finished
/// — the caller stamps [`STORE_VERSION`] only then.
///
/// **The answer is only unambiguous while v1 exists**, which is why this lands
/// early in #283 rather than after the Settings surface: a v1 store held
/// exactly one GitHub token ([`SecretKey::GitHubAccessToken`]), so every repo
/// in it provably belongs to that one. Once a second account can be added
/// there is no such proof, and no later pass can reconstruct it.
///
/// Three rules it must not break:
///
/// 1. **No token, no account.** A v1 store with nothing in the credential
///    store gets no account and leaves every `account_id` at `None`. Attaching
///    the repos to "the first account" — or minting an account for a
///    credential that does not exist — is the fabrication rule applied to
///    configuration: a defaulted state is as much a fabrication as a defaulted
///    number, and an invented owner is *harder* to spot than an empty one,
///    because the panel looks configured.
/// 2. **No keychain write, ever.** The minted account points at the
///    *pre-existing* `github_access_token` item. Renaming it to the
///    `vendor-<uuid>` spelling a freshly created account would orphan the
///    credential — and orphaned is worse than deleted.
/// 3. **Nothing to do when accounts already exist.** Belt and braces beside
///    the caller's version check: a store that has any account has been
///    through here (or through Settings), and a second pass would mint a
///    duplicate pointing at the same item.
///
/// Returning `false` — the caller was not able to say a token is there — is
/// deliberately *not* recorded as a completed migration, so a launch that
/// could not read the credential store retries on the next one instead of
/// freezing an unattributed portfolio behind a v2 stamp.
fn migrate_v1_to_v2(data: &mut StoreData, github_token_present: bool) -> bool {
    if !data.accounts.is_empty() {
        return true;
    }
    if !github_token_present {
        return false;
    }
    let account = VendorAccount::new(
        VendorKind::GitHub,
        "GitHub",
        SecretKey::GitHubAccessToken.account(),
    );
    for repo in &mut data.repos {
        repo.account_id = Some(account.id);
    }
    data.accounts.push(account);
    true
}

/// Schema 2 → 3: the Settings GitHub tab retires, so its two concerns move
/// into accounts. Returns whether the migration finished — the caller stamps
/// version 3 only then.
///
/// **Minting runs first**, so the org it may need to adopt has an account to
/// land on. A zero-account v2 store with the standalone token present is the
/// v2 legacy mode — "the GitHub tab's single token fetches every tracked
/// repo" — made explicit: the minted account points at the *pre-existing*
/// `github_access_token` item (no keychain write, `migrate_v1_to_v2`'s rule 2)
/// and adopts only `account_id: None` repos, which that token provably
/// fetched. A repo naming a *removed* account keeps naming it: it was not the
/// legacy token's, and unattributed-by-removal is a fact, not a gap.
///
/// A zero-account store with **no** token returns `false` — retry next
/// launch, exactly `migrate_v1_to_v2`'s reasoning: `false` conflates "no
/// token" with "keychain unreadable", and stamping would permanently freeze
/// both the unminted account and an unadoptable `github_org`. This is also
/// why a genuinely removed account is not resurrected: removal deletes the
/// credential item too, so that store presents as token-absent.
///
/// **Org adoption runs second.** A non-empty `github_org` lands on the first
/// GitHub account in store order — the knowable-at-migration analog of the
/// runner poll's `fetches.first()` — and every pre-v3 roster record (spelled
/// `org == ""`) is stamped with it: there was exactly one org, so every
/// remembered name provably belongs to it, and dropping the records would
/// forget their absence memory. The moved value is then cleared so nothing
/// reads it twice.
fn migrate_v2_to_v3(data: &mut StoreData, github_token_present: bool) -> bool {
    let has_github_account = data
        .accounts
        .iter()
        .any(|account| account.vendor == VendorKind::GitHub);
    if !has_github_account {
        if !github_token_present {
            return false;
        }
        let account = VendorAccount::new(
            VendorKind::GitHub,
            "GitHub",
            SecretKey::GitHubAccessToken.account(),
        );
        for repo in &mut data.repos {
            if repo.account_id.is_none() {
                repo.account_id = Some(account.id);
            }
        }
        data.accounts.push(account);
    }

    let org = data.settings.github_org.trim().to_owned();
    if !org.is_empty() {
        let target = data
            .accounts
            .iter_mut()
            .find(|account| account.vendor == VendorKind::GitHub)
            .expect("a GitHub account exists: minted above or found before");
        let orgs = target.orgs.get_or_insert_with(Vec::new);
        if !orgs.contains(&org) {
            orgs.push(org.clone());
        }
        for record in &mut data.runner_roster {
            if record.org.is_empty() {
                record.org.clone_from(&org);
            }
        }
        data.settings.github_org.clear();
    }
    true
}

/// Monotonic per-write suffix, so two saves racing in one directory cannot
/// pick the same temp file and truncate each other's payload.
static WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Temp file + rename, the standard "no torn file" write.
fn write_atomically(path: &Path, contents: &str) -> Result<(), StoreError> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir).map_err(|source| StoreError::Io {
        action: "create",
        path: dir.to_path_buf(),
        source,
    })?;

    // Same directory as the target: `rename` is only atomic within one
    // filesystem, and the platform temp dir is routinely a different one.
    let seq = WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(
        ".{STORE_FILE_NAME}.{}.{seq}.tmp",
        std::process::id()
    ));

    if let Err(source) = write_and_sync(&temp, contents) {
        // Best-effort: the write already failed, and a leftover temp file is
        // not worth masking that error with a second one.
        let _ = fs::remove_file(&temp);
        return Err(StoreError::Io {
            action: "write",
            path: temp,
            source,
        });
    }

    if let Err(source) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(StoreError::Io {
            action: "replace",
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

/// Writes and flushes to the physical disk before returning, so the rename
/// cannot publish a file whose contents are still only in the page cache.
fn write_and_sync(path: &Path, contents: &str) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    use super::*;
    use tempfile::TempDir;

    fn temp_dir() -> TempDir {
        TempDir::new().expect("create temp dir")
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    // MARK: - Adopting the pre-rename store directory

    /// A rename moves the data directory, and an app that quietly starts empty
    /// is indistinguishable from one that lost every host, repo and layout the
    /// operator configured.
    #[test]
    fn a_renamed_install_adopts_the_store_from_its_old_directory() {
        let root = temp_dir();
        let legacy = root.path().join(LEGACY_APP_DIR_NAME);
        let current = root.path().join(APP_DIR_NAME);

        let mut old = Store::open_in(&legacy, false).expect("seed the old store");
        old.upsert_repo(TrackedRepo::new("acme/widget"));
        old.upsert_host(Host::new("ubu-01", "100.100.100.100"));
        old.save().expect("save");

        assert!(Store::adopt_legacy_dir(&legacy, &current).expect("adopt"));

        let adopted = Store::open_in(&current, false).expect("open");
        assert_eq!(
            adopted
                .repos()
                .iter()
                .map(|r| r.slug.as_str())
                .collect::<Vec<_>>(),
            vec!["acme/widget"]
        );
        assert_eq!(adopted.hosts().len(), 1);
    }

    /// Copy, not move: an older build run afterwards still finds its store.
    #[test]
    fn adoption_leaves_the_old_directory_intact() {
        let root = temp_dir();
        let legacy = root.path().join(LEGACY_APP_DIR_NAME);
        let current = root.path().join(APP_DIR_NAME);
        Store::open_in(&legacy, false).expect("seed");

        Store::adopt_legacy_dir(&legacy, &current).expect("adopt");

        assert!(legacy.join(STORE_FILE_NAME).exists());
    }

    /// The live store always wins, which is what makes this safe to run on
    /// every launch rather than only the first.
    #[test]
    fn adoption_never_overwrites_an_existing_store() {
        let root = temp_dir();
        let legacy = root.path().join(LEGACY_APP_DIR_NAME);
        let current = root.path().join(APP_DIR_NAME);

        let mut old = Store::open_in(&legacy, false).expect("seed old");
        old.upsert_repo(TrackedRepo::new("acme/from-the-past"));
        old.save().expect("save");

        let mut live = Store::open_in(&current, false).expect("seed current");
        live.upsert_repo(TrackedRepo::new("acme/current"));
        live.save().expect("save");

        assert!(!Store::adopt_legacy_dir(&legacy, &current).expect("adopt"));

        let reopened = Store::open_in(&current, false).expect("reopen");
        let slugs: Vec<&str> = reopened.repos().iter().map(|r| r.slug.as_str()).collect();
        assert_eq!(slugs, vec!["acme/current"]);
    }

    /// The adopted file is written whole or not at all. Without this, a crash
    /// mid-copy leaves a truncated store that `open_in` refuses to parse — and
    /// adoption never re-runs, because the target now exists.
    #[test]
    fn an_adopted_store_leaves_no_temp_file_and_parses() {
        let root = temp_dir();
        let legacy = root.path().join(LEGACY_APP_DIR_NAME);
        let current = root.path().join(APP_DIR_NAME);
        let mut old = Store::open_in(&legacy, false).expect("seed");
        old.upsert_repo(TrackedRepo::new("acme/widget"));
        old.save().expect("save");

        Store::adopt_legacy_dir(&legacy, &current).expect("adopt");

        assert_eq!(entries(&current), vec![STORE_FILE_NAME.to_owned()]);
        assert!(
            Store::open_in(&current, false).is_ok(),
            "the adopted file must parse"
        );
    }

    /// A genuine first install has nothing to adopt, and that is not an error.
    #[test]
    fn a_fresh_install_adopts_nothing_and_still_opens() {
        let root = temp_dir();
        let current = root.path().join(APP_DIR_NAME);
        assert!(
            !Store::adopt_legacy_dir(&root.path().join(LEGACY_APP_DIR_NAME), &current)
                .expect("adopt")
        );
        assert!(Store::open_in(&current, false)
            .expect("open")
            .repos()
            .is_empty());
    }

    #[test]
    fn first_open_writes_the_file_and_tracks_nothing() {
        let dir = temp_dir();
        let store = Store::open_in(dir.path(), false).expect("open");

        assert!(
            store.repos().is_empty(),
            "a first-run store tracks nothing until the operator says otherwise"
        );
        assert!(store.hosts().is_empty());
        assert_eq!(store.settings(), &Settings::default());
        assert!(store.path().exists(), "first open must create the file");
        assert_eq!(entries(dir.path()), vec![STORE_FILE_NAME.to_owned()]);
    }

    /// The seed is empty, so this can no longer be tested by deleting seeded
    /// rows. What it guards is the contract rather than the contents: a store
    /// that exists is never re-seeded, which is what would stop a later build
    /// reintroducing a seed and injecting it into everyone's saved portfolio.
    #[test]
    fn an_existing_store_is_never_re_seeded() {
        let dir = temp_dir();

        let mut store = Store::open_in(dir.path(), false).expect("first open");
        assert!(store.repos().is_empty(), "nothing is seeded");
        store.upsert_repo(TrackedRepo::new("acme/widget"));
        store.save().expect("save");

        let reopened = Store::open_in(dir.path(), false).expect("reopen");
        assert_eq!(
            reopened
                .repos()
                .iter()
                .map(|r| r.slug.as_str())
                .collect::<Vec<_>>(),
            vec!["acme/widget"],
            "opening an existing store must add nothing to it"
        );
    }

    #[test]
    fn a_store_that_exists_with_edits_keeps_them() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("first open");
        store.upsert_repo(TrackedRepo::new("acme/widget"));
        store.upsert_repo(TrackedRepo::new("acme/gadget"));
        store.save().expect("save");

        let mut store = Store::open_in(dir.path(), false).expect("reopen");
        store.remove_repo("acme/widget").expect("remove");
        store.upsert_repo(TrackedRepo::new("acme/sprocket"));
        store.save().expect("save");

        let reopened = Store::open_in(dir.path(), false).expect("reopen");
        let slugs: Vec<&str> = reopened.repos().iter().map(|r| r.slug.as_str()).collect();
        assert!(!slugs.contains(&"acme/widget"));
        assert!(slugs.contains(&"acme/sprocket"));
        assert_eq!(slugs.len(), 2);
    }

    fn write_store_with_refresh_interval(dir: &TempDir, secs: u32) {
        let store = Store::open_in(dir.path(), false).expect("open");
        store.save().expect("save");
        let path = store.path().to_path_buf();
        let mut json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("parse");
        json["settings"]["refresh_interval_secs"] = serde_json::json!(secs);
        fs::write(&path, serde_json::to_string_pretty(&json).expect("render")).expect("write");
    }

    /// #615: a store that chose a non-default Refresh Interval keeps polling at
    /// it, through the three cadences it became.
    #[test]
    fn a_stored_refresh_interval_seeds_the_cadences_it_drove_on_load() {
        use settings::PanelInterval;
        let dir = temp_dir();
        write_store_with_refresh_interval(&dir, 300);
        let store = Store::open_in(dir.path(), false).expect("reopen");
        for panel in [
            PanelInterval::GitHub,
            PanelInterval::Services,
            PanelInterval::ClaudeRollups,
        ] {
            assert_eq!(
                store.settings().panel_interval_secs(panel),
                300,
                "{panel:?}"
            );
        }
        assert_eq!(
            store
                .settings()
                .panel_interval_secs(PanelInterval::Containers),
            PanelInterval::Containers.spec().default_secs
        );
    }

    /// The seed is one-shot: after the first save the retired key is gone, so a
    /// cadence the operator then clears ("Use default") stays cleared.
    #[test]
    fn a_cleared_seeded_cadence_is_not_seeded_again_on_the_next_load() {
        use settings::PanelInterval;
        let dir = temp_dir();
        write_store_with_refresh_interval(&dir, 30);
        let mut store = Store::open_in(dir.path(), false).expect("seed");
        assert!(store
            .settings()
            .panel_interval_is_configured(PanelInterval::GitHub));
        store
            .settings_mut()
            .clear_panel_interval(PanelInterval::GitHub);
        store.save().expect("save");
        let reopened = Store::open_in(dir.path(), false).expect("reopen");
        assert!(!reopened
            .settings()
            .panel_interval_is_configured(PanelInterval::GitHub));
        assert_eq!(
            reopened
                .settings()
                .panel_interval_secs(PanelInterval::GitHub),
            60
        );
        // The other two kept what was seeded; clearing one did not touch them.
        assert_eq!(
            reopened
                .settings()
                .panel_interval_secs(PanelInterval::Services),
            30
        );
    }

    /// The seed is independent of the migration chain: a version-2 store with
    /// no GitHub token cannot finish v2 -> v3 (it stays stamped 2), and must
    /// still keep polling at the cadence it chose.
    #[test]
    fn a_stuck_version_two_store_is_still_seeded() {
        use settings::PanelInterval;
        let dir = temp_dir();
        write_store_with_refresh_interval(&dir, 300);
        let path = dir.path().join(STORE_FILE_NAME);
        let mut json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("parse");
        json["version"] = serde_json::json!(2);
        fs::write(&path, serde_json::to_string_pretty(&json).expect("render")).expect("write");
        let store = Store::open_in(dir.path(), false).expect("open");
        assert_eq!(store.data().version, 2, "v2 -> v3 must not have run");
        for panel in [
            PanelInterval::GitHub,
            PanelInterval::Services,
            PanelInterval::ClaudeRollups,
        ] {
            assert_eq!(
                store.settings().panel_interval_secs(panel),
                300,
                "{panel:?}"
            );
        }
    }

    #[test]
    fn settings_hosts_and_repos_round_trip_through_the_file() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");

        store.set_settings(Settings {
            legacy_refresh_interval_secs: None,
            legacy_core_row_span: None,
            legacy_row_gap_px: None,
            legacy_host_overflow_mode: None,
            azure_monthly_budget_usd: 250.0,
            azure_storage_account: "acmestorage".into(),
            azure_cost_container: "cost-exports".into(),
            github_org: "acme".into(),
            neon_org_id: "org-123".into(),
            neon_usd_per_cu_hour: 0.175,
            neon_usd_per_gib_month: 0.5,
            sentry_org_slug: "acme".into(),
            sentry_monthly_event_quota: 100_000,
            sentry_usage_enabled: true,
            sentry_crons_enabled: false,
            vercel_team_id: "team_fixture".into(),
            actions_billing_org: "org-fixture".into(),
            copilot_org_enabled: true,
            copilot_username: "user-fixture".into(),
            copilot_seat_enabled: true,
            copilot_personal_billing_enabled: false,
            openclaw_gateway_url: "https://gateway.example".into(),
            // Flipped off the default so the round trip proves the field
            // persists rather than reappearing from `Default`.
            notify_on_approval_needed: false,
            notify_on_service_change: false,
            // Also flipped off its default — the other way round, since this
            // one defaults off — so the round trip proves an operator's *yes*
            // survives the file rather than quietly reverting to opted-out.
            crash_reporting_enabled: true,
            // Both opt-ins on, for the same reason: a *yes* must survive the file.
            claude_plan_usage_enabled: true,
            codex_plan_usage_enabled: true,
            antigravity_plan_usage_enabled: true,
            // On, off its default, so the round trip proves it persists.
            show_window_size: true,
            autosize_window: true,
            minimized: std::collections::BTreeMap::from([(
                "overview-repos".to_owned(),
                Minimized {
                    tile: true,
                    items: ["acme".to_owned()].into(),
                },
            )]),
            layout_breakpoints: LayoutBreakpoints {
                compact_max_px: 760,
                wide_min_px: 1440,
            },
            claude_local_logs_enabled: true,
            local_monitoring_enabled: true,
            local_source_paused: true,
            service_health_enabled: true,
            local_hidden_volume_mounts: vec!["/Volumes/Time Machine".into()],
            // Same argument as the two notify flags above: an override the file
            // has to carry, so the round trip proves it persisted rather than
            // reappearing from the panel's default.
            panel_intervals: std::collections::BTreeMap::from([(
                "azure_cost".to_owned(),
                6 * 3600,
            )]),
            machine_alerts: machine_alerts::MachineAlerts::default(),
            actions_billing_alerts: actions_billing_alerts::ActionsBillingAlerts::default(),
        });

        let mut host = Host::new("ubu-01", "100.100.100.100");
        host.hidden_volume_mounts = vec!["/mnt/scratch".into()];
        let host_id = host.id;
        store.upsert_host(host);
        store.upsert_host(Host::new("mac-mini", "100.64.0.2"));

        // Added rather than assumed: nothing is seeded, so the repo this test
        // round-trips has to be one the test put there.
        store.upsert_repo(TrackedRepo::new("acme/widget"));
        store
            .repo_mut("acme/widget")
            .expect("the repo just added")
            .watched_workflows = Some(vec!["Release".into()]);

        store.save().expect("save");

        let reopened = Store::open_in(dir.path(), false).expect("reopen");
        assert_eq!(reopened.data(), store.data());
        assert!(!reopened.settings().notify_on_approval_needed);
        assert_eq!(reopened.hosts().len(), 2);
        assert_eq!(
            reopened.host(host_id).expect("host").hidden_volume_mounts,
            vec!["/mnt/scratch".to_owned()]
        );
        assert_eq!(
            reopened
                .repo("acme/widget")
                .expect("repo")
                .watched_workflows
                .as_deref(),
            Some(["Release".to_owned()].as_slice())
        );
    }

    #[test]
    fn the_file_carries_the_version_envelope() {
        let dir = temp_dir();
        let store = Store::open_in(dir.path(), false).expect("open");
        let raw = fs::read_to_string(store.path()).expect("read");
        let json: serde_json::Value = serde_json::from_str(&raw).expect("parse");

        assert_eq!(json["version"], serde_json::json!(STORE_VERSION));
        for section in ["settings", "hosts", "repos"] {
            assert!(!json[section].is_null(), "missing section {section}");
        }
    }

    #[test]
    fn a_newer_version_is_refused_rather_than_downgraded() {
        let dir = temp_dir();
        let path = dir.path().join(STORE_FILE_NAME);
        fs::write(
            &path,
            r#"{"version":99,"settings":{},"hosts":[],"repos":[]}"#,
        )
        .expect("write");

        let err = Store::open_in(dir.path(), false).expect_err("must refuse a newer file");
        assert!(
            matches!(
                err,
                StoreError::UnsupportedVersion {
                    found: 99,
                    expected: STORE_VERSION,
                    ..
                }
            ),
            "unexpected error: {err}"
        );
        // The file the newer build wrote is still there, byte for byte.
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            r#"{"version":99,"settings":{},"hosts":[],"repos":[]}"#,
            "refusing to load must never rewrite the file"
        );
    }

    // MARK: - Schema 1 → 2: accounts, and the repos that name one
    //
    // Every fixture below is a raw JSON literal on purpose. This build can no
    // longer *emit* a v1 document, so a compatibility test fed only values the
    // current serializer produces would prove nothing about the files actually
    // sitting on operators' disks — the same discipline the Sentry fixtures
    // are held to.

    /// v1 held exactly one GitHub token, so every repo in a v1 file provably
    /// belongs to it. This is the only moment that inference is sound.
    #[test]
    fn a_v1_store_with_a_github_token_attributes_every_repo_to_one_account() {
        let dir = temp_dir();
        fs::write(
            dir.path().join(STORE_FILE_NAME),
            r#"{"version":1,"settings":{},"hosts":[],"repos":[{"slug":"acme/one"},{"slug":"acme/two"}]}"#,
        )
        .expect("write");

        let store = Store::open_in(dir.path(), true).expect("open");
        assert_eq!(store.accounts().len(), 1);
        let account = &store.accounts()[0];
        assert_eq!(account.vendor, VendorKind::GitHub);
        assert_eq!(
            account.secret_account,
            SecretKey::GitHubAccessToken.account(),
            "the migration must NOT rename the keychain item"
        );
        assert_eq!(
            account.secret_account, "github_access_token",
            "spelled out, because the account name is what a keychain lookup \
             actually matches on"
        );
        for repo in store.repos() {
            assert_eq!(repo.account_id, Some(account.id), "repo {}", repo.slug);
        }
        assert_eq!(
            store.data().version,
            STORE_VERSION,
            "a completed migration is what earns the new stamp"
        );

        // And it is a migration, not a derivation: the attribution survives a
        // save and a reopen that is told nothing about any token.
        store.save().expect("save");
        let reopened = Store::open_in(dir.path(), false).expect("reopen");
        assert_eq!(reopened.accounts(), store.accounts());
        assert_eq!(reopened.repos()[0].account_id, Some(account.id));
    }

    /// The one that matters most. No token means no account, and every repo
    /// stays unattributed — never "the first account", which would be an owner
    /// invented to fill a gap.
    #[test]
    fn a_v1_store_with_no_github_token_creates_no_account_and_attributes_nothing() {
        let dir = temp_dir();
        fs::write(
            dir.path().join(STORE_FILE_NAME),
            r#"{"version":1,"settings":{},"hosts":[],"repos":[{"slug":"acme/one"}]}"#,
        )
        .expect("write");

        let store = Store::open_in(dir.path(), false).expect("open");
        assert!(
            store.accounts().is_empty(),
            "an account names a credential; there is no credential to name"
        );
        assert_eq!(store.repos()[0].account_id, None);
    }

    /// `false` is "the caller could not say a token is there" — which covers
    /// an unreadable keychain, and no GitHub token saved under the current
    /// service (a pre-rename install's token is no longer adopted, so it
    /// reaches v2 once the token is re-entered). Recording that as a finished migration would
    /// freeze an unattributed portfolio behind a v2 stamp forever, so the
    /// version is left alone and the next launch tries again.
    #[test]
    fn a_migration_that_found_no_token_is_retried_rather_than_stamped_done() {
        let dir = temp_dir();
        fs::write(
            dir.path().join(STORE_FILE_NAME),
            r#"{"version":1,"settings":{},"hosts":[],"repos":[{"slug":"acme/one"}]}"#,
        )
        .expect("write");

        let unmigrated = Store::open_in(dir.path(), false).expect("open");
        assert_eq!(
            unmigrated.data().version,
            1,
            "an unfinished migration must not claim the new schema"
        );
        // ...and saving in that state keeps the file readable by the build
        // that wrote it, because it never became a v2 file.
        unmigrated.save().expect("save");

        let migrated = Store::open_in(dir.path(), true).expect("reopen");
        assert_eq!(migrated.accounts().len(), 1);
        assert_eq!(
            migrated.repos()[0].account_id,
            Some(migrated.accounts()[0].id)
        );
        assert_eq!(migrated.data().version, STORE_VERSION);
    }

    // MARK: - Schema 2 → 3: the GitHub tab retires into accounts
    //
    // Same raw-JSON-literal discipline as the 1 → 2 suite above: this build
    // can no longer emit a v2 document, so these fixtures are hand-written.

    /// Consciously reverses v2's
    /// `a_v2_store_with_no_accounts_is_left_exactly_as_the_operator_left_it`.
    /// That test guarded against resurrecting a *removed* account — but
    /// the account's steps delete the credential item along with the
    /// row, so a genuinely removed account leaves no token to find and the
    /// no-token branch below still refuses to mint. The store minted for here
    /// is the other zero-account population: the v2 legacy mode, where the
    /// GitHub tab's single token implicitly fetched every unattributed repo.
    /// That tab is gone, so the implicit account becomes an explicit one —
    /// with the same zero-keychain-writes proof v1 → v2 used.
    #[test]
    fn a_v2_store_still_on_the_single_token_gets_the_account_it_was_implicitly_using() {
        let dir = temp_dir();
        fs::write(
            dir.path().join(STORE_FILE_NAME),
            r#"{"version":2,"settings":{},"hosts":[],"repos":[{"slug":"acme/one"},{"slug":"acme/two","account_id":"6f2c1e0a-1111-2222-3333-444455556666"}],"accounts":[]}"#,
        )
        .expect("write");

        let store = Store::open_in(dir.path(), true).expect("open");
        assert_eq!(store.accounts().len(), 1);
        let account = &store.accounts()[0];
        assert_eq!(
            account.secret_account, "github_access_token",
            "the minted account reads the item the legacy mode already used — \
             no keychain write, no rename"
        );
        assert_eq!(
            store.repo("acme/one").expect("repo").account_id,
            Some(account.id),
            "an unattributed repo was provably fetched by the single token"
        );
        assert_eq!(
            store.repo("acme/two").expect("repo").account_id,
            Some(
                "6f2c1e0a-1111-2222-3333-444455556666"
                    .parse()
                    .expect("uuid")
            ),
            "a repo naming a removed account was NOT fetched by the legacy \
             token, so the mint must not adopt it"
        );
        assert_eq!(store.data().version, STORE_VERSION);
    }

    /// The old test's actual guarantee, preserved under the new rule: removal
    /// deletes the credential too, so the removed-account store presents as
    /// token-absent and nothing is resurrected.
    #[test]
    fn a_v2_store_whose_account_was_removed_is_not_resurrected() {
        let dir = temp_dir();
        fs::write(
            dir.path().join(STORE_FILE_NAME),
            r#"{"version":2,"settings":{},"hosts":[],"repos":[{"slug":"acme/one"}],"accounts":[]}"#,
        )
        .expect("write");

        let store = Store::open_in(dir.path(), false).expect("open");
        assert!(
            store.accounts().is_empty(),
            "no credential, no account — an invented owner is harder to spot \
             than an empty one"
        );
        assert_eq!(store.repos()[0].account_id, None);
        assert_eq!(
            store.data().version,
            2,
            "an unfinished migration must not claim the new schema"
        );
    }

    #[test]
    fn the_global_github_org_moves_onto_the_first_github_account_and_is_cleared() {
        let dir = temp_dir();
        fs::write(
            dir.path().join(STORE_FILE_NAME),
            r#"{"version":2,"settings":{"github_org":"Sassy-Dog"},"hosts":[],"repos":[],"accounts":[{"id":"aaaaaaaa-0000-0000-0000-000000000001","vendor":"github","label":"GitHub","secret_account":"github_access_token"},{"id":"aaaaaaaa-0000-0000-0000-000000000002","vendor":"github","label":"work","secret_account":"vendor-aaaaaaaa-0000-0000-0000-000000000002"}]}"#,
        )
        .expect("write");

        let store = Store::open_in(dir.path(), false).expect("open");
        assert_eq!(
            store.accounts()[0].orgs.as_deref(),
            Some(["Sassy-Dog".to_owned()].as_slice()),
            "the first account in store order is the knowable analog of the \
             runner poll's fetches.first()"
        );
        assert_eq!(
            store.accounts()[1].orgs,
            None,
            "the second account never watched the org and must not start to"
        );
        assert_eq!(
            store.settings().github_org,
            "",
            "the moved value is cleared so nothing reads it twice"
        );
        assert_eq!(store.data().version, STORE_VERSION);
    }

    #[test]
    fn org_adoption_stamps_the_persisted_roster_with_the_migrated_org() {
        let dir = temp_dir();
        fs::write(
            dir.path().join(STORE_FILE_NAME),
            r#"{"version":2,"settings":{"github_org":"Sassy-Dog"},"hosts":[],"repos":[],"accounts":[{"id":"aaaaaaaa-0000-0000-0000-000000000001","vendor":"github","label":"GitHub","secret_account":"github_access_token"}],"runner_roster":[{"name":"mac-s1","os":"macOS","last_seen":100}]}"#,
        )
        .expect("write");

        let store = Store::open_in(dir.path(), false).expect("open");
        assert_eq!(
            store.runner_roster(),
            [RunnerRosterRecord {
                architecture: None,
                labels: None,
                name: "mac-s1".into(),
                os: "macOS".into(),
                last_seen: 100,
                org: "Sassy-Dog".into(),
            }],
            "there was exactly one org, so every remembered name provably \
             belongs to it — dropping would forget its absence memory"
        );
    }

    /// An org with no account to live on blocks the stamp rather than
    /// vanishing: dropping it would destroy real configuration on the strength
    /// of a keychain read that may simply have failed this launch. The retry
    /// also covers the operator who creates an account through Settings later
    /// — the next launch adopts the org onto it.
    #[test]
    fn an_org_with_no_account_to_live_on_blocks_the_stamp_rather_than_vanishing() {
        let dir = temp_dir();
        fs::write(
            dir.path().join(STORE_FILE_NAME),
            r#"{"version":2,"settings":{"github_org":"Sassy-Dog"},"hosts":[],"repos":[],"accounts":[]}"#,
        )
        .expect("write");

        let unmigrated = Store::open_in(dir.path(), false).expect("open");
        assert_eq!(unmigrated.data().version, 2);
        assert_eq!(
            unmigrated.settings().github_org,
            "Sassy-Dog",
            "the unadopted org must survive to the launch that can adopt it"
        );
        // A re-save in the unmigrated state still carries the org forward.
        unmigrated.save().expect("save");
        let reopened = Store::open_in(dir.path(), false).expect("reopen");
        assert_eq!(reopened.settings().github_org, "Sassy-Dog");
        assert_eq!(reopened.data().version, 2);
    }

    #[test]
    fn a_v1_store_with_a_token_and_an_org_reaches_v3_in_one_launch() {
        let dir = temp_dir();
        fs::write(
            dir.path().join(STORE_FILE_NAME),
            r#"{"version":1,"settings":{"github_org":"Sassy-Dog"},"hosts":[],"repos":[{"slug":"acme/one"}]}"#,
        )
        .expect("write");

        let store = Store::open_in(dir.path(), true).expect("open");
        assert_eq!(store.data().version, STORE_VERSION);
        assert_eq!(store.accounts().len(), 1);
        let account = &store.accounts()[0];
        assert_eq!(store.repos()[0].account_id, Some(account.id));
        assert_eq!(
            account.orgs.as_deref(),
            Some(["Sassy-Dog".to_owned()].as_slice()),
            "the v1 → v2 mint runs first so the org has an account to land on"
        );
        assert_eq!(store.settings().github_org, "");
    }

    #[test]
    fn account_crud_round_trips_through_the_file() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");
        assert!(store.accounts().is_empty(), "a fresh store ships none");

        let account = VendorAccount::new(VendorKind::GitHub, "cpmadrid", "vendor-abc");
        let id = account.id;
        store.upsert_account(account.clone());
        store.save().expect("save");

        let mut reopened = Store::open_in(dir.path(), false).expect("reopen");
        assert_eq!(reopened.accounts(), std::slice::from_ref(&account));
        assert_eq!(reopened.account(id), Some(&account));

        // Upserting the same id updates in place rather than landing a second
        // row on one credential.
        reopened.account_mut(id).expect("update").enabled = false;
        assert!(!reopened.account(id).expect("read back").enabled);
        let renamed = VendorAccount {
            label: "cpmadrid (work)".into(),
            ..account
        };
        reopened.upsert_account(renamed.clone());
        assert_eq!(reopened.accounts(), std::slice::from_ref(&renamed));

        assert_eq!(reopened.remove_account(id), Some(renamed));
        assert!(reopened.accounts().is_empty());
        assert!(
            reopened.remove_account(id).is_none(),
            "deleting twice is a no-op"
        );
    }

    /// Removing an account leaves the repos that named it *unattributed*, not
    /// reassigned. Silently moving them to whichever account survives is the
    /// invented owner this whole field exists to prevent.
    #[test]
    fn removing_an_account_does_not_reattribute_its_repos() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");
        let mine = VendorAccount::new(VendorKind::GitHub, "mine", "vendor-mine");
        let other = VendorAccount::new(VendorKind::GitHub, "other", "vendor-other");
        let mut repo = TrackedRepo::new("acme/one");
        repo.account_id = Some(mine.id);
        store.upsert_account(mine.clone());
        store.upsert_account(other.clone());
        store.upsert_repo(repo);

        store.remove_account(mine.id).expect("remove");
        assert_eq!(
            store.repos()[0].account_id,
            Some(mine.id),
            "a repo pointing at a removed account is dangling, which is \
             visible; silently pointing it at {} would not be",
            other.label
        );
    }

    #[test]
    fn a_malformed_file_is_an_error_not_a_silent_reset() {
        let dir = temp_dir();
        let path = dir.path().join(STORE_FILE_NAME);
        fs::write(&path, "{ this is not json").expect("write");

        let err = Store::open_in(dir.path(), false).expect_err("must not swallow a broken file");
        assert!(matches!(err, StoreError::Parse { .. }), "got {err}");
        assert_eq!(
            fs::read_to_string(&path).expect("read"),
            "{ this is not json",
            "a file we could not parse must not be overwritten"
        );
    }

    #[test]
    fn unknown_top_level_fields_are_tolerated() {
        let dir = temp_dir();
        let path = dir.path().join(STORE_FILE_NAME);
        fs::write(
            &path,
            r#"{"version":1,"hosts":[],"repos":[],"panels_from_a_newer_build":{"a":1}}"#,
        )
        .expect("write");

        let store = Store::open_in(dir.path(), false).expect("open");
        assert_eq!(store.settings(), &Settings::before_sources_were_added());
        assert!(store.hosts().is_empty());
        assert!(
            store.repos().is_empty(),
            "an existing file with an explicit empty list must not be re-seeded"
        );
    }

    /// A file written before status vendors existed still opens, and the
    /// missing section reads as "this operator added none" rather than failing
    /// the whole load. Written as raw JSON on purpose: the current code can no
    /// longer *emit* a file without the key, and a compatibility test fed only
    /// values the current code produces proves nothing about the old ones.
    #[test]
    fn a_store_written_before_status_vendors_still_opens_with_none() {
        let dir = temp_dir();
        fs::write(
            dir.path().join(STORE_FILE_NAME),
            r#"{"version":1,"settings":{},"hosts":[],"repos":[]}"#,
        )
        .expect("write");
        let store = Store::open_in(dir.path(), false).expect("open");
        assert!(
            store.status_vendors().is_empty(),
            "an absent section is an install that never added a vendor, not a parse failure"
        );
    }

    /// Group labels are the operator's alone: a file written before they
    /// existed opens with none — the plain OS · architecture grouping — and
    /// nothing is seeded in their place.
    #[test]
    fn a_store_written_before_runner_group_labels_opens_with_none() {
        let dir = temp_dir();
        fs::write(
            dir.path().join(STORE_FILE_NAME),
            r#"{"version":3,"settings":{},"hosts":[],"repos":[]}"#,
        )
        .expect("write");
        let store = Store::open_in(dir.path(), false).expect("open");
        assert!(store.runner_group_labels().is_empty());
    }

    /// The list's order is the grouping priority, so a save and reopen must
    /// hand it back in exactly the order it was set.
    #[test]
    fn runner_group_labels_round_trip_in_their_order() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");
        store.set_runner_group_labels(vec!["runner-large".into(), "gpu".into()]);
        store.save().expect("save");

        let reopened = Store::open_in(dir.path(), false).expect("reopen");
        assert_eq!(
            reopened.runner_group_labels(),
            ["runner-large".to_owned(), "gpu".to_owned()]
        );
    }

    #[test]
    fn status_vendors_round_trip_and_are_keyed_by_id() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");
        assert!(
            store.status_vendors().is_empty(),
            "a fresh store ships none"
        );

        let vendor = StatusVendor::new("Railway", "https://status.railway.app", "abc123", "API");
        let id = vendor.id;
        store.upsert_status_vendor(vendor.clone());
        store.save().expect("save");

        let mut reopened = Store::open_in(dir.path(), false).expect("reopen");
        assert_eq!(reopened.status_vendors(), std::slice::from_ref(&vendor));
        assert_eq!(reopened.status_vendor(id), Some(&vendor));

        // An update keeps the entry's position rather than appending a second
        // row under the same id.
        let renamed = StatusVendor {
            label: "Railway (prod)".into(),
            ..vendor
        };
        reopened.upsert_status_vendor(renamed.clone());
        assert_eq!(reopened.status_vendors(), std::slice::from_ref(&renamed));

        assert_eq!(reopened.remove_status_vendor(id), Some(renamed));
        assert!(reopened.status_vendors().is_empty());
        assert_eq!(reopened.remove_status_vendor(id), None);
    }

    #[test]
    fn a_missing_version_reads_as_the_current_one() {
        let dir = temp_dir();
        fs::write(
            dir.path().join(STORE_FILE_NAME),
            r#"{"hosts":[],"repos":[]}"#,
        )
        .expect("write");
        let store = Store::open_in(dir.path(), false).expect("open");
        assert_eq!(store.data().version, STORE_VERSION);
    }

    #[test]
    fn save_leaves_no_temp_file_behind() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");
        for index in 0..25 {
            store.upsert_host(Host::new(
                format!("host-{index}"),
                format!("100.64.0.{index}"),
            ));
            store.save().expect("save");
            // Every intermediate state on disk is a complete, parseable file,
            // and the temp file is never left behind.
            assert_eq!(
                entries(dir.path()),
                vec![STORE_FILE_NAME.to_owned()],
                "temp file left behind after save {index}"
            );
            let raw = fs::read_to_string(store.path()).expect("read");
            serde_json::from_str::<StoreData>(&raw).expect("every save must leave valid JSON");
        }
        assert_eq!(
            Store::open_in(dir.path(), false)
                .expect("reopen")
                .hosts()
                .len(),
            25
        );
    }

    #[test]
    fn a_concurrent_reader_never_sees_a_torn_file() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");
        // Big enough that a non-atomic write is torn for a meaningful stretch:
        // a plain `fs::write` truncates the target and then streams into it,
        // and everything in between is a document no reader can use.
        store.settings_mut().local_hidden_volume_mounts = (0..8_000)
            .map(|index| format!("/Volumes/scratch-{index:060}"))
            .collect();
        store.save().expect("seed the file");
        let full_len = fs::metadata(store.path()).expect("stat").len();

        let path = store.path().to_path_buf();
        let stop = Arc::new(AtomicBool::new(false));
        let reader_stop = Arc::clone(&stop);
        let reader = std::thread::spawn(move || {
            let mut complete_reads = 0u64;
            while !reader_stop.load(Ordering::Relaxed) {
                // Bytes, and only the shape — not a full parse. The torn window
                // is sub-millisecond, so a reader that spends milliseconds
                // deserialising would stroll straight past it and report a
                // green test that proves nothing (verified: it did).
                let Ok(raw) = fs::read(&path) else {
                    // The rename replaces in place, so the path is never absent
                    // on Unix; a Windows sharing violation is a failed read,
                    // not a torn one.
                    continue;
                };
                assert!(
                    raw.first() == Some(&b'{') && raw.last() == Some(&b'}'),
                    "a reader observed a half-written store ({} bytes)",
                    raw.len()
                );
                assert!(
                    raw.len() as u64 >= full_len / 2,
                    "a reader observed a truncated store ({} of ~{full_len} bytes)",
                    raw.len()
                );
                complete_reads += 1;
            }
            complete_reads
        });

        for index in 0..100 {
            store.settings_mut().neon_org_id = format!("org-{index}");
            store.save().expect("save");
        }
        stop.store(true, Ordering::Relaxed);

        let complete_reads = reader.join().expect("reader thread");
        assert!(
            complete_reads > 0,
            "the reader never actually read the file, so it proved nothing"
        );
        // And the final state is still a real store, not just well-shaped bytes.
        assert_eq!(
            Store::open_in(dir.path(), false)
                .expect("reopen")
                .settings()
                .neon_org_id,
            "org-99"
        );
    }

    #[test]
    fn save_creates_missing_directories() {
        let dir = temp_dir();
        let nested = dir.path().join("Application Support").join(APP_DIR_NAME);
        let store = Store::open_in(&nested, false).expect("open");
        assert!(store.path().exists());
        assert!(Store::open_in(&nested, false)
            .expect("reopen")
            .repos()
            .is_empty());
    }

    #[test]
    fn host_crud_round_trips() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");
        assert!(store.hosts().is_empty());

        let host = Host::new("ubu-01", "100.100.100.100");
        let id = host.id;
        store.upsert_host(host);
        assert_eq!(store.hosts().len(), 1);
        assert_eq!(store.host(id).expect("read").name, "ubu-01");

        store.host_mut(id).expect("update").enabled = false;
        assert!(!store.host(id).expect("read back").enabled);

        // Upserting the same id updates in place instead of duplicating it —
        // two rows sharing an id would mean two hosts on one credential.
        let mut renamed = store.host(id).expect("clone source").clone();
        renamed.name = "ubu-01 (spare)".into();
        store.upsert_host(renamed);
        assert_eq!(store.hosts().len(), 1);
        assert_eq!(store.host(id).expect("read").name, "ubu-01 (spare)");

        assert_eq!(store.remove_host(id).expect("delete").id, id);
        assert!(store.hosts().is_empty());
        assert!(store.host(id).is_none());
        assert!(store.remove_host(id).is_none(), "deleting twice is a no-op");
    }

    #[test]
    fn repo_crud_round_trips() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");
        let seeded = store.repos().len();

        store.upsert_repo(TrackedRepo::new("acme/lathe"));
        assert_eq!(store.repos().len(), seeded + 1);

        store.repo_mut("acme/lathe").expect("update").enabled = false;
        assert!(!store.repo("acme/lathe").expect("read").enabled);

        store.upsert_repo(TrackedRepo::new("acme/lathe"));
        assert_eq!(store.repos().len(), seeded + 1, "slug is the identity");
        assert!(store.repo("acme/lathe").expect("read").enabled);

        assert_eq!(
            store.remove_repo("acme/lathe").expect("delete").slug,
            "acme/lathe"
        );
        assert_eq!(store.repos().len(), seeded);
        assert!(store.remove_repo("acme/lathe").is_none());
    }

    #[test]
    fn the_file_holds_no_secret_material() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");
        let host = Host::new("ubu-01", "100.100.100.100");
        let host_id = host.id;
        store.upsert_host(host);
        store.settings_mut().neon_org_id = "org-123".into();
        store.save().expect("save");

        // Credentials are set for the very host and providers configured
        // above — the moment they would leak into the file if the two stores
        // were ever wired together.
        let credentials = MemoryCredentialStore::new();
        credentials
            .set_secret(SecretKey::HostToken(host_id), "agent-token-value")
            .expect("set host token");
        credentials
            .set_secret(SecretKey::GitHubAccessToken, "ghp_value")
            .expect("set github token");

        let raw = fs::read_to_string(store.path()).expect("read");
        for value in ["agent-token-value", "ghp_value"] {
            assert!(
                !raw.contains(value),
                "a credential value reached {}",
                store.path().display()
            );
        }

        // Nor is there a *field* a credential could be smuggled into. Checked
        // on keys, not the raw text: an org slug like `acme-sas-team` contains "sas",
        // and a substring scan of the whole file would fail on that forever
        // while proving nothing.
        let json: serde_json::Value = serde_json::from_str(&raw).expect("parse");
        let keys = json_keys(&json);
        for account in [
            SecretKey::HostToken(host_id).account(),
            SecretKey::GitHubAccessToken.account(),
            SecretKey::NeonApiKey.account(),
            SecretKey::SentryUsageToken.account(),
            SecretKey::OpenClawBearerToken.account(),
        ] {
            assert!(
                !keys.contains(&account),
                "{account} must live in the credential store, not the store file"
            );
        }
        for word in [
            "token",
            "secret",
            "password",
            "credential",
            "api_key",
            "sas",
        ] {
            assert!(
                !keys.iter().any(|key| key.contains(word)),
                "store file has a {word}-shaped field: {keys:?}"
            );
        }
    }

    /// Every object key in the document, at any depth.
    fn json_keys(value: &serde_json::Value) -> Vec<String> {
        let mut keys = Vec::new();
        collect_keys(value, &mut keys);
        keys
    }

    fn collect_keys(value: &serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, child) in map {
                    out.push(key.clone());
                    collect_keys(child, out);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    collect_keys(item, out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn debug_of_a_store_prints_no_file_contents_beyond_config() {
        // A `Store` is all non-secret config by construction, so `Debug` is
        // safe — this pins that by asserting the credential wrapper is not
        // reachable from it.
        let dir = temp_dir();
        let store = Store::open_in(dir.path(), false).expect("open");
        let rendered = format!("{store:?}");
        assert!(rendered.contains("Store"));
        assert!(!rendered.to_lowercase().contains("token"));
    }

    #[test]
    fn a_store_with_no_rules_reads_as_the_seeded_defaults() {
        let dir = temp_dir();
        let store = Store::open_in(dir.path(), false).expect("open");
        assert_eq!(store.container_rules(), containers::seeded_rules());
        assert!(store.container_presence().is_empty());
    }

    #[test]
    fn cleared_rules_stay_cleared_instead_of_re_seeding() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");
        // The user deletes every rule. That is a decision, not an unconfigured
        // store — re-seeding here would resurrect them on the next launch.
        store.set_container_rules(Vec::new());
        store.save().expect("save");

        let reopened = Store::open_in(dir.path(), false).expect("reopen");
        assert!(reopened.container_rules().is_empty());
    }

    #[test]
    fn unreadable_rules_fall_back_to_the_seeds_without_failing_the_open() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("first open");
        // A repo of our own, so the "untouched" assertion below is a real
        // claim. Against an empty seed, a length check would pass whether or
        // not the bad value had taken the rest of the store with it.
        store.upsert_repo(TrackedRepo::new("acme/widget"));
        store.save().expect("save");
        let path = dir.path().join(STORE_FILE_NAME);
        let mut data: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("parse");
        data["container_rules"] = serde_json::json!("not a rule list");
        fs::write(&path, data.to_string()).expect("write");

        let reopened =
            Store::open_in(dir.path(), false).expect("a bad rules value must still open");
        assert_eq!(reopened.container_rules(), containers::seeded_rules());
        // ...and the rest of the store is untouched by it.
        assert_eq!(
            reopened
                .repos()
                .iter()
                .map(|r| r.slug.as_str())
                .collect::<Vec<_>>(),
            vec!["acme/widget"]
        );
    }

    #[test]
    fn rules_and_presence_round_trip_through_the_file() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");

        let mut rule = ContainerGroupRule::new("vm-*", "vms", ContainerRuleAction::Expect)
            .on_host(LOCAL_HOST_SCOPE);
        rule.expected_count = Some(3);
        store.set_container_rules(vec![rule.clone()]);

        let mut presence = BTreeMap::new();
        presence.insert(
            presence_key(LOCAL_HOST_SCOPE, "vm-1"),
            ContainerPresenceRecord {
                last_seen: 1_700_000_000,
                runtime: Some("tart".into()),
            },
        );
        assert!(store.set_container_presence(presence.clone()));
        assert!(
            !store.set_container_presence(presence.clone()),
            "writing identical records must report no change, so a poll that \
             learned nothing doesn't rewrite the file"
        );
        store.save().expect("save");

        let reopened = Store::open_in(dir.path(), false).expect("reopen");
        assert_eq!(reopened.container_rules(), [rule]);
        assert_eq!(reopened.container_presence(), &presence);
    }

    #[test]
    fn the_runner_roster_round_trips_through_the_file() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");
        assert!(
            store.runner_roster().is_empty(),
            "a fresh store remembers no runners"
        );

        let roster = vec![
            RunnerRosterRecord {
                architecture: None,
                labels: None,
                name: "mac-s1".into(),
                os: "macOS".into(),
                last_seen: 1_700_000_000,
                org: "acme".into(),
            },
            RunnerRosterRecord {
                architecture: None,
                labels: None,
                name: "ubu-1".into(),
                os: "linux".into(),
                last_seen: 1_700_000_060,
                org: "acme".into(),
            },
        ];
        assert!(store.set_runner_roster(roster.clone()));
        assert!(
            !store.set_runner_roster(roster.clone()),
            "an unchanged roster must report no change, so a steady org does \
             not rewrite the file on every poll"
        );
        store.save().expect("save");

        let reopened = Store::open_in(dir.path(), false).expect("reopen");
        assert_eq!(reopened.runner_roster(), roster);
    }

    fn roster_record(name: &str, org: &str, last_seen: u64) -> RunnerRosterRecord {
        RunnerRosterRecord {
            architecture: None,
            labels: None,
            name: name.into(),
            os: "linux".into(),
            last_seen,
            org: org.into(),
        }
    }

    #[test]
    fn replacing_one_orgs_roster_leaves_the_other_orgs_memory_alone() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");
        let beta = roster_record("win-1", "beta", 200);
        store.set_runner_roster(vec![roster_record("mac-s1", "acme", 100), beta.clone()]);

        let replacement = roster_record("mac-s2", "acme", 300);
        assert!(store.set_runner_roster_for_org("acme", vec![replacement.clone()]));
        assert_eq!(
            store.runner_roster(),
            [replacement.clone(), beta],
            "acme's fetch replaces acme's records only, and output order is (org, name)"
        );
        assert!(
            !store.set_runner_roster_for_org("acme", vec![replacement]),
            "an unchanged org must report no change, so a steady fleet does not \
             rewrite the file on every poll"
        );
    }

    #[test]
    fn the_org_helper_stamps_its_org_onto_every_record_it_stores() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("open");
        let unstamped = roster_record("ubu-1", "", 100);
        assert!(store.set_runner_roster_for_org("acme", vec![unstamped]));
        assert_eq!(
            store.runner_roster(),
            [roster_record("ubu-1", "acme", 100)],
            "the org is the helper's invariant, not the caller's promise"
        );
    }

    /// The field is new, so every existing store file on disk is missing it —
    /// which must open as an empty roster, not a failed parse.
    #[test]
    fn a_store_file_without_a_runner_roster_still_opens() {
        let dir = temp_dir();
        let mut store = Store::open_in(dir.path(), false).expect("first open");
        // As above: something to preserve, so "the rest still opens" is a
        // claim an empty portfolio cannot satisfy for free.
        store.upsert_repo(TrackedRepo::new("acme/widget"));
        store.save().expect("save");
        let path = dir.path().join(STORE_FILE_NAME);
        let mut data: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("parse");
        data.as_object_mut()
            .expect("object")
            .remove("runner_roster")
            .expect("the field was written");
        fs::write(&path, data.to_string()).expect("write");

        let reopened = Store::open_in(dir.path(), false).expect("an older file must still open");
        assert!(reopened.runner_roster().is_empty());
        assert_eq!(
            reopened
                .repos()
                .iter()
                .map(|r| r.slug.as_str())
                .collect::<Vec<_>>(),
            vec!["acme/widget"]
        );
    }

    #[test]
    fn default_dir_sits_under_the_platform_config_dir() {
        let Ok(dir) = Store::default_dir() else {
            return; // No per-user config dir on this machine; nothing to pin.
        };
        assert!(dir.ends_with(APP_DIR_NAME), "{}", dir.display());
        assert_eq!(dir.parent(), dirs::config_dir().as_deref());
    }
}
