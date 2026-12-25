//! The **Azure Cost** panel: month-to-date spend, a month-over-month reference,
//! a projection against an optional budget, and the top resource groups and
//! types.
//!
//! Port of `AzureCostPanel`. The data layer
//! beneath it is [`azurecost`] — including the fingerprint cache that makes an
//! unchanged export cost one blob listing and no partition downloads, unless the
//! last pass could not read the prior month — and this module is the view side, holding to the same rule as every other panel here:
//! **every string and colour the frontend paints is made in Rust.**
//!
//! Unlike the Usage panel, USD *is* the point: this is a bill, not a
//! subscription, so the dollars are the headline rather than something computed
//! and hidden.
//!
//! Two states are easy to conflate and are deliberately kept apart. **No SAS
//! URL** is a setup instruction, muted — nothing is wrong. **A failed read** is
//! red and names the failure. Rendering the first as an error would send an
//! operator hunting a break that does not exist.

pub mod sas;

use chrono::{DateTime, Datelike, Utc};
use serde_json::{json, Value};
use viewmodel::cockpit::PanelKind;
use viewmodel::color;
use viewmodel::freshness::Freshness;

use crate::panel::{
    attributed_status_footer, freshness_payload, progress_bar, status_footer, Configured,
};

/// How long past one whole missed cycle the footer waits before it warns.
///
/// The footer's window used to be the flat `5 * 60 * 60` the original panel
/// passed — 4h of cadence plus this hour, written out as one number. That was
/// right while 4h was a constant and wrong the moment the cadence became the
/// operator's (#300, #301): a 12h cadence would have warned on every healthy
/// read, and a 1h cadence would have sat quiet through five missed ones. What
/// the original number *meant* is the grace, so the grace is what survives here
/// and the window is derived — see [`stale_after_secs`].
pub const STALE_GRACE_SECS: u64 = 60 * 60;

/// The footer's staleness window for a panel polling every `cadence_secs`.
///
/// **Deliberately later than [`Freshness`]'s edge, which is the cadence
/// itself.** The two are different claims: one cycle late means the figure on
/// screen is no longer current, which the panel says by dimming it and dating
/// it; a *warning* means the poller looks stuck, and one late cycle is not yet
/// evidence of that for an export published about once a day. Between the two
/// edges the panel therefore shows a dated, dimmed reading and no warning at
/// all — the state neither field can express on its own.
///
/// At the default 4h cadence this is exactly the 5h the panel has always used.
#[must_use]
pub fn stale_after_secs(cadence_secs: u64) -> u64 {
    cadence_secs.saturating_add(STALE_GRACE_SECS)
}

/// The panel's zero-setup state. An instruction, not a failure.
///
/// Names the storage account, not a SAS: the panel stopped storing a SAS when
/// it learned to mint its own per poll, and this message outlived that change —
/// telling operators to paste a credential the Settings surface no longer has a
/// field for.
pub const UNCONFIGURED_MESSAGE: &str = "Add an Azure storage account in Settings";

/// Configured, with a read in flight and nothing to show yet.
pub const LOADING_MESSAGE: &str = "reading export…";

/// Configured, not loading, no summary and no error — the state that should
/// never last, kept because the original keeps it and a blank card would be worse.
pub const NO_DATA_MESSAGE: &str = "no cost data";

/// Amber at 90% of budget, red at budget. Same thresholds as the Usage panel's
/// Sentry quota bar.
pub(crate) const BUDGET_AMBER_AT: f64 = 0.9;
pub(crate) const BUDGET_RED_AT: f64 = 1.0;

/// How many rows each breakdown column shows — `azurecost::TOP_N`, restated as
/// the *render* cap so a reader of this file can see it, and asserted equal to
/// the crate's in the tests below.
const TOP_ROWS: usize = azurecost::TOP_N;

/// Rendered wherever a figure is not a number. Same em dash as the host card's.
const UNKNOWN: &str = "—";

// MARK: - Formatting

/// USD with a thousands separator and cents, e.g. `$1,234.56`.
///
/// the original builds this with a `NumberFormatter` pinned to `en_US`, so the grouping
/// and the symbol are fixed rather than the viewer's locale — the export is
/// billed in USD and a card that said `1.234,56 €` would be wrong twice. This is
/// that formatter, hand-rolled: the shell has no ICU and does not want one for
/// three digits and a comma.
///
/// A non-finite amount is not a number and renders the em dash. It cannot arise
/// from a real export, but `$NaN` on the headline would be worse than admitting
/// it.
#[must_use]
pub fn usd(amount: f64) -> String {
    if !amount.is_finite() {
        return UNKNOWN.to_owned();
    }
    // `{:.2}` rather than `(x * 100.0).round()`: Rust's float formatting rounds
    // half to **even**, which is `NumberFormatter`'s default and therefore what
    // the original panel shows. `f64::round` is half-away-from-zero and would
    // disagree by a cent on every exact half-cent. Only the integer part is
    // regrouped below; the two decimals come out of the formatter already.
    let rendered = format!("{:.2}", amount.abs());
    let (whole, cents) = rendered
        .split_once('.')
        .unwrap_or((rendered.as_str(), "00"));
    let sign = if amount < 0.0 { "-" } else { "" };
    format!("{sign}${}.{cents}", group_thousands(whole))
}

/// `1234567` -> `1,234,567`.
pub(crate) fn group_thousands(digits: &str) -> String {
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Month names in UTC and English, matching the original formatter's
/// `TimeZone(identifier: "UTC")` + `Locale(identifier: "en_US")`.
///
/// A table rather than a `strftime` directive because the export's month math is
/// UTC arithmetic and the panel must read the same on every machine — a
/// locale-sensitive formatter is one build flag away from stamping "juin" on an
/// Azure bill.
pub(crate) const MONTHS_LONG: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The `MMM` forms, for the trailing label where space is tight.
pub(crate) const MONTHS_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[must_use]
pub fn month_long(at: DateTime<Utc>) -> &'static str {
    MONTHS_LONG[(at.month0() as usize).min(11)]
}

#[must_use]
pub fn month_short(at: DateTime<Utc>) -> &'static str {
    MONTHS_SHORT[(at.month0() as usize).min(11)]
}

// MARK: - State

/// Everything the panel renders from, plus the cache the reader needs.
#[derive(Debug, Default)]
pub struct AzureState {
    /// Whether the export's address is configured — a storage account and a
    /// container. [`Absent`](Configured::Absent) is the setup state, not a
    /// failure. (Named `sas` for the credential this panel used to store; it
    /// mints a short-lived one per poll now and keeps nothing.)
    ///
    /// Three states rather than a `bool`: this defaulted to `false`, and the
    /// ladder in [`view`] reads "not configured" before it reads `loading`, so
    /// the panel opened on *"Add an Azure Cost SAS URL in Settings"* at a
    /// machine whose SAS was fine — and `loading: true`, set right below, was
    /// unreachable until the first poll had already begun.
    sas: Configured,
    /// The last successful read. Retained through a failure — a daily export
    /// carried forward with its age in the footer beats a blank card.
    summary: Option<azurecost::CostSummary>,
    last_updated: Option<u64>,
    last_error: Option<String>,
    /// True from startup (or from a newly-saved SAS) until the first read
    /// settles — what separates [`LOADING_MESSAGE`] from [`NO_DATA_MESSAGE`].
    loading: bool,
    /// The last successful fetch *with* its fingerprint. Handed back to
    /// [`azurecost::fetch_summary`] so an unchanged export downloads not one
    /// partition body, the prior month's aside when it was not read last time.
    cache: Option<azurecost::FetchResult>,
    /// The storage account and container the retained figures came from.
    source: Option<(String, String)>,
}

impl AzureState {
    #[must_use]
    pub fn new() -> Self {
        AzureState {
            loading: true,
            ..AzureState::default()
        }
    }

    /// A pass read the credential store and found no SAS URL. Everything is
    /// dropped so a stale figure cannot sit behind the setup message and
    /// reappear the moment a *different* SAS is pasted in.
    pub fn unconfigure(&mut self) {
        *self = AzureState {
            sas: Configured::Absent,
            ..AzureState::default()
        };
    }

    /// What the last read left, for Settings: `None` unless a pass found the
    /// export's address configured.
    #[must_use]
    pub fn last_read(&self) -> Option<crate::settings::PartRead> {
        if !self.sas.is_present() {
            return None;
        }
        crate::settings::PartRead::recorded(self.last_updated, self.last_error.clone())
    }

    /// A pass is starting on this export: the last successful fetch, for its
    /// cache check.
    ///
    /// A different export than the retained figures came from drops them, the
    /// cache included: every account lays its export out the same way, so
    /// nothing in them says whose they are. One method, so no caller can take
    /// the cached fetch without that check.
    pub fn begin(&mut self, account: &str, container: &str) -> Option<azurecost::FetchResult> {
        let source = (account.to_owned(), container.to_owned());
        if self.source.as_ref().is_some_and(|kept| *kept != source) {
            *self = AzureState::new();
        }
        self.source = Some(source);
        self.sas = Configured::Present;
        if self.summary.is_none() {
            self.loading = true;
        }
        self.cache.clone()
    }

    pub fn succeeded(&mut self, result: azurecost::FetchResult, at: u64) {
        self.sas = Configured::Present;
        self.summary = Some(result.summary.clone());
        self.cache = Some(result);
        self.last_updated = Some(at);
        self.last_error = None;
        self.loading = false;
    }

    pub fn failed(&mut self, error: String) {
        self.sas = Configured::Present;
        self.last_error = Some(error);
        self.loading = false;
    }

    /// Whether the panel has ever completed a read. Drives the poll loop's
    /// cadence: until the first success it retries far sooner than the export's
    /// own 4h rhythm, so a launch with the network still coming up does not
    /// leave a red card on screen until teatime.
    #[must_use]
    pub fn has_succeeded(&self) -> bool {
        self.last_updated.is_some()
    }
}

// MARK: - View

/// A `LABEL … $value` row (PRIOR MONTH, PROJECTED).
///
/// `None` is the em dash, not `$0.00`. the original's panel renders a missing
/// prior-month export as a real-looking `$0.00` (`AzureCostPanel` over
/// a non-optional `spendPriorMonth`); the port diverges deliberately because the
/// no-fake-numbers rule outranks bug-for-bug parity — a month that genuinely
/// cost nothing and a month nobody could read must not print the same string.
fn stat_row(label: &str, amount: Option<f64>) -> Value {
    json!({
        "label": label,
        "value": amount.map_or_else(|| UNKNOWN.to_owned(), usd),
        "valueColor": color::hex(color::INK),
    })
}

/// One titled top-N column.
fn breakdown(title: &str, resources: &[azurecost::ResourceCost]) -> Value {
    json!({
        "title": title,
        "rows": resources
            .iter()
            .take(TOP_ROWS)
            .map(|resource| json!({
                "name": resource.name,
                "value": usd(resource.cost),
                "dotColor": color::hex(color::GREEN_DIM),
            }))
            .collect::<Vec<_>>(),
    })
}

/// The panel payload.
///
/// `budget` is the store's `azure_monthly_budget_usd`, read at render time
/// rather than captured by the poller: it is a local number no fetch is involved
/// in, so changing it must repaint the bar now, not on the next four-hour cycle.
///
/// `cadence_secs` is the operator's cadence for this panel (#300, #301), and is what
/// both staleness judgements are measured against: [`Freshness`] classifies the
/// reading at exactly one cycle, and the footer warns one [`STALE_GRACE_SECS`]
/// after that. It is passed in rather than read here for the same reason
/// `budget` is — this module is a view over values, and the store lives on the
/// other side of the shell.
#[must_use]
pub fn view(state: &AzureState, budget: f64, cadence_secs: u64, now: u64) -> Value {
    let kind = PanelKind::AzureCost;
    // The age of the figure this payload paints, which is the age of the last
    // *success* — the same clock the footer's `last ok` promises about, asked a
    // different question. `None` (nothing ever read) is `Unknown`, never a zero.
    let freshness = Freshness::classify(
        state.last_updated.map(|at| now.saturating_sub(at)),
        cadence_secs,
    );
    let mut payload = json!({
        "id": kind.id(),
        "title": kind.title(),
        "trailing": "",
        "message": Value::Null,
        "headline": Value::Null,
        "stats": Value::Array(vec![]),
        "budget": Value::Null,
        "priorComparison": Value::Null,
        "dailyTrend": Value::Null,
        "breakdowns": Value::Array(vec![]),
        "footer": Value::Null,
        // How old the headline is, beside — never inside — the footer above.
        // Published in every state, including the message states, where it is
        // the `unknown` that says there is no reading rather than a fresh one.
        "freshness": freshness_payload(freshness),
        // Published for the frontend's refresh cadence: it polls faster while a
        // panel is still filling in. Nothing is known until a pass has read the
        // credential store, and a configured panel is loading until its first
        // read settles either way.
        "loading": state.sas.is_unknown() || (state.loading && state.last_error.is_none()),
    });

    // the original's ladder, in the original's order. The unconfigured branch comes first so a
    // machine with no SAS never reports an error it has no way to have had —
    // but only `Absent` may take it. `Unknown` is the frame before any pass has
    // read the store, and it used to fall in here and tell an operator whose
    // SAS was fine to go and paste one.
    let Some(summary) = state.summary.as_ref().filter(|_| state.sas.is_present()) else {
        payload["message"] = match (state.sas, state.last_error.as_deref()) {
            (Configured::Unknown, _) => json!({
                "text": LOADING_MESSAGE,
                "color": color::hex(color::MUTED),
            }),
            (Configured::Absent, _) => json!({
                "text": UNCONFIGURED_MESSAGE,
                "color": color::hex(color::MUTED),
            }),
            // Red, and the failure named: this one *is* broken.
            (Configured::Present, Some(error)) => json!({
                "text": error,
                "color": color::hex(color::RED),
            }),
            (Configured::Present, None) => json!({
                "text": if state.loading { LOADING_MESSAGE } else { NO_DATA_MESSAGE },
                "color": color::hex(color::MUTED),
            }),
        };
        return payload;
    };

    // "month-to-date" in the normal case; when the read fell back to the last
    // completed month (the 1st-of-month rollover gap) the caption stamps which
    // month the figures cover, in amber, because the headline is then NOT what a
    // reader would assume it is.
    let (caption, caption_color) = match summary.as_of_month {
        None => ("month-to-date".to_owned(), color::MUTED),
        Some(month) => (
            format!("{} · this month pending", month_long(month)),
            color::AMBER,
        ),
    };

    payload["trailing"] = json!(match summary.as_of_month {
        None => format!("{} MTD", usd(summary.spend_mtd)),
        Some(month) => format!("{} · {}", usd(summary.spend_mtd), month_short(month)),
    });
    payload["headline"] = json!({
        "value": usd(summary.spend_mtd),
        // Dimmed once the reading is older than one cycle. The figure is real
        // and stays on the card — a daily export carried forward is worth
        // looking at — but it must not be painted in the same green as a
        // current one, which is the "day-old figure rendering identically to a
        // live one" failure `Freshness` exists to mark. The colour is decided
        // here rather than by a rule in the frontend, like every other colour
        // this panel paints.
        "valueColor": color::hex(if freshness.is_live() { color::GREEN } else { color::GREEN_DIM }),
        "caption": caption,
        "captionColor": color::hex(caption_color),
    });
    payload["stats"] = json!([
        stat_row("PRIOR MONTH", summary.spend_prior_month),
        stat_row("PROJECTED", Some(summary.spend_projected)),
    ]);

    // No budget set means no bar — not a bar against a defaulted zero, which
    // would divide by it and read permanently red.
    if budget > 0.0 {
        let projected_bar = progress_bar(
            summary.spend_projected / budget,
            BUDGET_AMBER_AT,
            BUDGET_RED_AT,
        );
        let mtd_fraction = (summary.spend_mtd / budget).clamp(0.0, 1.0);
        let pace = summary.month_pace.map(|p| p.clamp(0.0, 1.0));
        let pace_note = match pace {
            Some(p) => format!(
                "Projected {} against {} budget · {}% through month",
                usd(summary.spend_projected),
                usd(budget),
                (p * 100.0).round() as u64,
            ),
            None => format!(
                "Projected {} against {} budget",
                usd(summary.spend_projected),
                usd(budget),
            ),
        };
        payload["budget"] = json!({
            "label": "PROJECTED VS BUDGET",
            "value": format!("{} / {}", usd(summary.spend_projected), usd(budget)),
            "valueColor": color::hex(color::MUTED),
            "bar": projected_bar,
            "mtdLabel": "Budget",
            "mtdValue": format!("{} / {}", usd(summary.spend_mtd), usd(budget)),
            "mtdBar": {
                "fraction": mtd_fraction,
                "color": projected_bar["color"],
                "pace": pace,
                "note": pace_note,
            },
        });
    } else if let Some(prior) = summary.spend_prior_month.filter(|&p| p > 0.0) {
        let mtd_fraction = (summary.spend_mtd / prior).clamp(0.0, 1.0);
        let pace = summary.month_pace.map(|p| p.clamp(0.0, 1.0));
        let bar_color = color::hex(if summary.spend_projected > prior * 1.15 {
            color::AMBER
        } else if freshness.is_live() {
            color::GREEN
        } else {
            color::GREEN_DIM
        });
        payload["priorComparison"] = json!({
            "label": "vs Prior month",
            "value": format!("{} / {}", usd(summary.spend_mtd), usd(prior)),
            "fraction": mtd_fraction,
            "color": bar_color,
            "pace": pace,
            "note": format!("Projected {} vs {} prior month", usd(summary.spend_projected), usd(prior)),
        });
    }

    if summary.by_day.len() >= 2 {
        let points: Vec<f64> = summary.by_day.iter().map(|d| d.cost.max(0.0)).collect();
        let dates: Vec<&str> = summary.by_day.iter().map(|d| d.date.as_str()).collect();
        let days = points.len();
        let sum: f64 = summary.by_day.iter().map(|d| d.cost).sum();
        let avg = sum / days as f64;
        let peak = points.iter().copied().fold(0.0_f64, f64::max);
        let series_color = color::hex(if freshness.is_live() {
            color::CPU
        } else {
            color::MUTED
        });
        payload["dailyTrend"] = json!({
            "label": "DAILY SPEND",
            "points": points,
            "dates": dates,
            "days": days,
            "max": peak,
            "avg": avg,
            "avgLabel": format!("{}/d", usd(avg)),
            "maxLabel": usd(peak),
            "caption": format!("Daily · {}d · avg {}/d · peak {}", days, usd(avg), usd(peak)),
            "color": series_color,
        });
    }

    let mut breakdowns: Vec<Value> = Vec::new();
    if !summary.by_resource.is_empty() {
        breakdowns.push(breakdown("TOP RESOURCE GROUPS", &summary.by_resource));
    }
    if !summary.by_type.is_empty() {
        breakdowns.push(breakdown("TOP RESOURCE TYPES", &summary.by_type));
    }
    payload["breakdowns"] = json!(breakdowns);

    payload["footer"] = status_footer(
        state.last_updated,
        state.last_error.as_deref(),
        now,
        stale_after_secs(cadence_secs),
    );
    // The month to date read and the prior month did not. No "last ok" clock:
    // the only one kept is the whole read's, and that read succeeded.
    if payload["footer"].is_null() {
        let prior_error = state.cache.as_ref().and_then(|c| c.prior_error.as_ref());
        payload["footer"] = attributed_status_footer(
            "prior month",
            None,
            prior_error
                .map(azurecost::AzureCostError::user_message)
                .as_deref(),
            now,
            0,
        );
    }
    payload
}

// MARK: - Fixtures

/// Which rendering `--dump-azure` should produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fixture {
    /// A normal month: headline, both breakdowns, a budget bar past amber.
    Measured,
    /// The 1st-of-month rollover gap — figures cover the last completed month,
    /// and the caption says so in amber.
    Fallback,
    /// A failed read, red, with the failure named.
    Failed,
    /// No SAS URL at all — the setup instruction.
    Unconfigured,
}

/// A hand-made state for the offline fixtures — hand-made for the same reason
/// the other panels' are: a rollover gap and an expired SAS cannot be produced
/// on demand by whichever machine runs the dump.
#[must_use]
pub fn fixture_state(kind: Fixture, at: u64) -> AzureState {
    let mut state = AzureState::new();
    let costs = |pairs: &[(&str, f64)]| {
        pairs
            .iter()
            .map(|(name, cost)| azurecost::ResourceCost {
                name: (*name).to_owned(),
                cost: *cost,
            })
            .collect::<Vec<_>>()
    };
    let summary = azurecost::CostSummary {
        spend_mtd: 1_284.55,
        spend_prior_month: Some(2_011.40),
        spend_projected: 1_942.18,
        by_resource: costs(&[
            ("rg-platform", 612.10),
            ("rg-gadget", 388.44),
            ("rg-pipe-fitting", 141.02),
            ("rg-shared", 92.80),
            ("rg-scratch", 40.19),
            ("rg-sixth-never-rendered", 9.99),
        ]),
        by_type: costs(&[
            ("Virtual Machines", 701.25),
            ("Storage", 244.60),
            ("Azure Database for PostgreSQL", 180.00),
            ("Bandwidth", 96.70),
            ("Container Apps", 62.00),
        ]),
        by_day: [
            ("2026-06-01", 61.20),
            ("2026-06-02", 64.80),
            ("2026-06-03", 58.10),
            ("2026-06-04", 71.40),
            ("2026-06-05", 66.30),
            ("2026-06-06", 54.90),
            ("2026-06-07", 52.40),
            ("2026-06-08", 68.50),
            ("2026-06-09", 74.20),
            ("2026-06-10", 63.15),
            ("2026-06-11", 65.40),
            ("2026-06-12", 79.80),
            ("2026-06-13", 59.10),
            ("2026-06-14", 57.30),
            ("2026-06-15", 69.90),
            ("2026-06-16", 72.10),
            ("2026-06-17", 64.00),
            ("2026-06-18", 62.50),
            ("2026-06-19", 60.40),
            ("2026-06-20", 59.10),
        ]
        .into_iter()
        .map(|(date, cost)| azurecost::DailyCost {
            date: date.to_owned(),
            cost,
        })
        .collect(),
        month_pace: Some(20.0 / 30.0),
        as_of_month: None,
        error: None,
    };

    match kind {
        Fixture::Unconfigured => state.unconfigure(),
        Fixture::Measured => state.succeeded(
            azurecost::FetchResult {
                summary,
                fingerprint: azurecost::ExportFingerprint::default(),
                prior_error: None,
            },
            at,
        ),
        Fixture::Fallback => {
            let month = DateTime::from_timestamp(1_780_272_000, 0).expect("2026-06-01T00:00:00Z");
            state.succeeded(
                azurecost::FetchResult {
                    summary: azurecost::CostSummary {
                        month_pace: None,
                        as_of_month: Some(month),
                        ..summary
                    },
                    fingerprint: azurecost::ExportFingerprint::default(),
                    prior_error: None,
                },
                at,
            );
        }
        Fixture::Failed => state.failed(
            azurecost::AzureCostError::Http {
                status: 403,
                body: None,
            }
            .user_message(),
        ),
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_700_000_000;
    const BUDGET: f64 = 2_000.0;
    /// The store's default cadence for this panel — what an unconfigured store
    /// polls at, and therefore what the pre-#300 constants describe.
    const CADENCE: u64 = 4 * 3_600;

    fn measured() -> AzureState {
        fixture_state(Fixture::Measured, NOW)
    }

    /// A payload whose last **successful** read landed `measured_secs_ago`
    /// before [`NOW`], rendered at `NOW` for a panel polling every
    /// `cadence_secs`. `None` is a panel that has never read the export at all —
    /// which is not an age of zero and must not classify as one.
    fn azure_payload_with_age(measured_secs_ago: Option<u64>, cadence_secs: u64) -> Value {
        let state = match measured_secs_ago {
            Some(age) => fixture_state(Fixture::Measured, NOW - age),
            None => AzureState::new(),
        };
        view(&state, BUDGET, cadence_secs, NOW)
    }

    // MARK: formatting

    #[test]
    fn money_carries_a_thousands_separator_and_always_two_decimals() {
        assert_eq!(usd(0.0), "$0.00");
        assert_eq!(usd(9.5), "$9.50");
        assert_eq!(usd(999.999), "$1,000.00");
        assert_eq!(usd(1_234.56), "$1,234.56");
        assert_eq!(usd(1_284.554), "$1,284.55");
        assert_eq!(usd(1_000_000.0), "$1,000,000.00");
    }

    /// A credit note is a real thing on an Azure bill and must not render as a
    /// charge.
    #[test]
    fn a_negative_amount_keeps_its_sign_outside_the_symbol() {
        assert_eq!(usd(-1_234.56), "-$1,234.56");
    }

    #[test]
    fn a_non_finite_amount_renders_the_em_dash_rather_than_nan() {
        assert_eq!(usd(f64::NAN), UNKNOWN);
        assert_eq!(usd(f64::INFINITY), UNKNOWN);
    }

    /// `NumberFormatter` rounds half to **even** by default, so `$0.125` is
    /// `$0.12` and `$0.135` is `$0.14`. `f64::round` would give `$0.13` for the
    /// first — a cent's disagreement with the original panel on the same export.
    #[test]
    fn cents_round_half_to_even_like_the_original_formatter() {
        assert_eq!(usd(0.125), "$0.12");
        assert_eq!(usd(0.135), "$0.14");
        assert_eq!(usd(2.675), "$2.67", "the classic binary-float half-cent");
    }

    #[test]
    fn month_names_are_utc_and_english_in_both_widths() {
        let june = DateTime::from_timestamp(1_780_272_000, 0).expect("2026-06-01T00:00:00Z");
        assert_eq!(month_long(june), "June");
        assert_eq!(month_short(june), "Jun");
    }

    // MARK: the state ladder

    #[test]
    fn with_no_sas_url_the_panel_asks_for_one_in_muted_text() {
        let payload = view(
            &fixture_state(Fixture::Unconfigured, NOW),
            BUDGET,
            CADENCE,
            NOW,
        );
        assert_eq!(payload["message"]["text"], UNCONFIGURED_MESSAGE);
        assert_eq!(payload["message"]["color"], color::hex(color::MUTED));
        assert!(payload["headline"].is_null());
        assert_eq!(payload["trailing"], "", "no figure means no trailing claim");
    }

    #[test]
    fn a_configured_panel_with_no_read_yet_says_it_is_reading() {
        let mut state = AzureState::new();
        state.begin("acmestorage", "cost-exports");
        assert_eq!(
            view(&state, BUDGET, CADENCE, NOW)["message"]["text"],
            LOADING_MESSAGE
        );

        state.failed("boom".to_owned());
        state.last_error = None;
        assert_eq!(
            view(&state, BUDGET, CADENCE, NOW)["message"]["text"],
            NO_DATA_MESSAGE
        );
    }

    /// A failure with nothing to fall back on is red and names itself — the one
    /// state that must not be confused with "not set up yet".
    #[test]
    fn a_failed_read_with_no_prior_summary_is_red_and_named() {
        let payload = view(&fixture_state(Fixture::Failed, NOW), BUDGET, CADENCE, NOW);
        assert_eq!(
            payload["message"]["text"],
            "SAS expired or invalid — paste a new one in Settings"
        );
        assert_eq!(payload["message"]["color"], color::hex(color::RED));
    }

    /// A failure *with* a prior summary keeps the card and moves the reason to
    /// the footer: a daily export carried forward is still worth looking at.
    #[test]
    fn a_failed_read_after_a_good_one_keeps_the_card_and_dates_it() {
        let mut state = measured();
        state.failed("Blob request failed (HTTP 500)".to_owned());
        let payload = view(&state, BUDGET, CADENCE, NOW + 3_600);
        assert!(payload["message"].is_null());
        assert_eq!(payload["headline"]["value"], "$1,284.55");
        assert_eq!(
            payload["footer"]["text"],
            "⚠ Blob request failed (HTTP 500) · last ok 1h ago"
        );
    }

    /// A keychain that will not answer is not a user who has not set up Azure.
    /// Reading it as one paints the setup instruction over a working
    /// configuration — and drops the fingerprint cache, so the next good read
    /// re-downloads every partition the cache exists to avoid.
    #[test]
    fn a_failed_mint_keeps_the_card_and_the_cache() {
        let mut state = measured();
        state.failed("Azure CLI could not mint a SAS: Please run 'az login'".to_owned());

        let payload = view(&state, BUDGET, CADENCE, NOW + 60);
        assert!(payload["message"].is_null(), "the card stays up");
        assert_eq!(payload["headline"]["value"], "$1,284.55");
        assert_eq!(
            payload["footer"]["text"],
            "⚠ Azure CLI could not mint a SAS: Please run 'az login' · last ok 1m ago"
        );
        assert!(state.cache.is_some(), "the fingerprint cache survives");
    }

    /// The reported bug. A fresh panel has not read the credential store, so it
    /// cannot know there is no SAS URL in it — and it used to say so anyway, on
    /// every launch, at a machine where the SAS was fine. `loading: true` was
    /// already set here; the `configured == false` arm above it won.
    #[test]
    fn the_panel_says_it_is_reading_before_it_has_looked_for_a_sas() {
        let payload = view(&AzureState::new(), BUDGET, CADENCE, NOW);
        assert_eq!(payload["message"]["text"], LOADING_MESSAGE);
        assert_eq!(payload["message"]["color"], color::hex(color::MUTED));
        assert_eq!(payload["loading"], true);
        assert!(payload["headline"].is_null());
        assert!(payload["footer"].is_null(), "nothing to be stale yet");
    }

    /// …and the setup instruction still belongs to the pass that earned it.
    #[test]
    fn the_panel_asks_for_a_sas_once_a_pass_finds_none() {
        let mut state = AzureState::new();
        state.unconfigure();
        let payload = view(&state, BUDGET, CADENCE, NOW);
        assert_eq!(payload["message"]["text"], UNCONFIGURED_MESSAGE);
        assert_eq!(payload["loading"], false, "we looked; this is not loading");
    }

    /// The 4h poll only earns its cadence once it has something to show. Until
    /// then `azure_loop` retries in a minute, so a launch with the network still
    /// coming up is not red until teatime.
    #[test]
    fn the_panel_reports_whether_it_has_ever_read_the_export() {
        let mut state = AzureState::new();
        assert!(!state.has_succeeded());
        state.failed("unreachable".to_owned());
        assert!(!state.has_succeeded(), "a failure is not a reading");
        assert!(measured().has_succeeded());
    }

    // MARK: content

    #[test]
    fn the_headline_is_month_to_date_spend_with_a_muted_caption() {
        let payload = view(&measured(), BUDGET, CADENCE, NOW);
        assert_eq!(payload["headline"]["value"], "$1,284.55");
        assert_eq!(payload["headline"]["valueColor"], color::hex(color::GREEN));
        assert_eq!(payload["headline"]["caption"], "month-to-date");
        assert_eq!(
            payload["headline"]["captionColor"],
            color::hex(color::MUTED)
        );
        assert_eq!(payload["trailing"], "$1,284.55 MTD");
    }

    /// The rollover gap: the figures are last month's, so the caption says
    /// which month and turns amber, and the trailing label stamps it too.
    #[test]
    fn a_fallback_month_is_stamped_in_amber_on_both_the_caption_and_the_trailing() {
        let payload = view(&fixture_state(Fixture::Fallback, NOW), BUDGET, CADENCE, NOW);
        assert_eq!(payload["headline"]["caption"], "June · this month pending");
        assert_eq!(
            payload["headline"]["captionColor"],
            color::hex(color::AMBER)
        );
        assert_eq!(payload["trailing"], "$1,284.55 · Jun");
    }

    #[test]
    fn the_two_stat_rows_are_prior_month_and_projected() {
        let payload = view(&measured(), BUDGET, CADENCE, NOW);
        let stats = payload["stats"].as_array().unwrap();
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0]["label"], "PRIOR MONTH");
        assert_eq!(stats[0]["value"], "$2,011.40");
        assert_eq!(stats[1]["label"], "PROJECTED");
        assert_eq!(stats[1]["value"], "$1,942.18");
    }

    /// The no-fake-numbers rule at its sharpest: a month nobody could read must
    /// not print the same string as a month that genuinely cost nothing. The
    /// crate keeps them apart as `None` vs `Some(0.0)` and the row must too.
    #[test]
    fn an_unreadable_prior_month_renders_the_em_dash_not_a_zero() {
        let mut state = measured();
        if let Some(summary) = state.summary.as_mut() {
            summary.spend_prior_month = None;
        }
        let payload = view(&state, BUDGET, CADENCE, NOW);
        let stats = payload["stats"].as_array().unwrap();
        assert_eq!(stats[0]["label"], "PRIOR MONTH");
        assert_eq!(stats[0]["value"], UNKNOWN);
        assert_eq!(
            stats[1]["value"], "$1,942.18",
            "an unknown prior month must not disturb the projection"
        );
    }

    /// A dash with no reason sends the operator looking for the break. A failed
    /// pass outranks it: that warning covers the whole reading.
    #[test]
    fn a_prior_month_that_could_not_be_read_says_why() {
        let mut state = measured();
        assert!(view(&state, BUDGET, CADENCE, NOW)["footer"].is_null());

        let error = azurecost::AzureCostError::Unreachable("reset".to_owned());
        let reason = error.user_message();
        state.cache.as_mut().expect("a read succeeded").prior_error = Some(error);
        assert_eq!(
            view(&state, BUDGET, CADENCE, NOW)["footer"]["text"],
            format!("⚠ prior month: {reason}")
        );

        state.failed("the whole read failed".to_owned());
        let footer = view(&state, BUDGET, CADENCE, NOW)["footer"]["text"].clone();
        assert!(footer
            .as_str()
            .unwrap()
            .starts_with("⚠ the whole read failed"));
    }

    /// Without this, one account's prior month could be kept beside another's
    /// spend.
    #[test]
    fn a_different_export_drops_the_figures_and_the_same_one_keeps_them() {
        let read = measured().cache.expect("the fixture has read");
        let mut state = AzureState::new();
        assert!(state.begin("acmestorage", "cost-exports").is_none());
        state.succeeded(read.clone(), NOW);
        assert_eq!(
            state.begin("acmestorage", "cost-exports"),
            Some(read.clone())
        );

        for (account, container) in [("otherstorage", "cost-exports"), ("otherstorage", "costs")] {
            assert!(state.begin(account, container).is_none());
            assert!(!state.has_succeeded());
            state.succeeded(read.clone(), NOW);
        }
    }

    /// The other half of the same distinction: a real $0.00 month still prints
    /// a real $0.00, so the em dash above is carrying information rather than
    /// swallowing the low end of the range.
    #[test]
    fn a_genuinely_zero_prior_month_still_renders_as_money() {
        let mut state = measured();
        if let Some(summary) = state.summary.as_mut() {
            summary.spend_prior_month = Some(0.0);
        }
        let payload = view(&state, BUDGET, CADENCE, NOW);
        assert_eq!(payload["stats"][0]["value"], "$0.00");
    }

    #[test]
    fn each_breakdown_column_shows_at_most_five_rows() {
        let payload = view(&measured(), BUDGET, CADENCE, NOW);
        let columns = payload["breakdowns"].as_array().unwrap();
        assert_eq!(columns.len(), 2);
        assert_eq!(columns[0]["title"], "TOP RESOURCE GROUPS");
        assert_eq!(columns[0]["rows"].as_array().unwrap().len(), TOP_ROWS);
        assert_eq!(columns[0]["rows"][0]["name"], "rg-platform");
        assert_eq!(columns[0]["rows"][0]["value"], "$612.10");
        assert_eq!(columns[1]["title"], "TOP RESOURCE TYPES");
        assert_eq!(TOP_ROWS, 5, "the render cap is the reader's own TOP_N");
    }

    #[test]
    fn an_empty_breakdown_renders_no_column_rather_than_an_empty_one() {
        let mut state = measured();
        if let Some(summary) = state.summary.as_mut() {
            summary.by_type.clear();
        }
        let payload = view(&state, BUDGET, CADENCE, NOW);
        let columns = payload["breakdowns"].as_array().unwrap();
        assert_eq!(columns.len(), 1);
        assert_eq!(columns[0]["title"], "TOP RESOURCE GROUPS");
    }

    // MARK: the budget bar

    #[test]
    fn no_budget_means_no_bar() {
        assert!(view(&measured(), 0.0, CADENCE, NOW)["budget"].is_null());
        assert!(view(&measured(), -1.0, CADENCE, NOW)["budget"].is_null());
    }

    #[test]
    fn the_budget_bar_pairs_projected_with_budget_and_ambers_at_ninety_percent() {
        let payload = view(&measured(), BUDGET, CADENCE, NOW);
        assert_eq!(payload["budget"]["label"], "PROJECTED VS BUDGET");
        assert_eq!(payload["budget"]["value"], "$1,942.18 / $2,000.00");
        // 1942.18 / 2000 = 0.971
        assert_eq!(payload["budget"]["bar"]["color"], color::hex(color::AMBER));

        let payload = view(&measured(), 1_000.0, CADENCE, NOW);
        assert_eq!(payload["budget"]["bar"]["fraction"], 1.0);
        assert_eq!(payload["budget"]["bar"]["color"], color::hex(color::RED));
    }

    // MARK: staleness + the fixtures

    #[test]
    fn staleness_is_measured_against_the_four_hour_cadence_not_a_panel_default() {
        // 4h is one cycle: fine. 5h is a missed one plus an hour: not.
        assert!(view(&measured(), BUDGET, CADENCE, NOW + 4 * 3_600)["footer"].is_null());
        assert_eq!(
            view(&measured(), BUDGET, CADENCE, NOW + 5 * 3_600 + 60)["footer"]["text"],
            "⚠ stale · updated 5h ago"
        );
    }

    /// The window the footer warns at is one grace hour past **the operator's**
    /// cadence, not the 4h one that used to be a constant. A store polling every
    /// 12h would otherwise have warned on every single healthy read.
    #[test]
    fn the_footers_window_follows_the_cadence_it_was_given() {
        assert_eq!(stale_after_secs(CADENCE), 5 * 3_600, "the historic 5h");
        assert_eq!(stale_after_secs(12 * 3_600), 13 * 3_600);

        let twelve_hourly = |now| view(&measured(), BUDGET, 12 * 3_600, now);
        assert!(
            twelve_hourly(NOW + 13 * 3_600)["footer"].is_null(),
            "one whole cycle plus the grace hour is not yet a warning"
        );
        assert_eq!(
            twelve_hourly(NOW + 13 * 3_600 + 1)["footer"]["text"],
            "⚠ stale · updated 13h ago"
        );
    }

    // MARK: freshness — how old the figure is, which is NOT the footer

    /// The bug this panel had: a reading measured most of a day ago rendered in
    /// exactly the type and colour of one measured minutes ago.
    #[test]
    fn a_stale_azure_reading_is_marked_and_not_formatted_as_current() {
        let payload = azure_payload_with_age(Some(23 * 3600), 4 * 3600);
        assert_eq!(payload["freshness"]["state"], serde_json::json!("stale"));
        assert!(payload["freshness"]["measured_secs_ago"].as_u64().unwrap() > 4 * 3600);
    }

    #[test]
    fn a_fresh_azure_reading_is_live() {
        assert_eq!(
            azure_payload_with_age(Some(600), 4 * 3600)["freshness"]["state"],
            serde_json::json!("live")
        );
    }

    #[test]
    fn a_never_read_azure_panel_is_unknown_not_stale() {
        assert_eq!(
            azure_payload_with_age(None, 4 * 3600)["freshness"]["state"],
            serde_json::json!("unknown")
        );
    }

    /// The mark itself, in the two places a reader meets it: the headline is no
    /// longer painted in the live green, and the payload carries a dated line to
    /// put beside it.
    #[test]
    fn a_stale_reading_is_dimmed_and_dated_while_a_live_one_is_neither() {
        let stale = azure_payload_with_age(Some(23 * 3_600), CADENCE);
        assert_eq!(stale["freshness"]["text"], "as of 23h ago");
        assert_eq!(stale["freshness"]["color"], color::hex(color::AMBER));
        assert_eq!(
            stale["headline"]["valueColor"],
            color::hex(color::GREEN_DIM)
        );
        assert_eq!(
            stale["headline"]["value"], "$1,284.55",
            "the figure is real and stays — only the claim about it weakens"
        );

        let live = azure_payload_with_age(Some(600), CADENCE);
        assert!(live["freshness"]["text"].is_null(), "live paints no line");
        assert_eq!(live["headline"]["valueColor"], color::hex(color::GREEN));
    }

    /// **The two clocks stay two fields.** Between one missed cycle and the
    /// footer's grace hour the panel says "this number is from 4h ago" and does
    /// *not* warn — a state neither field can express alone, and the reason
    /// freshness was not folded into `status_footer`.
    #[test]
    fn freshness_marks_a_late_reading_before_the_footer_warns_about_the_poller() {
        let payload = view(&measured(), BUDGET, CADENCE, NOW + CADENCE + 60);
        assert_eq!(payload["freshness"]["state"], "stale");
        assert!(
            payload["footer"].is_null(),
            "one late cycle is not yet evidence of a stuck poller"
        );

        // …and once the poller *is* late, both speak, about different things.
        let payload = view(&measured(), BUDGET, CADENCE, NOW + 6 * 3_600);
        assert_eq!(payload["freshness"]["text"], "as of 6h ago");
        assert_eq!(payload["footer"]["text"], "⚠ stale · updated 6h ago");
    }

    /// A failed read after a good one keeps the last figure on the card, so the
    /// age published for it must be the age of that **success** — the same clock
    /// the footer's `last ok` promises about, never "when we last looked".
    #[test]
    fn the_published_age_is_the_last_success_not_the_last_attempt() {
        let mut state = measured();
        state.failed("Blob request failed (HTTP 500)".to_owned());
        let payload = view(&state, BUDGET, CADENCE, NOW + 6 * 3_600);
        assert_eq!(payload["freshness"]["state"], "stale");
        assert_eq!(payload["freshness"]["measured_secs_ago"], 6 * 3_600);
    }

    /// Every message state — including the one an operator sees at launch —
    /// publishes `unknown`, so nothing downstream can read a missing reading as
    /// a fresh one.
    #[test]
    fn a_panel_with_nothing_to_show_publishes_no_age_at_all() {
        for state in [
            AzureState::new(),
            fixture_state(Fixture::Unconfigured, NOW),
            fixture_state(Fixture::Failed, NOW),
        ] {
            let payload = view(&state, BUDGET, CADENCE, NOW);
            assert_eq!(payload["freshness"]["state"], "unknown");
            assert!(payload["freshness"]["measured_secs_ago"].is_null());
        }
    }

    /// The Playwright suite renders these payloads, so a fixture that lost the
    /// case it claims to exercise would leave that suite green while covering
    /// nothing.
    #[test]
    fn the_fixtures_cover_every_rendering_the_panel_has() {
        let measured = view(&fixture_state(Fixture::Measured, NOW), BUDGET, CADENCE, NOW);
        assert!(measured["message"].is_null());
        assert!(!measured["budget"].is_null(), "only this one has a bar");
        assert_eq!(measured["breakdowns"].as_array().unwrap().len(), 2);
        assert_eq!(measured["headline"]["caption"], "month-to-date");

        let fallback = view(&fixture_state(Fixture::Fallback, NOW), BUDGET, CADENCE, NOW);
        assert_eq!(
            fallback["headline"]["captionColor"],
            color::hex(color::AMBER),
            "the fallback caption is the amber one"
        );

        let failed = view(&fixture_state(Fixture::Failed, NOW), BUDGET, CADENCE, NOW);
        assert_eq!(failed["message"]["color"], color::hex(color::RED));

        let unconfigured = view(
            &fixture_state(Fixture::Unconfigured, NOW),
            BUDGET,
            CADENCE,
            NOW,
        );
        assert_eq!(unconfigured["message"]["text"], UNCONFIGURED_MESSAGE);
        assert_eq!(
            unconfigured["message"]["color"],
            color::hex(color::MUTED),
            "setup is not a failure"
        );
    }

    #[test]
    fn a_read_is_reported_only_for_a_configured_export_and_carries_its_own_error() {
        assert_eq!(AzureState::new().last_read(), None, "not looked at yet");
        let mut state = AzureState::new();
        state.begin("acmestorage", "cost-exports");
        assert_eq!(state.last_read(), None, "in flight, nothing recorded");
        state.failed("export unreadable".into());
        let read = state.last_read().expect("a recorded failure");
        assert_eq!(read.last_error.as_deref(), Some("export unreadable"));
        // An error still held under an absent address says nothing.
        let absent = AzureState {
            sas: Configured::Absent,
            last_error: Some("old error".into()),
            ..AzureState::default()
        };
        assert_eq!(absent.last_read(), None);
        state.unconfigure();
        assert_eq!(state.last_read(), None);
    }
}
