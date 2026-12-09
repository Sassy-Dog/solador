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
    use crate::plan_usage::{plain_name, ANTIGRAVITY_ID, CLAUDE_ID, CODEX_ID, COPILOT_NAME};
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
        CLAUDE_ID => plan_title(plain_name(Provider::Claude)),
        CODEX_ID => plan_title(plain_name(Provider::Codex)),
        COPILOT_PLAN_ID => plan_title(COPILOT_NAME),
        ANTIGRAVITY_ID => plan_title(plain_name(Provider::Antigravity)),
        crate::dashboard::CLAUDE_TODAY_ID => CLAUDE_CODE_LABEL.to_owned(),
        other => other.to_owned(),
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
/// otherwise every key was read and is absent, and the setup sentence is true.
pub(crate) fn nothing_added_message(reads: &[KeyRead]) -> Value {
    if reads.iter().any(|read| read.undecided) {
        return state_message(PROVIDERS_LOADING_MESSAGE);
    }
    if reads.iter().any(|read| read.error.is_some()) {
        return Value::Null;
    }
    state_message(&crate::settings::none_added_message())
}

/// The AI Usage panel's payload: Claude's, Codex's and Copilot's plan limits, the
/// Anthropic and OpenAI API spend, and this machine's Claude Code rollups, each
/// only if the operator added it.
///
/// The body reads plans (Claude, Codex, then the one Copilot card: its seat's
/// limit, then its `halves`, the organization's then the person's additional
/// usage, each when set up), API spend (`apis`, Anthropic then OpenAI, always
/// present and empty when neither is on), then the rollups, and the header's
/// warning and clock lines read in that same order.
///
/// `inputs` is read at render time rather than captured by the poller: taking a
/// part off must hide it now, not after the next poll has dropped it.
///
/// Each plan's clock is dated against `inputs.cadence_secs`, and API spend's and
/// Copilot's against `inputs.spend_cadence_secs`. The rollups contribute no clock, only a
/// warning: they are on the much faster `PanelInterval::ClaudeRollups` cadence,
/// and the warning already measures it.
#[must_use]
pub fn ai_usage_view(state: &UsageState, inputs: PlanInputs, now: u64) -> Value {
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
    let claude =
        crate::plan_usage::view(Provider::Claude, state.plan(Provider::Claude), inputs, now);
    let codex = crate::plan_usage::view(Provider::Codex, state.plan(Provider::Codex), inputs, now);
    let antigravity = crate::plan_usage::view(
        Provider::Antigravity,
        state.plan(Provider::Antigravity),
        inputs,
        now,
    );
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
    let first = |v: &[Value]| v.first().cloned().unwrap_or(Value::Null);
    let claude_loading = logs_on && state.claude_loading;
    let mut lines = vec![
        ai_line(
            crate::plan_usage::CLAUDE_ID,
            inputs.claude,
            first(&claude.warnings),
            first(&claude.clocks),
            claude.loading,
            KeyRead::default(),
        ),
        ai_line(
            crate::plan_usage::CODEX_ID,
            inputs.codex,
            first(&codex.warnings),
            first(&codex.clocks),
            codex.loading,
            KeyRead::default(),
        ),
    ];
    // The Copilot card's seat read, the third of the plans: it rides Personal's
    // token like the personal half and is on, loading or unreadable on the same
    // terms, but its warning and clock are its own. With its part off it says
    // nothing at all, as the personal half does.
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
    lines.push(ai_line(
        COPILOT_PLAN_ID,
        plan_on,
        plan_warning,
        plan_clock,
        plan_loading,
        plan_key,
    ));
    lines.push(ai_line(
        crate::plan_usage::ANTIGRAVITY_ID,
        inputs.antigravity,
        first(&antigravity.warnings),
        first(&antigravity.clocks),
        antigravity.loading,
        KeyRead::default(),
    ));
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

    let plans: Vec<Value> = claude
        .sections
        .into_iter()
        .chain(codex.sections)
        .chain(crate::plan_usage::copilot_card(
            copilot_seat_section,
            halves,
        ))
        .chain(antigravity.sections)
        .collect();
    // The setup sentence is for no part at all; a rollups line or a plan or
    // spend figure is something to show instead.
    let any_part = logs_on
        || inputs.claude
        || inputs.codex
        || inputs.antigravity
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
        nothing_added_message(&reads)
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
        // Per row, in body order, always all eight: `{id, on, warning, clock,
        // loading, undecided, unreadable}`. `on`: the part is set up. `undecided`:
        // the row's key is not read yet. `unreadable`: the credential store would
        // not answer for it, so it has no section and its failure is its warning
        // (both are `false` for a row with no key). `footer`, `freshness` and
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
    /// labelled as such. Claude content; Codex and the metered providers off.
    StatusLine,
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
mod tests {
    use super::*;

    const NOW: u64 = 1_700_000_000;
    const QUOTA: u64 = 10_000;
    /// The rates the measured-fixture tests price against, so the estimate
    /// row (and the dumped `Fixture::Measured` payload) actually exercises
    /// the arithmetic rather than staying permanently absent.
    const RATES: NeonRates = NeonRates {
        usd_per_cu_hour: 0.106,
        usd_per_gib_month: 0.35,
    };
    /// The cadence every test below classifies the metered sections' freshness
    /// against: their own default, which is what an unconfigured store polls
    /// at. Read from `PanelInterval` rather than written out, so a change to
    /// the default cannot leave these tests asserting against a cadence the app
    /// no longer uses.
    const CADENCE: u64 = store::settings::PanelInterval::UsageProviders
        .spec()
        .default_secs as u64;

    const LOGS_ONLY: PlanInputs = PlanInputs {
        claude_local_logs: true,
        ..PlanInputs::OFF
    };

    /// The operator this rework is for: the subscription and nothing else.
    const SUBSCRIPTION_ONLY: PlanInputs = PlanInputs {
        claude: true,
        ..PlanInputs::OFF
    };

    fn measured() -> UsageState {
        fixture_state(Fixture::Measured, NOW, NOW)
    }

    fn spend(usd: f64) -> ApiSpendSummary {
        ApiSpendSummary::Measured {
            usd,
            refreshed_at: None,
        }
    }

    /// A store with nothing added, after a pass has read both Admin keys.
    fn nothing_added() -> UsageState {
        let mut state = UsageState::new();
        state.anthropic_api.unconfigure();
        state.openai_api.unconfigure();
        state.copilot_personal_unconfigure();
        state
    }

    /// The AI Usage panel with only local usage set up.
    fn ai(state: &UsageState) -> Value {
        ai_usage_view(state, LOGS_ONLY, NOW)
    }

    /// The AI Usage panel with the Claude and Codex plan opt-ins on, so a test of the rollups' own
    /// empty states reads them where the panel shows them.
    fn ai_on(state: &UsageState) -> Value {
        ai_usage_view(state, FIXTURE_PLANS, NOW)
    }

    fn section<'a>(payload: &'a Value, id: &str) -> Option<&'a Value> {
        payload["providers"]
            .as_array()?
            .iter()
            .find(|s| s["id"] == id)
    }

    /// The Neon/Sentry/Vercel footers' window follows the cadence the panel is
    /// rendered with (#635).
    fn providers_footer(providers_at: u64, cadence: u64) -> Value {
        let state = fixture_state(Fixture::Measured, NOW, providers_at);
        view(&state, QUOTA, RATES, cadence, NOW)["footer"].clone()
    }

    #[test]
    fn the_provider_window_is_one_and_a_half_cycles_of_the_cadence() {
        assert_eq!(
            provider_stale_after_secs(CADENCE),
            90 * 60,
            "no regression at 1h"
        );
        assert_eq!(provider_stale_after_secs(300), 450);
        assert_eq!(provider_stale_after_secs(2 * 3_600), 3 * 3_600);
        for cadence in [300, CADENCE, 2 * 3_600, 6 * 3_600] {
            let window = provider_stale_after_secs(cadence);
            assert!(
                providers_footer(NOW - window, cadence).is_null(),
                "{cadence}"
            );
            let text = providers_footer(NOW - window - 1, cadence)["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            assert!(text.contains("Neon: stale"), "{cadence}: {text}");
        }
    }

    #[test]
    fn a_healthy_provider_loop_never_shows_a_stale_footer() {
        for cadence in [300, CADENCE, 2 * 3_600, 6 * 3_600] {
            assert!(
                providers_footer(NOW - cadence, cadence).is_null(),
                "{cadence}"
            );
        }
    }

    #[test]
    fn at_the_floor_a_stuck_provider_poller_is_flagged_within_two_cycles() {
        let text = providers_footer(NOW - 2 * 300, 300)["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        assert_eq!(
            text,
            "⚠ Neon: stale · updated 10m ago ⚠ Sentry: stale · updated 10m ago"
        );
    }

    // MARK: plan block

    /// Off is no plan section; on, the measured fixture's plans render as their
    /// own sections, Claude's then Codex's, and the token rollups are untouched
    /// either way.
    #[test]
    fn the_plan_block_is_its_own_reading_beside_the_rollups() {
        let off = ai_usage_view(
            &measured(),
            PlanInputs {
                copilot_personal: CopilotPersonalReads::BOTH,
                ..LOGS_ONLY
            },
            NOW,
        );
        assert_eq!(
            off["plans"].as_array().unwrap().len(),
            1,
            "only Copilot, which rides its own parts and token"
        );

        let on = ai_on(&measured());
        let ids: Vec<&str> = on["plans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                crate::plan_usage::CLAUDE_ID,
                crate::plan_usage::CODEX_ID,
                COPILOT_PLAN_ID,
                crate::plan_usage::ANTIGRAVITY_ID,
            ]
        );
        assert_eq!(on["plans"][0]["label"], "Claude · Ultra");
        assert_eq!(on["windows"], off["windows"], "the rollups do not move");
        assert_eq!(on["windows"][0]["label"], "LAST 5H");
        assert_eq!(on["machineHeading"], MACHINE_HEADING);
    }

    /// The measured fixture's plans are the edges the panel must get right: an
    /// Ultra plan has no 5-hour window and so no `5h` meter, its Fable week is
    /// burning fast enough to run out before the reset, and a Codex session
    /// opened 20 minutes ago is too young to project.
    #[test]
    fn the_measured_plans_are_an_ultra_week_running_out_and_a_young_session() {
        let payload = ai_on(&measured());
        let claude = &payload["plans"][0];
        let labels: Vec<&str> = claude["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["label"].as_str().unwrap())
            .collect();
        assert_eq!(labels, ["Week", "Week · Fable"], "no 5h meter on Ultra");
        // 78% with 91 of 168 hours gone: the rest lasts 91 × 22/78 ≈ 25.7h.
        assert_eq!(claude["value"], "out in ~1d 1h");
        assert_eq!(claude["valueColor"], color::hex(color::AMBER));
        assert_eq!(claude["metrics"][1]["color"], color::hex(color::AMBER));

        let codex = &payload["plans"][1];
        assert_eq!(codex["label"], "Codex · Plus");
        assert_eq!(codex["metrics"][0]["label"], "5h");
        assert!(codex["metrics"][0]["pace"].is_null());
        assert_eq!(
            codex["metrics"][0]["note"],
            "resets in 4h 40m · too early to project"
        );
    }

    /// An Enterprise seat's budget with no plan name, and a Codex that failed
    /// before any reading: one budget meter, and a dash with its reason in
    /// the header.
    #[test]
    fn the_plan_edges_fixture_is_a_budget_and_a_dash() {
        let state = fixture_state(Fixture::PlanEdges, NOW, NOW);
        let v = ai_on(&state);
        let claude = &v["plans"][0];
        assert_eq!(claude["label"], "Claude");
        assert_eq!(claude["value"], "62% of budget");
        assert_eq!(claude["metrics"][0]["label"], "Budget");
        assert_eq!(claude["metrics"][0]["value"], "$312 / $500 · 62%");
        assert_eq!(claude["metrics"][0]["span"], "full");
        let codex = &v["plans"][1];
        assert_eq!(codex["value"], viewmodel::plan_usage::NO_READING_VALUE);
        assert_eq!(codex["metrics"], json!([]));
        assert!(v["footer"]["text"].as_str().unwrap().contains("Codex: "));
    }

    /// The header reads in body order: the plans lead and the Claude Code logs
    /// come last, named `Claude Code` (the id only scopes the line).
    #[test]
    fn a_plan_warning_leads_and_the_rollups_warning_is_last() {
        let mut state = fixture_state(Fixture::Empty, NOW, NOW);
        state
            .plan_mut(Provider::Claude)
            .state
            .failed("Claude Code's sign-in has expired".into());
        let inputs = PlanInputs {
            claude: true,
            ..LOGS_ONLY
        };
        let payload = ai_usage_view(&state, inputs, NOW);
        let text = payload["footer"]["text"].as_str().unwrap();
        assert_eq!(
            text,
            format!(
                "⚠ Claude: Claude Code's sign-in has expired \
                 ⚠ Claude Code: {NO_LOG_ROOT_MESSAGE}"
            )
        );
    }

    #[test]
    fn a_plan_that_is_on_and_unanswered_keeps_its_panel_loading() {
        let mut state = fixture_state(Fixture::Measured, NOW, NOW);
        state.plan_mut(Provider::Claude).reset();
        state.plan_mut(Provider::Codex).reset();
        let both = PlanInputs {
            claude: true,
            codex: true,
            ..PlanInputs::OFF
        };
        assert_eq!(ai_usage_view(&state, both, NOW)["loading"], true);
        // Either part alone is enough: the panel is loading if any part is.
        for one in [
            PlanInputs {
                claude: true,
                ..PlanInputs::OFF
            },
            PlanInputs {
                codex: true,
                ..PlanInputs::OFF
            },
        ] {
            assert_eq!(ai_usage_view(&state, one, NOW)["loading"], true);
        }
        assert_eq!(ai(&state)["loading"], false);
        assert_eq!(
            ai_usage_view(&state, PlanInputs::OFF, NOW)["loading"],
            false
        );
    }

    // MARK: each panel's own data

    /// Usage and AI Usage share one poller and nothing else: a failure in one
    /// must not reach the other's chip or warning.
    #[test]
    fn each_view_warns_only_about_its_own_reading() {
        let mut state = fixture_state(Fixture::Empty, NOW, NOW);
        state.neon_mut().begin();
        state
            .neon_mut()
            .failed("Neon API request failed".to_owned());
        state
            .plan_mut(Provider::Codex)
            .state
            .failed("Codex's sign-in has expired".into());
        let on = PlanInputs {
            codex: true,
            ..LOGS_ONLY
        };

        let usage = view(&state, QUOTA, RATES, CADENCE, NOW);
        let line = usage["footer"]["text"].as_str().unwrap();
        assert!(line.contains("Neon: Neon API request failed"), "{line}");
        assert!(!line.contains(NO_LOG_ROOT_MESSAGE), "{line}");
        assert!(
            !line.contains(&section_name("codex-plan", NameOf::default())),
            "{line}"
        );

        let ai = ai_usage_view(&state, on, NOW);
        let line = ai["footer"]["text"].as_str().unwrap();
        assert!(line.contains("Codex: Codex's sign-in"), "{line}");
        assert!(
            !line.contains(&section_name(NEON_ID, NameOf::default())),
            "{line}"
        );
    }

    /// Each vendor's line is named by `section_name`, so a line about one is never read
    /// as about another, and they come in body order with Claude Code last.
    #[test]
    fn each_vendor_warns_under_its_own_row_id_in_body_order() {
        let mut state = fixture_state(Fixture::Empty, NOW, NOW);
        state
            .plan_mut(Provider::Claude)
            .state
            .failed("Claude Code's sign-in has expired".into());
        state
            .plan_mut(Provider::Codex)
            .state
            .failed("Codex's sign-in has expired".into());
        state
            .anthropic_api
            .failed("Anthropic rejected it".to_owned());
        state.openai_api.failed("OpenAI rejected it".to_owned());
        let on = PlanInputs {
            claude: true,
            codex: true,
            ..LOGS_ONLY
        };
        let payload = ai_usage_view(&state, on, NOW);
        assert_eq!(
            payload["footer"]["text"],
            format!(
                "⚠ Claude: Claude Code's sign-in has expired \
                 ⚠ Codex: Codex's sign-in has expired \
                 ⚠ Anthropic API spend: Anthropic rejected it \
                 ⚠ OpenAI API spend: OpenAI rejected it \
                 ⚠ Claude Code: {NO_LOG_ROOT_MESSAGE}"
            )
        );
    }

    /// A stale plan's clock stays on the AI Usage tile; Usage's clock is the
    /// metered providers' alone. Each clock names its row, in body order.
    #[test]
    fn each_view_dates_only_its_own_reading() {
        let state = fixture_state(Fixture::Measured, NOW, NOW - 7 * 3_600);
        let line = |v: Value| v["freshness"]["text"].as_str().unwrap_or("").to_owned();
        let usage = line(view(&state, QUOTA, RATES, CADENCE, NOW));
        assert!(usage.contains("Neon"), "{usage}");
        for id in [
            "claude-plan",
            "codex-plan",
            COPILOT_PLAN_ID,
            ANTHROPIC_API_ID,
            OPENAI_API_ID,
        ] {
            assert!(!usage.contains(&fixture_name(id)), "{id} in {usage}");
        }
        let ai = line(ai_on(&state));
        assert!(!ai.contains("Neon"), "{ai}");
        let at: Vec<usize> = [
            "Claude \u{b7} Ultra",
            "Codex \u{b7} Plus",
            "Anthropic API spend",
            "OpenAI API spend",
        ]
        .iter()
        .map(|id| ai.find(id).unwrap_or_else(|| panic!("{id} in {ai}")))
        .collect();
        assert!(at.windows(2).all(|w| w[0] < w[1]), "{ai}");
    }

    /// The tile covers several vendors, so its header figure names Claude Code
    /// rather than leaving an unlabelled token count. `claudeToday` is the bare
    /// figure the overview's own Claude Code row labels itself.
    #[test]
    fn the_header_figure_names_claude_code() {
        let state = measured();
        let payload = ai(&state);
        assert_eq!(payload["trailing"], "Claude Code · 1.2M today");
        assert_eq!(payload["claudeToday"], "1.2M today");
        assert_eq!(view(&state, QUOTA, RATES, CADENCE, NOW)["trailing"], "");
        // With the logs off there is no figure at all, never an unlabelled one.
        let off = ai_usage_view(&state, SUBSCRIPTION_ONLY, NOW);
        assert_eq!(off["trailing"], "");
        assert_eq!(off["claudeToday"], "");
    }

    /// Usage carries the metered providers and no plan or rollup key at all, so
    /// nothing downstream can paint Claude's data under the wrong name.
    #[test]
    fn usage_carries_no_plan_or_rollup_key() {
        let payload = view(&measured(), QUOTA, RATES, CADENCE, NOW);
        assert_eq!(payload["id"], "usage");
        for key in [
            "plans",
            "apis",
            "windows",
            "projects",
            "machineHeading",
            "claudeToday",
        ] {
            assert!(payload.get(key).is_none(), "{key}");
        }
    }

    /// The four plans appear, Claude's, Codex's, Copilot's own limit then Antigravity's,
    /// and the panel carries no metered provider section.
    #[test]
    fn the_ai_usage_view_carries_four_plans_in_order() {
        let payload = ai_on(&measured());
        assert_eq!(payload["id"], "aiUsage");
        assert_eq!(payload["title"], "AI Usage");
        let ids: Vec<&str> = payload["plans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                crate::plan_usage::CLAUDE_ID,
                crate::plan_usage::CODEX_ID,
                COPILOT_PLAN_ID,
                crate::plan_usage::ANTIGRAVITY_ID,
            ]
        );
        assert!(payload.get("providers").is_none());
        assert!(payload.get("api").is_none(), "the single block is gone");
    }

    // MARK: the empty states

    /// A part that is not set up says nothing at all: the operator chose it.
    #[test]
    fn a_subscription_only_card_shows_the_plan_and_nothing_about_the_rest() {
        let mut state = measured();
        state.apply_claude(None, NOW, Some(NO_LOG_ROOT_MESSAGE.to_owned()));
        state.anthropic_api.unconfigure();
        state.openai_api.unconfigure();
        state.copilot_personal_unconfigure();
        let payload = ai_usage_view(&state, SUBSCRIPTION_ONLY, NOW);
        assert_eq!(payload["plans"].as_array().unwrap().len(), 1);
        assert!(payload["message"].is_null());
        assert!(payload["footer"].is_null(), "the logs may not warn");
        assert_eq!(payload["apis"], json!([]));
    }

    /// The Claude Code row follows `claudeLogsOn`: with local usage off there is
    /// no row for the tile to build, and nothing retained can reach the card.
    #[test]
    fn local_usage_off_shows_nothing_from_the_logs() {
        let payload = ai_usage_view(&measured(), SUBSCRIPTION_ONLY, NOW);
        assert_eq!(payload["trailing"], "");
        assert_eq!(payload["claudeToday"], "");
        assert!(payload["machineHeading"].is_null());
        assert_eq!(payload["windows"], json!([]));
        assert!(payload["projects"].is_null());
    }

    /// Waiting on a walk that will never run would pin the tile loading.
    #[test]
    fn local_usage_off_is_not_waiting_on_a_walk() {
        let mut state = UsageState::new();
        state.anthropic_api.unconfigure();
        state.openai_api.unconfigure();
        state.copilot_personal_unconfigure();
        let payload = ai_usage_view(&state, SUBSCRIPTION_ONLY, NOW);
        assert_ne!(payload["message"]["text"], LOADING_MESSAGE);
        state.plan_mut(Provider::Claude).state.succeeded(
            subscription::PlanUsage::default(),
            NOW,
            None,
        );
        assert_eq!(
            ai_usage_view(&state, SUBSCRIPTION_ONLY, NOW)["loading"],
            false
        );
    }

    /// Turning it back on must not repaint whatever the last walk left.
    #[test]
    fn clearing_the_rollups_starts_again_from_a_first_walk() {
        let mut state = measured();
        state.clear_claude();
        let payload = ai(&state);
        assert_eq!(payload["message"]["text"], LOADING_MESSAGE);
        assert_eq!(payload["trailing"], "");
    }

    /// One sentence, for the whole tile, once no part of any AI source is on and
    /// every key has been read.
    #[test]
    fn a_tile_with_nothing_added_says_where_to_add_it() {
        let state = nothing_added();
        let text = ai_usage_view(&state, PlanInputs::OFF, NOW)["message"]["text"].clone();
        assert_eq!(
            text,
            "No AI usage yet \u{2014} add Anthropic, OpenAI, GitHub Copilot or Google Antigravity in Settings \u{2192} Sources \u{2192} Add source"
        );
        assert_eq!(text, crate::settings::none_added_message());
    }

    /// Any part on, of any vendor, means there is something to show instead.
    #[test]
    fn any_part_on_means_no_setup_sentence() {
        let setup = crate::settings::none_added_message();
        let plan = |claude, codex| PlanInputs {
            claude,
            codex,
            ..PlanInputs::OFF
        };
        let mut anthropic_spend = nothing_added();
        anthropic_spend
            .anthropic_api
            .succeeded(spend(1.0), NOW, None);
        let mut openai_spend = nothing_added();
        openai_spend.openai_api.succeeded(spend(1.0), NOW, None);
        for (state, inputs) in [
            (nothing_added(), LOGS_ONLY),
            (nothing_added(), plan(true, false)),
            (nothing_added(), plan(false, true)),
            (anthropic_spend, PlanInputs::OFF),
            (openai_spend, PlanInputs::OFF),
        ] {
            let payload = ai_usage_view(&state, inputs, NOW);
            assert_ne!(payload["message"]["text"], setup);
        }
    }

    /// Only `Absent` may paint a setup instruction: before the first pass an
    /// Admin key may well be stored, and so the panel waits on **every** key.
    #[test]
    fn the_setup_sentence_waits_for_every_key() {
        let state = UsageState::new();
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        assert_eq!(payload["message"]["text"], PROVIDERS_LOADING_MESSAGE);
        assert_eq!(payload["loading"], true);

        for settled in ["anthropic", "openai"] {
            let mut state = UsageState::new();
            if settled == "anthropic" {
                state.anthropic_api.unconfigure();
            } else {
                state.openai_api.unconfigure();
            }
            let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
            assert_eq!(
                payload["message"]["text"], PROVIDERS_LOADING_MESSAGE,
                "{settled} is settled but the other key is not"
            );
            assert_eq!(payload["loading"], true);
        }
    }

    /// A locked keychain is not "not set up", and it has no section to warn in,
    /// so it warns under its row's id and says nothing as the message: the
    /// failure is said once.
    #[test]
    fn an_unreadable_key_warns_once_rather_than_offering_setup() {
        let mut state = UsageState::new();
        state.anthropic_api.unreadable("keychain locked".to_owned());
        state.openai_api.unconfigure();
        state.copilot_personal_unconfigure();
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        assert!(payload["message"].is_null());
        assert_eq!(
            payload["footer"]["text"],
            "⚠ Anthropic API spend: keychain locked"
        );
        assert_eq!(payload["loading"], false);

        let mut state = UsageState::new();
        state.anthropic_api.unconfigure();
        state.openai_api.unreadable("keychain locked".to_owned());
        state.copilot_personal_unconfigure();
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        assert!(payload["message"].is_null());
        assert_eq!(
            payload["footer"]["text"],
            "⚠ OpenAI API spend: keychain locked"
        );

        // Both unreadable: each warns, in body order.
        let mut state = UsageState::new();
        state.anthropic_api.unreadable("first".to_owned());
        state.openai_api.unreadable("second".to_owned());
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        assert_eq!(
            payload["footer"]["text"],
            "⚠ Anthropic API spend: first ⚠ OpenAI API spend: second"
        );

        // A key still unread is loading and warns of nothing, but a failure
        // that was already said still does.
        let state = UsageState::new();
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        assert_eq!(payload["message"]["text"], PROVIDERS_LOADING_MESSAGE);
        assert!(payload["footer"].is_null());
    }

    /// Which check leads: a key still unread keeps the tile loading, whatever
    /// another key's failure, and the failed key's reason is its warning.
    #[test]
    fn an_unread_key_outranks_another_keys_failure() {
        let mut state = UsageState::new();
        state.anthropic_api.unreadable("keychain locked".to_owned());
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        assert_eq!(payload["message"]["text"], PROVIDERS_LOADING_MESSAGE);
        assert_eq!(payload["loading"], true);
        assert_eq!(
            payload["footer"]["text"],
            "⚠ Anthropic API spend: keychain locked"
        );
        // The mirror: OpenAI's failure, Anthropic's key unread.
        let mut state = UsageState::new();
        state.openai_api.unreadable("keychain locked".to_owned());
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        assert_eq!(payload["message"]["text"], PROVIDERS_LOADING_MESSAGE);
        assert_eq!(payload["loading"], true);
        assert_eq!(
            payload["footer"]["text"],
            "⚠ OpenAI API spend: keychain locked"
        );
    }

    /// A walk still running is not a verdict: the rollups may yet have rows.
    #[test]
    fn ai_usage_keeps_saying_it_is_reading_until_the_walk_lands() {
        let payload = ai(&UsageState::new());
        assert_eq!(payload["message"]["text"], LOADING_MESSAGE);
    }

    // MARK: API spend

    fn api<'a>(payload: &'a Value, id: &str) -> &'a Value {
        payload["apis"]
            .as_array()
            .expect("apis is always a list")
            .iter()
            .find(|a| a["id"] == id)
            .unwrap_or_else(|| panic!("no {id} in {}", payload["apis"]))
    }

    #[test]
    fn api_spend_is_its_own_block_with_its_own_id_and_figure() {
        let mut state = nothing_added();
        state.anthropic_api.succeeded(spend(412.8), NOW, None);
        state.openai_api.succeeded(spend(1.5), NOW, None);
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        let ids: Vec<&str> = payload["apis"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, [ANTHROPIC_API_ID, OPENAI_API_ID]);
        let anthropic = api(&payload, ANTHROPIC_API_ID);
        assert_eq!(anthropic["label"], "Anthropic API spend (MTD)");
        assert_eq!(anthropic["value"], "$412.80");
        let openai = api(&payload, OPENAI_API_ID);
        assert_eq!(openai["label"], "OpenAI API spend (MTD)");
        assert_eq!(openai["value"], "$1.50");
        assert!(payload["message"].is_null());
    }

    /// `apis` is always a list, so a consumer never branches on a missing key,
    /// and a vendor with no key contributes nothing to it.
    #[test]
    fn apis_is_always_present_and_holds_only_the_vendors_that_are_on() {
        assert_eq!(
            ai_usage_view(&nothing_added(), PlanInputs::OFF, NOW)["apis"],
            json!([])
        );
        let mut state = nothing_added();
        state.openai_api.succeeded(spend(1.5), NOW, None);
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        assert_eq!(payload["apis"].as_array().unwrap().len(), 1);
        assert_eq!(payload["apis"][0]["id"], OPENAI_API_ID);
    }

    /// Unknown is not zero, and a real zero is not unknown.
    #[test]
    fn unmeasured_spend_is_a_dash_and_measured_zero_is_a_zero() {
        let mut state = nothing_added();
        state
            .anthropic_api
            .succeeded(ApiSpendSummary::Unmeasured, NOW, None);
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        let unknown = api(&payload, ANTHROPIC_API_ID);
        assert_eq!(unknown["value"], "\u{2014}");
        assert_eq!(unknown["valueColor"], color::hex(color::MUTED));
        state.anthropic_api.succeeded(spend(0.0), NOW, None);
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        assert_eq!(api(&payload, ANTHROPIC_API_ID)["value"], "$0.00");
    }

    /// Anthropic's figures lag by hours, so the block says how far they reach.
    #[test]
    fn anthropic_spend_says_how_far_its_figures_reach() {
        let mut state = nothing_added();
        let reach = chrono::DateTime::from_timestamp(NOW as i64 - 3 * 3600, 0).unwrap();
        state.anthropic_api.succeeded(
            ApiSpendSummary::Measured {
                usd: 1.0,
                refreshed_at: Some(reach),
            },
            NOW,
            None,
        );
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        assert_eq!(api(&payload, ANTHROPIC_API_ID)["note"], "counted 3h ago");
    }

    #[test]
    fn a_failed_spend_read_warns_under_its_own_name_and_keeps_its_figure() {
        let mut state = nothing_added();
        state.anthropic_api.succeeded(spend(9.0), NOW, None);
        state
            .anthropic_api
            .failed("Anthropic rejected it".to_owned());
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        assert_eq!(api(&payload, ANTHROPIC_API_ID)["value"], "$9.00");
        let text = payload["footer"]["text"].as_str().unwrap();
        assert!(text.contains("Anthropic API spend"), "{text}");
        assert!(!text.contains("OpenAI API spend"), "{text}");
    }

    #[test]
    fn a_spend_clock_is_dated_against_the_providers_cadence() {
        let mut state = nothing_added();
        state.openai_api.succeeded(spend(1.0), NOW - 7200, None);
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        assert!(payload["freshness"]["text"]
            .as_str()
            .unwrap()
            .contains("OpenAI API spend"));
    }

    #[test]
    fn ai_usage_with_only_spend_added_has_no_setup_line() {
        let personal = PlanInputs {
            copilot_personal: CopilotPersonalReads::BOTH,
            ..PlanInputs::OFF
        };
        let payload = ai_usage_view(&measured(), personal, NOW);
        assert!(payload["message"].is_null());
        let ids: Vec<&str> = payload["plans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [COPILOT_PLAN_ID],
            "Personal's own-limit row is a plan row"
        );
        assert_eq!(payload["apis"].as_array().unwrap().len(), 2);
        assert_eq!(payload["loading"], false);
    }
    /// Unknown stays unknown. Before a pass has read the keychain, the panel
    /// has nothing to say about how it is configured, so it must not tell a
    /// configured operator to set up.
    #[test]
    fn usage_paints_no_setup_sentence_before_a_pass_has_read_the_keys() {
        let payload = view(&UsageState::new(), QUOTA, RATES, CADENCE, NOW);
        assert_eq!(payload["loading"], true);
        assert_eq!(payload["message"]["text"], PROVIDERS_LOADING_MESSAGE);

        let mut state = UsageState::new();
        state.neon_unconfigure();
        state.sentry_mut().unconfigure();
        let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
        assert_eq!(payload["loading"], true, "Vercel is still unknown");
        assert_eq!(payload["message"]["text"], PROVIDERS_LOADING_MESSAGE);
    }

    /// With every key read and none found, the Full view says what to do rather
    /// than rendering blank.
    #[test]
    fn usage_with_no_provider_says_what_to_add() {
        let payload = view(
            &fixture_state(Fixture::Empty, NOW, NOW),
            QUOTA,
            RATES,
            CADENCE,
            NOW,
        );
        assert_eq!(payload["loading"], false);
        assert_eq!(
            payload["message"]["text"],
            "No cloud usage yet — add Neon, Sentry or Vercel in Settings → Sources → Add source"
        );
        assert!(payload["providers"].as_array().unwrap().is_empty());
    }

    #[test]
    fn usage_with_a_provider_has_no_message() {
        let payload = view(&measured(), QUOTA, RATES, CADENCE, NOW);
        assert!(payload["message"].is_null());
    }

    /// A locked keychain never reaches `begin` or `unconfigure`, so a provider
    /// nobody has seen stays `Unknown`. It must settle, or Usage waits for a
    /// first reading forever and a healthy dashboard never leaves its fast
    /// refresh. It says what happened, and never that nothing is set up.
    #[test]
    fn a_locked_keychain_settles_usage_with_its_reason_and_no_setup_sentence() {
        let reason = "couldn't read the credential store";
        let mut state = UsageState::new();
        state.neon_mut().unreadable(reason.to_owned());
        state.neon_invoice_mut().unreadable(reason.to_owned());
        state.sentry_mut().unreadable(reason.to_owned());
        state.vercel_mut().unreadable(reason.to_owned());
        let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
        assert_eq!(payload["loading"], false);
        assert_eq!(payload["message"]["text"], reason);
        assert!(payload["providers"].as_array().unwrap().is_empty());
    }

    // MARK: formatting

    #[test]
    fn token_counts_abbreviate_the_way_the_original_panel_does() {
        assert_eq!(tokens(0), "0");
        assert_eq!(tokens(999), "999");
        assert_eq!(tokens(1_000), "1k");
        assert_eq!(tokens(1_234), "1k");
        assert_eq!(tokens(12_400), "12k");
        assert_eq!(tokens(999_999), "1000k");
        assert_eq!(tokens(1_000_000), "1.0M");
        assert_eq!(tokens(1_240_000), "1.2M");
    }

    #[test]
    fn provider_figures_carry_their_units_and_one_decimal() {
        assert_eq!(cu_hours(Some(12.44)), Some("12.4 CU-h".to_owned()));
        assert_eq!(gibibytes(Some(3.25)), Some("3.2 GiB".to_owned()));
        assert_eq!(events(Some(9_400)), Some("9k".to_owned()));
    }

    /// `None` in, `None` out — an unmeasured figure never becomes a string
    /// here, so the em dash is decided in exactly one place.
    #[test]
    fn an_unmeasured_figure_never_formats_into_a_number() {
        assert_eq!(cu_hours(None), None);
        assert_eq!(gibibytes(None), None);
        assert_eq!(events(None), None);
    }

    /// Non-USD invoices name their currency instead of wearing a $.
    #[test]
    fn a_non_usd_invoice_names_its_currency() {
        assert_eq!(
            invoice_amount(Some(&NeonInvoiceSummary::Latest {
                total: 12.5,
                currency: "EUR".into(),
            })),
            Some("12.50 EUR".into())
        );
    }

    // MARK: Claude states

    /// The Claude footer's staleness window follows the rollup cadence the loop
    /// last told the state (#615): 150s with none set and at 60s, 750s at 300s.
    #[test]
    fn the_claude_stale_window_follows_the_rollup_cadence() {
        let footer = |cadence: Option<u64>, age: u64| {
            let mut state = fixture_state(Fixture::Measured, NOW - age, NOW);
            if let Some(secs) = cadence {
                state.set_claude_cadence_secs(secs);
            }
            ai(&state)["footer"].clone()
        };
        for cadence in [None, Some(60)] {
            assert!(footer(cadence, 150).is_null(), "{cadence:?} at the edge");
            assert!(!footer(cadence, 151).is_null(), "{cadence:?} past it");
        }
        assert!(footer(Some(300), 151).is_null(), "a healthy 5-minute gap");
        assert!(footer(Some(300), 750).is_null(), "2.5 cycles is the edge");
        assert!(
            !footer(Some(300), 751).is_null(),
            "past it the walk looks stuck"
        );
    }

    #[test]
    fn before_the_first_walk_the_panel_says_it_is_reading() {
        let payload = ai(&UsageState::new());
        assert_eq!(payload["message"]["text"], LOADING_MESSAGE);
        assert_eq!(payload["loading"], true);
        assert_eq!(payload["trailing"], "");
        assert!(payload["windows"].as_array().unwrap().is_empty());
        assert!(payload["projects"].is_null());
        assert!(
            payload["machineHeading"].is_null(),
            "no heading over no rows"
        );
        assert!(payload["footer"].is_null(), "nothing to be stale yet");
    }

    /// A provider whose key nobody has read yet contributes no section — the
    /// same silence as one that is genuinely unconfigured, and deliberately so:
    /// materialising a section here would put a row of em dashes on screen for
    /// a provider we cannot yet say exists.
    #[test]
    fn a_provider_contributes_nothing_until_a_pass_has_read_its_key() {
        let payload = view(&UsageState::new(), 0, NeonRates::default(), CADENCE, NOW);
        assert!(payload["providers"]
            .as_array()
            .expect("providers")
            .is_empty());
    }

    /// …and once a pass holds the key the section appears *loading*, not as the
    /// row of em dashes under an error it used to be. `failed()` flipping the
    /// provider configured is what made a first failure its debut.
    #[test]
    fn a_provider_section_appears_as_loading_before_its_first_read_settles() {
        let mut state = UsageState::new();
        state.neon_mut().begin();
        let payload = view(&state, 0, NeonRates::default(), CADENCE, NOW);
        assert!(
            section(&payload, "neon").is_some(),
            "the section is present"
        );
        assert_eq!(payload["loading"], true);
        assert!(state.neon.is_loading());
        // Before the first read there is no age to show: no warning, and no
        // `ago` anywhere in the section's freshness.
        assert!(payload["footer"].is_null());
        let text = payload["freshness"]["text"].as_str().unwrap_or_default();
        assert!(!text.contains("ago"), "no fabricated age: {text}");
    }

    /// A read that begins drops the credential store's refusal, so a recovered
    /// keychain is not shown under its old error for one more read.
    #[test]
    fn beginning_a_read_clears_a_credential_store_reason() {
        let mut state = UsageState::new();
        state.neon_mut().begin();
        state
            .neon_mut()
            .unreadable("the keychain is locked".to_owned());
        assert!(!state.neon.is_loading());
        state.neon_mut().begin();
        assert!(state.neon.last_error.is_none());
        assert!(state.neon.is_loading());
    }

    /// A vendor failure that persists keeps its own reason while the next read
    /// is in flight, rather than flipping to loading for each round trip.
    #[test]
    fn beginning_a_read_keeps_a_vendor_failures_reason() {
        let mut state = UsageState::new();
        state.neon_mut().begin();
        state
            .neon_mut()
            .failed("Neon API request failed".to_owned());
        state.neon_mut().begin();
        assert_eq!(
            state.neon.last_error.as_deref(),
            Some("Neon API request failed")
        );
        assert!(!state.neon.is_loading());
    }

    /// The log root could not even be located, so nothing was read. Distinct
    /// from an empty week, which *is* a measurement.
    #[test]
    fn a_missing_log_root_says_no_usage_data_and_names_itself_in_the_footer() {
        let payload = ai_on(&fixture_state(Fixture::Empty, NOW, NOW));
        assert_eq!(payload["message"]["text"], NO_DATA_MESSAGE);
        // No `· last ok 0s ago`. There is no log root, so no walk has ever
        // succeeded, and the suffix used to be a reassurance about a reading
        // that never happened — restated on every pass, forever.
        // Named `Claude Code` (#846), the label of the tile's Claude Code row,
        // which the tile paints as `—` with `rollupsMessage` while local usage is
        // on (#913). The line is the `claude-today` row's, so it never reads as
        // the plan's.
        assert!(payload["machineHeading"].is_null());
        assert_eq!(
            payload["footer"]["text"],
            format!("⚠ Claude Code: {NO_LOG_ROOT_MESSAGE}")
        );
    }

    #[test]
    fn a_measured_but_empty_week_says_so_rather_than_rendering_zero_rows() {
        let mut state = UsageState::new();
        state.apply_claude(Some(UsageSummary::default()), NOW, None);
        let payload = ai_on(&state);
        assert_eq!(payload["message"]["text"], EMPTY_MESSAGE);
        assert!(payload["windows"].as_array().unwrap().is_empty());
        // No `0 today` inferred from an empty week (#913): the figure and the
        // header are empty, and the row says why in `rollupsMessage`.
        assert_eq!(payload["claudeToday"], "");
        assert_eq!(payload["trailing"], "");
        assert_eq!(payload["claudeLogsOn"], true);
        assert_eq!(payload["rollupsMessage"]["text"], EMPTY_MESSAGE);
    }

    #[test]
    fn content_renders_both_windows_and_at_most_four_projects() {
        let payload = ai(&measured());
        assert!(payload["message"].is_null());

        let windows = payload["windows"].as_array().unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0]["label"], "LAST 5H");
        assert_eq!(windows[0]["value"], "820k");
        assert_eq!(windows[1]["label"], "LAST 7D");
        assert_eq!(windows[1]["value"], "4.3M");
        assert_eq!(windows[0]["valueColor"], color::hex(color::GREEN));

        assert_eq!(payload["projects"]["label"], "TOP PROJECTS (7D)");
        let rows = payload["projects"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 4, "the fifth project is cut");
        assert_eq!(rows[0]["name"], "solador");
        assert_eq!(rows[0]["value"], "2.1M");
        assert_eq!(rows[0]["dotColor"], color::hex(color::GREEN_DIM));

        assert_eq!(payload["claudeToday"], "1.2M today");
        assert_eq!(payload["trailing"], "Claude Code \u{b7} 1.2M today");
    }

    /// The subscription publishes no ceiling, so the window rows carry no bar
    /// at all — not a null one, which would read as a feature half-wired.
    #[test]
    fn window_rows_carry_no_progress_bar() {
        let payload = ai(&measured());
        for row in payload["windows"].as_array().unwrap() {
            assert!(row.get("bar").is_none(), "got {row}");
        }
    }

    #[test]
    fn a_project_list_that_is_empty_renders_no_heading_at_all() {
        let mut summary = fixture_summary();
        summary.projects_last_7d.clear();
        let mut state = UsageState::new();
        state.apply_claude(Some(summary), NOW, None);
        assert!(ai(&state)["projects"].is_null());
    }

    // MARK: provider sections

    /// An unconfigured provider contributes nothing — no heading, no em dash,
    /// no divider.
    #[test]
    fn an_unconfigured_provider_renders_no_section() {
        let payload = view(
            &fixture_state(Fixture::Empty, NOW, NOW),
            QUOTA,
            NeonRates::default(),
            CADENCE,
            NOW,
        );
        assert!(payload["providers"].as_array().unwrap().is_empty());
    }

    #[test]
    fn a_measured_provider_renders_its_figures_in_ink() {
        let payload = view(&measured(), QUOTA, RATES, CADENCE, NOW);
        let neon = section(&payload, "neon").expect("neon section");
        assert_eq!(neon["rows"][0]["label"], "NEON COMPUTE (MTD)");
        assert_eq!(neon["rows"][0]["value"], "12.4 CU-h");
        assert_eq!(neon["rows"][0]["valueColor"], color::hex(color::INK));
        assert_eq!(neon["rows"][1]["label"], "NEON STORAGE");
        assert_eq!(neon["rows"][1]["value"], "3.2 GiB");

        let sentry = section(&payload, "sentry").expect("sentry section");
        assert_eq!(sentry["rows"][0]["label"], "SENTRY ERRORS (30D)");
        assert_eq!(sentry["rows"][0]["value"], "9k");
    }

    /// The whole point of the enums in `crates/usage`: an API that answered but
    /// measured nothing renders an em dash, never a 0.
    #[test]
    fn an_unmeasured_provider_renders_an_em_dash_and_says_why() {
        let payload = view(
            &fixture_state(Fixture::Unmeasured, NOW, NOW),
            QUOTA,
            NeonRates::default(),
            CADENCE,
            NOW,
        );

        let neon = section(&payload, "neon").expect("neon section");
        for row in neon["rows"].as_array().unwrap() {
            assert_eq!(row["value"], "—", "got {row}");
            assert_eq!(row["valueColor"], color::hex(color::MUTED));
        }
        // …in the header, naming the section it belongs to. Not under the rows,
        // where it would make the card taller than the panel beside it.
        assert!(neon["footer"].is_null(), "no section carries its own line");
        assert!(payload["footer"]["text"]
            .as_str()
            .expect("a header line")
            .contains(&format!(
                "⚠ Neon: {NEON_NO_CONSUMPTION_MESSAGE} · last ok 0s ago"
            )));

        let sentry = section(&payload, "sentry").expect("sentry section");
        assert_eq!(sentry["rows"][0]["value"], "—");
    }

    // MARK: Neon estimate + invoice rows

    /// The estimate row appears only when rates are set AND usage is measured.
    #[test]
    fn the_estimate_row_needs_rates_and_a_measurement() {
        let payload = view(&measured(), QUOTA, RATES, CADENCE, NOW);
        let neon = section(&payload, "neon").expect("neon section");
        let rows = neon["rows"].as_array().unwrap();
        let est = rows
            .iter()
            .find(|r| r["label"] == "NEON EST. CHARGES (MTD)")
            .expect("estimate row");
        // Measured fixture: 12.4 CU-h × 0.106 + 3.25 GiB × 0.35 = 2.4519
        assert_eq!(est["value"], "≈ $2.45");

        let unpriced = view(&measured(), QUOTA, NeonRates::default(), CADENCE, NOW);
        let neon = section(&unpriced, "neon").expect("neon section");
        assert!(
            neon["rows"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["label"] != "NEON EST. CHARGES (MTD)"),
            "no rates ⇒ the row is absent, not —"
        );
    }

    /// The invoice row: real dollars when known, — before the first read or
    /// for an org with no invoices yet.
    #[test]
    fn the_invoice_row_shows_the_latest_total_or_a_dash() {
        let mut state = measured();
        state.neon_invoice_mut().succeeded(
            NeonInvoiceSummary::Latest {
                total: 15.91,
                currency: "USD".into(),
            },
            NOW,
            None,
        );
        let payload = view(&state, QUOTA, NeonRates::default(), CADENCE, NOW);
        let neon = section(&payload, "neon").expect("neon section");
        let row = neon["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["label"] == "NEON LAST INVOICE")
            .expect("invoice row");
        assert_eq!(row["value"], "$15.91");

        let mut fresh = measured();
        fresh
            .neon_invoice_mut()
            .succeeded(NeonInvoiceSummary::NoInvoices, NOW, None);
        let payload = view(&fresh, QUOTA, NeonRates::default(), CADENCE, NOW);
        let neon = section(&payload, "neon").expect("neon section");
        let row = neon["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["label"] == "NEON LAST INVOICE")
            .expect("invoice row");
        assert_eq!(row["value"], "—");
    }

    /// Consumption's error owns the warning; the invoice's shows only when
    /// consumption is healthy. The rule is unchanged by the hoist — only where
    /// the line it produces ends up (`payload["footer"]`, not the section's).
    #[test]
    fn the_consumption_error_outranks_the_invoice_error_in_the_footer() {
        let mut state = measured();
        state
            .neon_invoice_mut()
            .failed("invoices: Neon API request failed (HTTP 404)".to_owned());
        state
            .neon_mut()
            .failed("Neon API request failed (HTTP 500)".to_owned());
        let payload = view(&state, QUOTA, NeonRates::default(), CADENCE, NOW);
        let text = payload["footer"]["text"].as_str().unwrap();
        assert!(text.contains("HTTP 500"));
        assert!(
            !text.contains("404"),
            "the invoice's error text must be absent when consumption's error wins: {text}"
        );
        assert!(text.contains("Neon:"), "and it says whose failure it is");
    }

    /// When consumption is healthy but the invoice read failed, the invoice's
    /// error is the only one available and must still reach the header line —
    /// the `.or(invoice.last_error.as_deref())` fallback in `neon_section`.
    #[test]
    fn the_invoice_error_reaches_the_footer_when_consumption_is_healthy() {
        let mut state = measured();
        state
            .neon_invoice_mut()
            .failed("invoices: Neon API request failed (HTTP 404)".to_owned());
        let payload = view(&state, QUOTA, NeonRates::default(), CADENCE, NOW);
        assert!(payload["footer"]["text"]
            .as_str()
            .unwrap()
            .contains("invoices:"));
    }

    // MARK: the quota bar

    #[test]
    fn the_quota_bar_needs_both_a_quota_and_a_known_count() {
        // Quota set, count known -> a bar.
        let with_bar = view(&measured(), QUOTA, RATES, CADENCE, NOW);
        let bar = &section(&with_bar, "sentry").expect("sentry")["bar"];
        assert_eq!(bar["fraction"], 0.94);
        assert_eq!(bar["color"], color::hex(color::AMBER), "9400/10000 is 94%");

        // No quota -> no bar, however well measured the count is.
        let no_quota = view(&measured(), 0, RATES, CADENCE, NOW);
        assert!(section(&no_quota, "sentry").expect("sentry")["bar"].is_null());

        // Quota set, count unknown -> no bar. A bar at a defaulted 0 would
        // read "comfortably under quota" when the truth is "we don't know".
        let unknown = view(
            &fixture_state(Fixture::Unmeasured, NOW, NOW),
            QUOTA,
            NeonRates::default(),
            CADENCE,
            NOW,
        );
        assert!(section(&unknown, "sentry").expect("sentry")["bar"].is_null());
    }

    #[test]
    fn the_quota_bar_reds_at_quota_and_pins_full_past_it() {
        let mut state = measured();
        state.sentry.succeeded(
            SentryUsageSummary::Measured {
                accepted_error_events: 25_000,
                outcome_group_count: std::num::NonZeroUsize::new(1).expect("non-zero"),
            },
            NOW,
            None,
        );
        let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
        let bar = &section(&payload, "sentry").expect("sentry")["bar"];
        assert_eq!(bar["fraction"], 1.0);
        assert_eq!(bar["color"], color::hex(color::RED));
    }

    /// A real zero is a measurement and does get a bar — an empty one.
    #[test]
    fn a_measured_zero_still_draws_its_bar() {
        let mut state = measured();
        state.sentry.succeeded(
            SentryUsageSummary::Measured {
                accepted_error_events: 0,
                outcome_group_count: std::num::NonZeroUsize::new(2).expect("non-zero"),
            },
            NOW,
            None,
        );
        let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
        let sentry = section(&payload, "sentry").expect("sentry");
        assert_eq!(sentry["rows"][0]["value"], "0");
        assert_eq!(sentry["bar"]["fraction"], 0.0);
    }

    // MARK: freshness

    /// The two clocks, side by side. Ten minutes into an hourly cycle the
    /// figures are still current and nothing is added; one second past the
    /// cadence they are dated, in amber, while the footer stays silent —
    /// the window neither field can express on its own.
    #[test]
    fn each_metered_section_dates_its_figures_once_a_whole_cycle_has_passed() {
        let live = view(&measured(), QUOTA, RATES, CADENCE, NOW + 600);
        assert!(
            live["freshness"].is_null(),
            "current figures paint as they always did"
        );

        let at = NOW + CADENCE + 1;
        let stale = view(&measured(), QUOTA, RATES, CADENCE, at);
        assert_eq!(
            stale["freshness"]["text"],
            "Neon: as of 1h ago · Sentry: as of 1h ago"
        );
        assert_eq!(stale["freshness"]["color"], color::hex(color::AMBER));
        // …and the *warning* has not fired: the window is 90m, the cadence an
        // hour. Folding the two into one field would have to pick which of
        // those two edges to keep.
        assert!(
            stale["footer"].is_null(),
            "the panel's warning stays clean: dated is not late"
        );
    }

    /// Neither line may live under the body. Both used to — the warning until
    /// #351, the clock until #355 — and both appear only when something is
    /// wrong, so each cost the card a line of height the moment it fired, which
    /// `.panel-row` then spent on every other card in the row.
    #[test]
    fn a_section_carries_neither_line_of_its_own() {
        // Far enough past the 90m window that both lines are firing, so the
        // assertions below are about where they went rather than about a
        // fixture with nothing to say.
        let at = NOW + 23 * 3_600;
        let payload = view(&measured(), QUOTA, RATES, CADENCE, at);
        assert_eq!(
            payload["footer"]["text"],
            "⚠ Neon: stale · updated 23h ago ⚠ Sentry: stale · updated 23h ago"
        );
        assert_eq!(
            payload["freshness"]["text"],
            "Neon: as of 23h ago · Sentry: as of 23h ago"
        );
        for id in [NEON_ID, SENTRY_ID] {
            let provider = section(&payload, id).expect(id);
            assert!(provider["footer"].is_null(), "{id} warning");
            assert!(provider["freshness"].is_null(), "{id} clock");
        }
    }

    /// The failure this field exists to prevent: a section that has never once
    /// answered publishing an age of zero, which would paint it as the freshest
    /// thing on the card — and, in the header, a named blank reserving a line
    /// for a measurement nobody took.
    #[test]
    fn a_section_that_has_never_read_publishes_no_age_rather_than_a_zero() {
        let mut state = UsageState::new();
        state.neon_mut().begin();
        let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
        assert!(
            section(&payload, NEON_ID).is_some(),
            "the section itself is rendered"
        );
        assert!(
            payload["freshness"].is_null(),
            "there is no figure to qualify"
        );
    }

    /// `freshness` is additive: a failed read still dates the figure it is
    /// carrying forward, and the footer still names the failure. Two fields,
    /// two strings, both in the header, and never joined.
    #[test]
    fn a_dated_figure_and_a_failure_are_reported_side_by_side() {
        let at = NOW + CADENCE + 1;
        let mut state = measured();
        state
            .neon
            .failed("Neon API request failed (HTTP 500)".to_owned());
        let payload = view(&state, QUOTA, RATES, CADENCE, at);
        let neon = section(&payload, "neon").expect("neon");
        assert_eq!(neon["rows"][0]["value"], "12.4 CU-h", "last good is kept");
        assert_eq!(
            payload["freshness"]["text"], "Neon: as of 1h ago · Sentry: as of 1h ago",
            "both sections are dated; only one of them failed"
        );
        assert_eq!(
            payload["footer"]["text"],
            "⚠ Neon: Neon API request failed (HTTP 500) · last ok 1h ago"
        );
        assert_ne!(payload["freshness"]["text"], payload["footer"]["text"]);
    }

    /// The age is classified against the operator's cadence, not a constant
    /// here: an operator who polls every four hours must not be told a
    /// two-hour-old reading is stale.
    #[test]
    fn a_longer_configured_cadence_keeps_a_reading_live_for_longer() {
        let two_hours = 2 * 3_600;
        let payload = view(&measured(), QUOTA, RATES, 4 * 3_600, NOW + two_hours);
        assert!(payload["freshness"].is_null(), "still live at four hours");
        let payload = view(&measured(), QUOTA, RATES, CADENCE, NOW + two_hours);
        assert_eq!(
            payload["freshness"]["text"],
            "Neon: as of 2h ago · Sentry: as of 2h ago"
        );
    }

    /// Two sections, two clocks, one line — and each names the block it dates.
    /// Unattributed they are the byte-identical `as of 23h ago` twice over: a
    /// header saying the same thing twice and identifying neither, which is the
    /// failure that made the warnings' attribution load-bearing in #351.
    #[test]
    fn two_dated_sections_are_distinguishable_on_the_one_clock_line() {
        let at = NOW + 23 * 3_600;
        let payload = view(&measured(), QUOTA, RATES, CADENCE, at);
        let line = payload["freshness"]["text"].as_str().expect("a clock line");
        for id in [NEON_ID, SENTRY_ID] {
            assert!(
                line.contains(&format!("{}: ", section_name(id, NameOf::default()))),
                "{id} is named"
            );
            assert!(
                section(&payload, id).is_some(),
                "{id} is named after a section that exists"
            );
        }
        // Two questions, two strings — same header, never the same line.
        assert_ne!(payload["freshness"]["text"], payload["footer"]["text"]);
    }

    // MARK: footers

    /// Each reading is still measured against **its own window**, the whole
    /// reason the window is an argument: 10 minutes is stale for Claude (150s)
    /// and perfectly fine for the hourly providers, so only the Claude Code
    /// rollups warn.
    #[test]
    fn each_panel_measures_its_reading_on_its_own_window() {
        let later = NOW + 600;
        let payload = view(&measured(), QUOTA, RATES, CADENCE, later);
        assert!(payload["footer"].is_null(), "{}", payload["footer"]);
        for id in [NEON_ID, SENTRY_ID] {
            assert!(section(&payload, id).expect(id)["footer"].is_null(), "{id}");
        }
        assert_eq!(
            ai_usage_view(&measured(), LOGS_ONLY, later)["footer"]["text"],
            "⚠ Claude Code: stale · updated 10m ago"
        );
    }

    /// Two sections degrading at once. Hoisted unattributed these were the
    /// byte-identical `⚠ stale · updated 23h ago` twice over — a header line
    /// that said the same thing twice and identified neither. Each names itself
    /// with the very id its section is keyed by, so the line points at a block a
    /// reader can find.
    #[test]
    fn two_degraded_sections_are_distinguishable_on_the_one_line() {
        let at = NOW + 23 * 3_600;
        let payload = view(&measured(), QUOTA, RATES, CADENCE, at);
        assert_eq!(
            payload["footer"]["text"],
            "⚠ Neon: stale · updated 23h ago ⚠ Sentry: stale · updated 23h ago"
        );
        for id in [NEON_ID, SENTRY_ID] {
            assert!(
                section(&payload, id).is_some(),
                "{id} is named after a section that exists"
            );
        }
    }

    #[test]
    fn a_provider_failure_keeps_the_last_good_figure_and_dates_it() {
        let mut state = measured();
        state
            .neon
            .failed("Neon API request failed (HTTP 500)".to_owned());
        let payload = view(&state, QUOTA, RATES, CADENCE, NOW + 300);
        let neon = section(&payload, "neon").expect("neon");
        assert_eq!(neon["rows"][0]["value"], "12.4 CU-h", "last good is kept");
        assert_eq!(
            payload["footer"]["text"],
            "⚠ Neon: Neon API request failed (HTTP 500) · last ok 5m ago"
        );
    }

    /// Clearing a credential must take the figures with it, or the next time
    /// the key is saved the section reappears showing an hour-old number as if
    /// it had just been read. That includes the invoice: a stale dollar figure
    /// must not outlive the credential that read it, so the drop goes through
    /// `neon_unconfigure()`, not a bare `state.neon.unconfigure()`.
    #[test]
    fn unconfiguring_a_provider_drops_its_retained_figure() {
        let mut state = measured();
        state.neon_unconfigure();
        let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
        assert!(section(&payload, "neon").is_none());

        state.neon.begin();
        let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
        let neon = section(&payload, "neon").expect("neon");
        assert_eq!(neon["rows"][0]["value"], "—");
        assert_eq!(
            neon["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["label"] == "NEON LAST INVOICE")
                .expect("invoice row")["value"],
            "—",
            "the invoice figure must not outlive the credential that read it"
        );
    }

    /// A keychain that will not answer is not a user without a Neon key.
    /// Reading it as one deletes a live section, and its retained figure, for a
    /// full hour with nothing on screen to say why.
    #[test]
    fn an_unreadable_credential_store_keeps_the_section_and_says_so() {
        let mut state = measured();
        state
            .neon_mut()
            .unreadable("couldn't read the credential store".to_owned());

        let payload = view(&state, QUOTA, RATES, CADENCE, NOW + 120);
        let neon = section(&payload, "neon").expect("the section stays");
        assert_eq!(neon["rows"][0]["value"], "12.4 CU-h", "last good is kept");
        assert_eq!(
            payload["footer"]["text"],
            "⚠ Neon: couldn't read the credential store · last ok 2m ago"
        );
    }

    /// …and must not conjure a section for a provider nobody configured.
    #[test]
    fn an_unreadable_credential_store_stays_silent_when_nothing_was_configured() {
        let mut state = fixture_state(Fixture::Empty, NOW, NOW);
        state
            .sentry_mut()
            .unreadable("couldn't read the credential store".to_owned());
        assert!(
            view(&state, QUOTA, NeonRates::default(), CADENCE, NOW)["providers"]
                .as_array()
                .expect("providers")
                .is_empty()
        );
    }

    // MARK: the fixtures

    /// The showcase is `Measured` plus a Vercel reading (#685): the website's
    /// Usage card is framed on the three providers.
    #[test]
    fn the_showcase_fixture_is_measured_plus_a_vercel_reading() {
        let measured = view(
            &fixture_state(Fixture::Measured, NOW, NOW),
            QUOTA,
            RATES,
            CADENCE,
            NOW,
        );
        let showcase = view(
            &fixture_state(Fixture::Showcase, NOW, NOW),
            QUOTA,
            RATES,
            CADENCE,
            NOW,
        );
        let ids: Vec<&str> = showcase["providers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["neon", "sentry", "vercel"]);
        for id in ["neon", "sentry"] {
            assert_eq!(section(&showcase, id), section(&measured, id), "{id}");
        }
        let rows = section(&showcase, "vercel").expect("vercel")["rows"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(rows[0]["label"], "VERCEL SPEND (MTD)");
        assert_eq!(rows[1]["label"], "VERCEL BEYOND PLAN");
        assert_eq!(rows.len(), 5, "two totals then three service rows");
        let labels: Vec<&str> = rows[2..]
            .iter()
            .map(|r| r["label"].as_str().unwrap())
            .collect();
        assert_eq!(labels, ["PRO", "FUNCTION INVOCATIONS", "FLUID ACTIVE CPU"]);
        for row in &rows {
            let value = row["value"].as_str().expect("a string value");
            assert!(value.starts_with('$'), "{row}");
        }
    }

    /// The Playwright suite renders these payloads, so a fixture that quietly
    /// lost the case it claims to exercise would leave that suite green while
    /// covering nothing. Asserted here, where a Rust test can see it.
    #[test]
    fn the_fixtures_cover_every_rendering_the_panel_has() {
        let state = fixture_state(Fixture::Measured, NOW, NOW);
        let rollups = ai(&state);
        assert!(rollups["message"].is_null(), "content, not a state line");
        assert_eq!(rollups["windows"].as_array().unwrap().len(), 2);
        assert!(!rollups["projects"]["rows"].as_array().unwrap().is_empty());
        let measured = view(&state, QUOTA, RATES, CADENCE, NOW);
        assert!(measured["message"].is_null(), "content, not a state line");
        assert_eq!(measured["providers"].as_array().unwrap().len(), 2);
        assert!(
            !section(&measured, "sentry").expect("sentry")["bar"].is_null(),
            "the quota bar is only exercised by this fixture"
        );
        let neon_rows = section(&measured, "neon").expect("neon")["rows"]
            .as_array()
            .unwrap()
            .clone();
        assert!(
            neon_rows
                .iter()
                .any(|r| r["label"] == "NEON EST. CHARGES (MTD)"),
            "priced rates must produce an estimate row in the fixture"
        );
        assert_eq!(
            neon_rows
                .iter()
                .find(|r| r["label"] == "NEON LAST INVOICE")
                .expect("invoice row")["value"],
            "$15.91"
        );

        let unmeasured = view(
            &fixture_state(Fixture::Unmeasured, NOW, NOW),
            QUOTA,
            NeonRates::default(),
            CADENCE,
            NOW,
        );
        assert_eq!(unmeasured["providers"].as_array().unwrap().len(), 2);
        assert!(
            section(&unmeasured, "sentry").expect("sentry")["bar"].is_null(),
            "a quota with no count must suppress the bar"
        );
        let unmeasured_line = unmeasured["footer"]["text"]
            .as_str()
            .expect("both blank sections explain themselves");
        for id in [NEON_ID, SENTRY_ID] {
            let s = section(&unmeasured, id).expect(id);
            assert!(
                s["footer"].is_null(),
                "{id} must not carry a line of its own"
            );
            assert!(
                unmeasured_line.contains(&format!("⚠ {}: ", section_name(id, NameOf::default()))),
                "{id} explains why it is blank, and says it is {id}: {unmeasured_line}"
            );
            assert_eq!(s["rows"][0]["value"], "—");
        }
        assert!(
            section(&unmeasured, "neon").expect("neon")["rows"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["label"] != "NEON EST. CHARGES (MTD)"),
            "unpriced/unmeasured fixture must not show an estimate row"
        );

        let state = fixture_state(Fixture::Empty, NOW, NOW);
        let empty = ai_on(&state);
        assert_eq!(empty["message"]["text"], NO_DATA_MESSAGE);
        assert_eq!(empty["trailing"], "");
        let empty = view(&state, QUOTA, NeonRates::default(), CADENCE, NOW);
        assert!(empty["providers"].as_array().unwrap().is_empty());
        assert_eq!(empty["loading"], false, "a pass has read every key");
    }
    // ---- GitHub Copilot ----

    const COPILOT_ON: PlanInputs = PlanInputs {
        copilot_org: true,
        ..PERSONAL_ON
    };

    /// A personal part that is off says nothing at all, not even that it is
    /// waiting: before the first pass its reading is undecided, and that is
    /// only the ticked parts' to wait on.
    #[test]
    fn a_personal_part_that_is_off_is_not_waiting_before_the_first_pass() {
        let state = UsageState::new();
        let seat_only = PlanInputs {
            copilot_personal: CopilotPersonalReads {
                seat: true,
                billing: false,
            },
            ..PlanInputs::OFF
        };
        let payload = ai_usage_view(&state, seat_only, NOW);
        assert_eq!(line(&payload, COPILOT_PLAN_ID)["loading"], true);
        let billing = line(&payload, COPILOT_PERSONAL_ID);
        assert_eq!(billing["loading"], false);
        assert_eq!(billing["undecided"], false);
        assert!(billing["warning"].is_null());
        let payload = ai_usage_view(&state, PlanInputs::OFF, NOW);
        for id in [COPILOT_PLAN_ID, COPILOT_PERSONAL_ID] {
            assert_eq!(line(&payload, id)["loading"], false, "{id}");
        }
    }

    /// Unticking one personal part drops only its reading and its answer in
    /// flight: the other part's answer is still its own, because the token it
    /// was read with has not gone. The dropped reading is left undecided, not
    /// absent: ticked again before a pass, it is waiting, never "not set up".
    #[test]
    fn keeping_one_personal_part_drops_only_the_other_and_its_answer_in_flight() {
        let mut state = both_readings();
        let generation = state.copilot_personal_begin_now(CopilotPersonalReads::BOTH);
        state.copilot_personal_keep_only(CopilotPersonalReads {
            seat: true,
            billing: false,
        });
        assert_eq!(state.copilot_personal, CopilotState::default());
        assert!(state.copilot_plan.read.summary.is_some());
        assert!(!state.copilot_billing_is_current(generation));
        assert!(state.copilot_seat_is_current(generation));
        // The seat unticked in turn: now its answer goes too, and the billing
        // half's generation does not move a second time.
        let generation = state.copilot_personal_begin_now(CopilotPersonalReads::BOTH);
        state.copilot_personal_keep_only(CopilotPersonalReads {
            seat: false,
            billing: true,
        });
        assert!(state.copilot_billing_is_current(generation));
        assert!(!state.copilot_seat_is_current(generation));
        // Billed to you ticked again before a pass: waiting, and the seat's
        // figure is still there.
        let mut state = both_readings();
        state.copilot_personal_keep_only(CopilotPersonalReads {
            seat: true,
            billing: false,
        });
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        assert!(copilot_row(&payload, COPILOT_PERSONAL_ID).is_none());
        assert_eq!(line(&payload, COPILOT_PERSONAL_ID)["loading"], true);
        assert!(plan_row_of(&payload).unwrap()["metrics"][0].is_object());
    }

    /// A pass takes its generation before it reads the flags. Billed to you
    /// unticked at Finish in between (the pass still read it as on): the pass
    /// does not begin it, and its answer would be dropped; the seat begins.
    #[test]
    fn a_part_unticked_after_the_pass_took_its_generation_is_not_begun() {
        let mut state = UsageState::new();
        let generation = state.copilot_personal_generation();
        state.copilot_personal_keep_only(CopilotPersonalReads {
            seat: true,
            billing: false,
        });
        state.copilot_personal_begin(CopilotPersonalReads::BOTH, generation);
        assert!(!state.copilot_personal.read.is_loading());
        assert!(!state.copilot_billing_is_current(generation));
        assert!(state.copilot_plan.read.is_loading());
        assert!(state.copilot_seat_is_current(generation));
    }

    /// Unticking the seat alone hides its meter and its warning on the same
    /// frame, before any pass has dropped the figure, and keeps Billed to you.
    #[test]
    fn unticking_the_seat_hides_its_meter_at_once_and_keeps_the_half() {
        let state = both_readings();
        let billed_only = PlanInputs {
            copilot_personal: CopilotPersonalReads {
                seat: false,
                billing: true,
            },
            ..PlanInputs::OFF
        };
        let payload = ai_usage_view(&state, billed_only, NOW);
        let card = plan_row_of(&payload).unwrap();
        assert_eq!(card["label"], "Copilot");
        assert!(card["metrics"].as_array().unwrap().is_empty());
        assert!(copilot_row(&payload, COPILOT_PERSONAL_ID).is_some());
        let seat = line(&payload, COPILOT_PLAN_ID);
        assert_eq!(seat["on"], false);
        assert_eq!(seat["loading"], false);
        assert!(seat["warning"].is_null());
    }

    /// Both of Personal's parts ticked, the seat and Billed to you, as a store
    /// from before they were split reads: what every reading below assumes
    /// unless it is about a part being off.
    const PERSONAL_ON: PlanInputs = PlanInputs {
        copilot_personal: CopilotPersonalReads::BOTH,
        ..PlanInputs::OFF
    };

    fn copilot_usage(used: Option<f64>, billed: Option<f64>) -> CopilotUsage {
        CopilotUsage {
            credits: ::copilotusage::Usage {
                used,
                included: Some(30.0),
                billed_usd: billed,
                products: vec![::copilotusage::ProductUse {
                    product: Some("Product-one".into()),
                    quantity: used,
                    models: vec![
                        ::copilotusage::ModelUse {
                            model: "model-alpha".into(),
                            quantity: 70.0,
                        },
                        ::copilotusage::ModelUse {
                            model: "model-beta".into(),
                            quantity: 30.0,
                        },
                    ],
                }],
            },
            premium: None,
        }
    }

    /// A billing half, which rides the one Copilot card's `halves`.
    fn copilot_row<'a>(payload: &'a Value, id: &str) -> Option<&'a Value> {
        payload["plans"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == COPILOT_PLAN_ID)?["halves"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
    }

    /// Copilot's sources keep their own ids in the lines, after API spend, and
    /// a half that is not set up is no entry at all. The halves ride the one
    /// card after Codex, and no `copilot` list is left beside it.
    #[test]
    fn copilot_halves_ride_the_one_card_with_their_own_line_ids() {
        let payload = ai_usage_view(&measured(), FIXTURE_PLANS, NOW);
        let ids: Vec<&str> = payload["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "claude-plan",
                "codex-plan",
                "copilot-plan",
                "antigravity-plan",
                "anthropic-api",
                "openai-api",
                "copilot-org",
                "copilot-personal",
                "claude-today"
            ]
        );
        assert!(payload.get("copilot").is_none(), "the halves left the list");
        let plan_ids: Vec<&str> = payload["plans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            plan_ids,
            [
                "claude-plan",
                "codex-plan",
                "copilot-plan",
                "antigravity-plan"
            ]
        );
        let org = copilot_row(&payload, COPILOT_ORG_ID).expect("org row");
        assert_eq!(org["label"], "Additional usage");
        assert_eq!(org["owner"], "example-org");
        assert_eq!(org["value"], "$9.90");
        assert_eq!(
            org["note"],
            "1100 credits used \u{b7} 110 included \u{b7} 40 premium requests"
        );
        // Products, each with its models beneath; the half has no flat list.
        assert!(org.get("models").is_none());
        let products = org["products"].as_array().unwrap();
        assert_eq!(products.len(), 2);
        assert_eq!(products[0]["name"], "Copilot");
        assert_eq!(products[0]["value"], "900");
        assert_eq!(products[0]["models"][0]["name"], "model-alpha");
        assert_eq!(products[0]["models"][0]["value"], "600");
        assert_eq!(products[0]["models"][1]["name"], "model-beta");
        assert_eq!(products[1]["name"], "Code Quality");
        assert_eq!(products[1]["value"], "200");
        assert_eq!(products[1]["models"].as_array().unwrap().len(), 1);
        assert_eq!(products[1]["models"][0]["name"], "model-gamma");
        let personal = copilot_row(&payload, COPILOT_PERSONAL_ID).expect("personal row");
        assert_eq!(personal["label"], "Additional usage");
        assert_eq!(personal["owner"], "billed to example-user");
        assert!(personal.get("models").is_none());
        assert!(
            !personal["note"].as_str().unwrap().contains("premium"),
            "no premium line when that report had none"
        );
        // Nothing here is a meter: the API reports no pool.
        assert!(org.get("bar").is_none() && org.get("metrics").is_none());
    }

    #[test]
    fn an_unmeasured_copilot_figure_is_a_dash_and_the_note_names_only_what_was_measured() {
        let mut state = nothing_added();
        state.copilot_personal.login = "example-user".into();
        state
            .copilot_personal
            .read
            .succeeded(copilot_usage(None, None), NOW, None);
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        let row = copilot_row(&payload, COPILOT_PERSONAL_ID).expect("row");
        assert_eq!(row["value"], "\u{2014}");
        assert_eq!(row["note"], "30 included");
        // Not even an included figure: no note at all, never a zero.
        let mut none = copilot_usage(None, None);
        none.credits.included = None;
        state.copilot_personal.read.succeeded(none, NOW, None);
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        assert!(copilot_row(&payload, COPILOT_PERSONAL_ID).expect("row")["note"].is_null());
    }

    /// A half that is set up but has no reading yet, or whose first read
    /// failed, is a line in `halves` that reads `—` with no owner-less figure:
    /// no note, no products, never `$0.00`.
    #[test]
    fn a_half_still_loading_or_failed_on_its_first_read_reads_a_dash() {
        let mut state = nothing_added();
        state.copilot_personal.login = "example-user".into();
        state.copilot_personal.read.begin();
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        let half = copilot_row(&payload, COPILOT_PERSONAL_ID).expect("half");
        assert_eq!(half["value"], "\u{2014}");
        assert!(half["note"].is_null());
        assert!(half["products"].as_array().unwrap().is_empty());
        assert_eq!(half["owner"], "billed to example-user");
        assert_eq!(payload["loading"], true);

        let mut state = nothing_added();
        state.copilot_personal.login = "example-user".into();
        state
            .copilot_personal
            .read
            .failed("GitHub is failing".into());
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        let half = copilot_row(&payload, COPILOT_PERSONAL_ID).expect("half");
        assert_eq!(half["value"], "\u{2014}");
        assert!(half["note"].is_null());
        assert!(half["products"].as_array().unwrap().is_empty());
    }

    #[test]
    fn the_org_row_says_actions_billing_is_not_set_up_and_reads_a_dash() {
        let mut state = nothing_added();
        state.copilot_org_mut().note_enabled();
        state.copilot_org_mut().note_login("example-org");
        state
            .copilot_org_mut()
            .needs("Actions billing isn't set up");
        let payload = ai_usage_view(&state, COPILOT_ON, NOW);
        let row = copilot_row(&payload, COPILOT_ORG_ID).expect("row");
        assert_eq!(row["value"], "\u{2014}");
        assert_eq!(
            payload["footer"]["text"],
            "\u{26a0} Additional usage \u{b7} example-org: Actions billing isn't set up"
        );
        assert_eq!(payload["message"], Value::Null);
    }

    /// Unticking the organization part removes its half from the card, and its
    /// warning, on the same frame, before any pass has dropped the figure.
    #[test]
    fn unticking_org_hides_its_row_and_its_warning_at_once() {
        let mut state = nothing_added();
        state
            .copilot_org_mut()
            .read
            .failed("GitHub is rate-limiting".into());
        let on = ai_usage_view(&state, COPILOT_ON, NOW);
        assert!(copilot_row(&on, COPILOT_ORG_ID).is_some());
        assert!(on["footer"]["text"]
            .as_str()
            .unwrap()
            .contains("Additional usage"));
        let off = ai_usage_view(&state, PERSONAL_ON, NOW);
        assert!(copilot_row(&off, COPILOT_ORG_ID).is_none());
        assert!(off["footer"].is_null());
        let line = off["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == COPILOT_ORG_ID)
            .unwrap();
        assert_eq!(line["on"], false);
        assert_eq!(line["loading"], false);
    }

    #[test]
    fn a_changed_login_drops_the_previous_figures_and_the_same_login_keeps_them() {
        let mut half = CopilotState::default();
        half.note_login("org-one");
        half.read
            .succeeded(copilot_usage(Some(100.0), Some(1.0)), NOW, None);
        half.note_login("org-one");
        assert!(
            half.read.summary.is_some(),
            "the same login keeps its figure"
        );
        half.note_login("org-two");
        assert!(half.read.summary.is_none());
        assert!(half.read.last_updated.is_none());
        assert_eq!(half.login, "org-two");
    }

    #[test]
    fn a_failed_credit_read_keeps_the_last_figure_and_a_failed_premium_read_keeps_the_credits() {
        use copilotusage::{CopilotRead, CopilotUsageError, ErrorKind, Level};
        let mut half = CopilotState::default();
        let usage = copilot_usage(Some(100.0), Some(1.0));
        half.record(
            CopilotRead {
                period: (2026, 11),
                ai_credit: Ok(usage.credits.clone()),
                premium_request: Ok(None),
            },
            NOW,
        );
        assert_eq!(half.read.summary, Some(usage.clone()));
        half.record(
            CopilotRead {
                period: (2026, 11),
                ai_credit: Err(CopilotUsageError::new(Level::User, ErrorKind::Forbidden)),
                premium_request: Ok(None),
            },
            NOW + 1,
        );
        assert_eq!(half.read.summary, Some(usage.clone()), "retained");
        assert!(half
            .read
            .last_error
            .as_deref()
            .unwrap()
            .contains("Plan: read"));
        half.record(
            CopilotRead {
                period: (2026, 11),
                ai_credit: Ok(usage.credits.clone()),
                premium_request: Err(CopilotUsageError::new(Level::User, ErrorKind::RateLimited)),
            },
            NOW + 2,
        );
        assert_eq!(half.read.summary, Some(usage));
        assert!(half
            .read
            .last_error
            .as_deref()
            .unwrap()
            .starts_with("premium requests: "));
    }

    /// The personal token the store would not read has no section, so it warns,
    /// named by `section_name`, and is not the tile's message.
    #[test]
    fn an_unreadable_copilot_token_warns_once_and_is_not_the_setup_sentence() {
        let mut state = nothing_added();
        state.copilot_personal = CopilotState::default();
        state
            .copilot_personal
            .read
            .unreadable("keychain locked".to_owned());
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        assert!(payload["message"].is_null());
        assert_eq!(
            payload["footer"]["text"],
            "\u{26a0} Additional usage \u{b7} billed to you: keychain locked"
        );
        assert!(copilot_row(&payload, COPILOT_PERSONAL_ID).is_none());
    }

    /// With one personal part on, its own reading is the one that holds the
    /// token: an unreadable token there is not "nothing added", whichever part
    /// it is, and the reading of the part that is off is no evidence at all.
    #[test]
    fn an_unreadable_token_under_one_personal_part_is_not_the_setup_sentence() {
        for (reads, id) in [
            (
                CopilotPersonalReads {
                    seat: true,
                    billing: false,
                },
                COPILOT_PLAN_ID,
            ),
            (
                CopilotPersonalReads {
                    seat: false,
                    billing: true,
                },
                COPILOT_PERSONAL_ID,
            ),
        ] {
            let mut state = nothing_added();
            if reads.seat {
                state.copilot_plan = CopilotPlanState::default();
                state
                    .copilot_plan
                    .read
                    .unreadable("keychain locked".to_owned());
            } else {
                state.copilot_personal = CopilotState::default();
                state
                    .copilot_personal
                    .read
                    .unreadable("keychain locked".to_owned());
            }
            let inputs = PlanInputs {
                copilot_personal: reads,
                ..PlanInputs::OFF
            };
            let payload = ai_usage_view(&state, inputs, NOW);
            assert!(payload["message"].is_null(), "{id}: {payload}");
            assert_eq!(
                payload["footer"]["text"],
                format!(
                    "\u{26a0} {}: keychain locked",
                    section_name(id, NameOf::default())
                ),
                "{id}"
            );
        }
    }

    #[test]
    fn the_setup_sentence_names_github_copilot_and_waits_on_its_token() {
        assert!(crate::settings::none_added_message().contains("GitHub Copilot"));
        let mut state = nothing_added();
        state.copilot_personal = CopilotState::default();
        // Its token is not read yet: the tile waits, it does not say "none".
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        assert_eq!(payload["message"]["text"], PROVIDERS_LOADING_MESSAGE);
        // The organization flag counts as a part that is on.
        let payload = ai_usage_view(&nothing_added(), COPILOT_ON, NOW);
        assert_ne!(
            payload["message"]["text"],
            crate::settings::none_added_message()
        );
    }

    /// A ticked organization half that no pass has reached (just ticked, or its
    /// figure just dropped) is waiting, not off; unticked, it is neither.
    #[test]
    fn a_ticked_org_half_not_yet_read_is_loading_not_off() {
        let mut state = nothing_added();
        state.copilot_org_mut().unconfigure();
        let line = |payload: &Value| {
            payload["lines"]
                .as_array()
                .unwrap()
                .iter()
                .find(|l| l["id"] == COPILOT_ORG_ID)
                .unwrap()
                .clone()
        };
        let ticked = ai_usage_view(&state, COPILOT_ON, NOW);
        let org = line(&ticked);
        assert_eq!(org["on"], false);
        assert_eq!(org["loading"], true);
        assert_eq!(org["undecided"], true);
        assert_eq!(ticked["loading"], true);
        assert!(copilot_row(&ticked, COPILOT_ORG_ID).is_none());

        let unticked = ai_usage_view(&state, PERSONAL_ON, NOW);
        assert_eq!(line(&unticked)["loading"], false);
        assert_eq!(line(&unticked)["undecided"], false);
        // The personal half, absent, is simply not set up.
        let personal = ticked["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == COPILOT_PERSONAL_ID)
            .unwrap();
        assert_eq!(personal["loading"], false);
    }

    /// Copilot is the stale clock's too: its freshness is dated against the
    /// metered cadence, named by `section_name`.
    #[test]
    fn a_stale_copilot_reading_dates_itself_under_its_own_id() {
        let mut state = nothing_added();
        state.copilot_personal.login = "example-user".into();
        state.copilot_personal.read.succeeded(
            copilot_usage(Some(100.0), Some(1.0)),
            NOW - 7 * 3_600,
            None,
        );
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        assert!(payload["footer"]["text"]
            .as_str()
            .unwrap()
            .starts_with("\u{26a0} Additional usage \u{b7} billed to example-user: "));
        assert!(payload["freshness"]["text"]
            .as_str()
            .unwrap()
            .contains("Additional usage \u{b7} billed to example-user"));
    }

    // ---- the Copilot plan row (the owner's own limit) ----

    use copilotusage::{Allowance, Credits, Seat, SeatError, SeatErrorKind};

    fn credits(c: f64) -> Credits {
        Credits::from_f64(c).expect("credits")
    }

    /// An invented seat: 1,234.56 of 3,900 credits, resetting in 9 days.
    fn seat(used: f64, allowance: Allowance) -> Seat {
        Seat {
            plan: Some("business".into()),
            used: credits(used),
            allowance,
            resets_at: Some(i64::try_from(NOW).unwrap() + 9 * 86_400),
            reset_unreadable: false,
        }
    }

    fn capped() -> Allowance {
        Allowance::Capped(credits(3_900.0))
    }

    fn plan_row_of(payload: &Value) -> Option<&Value> {
        payload["plans"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == COPILOT_PLAN_ID)
    }

    fn line<'a>(payload: &'a Value, id: &str) -> &'a Value {
        payload["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == id)
            .unwrap()
    }

    /// A state with Personal set up and both of its readings answering.
    fn both_readings() -> UsageState {
        let mut state = nothing_added();
        state.copilot_personal.login = "example-user".into();
        state
            .copilot_personal
            .read
            .succeeded(copilot_usage(Some(100.0), Some(1.0)), NOW, None);
        state.copilot_plan.login = "example-user".into();
        state
            .copilot_plan
            .read
            .succeeded(seat(1_234.56, capped()), NOW, None);
        state
    }

    #[test]
    fn the_copilot_plan_row_is_a_plan_with_one_spend_cap_meter() {
        let payload = ai_usage_view(&both_readings(), PERSONAL_ON, NOW);
        let row = plan_row_of(&payload).expect("a plan row");
        assert_eq!(row["label"], "Copilot \u{b7} Business");
        let metrics = row["metrics"].as_array().unwrap();
        assert_eq!(metrics.len(), 1);
        assert_eq!(metrics[0]["label"], "Budget");
        // Fractional credits are exact dollars: $12.3456, shown to the cent.
        assert_eq!(metrics[0]["value"], "$12.35 / $39.00 \u{b7} 32%");
        assert_eq!(metrics[0]["note"], "resets in 9d 0h");
        assert_eq!(metrics[0]["color"], color::hex(color::GREEN));
        // Last of the plans, after Claude and Codex.
        let state_with_all = {
            let mut s = both_readings();
            s.plan_mut(Provider::Claude).state.succeeded(
                subscription::PlanUsage::default(),
                NOW,
                None,
            );
            s
        };
        let payload = ai_usage_view(
            &state_with_all,
            PlanInputs {
                claude: true,
                ..PERSONAL_ON
            },
            NOW,
        );
        let ids: Vec<&str> = payload["plans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["claude-plan", "copilot-plan"]);
    }

    /// A reset GitHub sent and the app could not read keeps the figure and says
    /// so, rather than claiming none was sent.
    #[test]
    fn an_unreadable_seat_reset_is_said_on_the_row_through_the_section() {
        let mut state = both_readings();
        let unreadable = Seat {
            resets_at: None,
            reset_unreadable: true,
            ..seat(1_234.56, capped())
        };
        state.copilot_plan.read.succeeded(unreadable, NOW, None);
        let section = crate::plan_usage::copilot_seat_section(state.copilot_plan_mut(), NOW);
        let metric = &section["metrics"][0];
        assert_eq!(metric["value"], "$12.35 / $39.00 \u{b7} 32%");
        assert_eq!(metric["note"], "reset date unreadable");
        // None sent at all is a different note.
        let none_sent = Seat {
            resets_at: None,
            reset_unreadable: false,
            ..seat(1_234.56, capped())
        };
        state.copilot_plan.read.succeeded(none_sent, NOW, None);
        let section = crate::plan_usage::copilot_seat_section(state.copilot_plan_mut(), NOW);
        assert_eq!(section["metrics"][0]["note"], "no reset date reported");
    }

    /// Spend above a zero cap: the card's headline and meter read the amounts,
    /// red, with no share.
    #[test]
    fn a_copilot_seat_over_a_zero_cap_reads_its_amounts_in_red() {
        let mut state = both_readings();
        let zero = Seat {
            used: credits(500.0),
            ..seat(0.0, Allowance::Capped(credits(0.0)))
        };
        state.copilot_plan.read.succeeded(zero, NOW, None);
        let section = crate::plan_usage::copilot_seat_section(state.copilot_plan_mut(), NOW);
        assert_eq!(section["value"], "$5.00 / $0.00");
        assert_eq!(section["valueColor"], color::hex(color::RED));
        assert_eq!(section["metrics"][0]["value"], "$5.00 / $0.00");
        assert_eq!(section["metrics"][0]["color"], color::hex(color::RED));
    }

    /// One Copilot card whatever parts are set up: the seat's meter then the
    /// halves when both are, a header with no figure of its own when only a
    /// billing half is (nothing asked of the seat, so nothing said about it),
    /// and no card at all when no part is. Billing leaves the API spend list.
    #[test]
    fn one_copilot_card_carries_the_seat_meter_and_the_halves_that_are_set_up() {
        // Both: `Copilot · Business`, the Budget meter, then the one half.
        let payload = ai_usage_view(&both_readings(), PERSONAL_ON, NOW);
        let card = plan_row_of(&payload).expect("the card");
        assert_eq!(card["label"], "Copilot \u{b7} Business");
        assert_eq!(card["metrics"][0]["label"], "Budget");
        let halves = card["halves"].as_array().unwrap();
        assert_eq!(halves.len(), 1);
        assert_eq!(halves[0]["id"], COPILOT_PERSONAL_ID);
        assert_eq!(halves[0]["label"], "Additional usage");
        assert_eq!(halves[0]["value"], "$1.00");
        assert!(
            card.get("aliases").is_none(),
            "one id is the only mechanism"
        );
        assert!(payload["apis"].as_array().unwrap().is_empty());

        // Only the organization half: a header, no meter, no value of its own.
        let mut state = nothing_added();
        state.copilot_org.login = "example-org".into();
        state
            .copilot_org
            .read
            .succeeded(copilot_usage(Some(100.0), Some(1.0)), NOW, None);
        let payload = ai_usage_view(&state, COPILOT_ON, NOW);
        let card = plan_row_of(&payload).expect("the card");
        assert_eq!(card["label"], "Copilot");
        assert_eq!(card["value"], "");
        assert!(card["metrics"].as_array().unwrap().is_empty());
        assert_eq!(card["halves"][0]["id"], COPILOT_ORG_ID);
        assert_eq!(card["halves"][0]["owner"], "example-org");
        assert!(!line(&payload, COPILOT_PLAN_ID)["on"].as_bool().unwrap());

        // Only the seat: the meter and no halves.
        let mut state = nothing_added();
        state.copilot_plan.login = "example-user".into();
        state
            .copilot_plan
            .read
            .succeeded(seat(1_234.56, capped()), NOW, None);
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        let card = plan_row_of(&payload).expect("the card");
        assert_eq!(card["metrics"].as_array().unwrap().len(), 1);
        assert!(card["halves"].as_array().unwrap().is_empty());

        // Nothing set up: no card.
        let payload = ai_usage_view(&nothing_added(), PERSONAL_ON, NOW);
        assert!(plan_row_of(&payload).is_none());
    }

    #[test]
    fn amber_and_red_follow_the_other_plan_meters_thresholds() {
        for (used, shade) in [
            (1_000.0, color::GREEN),
            (2_800.0, color::AMBER),
            (3_900.0, color::RED),
        ] {
            let mut state = both_readings();
            state
                .copilot_plan
                .read
                .succeeded(seat(used, capped()), NOW, None);
            let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
            let row = plan_row_of(&payload).expect("row");
            assert_eq!(row["color"], color::hex(shade), "{used}");
        }
        let mut state = both_readings();
        state
            .copilot_plan
            .read
            .succeeded(seat(3_900.0, capped()), NOW, None);
        let row = ai_usage_view(&state, PERSONAL_ON, NOW);
        let row = plan_row_of(&row).expect("row");
        assert_eq!(row["metrics"][0]["value"], "$39.00 / $39.00 \u{b7} 100%");
        assert_eq!(row["value"], "100% of budget");
    }

    #[test]
    fn an_unlimited_seat_says_spent_with_no_fill_and_is_not_red() {
        let mut state = both_readings();
        state
            .copilot_plan
            .read
            .succeeded(seat(5_000.0, Allowance::Unlimited), NOW, None);
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        let row = plan_row_of(&payload).expect("row");
        let meter = &row["metrics"][0];
        assert_eq!(meter["value"], "$50.00 spent");
        assert!(meter["fraction"].is_null(), "no fill");
        assert_ne!(row["color"], color::hex(color::RED));
        assert_ne!(meter["color"], color::hex(color::RED));
    }

    #[test]
    fn a_seat_with_no_stated_reset_says_so_and_one_that_passed_is_muted() {
        let mut state = both_readings();
        let mut no_reset = seat(1_234.56, capped());
        no_reset.resets_at = None;
        state.copilot_plan.read.succeeded(no_reset, NOW, None);
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        assert_eq!(
            plan_row_of(&payload).unwrap()["metrics"][0]["note"],
            "no reset date reported"
        );
        let mut gone = seat(3_900.0, capped());
        gone.resets_at = Some(i64::try_from(NOW).unwrap() - 60);
        state.copilot_plan.read.succeeded(gone, NOW, None);
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        let meter = &plan_row_of(&payload).unwrap()["metrics"][0];
        assert_eq!(meter["note"], "reset since read");
        assert_ne!(
            meter["color"],
            color::hex(color::RED),
            "an old 100% is not red"
        );
    }

    /// The personal half says whose bill it is, so an employer seat's `$0.00`
    /// beside the seat's meter cannot read as "used nothing". Its id is
    /// unchanged, and it sits in the same card as the seat.
    #[test]
    fn the_personal_half_says_it_is_billed_to_the_account() {
        let payload = ai_usage_view(&both_readings(), PERSONAL_ON, NOW);
        let billed = copilot_row(&payload, COPILOT_PERSONAL_ID).expect("billing half");
        assert_eq!(billed["label"], "Additional usage");
        assert_eq!(billed["owner"], "billed to example-user");
        assert!(plan_row_of(&payload).is_some());
        // The half is GitHub's term, the card is `Copilot`: never the other's label.
        assert_ne!(billed["label"], plan_row_of(&payload).unwrap()["label"]);
    }

    /// Both halves say GitHub's `Additional usage`, and whose bill it is as a
    /// line of its own, with and without a login: the dollars never share a
    /// line with a name a tile's width could cut off. No login, no owner line
    /// for the organization (it names no one), and `billed to you` for the
    /// person.
    #[test]
    fn the_halves_say_additional_usage_and_whose_bill_it_is_with_or_without_a_login() {
        let mut state = nothing_added();
        state
            .copilot_org
            .read
            .succeeded(copilot_usage(Some(100.0), Some(1.0)), NOW, None);
        state
            .copilot_personal
            .read
            .succeeded(copilot_usage(Some(100.0), Some(1.0)), NOW, None);
        let payload = ai_usage_view(&state, COPILOT_ON, NOW);
        let org = copilot_row(&payload, COPILOT_ORG_ID).unwrap();
        assert_eq!(org["label"], "Additional usage");
        assert!(org["owner"].is_null(), "no login known, none invented");
        let personal = copilot_row(&payload, COPILOT_PERSONAL_ID).unwrap();
        assert_eq!(personal["label"], "Additional usage");
        assert_eq!(personal["owner"], "billed to you");
        state.copilot_org.login = "example-org".into();
        state.copilot_personal.login = "example-user".into();
        let payload = ai_usage_view(&state, COPILOT_ON, NOW);
        let org = copilot_row(&payload, COPILOT_ORG_ID).unwrap();
        assert_eq!(org["label"], "Additional usage");
        assert_eq!(org["owner"], "example-org");
        let personal = copilot_row(&payload, COPILOT_PERSONAL_ID).unwrap();
        assert_eq!(personal["label"], "Additional usage");
        assert_eq!(personal["owner"], "billed to example-user");
    }

    /// An unnamed product reads `Product not named`, an unmeasured one `—`, and
    /// a report with no products paints none (and still a measured zero).
    #[test]
    fn product_lines_say_when_a_product_is_unnamed_or_unmeasured() {
        let mut state = nothing_added();
        let mut usage = copilot_usage(Some(100.0), Some(1.0));
        usage.credits.products = vec![
            ::copilotusage::ProductUse {
                product: Some("Code Quality".into()),
                quantity: None,
                models: vec![],
            },
            ::copilotusage::ProductUse {
                product: None,
                quantity: Some(40.0),
                models: vec![],
            },
        ];
        state.copilot_personal.read.succeeded(usage, NOW, None);
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        let row = copilot_row(&payload, COPILOT_PERSONAL_ID).unwrap();
        assert_eq!(row["products"][0]["name"], "Code Quality");
        assert_eq!(row["products"][0]["value"], "\u{2014}");
        assert_eq!(row["products"][1]["name"], "Product not named");
        assert_eq!(row["products"][1]["value"], "40");
        assert!(row["products"][1]["models"].as_array().unwrap().is_empty());

        // An empty report as the reader folds it, not a hand-built zero: its
        // sums must be positive zeros, or the row reads `$-0.00`.
        let empty = CopilotUsage {
            credits: ::copilotusage::summarize(&[]),
            premium: None,
        };
        state.copilot_personal.read.succeeded(empty, NOW, None);
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        let row = copilot_row(&payload, COPILOT_PERSONAL_ID).unwrap();
        assert!(row["products"].as_array().unwrap().is_empty());
        assert_eq!(row["value"], "$0.00");
        assert_eq!(row["note"], "0 credits used \u{b7} 0 included");
    }

    /// Each endpoint's failure is its own: the seat's `⚠` line is under
    /// `copilot-plan`, the billing half keeps its figure and says nothing, and
    /// the reverse holds.
    #[test]
    fn one_copilot_reading_failing_never_blanks_or_ages_the_other() {
        let mut state = both_readings();
        state.copilot_plan.record(
            Err(SeatError::new(SeatErrorKind::Request(
                ::copilotusage::ErrorKind::Unreachable,
            ))),
            NOW,
        );
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        assert!(line(&payload, COPILOT_PLAN_ID)["warning"]["text"]
            .as_str()
            .unwrap()
            .starts_with("\u{26a0} Copilot \u{b7} Business: "));
        assert!(line(&payload, COPILOT_PERSONAL_ID)["warning"].is_null());
        let billed = copilot_row(&payload, COPILOT_PERSONAL_ID).expect("billing half");
        assert_eq!(billed["value"], "$1.00", "the billing figure is intact");
        // The plan row keeps its last good figure beside the reason: GitHub
        // could not be reached, which says nothing about the figure.
        assert_eq!(
            plan_row_of(&payload).unwrap()["metrics"][0]["value"],
            "$12.35 / $39.00 \u{b7} 32%"
        );

        // The reverse: the billing read fails, the plan row is untouched.
        let mut state = both_readings();
        state
            .copilot_personal
            .read
            .failed("GitHub is failing on its side".into());
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        assert!(line(&payload, COPILOT_PERSONAL_ID)["warning"]["text"]
            .as_str()
            .unwrap()
            .starts_with("\u{26a0} Additional usage \u{b7} billed to example-user: "));
        assert!(line(&payload, COPILOT_PLAN_ID)["warning"].is_null());
        assert!(plan_row_of(&payload).unwrap()["metrics"][0]["value"]
            .as_str()
            .unwrap()
            .starts_with("$12.35"));
    }

    /// Its clock is its own: an old plan reading dates `copilot-plan`, and a
    /// fresh billing reading does not.
    #[test]
    fn the_copilot_plan_row_has_its_own_clock() {
        let mut state = both_readings();
        state
            .copilot_plan
            .read
            .succeeded(seat(1_234.56, capped()), NOW - 7 * 3_600, None);
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        assert!(line(&payload, COPILOT_PLAN_ID)["clock"]["text"]
            .as_str()
            .unwrap()
            .contains("Copilot"));
        assert!(line(&payload, COPILOT_PERSONAL_ID)["warning"].is_null());
        assert!(!line(&payload, COPILOT_PERSONAL_ID)["clock"]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("Copilot"));
    }

    /// A failure that says the response no longer means what it did takes the
    /// figure with it: the row reads `—` and says why, never a stale or wrong
    /// figure and never `$0.00`.
    #[test]
    fn a_figure_that_cannot_be_trusted_goes_and_the_row_reads_a_dash() {
        for kind in [
            SeatErrorKind::NotCreditBilled,
            SeatErrorKind::MissingFigure,
            SeatErrorKind::InvalidFigure,
            SeatErrorKind::WrongAccount,
            SeatErrorKind::Request(::copilotusage::ErrorKind::Undecodable),
        ] {
            let mut state = both_readings();
            state.copilot_plan.record(Err(SeatError::new(kind)), NOW);
            let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
            let row = plan_row_of(&payload).expect("the row stays, as a dash");
            assert_eq!(row["value"], "\u{2014}", "{kind:?}");
            assert_eq!(row["label"], "Copilot", "{kind:?}");
            assert!(row["metrics"].as_array().unwrap().is_empty(), "{kind:?}");
            assert!(
                !row.to_string().contains("$0"),
                "{kind:?} must never be a zero"
            );
            let warning = line(&payload, COPILOT_PLAN_ID)["warning"]["text"]
                .as_str()
                .unwrap();
            assert!(warning.starts_with("\u{26a0} Copilot: "), "{kind:?}");
            assert!(
                warning.contains("GitHub") || warning.contains("Copilot plan"),
                "{kind:?}: the vocabulary's vendor"
            );
        }
        // A login mismatch says whose token it is.
        let mut state = both_readings();
        state
            .copilot_plan
            .record(Err(SeatError::new(SeatErrorKind::WrongAccount)), NOW);
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        assert!(line(&payload, COPILOT_PLAN_ID)["warning"]["text"]
            .as_str()
            .unwrap()
            .contains("different account"));
        // The billing half's figure is not another endpoint's to remove.
        assert_eq!(
            copilot_row(&payload, COPILOT_PERSONAL_ID).unwrap()["value"],
            "$1.00"
        );
    }

    /// A username change drops the plan row's figures, as it does the billing
    /// row's: they were another account's.
    #[test]
    fn a_username_change_drops_the_plan_figures() {
        let mut state = both_readings();
        state.copilot_plan.note_login("example-user");
        assert!(
            state.copilot_plan.read.summary.is_some(),
            "same login keeps"
        );
        state.copilot_plan.note_login("someone-else");
        assert!(state.copilot_plan.read.summary.is_none());
        assert_eq!(state.copilot_plan.login, "someone-else");
    }

    /// Removing Personal's token takes both readings, on the same frame.
    #[test]
    fn removing_personal_hides_the_plan_row_with_the_billing_row() {
        let mut state = both_readings();
        state.copilot_personal_unconfigure();
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        assert!(plan_row_of(&payload).is_none());
        assert!(copilot_row(&payload, COPILOT_PERSONAL_ID).is_none());
        assert_eq!(line(&payload, COPILOT_PLAN_ID)["on"], false);
        assert!(state.copilot_plan.login.is_empty());
    }

    /// A key the store would not hand over is a warning named by `section_name`,
    /// not an absent key and not the setup sentence.
    #[test]
    fn an_unreadable_token_warns_under_the_plan_row_too() {
        let mut state = nothing_added();
        state.copilot_personal.note_enabled();
        state.copilot_plan.read.configured = Configured::Unknown;
        state
            .copilot_personal
            .read
            .unreadable("keychain locked".into());
        state.copilot_plan.read.unreadable("keychain locked".into());
        let payload = ai_usage_view(&state, PERSONAL_ON, NOW);
        assert!(plan_row_of(&payload).is_none());
        assert!(line(&payload, COPILOT_PLAN_ID)["warning"]["text"]
            .as_str()
            .unwrap()
            .contains("Copilot: keychain locked"));
        assert_eq!(line(&payload, COPILOT_PLAN_ID)["unreadable"], true);
        assert!(payload["message"].is_null());
    }

    /// Every internal id a header line used to be named by (#846).
    const INTERNAL_IDS: [&str; 11] = [
        "claude-plan",
        "codex-plan",
        "copilot-plan",
        "anthropic-api",
        "openai-api",
        "copilot-org",
        "copilot-personal",
        "claude-today",
        "neon:",
        "sentry:",
        "vercel:",
    ];

    /// The failing and stale fixture for the AI Usage panel: every plan, key
    /// and Copilot part failed, and the rollups stale.
    fn every_ai_line_firing() -> Value {
        let mut state = fixture_state(Fixture::Measured, NOW - 3_600, NOW - 7 * 3_600);
        state
            .plan_mut(Provider::Claude)
            .state
            .failed("Claude failed".into());
        state
            .plan_mut(Provider::Codex)
            .state
            .failed("Codex failed".into());
        state.anthropic_api_mut().failed("Anthropic failed".into());
        state.openai_api_mut().failed("OpenAI failed".into());
        state.copilot_org_mut().read.failed("Org failed".into());
        state
            .copilot_personal_mut()
            .read
            .failed("Billing failed".into());
        state.copilot_plan_mut().read.failed("Seat failed".into());
        ai_on(&state)
    }

    #[test]
    fn no_ai_usage_warning_or_clock_carries_an_internal_id_and_each_begins_with_its_name() {
        let payload = every_ai_line_firing();
        let mut seen = 0;
        for l in payload["lines"].as_array().unwrap() {
            let id = l["id"].as_str().unwrap();
            let name = fixture_name(id);
            for (key, lead) in [
                ("warning", format!("\u{26a0} {name}: ")),
                ("clock", format!("{name}: ")),
            ] {
                let Some(text) = l[key]["text"].as_str() else {
                    continue;
                };
                seen += 1;
                assert!(text.starts_with(&lead), "{id} {key} begins with its name");
                for internal in INTERNAL_IDS {
                    assert!(!text.contains(internal), "{id} {key} names an internal id");
                }
            }
        }
        assert!(seen >= 8, "the fixture fires warnings and clocks: {seen}");
        for key in ["footer", "freshness"] {
            let text = payload[key]["text"].as_str().unwrap();
            for internal in INTERNAL_IDS {
                assert!(!text.contains(internal), "the merged {key} names an id");
            }
        }
    }

    #[test]
    fn no_usage_warning_or_clock_carries_an_internal_id_and_each_begins_with_its_name() {
        let state = fixture_state(Fixture::Measured, NOW, NOW - 7 * 3_600);
        let payload = view(&state, QUOTA, RATES, CADENCE, NOW);
        let footer = payload["footer"]["text"].as_str().expect("stale warnings");
        let clock = payload["freshness"]["text"].as_str().expect("stale clocks");
        assert!(footer.starts_with("\u{26a0} Neon: "), "{footer}");
        assert!(footer.contains("\u{26a0} Sentry: "), "{footer}");
        assert!(clock.starts_with("Neon: "), "{clock}");
        assert!(clock.contains("Sentry: "), "{clock}");
        for text in [footer, clock] {
            for internal in INTERNAL_IDS {
                assert!(!text.contains(internal), "{text}");
            }
        }
    }

    #[test]
    fn the_copilot_halves_are_named_apart_and_every_section_name_is_text_on_its_card() {
        let payload = every_ai_line_firing();
        let org = fixture_name(COPILOT_ORG_ID);
        let personal = fixture_name(COPILOT_PERSONAL_ID);
        assert_ne!(org, personal, "the two halves never read the same");
        // A half's name is its label and its owner line, as the card paints them.
        for (id, name) in [(COPILOT_ORG_ID, &org), (COPILOT_PERSONAL_ID, &personal)] {
            let half = copilot_row(&payload, id).expect("half");
            let painted = format!(
                "{} \u{b7} {}",
                half["label"].as_str().unwrap(),
                half["owner"].as_str().unwrap()
            );
            assert_eq!(&painted, name, "{id}");
        }
        // The API spend rows are named by their label without the suffix.
        for (id, label) in [
            (ANTHROPIC_API_ID, ANTHROPIC_API_LABEL),
            (OPENAI_API_ID, OPENAI_API_LABEL),
        ] {
            let shown = api(&payload, id)["label"].as_str().unwrap().to_owned();
            assert_eq!(shown, label);
            assert!(shown.starts_with(&fixture_name(id)), "{id}");
        }
        // The plan blocks are named by the title their card shows.
        for id in ["claude-plan", "codex-plan", COPILOT_PLAN_ID] {
            let card = payload["plans"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["id"] == id)
                .expect("plan card");
            assert_eq!(card["label"], json!(fixture_name(id)), "{id}");
        }
        // Neon, Sentry and Vercel: the vendor leads each section's first row label,
        // in capitals (`NEON COMPUTE (MTD)`), so the name is on the card too.
        let usage = view(
            &fixture_state(Fixture::Showcase, NOW, NOW),
            QUOTA,
            RATES,
            CADENCE,
            NOW,
        );
        for id in [NEON_ID, SENTRY_ID, VERCEL_ID] {
            let first = section(&usage, id).expect("section")["rows"][0]["label"]
                .as_str()
                .unwrap()
                .to_uppercase();
            let name = section_name(id, NameOf::default()).to_uppercase();
            assert!(first.starts_with(&name), "{id}");
        }
    }

    /// `claude-today` is named `Claude Code`: the label of the tile's row for it
    /// (`dashboard`'s `claude-today` row) and the prefix of `trailing`, both built
    /// from `CLAUDE_CODE_LABEL`. The Full view's `THIS MACHINE` heading is not its name.
    #[test]
    fn the_rollups_name_is_the_label_the_tile_and_trailing_show_with_data() {
        let state = fixture_state(Fixture::Measured, NOW - 3_600, NOW);
        let payload = ai_on(&state);
        let name = fixture_name("claude-today");
        assert!(payload["trailing"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{name} \u{b7} ")));
        assert_ne!(payload["machineHeading"], json!(name));
        let warning = line(&payload, "claude-today")["warning"]["text"]
            .as_str()
            .unwrap();
        assert!(
            warning.starts_with("\u{26a0} Claude Code: stale"),
            "{warning}"
        );
    }
}
