//! The values a cost read produces. Port of
//! `AzureCostModels`, plus the two cache
//! types from `AzureCostService` (`ExportFingerprint`,
//! `AzureCostFetchResult`).

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::error::AzureCostError;

/// Spend for one grouping key (a resource group, or a `meterCategory`), in USD.
///
/// Resource-group names arrive lowercased — Azure treats them
/// case-insensitively and the export can spell the same group both ways — so
/// the name doubles as a stable identity for a keyed list.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResourceCost {
    pub name: String,
    pub cost: f64,
}

/// Total USD spend on one UTC calendar day (`YYYY-MM-DD`), parsed from the
/// export CSV's `date` (or FOCUS `ChargePeriodStart`) column.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DailyCost {
    pub date: String,
    pub cost: f64,
}

/// One or more export CSV partitions folded together: the total USD, the two
/// breakdowns (sorted by cost descending), and optional daily totals (sorted
/// chronologically). Produced by [`crate::aggregate_cost_csv`] /
/// [`crate::reader::read_export`] and folded into a [`CostSummary`].
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct CostAggregate {
    pub total: f64,
    pub by_resource: Vec<ResourceCost>,
    pub by_type: Vec<ResourceCost>,
    pub by_day: Vec<DailyCost>,
}

/// Month-to-date Azure spend (USD), the prior calendar month's total for a
/// month-over-month reference, the MTD figure projected to a full month, and
/// the top resource groups + resource types.
///
/// Unlike Claude usage (a subscription, so USD is hidden), Azure spend *is* the
/// headline figure — this carries dollars.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CostSummary {
    pub spend_mtd: f64,
    /// Best-effort: a missing or unreadable prior-month export leaves this
    /// `None` rather than failing the whole read. An unreadable one keeps the
    /// figure an earlier read had for the same month, when there is one, and
    /// says why in [`FetchResult::prior_error`].
    ///
    /// `Option` rather than the bare `f64` the original carries
    /// (`AzureCostModels`, which folds a missing export to 0): a real
    /// $0.00 month and "we could not read last month" are different facts, and
    /// the no-fake-numbers rule says the panel must be able to tell them apart.
    /// The renderer paints `None` as an em dash — see
    /// `app/src-tauri/src/azure.rs::stat_row`.
    pub spend_prior_month: Option<f64>,
    /// Computed at fetch time and **frozen** here (see
    /// [`crate::project_monthly_spend`]), so a carried-forward stale snapshot
    /// keeps a correct projection instead of re-extrapolating against a month
    /// it does not cover.
    pub spend_projected: f64,
    pub by_resource: Vec<ResourceCost>,
    pub by_type: Vec<ResourceCost>,
    /// Daily USD totals in ascending `YYYY-MM-DD` order when the export CSV
    /// carried a parseable `date` column; empty when absent (never fabricated).
    pub by_day: Vec<DailyCost>,
    /// Fraction of the current calendar month elapsed at fetch time (`0.0..=1.0`),
    /// frozen alongside [`Self::spend_projected`] so the budget meter's pace tick
    /// stays accurate on a carried-forward snapshot. `None` on a completed-month
    /// fallback (`as_of_month.is_some()`).
    pub month_pace: Option<f64>,
    /// `None` in the normal case — the figures are the current month to date.
    ///
    /// Set to the first instant of the covered month when the read fell back to
    /// the last completed month because the current one has not been exported
    /// yet (the 1st-of-month rollover gap), so the panel can stamp which month
    /// the figures actually cover.
    pub as_of_month: Option<DateTime<Utc>>,
    /// Set only when the whole fetch fails. A missing prior-month export is
    /// best-effort and leaves this `None`, so a partial outage never blanks the
    /// card.
    pub error: Option<String>,
}

/// Identity of the data a summary was built from: the CSV partition paths of
/// the newest run of each export.
///
/// Cost Management writes every run to a fresh timestamped folder, so a changed
/// path set means new data landed. Unchanged, the cheap blob *list* is all a
/// poll needs — no partition bodies, which is the whole point (a poll that
/// re-downloaded every partition every four hours moved ~161 GB/month). The
/// exception is a prior month the last pass could not read
/// ([`FetchResult::prior_error`]), whose own files are tried again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportFingerprint {
    pub mtd: Vec<String>,
    pub prior: Vec<String>,
}

/// A summary plus the fingerprint of the export it came from, so the next poll
/// can compare and skip re-downloading unchanged partitions.
#[derive(Debug, Clone, PartialEq)]
pub struct FetchResult {
    pub summary: CostSummary,
    pub fingerprint: ExportFingerprint,
    /// Why this pass could not read the prior month, when it could not. `None`
    /// when it read, and when no prior-month export exists: that is an absence,
    /// not a failure.
    pub prior_error: Option<AzureCostError>,
}
