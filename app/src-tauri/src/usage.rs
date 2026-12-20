//! Two panels share this state. **Usage** is the metered Neon, Sentry and
//! Vercel sections. **AI Usage** shows whichever parts of the Anthropic, OpenAI
//! and GitHub Copilot sources the operator added: each plan's limits (Claude's,
//! then Codex's, then Copilot's one card, which also carries its billing
//! halves), each vendor's API spend, and this machine's Claude Code rollups.
//!
//! Those readings are never merged: the rollups are this machine's consumption
//! from local logs, the plan meters a subscription's utilisation of its own
//! limits ([`crate::plan_usage`]), and API spend is what an organization was
//! charged. The plans lead, because a percentage of a limit is the figure an
//! operator acts on (Claude's, then Codex's, then Copilot's); API spend follows (Anthropic's,
//! then OpenAI's); the rollups come last under their own `machineHeading`.
//!
//! **A part that is not set up says nothing.** The operator chose to leave it
//! out, so it gets no row, no warning and no setup line. A panel's only setup
//! sentence is for there being no part of any AI source at all.
//!
//! Port of `ClaudeUsagePanel`. The data
//! layer beneath it is [`usage`]; this module is the view side, and it holds to
//! the same rule as [`crate::github`] and [`crate::containers`]: **every string
//! and colour the frontend paints is made here.**
//!
//! Three rules run through it, all inherited from `crates/usage`:
//!
//! **Unknown is not zero.** Neon's and Sentry's summaries are enums whose
//! unmeasured variant carries no figures at all, and this module reads them
//! through their `Option` accessors. `None` renders the muted em dash; a
//! measured `0` renders `0`. The Sentry quota bar is *suppressed* when the count
//! is unknown rather than drawn at a defaulted zero — a full-looking green bar
//! nobody measured is worse than no bar.
//!
//! **An unconfigured provider has no section at all.** No Neon key means no
//! Neon heading, no em dash and no layout shift: the panel shows only the
//! providers that are set up. The em dash is for "configured, and we could not
//! find out".
//!
//! **Three clocks, one warning line.** Claude reads local files on its own
//! rollup cadence (`staleAfter` 2.5 cycles, 150s at the default 60s); Neon,
//! Sentry and Vercel are API reads on the providers' cadence (hourly by
//! default) whose staleness window is 1.5 cycles of that cadence (90m at the
//! default), so a warning means a stuck poller rather than the normal gap
//! between polls. Each section decides
//! its own warning because each can fail on its own — and every one of them is
//! then folded into the panel's **single header line** by
//! [`merged_footer`](crate::panel::merged_footer), naming the section it came
//! from.
//!
//! **Nothing a section can say may live under the section** (#351). A warning in
//! the body makes the card a line taller the moment it fires. The header is
//! always rendered, so a warning there costs no height at all. That is also why
//! the attribution is load-bearing rather than decorative — the hoisted lines are
//! byte-identical without it, and `⚠ stale · updated 23h ago` twice over says
//! the same thing twice and identifies neither section.
//!
//! **And each metered section carries a second clock** (#338, the Azure Cost
//! panel's arrangement one panel over). `freshness` is [`Freshness`] over the
//! age of the last **success** and answers *"how old is the figure on screen"*;
//! the warning answers *"did the last attempt fail, or is the poller late"*. The
//! first speaks after one cycle and the second after one and a half, so half a
//! cycle apart (30 minutes at the hourly default), and a nearly-hour-old dollar
//! figure rendering identically to one measured a
//! second ago is the same class of bug as unknown-rendered-as-zero. They are two
//! fields for that reason and **must not be folded into one string**.
//!
//! **Those clocks are in the header too** (#355). They stayed in the body when
//! the warnings left it, on the reasoning that a clock dates a figure that is in
//! the body — but they carry the same appear/disappear height cost the warnings
//! did: a section is `Live` while it polls on cadence and paints nothing, so the
//! line shows up only when a poll is missed, and its arrival makes the card a
//! line taller. One line rather than six, and the invariant is not held until it
//! is gone. So each section's clock is
//! [`attributed_freshness_payload`](crate::panel::attributed_freshness_payload)
//! and they fold into the panel's own single header line by
//! [`merged_freshness`](crate::panel::merged_freshness) — a **second** header
//! element beside the warning, never the same string. Same header is not the
//! same question.

use serde_json::{json, Value};
use usage::{
    ApiSpendSummary, NeonInvoiceSummary, NeonUsageSummary, SentryUsageSummary, UsageTotals,
    VercelUsageSummary,
};
use viewmodel::cockpit::PanelKind;
use viewmodel::color;
use viewmodel::format::relative_age;
use viewmodel::freshness::Freshness;

use crate::panel::{
    attributed_freshness_payload, attributed_status_footer, merged_footer, merged_freshness,
    progress_bar, Configured,
};
use crate::plan_usage::{PlanInputs, PlanSource};
use crate::settings::PartRead;
use subscription::identity::Fingerprint;
use subscription::report::Report;
use subscription::Provider;

// Re-exported so `main.rs` — where this module's name shadows the data crate's
// — reaches the layer beneath through here rather than through a `::usage::`
// escape hatch that reads like a typo. Same arrangement as `crate::github`'s
// `GitHubClient`, and for the same reason.
pub use usage::claude::default_projects_dir;
pub use usage::neon::NO_CONSUMPTION_MESSAGE as NEON_NO_CONSUMPTION_MESSAGE;
pub use usage::sentry::NO_STATS_MESSAGE as SENTRY_NO_STATS_MESSAGE;
pub use usage::vercel::NO_SPEND_MESSAGE as VERCEL_NO_SPEND_MESSAGE;
pub use usage::{
    summarize_logs, AnthropicCostClient, NeonClient, OpenAiCostClient, SentryClient, UsageSummary,
    VercelClient,
};

/// Claude's `PanelStatusFooter(..., staleAfter: 150)` — 2.5× the default 60s
/// rollup cadence, so one missed pass is not yet a warning. The window at the
/// default; the live one follows [`PanelInterval::ClaudeRollups`] through
/// `UsageState::set_claude_cadence_secs`.
pub const CLAUDE_STALE_AFTER_SECS: u64 = 150;

/// The Neon, Sentry and Vercel footers' staleness window for the operator's
/// [`PanelInterval::UsageProviders`] cadence: one and a half cycles
/// ([`crate::panel::stale_after_for_slow_cadence`]), which is the 90 minutes
/// these footers have always had at the default hour (#635). Read at render
/// time, so a cadence save moves it in the same response.
#[must_use]
pub fn provider_stale_after_secs(cadence_secs: u64) -> u64 {
    crate::panel::stale_after_for_slow_cadence(cadence_secs)
}

/// How often the Neon, Sentry and Vercel reads run by default — hourly, on a cadence of their own, not the
/// Claude rollups' cadence. Consumption and event stats move on the
/// order of hours; asking every 30 seconds spends rate-limit budget to learn
/// nothing.
///
/// **`usage_loop` no longer reads this.** Since #301 the cadence comes from the
/// store, and this hour is its *default*, declared in
/// `store::settings::PanelInterval::spec` — the only place that can hold it,
/// since `crates/store` cannot import this crate. What stays here is this
/// source's own recommendation, the role `azurecost::POLL_INTERVAL` plays for
/// the cost export, and `cfg(test)` because the mirror test is now its only
/// reader: editing this number moves no cadence, it makes the test say the two
/// have parted.
#[cfg(test)]
pub const PROVIDER_POLL_INTERVAL_SECS: u64 = 60 * 60;

/// Claude, before the first walk of the log tree has finished.
pub const LOADING_MESSAGE: &str = "reading logs…";

/// Claude, when there is no summary and nothing is in flight — reachable when
/// the log root itself could not be located, which is a different thing from an
/// empty week.
pub const NO_DATA_MESSAGE: &str = "no usage data";

/// The Usage panel before a pass has read every key.
pub const PROVIDERS_LOADING_MESSAGE: &str = "reading usage…";

/// A summary that walked the logs successfully and found nothing in the window.
/// Distinct from [`NO_DATA_MESSAGE`]: this one is a measurement.
pub const EMPTY_MESSAGE: &str = "no Claude usage in the last 7 days";

/// What the footer says when `~/.claude/projects` is not there at all. the original
/// reports this from its own existence check, which is why it is the shell's
/// string and not the crate's.
pub const NO_LOG_ROOT_MESSAGE: &str = "no ~/.claude/projects";

/// The rollups' name on the overview tile and in Detail (their row's label, and the
/// `trailing` prefix), and so the name their header lines carry (#846).
pub const CLAUDE_CODE_LABEL: &str = "Claude Code";

/// The heading over this machine's token rollups, below the plan meters.
pub const MACHINE_HEADING: &str = "THIS MACHINE";

/// Amber threshold for the Sentry quota bar — the same 90% the Azure budget bar
/// uses, because they are the same widget answering the same question.
const QUOTA_AMBER_AT: f64 = 0.9;
/// Red threshold: at quota, not past it.
const QUOTA_RED_AT: f64 = 1.0;

// The metered sections' ids: keys, scopes (`item:…`) and line matching, never
// words. A hoisted `⚠` warning or `as of` clock is named by what its block
// shows on the card instead: `section_name` maps each id to that name, and
// every `attributed_*` call site goes through it (#846).
const NEON_ID: &str = "neon";
const SENTRY_ID: &str = "sentry";
const VERCEL_ID: &str = "vercel";
/// API spend's ids, on the same terms: each is the row's key on the tile.
pub const ANTHROPIC_API_ID: &str = "anthropic-api";
pub const OPENAI_API_ID: &str = "openai-api";
/// Month to date, like every other cost figure in the app. The vendor is in the
/// label because one panel holds both vendors' spend.
pub const ANTHROPIC_API_LABEL: &str = "Anthropic API spend (MTD)";
pub const OPENAI_API_LABEL: &str = "OpenAI API spend (MTD)";
/// GitHub Copilot's two billing halves, on the same terms: each id keys the
/// half, and both answer to the `copilot` scope. They are not rows of their own: each is one
/// of the Copilot card's `halves` ([`COPILOT_PLAN_ID`]).
pub const COPILOT_ORG_ID: &str = "copilot-org";
pub const COPILOT_PERSONAL_ID: &str = "copilot-personal";
/// The Copilot card's id, and the id of the seat read it carries: the token
/// owner's own plan or employer seat, with the limit GitHub enforces. **One
/// card** in the payload's `plans` list, after Claude and Codex, whenever any
/// Copilot part is set up: the seat's budget meter when there is one, then a
/// `halves` entry for each billing half that is set up. The seat is read from
/// the same Personal token as `copilot-personal` but from a different
/// endpoint, so it has its own state, warning and clock and one never blanks
/// or ages the other. Answers to the `plans` and `copilot` scopes. A saved
/// `item:copilot-org` or `item:copilot-personal` (each a row of its own before
/// the card was one) is rewritten to `item:copilot-plan` when the store is read
/// (`StoreData::carry_copilot_item_scopes_onto_card`).
pub const COPILOT_PLAN_ID: &str = "copilot-plan";
/// Which of the Copilot source's two personal parts are on: Personal, the
/// seat ([`COPILOT_PLAN_ID`]), and Billed to you, what GitHub billed to the
/// token owner ([`COPILOT_PERSONAL_ID`]). One token feeds both, so the token
/// alone cannot say which the operator picked; each part's flag does. An
/// employer's seat is read with a token the employer owns, which can't be given
/// the Plan: Read that Billed to you needs, so either part can be on alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopilotPersonalReads {
    pub seat: bool,
    pub billing: bool,
}

impl CopilotPersonalReads {
    /// Neither part, as a new store starts.
    pub const NONE: Self = Self {
        seat: false,
        billing: false,
    };
    /// Both parts, as a store from before they were split reads.
    pub const BOTH: Self = Self {
        seat: true,
        billing: true,
    };

    /// Whether the token is read for anything.
    #[must_use]
    pub const fn any(self) -> bool {
        self.seat || self.billing
    }
}

/// A billing half's label: GitHub's own term for what is billed, on any plan,
/// with or without included credits.
pub const COPILOT_HALF_LABEL: &str = "Additional usage";
/// The person's half says whose bill it is as `billed to {login}`: the figure
/// is what GitHub billed to this account, which is not the account's plan
/// limit, and an employer's seat is billed to the employer. The report counts
/// every GitHub product billed in credits, Copilot among them, so the words
/// name the bill and never one product.
const COPILOT_BILLED_TO: &str = "billed to";
/// What [`section_name`] needs beyond the id: the words some blocks take from
/// the reading they show.
#[derive(Debug, Clone, Copy, Default)]
pub struct NameOf<'a> {
    /// The plan's name, for the plan blocks' `Claude · Ultra` title.
    pub plan: Option<&'a str>,
    /// The Copilot half's account login, for its owner line.
    pub login: &'a str,
}

/// The suffix API spend's card label carries and its header name drops.
const MTD_SUFFIX: &str = " (MTD)";

/// Whose bill a Copilot half is, as its `owner` line says it: the person's half
/// `billed to you` (or `billed to {login}`), the organization's half its login.
/// `None` when no login is known: the half says nothing rather than guess.
fn copilot_owner(id: &str, login: &str) -> Option<String> {
    match (id, login.is_empty()) {
        // Usage billed to the account, which an employer's seat is not: said so
        // the `$0.00` an employer seat reads here cannot pass for "used nothing"
        // beside the seat's meter.
        (COPILOT_PERSONAL_ID, true) => Some(format!("{COPILOT_BILLED_TO} you")),
        (COPILOT_PERSONAL_ID, false) => Some(format!("{COPILOT_BILLED_TO} {login}")),
        (_, true) => None,
        (_, false) => Some(login.to_owned()),
    }
}

/// The name a section's hoisted `⚠` warning and `as of` clock carry: words the
/// section's block already shows on the card (#846). The ids stay keys; this is
/// the one place an id becomes words, so a name cannot drift from its block.
///
/// - Neon, Sentry, Vercel: the source's title.
/// - API spend: the row's label without ` (MTD)`.
/// - A Copilot half: `Additional usage · {owner}`, so the two never read alike.
/// - The plan blocks: the title the card shows, built by `provider_label`.
/// - `claude-today`: `Claude Code` ([`CLAUDE_CODE_LABEL`]), the label of the tile's row for
///   the rollups and the prefix of `trailing`; the Full view's `THIS MACHINE` heading
///   is not its name.
///
/// An id nothing names falls back to itself rather than to nothing.
#[must_use]
pub fn section_name(id: &str, of: NameOf<'_>) -> String {
    use crate::plan_usage::{plain_name, COPILOT_NAME};
    let plan_title = |provider: &str| viewmodel::plan_usage::provider_label(provider, of.plan);
    match id {
        NEON_ID => crate::settings::NEON_TITLE.to_owned(),
        SENTRY_ID => crate::settings::SENTRY_TITLE.to_owned(),
        VERCEL_ID => crate::settings::VERCEL_TITLE.to_owned(),
        ANTHROPIC_API_ID => api_spend_name(ANTHROPIC_API_LABEL),
        OPENAI_API_ID => api_spend_name(OPENAI_API_LABEL),
        COPILOT_ORG_ID | COPILOT_PERSONAL_ID => match copilot_owner(id, of.login) {
            Some(owner) => format!("{COPILOT_HALF_LABEL} \u{b7} {owner}"),
            None => COPILOT_HALF_LABEL.to_owned(),
        },
        COPILOT_PLAN_ID => plan_title(COPILOT_NAME),
        crate::dashboard::CLAUDE_TODAY_ID => CLAUDE_CODE_LABEL.to_owned(),
        other => crate::plan_usage::from_section_id(other)
            .map_or_else(|| other.to_owned(), |p| plan_title(plain_name(p))),
    }
}

/// A Copilot half's naming input: its account login.
fn half_of(login: &str) -> NameOf<'_> {
    NameOf { plan: None, login }
}

/// The Copilot seat block's naming input: the plan its title shows.
fn seat_of(read: &ProviderState<::copilotusage::Seat>) -> NameOf<'_> {
    NameOf {
        plan: read.summary.as_ref().and_then(|seat| seat.plan.as_deref()),
        login: "",
    }
}

/// The name `id` carries over the sample fixtures' readings (an Ultra, a Plus
/// and a business seat; `example-org` and `example-user`), for tests that look
/// for a section's name in the header. Built by [`section_name`], never typed.
#[cfg(test)]
pub(crate) fn fixture_name(id: &str) -> String {
    section_name(
        id,
        NameOf {
            plan: match id {
                "claude-plan" => Some("ultra"),
                "codex-plan" => Some("plus"),
                COPILOT_PLAN_ID => Some("business"),
                _ => None,
            },
            login: if id == COPILOT_ORG_ID {
                "example-org"
            } else {
                "example-user"
            },
        },
    )
}

fn api_spend_name(label: &str) -> String {
    label.strip_suffix(MTD_SUFFIX).unwrap_or(label).to_owned()
}

/// The product line for items whose `product` GitHub left absent or blank. It is
/// never attributed to a product GitHub did not name.
const PRODUCT_NOT_NAMED: &str = "Product not named";

// MARK: - Formatting
//
// Every one of these is `Option`-in / `Option`-out, so an unmeasured figure has
// no path to a formatted string at all — `provider_row` is what turns the
// `None` into the em dash, in exactly one place.

/// Abbreviated token count: `1_234` -> `1k`, `1_200_000` -> `1.2M`.
///
/// Verbatim `ClaudeUsagePanel.tokens` — including the `%.0f` on the thousands
/// branch, which deliberately drops the decimal a reader might expect. The
/// panel's columns are monospace and fixed-width; a `1.2k` beside a `12k` is
/// what makes them jump.
#[must_use]
pub fn tokens(count: u64) -> String {
    let n = count as f64;
    if n >= 1_000_000.0 {
        format!("{:.1}M", n / 1_000_000.0)
    } else if n >= 1000.0 {
        format!("{:.0}k", n / 1000.0)
    } else {
        count.to_string()
    }
}

/// Compute-unit hours to one decimal, e.g. `12.4 CU-h`.
#[must_use]
pub fn cu_hours(hours: Option<f64>) -> Option<String> {
    hours.map(|h| format!("{h:.1} CU-h"))
}

/// Branch storage to one decimal, e.g. `3.2 GiB`. Real units only — the API
/// exposes no quota, so there is no percentage to show.
#[must_use]
pub fn gibibytes(gib: Option<f64>) -> Option<String> {
    gib.map(|g| format!("{g:.1} GiB"))
}

/// Accepted error events in the panel's abbreviated-count style.
#[must_use]
pub fn events(count: Option<u64>) -> Option<String> {
    count.map(tokens)
}

/// The Neon rate preferences, read at render time (the Sentry-quota pattern):
/// editing a rate repaints without waiting out the hourly cadence.
#[derive(Debug, Clone, Copy, Default)]
pub struct NeonRates {
    pub usd_per_cu_hour: f64,
    pub usd_per_gib_month: f64,
}

/// The last-invoice figure. `$` only for USD — a euro invoice wearing a
/// dollar sign would be a wrong number with correct digits.
#[must_use]
pub fn invoice_amount(summary: Option<&NeonInvoiceSummary>) -> Option<String> {
    match summary? {
        NeonInvoiceSummary::NoInvoices => None,
        NeonInvoiceSummary::Latest { total, currency } => Some(if currency == "USD" {
            format!("${total:.2}")
        } else {
            format!("{total:.2} {currency}")
        }),
    }
}

// MARK: - State

/// One provider's published state: what it last read, when, and why it last
/// failed.
///
/// `summary` is retained through a failure on purpose. Consumption and event
/// stats are hourly at best, so carrying the last good figure forward with the
/// reason in the footer beats blanking the section over one transient error —
/// and the footer says how old the figure is, so it cannot pass for current.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderState<S> {
    /// Whether the credential is present. `false` hides the section entirely.
    pub configured: Configured,
    pub summary: Option<S>,
    pub last_updated: Option<u64>,
    pub last_error: Option<String>,
    /// Whether `last_error` is the credential store's refusal
    /// ([`unreadable`](Self::unreadable)) rather than a vendor's failure. Only
    /// that reason is dropped when the next read begins.
    reason_is_unreadable: bool,
}

impl<S> Default for ProviderState<S> {
    fn default() -> Self {
        ProviderState {
            configured: Configured::Unknown,
            summary: None,
            last_updated: None,
            last_error: None,
            reason_is_unreadable: false,
        }
    }
}

impl<S> ProviderState<S> {
    /// A credential that has gone away drops everything, so a stale figure can
    /// never sit behind a hidden section waiting to reappear when the key comes
    /// back.
    pub fn unconfigure(&mut self) {
        self.configured = Configured::Absent;
        self.summary = None;
        self.last_updated = None;
        self.last_error = None;
        self.reason_is_unreadable = false;
    }

    /// Drop the retained figure and its error, leaving what the credential
    /// store said untouched. For a figure that belongs to something else (another
    /// organization) when nothing was observed about the key: unlike
    /// [`unconfigure`](Self::unconfigure) it records no absence, so a pass that
    /// then cannot read the keychain still says so rather than painting a setup
    /// instruction.
    pub fn clear_figures(&mut self) {
        self.summary = None;
        self.last_updated = None;
        self.last_error = None;
        self.reason_is_unreadable = false;
    }

    /// A pass read this provider's key. Called before the request goes out, so
    /// the section can say it is loading rather than waiting on the round trip
    /// to learn it exists at all.
    ///
    /// A reason the credential store set is cleared too: a keychain that has
    /// recovered must not keep showing the reason it was locked until the next
    /// read lands. A vendor's failure keeps its reason while the next read is in
    /// flight, so a provider that keeps failing does not flip to loading.
    pub fn begin(&mut self) {
        self.configured = Configured::Present;
        if self.reason_is_unreadable {
            self.last_error = None;
            self.reason_is_unreadable = false;
        }
    }

    /// A successful read. `error` carries the "answered, but measured nothing"
    /// explanation, which is a successful read with an empty result — not a
    /// failure.
    pub fn succeeded(&mut self, summary: S, at: u64, error: Option<String>) {
        self.configured = Configured::Present;
        self.summary = Some(summary);
        self.last_updated = Some(at);
        self.last_error = error;
        self.reason_is_unreadable = false;
    }

    /// A failed read: the reason is published, everything else is left exactly
    /// where it was.
    ///
    /// This still marks the provider configured, because only a pass holding a
    /// key gets far enough to fail — but [`begin`](Self::begin) should already
    /// have done so. Learning it here is what used to make a provider's very
    /// first appearance be a row of em dashes under an error.
    pub fn failed(&mut self, error: String) {
        self.configured = Configured::Present;
        self.last_error = Some(error);
        self.reason_is_unreadable = false;
    }

    /// Whether this provider is configured and has neither a figure nor a
    /// reason yet: no read has settled, or the credential store's refusal was
    /// dropped when a new read began.
    #[must_use]
    pub fn is_loading(&self) -> bool {
        self.configured.is_present() && self.summary.is_none() && self.last_error.is_none()
    }

    /// The credential store would not answer, so we do not know whether this
    /// provider is configured.
    ///
    /// Deliberately *not* [`unconfigure`](Self::unconfigure): a keychain that
    /// declines to answer would otherwise delete a live section and its retained
    /// figure for a full hour, with nothing on screen to say why. A provider
    /// that was never configured still gets no section — a hiccup must not
    /// conjure one for a provider nobody set up — but one no pass has settled
    /// keeps the reason, or the panel would wait on it for as long as the
    /// keychain stays locked. Its section needs `is_present`, so it never has
    /// one, and each panel says the reason its own way: Usage paints it in the
    /// sentence it shows with no section (`no_section_message`); AI Usage paints
    /// it as the row's `\u{26a0}` warning (`ai_usage_view`) and no message.
    pub fn unreadable(&mut self, error: String) {
        if !self.configured.is_absent() {
            self.last_error = Some(error);
            self.reason_is_unreadable = true;
        }
    }

    /// No pass has read this provider's key yet, and none has failed to.
    #[must_use]
    pub fn is_undecided(&self) -> bool {
        self.configured.is_unknown() && self.last_error.is_none()
    }

    /// What a pass has found out about this provider's key, for a panel that
    /// waits on several before it says none is set up ([`nothing_added_message`]).
    #[must_use]
    pub fn key_read(&self) -> KeyRead {
        KeyRead {
            undecided: self.is_undecided(),
            error: self.last_error.clone(),
        }
    }
}

/// One Copilot half's month, folded: the AI credits, and the premium requests
/// where that report has a line to show.
#[derive(Debug, Clone, PartialEq)]
pub struct CopilotUsage {
    pub credits: ::copilotusage::Usage,
    /// `None` is no line and no claim: the endpoint is retired for the account,
    /// the report held no items, or it failed (which is said as a warning).
    pub premium: Option<::copilotusage::Usage>,
}

/// One Copilot half's published state: the login it was read for, and the
/// reading. The login is the organization (Actions billing's) or the username,
/// and a figure belongs to it: another login's figures are dropped on sight
/// ([`Self::note_login`]), never shown under the new one.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CopilotState {
    pub login: String,
    pub read: ProviderState<CopilotUsage>,
}

impl CopilotState {
    /// The part is not set up: nothing is kept, the login included.
    pub fn unconfigure(&mut self) {
        self.login.clear();
        self.read.unconfigure();
    }

    /// The part is set up, and a pass is about to look at it. A half that was
    /// not set up reads as not yet decided again, so a credential store that
    /// then will not answer says so rather than saying nothing.
    pub fn note_enabled(&mut self) {
        if self.read.configured.is_absent() {
            self.read.configured = Configured::Unknown;
        }
    }

    /// The login this pass reads for. A different one drops the previous
    /// figures: they were another account's. The same one keeps its last good
    /// ones through a failure.
    pub fn note_login(&mut self, login: &str) {
        if self.login != login {
            login.clone_into(&mut self.login);
            self.read.clear_figures();
        }
    }

    /// The half cannot be read yet because its prerequisite is not set up: the
    /// row says so (`—` and the reason) rather than going missing.
    pub fn needs(&mut self, reason: &str) {
        self.read.clear_figures();
        self.read.failed(reason.to_owned());
    }

    /// A finished read. A failed AI-credit read keeps the last good figure
    /// beside its reason. A failed premium-request read is a reason, never a
    /// zero: the credits stand and the premium line is left out.
    pub fn record(&mut self, read: ::copilotusage::CopilotRead, at: u64) {
        match read.ai_credit {
            Err(error) => self.read.failed(error.user_message()),
            Ok(credits) => {
                let (premium, reason) = match read.premium_request {
                    Ok(premium) => (premium, None),
                    Err(error) => (
                        None,
                        Some(format!("premium requests: {}", error.user_message())),
                    ),
                };
                self.read
                    .succeeded(CopilotUsage { credits, premium }, at, reason);
            }
        }
    }
}

/// The Copilot seat read's published state: the username it was read for, and
/// the reading of that account's own limit. Read from Personal's token, apart
/// from [`CopilotState`] (another endpoint, so its own failure, clock and
/// retained figure), and a figure belongs to its username: another one's is
/// dropped on sight, never shown under the new one.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CopilotPlanState {
    pub login: String,
    pub read: ProviderState<::copilotusage::Seat>,
}

impl CopilotPlanState {
    /// The part is not set up: nothing is kept, the login included.
    pub fn unconfigure(&mut self) {
        self.login.clear();
        self.read.unconfigure();
    }

    /// The username this pass reads for. A different one drops the previous
    /// figures, as [`CopilotState::note_login`] does for the billing half.
    pub fn note_login(&mut self, login: &str) {
        if self.login != login {
            login.clone_into(&mut self.login);
            self.read.clear_figures();
        }
    }

    /// A finished read. A failure that says nothing about the figure (GitHub
    /// unreachable, the token refused, a rate limit) keeps the last good one
    /// beside its reason. One that says the response no longer means what it
    /// did, or is another account's, drops it: the row reads `—` and says why,
    /// never a figure that might be wrong.
    pub fn record(
        &mut self,
        result: Result<::copilotusage::Seat, ::copilotusage::SeatError>,
        at: u64,
    ) {
        match result {
            Ok(seat) => self.read.succeeded(seat, at, None),
            Err(error) => {
                if !error.keeps_last_figure() {
                    self.read.clear_figures();
                }
                self.read.failed(error.user_message());
            }
        }
    }
}

/// How far a pass has got with one provider's key: not read yet, or the reason
/// it could not be. A key that was read and is simply absent is neither.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyRead {
    pub undecided: bool,
    pub error: Option<String>,
}

/// Everything the Usage and AI Usage panels render from.
#[derive(Debug, Default)]
pub struct UsageState {
    claude: Option<UsageSummary>,
    claude_updated: Option<u64>,
    /// When the log walk last completed **without** an error.
    ///
    /// Separate from `claude_updated` because [`status_footer`] renders its
    /// argument as `last ok {age}`. A machine with no `~/.claude/projects` gets
    /// that error on every pass, and feeding it the attempt clock produced
    /// `⚠ no ~/.claude/projects · last ok 0s ago` — permanently, and about a
    /// reading that never happened.
    claude_succeeded: Option<u64>,
    claude_error: Option<String>,
    /// The Claude-rollup cadence the last pass ran on, which the footer's
    /// staleness window follows. `None` before the first pass: the default's.
    claude_cadence_secs: Option<u64>,
    /// True from startup until the first walk finishes — what separates
    /// [`LOADING_MESSAGE`] from [`NO_DATA_MESSAGE`].
    claude_loading: bool,
    neon: ProviderState<NeonUsageSummary>,
    neon_invoice: ProviderState<NeonInvoiceSummary>,
    sentry: ProviderState<SentryUsageSummary>,
    vercel: ProviderState<VercelUsageSummary>,
    /// The Claude plan's limit windows, behind their own opt-in. A separate
    /// reading from `claude` above, which is this machine's log rollup: the
    /// two must never be merged (`crate::plan_usage`).
    claude_plan: PlanSource,
    /// The Codex plan's limit windows, behind their own opt-in.
    codex_plan: PlanSource,
    /// The Antigravity plan's limit windows, read via `agy usage --json` behind
    /// their own opt-in.
    antigravity_plan: PlanSource,
    /// This month's API spend, each from its vendor's Admin key.
    anthropic_api: ProviderState<ApiSpendSummary>,
    openai_api: ProviderState<ApiSpendSummary>,
    /// This month's GitHub AI credits, for the organization (read with the
    /// Actions billing token) and for the operator's own plan (its own token).
    copilot_org: CopilotState,
    copilot_personal: CopilotState,
    /// The same token's second reading: the owner's own plan or seat limit.
    copilot_plan: CopilotPlanState,
    /// One per personal reading, each bumped when that reading is dropped: both
    /// when Personal's token goes, one when its own part is unticked. A reading
    /// captures them when it begins and is dropped at record time, under the
    /// lock, if its own has moved: a token removed or a part unticked mid-pass
    /// cannot be undone by the answer of a request that was already in flight,
    /// and the other part's answer is untouched.
    copilot_personal_generation: CopilotPersonalGeneration,
}

/// Which round of each of Personal's readings a pass belongs to (see
/// [`UsageState::copilot_personal_generation`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CopilotPersonalGeneration {
    billing: u64,
    seat: u64,
}

impl UsageState {
    #[must_use]
    pub fn new() -> Self {
        UsageState {
            claude_loading: true,
            ..UsageState::default()
        }
    }

    /// Told by the loop at the top of each pass, so a cadence edit moves the
    /// footer's window with the very pass that runs on it.
    pub fn set_claude_cadence_secs(&mut self, cadence_secs: u64) {
        self.claude_cadence_secs = Some(cadence_secs);
    }

    /// How old the Claude rollups may be before the footer says so, following
    /// the cadence last told.
    pub(crate) fn claude_stale_after_secs(&self) -> u64 {
        self.claude_cadence_secs.map_or(
            CLAUDE_STALE_AFTER_SECS,
            crate::panel::stale_after_for_cadence,
        )
    }

    /// A completed log walk. `error` is the shell's own existence check on
    /// `~/.claude/projects`, not a failure from the walk (which skips what it
    /// cannot read rather than failing).
    pub fn apply_claude(&mut self, summary: Option<UsageSummary>, at: u64, error: Option<String>) {
        self.claude = summary;
        self.claude_updated = Some(at);
        if error.is_none() {
            self.claude_succeeded = Some(at);
        }
        self.claude_error = error;
        self.claude_loading = false;
    }

    /// What each Usage and AI Usage part last read, for Settings' walks, keyed
    /// by the walk's `(source kind, part id)`. Read-only: a part appears only
    /// when a pass found it configured, and the plan parts only while their
    /// opt-in holds a state at all, so this never touches Claude Code's or
    /// Codex's sign-in.
    ///
    /// Local usage is the log walk's own pair, success and error kept apart
    /// (`claude_succeeded` is the last walk without an error): nothing before
    /// the first walk settles.
    #[must_use]
    pub fn part_reads(&self) -> Vec<(&'static str, &'static str, PartRead)> {
        let local = if self.claude_loading {
            None
        } else {
            PartRead::recorded(self.claude_succeeded, self.claude_error.clone())
        };
        [
            ("anthropic", "api", PartRead::of(&self.anthropic_api)),
            (
                "anthropic",
                "subscription",
                PartRead::of(&self.claude_plan.state),
            ),
            ("anthropic", "local", local),
            ("openai", "api", PartRead::of(&self.openai_api)),
            (
                "openai",
                "subscription",
                PartRead::of(&self.codex_plan.state),
            ),
            (
                "antigravity",
                "subscription",
                PartRead::of(&self.antigravity_plan.state),
            ),
            ("copilot", "org", PartRead::of(&self.copilot_org.read)),
            ("copilot", "personal", PartRead::of(&self.copilot_plan.read)),
            (
                "copilot",
                "billed",
                PartRead::of(&self.copilot_personal.read),
            ),
            (
                "neon",
                "neon",
                PartRead::both(PartRead::of(&self.neon), PartRead::of(&self.neon_invoice)),
            ),
            ("sentry", "usage", PartRead::of(&self.sentry)),
            ("vercel", "vercel", PartRead::of(&self.vercel)),
        ]
        .into_iter()
        .filter_map(|(kind, part, read)| read.map(|read| (kind, part, read)))
        .collect()
    }

    pub fn neon_mut(&mut self) -> &mut ProviderState<NeonUsageSummary> {
        &mut self.neon
    }

    pub fn neon_invoice_mut(&mut self) -> &mut ProviderState<NeonInvoiceSummary> {
        &mut self.neon_invoice
    }

    /// Clears consumption *and* invoice state together. A vanished credential
    /// must take the invoice figure with it, not just the consumption one — an
    /// untouched `neon_invoice` would keep rendering last month's dollar total
    /// as current the moment the key is saved again, with no read behind it.
    /// One call for the pair means the shell cannot unconfigure one half and
    /// forget the other.
    pub fn neon_unconfigure(&mut self) {
        self.neon.unconfigure();
        self.neon_invoice.unconfigure();
    }

    pub fn sentry_mut(&mut self) -> &mut ProviderState<SentryUsageSummary> {
        &mut self.sentry
    }

    pub fn vercel_mut(&mut self) -> &mut ProviderState<VercelUsageSummary> {
        &mut self.vercel
    }

    pub fn anthropic_api_mut(&mut self) -> &mut ProviderState<ApiSpendSummary> {
        &mut self.anthropic_api
    }

    pub fn openai_api_mut(&mut self) -> &mut ProviderState<ApiSpendSummary> {
        &mut self.openai_api
    }

    pub fn copilot_org_mut(&mut self) -> &mut CopilotState {
        &mut self.copilot_org
    }

    pub fn copilot_personal_mut(&mut self) -> &mut CopilotState {
        &mut self.copilot_personal
    }

    pub fn copilot_plan_mut(&mut self) -> &mut CopilotPlanState {
        &mut self.copilot_plan
    }

    /// When the seat reading's period resets, Unix seconds. `None` with no
    /// reading (the Personal part off, or not read yet) or one that stated no
    /// reset. The usage loop reads the seat again once it has passed
    /// (`seat_rollover_in` in `main.rs`).
    pub fn copilot_seat_resets_at(&self) -> Option<i64> {
        self.copilot_plan
            .read
            .summary
            .as_ref()
            .and_then(|seat| seat.resets_at)
    }

    /// Personal's token is gone (or was never there): both of its readings go,
    /// the billing half and the seat meter, on the same frame.
    pub fn copilot_personal_unconfigure(&mut self) {
        let generation = &mut self.copilot_personal_generation;
        generation.billing = generation.billing.wrapping_add(1);
        generation.seat = generation.seat.wrapping_add(1);
        self.copilot_personal.unconfigure();
        self.copilot_plan.unconfigure();
    }

    /// A personal part that is off reads nothing and keeps nothing: its
    /// figure, warning and login go. It is left not yet decided rather than
    /// absent, because whether the token is there is not this reading's to say
    /// while its part is off: ticked again, it waits on the next pass, and a
    /// credential store that then will not answer says so (as
    /// [`CopilotState::note_enabled`] does for the organization half) instead
    /// of saying nothing. Only the dropped reading's generation moves, so its
    /// answer in flight is dropped when it lands, and the other part's, which
    /// may still hold the token, is still its own.
    pub fn copilot_personal_keep_only(&mut self, reads: CopilotPersonalReads) {
        let generation = &mut self.copilot_personal_generation;
        if !reads.billing {
            generation.billing = generation.billing.wrapping_add(1);
            self.copilot_personal = CopilotState::default();
        }
        if !reads.seat {
            generation.seat = generation.seat.wrapping_add(1);
            self.copilot_plan = CopilotPlanState::default();
        }
    }

    /// The generation a pass belongs to. A pass takes it **before** it reads
    /// its parts' flags: a part unticked at Finish after that moment moves its
    /// own generation (`copilot_personal_keep_only`), so whatever this pass
    /// then asks for that part is dropped, however the two interleave.
    #[must_use]
    pub fn copilot_personal_generation(&self) -> CopilotPersonalGeneration {
        self.copilot_personal_generation
    }

    /// A pass holding Personal's token begins the readings its parts ask for,
    /// each only if it has not been dropped since `generation` was taken (see
    /// [`Self::copilot_billing_is_current`] and
    /// [`Self::copilot_seat_is_current`]).
    pub fn copilot_personal_begin(
        &mut self,
        reads: CopilotPersonalReads,
        generation: CopilotPersonalGeneration,
    ) {
        if reads.billing && self.copilot_billing_is_current(generation) {
            self.copilot_personal.read.begin();
        }
        if reads.seat && self.copilot_seat_is_current(generation) {
            self.copilot_plan.read.begin();
        }
    }

    /// [`Self::copilot_personal_begin`] under the generation as it stands, for
    /// tests that drive one reading without a pass.
    #[cfg(test)]
    pub fn copilot_personal_begin_now(
        &mut self,
        reads: CopilotPersonalReads,
    ) -> CopilotPersonalGeneration {
        let generation = self.copilot_personal_generation();
        self.copilot_personal_begin(reads, generation);
        generation
    }

    /// Whether the billing half has not been dropped since `generation` was
    /// taken: its token removed, or Billed to you unticked.
    #[must_use]
    pub fn copilot_billing_is_current(&self, generation: CopilotPersonalGeneration) -> bool {
        self.copilot_personal_generation.billing == generation.billing
    }

    /// Whether the seat reading has not been dropped since `generation` was
    /// taken: its token removed, or Personal unticked.
    #[must_use]
    pub fn copilot_seat_is_current(&self, generation: CopilotPersonalGeneration) -> bool {
        self.copilot_personal_generation.seat == generation.seat
    }

    /// Whether neither reading has been dropped since `generation` was taken.
    #[cfg(test)]
    #[must_use]
    pub fn copilot_personal_is_current(&self, generation: CopilotPersonalGeneration) -> bool {
        self.copilot_personal_generation == generation
    }

    /// Local usage was turned off, so nothing from the logs is kept. Back to the
    /// state a first walk starts from, which is what turning it on again needs.
    pub fn clear_claude(&mut self) {
        self.claude = None;
        self.claude_updated = None;
        self.claude_succeeded = None;
        self.claude_error = None;
        self.claude_loading = true;
    }

    #[must_use]
    pub fn plan(&self, provider: Provider) -> &PlanSource {
        match provider {
            Provider::Claude => &self.claude_plan,
            Provider::Codex => &self.codex_plan,
            Provider::Antigravity => &self.antigravity_plan,
        }
    }

    pub fn plan_mut(&mut self, provider: Provider) -> &mut PlanSource {
        match provider {
            Provider::Claude => &mut self.claude_plan,
            Provider::Codex => &mut self.codex_plan,
            Provider::Antigravity => &mut self.antigravity_plan,
        }
    }
}

// MARK: - View

/// One `LABEL … value` row. `None` renders the muted em dash — this is the one
/// place a missing figure becomes a string, so there is nowhere else for a
/// fabricated zero to sneak in.
fn provider_row(label: impl Into<String>, value: Option<String>) -> Value {
    match value {
        Some(text) => json!({
            "label": label.into(),
            "value": text,
            "valueColor": color::hex(color::INK),
        }),
        None => json!({
            "label": label.into(),
            "value": "—",
            "valueColor": color::hex(color::MUTED),
        }),
    }
}

/// One of the panel's three Claude state lines.
///
/// Carries its colour even though all three are muted, so the frontend never has
/// to know that they are — the Azure panel's equivalent line is muted for setup
/// and red for a failure, and one `{text, color}` shape across both keeps that
/// judgement on this side of the boundary in every case rather than most of them.
pub(crate) fn state_message(text: &str) -> Value {
    json!({ "text": text, "color": color::hex(color::MUTED) })
}

/// One Claude window row (`5H`, `WEEK`).
///
/// **No progress bar, deliberately.** the original's `fiveHourTokenLimit` and
/// `weeklyTokenLimit` are both `nil`, and its `windowRow` draws a bar only
/// `if let limit, limit > 0`. A bar needs a ceiling, the subscription publishes
/// none, and a bar against an invented ceiling would be a percentage of a number
/// nobody set — so the row carries no `bar` field at all rather than a null one
/// that reads as a feature waiting to be wired.
fn window_row(label: &str, totals: &UsageTotals) -> Value {
    json!({
        "label": label,
        "value": tokens(totals.total_tokens()),
        "valueColor": color::hex(color::GREEN),
    })
}

/// One metered provider's contribution to the panel: the rows the body paints,
/// and the two header lines it raises — the warning about its poller and the
/// clock dating its figures.
///
/// Three values because the three render in three different places, and the two
/// lines are returned **together with** the section rather than being rebuilt in
/// [`view`]: the rule deciding *which* failure a section reports — Neon's
/// consumption error outranking its invoice error, against consumption's own
/// clock — belongs beside the section that owns it, not in the loop that
/// collects them.
///
/// `warning` is `Null` for a healthy section exactly as [`status_footer`] has
/// always been, and `freshness` carries a null `text` for a current one, so
/// neither reaches the header when there is nothing to say.
struct ProviderView {
    section: Value,
    warning: Value,
    freshness: Value,
}

/// How old one metered section's figures are, named, as the header receives it.
///
/// The clock is `last_updated`, which is this provider's last **success** — the
/// very field [`status_footer`] promises `last ok` about, asked the other
/// question. `None` (nothing has ever been read) classifies to
/// [`Freshness::Unknown`], which publishes a null age rather than a zero: a
/// section that has never answered must not paint as the freshest thing on the
/// card, and must not reserve a blank line's worth of header either.
///
/// Attributed with `source`, because the panel has one header and three of
/// these: read at the same moment, two sections emit the byte-identical
/// `as of 23h ago`, and a line carrying it twice names neither of them.
///
/// `cadence_secs` is the operator's `PanelInterval::UsageProviders`, not
/// [`provider_stale_after_secs`]. The two are deliberately different edges — a
/// reading stops being current after one whole cycle, and the *warning* only
/// fires once the poller looks stuck — which is the window neither field can
/// express alone.
fn provider_freshness<S>(
    id: &str,
    of: NameOf<'_>,
    state: &ProviderState<S>,
    cadence_secs: u64,
    now: u64,
) -> Value {
    attributed_freshness_payload(
        &section_name(id, of),
        Freshness::classify(
            state.last_updated.map(|at| now.saturating_sub(at)),
            cadence_secs,
        ),
    )
}

/// The Neon section: month-to-date compute, storage, estimated charges, and
/// the last finalized invoice.
fn neon_section(
    state: &ProviderState<NeonUsageSummary>,
    invoice: &ProviderState<NeonInvoiceSummary>,
    rates: NeonRates,
    cadence_secs: u64,
    now: u64,
) -> ProviderView {
    let summary = state.summary;
    let mut rows = vec![
        provider_row(
            "NEON COMPUTE (MTD)",
            cu_hours(summary.and_then(|s| s.compute_unit_hours())),
        ),
        provider_row(
            "NEON STORAGE",
            gibibytes(summary.and_then(|s| s.storage_gib())),
        ),
    ];
    // Absent, not "—", when unpriced or unmeasured: rates unset is setup, and
    // an estimate over unknown usage would be a fabricated number.
    if let Some(estimate) = summary
        .and_then(|s| usage::neon::estimate_usd(s, rates.usd_per_cu_hour, rates.usd_per_gib_month))
    {
        rows.push(provider_row(
            "NEON EST. CHARGES (MTD)",
            Some(format!("≈ ${estimate:.2}")),
        ));
    }
    rows.push(provider_row(
        "NEON LAST INVOICE",
        invoice_amount(invoice.summary.as_ref()),
    ));

    ProviderView {
        section: json!({
            "id": NEON_ID,
            "rows": rows,
        }),
        // Consumption's error owns the warning — it is the section's primary
        // content; the invoice's reason shows only when consumption is healthy.
        // The "last ok" age is always consumption's `last_updated`, even when
        // the displayed error text is the invoice's: one warning per section,
        // and consumption is the age that matters here since the invoice is a
        // slow-moving monthly figure anyway.
        warning: attributed_status_footer(
            &section_name(NEON_ID, NameOf::default()),
            state.last_updated,
            state
                .last_error
                .as_deref()
                .or(invoice.last_error.as_deref()),
            now,
            provider_stale_after_secs(cadence_secs),
        ),
        // Consumption's clock too, because it is this section's primary
        // content. The invoice is a monthly figure whose own age says nothing a
        // reader can act on.
        freshness: provider_freshness(NEON_ID, NameOf::default(), state, cadence_secs, now),
    }
}

/// The Sentry section: accepted error events over the rolling window, with an
/// optional quota bar.
///
/// The bar needs **both** a configured quota and a known count. A quota with no
/// count would draw an empty green bar that reads "well under quota" when the
/// truth is "we have no idea", which is the fabricated-zero bug wearing a
/// different shape.
fn sentry_section(
    state: &ProviderState<SentryUsageSummary>,
    quota: u64,
    cadence_secs: u64,
    now: u64,
) -> ProviderView {
    let accepted = state.summary.and_then(|s| s.accepted_error_events());
    let bar = match (quota, accepted) {
        (0, _) | (_, None) => Value::Null,
        (quota, Some(accepted)) => {
            progress_bar(accepted as f64 / quota as f64, QUOTA_AMBER_AT, QUOTA_RED_AT)
        }
    };
    ProviderView {
        section: json!({
            "id": SENTRY_ID,
            "rows": [provider_row(
                format!("SENTRY ERRORS ({}D)", usage::sentry::query::WINDOW_DAYS),
                events(accepted),
            )],
            "bar": bar,
        }),
        warning: attributed_status_footer(
            &section_name(SENTRY_ID, NameOf::default()),
            state.last_updated,
            state.last_error.as_deref(),
            now,
            provider_stale_after_secs(cadence_secs),
        ),
        freshness: provider_freshness(SENTRY_ID, NameOf::default(), state, cadence_secs, now),
    }
}

/// USD to the cent. Sub-cent figures render `$0.00`, which is honest: at
/// month-to-date scale the rows that matter are dollars, and a `$0.0004`
/// would be precision nobody can act on dressed as significance.
#[must_use]
pub fn usd(amount: Option<f64>) -> Option<String> {
    amount.map(|a| format!("${a:.2}"))
}

/// The Vercel section: what the month costs, what it costs *beyond the plan*,
/// and where the money goes.
///
/// Two totals rather than one because they answer different questions.
/// `EffectiveCost` amortizes the subscription and is what Vercel costs to run;
/// `BilledCost` is what an invoice would add on top, and on a plan with
/// included allowance it is usually near zero. Headlining the second would
/// report two cents for an account spending real money.
fn vercel_section(
    state: &ProviderState<VercelUsageSummary>,
    cadence_secs: u64,
    now: u64,
) -> ProviderView {
    let summary = state.summary.as_ref();
    let mut rows = vec![
        provider_row(
            "VERCEL SPEND (MTD)".to_owned(),
            usd(summary.and_then(VercelUsageSummary::effective_usd)),
        ),
        provider_row(
            "VERCEL BEYOND PLAN".to_owned(),
            usd(summary.and_then(VercelUsageSummary::billed_usd)),
        ),
    ];
    // The costliest services, named. The plan itself leads this list — it
    // arrives as a `Usage` row called "Pro" — which is the truth about where
    // the money goes even though it is not a lever.
    for svc in summary
        .map(VercelUsageSummary::top_services)
        .unwrap_or_default()
    {
        rows.push(provider_row(
            svc.name.to_uppercase(),
            usd(Some(svc.effective_usd)),
        ));
    }
    ProviderView {
        section: json!({
            "id": VERCEL_ID,
            "rows": rows,
            "bar": Value::Null,
        }),
        warning: attributed_status_footer(
            &section_name(VERCEL_ID, NameOf::default()),
            state.last_updated,
            state.last_error.as_deref(),
            now,
            provider_stale_after_secs(cadence_secs),
        ),
        freshness: provider_freshness(VERCEL_ID, NameOf::default(), state, cadence_secs, now),
    }
}

/// The sentence for a Usage panel with no section to show, or `None` while one
/// is still to come.
///
/// Only a provider a pass has seen to be `Absent` may paint a setup instruction,
/// so this says so only when all three are. A provider that could not be read
/// says why instead.
fn no_section_message(state: &UsageState) -> Value {
    use crate::settings::{ADD_SOURCE_LABEL, OPEN_LABEL, SOURCES_LABEL};
    let undecided =
        state.neon.is_undecided() || state.sentry.is_undecided() || state.vercel.is_undecided();
    let reason = [
        state.neon.last_error.as_deref(),
        state.sentry.last_error.as_deref(),
        state.vercel.last_error.as_deref(),
    ]
    .into_iter()
    .flatten()
    .next();
    if undecided {
        state_message(PROVIDERS_LOADING_MESSAGE)
    } else if let Some(reason) = reason {
        state_message(reason)
    } else {
        state_message(&format!(
            "No cloud usage yet \u{2014} add Neon, Sentry or Vercel in \
             {OPEN_LABEL} \u{2192} {SOURCES_LABEL} \u{2192} {ADD_SOURCE_LABEL}"
        ))
    }
}

/// The Usage panel's payload: the metered providers and nothing else.
///
/// `quota` is the store's `sentry_monthly_event_quota` and `rates` its
/// `neon_usd_per_cu_hour` / `neon_usd_per_gib_month` — both read at render time
/// rather than captured by the poller, because changing either must repaint the
/// panel without waiting out an hourly cadence for a number no API call is
/// involved in.
///
/// `cadence_secs` is the operator's cadence for the **metered providers**
/// (`PanelInterval::UsageProviders`), and it is what each section's clock on the
/// panel's `freshness` line is classified against. Read at render time for the
/// same reason as the two above: a shortened interval must re-date the sections
/// now rather than an hour from now.
#[must_use]
pub fn view(
    state: &UsageState,
    quota: u64,
    rates: NeonRates,
    cadence_secs: u64,
    now: u64,
) -> Value {
    let kind = PanelKind::Usage;

    // `is_present`, not `!is_absent`: a provider nobody has looked for yet
    // contributes no markup, exactly as an unconfigured one does. The section
    // appears once a pass has read its key — which is `begin()`, before the
    // request, so its first frame is a loading line rather than the row of em
    // dashes a failure-first appearance used to produce.
    let configured = [
        state
            .neon
            .configured
            .is_present()
            .then(|| neon_section(&state.neon, &state.neon_invoice, rates, cadence_secs, now)),
        state
            .sentry
            .configured
            .is_present()
            .then(|| sentry_section(&state.sentry, quota, cadence_secs, now)),
        state
            .vercel
            .configured
            .is_present()
            .then(|| vercel_section(&state.vercel, cadence_secs, now)),
    ];
    let mut warnings: Vec<Value> = Vec::new();
    let mut clocks: Vec<Value> = Vec::new();
    let mut providers: Vec<Value> = Vec::new();
    for provider in configured.into_iter().flatten() {
        providers.push(provider.section);
        warnings.push(provider.warning);
        clocks.push(provider.freshness);
    }

    json!({
        "id": kind.id(),
        "title": kind.title(),
        // This panel has no one figure of its own to lead with.
        "trailing": "",
        // A panel with no section still says why, or its Full view is blank.
        "message": if providers.is_empty() { no_section_message(state) } else { Value::Null },
        // ONE line for the whole panel — every metered section's warning, each
        // naming itself. There is deliberately no `footer` on a section: a
        // warning under the body is what made the card grow and shove the rest
        // of the cockpit around (#351), so the payload gives the frontend
        // nowhere to put one.
        "footer": merged_footer(&warnings),
        // And ONE clock line, beside it in the same header and never folded
        // into it: `footer` says the poller is late, this says how old the
        // figures are, and between the two edges only this one speaks (#338).
        // A section carries no `freshness` key for the same reason it carries no
        // `footer` — the line appeared and disappeared with a missed poll, and
        // in the body that cost the card a line of height (#355).
        "freshness": merged_freshness(&clocks),
        "providers": providers,
        // Any provider still waiting on its first answer keeps the frontend on
        // its fast refresh, and so does one no pass has read yet. Published
        // rather than inferred from the message text, which this boundary never
        // asks the frontend to read.
        "loading": state.neon.is_loading()
            || state.sentry.is_loading()
            || state.vercel.is_loading()
            || state.neon.is_undecided()
            || state.sentry.is_undecided()
            || state.vercel.is_undecided(),
    })
}

/// What this machine's rollups contribute to the AI Usage panel.
struct Rollups {
    /// The state line when there is nothing to list, or `Null`.
    message: Value,
    heading: Value,
    windows: Value,
    projects: Value,
}

impl Rollups {
    /// Local usage is off: nothing to say, and nothing retained may show.
    fn off() -> Self {
        Rollups {
            message: Value::Null,
            heading: Value::Null,
            windows: Value::Array(vec![]),
            projects: Value::Null,
        }
    }

    /// Three states, in the original's own order: no summary at all (loading, or
    /// a log root we could not locate), a summary that measured nothing, and
    /// content. The heading is `Null` with no rows under it: the message above
    /// the body already names that state, and a heading over nothing would be a
    /// second, emptier way of saying it.
    fn of(state: &UsageState) -> Self {
        let none = |message: &str| Rollups {
            message: state_message(message),
            heading: Value::Null,
            windows: Value::Array(vec![]),
            projects: Value::Null,
        };
        match &state.claude {
            None if state.claude_loading => none(LOADING_MESSAGE),
            None => none(NO_DATA_MESSAGE),
            Some(summary) if summary.last_7d.total_tokens() == 0 => none(EMPTY_MESSAGE),
            Some(summary) => Rollups {
                message: Value::Null,
                heading: json!(MACHINE_HEADING),
                // `LAST 5H` / `LAST 7D`, never `5H` / `WEEK`: the plan meters
                // above are `5h` and `Week`, and a token count read as a share
                // of a limit is the confusion the two labels exist to prevent.
                windows: json!([
                    window_row("LAST 5H", &summary.last_5h),
                    window_row("LAST 7D", &summary.last_7d),
                ]),
                // Absent, not empty: the original renders the divider and the
                // heading only `if !summary.projectsLast7d.isEmpty`.
                projects: if summary.projects_last_7d.is_empty() {
                    Value::Null
                } else {
                    json!({
                        "label": "TOP PROJECTS (7D)",
                        "rows": summary
                            .projects_last_7d
                            .iter()
                            .take(4)
                            .map(|item| json!({
                                "name": item.name,
                                "value": tokens(item.totals.total_tokens()),
                                "dotColor": color::hex(color::GREEN_DIM),
                            }))
                            .collect::<Vec<_>>(),
                    })
                },
            },
        }
    }
}

/// One vendor's API spend for the AI Usage panel, once a pass has found its
/// Admin key. `label` names the vendor, because both vendors' figures share one
/// panel.
fn api_section(
    id: &str,
    label: &str,
    state: &ProviderState<ApiSpendSummary>,
    cadence_secs: u64,
    now: u64,
) -> Option<ProviderView> {
    if !state.configured.is_present() {
        return None;
    }
    let summary = state.summary.as_ref();
    let mut section = provider_row(label, usd(summary.and_then(ApiSpendSummary::usd)));
    section["id"] = json!(id);
    // How far the figure reaches, which is not when it was read: Anthropic's
    // lag by hours. The header's clock answers the other question.
    section["note"] = summary
        .and_then(ApiSpendSummary::refreshed_at)
        .map_or(Value::Null, |at| {
            let age = now.saturating_sub(u64::try_from(at.timestamp()).unwrap_or(now));
            json!(format!("counted {}", relative_age(age)))
        });
    Some(ProviderView {
        section,
        warning: attributed_status_footer(
            &section_name(id, NameOf::default()),
            state.last_updated,
            state.last_error.as_deref(),
            now,
            provider_stale_after_secs(cadence_secs),
        ),
        freshness: provider_freshness(id, NameOf::default(), state, cadence_secs, now),
    })
}

/// A Copilot quantity: a whole number whole, anything else to one decimal.
fn quantity(n: f64) -> String {
    if (n - n.round()).abs() < 0.05 {
        format!("{:.0}", n.round())
    } else {
        format!("{n:.1}")
    }
}

/// The note under a Copilot billing half: what was used, what the plan covered, and the
/// premium requests, each only if it was measured. `None` when none was, so no
/// claim is made at all.
fn copilot_note(usage: &CopilotUsage) -> Option<String> {
    let plural = |n: f64, one: &'static str, many: &'static str| {
        if (n - 1.0).abs() < 1e-9 {
            one
        } else {
            many
        }
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(used) = usage.credits.used {
        parts.push(format!(
            "{} {} used",
            quantity(used),
            plural(used, "credit", "credits")
        ));
    }
    if let Some(included) = usage.credits.included {
        parts.push(format!("{} included", quantity(included)));
    }
    if let Some(requests) = usage.premium.as_ref().and_then(|p| p.used) {
        parts.push(format!(
            "{} {}",
            quantity(requests),
            plural(requests, "premium request", "premium requests")
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" \u{00b7} "))
}

/// One Copilot billing half for the Copilot card's `halves`, once a pass has
/// found it set up: `Additional usage` (GitHub's term) and the billed USD (`—`
/// when unmeasured), `owner` (whose bill it is: the organization's login, or
/// `billed to {login}` for the person), the note, and the `products` under it:
/// every product the report named, each with its share of the top models
/// beneath it. The owner is a line of its own so the tile's width can never cut
/// off the dollars. **No plan meter**: the billing API reports no pool. The
/// owner's own limit is the card's seat meter ([`copilot_seat_view`]).
fn copilot_section(
    id: &str,
    state: &CopilotState,
    cadence_secs: u64,
    now: u64,
) -> Option<ProviderView> {
    if !state.read.configured.is_present() {
        return None;
    }
    let summary = state.read.summary.as_ref();
    let owner = copilot_owner(id, &state.login);
    let mut section = provider_row(
        COPILOT_HALF_LABEL.to_owned(),
        usd(summary.and_then(|s| s.credits.billed_usd)),
    );
    section["id"] = json!(id);
    section["owner"] = owner.map_or(Value::Null, Value::String);
    section["note"] = summary
        .and_then(copilot_note)
        .map_or(Value::Null, Value::String);
    section["products"] = json!(summary
        .map(|s| s.credits.products.as_slice())
        .unwrap_or_default()
        .iter()
        .map(|p| json!({
            "name": p.product.as_deref().unwrap_or(PRODUCT_NOT_NAMED),
            // An unmeasured product is `—`, never a partial sum.
            "value": p.quantity.map_or_else(|| "\u{2014}".to_owned(), quantity),
            "dotColor": color::hex(color::GREEN_DIM),
            "models": p.models.iter().map(|m| json!({
                "name": m.model,
                "value": quantity(m.quantity),
                "dotColor": color::hex(color::GREEN_DIM),
            })).collect::<Vec<_>>(),
        }))
        .collect::<Vec<_>>());
    Some(ProviderView {
        section,
        warning: attributed_status_footer(
            &section_name(id, half_of(&state.login)),
            state.read.last_updated,
            state.read.last_error.as_deref(),
            now,
            provider_stale_after_secs(cadence_secs),
        ),
        freshness: provider_freshness(id, half_of(&state.login), &state.read, cadence_secs, now),
    })
}

/// The Copilot card's seat view, once a pass has found Personal set up:
/// `Copilot · Business` and its one spend-cap meter, built by the viewmodel's
/// `plan_row` so it takes the plan rows' meter, colours and red rule. Its `⚠`
/// line and clock are its own, attributed to `copilot-plan`.
fn copilot_seat_view(
    state: &CopilotPlanState,
    cadence_secs: u64,
    now: u64,
) -> Option<ProviderView> {
    if !state.read.configured.is_present() {
        return None;
    }
    Some(ProviderView {
        section: crate::plan_usage::copilot_seat_section(state, now),
        warning: attributed_status_footer(
            &section_name(COPILOT_PLAN_ID, seat_of(&state.read)),
            state.read.last_updated,
            state.read.last_error.as_deref(),
            now,
            provider_stale_after_secs(cadence_secs),
        ),
        freshness: provider_freshness(
            COPILOT_PLAN_ID,
            seat_of(&state.read),
            &state.read,
            cadence_secs,
            now,
        ),
    })
}

/// The sentence for a panel with no part to show. Only an `Absent` key may paint
/// the setup instruction, so it waits on **every** vendor's key: an unread one
/// may well be stored, and an unreadable one is not known to be absent.
///
/// In order: any key still unread gives the loading line; any key that could not
/// be read gives no message at all, because its failure is said once, as its own
/// `⚠` line in the header (the Full view never says a sentence twice, #656);
/// otherwise every key was read and is absent. The setup sentence is then true,
/// unless a host that is asked for its plans has not answered (`awaiting`,
/// `plan_usage::awaiting_hosts`): it may have one, so the tile names it instead.
pub(crate) fn nothing_added_message(reads: &[KeyRead], awaiting: Option<&str>) -> Value {
    if reads.iter().any(|read| read.undecided) {
        return state_message(PROVIDERS_LOADING_MESSAGE);
    }
    if reads.iter().any(|read| read.error.is_some()) {
        return Value::Null;
    }
    state_message(&match awaiting {
        Some(hosts) => crate::settings::awaiting_hosts_message("AI", hosts),
        None => crate::settings::none_added_message(),
    })
}

/// The AI Usage panel's payload: Claude's, Codex's and Copilot's plan limits, the
/// Anthropic and OpenAI API spend, and this machine's Claude Code rollups, each
/// only if the operator added it, and the Claude and Codex plans `hosts` report
/// whatever this machine's own switches say (turning it on at the host is the
/// opt-in).
///
/// The body reads plans (Claude, Codex, each a card per subscription, then the one Copilot card: its seat's
/// limit, then its `halves`, the organization's then the person's additional
/// usage, each when set up), API spend (`apis`, Anthropic then OpenAI, always
/// present and empty when neither is on), then the rollups, and the header's
/// warning and clock lines read in that same order.
///
/// `inputs` is read at render time rather than captured by the poller: taking a
/// part off must hide it now, not after the next poll has dropped it.
///
/// Each Claude and Codex card's clock is dated against its own source's interval
/// (`viewmodel::plan_sources`), Antigravity's against `inputs.cadence_secs`, and API spend's and
/// Copilot's against `inputs.spend_cadence_secs`. The rollups contribute no clock, only a
/// warning: they are on the much faster `PanelInterval::ClaudeRollups` cadence,
/// and the warning already measures it.
#[must_use]
pub fn ai_usage_view(
    state: &UsageState,
    inputs: PlanInputs,
    hosts: &[(uuid::Uuid, String, crate::HostPlans)],
    now: u64,
) -> Value {
    let kind = PanelKind::AiUsage;
    let logs_on = inputs.claude_local_logs;
    let Rollups {
        message,
        heading,
        windows,
        projects,
    } = if logs_on {
        Rollups::of(state)
    } else {
        Rollups::off()
    };
    let mut apis: Vec<Value> = Vec::new();
    let plan_views: Vec<(Provider, crate::plan_usage::PlanView)> = Provider::ALL
        .into_iter()
        .map(|p| {
            let view = crate::plan_usage::view(p, state.plan(p), hosts, inputs, now);
            (p, view)
        })
        .collect();
    let anthropic = api_section(
        ANTHROPIC_API_ID,
        ANTHROPIC_API_LABEL,
        &state.anthropic_api,
        inputs.spend_cadence_secs,
        now,
    );
    let openai = api_section(
        OPENAI_API_ID,
        OPENAI_API_LABEL,
        &state.openai_api,
        inputs.spend_cadence_secs,
        now,
    );

    // Each Copilot part is a flag, read here so that unticking it removes its
    // piece of the card on this frame: the organization half, the seat and the
    // personal half. Removing Personal's token takes both personal readings
    // with it (`unconfigure_spend`).
    let personal = inputs.copilot_personal;
    let copilot_plan = copilot_seat_view(&state.copilot_plan, inputs.spend_cadence_secs, now)
        .filter(|_| personal.seat);
    let copilot_views = [
        (
            COPILOT_ORG_ID,
            &state.copilot_org,
            inputs.copilot_org,
            true,
            copilot_section(
                COPILOT_ORG_ID,
                &state.copilot_org,
                inputs.spend_cadence_secs,
                now,
            )
            .filter(|_| inputs.copilot_org),
        ),
        // Never `flagged`: a store from before the personal parts were split
        // reads Billed to you as on even with no token, and a flag with no
        // token to read must not wait forever. Its pass begins it.
        (
            COPILOT_PERSONAL_ID,
            &state.copilot_personal,
            personal.billing,
            false,
            copilot_section(
                COPILOT_PERSONAL_ID,
                &state.copilot_personal,
                inputs.spend_cadence_secs,
                now,
            )
            .filter(|_| personal.billing),
        ),
    ];

    // The figure on the Claude Code row, "" rather than a fabricated 0: with no
    // summary there is no claim to make about today, and the original's
    // `trailingLabel` returns the empty string there. A summary that measured an
    // empty week is the same: the tile says `EMPTY_MESSAGE` and never infers
    // `0 today` from it (#913). "" is not the row's absence: the row is painted
    // whenever `claudeLogsOn`, with `—` and `rollupsMessage` as its reason.
    let claude_today = state
        .claude
        .as_ref()
        .filter(|summary| logs_on && summary.last_7d.total_tokens() > 0)
        .map_or_else(String::new, |summary| {
            format!("{} today", tokens(summary.today.total_tokens()))
        });
    // A tile covering several vendors must not show an unlabelled Claude figure.
    let trailing = if claude_today.is_empty() {
        String::new()
    } else {
        format!("{CLAUDE_CODE_LABEL} \u{00b7} {claude_today}")
    };

    // Header lines in body order: plans, API spend, then the rollups last, as the
    // `claude-today` row (named `Claude Code` by `section_name`), so a warning about
    // the logs does not read as one about Claude's plan. Each is kept with its row id in `lines`.
    // `footer` is the merged all-rows warning line every AI Usage tile carries;
    // a tile scoped to one vendor rebuilds only `freshness`, `loading` and
    // `message` from its own rows (`tile_scope::ai_header`).
    let claude_loading = logs_on && state.claude_loading;
    // One line per card. A provider with none, off here and at every host, keeps
    // one under its own id, which is what says it isn't set up. It cannot say so
    // while a host that may have the plan is yet to answer (`awaiting`).
    let awaiting = crate::plan_usage::awaiting_hosts(hosts);
    let plan_lines = |provider: Provider, view: &crate::plan_usage::PlanView| -> Vec<Value> {
        if view.ids.is_empty() {
            let id = crate::plan_usage::section_id(provider);
            let off = KeyRead::default();
            let mut line = ai_line(id, false, Value::Null, Value::Null, false, off);
            if crate::plan_usage::meta(provider).borrows_sign_in {
                line["awaiting"] = json!(awaiting);
            }
            return vec![line];
        }
        view.ids
            .iter()
            .zip(view.warnings.iter().zip(&view.clocks))
            .map(|(id, (warning, clock))| {
                let (warning, clock) = (warning.clone(), clock.clone());
                ai_line(id, true, warning, clock, view.loading, KeyRead::default())
            })
            .collect()
    };
    let mut lines: Vec<Value> = Vec::new();
    // Copilot's seat sits between Codex and Antigravity in body order, matching
    // `dashboard::PLAN_ROW_IDS`.
    let plan_read = &state.copilot_plan.read;
    let plan_key = if personal.seat {
        plan_read.key_read()
    } else {
        KeyRead::default()
    };
    let plan_loading = personal.seat && (plan_read.is_loading() || plan_read.is_undecided());
    let (plan_on, plan_warning, plan_clock, copilot_seat_section) = match copilot_plan {
        Some(v) => (true, v.warning, v.freshness, Some(v.section)),
        None => (
            false,
            attributed_status_footer(
                &section_name(COPILOT_PLAN_ID, seat_of(plan_read)),
                None,
                plan_key.error.as_deref(),
                now,
                provider_stale_after_secs(inputs.spend_cadence_secs),
            ),
            Value::Null,
            None,
        ),
    };
    let mut copilot_line = Some(ai_line(
        COPILOT_PLAN_ID,
        plan_on,
        plan_warning,
        plan_clock,
        plan_loading,
        plan_key,
    ));
    for (provider, view) in &plan_views {
        if *provider == Provider::Antigravity {
            if let Some(line) = copilot_line.take() {
                lines.push(line);
            }
        }
        lines.extend(plan_lines(*provider, view));
    }
    if let Some(line) = copilot_line.take() {
        lines.push(line);
    }
    for (id, key, view) in [
        (ANTHROPIC_API_ID, &state.anthropic_api, anthropic),
        (OPENAI_API_ID, &state.openai_api, openai),
    ] {
        // A key not read yet holds the row loading although it has no section.
        let loading = key.is_loading() || key.is_undecided();
        let on = view.is_some();
        let read = key.key_read();
        let (warning, clock) = match view {
            Some(v) => {
                apis.push(v.section);
                (v.warning, v.freshness)
            }
            // A key the credential store would not hand over has no section,
            // so nothing else would say so: it warns, named by `section_name` (the id
            // still scopes it), in the shape a section's own warning has. A key merely unread warns
            // of nothing; it is loading.
            None => (
                attributed_status_footer(
                    &section_name(id, NameOf::default()),
                    None,
                    read.error.as_deref(),
                    now,
                    provider_stale_after_secs(inputs.spend_cadence_secs),
                ),
                Value::Null,
            ),
        };
        lines.push(ai_line(id, on, warning, clock, loading, read));
    }
    // Copilot's billing halves, after API spend: a half that is not set up is
    // no entry and says nothing. A configured half's failure, stale clock and
    // unreadable key are warnings named by `section_name`, as for the Admin keys,
    // and a half never asks for attention. The halves ride the Copilot card.
    let mut halves: Vec<Value> = Vec::new();
    for (id, half, gated, flagged, view) in copilot_views {
        let on = view.is_some();
        // A ticked organization half with nothing read yet (the part was just
        // ticked, or its figure was just dropped) is waiting on its pass, not
        // off: the flag is what says it is on, and no pass has said otherwise.
        let awaiting = flagged && gated && half.read.configured.is_absent();
        let read = if awaiting {
            KeyRead {
                undecided: true,
                error: None,
            }
        } else if gated {
            half.read.key_read()
        } else {
            KeyRead::default()
        };
        let loading = awaiting || (gated && (half.read.is_loading() || half.read.is_undecided()));
        let (warning, clock) = match view {
            Some(v) => {
                halves.push(v.section);
                (v.warning, v.freshness)
            }
            None if gated => (
                attributed_status_footer(
                    &section_name(id, half_of(&half.login)),
                    None,
                    read.error.as_deref(),
                    now,
                    provider_stale_after_secs(inputs.spend_cadence_secs),
                ),
                Value::Null,
            ),
            None => (Value::Null, Value::Null),
        };
        lines.push(ai_line(id, on, warning, clock, loading, read));
    }
    let rollups_warning = if logs_on {
        attributed_status_footer(
            &section_name(crate::dashboard::CLAUDE_TODAY_ID, NameOf::default()),
            state.claude_succeeded,
            state.claude_error.as_deref(),
            now,
            state.claude_stale_after_secs(),
        )
    } else {
        Value::Null
    };
    lines.push(ai_line(
        crate::dashboard::CLAUDE_TODAY_ID,
        logs_on,
        rollups_warning,
        Value::Null,
        claude_loading,
        KeyRead::default(),
    ));
    let warnings: Vec<Value> = lines.iter().map(|l| l["warning"].clone()).collect();
    let clocks: Vec<Value> = lines.iter().map(|l| l["clock"].clone()).collect();
    let loading = lines.iter().any(|l| l["loading"] == true);

    let mut copilot_card = crate::plan_usage::copilot_card(copilot_seat_section, halves);
    let mut plans: Vec<Value> = Vec::new();
    let plan_views_any = plan_views.iter().any(|(_, view)| !view.ids.is_empty());
    for (provider, view) in plan_views {
        if provider == Provider::Antigravity {
            if let Some(card) = copilot_card.take() {
                plans.push(card);
            }
        }
        plans.extend(view.sections);
    }
    if let Some(card) = copilot_card.take() {
        plans.push(card);
    }
    // The setup sentence is for no part at all; a rollups line or a plan or
    // spend figure is something to show instead.
    let any_part = logs_on
        || plan_views_any
        || inputs.copilot_org
        || plan_on
        || !apis.is_empty()
        || plans.iter().any(|p| p["id"] == COPILOT_PLAN_ID);
    let rollups_message = message.clone();
    let message = if any_part {
        message
    } else {
        // Copilot's token is held by whichever personal readings are on, so
        // each of those is a key the sentence waits on; one that is off reads
        // nothing and is no evidence either way.
        let mut reads = vec![state.anthropic_api.key_read(), state.openai_api.key_read()];
        if personal.billing {
            reads.push(state.copilot_personal.read.key_read());
        }
        if personal.seat {
            reads.push(state.copilot_plan.read.key_read());
        }
        nothing_added_message(&reads, awaiting.as_deref())
    };
    json!({
        "id": kind.id(),
        "title": kind.title(),
        "trailing": trailing,
        "claudeToday": claude_today,
        // The operator's switch, read at render time: the overview tile paints
        // its Claude Code row whenever this is true, `—` with `rollupsMessage`
        // as the reason while `claudeToday` is empty (#913).
        "claudeLogsOn": logs_on,
        "message": message,
        // The rollups' own state line, apart from the setup sentence, for a
        // tile scoped to Claude Code to rebuild `message` from.
        "rollupsMessage": rollups_message,
        // The heading over this machine's own rollups, which sit under the
        // plan meters: the two answer different questions (what this machine
        // burned, and how much of the subscription is used), so the panel
        // names the line between them rather than leaving it to layout.
        "machineHeading": heading,
        "windows": windows,
        "projects": projects,
        "footer": merged_footer(&warnings),
        "freshness": merged_freshness(&clocks),
        // Per row, in body order: one per plan card, or one under the
        // provider's id when it has none, and always one for every other row.
        // `{id, on, warning, clock,
        // loading, undecided, unreadable}`. `on`: the part is set up. `undecided`:
        // the row's key is not read yet. `unreadable`: the credential store would
        // not answer for it, so it has no section and its failure is its warning
        // (both are `false` for a row with no key). A Claude or Codex line with no
        // card also has `awaiting`: the hosts yet to answer for it, or null. `footer`, `freshness` and
        // `loading` are these merged; a narrowed tile rebuilds only `freshness`,
        // `loading` and `message` from its own rows, and keeps `footer` whole.
        "lines": lines,
        "plans": plans,
        "apis": apis,
        "loading": loading,
    })
}

/// One row's header contributions: whether its part is on, its warning and
/// clock segments (both `Null` when it has none), whether it is still waiting
/// on a read, and how far a pass has got with its own key.
///
/// `warning` is the row's `⚠` segment and is part of the merged `footer` every
/// AI Usage tile carries; `clock` and `loading` are what a narrowed tile rebuilds
/// its own `freshness` and `loading` from. `undecided` (its key is not read yet)
/// and `unreadable` (the credential store would not answer, so the row has no
/// section and its failure is its warning) say how far a pass has got with the
/// row's own key; they are `false` for a row with no key.
fn ai_line(id: &str, on: bool, warning: Value, clock: Value, loading: bool, key: KeyRead) -> Value {
    json!({"id": id, "on": on, "warning": warning, "clock": clock, "loading": loading,
        "undecided": key.undecided, "unreadable": !on && key.error.is_some()})
}

// MARK: - Fixtures

/// Which rendering `--dump-usage` should produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fixture {
    /// Everything measured: Claude content, the Claude and Codex plans (Claude's an Ultra
    /// plan with no 5-hour window and a Fable week running out early, Codex's
    /// a session too young to project), Copilot's own-limit plan row (a business seat), both vendors' API spend, Neon figures
    /// + last invoice, Sentry count + bar.
    Measured,
    /// [`Fixture::Measured`] with every plan meter green and under pace, plus a
    /// Vercel reading, for the website's Usage card and the README's full image
    /// (#685). Kept apart from `Measured` so
    /// the e2e suite's fixture stays at two providers; the reading goes through
    /// the same `ProviderState` and section a poll fills.
    Showcase,
    /// Both providers configured and answering, neither measuring anything —
    /// the em-dash path, with the quota set and the bar therefore suppressed.
    Unmeasured,
    /// No Claude summary and no provider configured.
    Empty,
    /// Local usage on and no `~/.claude/projects` to read: the Claude Code row
    /// is `—` with the missing-logs reason, and nothing else is added (#913).
    MissingLogs,
    /// The plan block's edge cases: an Enterprise seat's budget with no
    /// windows and no plan name, beside a Codex that failed before any
    /// reading. Claude content, no metered provider.
    PlanEdges,
    /// Anthropic is refusing the Claude plan read (a 429 after a reading six
    /// hours ago), so the Claude row shows Claude Code's status-line figures,
    /// labelled as such and current, so nothing warns. Claude content; Codex and the metered providers off.
    StatusLine,
    /// Claude's plans from two hosts ([`fixture_hosts`]). This machine's sign-in
    /// has expired and its last reading is old; one host has a current reading of
    /// the same subscription, the other of a second one whose plan has the same
    /// name. Two cards, and nothing warns. Claude's plan alone is on.
    PlanHosts,
}

/// A hand-made state for the offline fixtures.
///
/// Hand-made rather than a real poll for the same reason the Containers fixture
/// is: the states worth testing (a Neon plan without consumption history, a
/// Sentry org with no ingest, a quota bar past amber) cannot be produced on
/// demand by whichever machine runs the dump.
///
/// **Two clocks, because the panel has two.** Claude's log walk lands at
/// `claude_at`, the metered providers' last success at `providers_at`. Separate
/// arguments because they are separate cadences, and the `--stale` fixture is
/// about the slow one: aging both together would date the Claude rollups 23h
/// back as well — a second, unrelated staleness on the same card, in a fixture
/// whose whole job is to show what one hour past the *providers'* cycle looks
/// like.
#[must_use]
pub fn fixture_state(kind: Fixture, claude_at: u64, providers_at: u64) -> UsageState {
    let at = providers_at;
    let mut state = UsageState::new();
    match kind {
        Fixture::Empty | Fixture::MissingLogs => {
            state.apply_claude(None, claude_at, Some(NO_LOG_ROOT_MESSAGE.to_owned()));
        }
        Fixture::Measured | Fixture::Showcase => {
            state.apply_claude(Some(fixture_summary()), claude_at, None);
            // Read at the providers' clock, reset times from the render's: a
            // stale dump moves only when the plans were read, so its rows and
            // meters are the healthy dump's. Only the pace goes: a stale
            // reading projects nothing.
            let plans = if kind == Fixture::Showcase {
                showcase_plans(claude_at)
            } else {
                measured_plans(claude_at)
            };
            for (provider, reading) in plans {
                state.plan_mut(provider).state.succeeded(reading, at, None);
            }
            state.anthropic_api.succeeded(
                ApiSpendSummary::Measured {
                    usd: 412.80,
                    refreshed_at: chrono::DateTime::from_timestamp(
                        i64::try_from(claude_at.saturating_sub(3 * 3_600)).unwrap_or(0),
                        0,
                    ),
                },
                at,
                None,
            );
            state.openai_api.succeeded(
                ApiSpendSummary::Measured {
                    usd: 86.12,
                    refreshed_at: None,
                },
                at,
                None,
            );
            // Invented figures and logins (the repo is public). The org half
            // carries a premium line; the personal half is credits only.
            state.copilot_org.login = "example-org".to_owned();
            state.copilot_org.read.succeeded(
                CopilotUsage {
                    credits: fixture_copilot(&[
                        ("Copilot", "model-alpha", 600.0),
                        ("Copilot", "model-beta", 300.0),
                        ("Code Quality", "model-gamma", 120.0),
                        ("Code Quality", "model-delta", 80.0),
                    ]),
                    premium: Some(fixture_copilot(&[("Copilot", "model-alpha", 40.0)])),
                },
                at,
                None,
            );
            state.copilot_personal.login = "example-user".to_owned();
            state.copilot_personal.read.succeeded(
                CopilotUsage {
                    credits: fixture_copilot(&[
                        ("Copilot", "model-alpha", 140.0),
                        ("Copilot", "model-beta", 60.0),
                    ]),
                    premium: None,
                },
                at,
                None,
            );
            // The same token's own-limit reading: an invented business seat,
            // 1,234.56 of 3,900 credits ($12.35 of $39) with the reset counted
            // from the render's clock, like the plans'.
            state.copilot_plan.login = "example-user".to_owned();
            state.copilot_plan.read.succeeded(
                ::copilotusage::Seat {
                    plan: Some("business".to_owned()),
                    used: ::copilotusage::Credits::from_f64(1_234.56).expect("credits"),
                    allowance: ::copilotusage::Allowance::Capped(
                        ::copilotusage::Credits::from_f64(3_900.0).expect("credits"),
                    ),
                    resets_at: i64::try_from(claude_at + 9 * 86_400 + 5 * 3_600).ok(),
                    reset_unreadable: false,
                },
                at,
                None,
            );
            state.neon.succeeded(
                NeonUsageSummary::Measured {
                    compute_unit_hours: 12.4,
                    storage_gib: 3.25,
                    project_count: std::num::NonZeroU32::new(2).expect("non-zero"),
                },
                at,
                None,
            );
            state.neon_invoice.succeeded(
                NeonInvoiceSummary::Latest {
                    total: 15.91,
                    currency: "USD".into(),
                },
                at,
                None,
            );
            state.sentry.succeeded(
                SentryUsageSummary::Measured {
                    accepted_error_events: 9_400,
                    outcome_group_count: std::num::NonZeroUsize::new(3).expect("non-zero"),
                },
                at,
                None,
            );
            if kind == Fixture::Showcase {
                // The figures are the real capture's service names
                // (`crates/usage/tests/fixtures/vercel_charges.jsonl`); `Pro`
                // is the plan's ~$1.29/day over the 14 days the fixture clock
                // has reached.
                state.vercel.succeeded(
                    VercelUsageSummary::Measured {
                        effective_usd: 21.37,
                        billed_usd: 0.02,
                        top_services: vec![
                            usage::vercel::ServiceSpend {
                                name: "Pro".into(),
                                effective_usd: 18.06,
                            },
                            usage::vercel::ServiceSpend {
                                name: "Function Invocations".into(),
                                effective_usd: 1.84,
                            },
                            usage::vercel::ServiceSpend {
                                name: "Fluid Active CPU".into(),
                                effective_usd: 0.97,
                            },
                        ],
                    },
                    at,
                    None,
                );
            }
        }
        Fixture::PlanEdges => {
            state.apply_claude(Some(fixture_summary()), claude_at, None);
            state
                .plan_mut(Provider::Claude)
                .state
                .succeeded(budget_plan(), at, None);
            state.plan_mut(Provider::Codex).state.failed(
                subscription::PlanUsageError::new(
                    Provider::Codex,
                    subscription::PlanErrorKind::NotSignedIn,
                )
                .user_message(),
            );
        }
        Fixture::StatusLine => {
            state.apply_claude(Some(fixture_summary()), claude_at, None);
            let [(_, reading), _, _] = measured_plans(claude_at);
            let source = state.plan_mut(Provider::Claude);
            source.state.succeeded(reading, at - 6 * 3_600, None);
            let throttled = subscription::PlanUsageError::new(
                Provider::Claude,
                subscription::PlanErrorKind::RateLimited {
                    retry_after_secs: None,
                },
            );
            crate::plan_usage::record_outcome(
                source,
                Provider::Claude,
                Some(&throttled),
                at - 15 * 60,
                FIXTURE_PLANS.cadence_secs,
            );
            source.state.failed(throttled.user_message());
            let window = |used_percent, resets_in| {
                Some(subscription::statusline::Window {
                    used_percent,
                    resets_at: i64::try_from(at + resets_in).ok(),
                })
            };
            source.status_line = Some(subscription::statusline::StatusLine {
                written_at: at - 4 * 60,
                five_hour: window(31.0, 2 * 3_600 + 14 * 60),
                seven_day: window(47.0, 3 * 86_400 + 4 * 3_600),
            });
        }
        Fixture::PlanHosts => {
            let source = state.plan_mut(Provider::Claude);
            source
                .account
                .note(Fingerprint::parse(FIXTURE_ACCOUNT), false, at - 7 * 86_400);
            let read_at = at - 9 * 3_600;
            source
                .state
                .succeeded(fixture_claude_plan(at, 12.0, 4.0, 310), read_at, None);
            source.state.failed(
                subscription::PlanUsageError::new(
                    Provider::Claude,
                    subscription::PlanErrorKind::SignInExpired,
                )
                .user_message(),
            );
        }
        Fixture::Unmeasured => {
            state.apply_claude(Some(fixture_summary()), claude_at, None);
            state.neon.succeeded(
                NeonUsageSummary::Unmeasured,
                at,
                Some(usage::neon::NO_CONSUMPTION_MESSAGE.to_owned()),
            );
            state
                .neon_invoice
                .succeeded(NeonInvoiceSummary::NoInvoices, at, None);
            state.sentry.succeeded(
                SentryUsageSummary::Unmeasured,
                at,
                Some(usage::sentry::NO_STATS_MESSAGE.to_owned()),
            );
        }
    }
    // A pass reads every key, so what a fixture left alone is a key it found
    // missing, not one nobody has looked for.
    if state.neon.configured.is_unknown() {
        state.neon_unconfigure();
    }
    if state.sentry.configured.is_unknown() {
        state.sentry.unconfigure();
    }
    if state.vercel.configured.is_unknown() {
        state.vercel.unconfigure();
    }
    if state.anthropic_api.configured.is_unknown() {
        state.anthropic_api.unconfigure();
    }
    if state.openai_api.configured.is_unknown() {
        state.openai_api.unconfigure();
    }
    if state.copilot_org.read.configured.is_unknown() {
        state.copilot_org.unconfigure();
    }
    if state.copilot_plan.read.configured.is_unknown() {
        state.copilot_plan.unconfigure();
    }
    if state.copilot_personal.read.configured.is_unknown() {
        state.copilot_personal.unconfigure();
    }
    state
}

/// A report's `(product, model, gross quantity)` lines folded by the reader's
/// own `summarize`: a tenth of each is included, and the rest billed at a cent a
/// credit. Invented figures, product and model names.
fn fixture_copilot(lines: &[(&str, &str, f64)]) -> ::copilotusage::Usage {
    let items: Vec<::copilotusage::UsageItem> = lines
        .iter()
        .map(|(product, model, quantity)| {
            let included = (quantity / 10.0).round();
            serde_json::from_value(json!({
                "product": product,
                "model": model,
                "grossQuantity": quantity,
                "discountQuantity": included,
                "netAmount": (quantity - included) / 100.0,
            }))
            .expect("a fixture item")
        })
        .collect();
    ::copilotusage::summarize(&items)
}

fn plan_window(
    at: u64,
    minutes: u32,
    scope: Option<&str>,
    used: f64,
    resets_in: u64,
) -> subscription::PlanWindow {
    subscription::PlanWindow {
        span: subscription::WindowSpan::Minutes(minutes),
        scope: scope.map(str::to_owned),
        used_percent: used,
        resets_at: chrono::DateTime::from_timestamp(
            i64::try_from(at + resets_in).unwrap_or(i64::MAX),
            0,
        ),
    }
}

/// Two made-up accounts for the host fixtures: counting numbers, not hashes.
const FIXTURE_ACCOUNT: &str = "0000000000000000000000000000000000000000000000000000000000000001";
const FIXTURE_SECOND_ACCOUNT: &str =
    "1111111111110000000000000000000000000000000000000000000000000002";

/// A Claude Ultra plan whose resets are counted from `at`: its week, its Fable
/// week and its extra usage, in US cents of $200.
fn fixture_claude_plan(at: u64, week: f64, fable: f64, cents: i64) -> subscription::PlanUsage {
    use subscription::{Money, PlanSpend, PlanUsage, WEEK_MINUTES};
    let reset = 5 * 86_400 + 19 * 3_600;
    let usd = |minor| Money {
        minor,
        exponent: 2,
        currency: Some("USD".into()),
    };
    PlanUsage {
        plan: Some("Ultra".into()),
        windows: vec![
            plan_window(at, WEEK_MINUTES, None, week, reset),
            plan_window(at, WEEK_MINUTES, Some("Fable"), fable, reset),
        ],
        spend: Some(PlanSpend {
            used: Some(usd(cents)),
            limit: Some(usd(20_000)),
            stated_percent: None,
            enabled: Some(true),
        }),
    }
}

fn fixture_report(
    provider: Provider,
    account: &str,
    reading: Option<subscription::report::Timed>,
    error: Option<subscription::PlanErrorKind>,
) -> Report {
    Report {
        provider,
        fingerprint: Fingerprint::parse(account),
        interval_secs: 15 * 60,
        reading,
        status_line: None,
        error,
    }
}

/// The hosts a fixture's plans are also read on, by invented names. Only
/// [`Fixture::PlanHosts`] has any.
#[must_use]
pub fn fixture_hosts(kind: Fixture, now: u64) -> Vec<(uuid::Uuid, String, crate::HostPlans)> {
    if kind != Fixture::PlanHosts {
        return Vec::new();
    }
    [
        ("studio-mac", FIXTURE_ACCOUNT, 4, (31.0, 18.0, 762)),
        ("build-box", FIXTURE_SECOND_ACCOUNT, 11, (64.0, 7.0, 0)),
    ]
    .into_iter()
    .zip(1..)
    .map(|((name, account, minutes, (week, fable, cents)), n)| {
        let read_at = now - minutes * 60;
        let reading = subscription::report::Timed {
            usage: fixture_claude_plan(now, week, fable, cents),
            read_at,
        };
        (
            uuid::Uuid::from_u128(n),
            name.to_owned(),
            crate::HostPlans::Reported(vec![fixture_report(
                Provider::Claude,
                account,
                Some(reading),
                None,
            )]),
        )
    })
    .collect()
}

/// What the Settings fixture's first host reports: a Claude sign-in that has
/// expired there, and a Codex one that works.
#[must_use]
pub fn fixture_settings_plans() -> Vec<Report> {
    vec![
        fixture_report(
            Provider::Claude,
            FIXTURE_ACCOUNT,
            None,
            Some(subscription::PlanErrorKind::SignInExpired),
        ),
        fixture_report(Provider::Codex, FIXTURE_SECOND_ACCOUNT, None, None),
    ]
}

/// The measured fixture's plans, every reset counted from `at`. Shown only
/// when the dump turns the plans on ([`FIXTURE_PLANS`]).
///
/// Each one is an edge the panel has to get right, rather than a pretty
/// picture: Claude is an Ultra plan, which has no 5-hour window, so it has no
/// `5h` meter; its Fable week is 78% used with 91 of 168 hours gone, which
/// runs out in about a day, before the reset. Codex's session opened 20
/// minutes ago, too early to project.
fn measured_plans(at: u64) -> [(Provider, subscription::PlanUsage); 3] {
    use subscription::{PlanUsage, PlanWindow, WindowSpan, SESSION_MINUTES, WEEK_MINUTES};
    let week_reset = 3 * 86_400 + 5 * 3_600;
    [
        (
            Provider::Claude,
            PlanUsage {
                plan: Some("Ultra".into()),
                windows: vec![
                    plan_window(at, WEEK_MINUTES, None, 41.0, week_reset),
                    plan_window(at, WEEK_MINUTES, Some("Fable"), 78.0, week_reset),
                ],
                spend: None,
            },
        ),
        (
            Provider::Codex,
            PlanUsage {
                plan: Some("plus".into()),
                windows: vec![
                    plan_window(at, SESSION_MINUTES, None, 12.0, 4 * 3_600 + 40 * 60),
                    plan_window(at, WEEK_MINUTES, None, 22.0, 4 * 86_400 + 2 * 3_600),
                ],
                spend: None,
            },
        ),
        (
            Provider::Antigravity,
            PlanUsage {
                plan: None,
                windows: vec![
                    plan_window(
                        at,
                        SESSION_MINUTES,
                        Some("Gemini Models"),
                        5.0,
                        4 * 3_600 + 8 * 60,
                    ),
                    plan_window(
                        at,
                        WEEK_MINUTES,
                        Some("Gemini Models"),
                        2.0,
                        6 * 86_400 + 23 * 3_600,
                    ),
                    PlanWindow {
                        span: WindowSpan::Minutes(SESSION_MINUTES),
                        scope: Some("Claude and GPT models".into()),
                        used_percent: 0.0,
                        resets_at: None,
                    },
                    PlanWindow {
                        span: WindowSpan::Minutes(WEEK_MINUTES),
                        scope: Some("Claude and GPT models".into()),
                        used_percent: 0.0,
                        resets_at: None,
                    },
                ],
                spend: None,
            },
        ),
    ]
}

/// The showcase's plans: every meter green and under pace, because the
/// showcase's one anomaly is a failing repo
/// (`the_showcase_dashboard_has_exactly_one_tile_out_of_true`).
fn showcase_plans(at: u64) -> [(Provider, subscription::PlanUsage); 3] {
    use subscription::{PlanUsage, PlanWindow, WindowSpan, SESSION_MINUTES, WEEK_MINUTES};
    let week_reset = 3 * 86_400 + 5 * 3_600;
    [
        (
            Provider::Claude,
            PlanUsage {
                plan: Some("Ultra".into()),
                windows: vec![
                    plan_window(at, WEEK_MINUTES, None, 41.0, week_reset),
                    plan_window(at, WEEK_MINUTES, Some("Fable"), 33.0, week_reset),
                ],
                spend: None,
            },
        ),
        (
            Provider::Codex,
            PlanUsage {
                plan: Some("plus".into()),
                windows: vec![
                    plan_window(at, SESSION_MINUTES, None, 34.0, 2 * 3_600 + 14 * 60),
                    plan_window(at, WEEK_MINUTES, None, 22.0, 4 * 86_400 + 2 * 3_600),
                ],
                spend: None,
            },
        ),
        (
            Provider::Antigravity,
            PlanUsage {
                plan: None,
                windows: vec![
                    plan_window(
                        at,
                        SESSION_MINUTES,
                        Some("Gemini Models"),
                        5.0,
                        4 * 3_600 + 8 * 60,
                    ),
                    plan_window(
                        at,
                        WEEK_MINUTES,
                        Some("Gemini Models"),
                        2.0,
                        6 * 86_400 + 23 * 3_600,
                    ),
                    PlanWindow {
                        span: WindowSpan::Minutes(SESSION_MINUTES),
                        scope: Some("Claude and GPT models".into()),
                        used_percent: 0.0,
                        resets_at: None,
                    },
                    PlanWindow {
                        span: WindowSpan::Minutes(WEEK_MINUTES),
                        scope: Some("Claude and GPT models".into()),
                        used_percent: 0.0,
                        resets_at: None,
                    },
                ],
                spend: None,
            },
        ),
    ]
}

/// An Enterprise seat as Claude's reply shapes it: no window, a dollar budget,
/// and no plan name, as on a machine whose Claude Code profile has none.
fn budget_plan() -> subscription::PlanUsage {
    let usd = |minor| subscription::Money {
        minor,
        exponent: 2,
        currency: Some("USD".into()),
    };
    subscription::PlanUsage {
        plan: None,
        windows: vec![],
        spend: Some(subscription::PlanSpend {
            used: Some(usd(31_245)),
            limit: Some(usd(50_000)),
            stated_percent: Some(62.49),
            enabled: None,
        }),
    }
}

/// The plan opt-ins the measured dumps render with: both on, so they show the
/// plan rows. The other dumps render with both off, as a fresh store does,
/// which is what puts the setup line in front of the browser suite.
pub const FIXTURE_PLANS: PlanInputs = PlanInputs {
    claude: true,
    codex: true,
    antigravity: true,
    cadence_secs: 15 * 60,
    claude_local_logs: true,
    spend_cadence_secs: 60 * 60,
    copilot_org: true,
    copilot_personal: CopilotPersonalReads::BOTH,
};

/// The Claude half of the fixture: a busy 5h window, a busier week, and four
/// projects plus a fifth that must not render.
fn fixture_summary() -> UsageSummary {
    let totals = |input: u64| UsageTotals {
        input_tokens: input,
        ..UsageTotals::default()
    };
    UsageSummary {
        today: totals(1_240_000),
        last_5h: totals(820_400),
        last_7d: totals(4_310_000),
        projects_last_7d: vec![
            usage::claude::UsageBreakdown {
                name: "solador".to_owned(),
                totals: totals(2_100_000),
            },
            usage::claude::UsageBreakdown {
                name: "gadget".to_owned(),
                totals: totals(1_050_000),
            },
            usage::claude::UsageBreakdown {
                name: "pipe-fitting".to_owned(),
                totals: totals(840_000),
            },
            usage::claude::UsageBreakdown {
                name: "flywheel".to_owned(),
                totals: totals(300_000),
            },
            usage::claude::UsageBreakdown {
                name: "acme-web".to_owned(),
                totals: totals(20_000),
            },
        ],
        models_last_7d: Vec::new(),
    }
}

#[cfg(test)]
mod tests;
