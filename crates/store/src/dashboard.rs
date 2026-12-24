//! A dashboard tile is a view of a connection, not the connection itself.
//! Multiple tiles may name the same source; an empty or hidden tile list is
//! intentional and never changes polling or credentials.

use crate::settings::{
    HostOverflowMode, CORE_ROW_SPAN_RANGE, DEFAULT_CORE_ROW_SPAN, DEFAULT_ROW_GAP_PX,
    DEFAULT_TILE_ROW_SPAN, ROW_GAP_PX_RANGE, TILE_ROW_SPAN_RANGE,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::ops::RangeInclusive;

/// A tile field whose value must lie in a range. [`TileRangeField::spec`] maps
/// it to its key and to its range and default constants in `settings`, and
/// [`RANGE_BOUNDED_TILE_FIELDS`] is the one list of them.
/// The clamp on read and the refusal over IPC both read `spec`; only the
/// refusal walks the list (#669).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileRangeField {
    RowSpan,
    CoreRowSpan,
    RowGapPx,
}

/// What [`TileRangeField::spec`] says about a field.
#[derive(Debug, Clone)]
pub(crate) struct RangeBoundedField {
    /// The field's key in the tile's JSON.
    pub(crate) key: &'static str,
    pub(crate) range: RangeInclusive<u8>,
    /// What the field reads as when its key is absent (serde's `default`) or
    /// `null`.
    pub(crate) default: u8,
}

impl TileRangeField {
    /// Exhaustive, so a new variant does not compile until it is defined.
    pub(crate) fn spec(self) -> RangeBoundedField {
        match self {
            TileRangeField::RowSpan => RangeBoundedField {
                key: "rowSpan",
                range: TILE_ROW_SPAN_RANGE,
                default: DEFAULT_TILE_ROW_SPAN,
            },
            TileRangeField::CoreRowSpan => RangeBoundedField {
                key: "coreRowSpan",
                range: CORE_ROW_SPAN_RANGE,
                default: DEFAULT_CORE_ROW_SPAN,
            },
            TileRangeField::RowGapPx => RangeBoundedField {
                key: "rowGapPx",
                range: ROW_GAP_PX_RANGE,
                default: DEFAULT_ROW_GAP_PX,
            },
        }
    }
}

/// The range-bounded tile fields that [`DashboardLayout::from_ipc_value`]
/// refuses over IPC. It is a hand-maintained array: the clamp on read comes
/// from each field's deserialiser reading [`TileRangeField::spec`], not from
/// this list. Two tests keep them together: `every_numeric_tile_field_is_range_bounded`
/// fails when a tile field that serialises as a number or `null` is missing
/// here, and `every_listed_field_clamps_on_read_and_is_refused_over_ipc`
/// fails when a listed field does not also clamp on read.
pub(crate) const RANGE_BOUNDED_TILE_FIELDS: [TileRangeField; 3] = [
    TileRangeField::RowSpan,
    TileRangeField::CoreRowSpan,
    TileRangeField::RowGapPx,
];

/// Why a layout arriving over IPC was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileReadError {
    /// A range-bounded field held a value outside its range, or no whole
    /// number at all (a string, a float, a negative).
    OutOfRange(TileRangeField),
    /// `minimizedOwners` held a word no picker offers.
    MinimizedOwners,
    /// The payload is not a layout.
    Unreadable,
}

impl DashboardLayout {
    /// Reads a layout arriving over IPC. `DashboardTile` clamps its
    /// range-bounded fields as it deserialises, which is right for a
    /// hand-edited `store.json` and wrong here: a request no picker can
    /// produce would be silently rewritten instead of refused. Each field of
    /// [`RANGE_BOUNDED_TILE_FIELDS`] is checked against its range first. Absent
    /// and `null` read as the default; a float such as `3.5` is refused. So
    /// is a `minimizedOwners` word the read would take for `totals`.
    pub fn from_ipc_value(raw: Value) -> Result<Self, TileReadError> {
        for tile in raw["tiles"].as_array().into_iter().flatten() {
            for field in RANGE_BOUNDED_TILE_FIELDS {
                let f = field.spec();
                let outside = tile.get(f.key).is_some_and(|v| {
                    !v.is_null()
                        && v.as_u64()
                            .is_none_or(|n| !f.range.contains(&(n.min(255) as u8)))
                });
                if outside {
                    return Err(TileReadError::OutOfRange(field));
                }
            }
            let said = |v: &Value| v.is_null() || matches!(v.as_str(), Some("totals" | "nothing"));
            if tile.get("minimizedOwners").is_some_and(|v| !said(v)) {
                return Err(TileReadError::MinimizedOwners);
            }
        }
        serde_json::from_value(raw).map_err(|_| TileReadError::Unreadable)
    }
}

/// The shared read of a range-bounded field: `null` is the default, a `u8` is
/// clamped into the range, and anything else (300, -1, 3.5, 4.0, "2") fails
/// the read.
fn read_ranged<'de, D: Deserializer<'de>>(d: D, field: TileRangeField) -> Result<u8, D::Error> {
    let f = field.spec();
    Ok(Option::<u8>::deserialize(d)?
        .map_or(f.default, |v| v.clamp(*f.range.start(), *f.range.end())))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardTile {
    pub id: String,
    pub source: String,
    pub title: String,
    pub scope: String,
    pub presentation: String,
    pub width: String,
    /// Optional per-breakpoint width overrides keyed by breakpoint id
    /// (`"compact"`, `"standard"`, `"wide"`). Absent keys fall back to
    /// [`DashboardTile::width`] (with Compact collapsing non-wide tiles to
    /// `"medium"` and large/xlarge/wide to `"wide"` when not explicitly set).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub widths: std::collections::BTreeMap<String, String>,
    /// How many overview grid rows this tile spans (`1` or `2`). Tall tiles
    /// (AI Usage, Machines, Repos) can span two rows so two shorter tiles pack
    /// cleanly beside them instead of stretching into dead vertical space.
    #[serde(
        default = "default_tile_row_span",
        deserialize_with = "de_tile_row_span"
    )]
    pub row_span: u8,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default = "automatic_rows")]
    pub row_limit: String,
    /// Empty means all repositories within the scope, including future ones.
    #[serde(default)]
    pub selected_repos: Vec<String>,
    #[serde(default = "name_sort")]
    pub sort_by: String,
    #[serde(default)]
    pub sort_descending: bool,
    #[serde(default = "runner_list")]
    pub runner_view: String,
    /// Machines tiles only: false drops the Disk strip from this tile's rows.
    /// The volumes still colour the status line and raise attention.
    #[serde(default = "disk_shown")]
    pub show_disk: bool,
    /// Machines tiles only: how many grid rows the per-host CPU core chart
    /// spans in this tile's Full view. Within `CORE_ROW_SPAN_RANGE`; an
    /// out-of-range `u8` read from disk is clamped, since the intent survives
    /// (see `read_ranged`).
    #[serde(
        default = "default_core_row_span",
        deserialize_with = "de_core_row_span"
    )]
    pub core_row_span: u8,
    /// Machines tiles only: what this tile's Full view does when host cards no
    /// longer fit side by side.
    #[serde(default)]
    pub host_overflow: HostOverflowMode,
    /// Points between two rows of the same list in this tile's views. Within
    /// `ROW_GAP_PX_RANGE`; `0` is a chosen value (flush), not an absence.
    #[serde(default = "default_row_gap_px", deserialize_with = "de_row_gap_px")]
    pub row_gap_px: u8,
    /// Table or List in this tile's Detail.
    #[serde(default = "table_view")]
    pub detail_view: String,
    /// GitHub Runners tiles only: Table or List in this tile's Full view, separate from
    /// Detail's.
    #[serde(default = "table_view")]
    pub runner_full_view: String,
    /// GitHub Repos tiles only: `cards` (each owner its own box) or
    /// `sections` (one table, a header row per owner), in the tile and its
    /// Full view. A store written before the setting reads as Cards.
    #[serde(default = "cards_layout")]
    pub repo_layout: String,
    /// GitHub Repos tiles only: what a minimized owner's line says, `totals`
    /// (its name and totals) or `nothing`. Any other word on disk reads as
    /// `totals`.
    #[serde(default = "owner_totals", deserialize_with = "de_minimized_owners")]
    pub minimized_owners: String,
}

/// What is minimized on one tile, kept in [`crate::Settings::minimized`] and
/// apart from the layout, so neither a layout save nor Undo changes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Minimized {
    /// The whole tile is its title line.
    pub tile: bool,
    /// The sections that are one line: a hash of a repo owner's
    /// name (`minimize::owner_key` in the app), or a row id.
    pub items: std::collections::BTreeSet<String>,
}

fn automatic_rows() -> String {
    "auto".into()
}
fn name_sort() -> String {
    "name".into()
}
fn runner_list() -> String {
    "list".into()
}
fn disk_shown() -> bool {
    true
}
fn default_tile_row_span() -> u8 {
    TileRangeField::RowSpan.spec().default
}
fn default_core_row_span() -> u8 {
    TileRangeField::CoreRowSpan.spec().default
}
fn default_row_gap_px() -> u8 {
    TileRangeField::RowGapPx.spec().default
}
fn table_view() -> String {
    "table".into()
}
fn cards_layout() -> String {
    "cards".into()
}
fn owner_totals() -> String {
    "totals".into()
}
fn de_minimized_owners<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let read = Option::<String>::deserialize(d)?;
    Ok(read
        .filter(|value| value == "nothing")
        .unwrap_or_else(owner_totals))
}
fn de_tile_row_span<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    read_ranged(d, TileRangeField::RowSpan)
}
fn de_core_row_span<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    read_ranged(d, TileRangeField::CoreRowSpan)
}
fn de_row_gap_px<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    read_ranged(d, TileRangeField::RowGapPx)
}

impl DashboardTile {
    /// A tile of `source` with every option at its default.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        source: impl Into<String>,
        title: impl Into<String>,
        scope: impl Into<String>,
    ) -> Self {
        let source = source.into();
        DashboardTile {
            id: id.into(),
            title: title.into(),
            scope: scope.into(),
            presentation: "summary".into(),
            width: "small".into(),
            widths: std::collections::BTreeMap::new(),
            row_span: DEFAULT_TILE_ROW_SPAN,
            hidden: false,
            row_limit: automatic_rows(),
            selected_repos: Vec::new(),
            sort_by: name_sort(),
            sort_descending: false,
            // Grouped answers "is this pool healthy?" per OS and architecture;
            // it is only valid on Runners.
            runner_view: if source == "ghRunners" {
                "grouped".into()
            } else {
                runner_list()
            },
            show_disk: true,
            core_row_span: DEFAULT_CORE_ROW_SPAN,
            host_overflow: HostOverflowMode::default(),
            row_gap_px: DEFAULT_ROW_GAP_PX,
            detail_view: table_view(),
            runner_full_view: table_view(),
            repo_layout: cards_layout(),
            minimized_owners: owner_totals(),
            source,
        }
    }

    /// Normalize a width token, accepting `"full"` as an alias for `"wide"`.
    #[must_use]
    pub fn normalize_width(raw: &str) -> Option<&'static str> {
        match raw {
            "tiny" => Some("tiny"),
            "small" => Some("small"),
            "medium" => Some("medium"),
            "large" => Some("large"),
            "xlarge" => Some("xlarge"),
            "wide" | "full" => Some("wide"),
            _ => None,
        }
    }

    /// Effective tile width (`"tiny"`, `"small"`, `"medium"`, `"large"`,
    /// `"xlarge"`, `"wide"`) for the given breakpoint (`"compact"`,
    /// `"standard"`, `"wide"`). Explicit per-breakpoint overrides win;
    /// otherwise Compact collapses `large`/`xlarge`/`wide` to `"wide"` and
    /// narrower tiles to `"medium"`, while Standard and Wide use `self.width`.
    #[must_use]
    pub fn effective_width(&self, breakpoint: &str) -> &'static str {
        if let Some(explicit) = self
            .widths
            .get(breakpoint)
            .and_then(|w| Self::normalize_width(w))
        {
            return explicit;
        }
        let base = Self::normalize_width(&self.width).unwrap_or("small");
        if breakpoint == "compact" {
            match base {
                "large" | "xlarge" | "wide" => "wide",
                _ => "medium",
            }
        } else {
            base
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardLayout {
    /// Optimistic concurrency: a delayed save cannot overwrite a newer layout.
    #[serde(default)]
    pub revision: u64,
    pub tiles: Vec<DashboardTile>,
    /// **Retired (#647): the per-source Detail Table/List choice, read once and
    /// never written.** [`crate::Store::open_in`] copies each entry onto every
    /// tile of that source (for Runners, into both the Detail and the Full view
    /// field) and takes it.
    #[serde(default, rename = "detailViews", skip_serializing)]
    pub legacy_detail_views: std::collections::BTreeMap<String, String>,
}

/// The tiles a store that never configured an overview shows: source id and
/// tile title. The app's `SOURCES` table carries the same titles and a test
/// there keeps the two equal; they live here so the upgrade copy can
/// materialise this overview when a value it must carry has no tile to land on.
pub const SHIPPED_TILES: [(&str, &str); 5] = [
    ("hosts", "Machines"),
    ("ghWorkflows", "GitHub Repos"),
    ("ghRunners", "GitHub Runners"),
    ("services", "Service Health"),
    ("sentryCrons", "Sentry Crons"),
];

impl DashboardLayout {
    /// The overview a store that never configured one shows.
    #[must_use]
    pub fn shipped() -> Self {
        DashboardLayout {
            revision: 0,
            legacy_detail_views: Default::default(),
            tiles: SHIPPED_TILES
                .iter()
                .enumerate()
                .map(|(i, (source, title))| {
                    let scope = if *source == "sentryCrons" {
                        "active"
                    } else {
                        "all"
                    };
                    let mut tile =
                        DashboardTile::new(format!("overview-{source}"), *source, *title, scope);
                    tile.width = if i < 2 { "medium" } else { "small" }.into();
                    tile
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tile_json() -> Value {
        serde_json::to_value(DashboardTile::new("t", "hosts", "T", "all")).unwrap()
    }

    /// A store written before the layout setting opens, and its Repos tiles
    /// read as Cards — the default every new tile gets too.
    #[test]
    fn a_tile_without_repo_layout_reads_cards() {
        let mut raw =
            serde_json::to_value(DashboardTile::new("r", "ghWorkflows", "R", "all")).unwrap();
        raw.as_object_mut().unwrap().remove("repoLayout");
        let tile: DashboardTile = serde_json::from_value(raw).unwrap();
        assert_eq!(tile.repo_layout, "cards");
        assert_eq!(
            DashboardTile::new("h", "hosts", "H", "all").repo_layout,
            "cards"
        );
    }

    /// What a minimized owner shows: a store from before the setting, and one
    /// edited by hand to a word nothing knows, both read as the default.
    #[test]
    fn minimized_owners_reads_totals_unless_it_says_nothing() {
        let read = |value: Option<Value>| {
            let mut raw = tile_json();
            raw.as_object_mut().unwrap().remove("minimizedOwners");
            if let Some(value) = value {
                raw["minimizedOwners"] = value;
            }
            serde_json::from_value::<DashboardTile>(raw)
                .unwrap()
                .minimized_owners
        };
        assert_eq!(read(None), "totals");
        assert_eq!(read(Some(json!("sideways"))), "totals");
        assert_eq!(read(Some(json!("nothing"))), "nothing");
    }

    fn layout_with(key: &str, value: Value) -> Value {
        let mut tile = tile_json();
        tile[key] = value;
        json!({"revision": 0, "tiles": [tile]})
    }

    /// Walks the list, which drives only the IPC refusal, and checks that each
    /// listed field also clamps on read (its deserialiser reads `spec()`): a
    /// value past the top clamps on read and is refused over IPC, and null
    /// reads as the default on both.
    #[test]
    fn every_listed_field_clamps_on_read_and_is_refused_over_ipc() {
        for field in RANGE_BOUNDED_TILE_FIELDS {
            let f = field.spec();
            let over = u64::from(*f.range.end()) + 1;
            let raw = layout_with(f.key, json!(over));
            let read: DashboardLayout = serde_json::from_value(raw.clone()).unwrap();
            let read_back = serde_json::to_value(&read.tiles[0]).unwrap();
            assert_eq!(read_back[f.key], json!(*f.range.end()), "{} clamps", f.key);
            assert_eq!(
                DashboardLayout::from_ipc_value(raw),
                Err(TileReadError::OutOfRange(field)),
                "{} refused",
                f.key
            );
            for bad in [json!(3.5), json!("2"), json!(-1), json!(100_000)] {
                assert_eq!(
                    DashboardLayout::from_ipc_value(layout_with(f.key, bad.clone())),
                    Err(TileReadError::OutOfRange(field)),
                    "{} = {bad}",
                    f.key
                );
            }
            let null = DashboardLayout::from_ipc_value(layout_with(f.key, Value::Null)).unwrap();
            assert_eq!(
                serde_json::to_value(&null.tiles[0]).unwrap()[f.key],
                json!(f.default)
            );
            for ok in [*f.range.start(), *f.range.end()] {
                assert!(
                    DashboardLayout::from_ipc_value(layout_with(f.key, json!(ok))).is_ok(),
                    "{} = {ok}",
                    f.key
                );
            }
            // An absent key takes serde's `default`, which is the same entry.
            let mut tile = tile_json();
            tile.as_object_mut().unwrap().remove(f.key);
            let absent = DashboardLayout::from_ipc_value(json!({"tiles": [tile]})).unwrap();
            assert_eq!(
                serde_json::to_value(&absent.tiles[0]).unwrap()[f.key],
                json!(f.default),
                "{} absent",
                f.key
            );
        }
    }

    /// A numeric tile field missing from the list would clamp on read and
    /// slip through IPC unrefused. Every tile field that serialises as a
    /// number, or as `null` (an unset `Option<u8>`), must be in
    /// [`RANGE_BOUNDED_TILE_FIELDS`]; a deliberately unbounded one would have
    /// to be exempted here, by name. A field that serialises as absent
    /// (`skip_serializing_if`) is not seen by this probe.
    #[test]
    fn every_numeric_tile_field_is_range_bounded() {
        let listed: Vec<&str> = RANGE_BOUNDED_TILE_FIELDS
            .iter()
            .map(|f| f.spec().key)
            .collect();
        let tile = tile_json();
        for (key, value) in tile.as_object().unwrap() {
            if value.is_number() || value.is_null() {
                assert!(
                    listed.contains(&key.as_str()),
                    "{key} is a number but not in RANGE_BOUNDED_TILE_FIELDS"
                );
            }
        }
        for key in listed {
            assert!(
                tile[key].is_number(),
                "{key} is listed but not a tile number"
            );
        }
    }

    /// A word no picker offers is refused over IPC; `store.json` still reads
    /// it as totals (`minimized_owners_reads_totals_unless_it_says_nothing`).
    #[test]
    fn an_unknown_minimized_owners_word_is_refused_over_ipc() {
        for bad in [json!("Nothing"), json!(""), json!("count"), json!(1)] {
            assert_eq!(
                DashboardLayout::from_ipc_value(layout_with("minimizedOwners", bad.clone())),
                Err(TileReadError::MinimizedOwners),
                "{bad}"
            );
        }
        for ok in [json!("totals"), json!("nothing"), Value::Null] {
            let raw = layout_with("minimizedOwners", ok.clone());
            assert!(DashboardLayout::from_ipc_value(raw).is_ok(), "{ok}");
        }
    }

    #[test]
    fn an_unreadable_payload_is_unreadable_not_out_of_range() {
        assert_eq!(
            DashboardLayout::from_ipc_value(json!({"tiles": [{"id": 1}]})),
            Err(TileReadError::Unreadable)
        );
    }
}
