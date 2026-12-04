//! The **Repos** and **GitHub Runners** panels: one fixed row per tracked repo
//! with its glanceable counts, and the org's self-hosted runners with the
//! roster memory that makes an absent one visible.
//!
//! Port of `GHWorkflowsPanel` and
//! `GHRunnersPanel`. The data layer beneath them is `crates/github`; this
//! module is the view side, and it holds to the same rule as
//! [`crate::containers`] and `crates/viewmodel`: **every string, colour, width
//! and count the frontend paints is made here.** A threshold or a status word
//! typed into JavaScript is one that can drift from the original panel with no
//! test noticing.
//!
//! Two rules run through the whole module, both inherited from `crates/github`:
//!
//! **Unknown is not zero.** Every count cell is an `Option`. `None` renders the
//! muted em dash — a failed fetch, a PAT missing a scope, a repo that is not
//! checked out here. `Some(0)` renders a dimmed `0`, which is a positive claim
//! that there are none. Collapsing the two is the exact bug the em dash exists
//! to prevent (the `/issues` cursor-pagination undercount).
//!
//! **Clocks advance only on success.** The runner roster is folded forward only
//! by a successful fetch, and the panel keeps its last-good rows through a
//! failing one, with the footer carrying the failure. An outage must not age a
//! healthy runner into a red "missing 40m": the runner never went anywhere, our
//! view of it did.

pub mod git;
pub mod notify;

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use github::roster::{self, RunnerRosterEntry};
use github::runners::{GhRunner, RunnerState, RunnerSummary};
use github::workflows::RunRef;
use github::{GhRunnerAbsence, GhRunnerDisplayRow, PresenceState, RepoWorkflowHealth};
use serde_json::{json, Value};
use store::RunnerRosterRecord;
use uuid::Uuid;

use crate::panel::Configured;
use viewmodel::cockpit::PanelKind;
use viewmodel::color;

use git::LocalRepoCounts;

/// The discovery walk's result, cached per account for the repos screen's
/// search (`App::discovered`); re-exported for the same reason.
pub use github::AccessibleRepos;
/// Re-exported so `main.rs` — where the module name `github` shadows the crate
/// name — reaches the client through this module rather than through a
/// `::github::` escape hatch that reads like a typo.
pub use github::GitHubClient;
#[cfg(test)]
pub use github::RepoRef;

/// A pass read the settings and found no GitHub organization.
///
/// The Runners panel lists `GET /orgs/{org}/actions/runners`, so without an
/// org there is nothing it could ask for — and no org it could guess. This
/// used to be a hardcoded constant, which meant every install queried one
/// particular organization and every other operator got a panel that was
/// broken by construction.
pub const NO_ORGS_SELECTED_MESSAGE: &str =
    "no organizations selected — choose them in Settings → Sources → GitHub";

/// Absence grace before a de-registered runner escalates from amber
/// "recycling" to red "missing" — `crates/github`'s shipped 5 minutes, which
/// is a little longer than the mac slots' 1–4 minute recycle window.
pub const RUNNER_GRACE_SECS: i64 = github::presence::DEFAULT_GRACE_SECS;

/// The wall clock, as the GitHub layer's `DateTime<Utc>`.
///
/// Built from [`crate::panel::now_unix`] rather than `Utc::now()` so the whole
/// shell reads one clock — and so `chrono` here needs no `clock` feature, which
/// would drag a timezone database into a build that only ever wants UTC.
#[must_use]
pub fn now_utc() -> DateTime<Utc> {
    let secs = i64::try_from(crate::panel::now_unix()).unwrap_or(0);
    DateTime::from_timestamp(secs, 0)
        .unwrap_or_else(|| DateTime::from_timestamp(0, 0).expect("the epoch is representable"))
}

/// Both panels' zero-credential state. One string, because it names one action
/// and the user should not have to notice that two panels worded it differently.
pub const UNAUTHENTICATED_MESSAGE: &str = "connect a GitHub token in Settings";

/// Repos, authenticated, before the first fetch has landed.
pub const REPOS_LOADING_MESSAGE: &str = "loading…";

/// A pass finished and the portfolio is empty.
///
/// Distinct from [`UNAUTHENTICATED_MESSAGE`], and the distinction is the whole
/// point: the credential is fine, there is simply nothing tracked yet. Telling
/// an operator to connect a token they already connected sends them to the
/// wrong screen — the same mistake, one state over, that
/// `the_repos_panel_says_loading_before_it_has_looked_for_a_token` records.
pub const NO_REPOS_MESSAGE: &str = "no repos tracked — add one in Settings → Sources → GitHub";

/// Runners, same moment. the original words this one differently and the difference is
/// kept: the Repos panel says what it is doing, the Runners panel says what it
/// is fetching.
pub const RUNNERS_LOADING_MESSAGE: &str = "loading runners…";

/// What a failed org-runners fetch says. Names the *likely* cause rather than
/// the transport error, because a PAT missing the org self-hosted-runners scope
/// is overwhelmingly what this is, and "403" sends the operator nowhere useful.
pub const RUNNERS_ERROR_MESSAGE: &str =
    "couldn't read runners — token needs org self-hosted runners (read)";

/// The footer sentence for a failed org-runners fetch. The scope hint
/// ([`RUNNERS_ERROR_MESSAGE`]) is for the errors it describes; a walk refused
/// for being too large says so instead, since the token is fine and sending
/// the operator to re-check it would be wrong.
pub fn runners_error_message(error: &github::GitHubError) -> String {
    match error {
        github::GitHubError::TooManyToCount(_) => {
            format!("couldn't read runners — {}", error.user_message())
        }
        _ => RUNNERS_ERROR_MESSAGE.to_owned(),
    }
}

/// `PanelStatusFooter(..., staleAfter: 150)` on the Runners panel — 2.5× the
/// default 60s GitHub cadence, so one missed poll is not yet a warning. This is
/// the window at the default; the live one follows the operator's
/// [`PanelInterval::GitHub`] through [`GitHubState::stale_after_secs`].
pub const RUNNERS_STALE_AFTER_SECS: u64 = 150;

// Fixed column widths. Each is the wider of the two things it must hold — its
// 9pt header label and its 11pt value — plus a little margin, and nothing
// more: the original panel's originals were half again this size, which spread
// the numbers so far apart that a row read as scattered digits rather than one
// record, and cost Repos the second column it now fits in. READY joining the
// row was paid for the same way — PRS, LOCAL and JOBS gave up the few points
// they held past their widest text — so the panel still pairs at 1890pt.
//
// They sum to 252pt, the figure `PanelKind::GhWorkflows.min_width` is built
// on — widen one and that breakpoint has to move with it. DEP joined at 20pt
// and moved it from 458 to 478.
const ISSUES_W: f64 = 36.0; // "ISSUES" 32.4
const READY_W: f64 = 28.0; // "READY" 27.0
const PRS_W: f64 = 20.0; // 3-digit value 19.8
const DEP_W: f64 = 20.0; // "DEP" 16.2, 3-digit value 19.8
const LOCAL_W: f64 = 28.0; // "LOCAL" 27.0
const REMOTE_W: f64 = 36.0; // "REMOTE" 32.4
const WT_W: f64 = 20.0; // 3-digit value 19.8
const JOBS_W: f64 = 22.0; // "JOBS" 21.6
const LONGEST_W: f64 = 42.0; // "LONGEST" 37.8

/// The cockpit's monospace advance at the repo rows' 11pt, in points — the
/// same 0.6em rule [`REPO_MONO_CHAR_W`] rests on, one size up.
#[cfg(test)]
const MONO_11_CHAR_W: f64 = 6.6;

/// The longest repo short-name the column holds without ellipsis, in
/// characters. `flywheel` is 11 today; 14 leaves headroom without leaving a
/// visible void between the name and the numbers, and anything longer
/// ellipsizes rather than pushing a column (`.gh-repo-name` sets
/// `text-overflow`).
#[cfg(test)]
const REPO_NAME_CHARS: usize = 14;

/// **Fixed, not a minimum**, for the reason every other column here is
/// (#206): a name column that grows to its own text drags all nine numeric
/// columns right on exactly the row whose name is longest.
///
/// It is also what stops the numeric block being flung to the panel's far
/// edge. Before this, `REPO` took every point the fixed columns left over, so
/// on a wide panel a row read as two clusters with a void between them; now
/// the row is one unit and the slack goes to the panel's trailing edge —
/// which is where a second column lands when one fits.
const REPO_NAME_W: f64 = 96.0;

/// The column headers, named so the dashboard's summary rows can pick cells
/// by header rather than by an index that moves when a column joins — the
/// table stays the one place a column's position is decided.
pub const COL_ISSUES: &str = "ISSUES";
pub const COL_READY: &str = "READY";
pub const COL_PRS: &str = "PRS";
/// Dependabot's share of PRS, beside it.
pub const COL_DEP: &str = "DEP";
pub const COL_JOBS: &str = "JOBS";
pub const COL_LONGEST: &str = "LONGEST";

/// The header row. `REPO` is the only left-aligned column.
const COLUMNS: [(&str, Option<f64>); 10] = [
    ("REPO", Some(REPO_NAME_W)),
    (COL_ISSUES, Some(ISSUES_W)),
    (COL_READY, Some(READY_W)),
    (COL_PRS, Some(PRS_W)),
    (COL_DEP, Some(DEP_W)),
    ("REMOTE", Some(REMOTE_W)),
    ("LOCAL", Some(LOCAL_W)),
    ("WT", Some(WT_W)),
    (COL_JOBS, Some(JOBS_W)),
    (COL_LONGEST, Some(LONGEST_W)),
];

/// One identity's contribution to the Repos panel: the rows it fetched, or the
/// reason it fetched none.
///
/// The credential is one per **account**, not one per vendor (#283), so a pass
/// is N fetches with N tokens and this is what one of them produced. Merging
/// them is [`merged_health`]; the failures are the panel's footer.
///
/// Three variants because a pass has three ways to end up with no rows for a
/// repo, and they are not the same sentence: an account that answered, an
/// account that could not, and a repo no account claims at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountResult {
    /// One account's repos, fetched with **that account's** token.
    Ok {
        /// The account that fetched these. `None` is the v1 credential —
        /// a store with no [`store::VendorAccount`] at all still has the one
        /// [`store::SecretKey::GitHubAccessToken`] the v1 schema named, and
        /// every repo naming no account provably belongs to it (the proof
        /// `store::migrate_v1_to_v2` relies on). It needs no id: it cannot
        /// fail *as an account* — a missing v1 credential is the panel's own
        /// "connect a GitHub token in Settings", not one account's footer —
        /// so nothing ever consults its clock.
        account: Option<Uuid>,
        /// The operator's own name for the account, for the footer.
        label: String,
        health: Vec<RepoWorkflowHealth>,
    },
    /// One account contributed nothing this pass, and why.
    ///
    /// `slugs` is what it *would* have fetched, and they are not dropped:
    /// [`merged_health`] gives each one an unreachable row. A tracked repo
    /// silently vanishing because its account's token expired is the failure
    /// this variant exists to remove.
    Failed {
        account: Option<Uuid>,
        label: String,
        reason: String,
        slugs: Vec<String>,
    },
    /// Repos naming no account, or an account that no longer exists.
    ///
    /// Never quietly reassigned to whichever account remains: an invented
    /// owner is the fabrication rule applied to configuration, and it would
    /// fetch a private repo with a token its operator never pointed at it.
    Unattributed { slugs: Vec<String> },
}

/// Every row a pass's results contribute, in the order the accounts were
/// polled. The panel sorts them; this only decides what exists.
///
/// A `Failed` or `Unattributed` account contributes its repos as
/// **unreachable** rows rather than as nothing at all. The panel already has a
/// rendering for "we could not read this repo" — a muted dot and nine em
/// dashes — and it is the honest one here: dropping the rows would take a
/// tracked repo off the board with only a footer line to say so, and a row
/// that is *present and blank* is much harder to miss than a row that is gone.
#[must_use]
pub fn merged_health(results: &[AccountResult]) -> Vec<RepoWorkflowHealth> {
    results
        .iter()
        .flat_map(|result| match result {
            AccountResult::Ok { health, .. } => health.clone(),
            // Each unreadable row says why: the account's own reason, never a
            // blank. The reason is already a classified message.
            AccountResult::Failed { slugs, reason, .. } => slugs
                .iter()
                .map(|slug| RepoWorkflowHealth::unreachable_because(slug.as_str(), reason.as_str()))
                .collect(),
            AccountResult::Unattributed { slugs } => slugs
                .iter()
                .map(|slug| {
                    RepoWorkflowHealth::unreachable_because(slug.as_str(), UNATTRIBUTED_REASON)
                })
                .collect(),
        })
        .collect()
}

/// Why a repo no account owns is unreadable. The `fault` vocabulary has no
/// word for a missing owner (it names transport failures), so this crate keeps
/// its own sentence rather than borrowing a neighbour's.
const UNATTRIBUTED_REASON: &str = "no GitHub account is set for this repository";

/// One account's failure as the footer renders it: the operator's label, the
/// reason, and **that account's own** last success.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AccountFailure {
    label: String,
    reason: String,
    /// When this account last fetched something, or `None` if it never has.
    /// Resolved from [`GitHubState::account_success`] at the moment the failure
    /// is recorded — the pass's clock would be a different, false claim.
    last_ok: Option<u64>,
}

/// The phrase the footer uses for repos no account claims, named so the test
/// that guards it cannot drift from the string the panel paints.
const NO_ACCOUNT_FOOTER: &str = "no account";

/// The `stale_after` the per-account footer segments pass, and never read:
/// every one of them carries an error, and
/// [`crate::panel::status_footer`]'s error arm outranks staleness. There is
/// deliberately no per-account *staleness* line — the Repos panel has never had
/// one, and one appearing only for multi-account stores would be a second
/// staleness vocabulary beside the Runners panel's.
const ACCOUNT_FOOTER_STALE_AFTER: u64 = 0;

/// Everything both panels render from, and the memory that survives one bad
/// poll.
///
/// One struct for two panels because they share a credential and a cadence: the
/// token that authenticates one authenticates the other, and a single poll pass
/// fills both. Splitting them would mean two copies of "are we authenticated",
/// free to disagree.
/// One org's runners memory — rows and clocks from its own fetches, an error
/// from its own failures. One org's 403 never blanks another's rows, and a
/// failed org's absence clocks freeze while its neighbours' advance.
#[derive(Debug, Clone, Default, PartialEq)]
struct OrgRunners {
    /// The label of the account that polls this org, for the footer.
    account_label: String,
    /// From the last **successful** fetch. Retained through a failing one so
    /// the panel keeps showing real (if not current) rows.
    summary: Option<RunnerSummary>,
    runners: Vec<GhRunner>,
    absent: Vec<GhRunnerAbsence>,
    error: Option<String>,
    /// When this org last fetched successfully — its footer clock. Only
    /// advanced by a success, so a failing GitHub ages the footer instead of
    /// freezing it at a reassuring "just now".
    last_updated: Option<u64>,
}

#[derive(Debug, Default)]
pub struct GitHubState {
    /// Whether a non-empty token was loaded on the last pass. Not "whether
    /// GitHub accepted it" — a rejected token is a per-fetch failure, and the
    /// Repos panel reports that as an unreadable repo rather than as a missing
    /// credential.
    ///
    /// Three states rather than a `bool`: this used to default to `false` and
    /// only become `true` once a fetch *completed*, so for the whole of the
    /// first pass — the credential read plus every request after it — both
    /// panels claimed there was no token. See [`Configured`].
    token: Configured,
    /// Whether any organization is selected anywhere, decided by each pass's
    /// plan exactly as the token is. Only the Runners panel consults it: repos
    /// are tracked by full `owner/name` slug and need no org at all.
    orgs: Configured,
    /// Per-repo health from the last completed pass, one entry per **enabled**
    /// tracked repo (unreachable ones included). `None` until the first pass
    /// finishes, which is what "loading…" means.
    health: Option<Vec<RepoWorkflowHealth>>,
    /// Which accounts contributed nothing to the last pass, and why. One entry
    /// per failing account, because one account failing is *that account's*
    /// failure — the others' rows are still on screen and still current.
    account_failures: Vec<AccountFailure>,
    /// Tracked repos the last pass could not attribute to any account, by slug.
    unattributed: Vec<String>,
    /// When each account last **fetched something**, keyed by account id
    /// (`None` being the v1 credential — see [`AccountResult::Ok`]).
    ///
    /// The footer's `last ok {age}` clock, and it is per account on purpose:
    /// with N accounts a single pass-wide clock would tell an account that has
    /// been failing for a day that it last succeeded thirty seconds ago,
    /// because a *different* account did. Only a fetch that returned rows
    /// advances an entry.
    ///
    /// Not cleared by [`Self::apply_unauthenticated`], for the same reason the
    /// runner roster is not: it is memory of something that really happened,
    /// and it is still true after a token is removed and put back.
    account_success: BTreeMap<Option<Uuid>, u64>,
    /// Local branch/worktree counts, keyed by [`git::normalize`]d repo name.
    local: BTreeMap<String, LocalRepoCounts>,
    /// Each selected org's runners memory, keyed by org name — the per-org
    /// unit the clock-freeze contract applies to, now that every selected org
    /// is fetched with its owning account's token. `BTreeMap` so iteration
    /// (and therefore rendering) is stable by org name. Entries are created at
    /// selection time and pruned on deselection
    /// ([`Self::apply_runner_selection`]); a deselected org loses its rows on
    /// the next pass exactly as a repo removed in Settings does.
    org_runners: BTreeMap<String, OrgRunners>,
    /// Set when the credential store would not answer, cleared by every read
    /// that does. A third state on purpose: `!authenticated` asserts there is
    /// no token and `runners_error` blames GitHub, and this is neither — we do
    /// not know whether a token is configured, so both panels must say exactly
    /// that instead of picking one of the two claims they cannot support.
    credential_error: Option<String>,
    /// GitHub's own published availability, from the unauthenticated
    /// statuspage. `None` until the first read lands, or after one fails —
    /// [`github::status::conjunction`] turns that into an explicit *unknown*
    /// verdict rather than a green one, because a status page we could not
    /// reach says nothing about whether Actions is up.
    ///
    /// Deliberately **not** cleared by a failing read: a page that answered a
    /// minute ago is better evidence than nothing, and the panel keeps showing
    /// it. `status_error` records why the refresh did not happen.
    service_status: Option<servicestatus::ServiceStatus>,
    status_error: Option<String>,
    /// The GitHub cadence the last pass ran on, which the staleness window
    /// follows. `None` before the first pass: the default's window.
    cadence_secs: Option<u64>,
}

impl GitHubState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Told by the loop at the top of each pass, so a cadence edit moves the
    /// window with the very pass that runs on it.
    pub fn set_cadence_secs(&mut self, cadence_secs: u64) {
        self.cadence_secs = Some(cadence_secs);
    }

    /// How old a runner reading may be before the panel says so.
    pub(crate) fn stale_after_secs(&self) -> u64 {
        self.cadence_secs.map_or(
            RUNNERS_STALE_AFTER_SECS,
            crate::panel::stale_after_for_cadence,
        )
    }

    /// No token configured. Both panels drop back to the connect-a-token line.
    ///
    /// Everything fetched is cleared, matching `GHRunnersService.refresh()`:
    /// with no credential there is nothing to keep current, and a stale runner
    /// list left on screen would claim knowledge the app no longer has. The
    /// *roster* is untouched — it lives in the store, so expectations resume
    /// intact when a token comes back rather than re-learning from scratch.
    pub fn apply_unauthenticated(&mut self) {
        self.token = Configured::Absent;
        self.health = None;
        // The whole map, not just the rows: a token removal that left ghost
        // org entries behind would repopulate the panel the moment the org
        // selection re-created them.
        self.org_runners.clear();
        self.credential_error = None;
        // The per-account report goes with the rows it explains. What each
        // account last *succeeded* at does not: see `account_success`.
        self.account_failures.clear();
        self.unattributed.clear();
    }

    /// The credential store refused to answer, so we do not know whether a
    /// token is configured.
    ///
    /// Deliberately **not** [`apply_unauthenticated`](Self::apply_unauthenticated):
    /// that one paints "connect a GitHub token in Settings" — a statement about
    /// how the app is configured — and clears every fetched row on the way.
    /// Making that statement because a keychain was locked wipes two panels and
    /// sends the operator to paste a token they already pasted. Nothing fetched
    /// is touched here; only the reason is recorded, and both views lead with
    /// it.
    pub fn apply_credential_unreadable(&mut self, message: impl Into<String>) {
        self.credential_error = Some(message.into());
    }

    /// Records one completed Repos pass from a single identity — the fixtures'
    /// and the tests' form of [`Self::apply_repo_accounts`].
    ///
    /// Wholesale, never merged: the row set is the enabled-repo list, so a repo
    /// removed in Settings must lose its row on the next pass rather than
    /// linger as a stale one.
    ///
    /// Records no per-account clock, because it names no account.
    pub fn apply_repos(&mut self, health: Vec<RepoWorkflowHealth>) {
        self.token = Configured::Present;
        self.credential_error = None;
        self.health = Some(health);
        self.account_failures.clear();
        self.unattributed.clear();
    }

    /// Records one completed Repos pass, one entry per identity it polled.
    ///
    /// Merging is [`merged_health`]'s, so what the panel shows and what the
    /// approval watch diffs cannot disagree about which rows a pass produced.
    ///
    /// **The panel-level credential state is the pass's to set, not this
    /// function's.** A pass where every account is blocked has read no
    /// credential, and claiming [`Configured::Present`] on its behalf would be
    /// the defaulted state this repo treats as a fabrication — the caller has
    /// already said which of the four things it observed
    /// (`apply_token_present` / `apply_unauthenticated` /
    /// `apply_credential_unreadable` / nothing at all). An `Ok` result is the
    /// one thing this *can* prove, since fetching took a token to do.
    pub fn apply_repo_accounts(&mut self, results: &[AccountResult], now: u64) {
        let mut failures = Vec::new();
        let mut unattributed = Vec::new();
        for result in results {
            match result {
                AccountResult::Ok {
                    account, health, ..
                } => {
                    self.token = Configured::Present;
                    self.credential_error = None;
                    // Only a fetch that returned rows advances the clock the
                    // footer renders as `last ok`. An account with nothing to
                    // fetch performed no fetch, and a "last ok" for it would be
                    // a reassurance about a reading that never existed — the
                    // same error `status_footer`'s last-success rule exists to
                    // prevent, one cardinality up.
                    if !health.is_empty() {
                        self.account_success.insert(*account, now);
                    }
                }
                AccountResult::Failed {
                    account,
                    label,
                    reason,
                    ..
                } => failures.push(AccountFailure {
                    label: label.clone(),
                    reason: reason.clone(),
                    last_ok: self.account_success.get(account).copied(),
                }),
                AccountResult::Unattributed { slugs } => {
                    unattributed.extend(slugs.iter().cloned());
                }
            }
        }
        self.health = Some(merged_health(results));
        self.account_failures = failures;
        self.unattributed = unattributed;
    }

    /// Whether the last pass has anything to say about individual accounts.
    ///
    /// What holds the panel-wide "connect a GitHub token in Settings" back: a
    /// pass that can name *which* accounts are missing a credential must say
    /// that instead, because the blanket instruction would send an operator to
    /// re-paste a token for the account that is working.
    fn has_account_reports(&self) -> bool {
        !self.account_failures.is_empty() || !self.unattributed.is_empty()
    }

    /// Records one local git scan.
    pub fn apply_local(&mut self, local: BTreeMap<String, LocalRepoCounts>) {
        self.local = local;
    }

    /// Records one **successful** org-runners fetch for one org.
    pub fn apply_org_runners(&mut self, org: &str, update: &roster::RosterUpdate, now: u64) {
        self.token = Configured::Present;
        self.credential_error = None;
        let entry = self.org_runners.entry(org.to_owned()).or_default();
        entry.summary = Some(update.summary);
        entry.runners.clone_from(&update.runners);
        entry.absent.clone_from(&update.absent);
        entry.error = None;
        entry.last_updated = Some(now);
    }

    /// Records a failed org-runners fetch — or a blocked account's unpolled
    /// org — as *that org's* message, and nothing else.
    ///
    /// Deliberately touches neither the org's rows nor its clock: those are
    /// the record of the last thing we actually heard, clearing them would
    /// blank rows that still hold real data, and advancing the clock would
    /// let a permanently failing fetch look freshly updated forever. Per org,
    /// so one org's 403 never discredits another's rows. Unlike the success
    /// applier this asserts nothing about the token — a blocked account's
    /// org lands here precisely because no token was read for it.
    pub fn apply_org_runners_error(&mut self, org: &str, message: impl Into<String>) {
        self.org_runners.entry(org.to_owned()).or_default().error = Some(message.into());
    }

    /// Records which orgs are selected — and by which account — before the
    /// first request of a pass, exactly as [`Self::apply_token_present`] does
    /// for the credential: the first frame must tell "nothing selected" apart
    /// from "selected, still fetching".
    ///
    /// Prunes deselected orgs (their rows leave with them, exactly as a repo
    /// removed in Settings loses its row) and creates an empty entry per new
    /// org (whose `None` summary is what "loading" reads from).
    pub fn apply_runner_selection(&mut self, selection: &[(String, String)]) {
        self.orgs = if selection.is_empty() {
            Configured::Absent
        } else {
            Configured::Present
        };
        self.org_runners
            .retain(|org, _| selection.iter().any(|(selected, _)| selected == org));
        for (org, label) in selection {
            let entry = self.org_runners.entry(org.clone()).or_default();
            entry.account_label.clone_from(label);
        }
    }

    /// Drops one remembered-absent runner from one org's panel rows, now.
    ///
    /// Half of the right-click "Forget" (`runners_forget` in `main.rs`); the
    /// store half is [`forget_runner_record`]. This half exists because the
    /// panel renders from this state, not from the store — without it the
    /// culled row would sit red until the next successful fetch rebuilt the
    /// absence list from the forgotten roster. Org-qualified, because a name
    /// two orgs share must only be forgotten where the operator clicked.
    pub fn forget_absent(&mut self, org: &str, name: &str) {
        if let Some(entry) = self.org_runners.get_mut(org) {
            entry.absent.retain(|absence| absence.name != name);
        }
    }

    /// The fleet summary across every selected org, or `None` while no org
    /// has heard anything. Recomputed from the merged registered list via
    /// [`github::runners::summarize`] — the same function each org's own
    /// summary came from, so the two spellings cannot disagree.
    fn merged_summary(&self) -> Option<RunnerSummary> {
        if self
            .org_runners
            .values()
            .all(|entry| entry.summary.is_none())
        {
            return None;
        }
        let registered: Vec<GhRunner> = self
            .org_runners
            .values()
            .flat_map(|entry| entry.runners.iter().cloned())
            .collect();
        Some(github::runners::summarize(&registered))
    }

    /// Every runner's labels, registered and remembered alike, for Settings'
    /// "carried by N runners" line beside each group label. `None` while no
    /// org has heard anything — the same test as [`Self::merged_summary`] —
    /// because "no runner carries this label" is a claim only a reading can
    /// make. A runner whose labels are unknown is left out, never counted as
    /// carrying none.
    #[must_use]
    pub fn runner_labels(&self) -> Option<Vec<Vec<String>>> {
        if self
            .org_runners
            .values()
            .all(|entry| entry.summary.is_none())
        {
            return None;
        }
        Some(
            self.org_runners
                .values()
                .flat_map(|entry| {
                    let registered = entry.runners.iter().filter_map(|r| r.labels.clone());
                    let absent = entry.absent.iter().filter_map(|a| a.labels.clone());
                    registered.chain(absent)
                })
                .collect(),
        )
    }

    /// A pass read a non-empty token from the credential store.
    ///
    /// Called the moment the credential is in hand, **before** the first
    /// request — which is the whole point. Every other setter here runs after a
    /// fetch completes, so without this one a panel spends the entire first pass
    /// unable to say whether a token exists, and says the thing that sends the
    /// operator to Settings. Nothing fetched is touched: this is a statement
    /// about the credential store, not about GitHub.
    pub fn apply_token_present(&mut self) {
        self.token = Configured::Present;
        self.credential_error = None;
    }

    /// Records one successful statuspage read.
    pub fn apply_service_status(&mut self, status: servicestatus::ServiceStatus) {
        self.service_status = Some(status);
        self.status_error = None;
    }

    /// Records a failed statuspage read, **keeping the last good reading**.
    ///
    /// A page that answered a minute ago is better evidence than nothing, and
    /// GitHub's status does not change on the timescale of one dropped
    /// request. Dropping it here would flip a panel mid-incident from "it's
    /// GitHub" back to a red "it's us" on a single timeout — the precise
    /// misdirection this whole verdict exists to prevent.
    pub fn apply_service_status_error(&mut self, message: impl Into<String>) {
        self.status_error = Some(message.into());
    }

    /// The conjunction both panels paint: GitHub's published Actions status
    /// folded with our fleet's per-OS state.
    ///
    /// The fleet half is offered **only while the runner list is fresh enough
    /// to speak for**, against the same [`GitHubState::stale_after_secs`] window the
    /// Runners panel's own footer uses. That coupling is the point: the moment
    /// the panel admits its list is stale, the chip stops blaming the fleet, so
    /// two readings of one fact cannot disagree.
    ///
    /// Without it a laptop waking from a night's sleep painted a red
    /// "Fleet Down" off pre-sleep data while every runner was online.
    #[must_use]
    fn conjunction(&self, now: u64) -> github::status::Conjunction {
        // Every selected org must be fresh, not just one — the min-clock rule.
        // A fleet summed from one fresh org and one stale one would let the
        // fresh half vouch for rows the panel itself admits are old.
        let every_org_fresh = !self.org_runners.is_empty()
            && self.org_runners.values().all(|entry| {
                entry
                    .last_updated
                    .is_some_and(|at| now.saturating_sub(at) <= self.stale_after_secs())
            });
        let merged = if every_org_fresh {
            self.merged_summary()
        } else {
            None
        };
        let fleet = merged
            .as_ref()
            .map_or(github::status::Fleet::Unknown, github::status::Fleet::Known);
        github::status::conjunction(self.service_status.as_ref(), fleet)
    }
}

/// The chip payload: the verdict's short label, its colour, and the sentence
/// behind it for the `title`.
///
/// Colour is decided here, like every other colour the frontend paints. Green
/// is the dim one: this chip sits on two panel headers permanently, and the
/// resting state of an always-on cockpit should not shout.
fn availability_chip(state: &GitHubState, now: u64) -> Value {
    use github::status::Verdict;
    let c = state.conjunction(now);
    let color = match c.verdict {
        Verdict::AllGood => color::GREEN_DIM,
        // Amber is "GitHub is slow"; red is "workflow runs are failing". They
        // are different afternoons and they read differently at a glance.
        Verdict::Degraded => color::AMBER,
        // Red is shared with `ItsUs` on purpose — both mean *something is badly
        // wrong right now*. The label is what says whose problem it is, which
        // is the entire point of the conjunction.
        Verdict::MajorOutage | Verdict::ItsUs => color::RED,
        Verdict::Unknown => color::MUTED,
    };
    // The reason a failed refresh is not itself the verdict: the last good
    // reading still stands, and this only explains why it is not newer.
    let detail = match state.status_error.as_deref() {
        Some(error) if state.service_status.is_some() => format!("{} ({error})", c.detail),
        _ => c.detail,
    };
    json!({
        "label": c.label,
        "color": color::hex(color),
        "detail": detail,
    })
}

// MARK: - Repos

/// Status-dot precedence, most urgent first. The dot collapses what used to be
/// separate RUNNING / NEEDS APPROVAL / STUCK / NEEDS ATTENTION sections into
/// one fixed-size signal, which is what keeps the card from resizing as CI
/// churns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepoStatus {
    /// Runs couldn't be fetched (auth/network) — muted, because we know
    /// nothing, which is not the same as knowing it is broken.
    Unreachable,
    /// A queued run has gone stale, or main or last-PR failed with nothing in
    /// flight.
    Failed,
    /// A run is parked at a deployment-protection gate: a human must act.
    NeedsApproval,
    /// Actively executing. An earlier failure does not outrank it.
    Running,
    Healthy,
}

/// What is happening now outranks what already happened: a stuck run, a gate
/// and a run in flight are all decided before an earlier failure. Any run in
/// flight counts, on any branch — an unrelated PR or Dependabot run too, not
/// only the one that would replace the failed slot — so a red repo reads
/// Running whenever a job runs and Failed again once nothing does. A stuck run
/// stays first, since nothing in flight can unstick it.
fn status_of(health: &RepoWorkflowHealth) -> RepoStatus {
    if !health.reachable {
        return RepoStatus::Unreachable;
    }
    if !health.stuck.is_empty() {
        return RepoStatus::Failed;
    }
    if !health.needs_approval.is_empty() {
        return RepoStatus::NeedsApproval;
    }
    if !health.running.is_empty() {
        return RepoStatus::Running;
    }
    if health.main.as_ref().is_some_and(RunRef::is_failed)
        || health.last_pr.as_ref().is_some_and(RunRef::is_failed)
    {
        return RepoStatus::Failed;
    }
    RepoStatus::Healthy
}

fn status_color(status: RepoStatus) -> u32 {
    match status {
        RepoStatus::Unreachable => color::MUTED,
        RepoStatus::Failed => color::RED,
        RepoStatus::NeedsApproval | RepoStatus::Running => color::AMBER,
        RepoStatus::Healthy => color::GREEN,
    }
}

/// Only the approval gate blinks. Needs-approval and running are the same
/// amber, and the pulse is what separates "a human must act" from "a machine is
/// working" without spending a second colour on it.
fn status_blinks(status: RepoStatus) -> bool {
    status == RepoStatus::NeedsApproval
}

/// A repo row's tap target — `GHWorkflowsPanel.openActions(_:)`'s
/// `https://github.com/\(slug)/actions`, character for character.
///
/// Built **here**, from the slug the poll pass fetched, and never assembled in
/// the webview. That is not style: this string is one of the two shapes the granted
/// `opener:allow-open-url` scope will accept (the other is [`run_url`]), and a frontend free to compose it
/// would be a frontend free to compose everything else that scope's glob also
/// matches. See `actions_url_is_the_only_shape_the_granted_scope_admits`.
#[must_use]
pub fn actions_url(slug: &str) -> String {
    format!("https://github.com/{slug}/actions")
}

/// The page of one workflow run, where GitHub's **Review deployments** button
/// lives (#541): `https://github.com/{slug}/actions/runs/{run_id}`.
///
/// Composed here from the slug and the numeric run id, **never** taken from
/// `RunRef.html_url`: an API-supplied string would be the first URL the granted
/// scope admits that no function of ours produced, and "only Rust composes the
/// URLs this scope admits" is the security design (see [`actions_url`]).
#[must_use]
pub fn run_url(slug: &str, run_id: i64) -> String {
    format!("https://github.com/{slug}/actions/runs/{run_id}")
}

/// Where a `Waiting` row's click goes: the one waiting run when exactly one is,
/// else the repo's Actions page (several gates, and no single run is *the* one
/// to approve). `None` for every other state, which keeps opening Detail.
fn approval_url(health: &RepoWorkflowHealth) -> Option<String> {
    match health.needs_approval.as_slice() {
        [] => None,
        [run] => Some(run_url(&health.repo, run.run_id)),
        _ => Some(actions_url(&health.repo)),
    }
}

/// What a screen reader announces for the row, and the only *label* the click
/// target carries.
///
/// The original panel has none — an `onTapGesture` on a `VStack` is invisible to
/// VoiceOver — so this is not parity, it is the web platform's own floor: a
/// `role="link"` whose accessible name would otherwise be the row's nine
/// numbers read aloud in a row.
fn open_label(slug: &str) -> String {
    format!("Open {slug} on GitHub Actions")
}

/// The whole Repos payload.
///
/// `now` is render time, and it is only used for the LONGEST column: a running
/// job's elapsed time has to advance between fetches, or the panel would claim
/// the longest run froze at whatever it was when the poll landed.
#[must_use]
pub fn repos_view(state: &GitHubState, now: DateTime<Utc>) -> Value {
    // The credential-store failure outranks both of the others: it is the only
    // one of the three that is true when it is set, since "connect a token" and
    // "loading…" are each a claim about a credential this pass never saw.
    let message = if let Some(reason) = state.credential_error.as_deref() {
        Some(reason)
    } else if state.token.is_absent() && !state.has_account_reports() {
        // Only a pass that looked and found nothing may say this. `Unknown`
        // falls through to "loading…" below, which is what the first frame is.
        //
        // And only a pass with nothing more specific to say: once it can name
        // *which* accounts are missing a token, the footer says so beside the
        // rows they own, and this blanket instruction would talk over it.
        Some(UNAUTHENTICATED_MESSAGE)
    } else if state.health.is_none() {
        Some(REPOS_LOADING_MESSAGE)
    } else if state.health.as_ref().is_some_and(Vec::is_empty) {
        // A finished pass with nothing tracked. Must sit *after* the
        // `is_none()` arm: `None` is loading and `Some([])` is empty, and
        // collapsing the two would make the very first frame — before any pass
        // has run — claim the portfolio is empty when it has not yet looked.
        Some(NO_REPOS_MESSAGE)
    } else {
        None
    };

    // Nothing is rendered beside a message: the original panel branches before
    // building the table, and a half-populated grid under "loading…" would be
    // a state it never has.
    let health: &[RepoWorkflowHealth] = if message.is_none() {
        state.health.as_deref().unwrap_or_default()
    } else {
        &[]
    };

    // Owner first, so each owner's repos sit together under its header, then
    // the short name. Both case-insensitive, and stable between polls.
    let mut sorted: Vec<&RepoWorkflowHealth> = health.iter().collect();
    sorted.sort_by_cached_key(|h| {
        (
            viewmodel::repo_owners::owner_of(&h.repo).to_lowercase(),
            h.short_name().to_lowercase(),
        )
    });

    // The chip and the footer want the same clock the Runners panel's footer
    // uses, which is unix seconds; `now` is a `DateTime` here for the LONGEST
    // column's arithmetic.
    let now_secs = u64::try_from(now.timestamp()).unwrap_or(0);

    let mut payload = json!({
        "id": PanelKind::GhWorkflows.id(),
        "title": PanelKind::GhWorkflows.title(),
        "trailing": message.map_or_else(|| json!(trailing_label(health)), |_| Value::Null),
        "message": message.map_or(Value::Null, |text| json!({ "text": text })),
        // Published, not re-derived: the frontend polls faster while a panel is
        // still filling in, and inferring that from the message text would make
        // it parse a string it is otherwise careful never to interpret.
        "loading": repos_loading(state),
        // On both panels, not one shared element: a narrow window can split Repos and
        // Runners apart, so a single chip would be orphaned from one of them.
        "availability": availability_chip(state, now_secs),
        "columns": columns(),
        "rows": sorted
            .iter()
            .map(|h| repo_row(h, &state.local, now))
            .collect::<Vec<_>>(),
        "health": if message.is_none() { health_line(health) } else { Value::Null },
        // Rendered whatever the message ladder decided: which accounts failed
        // is a different fact from what the panel could not show, and the one
        // state that carries both — no credential anywhere, several accounts to
        // blame — is exactly the one where suppressing it would hurt.
        "footer": repos_footer(state, now_secs),
        // The unscoped panel belongs to no tile, so it paints the layout a new
        // tile gets; a tile's Full view replaces this with its own choice
        // (`tile_scope`).
        "layout": "cards",
    });
    attach_owners(&mut payload);
    payload
}

/// Groups a Repos payload's rows by owner: `owners`, in name order, and
/// `cardOrder`, the order Cards lays them out in. Run again after a tile's
/// scope has dropped rows, so every header counts exactly the rows under it.
///
/// Each owner carries one cell per fixed column, in column order, so a
/// Sections header row paints its totals under the columns they total:
/// ISSUES, PRS, DEP and JOBS (running), the rest blank.
pub(crate) fn attach_owners(payload: &mut Value) {
    use viewmodel::repo_owners::{
        card_order, group_by_owner, owner_row, totals_text, CARD_SPAN_ROWS,
    };
    let rows: &[Value] = payload["rows"].as_array().map_or(&[], Vec::as_slice);
    let owner_rows: Vec<_> = rows
        .iter()
        .map(|row| owner_row(row, row["repo"].as_str().unwrap_or_default()))
        .collect();
    let groups = group_by_owner(&owner_rows);
    // A group's label is its first member's `owner`: the raw spelling on the
    // source's pass, and the label that pass stamped when a scoped Full view
    // runs this again over the rows it kept, so the scope never renames it.
    let labels: Vec<String> = groups
        .iter()
        .map(|g| {
            rows[g.members[0]]["owner"]
                .as_str()
                .unwrap_or(&g.owner)
                .to_owned()
        })
        .collect();
    let as_cell = |value: Option<u64>, width: f64, tint: u32| {
        count_cell(
            value.map(|v| u32::try_from(v).unwrap_or(u32::MAX)),
            width,
            tint,
        )
    };
    let owners: Vec<Value> = groups
        .iter()
        .zip(&labels)
        .map(|(group, label)| {
            let totals = &group.totals;
            let cells: Vec<Value> = COLUMNS
                .iter()
                .skip(1)
                .map(|(label, width)| {
                    let width = width.unwrap_or_default();
                    match *label {
                        COL_ISSUES => as_cell(totals.issues, width, color::INK),
                        COL_PRS => as_cell(totals.prs, width, color::INK),
                        COL_DEP => as_cell(totals.dependabot, width, color::INK),
                        COL_JOBS => as_cell(Some(totals.running), width, color::AMBER),
                        _ => json!({ "text": "", "width": width }),
                    }
                })
                .collect();
            json!({
                "owner": label,
                "dotColor": rows[group.worst]["dotColor"],
                "totalsText": totals_text(totals),
                "cells": cells,
                "rowIds": group.members.iter().map(|&i| &rows[i]["repo"]).collect::<Vec<_>>(),
                "spans": group.members.len() > CARD_SPAN_ROWS,
            })
        })
        .collect();
    let shown: Vec<usize> = groups.iter().map(|g| g.members.len()).collect();
    let order: Vec<usize> = card_order(&shown).into_iter().map(|(i, _)| i).collect();
    payload["owners"] = json!(owners);
    payload["cardOrder"] = json!(order);
    // Owners compare case-insensitively, but a slug keeps the case it was
    // stored in, so each row takes its group's label: a reader matching rows
    // to an owner by `owner` (a tile's cards, Detail's headings) sees one
    // owner, never a repo left out or a second heading.
    if let Some(rows) = payload["rows"].as_array_mut() {
        for (group, label) in groups.iter().zip(&labels) {
            for &i in &group.members {
                rows[i]["owner"] = json!(label);
            }
        }
    }
}

/// The Repos panel's footer: every account that contributed nothing this pass,
/// and every repo no account claims. `Null` when there is nothing wrong, which
/// is what keeps the cockpit glanceable.
///
/// **One segment per account, each with its own clock.** The text comes from
/// [`crate::panel::status_footer`], so the `⚠ … · last ok {age}` vocabulary has
/// one definition; calling it once per failing account is what keeps the
/// last-success promise honest when there are several — a single call could
/// only ever name one clock, and with N accounts there are N.
fn repos_footer(state: &GitHubState, now: u64) -> Value {
    let mut parts: Vec<Value> = state
        .account_failures
        .iter()
        .map(|failure| {
            crate::panel::status_footer(
                failure.last_ok,
                Some(&format!("{}: {}", failure.label, failure.reason)),
                now,
                ACCOUNT_FOOTER_STALE_AFTER,
            )
        })
        .collect();
    if !state.unattributed.is_empty() {
        // No clock at all, and none invented: there is no account here to have
        // succeeded. `None` is what `status_footer` renders as "no last ok to
        // name" rather than guessing one.
        parts.push(crate::panel::status_footer(
            None,
            Some(&unattributed_label(&state.unattributed)),
            now,
            ACCOUNT_FOOTER_STALE_AFTER,
        ));
    }
    for label in ready_error_labels(state.health.as_deref().unwrap_or_default()) {
        // The pass succeeded for these repos — their rows are painted — so
        // there is no failure clock to age; the segment is the reason alone.
        parts.push(crate::panel::status_footer(
            None,
            Some(&label),
            now,
            ACCOUNT_FOOTER_STALE_AFTER,
        ));
    }

    let text = parts
        .iter()
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    match parts.first() {
        // The colour is `status_footer`'s, taken from a segment rather than
        // decided again here — one warning colour, one place it is chosen.
        Some(first) if !text.is_empty() => json!({ "text": text, "color": first["color"] }),
        _ => Value::Null,
    }
}

/// `"READY for 3 repos: GitHub refused the board read — grant the token
/// Projects (read) for the org"` — one segment per distinct reason, in the
/// order the reasons were first met.
///
/// The em dash under READY is the only one of the four counts whose cause is
/// a permission no older setup guide names, so it is the one whose `—` the
/// panel explains rather than leaves to be looked up. Grouped by reason so a
/// PAT missing the permission for its whole portfolio says so once, not once
/// per row; counted rather than listed because the rows that carry the dash
/// are on screen already.
fn ready_error_labels(health: &[RepoWorkflowHealth]) -> Vec<String> {
    let mut reasons: Vec<(&str, usize)> = Vec::new();
    for h in health {
        let Some(reason) = h.ready_error.as_deref() else {
            continue;
        };
        match reasons.iter_mut().find(|(r, _)| *r == reason) {
            Some((_, n)) => *n += 1,
            None => reasons.push((reason, 1)),
        }
    }
    reasons
        .into_iter()
        .map(|(reason, n)| {
            format!(
                "READY for {n} {}: {reason}",
                if n == 1 { "repo" } else { "repos" }
            )
        })
        .collect()
}

/// `"1 repo has no account: acme/orphan"`.
///
/// Every slug, never a count on its own: "3 repos have no account" is a fact
/// the operator cannot act on, and the whole point of surfacing these is that
/// they name the rows sitting blank on the panel. The footer ellipsises in a
/// narrow card and keeps the full text in its `title`.
fn unattributed_label(slugs: &[String]) -> String {
    let verb = if slugs.len() == 1 { "has" } else { "have" };
    let noun = if slugs.len() == 1 { "repo" } else { "repos" };
    format!(
        "{} {noun} {verb} {NO_ACCOUNT_FOOTER}: {}",
        slugs.len(),
        slugs.join(", ")
    )
}

/// Whether the Repos panel is still waiting on the answer to its first pass.
///
/// The same predicate the message ladder uses, so the flag cannot disagree with
/// the line the panel is painting. An unreadable credential store is *not*
/// loading — that pass finished, with an answer we did not like.
fn repos_loading(state: &GitHubState) -> bool {
    state.credential_error.is_none() && !state.token.is_absent() && state.health.is_none()
}

fn columns() -> Vec<Value> {
    COLUMNS
        .iter()
        .map(|(label, width)| json!({ "label": label, "width": width }))
        .collect()
}

/// `"2 needs approval · 1 stuck · 4 running"`, or `"all green"`.
///
/// Ordered by urgency, not by count: what needs a human comes first, and the
/// merely-informational running total sits between the problems that block and
/// the ones that already happened.
fn trailing_label(health: &[RepoWorkflowHealth]) -> String {
    let approval: usize = health.iter().map(|h| h.needs_approval.len()).sum();
    let stuck: usize = health.iter().map(|h| h.stuck.len()).sum();
    let running: usize = health.iter().map(|h| h.running.len()).sum();
    let attention = attention_count(health);
    let unreadable = unreadable_count(health);

    let mut parts = Vec::new();
    if approval > 0 {
        parts.push(format!("{approval} needs approval"));
    }
    if stuck > 0 {
        parts.push(format!("{stuck} stuck"));
    }
    if running > 0 {
        parts.push(format!("{running} running"));
    }
    if attention > 0 {
        parts.push(format!("{attention} failed"));
    }
    if unreadable > 0 {
        parts.push(format!("{unreadable} unreadable"));
    }
    if parts.is_empty() {
        "all green".to_owned()
    } else {
        parts.join(" · ")
    }
}

/// Failed *slots*, not failed repos: a repo whose main and last-PR runs both
/// failed contributes 2, because that is two things to go and fix.
fn attention_count(health: &[RepoWorkflowHealth]) -> usize {
    health
        .iter()
        .map(|h| {
            usize::from(h.main.as_ref().is_some_and(RunRef::is_failed))
                + usize::from(h.last_pr.as_ref().is_some_and(RunRef::is_failed))
        })
        .sum()
}

fn unreadable_count(health: &[RepoWorkflowHealth]) -> usize {
    health.iter().filter(|h| !h.reachable).count()
}

/// The reassurance line under the table.
///
/// "Healthy" excludes only failed and unreachable repos — a repo that is merely
/// *running* still counts, so the fraction never implies a problem just because
/// a build is in flight. When nothing is wrong it says "all N" rather than
/// "N/N": the fraction is the shape of a problem, and there isn't one.
fn health_line(health: &[RepoWorkflowHealth]) -> Value {
    let total = health.len();
    let healthy = health.iter().filter(|h| h.is_healthy()).count();
    let text = if attention_count(health) == 0 && unreadable_count(health) == 0 {
        format!("✓ all {total} healthy")
    } else {
        format!("✓ {healthy}/{total} healthy")
    };
    json!({ "text": text, "color": color::hex(color::GREEN) })
}

/// One repo's row: the dot, the short name, and the nine fixed cells.
///
/// The local counts are joined by [`git::normalize`]d name, the same key the
/// original panel joins on — a repo not checked out here simply has no entry, and
/// [`LocalRepoCounts::default`] is two `None`s, which is exactly "—".
fn repo_row(
    health: &RepoWorkflowHealth,
    local: &BTreeMap<String, LocalRepoCounts>,
    now: DateTime<Utc>,
) -> Value {
    let status = status_of(health);
    let on_disk = local
        .get(&git::normalize(health.short_name()))
        .copied()
        .unwrap_or_default();
    // The *oldest* start among running runs is the longest-running one.
    let longest = health
        .running
        .iter()
        .filter_map(|run| run.started_at)
        .min()
        .map(|started| elapsed((now - started).num_seconds().max(0)));

    let mut row = json!({
        "repo": health.repo,
        "owner": viewmodel::repo_owners::owner_of(&health.repo),
        "name": health.short_name(),
        "dotColor": color::hex(status_color(status)),
        "blinking": status_blinks(status),
        "status": match status {
            RepoStatus::Unreachable => "unreadable", RepoStatus::Failed => "failed",
            RepoStatus::NeedsApproval => "approval", RepoStatus::Running => "running",
            RepoStatus::Healthy => "healthy",
        },
        "statusLabel": match status {
            RepoStatus::Unreachable => "Unreadable", RepoStatus::Failed => "Failed",
            RepoStatus::NeedsApproval => "Waiting", RepoStatus::Running => "Running",
            RepoStatus::Healthy => "Healthy",
        },
        "attention": !matches!(status, RepoStatus::Healthy | RepoStatus::Running),
        "sortValues": {"issues":health.open_issues,"ready":health.ready_issues,"prs":health.open_prs,
            "dependabot":health.dependabot_prs,"running":health.running.len(),"status":match status {
            RepoStatus::Unreachable => 0, RepoStatus::Failed => 1, RepoStatus::NeedsApproval => 2, RepoStatus::Running => 3, RepoStatus::Healthy => 4,
        }},
        // The row's click target. Present on every row, including an
        // unreachable one: not being able to read a repo's runs is precisely
        // when you want to go and look at them.
        "url": actions_url(&health.repo),
        "linkLabel": open_label(&health.repo),
        // Present only while a run is parked at a gate: the dashboard row opens
        // it instead of Detail. Rust decides the target; the webview opens it.
        // Keyed on the status, not on `needs_approval` alone: a repo with a
        // stuck run and a parked one reads Failed and keeps opening Detail.
        "approvalUrl": if status == RepoStatus::NeedsApproval { approval_url(health) } else { None },
        // Dependabot's share of PRS, as the cell would print it: the
        // dashboard's Detail column reads this, never re-derives it.
        "dependabotPrs": count_cell(health.dependabot_prs, PRS_W, color::INK)["text"],
        "cells": [
            count_cell(health.open_issues, ISSUES_W, color::INK),
            count_cell(health.ready_issues, READY_W, color::INK),
            pull_request_cell(health.open_prs, health.dependabot_prs),
            count_cell(health.dependabot_prs, DEP_W, color::INK),
            count_cell(health.remote_branches, REMOTE_W, color::INK),
            count_cell(on_disk.local_branches, LOCAL_W, color::INK),
            count_cell(on_disk.worktrees, WT_W, color::INK),
            // JOBS is amber when non-zero, pairing it with the amber LONGEST
            // cell beside it — the two most ephemeral columns read as a unit.
            count_cell(
                u32::try_from(health.running.len()).ok(),
                JOBS_W,
                color::AMBER,
            ),
            longest_cell(longest.as_deref()),
        ],
    });
    // Why an Unreadable row could not be read. Absent (not null, not "") on
    // every other row, so a readable row's payload is unchanged.
    if let Some(reason) = health.unreadable_reason.as_deref() {
        row["unreadableReason"] = json!(reason);
    }
    row
}

/// A right-aligned count.
///
/// Three renderings, and the difference between the first two is the whole
/// point: `None` is "we could not find out" (muted em dash), `Some(0)` is "there
/// are none" (dimmed, so a non-zero pops), `Some(n)` is the number in
/// `non_zero_color`.
fn count_cell(value: Option<u32>, width: f64, non_zero_color: u32) -> Value {
    let (text, tint) = match value {
        None => ("—".to_owned(), color::MUTED),
        Some(0) => ("0".to_owned(), color::MUTED),
        Some(n) => (n.to_string(), non_zero_color),
    };
    json!({ "text": text, "color": color::hex(tint), "width": width })
}

/// The PRS cell, carrying who opened them as its tooltip: `7 open PRs · 5
/// from Dependabot`. No tooltip while either count is unknown — the two are
/// read in one walk, so in practice they are known or unknown together.
fn pull_request_cell(open: Option<u32>, dependabot: Option<u32>) -> Value {
    let mut cell = count_cell(open, PRS_W, color::INK);
    if let Some(title) = pull_request_title(open, dependabot) {
        cell["title"] = json!(title);
    }
    cell
}

fn pull_request_title(open: Option<u32>, dependabot: Option<u32>) -> Option<String> {
    let (open, dependabot) = (open?, dependabot?);
    let prs = if open == 1 { "open PR" } else { "open PRs" };
    let from = if dependabot == 0 {
        "none from Dependabot".to_owned()
    } else {
        format!("{dependabot} from Dependabot")
    };
    Some(format!("{open} {prs} · {from}"))
}

/// The LONGEST cell: an amber elapsed time, or a muted `·` when nothing is
/// running. A middle dot rather than an em dash, because "nothing is running"
/// is a known answer — the em dash is reserved for counts we could not read.
fn longest_cell(elapsed: Option<&str>) -> Value {
    let (text, tint) = match elapsed {
        Some(text) => (text, color::AMBER),
        None => ("·", color::MUTED),
    };
    json!({ "text": text, "color": color::hex(tint), "width": LONGEST_W })
}

/// `"45s"` / `"12m"` / `"3h07m"` — `GHWorkflowsPanel.elapsed`.
///
/// Deliberately **not** [`viewmodel::format::duration`], which drops to a
/// single unit above an hour (`"3h"`). A CI job that has been running for three
/// hours and one that has been running for three hours fifty is a very
/// different situation, and this is the column you watch to tell them apart.
fn elapsed(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3_600 {
        format!("{}m", secs / 60)
    } else {
        format!("{}h{:02}m", secs / 3_600, (secs % 3_600) / 60)
    }
}

// MARK: - Runners

/// The cockpit's monospace advance at the runner rows' 12pt, in points. Every
/// glyph in `ui-monospace`/SF Mono is 0.6em wide, which is the only reason a
/// *character* count below can become a *point* width at all.
///
/// Only the test that re-derives [`RUNNER_STATUS_W`] reads it: the shipped
/// payload carries the points, not the arithmetic behind them.
#[cfg(test)]
const RUNNER_MONO_CHAR_W: f64 = 7.2;
#[cfg(test)]
const REPO_MONO_CHAR_W: f64 = 5.4;

/// The longest status a runner row can hold, in characters: `"recycling 59s"`
/// and `"missing 1234d"` both land here, and
/// `the_reserved_status_column_fits_every_word_the_panel_can_say` walks the
/// whole vocabulary to keep that true.
#[cfg(test)]
const RUNNER_STATUS_CHARS: usize = 13;

/// The status column's reserved footprint, in points — `RUNNER_STATUS_CHARS`
/// characters of the panel's 12pt monospace, rounded up.
///
/// **Fixed, not a minimum.** A row's status is the widest thing in it that
/// changes: a presence label (`"recycling 40s"`) is nearly three times the
/// width of a state word (`"idle"`), and a column that sizes itself to its
/// content drags the OS chip left on exactly the rows something is wrong with —
/// so the panel's alignment breaks at the moment it is being read hardest
/// (#206). `GHRunnersPanel` reserves 48pt, which fits the state words and not
/// the presence labels; this is the same reservation sized for both.
const RUNNER_STATUS_W: f64 = 104.0;

/// The whole GitHub Runners payload.
///
/// `now` is wall-clock unix seconds, used only by the footer's staleness. Every
/// *absence* clock in `state.absent` was computed at the last successful fetch
/// and is never recomputed here — that is what freezes them while GitHub is
/// unreachable.
#[must_use]
/// The panel carrying nothing but a setup line: no rows, no stats, no footer.
///
/// One constructor for every "not configured yet" state, so two of them cannot
/// drift into rendering different shapes for the same situation.
fn runners_setup_view(state: &GitHubState, now: u64, message: &str) -> Value {
    json!({
        "id": PanelKind::GhRunners.id(),
        "title": PanelKind::GhRunners.title(),
        "trailing": Value::Null,
        "message": { "text": message },
        "loading": false,
        // Still rendered while unconfigured: "GitHub is on fire" is most useful
        // precisely when this panel is otherwise blank, and the statuspage
        // needs no credential to say so.
        "availability": availability_chip(state, now),
        "stats": [],
        "chips": [],
        "rows": [],
        // Nothing configured means nothing fetched, so nothing to be stale.
        "footer": Value::Null,
        "groups": [],
        "allRunnersLabel": "All runners",
        "emptyGroupMessage": "No runners currently match this group.",
        "detailLabels": runner_detail_labels(),
    })
}

/// `group_labels` is the operator's group-label list (`store.json`'s
/// `runner_group_labels`), in priority order; empty is the plain
/// OS · architecture grouping.
pub fn runners_view(state: &GitHubState, group_labels: &[String], now: u64) -> Value {
    let mut view = runners_payload(state, group_labels, now);
    // On every payload, setup ones included: a GitHub Runners tile's Configure edits
    // the list before a token is connected too.
    view["groupLabels"] =
        crate::runner_groups::section(group_labels, state.runner_labels().as_deref());
    view
}

fn runners_payload(state: &GitHubState, group_labels: &[String], now: u64) -> Value {
    // `credential_error` holds this branch back: the zero-credential payload
    // asserts there is no token *and* blanks the rows, and neither survives
    // "we could not ask". Everything the last good fetch left — stats, chips,
    // rows, footer — is rendered below with the reason on top of it.
    //
    // `is_absent`, not `!is_present`: before the first pass reads the credential
    // store this panel knows nothing about the token, and the zero-credential
    // payload is an assertion it has no basis for. That state falls through to
    // "loading runners…" below instead.
    if state.token.is_absent() && state.credential_error.is_none() {
        return runners_setup_view(state, now, UNAUTHENTICATED_MESSAGE);
    }

    // A token in hand but no organization is a *different* setup step, and
    // saying the wrong one sends the operator to the wrong screen. Ordered
    // after the token because the token is the more fundamental of the two:
    // someone with neither should be told to paste a credential first, not to
    // name an org nothing could yet query on their behalf.
    //
    // `is_absent`, not `!is_present`, for the same reason as the token above:
    // before the first pass reads settings this panel knows nothing, and
    // `Unknown` must fall through to "loading runners…" rather than assert a
    // misconfiguration it has not observed.
    if state.orgs.is_absent() && state.credential_error.is_none() {
        return runners_setup_view(state, now, NO_ORGS_SELECTED_MESSAGE);
    }

    // "loading runners…" only while nothing has been heard AND nothing has
    // failed — across every selected org. Once there is an error the footer
    // carries it, and a "loading" line beside a failure would be a second,
    // contradictory story. An unreadable credential store is the same argument
    // one layer up: a pass that never got a token is not fetching, so it
    // cannot be loading.
    let nothing_heard = state
        .org_runners
        .values()
        .all(|entry| entry.summary.is_none());
    let nothing_failed = state
        .org_runners
        .values()
        .all(|entry| entry.error.is_none());
    let message = if let Some(reason) = state.credential_error.as_deref() {
        Some(reason)
    } else if nothing_heard && nothing_failed {
        Some(RUNNERS_LOADING_MESSAGE)
    } else {
        None
    };

    let summary = state.merged_summary();
    // The org tag is display, not data: every row names its org (the forget
    // command needs it), and this flag is what says whether painting the name
    // adds anything — with one org it restates the whole panel.
    let show_org_tags = state.org_runners.len() > 1;
    let display: Vec<_> = state
        .org_runners
        .iter()
        .map(|(org, entry)| (org, roster::display_rows(&entry.runners, &entry.absent)))
        .collect();
    // Whether a platform splits is decided over every org's runners at once:
    // every view reads the group stamped on the row, so it has to mean the same
    // thing whichever org or tile scope a row is seen through.
    let split = viewmodel::dashboard::split_platforms(
        display.iter().flat_map(|(_, rows)| {
            rows.iter().map(|row| {
                (
                    row.os().label().to_uppercase(),
                    row.architecture(),
                    row.labels(),
                )
            })
        }),
        group_labels,
    );
    let rows: Vec<_> = display
        .iter()
        .flat_map(|(org, rows)| {
            rows.iter()
                .map(|row| runner_row(org, row, group_labels, &split))
                .collect::<Vec<_>>()
        })
        .collect();
    let groups = viewmodel::dashboard::group_runners(&rows.iter().collect::<Vec<_>>());
    json!({
        "id": PanelKind::GhRunners.id(),
        "title": PanelKind::GhRunners.title(),
        "trailing": runners_trailing(state).map_or(Value::Null, Value::String),
        "message": message.map_or(Value::Null, |text| json!({ "text": text })),
        // Same predicate as the ladder above, published for the frontend's
        // refresh cadence rather than inferred from the message text.
        "loading": message.is_some_and(|text| text == RUNNERS_LOADING_MESSAGE),
        "availability": availability_chip(state, now),
        "stats": summary.map(summary_stats).unwrap_or_default(),
        "chips": summary.map(os_chips).unwrap_or_default(),
        // Grouped by org (BTreeMap order), each org's registered and
        // remembered-absent rows merged into one display order so an absent
        // runner holds the exact slot it occupied while registered instead of
        // jumping to the bottom of the list.
        "rows": rows,
        "groups": groups,
        "allRunnersLabel": "All runners",
        "emptyGroupMessage": "No runners currently match this group.",
        "detailLabels": runner_detail_labels(),
        "showOrgTags": show_org_tags,
        // The absent rows' context-menu label. From here rather than authored
        // in github.js, which owns layout and wiring but no words.
        "forgetLabel": "Forget",
        "footer": runners_footer(state, now),
    })
}

fn runner_detail_labels() -> Value {
    json!({"table":"Table", "list":"List", "view":"Detail view",
        "columns":["Runner", "Organization", "OS", "Architecture", "Labels", "Status"],
        "widths":[200,140,90,120,170,130],
        "failed":"Could not save the view. Try again."})
}

/// The Runners panel's footer. With one selected org this is exactly the
/// single-org footer it has always been; with several it is the Repos
/// pattern next door — one [`crate::panel::status_footer`] segment per
/// failing org, each naming the org and its polling account and keeping its
/// **own** `last ok` clock, joined into one line. When nothing is failing the
/// panel-wide clock is the **oldest** selected org's — the weakest claim, so
/// one fresh org cannot vouch for a stale one.
fn runners_footer(state: &GitHubState, now: u64) -> Value {
    if state.org_runners.len() <= 1 {
        let entry = state.org_runners.values().next();
        return crate::panel::status_footer(
            entry.and_then(|entry| entry.last_updated),
            entry.and_then(|entry| entry.error.as_deref()),
            now,
            state.stale_after_secs(),
        );
    }
    let parts: Vec<Value> = state
        .org_runners
        .iter()
        .filter_map(|(org, entry)| {
            let error = entry.error.as_deref()?;
            let subject = if entry.account_label.is_empty() {
                format!("{org}: {error}")
            } else {
                format!("{org} ({}): {error}", entry.account_label)
            };
            Some(crate::panel::status_footer(
                entry.last_updated,
                Some(&subject),
                now,
                state.stale_after_secs(),
            ))
        })
        .collect();
    if parts.is_empty() {
        let oldest = state
            .org_runners
            .values()
            .map(|entry| entry.last_updated)
            .min()
            .flatten();
        return crate::panel::status_footer(oldest, None, now, state.stale_after_secs());
    }
    let text = parts
        .iter()
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    match parts.first() {
        Some(first) if !text.is_empty() => json!({ "text": text, "color": first["color"] }),
        _ => Value::Null,
    }
}

/// `"3/4"`, or `"3/4 · 1 missing"` once something remembered is absent beyond
/// grace. Recycling absences deliberately do not appear: ephemeral runners
/// de-register between jobs constantly, and a count that ticks up and down with
/// normal churn is a count nobody reads.
fn runners_trailing(state: &GitHubState) -> Option<String> {
    let summary = state.merged_summary()?;
    let missing = state
        .org_runners
        .values()
        .flat_map(|entry| entry.absent.iter())
        .filter(|absence| matches!(absence.state, PresenceState::Missing { .. }))
        .count();
    Some(if missing > 0 {
        format!("{}/{} · {missing} missing", summary.online, summary.total)
    } else {
        format!("{}/{}", summary.online, summary.total)
    })
}

/// BUSY / IDLE / OFFLINE. No ONLINE stat: the panel's trailing already carries
/// `online/total` in the top right, where every other card puts its rollup, so
/// a fourth copy of it here spent a whole stat slot restating the header.
/// OFFLINE is what that slot now holds — the one count the trailing does *not*
/// give you, since `total - online` is arithmetic nobody should do at a glance.
///
/// BUSY and OFFLINE both dim at zero and glow amber above it: no busy runners
/// is a resting org and no offline runners is a healthy one, and a stat that
/// glows permanently is a stat the eye stops reading.
fn summary_stats(summary: RunnerSummary) -> Vec<Value> {
    let stat = |label: &str, value: String, tint: u32| json!({ "label": label, "value": value, "color": color::hex(tint) });
    let alert = |count: usize| {
        if count > 0 {
            color::AMBER
        } else {
            color::MUTED
        }
    };
    // Derived rather than counted: `online` is already "not offline", so the
    // remainder is exactly the offline set and cannot disagree with the
    // trailing built from the same two numbers.
    let offline = summary.total.saturating_sub(summary.online);
    vec![
        stat("BUSY", summary.busy.to_string(), alert(summary.busy)),
        stat("IDLE", summary.idle.to_string(), color::GREEN),
        stat("OFFLINE", offline.to_string(), alert(offline)),
    ]
}

/// `"macOS 2/2"` / `"Linux 1/2"` / `"Windows 0/0"` — the three tracked
/// platforms, always, even at zero.
///
/// This used to hide a platform the org had none of, on the argument that
/// `Linux 0/0` describes nothing. That is wrong for a platform you are in the
/// middle of standing up: the chip is the tracked *slot*, and an empty one says
/// "still nothing here", which is precisely the thing being watched. A chip
/// that only exists once it is non-zero cannot report the zero you are waiting
/// to see change.
///
/// `Other` keeps the old conditional. It is the untracked remainder rather than
/// a slot anyone is filling, so an `Other 0/0` really would be furniture — but
/// a non-zero one has to appear, or a runner on something we do not name would
/// count toward the total with no chip accounting for it.
fn os_chips(summary: RunnerSummary) -> Vec<Value> {
    let chip =
        |label: &str, online: usize, total: usize| json!(format!("{label} {online}/{total}"));
    let mut chips = vec![
        chip("macOS", summary.macos_online, summary.macos_total),
        chip("Linux", summary.linux_online, summary.linux_total),
        chip("Windows", summary.windows_online, summary.windows_total),
    ];
    if summary.other_total > 0 {
        chips.push(chip("Other", summary.other_online, summary.other_total));
    }
    chips
}

/// One runner row — registered, or remembered and currently absent.
///
/// Every row carries its org: the Forget command is org-qualified (a name two
/// orgs share must only be forgotten where the operator clicked), so the org
/// is data on every row while `showOrgTags` decides whether it is *painted*.
fn runner_row(
    org: &str,
    row: &GhRunnerDisplayRow,
    group_labels: &[String],
    split: &BTreeSet<String>,
) -> Value {
    let attention = match row {
        GhRunnerDisplayRow::Registered(_) => false,
        GhRunnerDisplayRow::Absent(absence) => {
            matches!(absence.state, PresenceState::Missing { .. })
        }
    };
    let (kind, status, tint) = match row {
        GhRunnerDisplayRow::Registered(runner) => (
            "registered",
            runner.state.label().to_owned(),
            runner_color(runner.state),
        ),
        GhRunnerDisplayRow::Absent(absence) => (
            "absent",
            // `Present` has no label and cannot occur here (an absence is
            // absent by construction), but the em dash is what renders if it
            // ever does — never a fabricated state word.
            github::presence::label(absence.state).unwrap_or_else(|| "—".to_owned()),
            presence_color(absence.state),
        ),
    };
    let mut value = json!({
        "kind": kind,
        "architecture": match row {
            GhRunnerDisplayRow::Registered(r) => &r.architecture,
            GhRunnerDisplayRow::Absent(r) => &r.architecture,
        },
        "runnerState": match row {
            GhRunnerDisplayRow::Registered(r) => r.state.label(),
            GhRunnerDisplayRow::Absent(r) => match r.state {
                PresenceState::Recycling { .. } => "recycling",
                PresenceState::Missing { .. } => "missing",
                PresenceState::Present => "unknown",
            },
        },
        "org": org,
        "attention": attention,
        "name": row.name(),
        "os": row.os().label().to_uppercase(),
        "dotColor": color::hex(tint),
        "status": status,
        "statusColor": color::hex(tint),
        // Every row, registered or absent, reserves the same slot — that is
        // what keeps the OS chips in one column while one runner recycles.
        "statusWidth": RUNNER_STATUS_W,
    });
    // The row's group is decided here, once; every view that groups or
    // filters runners reads these fields rather than re-deriving them.
    let labels = row.labels();
    let group = viewmodel::dashboard::runner_group(
        value["os"].as_str().unwrap_or("Unknown OS"),
        row.architecture(),
        labels,
        group_labels,
        split,
    );
    value["groupId"] = json!(group.id);
    value["groupLabel"] = json!(group.label);
    value["groupRank"] = json!(group.rank);
    value["groupMatch"] = json!(group.matched);
    value["groupSplit"] = json!(group.split);
    // `null`, never `[]`, for labels nobody recorded: "carries none" is a
    // claim, and a roster entry from before labels were stored cannot make it.
    value["labels"] = json!(labels);
    value["labelChips"] = viewmodel::dashboard::label_chips(labels, group.matched.as_deref());
    value["labelsText"] = json!(labels.map_or_else(
        || viewmodel::dashboard::LABELS_NOT_RECORDED.to_owned(),
        |labels| labels.join(", ")
    ));
    value["platform"] = json!(format!(
        "{} · {}",
        value["os"].as_str().unwrap_or("Unknown OS"),
        value["architecture"]
            .as_str()
            .unwrap_or("Unknown architecture")
    ));
    value
}

fn runner_color(state: RunnerState) -> u32 {
    match state {
        RunnerState::Idle => color::GREEN,
        RunnerState::Busy => color::AMBER,
        RunnerState::Offline => color::MUTED,
    }
}

/// Amber while recycling (normal ephemeral churn), red once past grace.
fn presence_color(state: PresenceState) -> u32 {
    match state {
        PresenceState::Present => color::GREEN,
        PresenceState::Recycling { .. } => color::AMBER,
        PresenceState::Missing { .. } => color::RED,
    }
}

// MARK: - Roster persistence bridge

/// Stored records to the roster `crates/github` works in.
///
/// An entry whose `last_seen` cannot be represented as a timestamp is dropped
/// rather than clamped: a date we cannot read is a clock we cannot age, and a
/// forgotten runner is re-learned on the very next fetch while a mis-dated one
/// would sit in the panel claiming a nonsense absence.
#[must_use]
pub fn roster_from_records(records: &[RunnerRosterRecord]) -> Vec<RunnerRosterEntry> {
    records
        .iter()
        .filter_map(|record| {
            let last_seen = i64::try_from(record.last_seen)
                .ok()
                .and_then(|secs| DateTime::from_timestamp(secs, 0))?;
            Some(RunnerRosterEntry {
                architecture: record.architecture.clone(),
                labels: record.labels.clone(),
                name: record.name.clone(),
                os: github::RunnerOs::from_raw(&record.os),
                last_seen,
            })
        })
        .collect()
}

/// One org's slice of the stored roster, in the form `crates/github` works
/// in. The filter is what keeps the roster arithmetic org-blind: feeding org
/// A's fetch a merged roster would mark every org-B runner absent on org A's
/// success. A record still carrying the pre-v3 `""` org matches no selected
/// org and is dropped on read — defensively, since a completed migration
/// stamps them all.
#[must_use]
pub fn roster_for_org(records: &[RunnerRosterRecord], org: &str) -> Vec<RunnerRosterEntry> {
    let owned: Vec<RunnerRosterRecord> = records
        .iter()
        .filter(|record| record.org == org)
        .cloned()
        .collect();
    roster_from_records(&owned)
}

/// The roster back to stored records, each stamped with the org it was
/// fetched from.
#[must_use]
pub fn roster_to_records(entries: &[RunnerRosterEntry], org: &str) -> Vec<RunnerRosterRecord> {
    entries
        .iter()
        .map(|entry| RunnerRosterRecord {
            architecture: entry.architecture.clone(),
            labels: entry.labels.clone(),
            name: entry.name.clone(),
            os: entry.os.as_raw().to_owned(),
            // Pre-epoch is not a time a runner was seen; 0 is the honest floor.
            last_seen: u64::try_from(entry.last_seen.timestamp()).unwrap_or(0),
            org: org.to_owned(),
        })
        .collect()
}

/// One org's stored roster minus one name — the right-click "Forget", bridged
/// to the record form the store holds. The caller replaces that org's records
/// via `Store::set_runner_roster_for_org`, which is what leaves every other
/// org's memory untouched.
///
/// Round-trips through the entry form so [`roster::forget`] stays the single
/// author of the rule. The round trip drops undatable records as a side
/// effect, exactly as every poll pass already does on its own read.
#[must_use]
pub fn forget_runner_record(
    records: &[RunnerRosterRecord],
    org: &str,
    name: &str,
) -> Vec<RunnerRosterRecord> {
    roster_to_records(&roster::forget(&roster_for_org(records, org), name), org)
}

// MARK: - Fixtures

/// A populated state for the offline fixtures the Playwright suite renders
/// against (`--dump-repos` / `--dump-runners`) and for the tests below.
///
/// Hand-built rather than fetched, and at a **fixed** `now`, so it is
/// byte-stable across regenerations and covers every state a live org will not
/// reliably produce on demand: a repo parked at an approval gate, one whose
/// runs could not be read, a repo missing from disk, a genuine zero beside an
/// unknown, a busy runner, an offline one, and remembered runners in both
/// absence states.
#[must_use]
pub fn fixture_state(now: DateTime<Utc>) -> GitHubState {
    use github::runners::RunnerOs;
    use github::workflows::WorkflowRun;

    let run = |id, name, status, conclusion, minutes_ago| {
        fixture_run(now, id, name, status, conclusion, minutes_ago)
    };
    let health = |slug: &str, runs: &[WorkflowRun], counts: github::workflows::RepoCounts| {
        github::workflows::health(slug, runs, None, counts, now)
    };
    let counts = fixture_counts;

    let mut state = GitHubState::new();
    state.apply_repos(vec![
        // Green, and a genuine zero on every count.
        health(
            "acme/widget",
            &[run(1, "CI", "completed", Some("success"), 30)],
            counts(Some(12), Some(4), Some(0), Some(0), Some(0)),
        ),
        // A build in flight: amber dot, amber JOBS, an elapsed LONGEST.
        health(
            "acme/pipe-fitting",
            &[run(2, "CI", "in_progress", None, 95)],
            counts(Some(3), Some(9), Some(2), Some(1), Some(3)),
        ),
        // Parked at an approval gate: the blinking dot. Exactly one issue
        // and one PR — the singular words the dashboard strip prints, and
        // the row that proves a shorter word does not move the next number.
        health(
            "acme/flywheel",
            &[run(3, "Release", "waiting", None, 6)],
            counts(Some(2), Some(2), Some(1), Some(0), Some(0)),
        ),
        // Red, and its side counts came back while its runs failed.
        health(
            "acme/gadget",
            &[run(4, "CI", "completed", Some("failure"), 12)],
            counts(Some(41), Some(23), Some(5), Some(3), Some(6)),
        ),
        // The PAT could read the runs but not the Issues/PRs/Projects
        // permissions: every side count is an em dash while the repo stays
        // green.
        health(
            "acme/cogwheel",
            &[run(5, "CI", "completed", Some("success"), 240)],
            counts(None, None, None, None, None),
        ),
        // The runs themselves could not be fetched: muted dot, all em dashes.
        RepoWorkflowHealth::unreachable_because(
            "acme/toolkit",
            github::GitHubError::HttpStatus(403).user_message(),
        ),
    ]);
    // Four of the six repos are checked out here; `platform` and `cogwheel`
    // are not, so their LOCAL/WT cells are em dashes rather than zeroes.
    state.apply_local(BTreeMap::from([
        (
            // Keyed by the *normalised short name*, so this has to track the
            // slug above it — a stale key here joins nothing and the LOCAL/WT
            // cells quietly become em dashes the test was not asserting.
            "widget".to_owned(),
            LocalRepoCounts {
                local_branches: Some(7),
                worktrees: Some(3),
            },
        ),
        (
            "pipefitting".to_owned(),
            LocalRepoCounts {
                local_branches: Some(2),
                worktrees: Some(1),
            },
        ),
        (
            "flywheel".to_owned(),
            LocalRepoCounts {
                local_branches: Some(1),
                worktrees: Some(1),
            },
        ),
        (
            "gadget".to_owned(),
            LocalRepoCounts {
                local_branches: Some(0),
                worktrees: Some(1),
            },
        ),
    ]));

    let runner = fixture_runner;
    // Two custom labels beside GitHub's own: what "Seen on your runners"
    // offers, and what a Labels chip shows undimmed.
    let tagged = |mut runner: GhRunner, label: &str| {
        runner
            .labels
            .get_or_insert_with(Vec::new)
            .push(label.to_owned());
        runner
    };
    let registered = [
        tagged(
            runner(1, "mac-s1", RunnerOs::MacOs, RunnerState::Busy),
            "xcode-16",
        ),
        runner(2, "mac-s2", RunnerOs::MacOs, RunnerState::Idle),
        tagged(
            runner(3, "ubu-01", RunnerOs::Linux, RunnerState::Idle),
            "gpu",
        ),
        runner(4, "ubu-spare", RunnerOs::Linux, RunnerState::Offline),
    ];
    // Two remembered names that are not registered right now: one inside the
    // 300s grace (amber "recycling"), one past it (red "missing").
    let roster = [
        RunnerRosterEntry {
            architecture: Some("ARM64".into()),
            labels: None,
            name: "mac-s3".to_owned(),
            os: RunnerOs::MacOs,
            last_seen: now - chrono::TimeDelta::seconds(40),
        },
        RunnerRosterEntry {
            architecture: Some("ARM64".into()),
            labels: None,
            name: "ubu-1".to_owned(),
            os: RunnerOs::Linux,
            last_seen: now - chrono::TimeDelta::seconds(720),
        },
    ];
    let update = roster::apply_fetch(
        &roster,
        &registered,
        now,
        github::presence::DEFAULT_GRACE_SECS,
    );
    state.apply_runner_selection(&[("acme".to_owned(), "GitHub".to_owned())]);
    state.apply_org_runners("acme", &update, u64::try_from(now.timestamp()).unwrap_or(0));
    // The resting availability verdict. Seeded so the dumped fixture shows the
    // chip a healthy cockpit actually renders — without it every fixture would
    // carry the muted "GH ?" of a statuspage nobody read, and the Playwright
    // suite would be asserting the one state that is least representative.
    state.apply_service_status(servicestatus::ServiceStatus {
        component: Some(servicestatus::ComponentStatus::Operational),
        incident: None,
    });
    state
}

/// The marketing counterpart of [`fixture_state`] (`--dump-repos --showcase`,
/// `--dump-runners --showcase`): the screenshots on solador.app and in the
/// README.
///
/// [`fixture_state`] is built to exercise every failure the panels render, which
/// is what a test wants and the opposite of what a picture of the product should
/// say. This one is a working morning with **exactly one tile out of true** —
/// `acme/gadget`'s CI failed — because noticing the one thing that is not right
/// is the whole pitch. `main.rs`'s showcase test holds it to that: one attention
/// source on the whole dashboard, and it is this repo.
///
/// Nothing amber either, since amber is the eye's second stop: no build in
/// flight, no approval gate, only idle runners and no remembered absences.
/// `acme/cogwheel` keeps its unknown side counts, which stay green — the real
/// picture of an em dash that is not a zero.
#[must_use]
pub fn showcase_state(now: DateTime<Utc>) -> GitHubState {
    use github::runners::RunnerOs;

    let health = |slug: &str, id, conclusion, minutes_ago, counts| {
        let run = fixture_run(now, id, "CI", "completed", Some(conclusion), minutes_ago);
        github::workflows::health(slug, &[run], None, counts, now)
    };
    let counts = |branches, issues_incl_prs, prs, dependabot, ready| {
        fixture_counts(
            Some(branches),
            Some(issues_incl_prs),
            Some(prs),
            Some(dependabot),
            Some(ready),
        )
    };

    let mut state = GitHubState::new();
    state.apply_repos(vec![
        health("acme/widget", 1, "success", 30, counts(12, 4, 1, 1, 2)),
        // A second owner, so the showcase shows the grouping it is a picture
        // of. Green, so `acme/gadget` stays the one tile out of true.
        health("globex/flywheel", 2, "success", 55, counts(5, 7, 2, 1, 3)),
        // The one tile out of true.
        health("acme/gadget", 3, "failure", 12, counts(9, 11, 3, 2, 4)),
        health(
            "globex/pipe-fitting",
            4,
            "success",
            140,
            counts(3, 2, 0, 0, 1),
        ),
        // Runs readable, side counts not: em dashes on a green row.
        health(
            "acme/cogwheel",
            5,
            "success",
            240,
            fixture_counts(None, None, None, None, None),
        ),
    ]);
    state.apply_local(BTreeMap::from([
        (
            "widget".to_owned(),
            LocalRepoCounts {
                local_branches: Some(4),
                worktrees: Some(2),
            },
        ),
        (
            "gadget".to_owned(),
            LocalRepoCounts {
                local_branches: Some(2),
                worktrees: Some(1),
            },
        ),
    ]));

    let registered = [
        fixture_runner(1, "mac-s1", RunnerOs::MacOs, RunnerState::Idle),
        fixture_runner(2, "mac-s2", RunnerOs::MacOs, RunnerState::Idle),
        fixture_runner(3, "ubu-01", RunnerOs::Linux, RunnerState::Idle),
    ];
    let update = roster::apply_fetch(&[], &registered, now, github::presence::DEFAULT_GRACE_SECS);
    state.apply_runner_selection(&[("acme".to_owned(), "GitHub".to_owned())]);
    state.apply_org_runners("acme", &update, u64::try_from(now.timestamp()).unwrap_or(0));
    state.apply_service_status(servicestatus::ServiceStatus {
        component: Some(servicestatus::ComponentStatus::Operational),
        incident: None,
    });
    state
}

/// Three owners of uneven sizes — 4, 2 and 18 repos — the picture Cards'
/// packing is built for: two small owners share a row, and the big one spans
/// the width and splits its rows into columns. Every name is made up.
#[must_use]
pub fn owners_fixture_state(now: DateTime<Utc>) -> GitHubState {
    let health = |slug: &str, id, conclusion: &str, status: &str, counts| {
        let conclusion = (status == "completed").then_some(conclusion);
        let run = fixture_run(now, id, "CI", status, conclusion, 30);
        github::workflows::health(slug, &[run], None, counts, now)
    };
    let counts = |issues: u32, prs: u32, dependabot: u32| {
        fixture_counts(
            Some(4),
            Some(issues + prs),
            Some(prs),
            Some(dependabot),
            Some(1),
        )
    };
    let mut repos = vec![
        health("acme/widget", 1, "success", "completed", counts(2, 0, 0)),
        health("acme/gadget", 2, "success", "completed", counts(4, 2, 2)),
        health(
            "acme/pipe-fitting",
            3,
            "success",
            "completed",
            counts(3, 4, 2),
        ),
        health("acme/cogwheel", 4, "", "in_progress", counts(8, 3, 1)),
        health("jdoe/dotfiles", 5, "success", "completed", counts(1, 1, 1)),
        health("jdoe/homelab", 6, "success", "completed", counts(2, 0, 0)),
    ];
    let globex = [
        "anvil", "beacon", "bellows", "caliper", "derrick", "gantry", "gimbal", "hopper", "keel",
        "lathe", "mandrel", "piston", "quarry", "ratchet", "sprocket", "trestle", "turbine",
        "winch",
    ];
    for (i, name) in globex.iter().enumerate() {
        let n = u32::try_from(i).unwrap_or(0);
        let id = 10 + i64::from(n);
        let slug = format!("globex/{name}");
        repos.push(if *name == "caliper" {
            health(&slug, id, "failure", "completed", counts(12, 5, 3))
        } else if *name == "derrick" {
            health(&slug, id, "", "in_progress", counts(5, 2, 1))
        } else {
            health(
                &slug,
                id,
                "success",
                "completed",
                counts(2 + n % 7, 1 + n % 3, n % 3),
            )
        });
    }
    let mut state = GitHubState::new();
    state.apply_repos(repos);
    state
}

/// One `main`-branch push run for the fixtures, `minutes_ago` before `now`.
fn fixture_run(
    now: DateTime<Utc>,
    id: i64,
    name: &str,
    status: &str,
    conclusion: Option<&str>,
    minutes_ago: i64,
) -> github::workflows::WorkflowRun {
    github::workflows::WorkflowRun {
        id,
        name: name.to_owned(),
        event: "push".to_owned(),
        status: status.to_owned(),
        html_url: format!("https://github.com/acme/x/actions/runs/{id}"),
        created_at: (now - chrono::TimeDelta::minutes(minutes_ago)).to_rfc3339(),
        head_branch: Some("main".to_owned()),
        conclusion: conclusion.map(ToOwned::to_owned),
        run_started_at: None,
        display_title: Some("a commit".to_owned()),
    }
}

/// One owner spelled two ways, `Acme/anvil` and `acme/zephyr`, the second
/// with more issues: slugs are stored as typed, so a repo added by name can
/// differ in case from one discovery listed. Every name is made up.
#[cfg(test)]
pub(crate) fn mixed_case_owner_state(now: DateTime<Utc>) -> GitHubState {
    let health = |slug: &str, id, issues: u32| {
        let run = fixture_run(now, id, "CI", "completed", Some("success"), 30);
        let counts = fixture_counts(Some(1), Some(issues), Some(0), Some(0), Some(0));
        github::workflows::health(slug, &[run], None, counts, now)
    };
    let mut state = GitHubState::new();
    state.apply_repos(vec![
        health("Acme/anvil", 1, 1),
        health("acme/zephyr", 2, 9),
    ]);
    state
}

fn fixture_counts(
    branches: Option<u32>,
    issues_incl_prs: Option<u32>,
    prs: Option<u32>,
    dependabot: Option<u32>,
    ready: Option<u32>,
) -> github::workflows::RepoCounts {
    github::workflows::RepoCounts {
        remote_branches: branches,
        open_issues_including_prs: issues_incl_prs,
        open_pull_requests: prs,
        open_dependabot_prs: dependabot,
        ready_issues: ready,
        ready_error: None,
    }
}

/// The group label the runner fixtures list. No fixture runner carries it, so
/// it shows its count line ("no runner carries this label") without splitting
/// a group the suite's assertions name.
pub const FIXTURE_GROUP_LABEL: &str = "runner-large";

fn fixture_runner(
    id: i64,
    name: &str,
    os: github::runners::RunnerOs,
    state: RunnerState,
) -> GhRunner {
    GhRunner {
        architecture: Some("ARM64".into()),
        // The labels GitHub assigns every self-hosted runner.
        labels: Some(vec![
            "self-hosted".into(),
            os.label().into(),
            "ARM64".into(),
        ]),
        id,
        name: name.to_owned(),
        os,
        state,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;
    use github::runners::RunnerOs;
    use github::workflows::{RepoCounts, WorkflowRun};

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).expect("valid timestamp")
    }

    fn now_unix() -> u64 {
        u64::try_from(now().timestamp()).expect("post-epoch")
    }

    /// Every synthetic run decodes from JSON, so the DTO is on the path of
    /// every assertion below rather than being bypassed by a struct literal.
    fn run(status: &str, conclusion: Option<&str>, minutes_ago: i64) -> WorkflowRun {
        serde_json::from_value(json!({
            "id": 1,
            "name": "CI",
            "event": "push",
            "status": status,
            "conclusion": conclusion,
            "head_branch": "main",
            "html_url": "https://github.com/o/r/actions/runs/1",
            "created_at": (now() - TimeDelta::minutes(minutes_ago)).to_rfc3339(),
        }))
        .expect("fixture-shaped run")
    }

    fn health_of(slug: &str, runs: &[WorkflowRun], counts: RepoCounts) -> RepoWorkflowHealth {
        github::workflows::health(slug, runs, None, counts, now())
    }

    fn ready(health: Vec<RepoWorkflowHealth>) -> GitHubState {
        let mut state = GitHubState::new();
        state.apply_repos(health);
        state
    }

    fn rows(view: &Value) -> &Vec<Value> {
        view["rows"].as_array().expect("rows array")
    }

    fn cell(row: &Value, index: usize) -> &Value {
        &row["cells"][index]
    }

    fn cell_text(row: &Value, index: usize) -> &str {
        cell(row, index)["text"].as_str().expect("cell text")
    }

    /// The single row a one-repo state renders, owned — so a test can hold it
    /// without keeping the whole payload alive alongside it.
    fn only_row(state: &GitHubState, now: DateTime<Utc>) -> Value {
        let mut rows = repos_view(state, now)["rows"]
            .as_array()
            .expect("rows array")
            .clone();
        assert_eq!(rows.len(), 1, "this helper is for one-repo states");
        rows.remove(0)
    }

    /// Every row's `name`, in render order.
    fn row_names(view: &Value) -> Vec<String> {
        rows(view)
            .iter()
            .map(|row| row["name"].as_str().expect("name").to_owned())
            .collect()
    }

    const ISSUES: usize = 0;
    const READY: usize = 1;
    const PRS: usize = 2;
    const DEP: usize = 3;
    const REMOTE: usize = 4;
    const LOCAL: usize = 5;
    const WT: usize = 6;
    const JOBS: usize = 7;
    const LONGEST: usize = 8;

    // MARK: - Repos: states

    /// The first frame, before any pass has read the credential store.
    ///
    /// This used to assert [`UNAUTHENTICATED_MESSAGE`] — the panel told an
    /// operator with a perfectly good token to go and connect one, on every
    /// launch, because `authenticated: bool` defaulted to `false` and only a
    /// *completed fetch* set it. A fresh state knows nothing about the token,
    /// and "loading…" is the only line it can support.
    #[test]
    fn the_repos_panel_says_loading_before_it_has_looked_for_a_token() {
        let view = repos_view(&GitHubState::new(), now());
        assert_eq!(view["message"]["text"], REPOS_LOADING_MESSAGE);
        assert_eq!(view["loading"], true);
        assert!(
            view["trailing"].is_null(),
            "no counts before the first pass"
        );
        assert!(view["health"].is_null());
        assert!(rows(&view).is_empty());
        // The title is `PanelKind::GhWorkflows.title()`; the id stays the one
        // every payload and DOM section has always used.
        assert_eq!(view["title"], "GitHub Repos");
        assert_eq!(view["id"], "ghWorkflows");
    }

    /// …and the setup instruction still appears for the state that earned it:
    /// a pass that read the store and found nothing.
    #[test]
    fn the_repos_panel_asks_for_a_token_once_a_pass_finds_none() {
        let mut state = GitHubState::new();
        state.apply_unauthenticated();
        let view = repos_view(&state, now());
        assert_eq!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
        assert_eq!(view["loading"], false, "we looked; this is not loading");
        assert!(view["trailing"].is_null(), "no counts without credentials");
        assert!(rows(&view).is_empty());
    }

    #[test]
    fn the_repos_panel_says_loading_between_the_token_and_the_first_fetch() {
        let mut state = GitHubState::new();
        state.apply_token_present();
        // A failing org fetch is not repo health either — the repos panel
        // stays loading through a runners-side error.
        state.apply_org_runners_error("acme", "boom");
        let view = repos_view(&state, now());
        assert_eq!(view["message"]["text"], REPOS_LOADING_MESSAGE);
        assert_eq!(view["loading"], true);
        assert!(rows(&view).is_empty());
    }

    /// The window the `Credential::Present` arm closes: a token is in hand and
    /// the fetch is still running. Reading the credential is what proves there
    /// is one — waiting for the fetch to finish is what used to make this frame
    /// indistinguishable from having no token at all.
    #[test]
    fn a_token_in_hand_reads_as_loading_for_the_whole_of_the_fetch() {
        let mut state = GitHubState::new();
        state.apply_token_present();
        for view in [
            repos_view(&state, now()),
            runners_view(&state, &[], now_unix()),
        ] {
            assert_ne!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
            assert_eq!(view["loading"], true);
        }
    }

    /// …and the state one step past that: the fetch finished, and there was
    /// nothing to fetch. A token is in hand, so the connect line would be a
    /// lie; the pass is done, so "loading…" would be one too. Without a line
    /// of its own this rendered as a table with no rows — an empty panel that
    /// looks identical to a healthy one, which is the failure this codebase
    /// rejects wherever else it appears.
    #[test]
    fn a_finished_pass_with_no_tracked_repos_asks_for_a_repo() {
        let mut state = GitHubState::new();
        state.apply_token_present();
        state.apply_repos(Vec::new());
        let view = repos_view(&state, now());
        assert_eq!(view["message"]["text"], NO_REPOS_MESSAGE);
        assert_eq!(view["loading"], false, "the pass finished; not loading");
        assert!(view["trailing"].is_null(), "no counts to summarise");
        assert!(view["health"].is_null());
        assert!(rows(&view).is_empty());
    }

    /// Clearing the token must not leave the last-known table on screen
    /// claiming knowledge the app no longer has.
    #[test]
    fn clearing_the_token_drops_back_to_the_connect_message() {
        let mut state = ready(vec![health_of("o/r", &[], RepoCounts::default())]);
        assert!(!rows(&repos_view(&state, now())).is_empty());
        state.apply_unauthenticated();
        assert_eq!(
            repos_view(&state, now())["message"]["text"],
            UNAUTHENTICATED_MESSAGE
        );
    }

    /// …and the case that is *not* that one: a credential store that would not
    /// answer is not a cleared token, so the panel must not print the line that
    /// tells the operator to go and configure what they already configured.
    #[test]
    fn an_unreadable_credential_store_names_the_store_instead_of_asking_for_a_token() {
        let mut state = ready(vec![health_of("o/r", &[], RepoCounts::default())]);
        state.apply_credential_unreadable(crate::CREDENTIAL_UNREADABLE_MESSAGE);
        let view = repos_view(&state, now());
        assert_eq!(
            view["message"]["text"],
            crate::CREDENTIAL_UNREADABLE_MESSAGE
        );
        assert_ne!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
    }

    /// The retention half: nothing fetched is dropped, so the moment a pass
    /// reads the credential again the table is the one that was already there.
    /// After `apply_unauthenticated` the same sequence would render "loading…"
    /// over an empty panel instead.
    #[test]
    fn an_unreadable_credential_store_keeps_the_repo_table() {
        let mut state = ready(vec![health_of("o/r", &[], RepoCounts::default())]);
        state.apply_credential_unreadable(crate::CREDENTIAL_UNREADABLE_MESSAGE);
        // The next pass reads the token fine; only its runners fetch fails.
        state.apply_token_present();
        state.apply_org_runners_error("acme", RUNNERS_ERROR_MESSAGE);
        let view = repos_view(&state, now());
        assert!(
            view["message"].is_null(),
            "a readable store must not leave the reason behind"
        );
        assert_eq!(row_names(&view), vec!["r".to_owned()]);
    }

    // MARK: - Repos: the row's tap target

    /// Character-for-character parity with `GHWorkflowsPanel.openActions(_:)`.
    #[test]
    fn a_row_carries_the_original_tap_target() {
        let state = ready(vec![health_of("acme/widget", &[], RepoCounts::default())]);
        let row = only_row(&state, now());
        assert_eq!(row["url"], "https://github.com/acme/widget/actions");
        assert_eq!(row["linkLabel"], "Open acme/widget on GitHub Actions");
    }

    /// Not being able to read a repo's runs is exactly when you want to go and
    /// look at them, so the unreachable row is clickable too.
    #[test]
    fn an_unreachable_row_is_still_clickable() {
        let state = ready(vec![RepoWorkflowHealth::unreachable("acme/toolkit")]);
        assert_eq!(
            only_row(&state, now())["url"],
            "https://github.com/acme/toolkit/actions"
        );
    }

    /// The security half of tap-to-open, and the closest thing to an automated
    /// check the ACL has (#123 still owns the IPC boundary itself).
    ///
    /// Reads the **real** `capabilities/default.json`, rebuilds the granted
    /// glob with the same `glob::Pattern` the plugin uses, and asserts it both
    /// admits every URL [`actions_url`] and [`run_url`] can produce and refuses
    /// everything else — including the About links, which the webview's scope
    /// still refuses and which open from Rust through `open_about_link` instead
    /// (#870).
    /// Widening the scope in that file breaks this test, which is the point.
    #[test]
    fn actions_url_is_the_only_shape_the_granted_scope_admits() {
        const CAPABILITY: &str = include_str!("../../capabilities/default.json");
        let capability: Value = serde_json::from_str(CAPABILITY).expect("valid capability JSON");
        let permissions = capability["permissions"]
            .as_array()
            .expect("permissions array");

        // One grant, and it is the opener's. A second entry here is a widening
        // that has to be argued for in app/README.md first.
        assert_eq!(
            permissions.len(),
            1,
            "the ACL grants exactly one permission"
        );
        assert_eq!(permissions[0]["identifier"], "opener:allow-open-url");

        let allow = permissions[0]["allow"].as_array().expect("allow array");
        // Two shapes, one per function of ours that composes a URL: the Actions
        // page and a single run (#541). A third entry is a widening that has to
        // be argued for in app/README.md first.
        assert_eq!(allow.len(), 2, "two URL shapes: actions_url and run_url");
        // No `app` key: the entries keep `Application::Default`, so the webview
        // cannot name *which* program opens the URL either.
        assert!(
            allow.iter().all(|entry| entry.get("app").is_none()),
            "the scope must not let the caller pick an application"
        );
        let patterns: Vec<glob::Pattern> = allow
            .iter()
            .map(|entry| {
                glob::Pattern::new(entry["url"].as_str().expect("scope url")).expect("valid glob")
            })
            .collect();
        let admitted = |url: &str| patterns.iter().any(|p| p.matches(url));

        for slug in [
            "acme/widget",
            "acme/pipe-fitting",
            "o/r",
            "some-org/some.repo",
        ] {
            let url = actions_url(slug);
            assert!(admitted(&url), "the scope must admit {url}");
            for run_id in [1, 25_000_000_000] {
                let url = run_url(slug, run_id);
                assert!(admitted(&url), "the scope must admit {url}");
            }
        }

        for refused in [
            // The About tab's links: the webview's scope still refuses them. They
            // open from Rust through `open_about_link` instead (#870).
            "https://github.com/acme/widget",
            "https://github.com/acme/widget/issues",
            "https://github.com/settings/tokens",
            // Anywhere else at all.
            "https://evil.example/actions",
            "http://github.com/o/r/actions",
            "https://github.com.evil.example/o/r/actions",
            "file:///etc/passwd",
            "javascript:alert(1)",
            // A run-shaped URL on another host, and one over http://.
            "https://evil.example/o/r/actions/runs/1",
            "https://github.com.evil.example/o/r/actions/runs/1",
            "http://github.com/o/r/actions/runs/1",
            // Neighbours of the run page that are not it.
            "https://github.com/o/r/actions/workflows/ci.yml",
            "https://github.com/o/r/actions/runs",
            "https://github.com/o/r/pull/1",
        ] {
            assert!(!admitted(refused), "the scope must refuse {refused}");
        }
    }

    /// A run parked at a gate reads `Waiting`, and its click target is Rust's:
    /// the run page for one, the Actions page for several, nothing otherwise.
    #[test]
    fn a_waiting_row_carries_its_own_click_target() {
        let waiting = |id: i64| -> WorkflowRun {
            serde_json::from_value(json!({
                "id": id, "name": "Deploy", "event": "push", "status": "waiting",
                "conclusion": null, "head_branch": "main",
                "html_url": "https://evil.example/not-ours",
                "created_at": now().to_rfc3339(),
            }))
            .expect("waiting run")
        };
        let one = only_row(
            &ready(vec![health_of(
                "acme/widget",
                &[waiting(42)],
                RepoCounts::default(),
            )]),
            now(),
        );
        assert_eq!(one["statusLabel"], "Waiting");
        assert_eq!(one["blinking"], true);
        assert_eq!(
            one["approvalUrl"],
            "https://github.com/acme/widget/actions/runs/42"
        );
        // The Detail views' url is unchanged.
        assert_eq!(one["url"], "https://github.com/acme/widget/actions");

        let two = only_row(
            &ready(vec![health_of(
                "acme/widget",
                &[waiting(42), waiting(43)],
                RepoCounts::default(),
            )]),
            now(),
        );
        assert_eq!(two["approvalUrl"], "https://github.com/acme/widget/actions");

        for (want, health) in [
            (
                "Running",
                health_of("o/r", &[run("in_progress", None, 5)], RepoCounts::default()),
            ),
            (
                "Healthy",
                health_of(
                    "o/r",
                    &[run("completed", Some("success"), 5)],
                    RepoCounts::default(),
                ),
            ),
            ("Unreadable", RepoWorkflowHealth::unreachable("o/r")),
            // A stuck run outranks a parked one: the repo stays red and opens
            // Detail. (An earlier failure does not: see
            // `an_approval_gate_outranks_an_earlier_failure`.)
            (
                "Failed",
                health_of(
                    "o/r",
                    &[
                        run("queued", None, 120),
                        serde_json::from_value(json!({
                            "id": 7, "name": "Deploy", "event": "pull_request",
                            "status": "waiting", "conclusion": null,
                            "head_branch": "feat/x", "html_url": "https://x",
                            "created_at": now().to_rfc3339(),
                        }))
                        .expect("waiting pr run"),
                    ],
                    RepoCounts::default(),
                ),
            ),
        ] {
            let row = only_row(&ready(vec![health]), now());
            assert!(row["approvalUrl"].is_null(), "{row}");
            assert_eq!(row["statusLabel"], want, "{row}");
        }
    }

    // MARK: - Repos: the "—" vs dimmed-0 rule

    /// The load-bearing distinction on every count cell. An unknown is a muted
    /// em dash; a real zero is a dimmed zero; a real number is ink.
    #[test]
    fn unknown_renders_an_em_dash_and_a_real_zero_renders_a_dimmed_zero() {
        let state = ready(vec![health_of(
            "acme/gadget",
            &[],
            RepoCounts {
                remote_branches: Some(0),
                open_issues_including_prs: None,
                open_pull_requests: None,
                open_dependabot_prs: None,
                ready_issues: None,
                ready_error: None,
            },
        )]);
        let view = repos_view(&state, now());
        let row = &rows(&view)[0];

        assert_eq!(cell_text(row, ISSUES), "—", "a failed fetch is not zero");
        assert_eq!(cell(row, ISSUES)["color"], color::hex(color::MUTED));
        assert_eq!(
            cell_text(row, READY),
            "—",
            "no Projects permission is not an empty column"
        );
        assert_eq!(cell_text(row, PRS), "—");
        assert!(
            cell(row, PRS)["title"].is_null(),
            "no tooltip over an unknown"
        );
        assert_eq!(row["dependabotPrs"], "—");

        assert_eq!(cell_text(row, REMOTE), "0", "a genuine zero survives");
        assert_eq!(
            cell(row, REMOTE)["color"],
            color::hex(color::MUTED),
            "a real zero dims so a non-zero pops"
        );

        // Not checked out here: local counts are unknown, never zero.
        assert_eq!(cell_text(row, LOCAL), "—");
        assert_eq!(cell_text(row, WT), "—");
    }

    #[test]
    fn a_non_zero_count_renders_in_ink() {
        let state = ready(vec![health_of(
            "o/gadget",
            &[],
            RepoCounts {
                remote_branches: Some(41),
                open_issues_including_prs: Some(9),
                open_pull_requests: Some(2),
                open_dependabot_prs: Some(1),
                ready_issues: None,
                ready_error: None,
            },
        )]);
        let row = &only_row(&state, now());
        assert_eq!(cell_text(row, ISSUES), "7", "9 inclusive − 2 PRs");
        assert_eq!(cell(row, ISSUES)["color"], color::hex(color::INK));
        assert_eq!(cell_text(row, PRS), "2");
        assert_eq!(cell(row, PRS)["title"], "2 open PRs · 1 from Dependabot");
        assert_eq!(row["dependabotPrs"], "1");
        assert_eq!(cell_text(row, REMOTE), "41");
    }

    /// The PRS tooltip says who opened them, in Rust's words, and says
    /// nothing at all when the walk did not answer.
    #[test]
    fn the_pull_request_tooltip_names_dependabots_share() {
        assert_eq!(
            pull_request_title(Some(7), Some(5)).as_deref(),
            Some("7 open PRs · 5 from Dependabot")
        );
        assert_eq!(
            pull_request_title(Some(1), Some(0)).as_deref(),
            Some("1 open PR · none from Dependabot")
        );
        assert_eq!(
            pull_request_title(Some(0), Some(0)).as_deref(),
            Some("0 open PRs · none from Dependabot")
        );
        assert_eq!(pull_request_title(None, None), None);
        assert_eq!(pull_request_title(Some(3), None), None);
    }

    /// READY sits between ISSUES and PRS and follows the same three-way
    /// rule: a count in ink, a genuine zero dimmed, an unknown as an em dash.
    #[test]
    fn the_ready_column_renders_a_count_a_zero_and_an_unknown_apart() {
        let with = |count: Option<u32>| {
            ready(vec![health_of(
                "o/gadget",
                &[],
                RepoCounts {
                    remote_branches: Some(1),
                    open_issues_including_prs: Some(9),
                    open_pull_requests: Some(2),
                    open_dependabot_prs: Some(0),
                    ready_issues: count,
                    ready_error: None,
                },
            )])
        };
        let row = &only_row(&with(Some(3)), now());
        assert_eq!(cell_text(row, READY), "3");
        assert_eq!(cell(row, READY)["color"], color::hex(color::INK));
        assert_eq!(cell(row, READY)["width"], READY_W);

        let row = &only_row(&with(Some(0)), now());
        assert_eq!(
            cell_text(row, READY),
            "0",
            "an empty Ready column is a real zero"
        );
        assert_eq!(cell(row, READY)["color"], color::hex(color::MUTED));

        let row = &only_row(&with(None), now());
        assert_eq!(
            cell_text(row, READY),
            "—",
            "a refused board read is unknown"
        );
        assert_eq!(cell(row, READY)["color"], color::hex(color::MUTED));
    }

    /// An unreachable repo knows nothing at all, and says so on every column
    /// rather than reporting zeroes it never read.
    #[test]
    fn an_unreachable_repo_renders_every_github_count_as_an_em_dash() {
        let state = ready(vec![RepoWorkflowHealth::unreachable("o/platform")]);
        let view = repos_view(&state, now());
        let row = &rows(&view)[0];
        for index in [ISSUES, READY, PRS, REMOTE] {
            assert_eq!(cell_text(row, index), "—", "column {index}");
        }
        assert_eq!(cell_text(row, JOBS), "0", "no runs is a real zero");
        assert_eq!(row["dotColor"], color::hex(color::MUTED));
        assert_eq!(view["trailing"], "1 unreadable");
    }

    // MARK: - Repos: the local join

    #[test]
    fn local_counts_join_by_normalized_name() {
        let mut state = ready(vec![health_of(
            "acme/fly-wheel",
            &[],
            RepoCounts::default(),
        )]);
        // The directory on disk is spelled differently from the slug — which
        // is exactly what `normalize` exists to bridge.
        state.apply_local(BTreeMap::from([(
            "flywheel".to_owned(),
            LocalRepoCounts {
                local_branches: Some(5),
                worktrees: Some(2),
            },
        )]));
        let row = &only_row(&state, now());
        assert_eq!(cell_text(row, LOCAL), "5");
        assert_eq!(cell_text(row, WT), "2");
    }

    /// A repo whose scan half-failed reports the half it knows and an em dash
    /// for the other — never a zero, and never both blanked.
    #[test]
    fn a_half_readable_repo_reports_the_half_it_knows() {
        let mut state = ready(vec![health_of("o/gadget", &[], RepoCounts::default())]);
        state.apply_local(BTreeMap::from([(
            "gadget".to_owned(),
            LocalRepoCounts {
                local_branches: Some(3),
                worktrees: None,
            },
        )]));
        let row = &only_row(&state, now());
        assert_eq!(cell_text(row, LOCAL), "3");
        assert_eq!(cell_text(row, WT), "—");
    }

    // MARK: - Repos: dot precedence

    #[test]
    fn the_status_dot_follows_the_urgency_ladder() {
        let cases = [
            (
                RepoStatus::Failed,
                health_of(
                    "o/r",
                    &[run("completed", Some("failure"), 5)],
                    RepoCounts::default(),
                ),
            ),
            (
                RepoStatus::NeedsApproval,
                health_of("o/r", &[run("waiting", None, 5)], RepoCounts::default()),
            ),
            (
                RepoStatus::Running,
                health_of("o/r", &[run("in_progress", None, 5)], RepoCounts::default()),
            ),
            (
                RepoStatus::Healthy,
                health_of(
                    "o/r",
                    &[run("completed", Some("success"), 5)],
                    RepoCounts::default(),
                ),
            ),
            (
                RepoStatus::Unreachable,
                RepoWorkflowHealth::unreachable("o/r"),
            ),
        ];
        for (want, health) in cases {
            assert_eq!(status_of(&health), want, "{health:?}");
        }
    }

    /// A run in flight outranks an earlier failure, so the dot says Running
    /// until nothing is running. The failure is not hidden — the header still
    /// counts it.
    ///
    /// The in-flight run is a merge-queue run, the shape that read Failed on a
    /// real repo while its fix was in the queue. Two push runs would not test
    /// this at all: the newer one takes the `main` slot and supersedes the
    /// older failure. A queue run takes that slot only once it succeeds.
    #[test]
    fn a_run_in_flight_outranks_an_earlier_failure() {
        let queue_run: WorkflowRun = serde_json::from_value(json!({
            "id": 2, "name": "CI", "event": "merge_group", "status": "in_progress",
            "conclusion": null, "head_branch": "gh-readonly-queue/main/pr-7-abc",
            "html_url": "https://x", "created_at": now().to_rfc3339(),
        }))
        .expect("run");
        let health = health_of(
            "o/r",
            &[run("completed", Some("failure"), 30), queue_run],
            RepoCounts::default(),
        );
        assert!(
            !health.running.is_empty(),
            "precondition: something is running"
        );
        assert!(
            health.main.as_ref().is_some_and(RunRef::is_failed),
            "precondition: main is red"
        );
        assert_eq!(status_of(&health), RepoStatus::Running);

        let state = ready(vec![health]);
        let row = &only_row(&state, now());
        assert_eq!(row["statusLabel"], "Running");
        assert_eq!(
            row["attention"], false,
            "a run in flight is not a problem yet"
        );
        assert_eq!(
            repos_view(&state, now())["trailing"],
            "1 running · 1 failed",
            "the earlier failure is still counted"
        );
    }

    /// A run parked at an approval gate outranks an earlier failure, as a
    /// running one does. Unlike Running it still needs attention, because a
    /// human must act, and the row still opens the gate.
    #[test]
    fn an_approval_gate_outranks_an_earlier_failure() {
        let parked: WorkflowRun = serde_json::from_value(json!({
            "id": 2, "name": "Release", "event": "workflow_run", "status": "waiting",
            "conclusion": null, "head_branch": "main",
            "html_url": "https://github.com/o/r/actions/runs/2",
            "created_at": now().to_rfc3339(),
        }))
        .expect("run");
        let health = health_of(
            "o/r",
            &[run("completed", Some("failure"), 30), parked],
            RepoCounts::default(),
        );
        assert!(
            health.main.as_ref().is_some_and(RunRef::is_failed),
            "precondition: main is red"
        );
        assert_eq!(status_of(&health), RepoStatus::NeedsApproval);
        let state = ready(vec![health]);
        let row = &only_row(&state, now());
        assert_eq!(row["statusLabel"], "Waiting");
        assert_eq!(row["attention"], true, "a human must act");
        assert!(row["approvalUrl"].is_string(), "{row}");
        assert_eq!(
            repos_view(&state, now())["trailing"],
            "1 needs approval · 1 failed",
            "the earlier failure is still counted"
        );
    }

    /// A stuck run is a live problem, not history, so a run in flight beside it
    /// does not turn the repo amber: nothing can tell a stuck queue to move.
    #[test]
    fn a_stuck_run_outranks_a_run_in_flight() {
        let pr_run: WorkflowRun = serde_json::from_value(json!({
            "id": 2, "name": "CI", "event": "pull_request", "status": "in_progress",
            "conclusion": null, "head_branch": "feat/x",
            "html_url": "https://x", "created_at": now().to_rfc3339(),
        }))
        .expect("run");
        let health = health_of(
            "o/r",
            &[run("queued", None, 120), pr_run],
            RepoCounts::default(),
        );
        assert!(!health.stuck.is_empty(), "precondition: a run is stuck");
        assert!(
            !health.running.is_empty(),
            "precondition: something is running"
        );
        assert_eq!(status_of(&health), RepoStatus::Failed);
    }

    /// A queued run that has gone stale is a failure, not activity — the 17h51m
    /// incident, where a blocked run sat looking like a healthy long build.
    #[test]
    fn a_stuck_run_reddens_the_repo() {
        let health = health_of("o/r", &[run("queued", None, 120)], RepoCounts::default());
        assert!(!health.stuck.is_empty());
        assert_eq!(status_of(&health), RepoStatus::Failed);
    }

    #[test]
    fn only_the_approval_gate_blinks() {
        let approval = ready(vec![health_of(
            "o/r",
            &[run("waiting", None, 5)],
            RepoCounts::default(),
        )]);
        let row = &only_row(&approval, now());
        assert_eq!(row["blinking"], true);
        assert_eq!(row["dotColor"], color::hex(color::AMBER));

        let running = ready(vec![health_of(
            "o/r",
            &[run("in_progress", None, 5)],
            RepoCounts::default(),
        )]);
        let row = &only_row(&running, now());
        assert_eq!(
            row["blinking"], false,
            "running is activity, and must not pulse for attention"
        );
        assert_eq!(row["dotColor"], color::hex(color::AMBER));
    }

    // MARK: - Repos: JOBS + LONGEST

    #[test]
    fn jobs_is_amber_when_non_zero_and_dimmed_at_zero() {
        let busy = ready(vec![health_of(
            "o/r",
            &[run("in_progress", None, 5)],
            RepoCounts::default(),
        )]);
        let row = &only_row(&busy, now());
        assert_eq!(cell_text(row, JOBS), "1");
        assert_eq!(cell(row, JOBS)["color"], color::hex(color::AMBER));

        let idle = ready(vec![health_of("o/r", &[], RepoCounts::default())]);
        let row = &only_row(&idle, now());
        assert_eq!(cell_text(row, JOBS), "0");
        assert_eq!(cell(row, JOBS)["color"], color::hex(color::MUTED));
    }

    #[test]
    fn longest_is_a_middle_dot_when_nothing_is_running() {
        let state = ready(vec![health_of("o/r", &[], RepoCounts::default())]);
        let row = &only_row(&state, now());
        assert_eq!(cell_text(row, LONGEST), "·");
        assert_eq!(cell(row, LONGEST)["color"], color::hex(color::MUTED));
    }

    /// LONGEST reports the OLDEST running run — the longest-running one, which
    /// is the one worth looking at.
    #[test]
    fn longest_reports_the_oldest_running_run_in_amber() {
        let state = ready(vec![health_of(
            "o/r",
            &[run("in_progress", None, 4), run("in_progress", None, 95)],
            RepoCounts::default(),
        )]);
        let row = &only_row(&state, now());
        assert_eq!(cell_text(row, LONGEST), "1h35m");
        assert_eq!(cell(row, LONGEST)["color"], color::hex(color::AMBER));
    }

    /// The elapsed ladder keeps minutes past the hour, unlike the panel
    /// footers' single-unit one: 3h and 3h50m are different situations.
    #[test]
    fn the_elapsed_ladder_keeps_minutes_past_the_hour() {
        assert_eq!(elapsed(0), "0s");
        assert_eq!(elapsed(45), "45s");
        assert_eq!(elapsed(59), "59s");
        assert_eq!(elapsed(60), "1m");
        assert_eq!(elapsed(3_599), "59m");
        assert_eq!(elapsed(3_600), "1h00m");
        assert_eq!(elapsed(13_020), "3h37m");
        assert_eq!(
            elapsed(90_000),
            "25h00m",
            "no day unit — hours keep climbing"
        );
        // A clock skew must not format as a negative age.
        assert_eq!(elapsed(-30), "0s");
    }

    /// The column advances between fetches: the same state rendered a minute
    /// later says a minute more.
    #[test]
    fn longest_advances_with_render_time_rather_than_freezing_at_the_fetch() {
        let state = ready(vec![health_of(
            "o/r",
            &[run("in_progress", None, 1)],
            RepoCounts::default(),
        )]);
        assert_eq!(
            cell_text(&rows(&repos_view(&state, now()))[0], LONGEST),
            "1m"
        );
        let later = now() + TimeDelta::minutes(5);
        assert_eq!(
            cell_text(&rows(&repos_view(&state, later))[0], LONGEST),
            "6m"
        );
    }

    // MARK: - Repos: trailing + health line

    #[test]
    fn the_trailing_label_orders_problems_by_urgency() {
        let state = ready(vec![
            health_of("o/a", &[run("waiting", None, 5)], RepoCounts::default()),
            health_of("o/b", &[run("queued", None, 120)], RepoCounts::default()),
            health_of("o/c", &[run("in_progress", None, 5)], RepoCounts::default()),
            health_of(
                "o/d",
                &[run("completed", Some("failure"), 5)],
                RepoCounts::default(),
            ),
            RepoWorkflowHealth::unreachable("o/e"),
        ]);
        assert_eq!(
            repos_view(&state, now())["trailing"],
            "1 needs approval · 1 stuck · 1 running · 1 failed · 1 unreadable"
        );
    }

    #[test]
    fn a_quiet_portfolio_says_all_green() {
        let state = ready(vec![health_of(
            "o/r",
            &[run("completed", Some("success"), 5)],
            RepoCounts::default(),
        )]);
        let view = repos_view(&state, now());
        assert_eq!(view["trailing"], "all green");
        assert_eq!(view["health"]["text"], "✓ all 1 healthy");
        assert_eq!(view["health"]["color"], color::hex(color::GREEN));
    }

    /// A repo with a build in flight is still healthy — the fraction must not
    /// imply a problem just because something is running.
    #[test]
    fn a_running_repo_still_counts_healthy() {
        let state = ready(vec![
            health_of("o/a", &[run("in_progress", None, 5)], RepoCounts::default()),
            health_of(
                "o/b",
                &[run("completed", Some("success"), 5)],
                RepoCounts::default(),
            ),
        ]);
        let view = repos_view(&state, now());
        assert_eq!(view["health"]["text"], "✓ all 2 healthy");
        assert_eq!(view["trailing"], "1 running");
    }

    #[test]
    fn the_health_line_becomes_a_fraction_once_something_is_wrong() {
        let state = ready(vec![
            health_of(
                "o/a",
                &[run("completed", Some("failure"), 5)],
                RepoCounts::default(),
            ),
            health_of(
                "o/b",
                &[run("completed", Some("success"), 5)],
                RepoCounts::default(),
            ),
            RepoWorkflowHealth::unreachable("o/c"),
        ]);
        assert_eq!(repos_view(&state, now())["health"]["text"], "✓ 1/3 healthy");
    }

    /// Failed *slots*, not failed repos: two broken things to fix is "2 failed"
    /// even when they are on one repo.
    #[test]
    fn a_repo_failing_on_both_main_and_its_last_pr_counts_twice() {
        let pr_run: WorkflowRun = serde_json::from_value(json!({
            "id": 2, "name": "CI", "event": "pull_request", "status": "completed",
            "conclusion": "failure", "head_branch": "feat/x",
            "html_url": "https://x", "created_at": now().to_rfc3339(),
        }))
        .expect("run");
        let state = ready(vec![health_of(
            "o/r",
            &[run("completed", Some("failure"), 5), pr_run],
            RepoCounts::default(),
        )]);
        assert_eq!(repos_view(&state, now())["trailing"], "2 failed");
    }

    // MARK: - Repos: shape

    #[test]
    fn the_columns_are_the_original_widths_in_the_original_order() {
        let view = repos_view(&ready(Vec::new()), now());
        let columns = view["columns"].as_array().expect("columns");
        let labels: Vec<&str> = columns
            .iter()
            .map(|c| c["label"].as_str().expect("label"))
            .collect();
        assert_eq!(
            labels,
            vec![
                "REPO", "ISSUES", "READY", "PRS", "DEP", "REMOTE", "LOCAL", "WT", "JOBS", "LONGEST"
            ]
        );
        // REPO is a reservation like every other column: a name column that
        // grew to its own text would drag all nine numeric columns right on
        // the one row whose name is longest (#206).
        assert_eq!(columns[0]["width"], REPO_NAME_W);

        // The nine numeric widths sum to the figure
        // `PanelKind::GhWorkflows.min_width` is built on — widen a column
        // without moving that breakpoint and the panel silently outgrows the
        // width it claims to need.
        let numeric: f64 = columns
            .iter()
            .skip(1)
            .filter_map(|c| c["width"].as_f64())
            .sum();
        assert!(
            (numeric - 252.0).abs() < f64::EPSILON,
            "numeric columns sum to {numeric}"
        );
        // …and the whole fixed block, name included, still fits inside it.
        assert!(PanelKind::GhWorkflows.min_width() >= numeric + REPO_NAME_W);
    }

    /// Every numeric column fits its own header — the widest fixed text it
    /// holds — and no more than it needs. The upper bound is the half of this
    /// that keeps the row compact: a column padded well past its label is what
    /// spread the numbers apart and cost Repos its second column.
    #[test]
    fn every_numeric_column_fits_its_header_without_padding_it() {
        for (label, width) in COLUMNS.iter().skip(1) {
            let width = width.expect("numeric columns carry a width");
            let header = label.len() as f64 * REPO_MONO_CHAR_W;
            assert!(
                width >= header,
                "{label} is {header}pt of header in a {width}pt column"
            );
            assert!(
                width <= header + 12.0,
                "{label} reserves {width}pt for {header}pt of header"
            );
        }
    }

    /// The values have to fit too, and they are set at a larger size than the
    /// headers — a three-digit count and the longest elapsed label.
    #[test]
    fn every_numeric_column_fits_the_widest_value_it_can_show() {
        let widest = |chars: usize| chars as f64 * MONO_11_CHAR_W;
        for (label, width) in COLUMNS.iter().skip(1) {
            let width = width.expect("numeric columns carry a width");
            // "999" everywhere, except LONGEST which holds an elapsed label.
            let value = if *label == "LONGEST" {
                widest(4) // "125m"
            } else {
                widest(3)
            };
            assert!(
                width >= value,
                "{label} holds {value}pt of value in a {width}pt column"
            );
        }
    }

    /// The reservation is sized from the text it has to hold, like the runner
    /// status column — not picked to make a layout look right today.
    #[test]
    fn the_repo_name_column_fits_the_names_it_reserves_for() {
        let needed = REPO_NAME_CHARS as f64 * MONO_11_CHAR_W;
        assert!(
            REPO_NAME_W >= needed,
            "{REPO_NAME_W}pt reserved for {REPO_NAME_CHARS} chars needing {needed}pt"
        );
        // The names actually on the board today are far inside it, so nothing
        // ellipsizes in practice.
        for name in ["pipe-fitting", "flywheel", "acme-web", "cogwheel"] {
            let width = name.len() as f64 * MONO_11_CHAR_W;
            assert!(width <= REPO_NAME_W, "{name} needs {width}pt");
        }
    }

    /// Every row carries one cell per fixed column, in the header's order — the
    /// frontend zips the two and cannot notice a mismatch.
    #[test]
    fn every_row_has_one_cell_per_fixed_column() {
        let state = ready(vec![health_of("o/r", &[], RepoCounts::default())]);
        let view = repos_view(&state, now());
        let fixed = view["columns"].as_array().expect("columns").len() - 1;
        for row in rows(&view) {
            assert_eq!(row["cells"].as_array().expect("cells").len(), fixed);
        }
    }

    /// Sorted by owner, then short name, both case-insensitively — a stable
    /// order, so a row does not jump around as CI activity changes, and each
    /// owner's repos sit together under its header.
    #[test]
    fn rows_are_sorted_by_owner_then_name() {
        let state = ready(vec![
            health_of("acme/widget", &[], RepoCounts::default()),
            health_of("Other-Org/apple", &[], RepoCounts::default()),
            health_of("acme/Gadget", &[], RepoCounts::default()),
        ]);
        assert_eq!(
            row_names(&repos_view(&state, now())),
            vec!["Gadget", "widget", "apple"]
        );
    }

    fn backlog(issues: u32, prs: u32, dependabot: u32) -> RepoCounts {
        RepoCounts {
            open_issues_including_prs: Some(issues + prs),
            open_pull_requests: Some(prs),
            open_dependabot_prs: Some(dependabot),
            ..RepoCounts::default()
        }
    }

    /// Dependabot's share of PRS is a column of its own, beside PRS, with the
    /// same three renderings every count has.
    #[test]
    fn the_dep_column_shows_dependabots_share() {
        let state = ready(vec![
            health_of("acme/a", &[], backlog(1, 3, 2)),
            health_of("acme/b", &[], RepoCounts::default()),
            health_of("acme/c", &[], backlog(1, 3, 0)),
        ]);
        let view = repos_view(&state, now());
        let rows = rows(&view);
        assert_eq!(cell_text(&rows[0], DEP), "2");
        assert_eq!(cell_text(&rows[1], DEP), "—");
        assert_eq!(cell_text(&rows[2], DEP), "0");
        assert_eq!(cell(&rows[2], DEP)["color"], color::hex(color::MUTED));
        assert_eq!(rows[0]["sortValues"]["dependabot"], 2);
        assert_eq!(rows[1]["sortValues"]["dependabot"], Value::Null);
    }

    /// Each owner carries its totals, the worst member's dot and its repos in
    /// row order, so every header counts exactly the rows under it.
    #[test]
    fn owners_carry_totals_dot_and_row_ids() {
        let state = ready(vec![
            health_of(
                "acme/a",
                &[run("completed", Some("success"), 5)],
                backlog(2, 1, 1),
            ),
            health_of(
                "jdoe/x",
                &[run("completed", Some("success"), 5)],
                backlog(1, 0, 0),
            ),
            health_of(
                "acme/b",
                &[run("completed", Some("failure"), 5)],
                backlog(3, 2, 0),
            ),
        ]);
        let view = repos_view(&state, now());
        let owners = view["owners"].as_array().expect("owners");
        assert_eq!(owners.len(), 2);
        assert_eq!(owners[0]["owner"], "acme");
        assert_eq!(owners[0]["rowIds"], json!(["acme/a", "acme/b"]));
        let failed = rows(&view)
            .iter()
            .find(|r| r["repo"] == "acme/b")
            .expect("failed row");
        assert_eq!(owners[0]["dotColor"], failed["dotColor"]);
        assert_eq!(owners[0]["totalsText"], "5 issues · 3 PRs · 1 Dependabot");
        assert_eq!(owners[0]["cells"][ISSUES]["text"], "5");
        assert_eq!(owners[0]["cells"][READY]["text"], "");
        assert_eq!(owners[0]["cells"][DEP]["text"], "1");
        assert_eq!(owners[0]["spans"], false);
        assert_eq!(owners[1]["owner"], "jdoe");
        assert_eq!(view["layout"], "cards");
    }

    /// An owner whose only repo could not be read has unknown totals — never
    /// a zero that reads as "nothing open".
    #[test]
    fn an_unreadable_owner_totals_render_em_dashes() {
        let state = ready(vec![RepoWorkflowHealth::unreachable("ghost/x")]);
        let view = repos_view(&state, now());
        let owner = &view["owners"][0];
        assert_eq!(owner["totalsText"], "— issues · — PRs · — Dependabot");
        assert_eq!(owner["cells"][ISSUES]["text"], "—");
    }

    /// Owners compare case-insensitively, so every row carries its group's
    /// label: a reader that matches a row to its owner by `owner` (the
    /// tile's cards, Detail's headings) never loses one or splits it in two.
    #[test]
    fn every_row_carries_its_owner_groups_label() {
        let view = repos_view(&mixed_case_owner_state(now()), now());
        let owners: Vec<&str> = view["owners"]
            .as_array()
            .expect("owners")
            .iter()
            .map(|o| o["owner"].as_str().expect("owner"))
            .collect();
        assert_eq!(owners, ["Acme"]);
        for row in view["rows"].as_array().expect("rows") {
            assert_eq!(row["owner"], "Acme", "{}", row["repo"]);
        }
    }

    /// Small owners first, the big one last and spanning: the 4/2/18 picture.
    #[test]
    fn card_order_puts_the_big_owner_last() {
        let view = repos_view(&owners_fixture_state(now()), now());
        let owners = view["owners"].as_array().expect("owners");
        let order: Vec<(&str, bool)> = view["cardOrder"]
            .as_array()
            .expect("cardOrder")
            .iter()
            .map(|i| {
                let owner = &owners[usize::try_from(i.as_u64().expect("index")).expect("index")];
                (
                    owner["owner"].as_str().expect("owner"),
                    owner["spans"].as_bool().expect("spans"),
                )
            })
            .collect();
        assert_eq!(order, [("acme", false), ("jdoe", false), ("globex", true)]);
        assert_eq!(owners[1]["rowIds"].as_array().expect("ids").len(), 18);
    }

    // MARK: - Repos: per-account results

    fn account_id(byte: u8) -> Uuid {
        Uuid::from_bytes([byte; 16])
    }

    /// One account that fetched cleanly, one repo each.
    fn fetched(id: u8, label: &str, slug: &str) -> AccountResult {
        AccountResult::Ok {
            account: Some(account_id(id)),
            label: label.to_owned(),
            health: vec![health_of(
                slug,
                &[run("completed", Some("success"), 5)],
                RepoCounts::default(),
            )],
        }
    }

    fn failed(id: u8, label: &str, reason: &str, slugs: &[&str]) -> AccountResult {
        AccountResult::Failed {
            account: Some(account_id(id)),
            label: label.to_owned(),
            reason: reason.to_owned(),
            slugs: slugs.iter().map(|slug| (*slug).to_owned()).collect(),
        }
    }

    fn footer_text(view: &Value) -> String {
        view["footer"]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("a footer: {}", view["footer"]))
            .to_owned()
    }

    /// The house rule this issue exists for: one account's failure is that
    /// account's failure. The others still render every row they fetched.
    ///
    /// The failing account's own repos do **not** disappear either — they hold
    /// their rows as *unreachable*, which is the state the panel already has
    /// for "we could not read this repo", and the footer says whose credential
    /// is behind it.
    #[test]
    fn one_failing_account_does_not_blank_the_other_accounts_repos() {
        let mut state = GitHubState::new();
        state.apply_repo_accounts(
            &[
                fetched(1, "personal", "acme/one"),
                failed(2, "work", "HTTP 401", &["other/two"]),
            ],
            now_unix(),
        );
        let view = repos_view(&state, now());

        assert_eq!(
            row_names(&view),
            vec!["one", "two"],
            "the working account keeps its rows and the failing one keeps its slots"
        );
        assert_eq!(
            rows(&view)[0]["dotColor"],
            color::hex(color::GREEN),
            "the account that answered is unaffected"
        );
        assert_eq!(
            rows(&view)[1]["dotColor"],
            color::hex(color::MUTED),
            "we know nothing about the failing account's repo — not that it is broken"
        );

        let footer = footer_text(&view);
        assert!(
            footer.contains("work"),
            "the footer names the account: {footer}"
        );
        assert!(footer.contains("HTTP 401"), "…and the reason: {footer}");
        assert!(
            !footer.contains("personal"),
            "…and blames nobody else: {footer}"
        );
    }

    /// A repo naming an account that is gone — or naming none at all — is an
    /// honest error. Never a silent drop, and never a row fetched with some
    /// other account's token.
    #[test]
    fn a_repo_with_no_resolvable_account_reports_rather_than_disappearing() {
        let mut state = GitHubState::new();
        state.apply_repo_accounts(
            &[AccountResult::Unattributed {
                slugs: vec!["acme/orphan".to_owned()],
            }],
            now_unix(),
        );
        let view = repos_view(&state, now());

        assert_eq!(row_names(&view), vec!["orphan"], "the row survives");
        let footer = footer_text(&view);
        assert!(
            footer.contains("orphan") || footer.contains(NO_ACCOUNT_FOOTER),
            "the footer surfaces it: {footer}"
        );
    }

    /// An unreadable row says why. A failed account's repos carry that
    /// account's reason, an unattributed repo its own sentence, and a repo
    /// that was read carries none: absent from the payload, never `""`.
    #[test]
    fn merged_health_gives_each_unreadable_repo_its_reason() {
        let health = merged_health(&[
            fetched(1, "personal", "acme/fine"),
            failed(2, "work", "HTTP 401", &["acme/two", "acme/three"]),
            AccountResult::Unattributed {
                slugs: vec!["acme/orphan".to_owned()],
            },
        ]);
        let reason = |slug: &str| {
            health
                .iter()
                .find(|h| h.repo == slug)
                .unwrap_or_else(|| panic!("{slug} has a row"))
                .unreadable_reason
                .clone()
        };
        assert_eq!(reason("acme/fine"), None);
        assert_eq!(reason("acme/two").as_deref(), Some("HTTP 401"));
        assert_eq!(reason("acme/three").as_deref(), Some("HTTP 401"));
        assert_eq!(reason("acme/orphan").as_deref(), Some(UNATTRIBUTED_REASON));

        let view = repos_view(&ready(health), now());
        let rows = view["rows"].as_array().expect("rows");
        let row = |name: &str| rows.iter().find(|r| r["name"] == name).expect("row");
        assert_eq!(row("two")["unreadableReason"], "HTTP 401");
        assert_eq!(row("orphan")["unreadableReason"], UNATTRIBUTED_REASON);
        assert!(
            row("fine").get("unreadableReason").is_none(),
            "a readable row carries no key at all"
        );
    }

    /// The clock in `⚠ … · last ok {age}` is **that account's** last success,
    /// not the pass's. Two accounts, one that succeeded five minutes ago and
    /// one that never has, and neither borrows the other's clock.
    #[test]
    fn a_failing_accounts_footer_names_its_own_last_success() {
        let mut state = GitHubState::new();
        state.apply_repo_accounts(
            &[
                fetched(1, "personal", "acme/one"),
                fetched(2, "work", "acme/two"),
            ],
            now_unix() - 300,
        );
        // `personal` keeps answering; `work` stops, and a third account that
        // has never once answered joins the pass.
        state.apply_repo_accounts(
            &[
                fetched(1, "personal", "acme/one"),
                failed(2, "work", "HTTP 401", &["acme/two"]),
                failed(3, "school", "no token saved", &["acme/three"]),
            ],
            now_unix(),
        );
        let footer = footer_text(&repos_view(&state, now()));

        assert!(
            footer.contains("work: HTTP 401 · last ok 5m ago"),
            "work's own clock, from when work last answered: {footer}"
        );
        assert!(
            footer.contains("school: no token saved")
                && !footer.contains("school: no token saved · last ok"),
            "an account that never succeeded has no last-ok to name: {footer}"
        );
    }

    /// A successful account never advances a *failing* one's clock, and a pass
    /// with nothing to fetch advances nothing at all — "last ok" is a promise
    /// about a fetch that happened.
    #[test]
    fn an_account_that_fetched_nothing_does_not_claim_a_success() {
        let mut state = GitHubState::new();
        state.apply_repo_accounts(
            &[AccountResult::Ok {
                account: Some(account_id(1)),
                label: "personal".to_owned(),
                health: Vec::new(),
            }],
            now_unix() - 300,
        );
        state.apply_repo_accounts(
            &[failed(1, "personal", "HTTP 500", &["acme/one"])],
            now_unix(),
        );
        let footer = footer_text(&repos_view(&state, now()));
        assert!(
            !footer.contains("last ok"),
            "no repo was ever fetched for this account: {footer}"
        );
    }

    /// A healthy multi-account pass renders no footer at all — the cockpit
    /// stays glanceable, and a warning line means something because it is
    /// absent the rest of the time.
    #[test]
    fn every_account_answering_renders_no_footer() {
        let mut state = GitHubState::new();
        state.apply_repo_accounts(
            &[
                fetched(1, "personal", "acme/one"),
                fetched(2, "work", "acme/two"),
            ],
            now_unix(),
        );
        assert!(repos_view(&state, now())["footer"].is_null());
    }

    /// The one em dash the panel explains: a refused board read leaves the
    /// rows painted and puts its reason in the footer, grouped by reason and
    /// counted, so a whole portfolio missing the permission says so once.
    #[test]
    fn a_refused_board_read_is_said_in_the_footer_once_per_reason() {
        let forbidden = github::GitHubError::ProjectsForbidden("nope".into()).user_message();
        let capped =
            github::GitHubError::BoardUnavailable("acme/big has more than 1000 open issues".into())
                .user_message();
        let with_reason = |slug: &str, reason: Option<&str>| {
            let mut h = health_of("acme/x", &[], RepoCounts::default());
            h.repo = slug.to_owned();
            h.ready_error = reason.map(str::to_owned);
            h
        };
        let state = ready(vec![
            with_reason("acme/one", Some(&forbidden)),
            with_reason("acme/two", Some(&forbidden)),
            with_reason("acme/big", Some(&capped)),
            with_reason("acme/fine", None),
        ]);
        let view = repos_view(&state, now());
        assert_eq!(
            footer_text(&view),
            format!("⚠ READY for 2 repos: {forbidden} · ⚠ READY for 1 repo: {capped}")
        );
        // Every row is still there — the refusal is a footer, not an outage.
        assert_eq!(rows(&view).len(), 4);
        assert_eq!(cell_text(&rows(&view)[0], READY), "—");

        // A count that arrived carries no reason, and no footer.
        let state = ready(vec![with_reason("acme/fine", None)]);
        assert!(repos_view(&state, now())["footer"].is_null());
    }

    /// A pass that found no credential anywhere still reports *which* accounts
    /// are missing one, rather than falling back to the panel-wide setup line
    /// that would hide them.
    #[test]
    fn accounts_with_no_credential_are_named_instead_of_one_blanket_message() {
        let mut state = GitHubState::new();
        state.apply_unauthenticated();
        state.apply_repo_accounts(
            &[
                failed(1, "personal", "no token saved", &["acme/one"]),
                failed(2, "work", "no token saved", &["acme/two"]),
            ],
            now_unix(),
        );
        let view = repos_view(&state, now());
        assert!(
            view["message"].is_null(),
            "the per-account report outranks the blanket instruction: {}",
            view["message"]
        );
        assert_eq!(row_names(&view), vec!["one", "two"]);
        let footer = footer_text(&view);
        assert!(
            footer.contains("personal") && footer.contains("work"),
            "{footer}"
        );
    }

    // MARK: - Runners

    fn runner(name: &str, os: RunnerOs, state: RunnerState) -> GhRunner {
        GhRunner {
            architecture: None,
            labels: None,
            id: 1,
            name: name.to_owned(),
            os,
            state,
        }
    }

    fn with_runners(registered: &[GhRunner], roster: &[RunnerRosterEntry]) -> GitHubState {
        let mut state = GitHubState::new();
        let update = roster::apply_fetch(
            roster,
            registered,
            now(),
            github::presence::DEFAULT_GRACE_SECS,
        );
        state.apply_org_runners("acme", &update, now_unix());
        state
    }

    /// The right-click "Forget": the row vanishes and the trailing missing
    /// count follows it, without waiting for a fetch.
    #[test]
    fn forgetting_an_absent_runner_drops_its_row_and_the_missing_count() {
        let roster = [RunnerRosterEntry {
            architecture: None,
            labels: None,
            name: "ubu-9ec2".to_owned(),
            os: RunnerOs::Linux,
            // Well past grace, well short of the 24h age-out: a red
            // "missing" row, the state the affordance exists for.
            last_seen: now() - TimeDelta::seconds(16 * 3_600),
        }];
        let registered = [runner("ubu-1", RunnerOs::Linux, RunnerState::Idle)];
        let mut state = with_runners(&registered, &roster);

        let before = runners_view(&state, &[], now_unix());
        assert_eq!(row_names(&before), vec!["ubu-1", "ubu-9ec2"]);
        assert_eq!(before["trailing"], "1/1 · 1 missing");

        state.forget_absent("acme", "ubu-9ec2");
        let after = runners_view(&state, &[], now_unix());
        assert_eq!(row_names(&after), vec!["ubu-1"]);
        assert_eq!(after["trailing"], "1/1");
    }

    /// See `the_repos_panel_says_loading_before_it_has_looked_for_a_token` —
    /// the same first frame, and the same line this used to get wrong.
    #[test]
    fn the_runners_panel_says_loading_before_it_has_looked_for_a_token() {
        let view = runners_view(&GitHubState::new(), &[], now_unix());
        assert_eq!(view["message"]["text"], RUNNERS_LOADING_MESSAGE);
        assert_eq!(view["loading"], true);
        assert!(view["trailing"].is_null());
        assert!(view["footer"].is_null(), "nothing to be stale yet");
        assert!(rows(&view).is_empty());
        assert_eq!(view["title"], "GitHub Runners");
        assert_eq!(view["id"], "ghRunners");
    }

    #[test]
    fn full_runner_types_keep_architectures_and_absences_separate() {
        let mut arm = runner("arm", RunnerOs::Linux, RunnerState::Idle);
        arm.architecture = Some("ARM64".into());
        let mut x64 = runner("x64", RunnerOs::Linux, RunnerState::Busy);
        x64.architecture = Some("X64".into());
        let missing = RunnerRosterEntry {
            name: "gone".into(),
            os: RunnerOs::Linux,
            architecture: Some("ARM64".into()),
            labels: None,
            last_seen: now() - TimeDelta::seconds(720),
        };
        let state = with_runners(&[arm, x64], &[missing]);
        let view = runners_view(&state, &[], now_unix());
        let groups = view["groups"].as_array().unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0]["id"], "group:LINUX:ARM64");
        assert_eq!(groups[0]["summary"]["total"], 2);
        assert_eq!(groups[0]["summary"]["idle"], 1);
        assert_eq!(groups[0]["summary"]["missing"], 1);
        assert_eq!(groups[1]["summary"]["busy"], 1);
        let rows = view["rows"].as_array().unwrap();
        assert_eq!(
            rows.iter()
                .filter(|r| r["groupId"] == "group:LINUX:ARM64")
                .count(),
            2
        );
        assert!(rows
            .iter()
            .all(|r| r["platform"].as_str().unwrap().contains("LINUX · ")));
    }

    /// Under group labels each group must open onto exactly the runners it
    /// counted: the Full panel and Detail filter rows by `groupId`, so a row
    /// whose id no group carries — or a group whose total its rows do not
    /// reach — is a group that opens empty or short.
    #[test]
    fn group_labels_split_groups_and_every_group_opens_onto_the_runners_it_counted() {
        let labels = |extra: &[&str]| {
            Some(
                ["self-hosted", "Linux", "X64"]
                    .iter()
                    .chain(extra)
                    .map(|label| (*label).to_owned())
                    .collect::<Vec<_>>(),
            )
        };
        let registered = |name: &str, extra: &[&str]| {
            let mut r = runner(name, RunnerOs::Linux, RunnerState::Idle);
            r.architecture = Some("X64".into());
            r.labels = labels(extra);
            r
        };
        let remembered = |name: &str, labels: Option<Vec<String>>| RunnerRosterEntry {
            name: name.into(),
            os: RunnerOs::Linux,
            architecture: Some("X64".into()),
            labels,
            last_seen: now() - TimeDelta::seconds(60),
        };
        let state = with_runners(
            &[
                registered("large-1", &["runner-large"]),
                registered("large-2", &["runner-large"]),
                registered("small-1", &[]),
            ],
            &[
                remembered("large-3", labels(&["runner-large"])),
                remembered("before-labels", None),
            ],
        );

        let view = runners_view(&state, &["runner-large".to_owned()], now_unix());
        let groups = view["groups"].as_array().unwrap();
        let totals: Vec<_> = groups
            .iter()
            .map(|g| {
                (
                    g["label"].as_str().unwrap(),
                    g["summary"]["total"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            totals,
            vec![
                ("LINUX · X64 · runner-large", 3),
                // `before-labels` was remembered before labels were: the
                // operator's "the rest", never a group of its own.
                ("LINUX · X64 · other", 2),
            ]
        );
        let rows = view["rows"].as_array().unwrap();
        for group in groups {
            let members = rows.iter().filter(|r| r["groupId"] == group["id"]).count();
            assert_eq!(
                Some(members as u64),
                group["summary"]["total"].as_u64(),
                "{} opens onto the rows it counted",
                group["id"]
            );
        }
    }

    #[test]
    fn the_runners_panel_asks_for_a_token_once_a_pass_finds_none() {
        let mut state = GitHubState::new();
        state.apply_unauthenticated();
        let view = runners_view(&state, &[], now_unix());
        assert_eq!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
        assert_eq!(view["loading"], false, "we looked; this is not loading");
        assert!(view["trailing"].is_null());
        assert!(
            view["footer"].is_null(),
            "nothing to be stale without a token"
        );
        assert!(rows(&view).is_empty());
    }

    /// The org selection is a second setup step, and it has its own line. This
    /// panel lists `GET /orgs/{org}/actions/runners`; with a token but no org
    /// selected on any account there is nothing it could ask for.
    #[test]
    fn the_runners_panel_asks_for_an_org_selection_once_a_pass_finds_none() {
        let mut state = GitHubState::new();
        state.apply_token_present();
        state.apply_runner_selection(&[]);
        let view = runners_view(&state, &[], now_unix());
        assert_eq!(view["message"]["text"], NO_ORGS_SELECTED_MESSAGE);
        assert_ne!(
            view["message"]["text"], UNAUTHENTICATED_MESSAGE,
            "the token is fine; sending them to paste another is the old bug"
        );
        assert_eq!(view["loading"], false, "we looked; this is not loading");
        assert!(rows(&view).is_empty());
        assert!(view["footer"].is_null(), "nothing fetched, nothing stale");
    }

    /// The first frame, before any pass has planned a selection. `Unknown` is
    /// not `Absent`: asserting a misconfiguration nobody has observed is the
    /// same mistake the token side already made once.
    #[test]
    fn an_unread_org_selection_reads_as_loading_rather_than_as_misconfigured() {
        let mut state = GitHubState::new();
        state.apply_token_present();
        let view = runners_view(&state, &[], now_unix());
        assert_ne!(view["message"]["text"], NO_ORGS_SELECTED_MESSAGE);
        assert_eq!(view["loading"], true);
    }

    /// With neither, the credential is the step to name: an operator sent to
    /// pick organizations first would be configuring something nothing could
    /// yet query on their behalf.
    ///
    /// (That a whitespace-only org never reaches the selection at all is the
    /// planner's rule now — `an_accounts_selected_orgs_ride_its_own_fetch` in
    /// `main.rs` pins the trim.)
    #[test]
    fn a_missing_token_outranks_a_missing_org_selection() {
        let mut state = GitHubState::new();
        state.apply_unauthenticated();
        state.apply_runner_selection(&[]);
        let view = runners_view(&state, &[], now_unix());
        assert_eq!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
    }

    #[test]
    fn the_runners_panel_says_loading_between_the_token_and_the_first_fetch() {
        let mut state = GitHubState::new();
        state.apply_repos(Vec::new()); // authenticates without a runners fetch
        let view = runners_view(&state, &[], now_unix());
        assert_eq!(view["message"]["text"], RUNNERS_LOADING_MESSAGE);
        assert_eq!(view["loading"], true);
        assert!(view["footer"].is_null());
    }

    #[test]
    fn the_summary_row_and_os_chips_come_from_the_registered_runners() {
        let state = with_runners(
            &[
                runner("mac-s1", RunnerOs::MacOs, RunnerState::Busy),
                runner("mac-s2", RunnerOs::MacOs, RunnerState::Idle),
                runner("ubu-1", RunnerOs::Linux, RunnerState::Idle),
                runner("ubu-2", RunnerOs::Linux, RunnerState::Offline),
            ],
            &[],
        );
        let view = runners_view(&state, &[], now_unix());
        assert_eq!(view["trailing"], "3/4");
        // No ONLINE stat — the trailing above already says 3/4. OFFLINE is the
        // count it does not give you: 4 registered, 3 online.
        assert_eq!(
            view["stats"],
            json!([
                { "label": "BUSY", "value": "1", "color": color::hex(color::AMBER) },
                { "label": "IDLE", "value": "2", "color": color::hex(color::GREEN) },
                { "label": "OFFLINE", "value": "1", "color": color::hex(color::AMBER) },
            ])
        );
        assert_eq!(
            view["chips"],
            json!(["macOS 2/2", "Linux 1/2", "Windows 0/0"])
        );
    }

    /// An org running on something we do not name still has to be accounted
    /// for: it counts toward the total, so it gets a chip rather than
    /// disappearing between the tracked three and the rollup.
    #[test]
    fn an_untracked_platform_appears_only_once_it_has_a_runner() {
        let state = with_runners(
            &[
                runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle),
                runner("bsd-1", RunnerOs::Other, RunnerState::Offline),
            ],
            &[],
        );
        assert_eq!(
            runners_view(&state, &[], now_unix())["chips"],
            json!(["macOS 1/1", "Linux 0/0", "Windows 0/0", "Other 0/1"])
        );
    }

    /// Zero busy and zero offline runners is a resting, healthy org — neither
    /// stat is a warning at rest.
    #[test]
    fn a_resting_org_dims_the_busy_and_offline_stats() {
        let state = with_runners(&[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)], &[]);
        let view = runners_view(&state, &[], now_unix());
        assert_eq!(view["stats"][0]["label"], "BUSY");
        assert_eq!(view["stats"][0]["color"], color::hex(color::MUTED));
        assert_eq!(view["stats"][2]["label"], "OFFLINE");
        assert_eq!(view["stats"][2]["value"], "0");
        assert_eq!(view["stats"][2]["color"], color::hex(color::MUTED));
        // Every tracked platform holds its slot, including the two this org has
        // nothing on — an empty slot is what someone standing a runner up is
        // watching.
        assert_eq!(
            view["chips"],
            json!(["macOS 1/1", "Linux 0/0", "Windows 0/0"])
        );
    }

    #[test]
    fn runner_rows_carry_their_state_word_and_colour() {
        let state = with_runners(
            &[
                runner("mac-s1", RunnerOs::MacOs, RunnerState::Busy),
                runner("ubu-1", RunnerOs::Linux, RunnerState::Idle),
                runner("ubu-2", RunnerOs::Linux, RunnerState::Offline),
            ],
            &[],
        );
        let view = runners_view(&state, &[], now_unix());
        assert_eq!(
            rows(&view)
                .iter()
                .map(|r| (
                    r["name"].as_str().expect("name"),
                    r["os"].as_str().expect("os"),
                    r["status"].as_str().expect("status"),
                    r["dotColor"].as_str().expect("dot"),
                ))
                .collect::<Vec<_>>(),
            vec![
                ("mac-s1", "MACOS", "busy", color::hex(color::AMBER).as_str()),
                ("ubu-1", "LINUX", "idle", color::hex(color::GREEN).as_str()),
                (
                    "ubu-2",
                    "LINUX",
                    "offline",
                    color::hex(color::MUTED).as_str()
                ),
            ]
        );
    }

    fn labelled(name: &str, os: RunnerOs, architecture: &str, labels: &[&str]) -> GhRunner {
        let mut r = runner(name, os, RunnerState::Idle);
        r.architecture = Some(architecture.into());
        r.labels = Some(labels.iter().map(|label| (*label).to_owned()).collect());
        r
    }

    fn with_org_runners(orgs: &[(&str, &[GhRunner])]) -> GitHubState {
        let mut state = GitHubState::new();
        for (org, registered) in orgs {
            let update =
                roster::apply_fetch(&[], registered, now(), github::presence::DEFAULT_GRACE_SECS);
            state.apply_org_runners(org, &update, now_unix());
        }
        state
    }

    fn group_ids(view: &Value) -> Vec<(&str, &str)> {
        rows(view)
            .iter()
            .map(|r| {
                (
                    r["name"].as_str().expect("name"),
                    r["groupId"].as_str().expect("groupId"),
                )
            })
            .collect()
    }

    /// Every view reads the group stamped on the row, so whether a platform
    /// splits is decided over every org's runners, never one org's.
    #[test]
    fn the_split_is_decided_across_every_org() {
        let large = [labelled(
            "a-large",
            RunnerOs::Linux,
            "X64",
            &["self-hosted", "runner-large"],
        )];
        let small = [labelled(
            "b-small",
            RunnerOs::Linux,
            "X64",
            &["self-hosted"],
        )];
        let state = with_org_runners(&[("a", &large), ("b", &small)]);
        let view = runners_view(&state, &["runner-large".to_owned()], now_unix());
        assert_eq!(
            group_ids(&view),
            vec![
                ("a-large", "group:LINUX:X64:label:runner-large"),
                ("b-small", "group:LINUX:X64:other"),
            ]
        );
    }

    #[test]
    fn a_platform_without_the_label_keeps_its_plain_group() {
        let large = [
            labelled(
                "ubu-large",
                RunnerOs::Linux,
                "X64",
                &["self-hosted", "runner-large"],
            ),
            labelled(
                "mac-1",
                RunnerOs::MacOs,
                "ARM64",
                &["self-hosted", "macOS", "ARM64"],
            ),
        ];
        let state = with_org_runners(&[("acme", &large)]);
        let view = runners_view(&state, &["runner-large".to_owned()], now_unix());
        let mac = rows(&view)
            .iter()
            .find(|r| r["name"] == "mac-1")
            .expect("mac row");
        assert_eq!(mac["groupId"], "group:MACOS:ARM64");
        assert_eq!(mac["groupLabel"], "MACOS · ARM64");
        assert_eq!(mac["groupSplit"], false);
    }

    /// The roster entry from before labels were stored: it joins `other`, says
    /// its labels were not recorded instead of showing none, and keeps its
    /// alarm.
    #[test]
    fn an_absence_without_recorded_labels_joins_other_and_says_so() {
        let state = with_runners(
            &[labelled(
                "ubu-large",
                RunnerOs::Linux,
                "X64",
                &["self-hosted", "runner-large"],
            )],
            &[RunnerRosterEntry {
                architecture: Some("X64".into()),
                labels: None,
                name: "ubu-old".to_owned(),
                os: RunnerOs::Linux,
                last_seen: now() - TimeDelta::seconds(3600),
            }],
        );
        let view = runners_view(&state, &["runner-large".to_owned()], now_unix());
        let old = rows(&view)
            .iter()
            .find(|r| r["name"] == "ubu-old")
            .expect("absent row");
        assert_eq!(old["groupId"], "group:LINUX:X64:other");
        assert_eq!(old["labels"], Value::Null);
        assert_eq!(old["labelChips"], Value::Null);
        assert_eq!(old["labelsText"], viewmodel::dashboard::LABELS_NOT_RECORDED);
        assert_eq!(old["attention"], true);
    }

    /// The label editor rides on every runners payload, setup ones included:
    /// Configure must show the stored list even before a token is connected,
    /// and the carriers count must come from the same runners the rows do.
    #[test]
    fn the_group_label_editor_rides_on_every_runners_payload() {
        let listed = ["runner-large".to_owned()];
        let mut setup = GitHubState::new();
        setup.apply_unauthenticated();
        let view = runners_view(&setup, &listed, now_unix());
        assert_eq!(view["groupLabels"]["rows"][0]["label"], "runner-large");
        assert_eq!(
            view["groupLabels"]["rows"][0]["carriers"],
            "runners not read yet"
        );
        let state = with_org_runners(&[(
            "acme",
            &[labelled(
                "ubu-large",
                RunnerOs::Linux,
                "X64",
                &["self-hosted", "runner-large", "gpu"],
            )][..],
        )]);
        let view = runners_view(&state, &listed, now_unix());
        assert_eq!(
            view["groupLabels"]["rows"][0]["carriers"],
            "carried by 1 runner"
        );
        assert_eq!(view["groupLabels"]["seen"], json!(["gpu"]));
    }

    #[test]
    fn runner_rows_carry_their_label_chips() {
        let state = with_org_runners(&[(
            "acme",
            &[labelled(
                "ubu-large",
                RunnerOs::Linux,
                "X64",
                &["self-hosted", "runner-large", "gpu"],
            )][..],
        )]);
        let view = runners_view(&state, &["runner-large".to_owned()], now_unix());
        let row = &rows(&view)[0];
        let kinds: Vec<_> = row["labelChips"]
            .as_array()
            .expect("chips")
            .iter()
            .map(|chip| {
                (
                    chip["text"].as_str().unwrap(),
                    chip["kind"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("runner-large", "match"),
                ("gpu", "custom"),
                ("self-hosted", "standard")
            ]
        );
        assert_eq!(row["labelsText"], "self-hosted, runner-large, gpu");
        assert_eq!(row["groupMatch"], "runner-large");
        assert_eq!(row["groupSplit"], true);
    }

    /// #206: the status column is a *reservation*, not a measurement. A
    /// registered row and an absent one hand the frontend the same footprint,
    /// so the OS chip beside them cannot move when one runner starts recycling.
    #[test]
    fn every_runner_row_reserves_the_same_status_width() {
        let state = with_runners(
            &[
                runner("mac-s1", RunnerOs::MacOs, RunnerState::Busy),
                runner("ubu-1", RunnerOs::Linux, RunnerState::Idle),
                runner("ubu-2", RunnerOs::Linux, RunnerState::Offline),
            ],
            &[
                RunnerRosterEntry {
                    architecture: None,
                    labels: None,
                    name: "mac-s2".to_owned(),
                    os: RunnerOs::MacOs,
                    last_seen: now() - TimeDelta::seconds(40),
                },
                RunnerRosterEntry {
                    architecture: None,
                    labels: None,
                    name: "mac-s3".to_owned(),
                    os: RunnerOs::MacOs,
                    last_seen: now() - TimeDelta::seconds(720),
                },
            ],
        );
        let view = runners_view(&state, &[], now_unix());
        let rows = rows(&view);
        assert_eq!(rows.len(), 5, "idle, busy, offline, recycling and missing");
        for row in rows {
            assert_eq!(
                row["statusWidth"], RUNNER_STATUS_W,
                "{} sized its status column to its own text",
                row["name"]
            );
        }
    }

    /// And the reservation is big enough for every word that can land in it.
    /// The state words are a closed set; the presence labels are a ladder, so
    /// this walks the whole grace window a runner can recycle inside and years
    /// of the one it can go missing for.
    #[test]
    fn the_reserved_status_column_fits_every_word_the_panel_can_say() {
        let base = now();
        let mut widest = [RunnerState::Idle, RunnerState::Busy, RunnerState::Offline]
            .into_iter()
            .map(|state| state.label().chars().count())
            .max()
            .expect("three states");

        let absences = (0..=RUNNER_GRACE_SECS)
            .chain((1..=3_650).map(|days| days * 86_400))
            .chain([3_599, 3_600, 86_399, 86_400, 999 * 86_400]);
        for absence_secs in absences {
            let state = github::presence::state(
                false,
                base,
                base + TimeDelta::seconds(absence_secs),
                RUNNER_GRACE_SECS,
            );
            let label = github::presence::label(state).expect("an absence has a label");
            widest = widest.max(label.chars().count());
        }

        assert_eq!(
            widest, RUNNER_STATUS_CHARS,
            "the widest status the panel can say moved; re-derive the reservation"
        );
        assert!(
            RUNNER_STATUS_W >= RUNNER_STATUS_CHARS as f64 * RUNNER_MONO_CHAR_W,
            "{RUNNER_STATUS_W}pt cannot hold {RUNNER_STATUS_CHARS} characters of 12pt monospace"
        );
    }

    /// A remembered runner that de-registered holds its slot, amber inside the
    /// grace window and red past it — and only the red ones reach the trailing
    /// count, because ephemeral churn is not news.
    #[test]
    fn absent_runners_hold_their_slot_and_escalate_past_grace() {
        let state = with_runners(
            &[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)],
            &[
                RunnerRosterEntry {
                    architecture: None,
                    labels: None,
                    name: "mac-s2".to_owned(),
                    os: RunnerOs::MacOs,
                    last_seen: now() - TimeDelta::seconds(40),
                },
                RunnerRosterEntry {
                    architecture: None,
                    labels: None,
                    name: "mac-s3".to_owned(),
                    os: RunnerOs::MacOs,
                    last_seen: now() - TimeDelta::seconds(720),
                },
            ],
        );
        let view = runners_view(&state, &[], now_unix());
        let rows = rows(&view);
        assert_eq!(
            rows.iter()
                .map(|r| (
                    r["kind"].as_str().expect("kind"),
                    r["name"].as_str().expect("name"),
                    r["status"].as_str().expect("status"),
                ))
                .collect::<Vec<_>>(),
            vec![
                ("registered", "mac-s1", "idle"),
                ("absent", "mac-s2", "recycling 40s"),
                ("absent", "mac-s3", "missing 12m"),
            ]
        );
        assert_eq!(rows[1]["dotColor"], color::hex(color::AMBER));
        assert_eq!(rows[2]["dotColor"], color::hex(color::RED));
        assert_eq!(
            view["trailing"], "1/1 · 1 missing",
            "recycling churn must not inflate the missing count"
        );
    }

    /// The clock-freeze contract, from the panel's side: a failed fetch keeps
    /// every row and every absence label exactly as the last successful one
    /// left them, and only the footer changes.
    #[test]
    fn a_failed_fetch_keeps_the_last_good_rows_and_adds_a_footer() {
        let mut state = with_runners(
            &[runner("mac-s1", RunnerOs::MacOs, RunnerState::Busy)],
            &[RunnerRosterEntry {
                architecture: None,
                labels: None,
                name: "mac-s2".to_owned(),
                os: RunnerOs::MacOs,
                last_seen: now() - TimeDelta::seconds(40),
            }],
        );
        let before = runners_view(&state, &[], now_unix());

        state.apply_org_runners_error("acme", RUNNERS_ERROR_MESSAGE);
        // An hour later, still failing.
        let after = runners_view(&state, &[], now_unix() + 3_600);

        assert_eq!(after["rows"], before["rows"], "an outage ages nothing");
        assert_eq!(after["stats"], before["stats"]);
        assert_eq!(after["trailing"], before["trailing"]);
        assert!(before["footer"].is_null(), "it was fresh a moment ago");
        assert_eq!(
            after["footer"]["text"],
            format!("⚠ {RUNNERS_ERROR_MESSAGE} · last ok 1h ago")
        );
        assert!(
            after["message"].is_null(),
            "a failure is not a loading state"
        );
    }

    /// A refused walk (too many runners to count) takes the failure path with
    /// its own sentence: rows and stats stay as the last good fetch left them
    /// and the footer is not the PAT-scope hint.
    #[test]
    fn a_refused_runner_walk_keeps_rows_and_does_not_blame_the_token() {
        let mut state = with_runners(
            &[runner("mac-s1", RunnerOs::MacOs, RunnerState::Busy)],
            &[RunnerRosterEntry {
                architecture: None,
                labels: None,
                name: "mac-s2".to_owned(),
                os: RunnerOs::MacOs,
                last_seen: now() - TimeDelta::seconds(40),
            }],
        );
        let before = runners_view(&state, &[], now_unix());

        let refused = github::GitHubError::TooManyToCount("acme has more than 1000 runners".into());
        let message = runners_error_message(&refused);
        state.apply_org_runners_error("acme", message.clone());
        let after = runners_view(&state, &[], now_unix());

        assert_eq!(after["rows"], before["rows"]);
        assert_eq!(after["stats"], before["stats"]);
        assert_ne!(message, RUNNERS_ERROR_MESSAGE);
        assert!(!message.contains("token"), "got {message}");
        assert!(message.contains("more than"), "got {message}");
        let footer = after["footer"]["text"].as_str().expect("footer");
        assert!(footer.contains(&message), "got {footer}");
        assert!(!footer.contains(RUNNERS_ERROR_MESSAGE), "got {footer}");
        assert_eq!(
            runners_error_message(&github::GitHubError::HttpStatus(403)),
            RUNNERS_ERROR_MESSAGE,
            "the scope hint stays for the errors it describes"
        );
    }

    #[test]
    fn a_stale_but_unbroken_panel_warns_only_past_its_own_window() {
        let state = with_runners(&[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)], &[]);
        assert!(
            runners_view(&state, &[], now_unix() + RUNNERS_STALE_AFTER_SECS)["footer"].is_null()
        );
        assert_eq!(
            runners_view(&state, &[], now_unix() + RUNNERS_STALE_AFTER_SECS + 1)["footer"]["text"],
            "⚠ stale · updated 2m ago"
        );
    }

    /// The window follows the operator's GitHub cadence (#615): a healthy
    /// 5-minute poll is not stale 151 seconds after its last pass.
    #[test]
    fn the_stale_window_follows_the_github_cadence() {
        let mut state = with_runners(&[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)], &[]);
        state.set_cadence_secs(300);
        assert!(
            runners_view(&state, &[], now_unix() + RUNNERS_STALE_AFTER_SECS + 1)["footer"]
                .is_null(),
            "151s into a 300s cadence is a healthy gap"
        );
        assert!(
            runners_view(&state, &[], now_unix() + 750)["footer"].is_null(),
            "2.5 cycles is still the edge"
        );
        assert!(
            !runners_view(&state, &[], now_unix() + 751)["footer"].is_null(),
            "past 2.5 cycles the poller looks stuck"
        );
    }

    /// Clearing the token clears the rows but must NOT clear the roster, which
    /// lives in the store — expectations resume intact when auth returns.
    #[test]
    fn clearing_the_token_clears_the_runner_rows() {
        let mut state = with_runners(&[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)], &[]);
        state.apply_unauthenticated();
        let view = runners_view(&state, &[], now_unix());
        assert_eq!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
        assert!(rows(&view).is_empty());
        assert!(view["stats"].as_array().expect("stats").is_empty());
    }

    /// An unreadable credential store keeps every row the last good fetch left
    /// — this panel's failure policy for a bad *fetch*, applied one layer up to
    /// a read that never happened — and says why on top of them.
    #[test]
    fn an_unreadable_credential_store_keeps_the_runner_rows_and_names_the_cause() {
        let mut state = with_runners(&[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)], &[]);
        let before = runners_view(&state, &[], now_unix());

        state.apply_credential_unreadable(crate::CREDENTIAL_UNREADABLE_MESSAGE);
        let after = runners_view(&state, &[], now_unix());

        assert_eq!(
            after["message"]["text"],
            crate::CREDENTIAL_UNREADABLE_MESSAGE
        );
        assert_eq!(
            after["rows"], before["rows"],
            "a locked keychain ages nothing"
        );
        assert_eq!(after["stats"], before["stats"]);
        assert_eq!(after["trailing"], before["trailing"]);
    }

    /// The worst moment for the old collapse: a launch into a locked keychain,
    /// where there is nothing retained to soften it. Neither panel has heard
    /// anything, so neither may assert there is no token — the only honest line
    /// is the one that names the store.
    #[test]
    fn an_unreadable_credential_store_at_launch_never_asks_for_a_token() {
        let mut state = GitHubState::new();
        state.apply_credential_unreadable(crate::CREDENTIAL_UNREADABLE_MESSAGE);

        let repos = repos_view(&state, now());
        let runners = runners_view(&state, &[], now_unix());
        for view in [&repos, &runners] {
            assert_eq!(
                view["message"]["text"],
                crate::CREDENTIAL_UNREADABLE_MESSAGE
            );
            assert_ne!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
            assert!(rows(view).is_empty(), "nothing was ever fetched");
        }
        assert!(
            runners["footer"].is_null(),
            "no successful fetch to be stale"
        );
    }

    /// Nothing sticks: the reason is the last read's, never a previous one's.
    #[test]
    fn a_credential_the_store_hands_over_clears_the_reason() {
        let mut state = GitHubState::new();
        state.apply_credential_unreadable(crate::CREDENTIAL_UNREADABLE_MESSAGE);
        let update = roster::apply_fetch(
            &[],
            &[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)],
            now(),
            github::presence::DEFAULT_GRACE_SECS,
        );
        state.apply_org_runners("acme", &update, now_unix());
        assert!(runners_view(&state, &[], now_unix())["message"].is_null());

        // …and the same for the branch that clears it by dropping back to the
        // zero-credential state.
        state.apply_credential_unreadable(crate::CREDENTIAL_UNREADABLE_MESSAGE);
        state.apply_unauthenticated();
        assert_eq!(
            runners_view(&state, &[], now_unix())["message"]["text"],
            UNAUTHENTICATED_MESSAGE
        );
    }

    /// Settings' "carried by N runners" reads this, so it must not answer
    /// before anything was read, and a runner whose labels are unknown is left
    /// out rather than counted as carrying none.
    #[test]
    fn runner_labels_are_unknown_until_read_and_skip_unknown_runners() {
        assert_eq!(
            GitHubState::new().runner_labels(),
            None,
            "no org has been read, so no label count can be claimed"
        );

        let labelled = |name: &str, labels: &[&str]| GhRunner {
            labels: Some(labels.iter().map(|&l| l.to_owned()).collect()),
            ..runner(name, RunnerOs::Linux, RunnerState::Idle)
        };
        let remembered = |name: &str, labels: Option<Vec<String>>| RunnerRosterEntry {
            architecture: None,
            labels,
            name: name.to_owned(),
            os: RunnerOs::Linux,
            last_seen: now() - TimeDelta::seconds(40),
        };
        let state = with_runners(
            &[
                labelled("ubu-large", &["self-hosted", "large"]),
                runner("ubu-unknown", RunnerOs::Linux, RunnerState::Idle),
            ],
            &[
                remembered(
                    "ubu-small",
                    Some(vec!["self-hosted".into(), "small".into()]),
                ),
                remembered("ubu-old", None),
            ],
        );

        let mut labels = state.runner_labels().expect("an org was read");
        labels.sort();
        assert_eq!(
            labels,
            vec![
                vec!["self-hosted".to_owned(), "large".to_owned()],
                vec!["self-hosted".to_owned(), "small".to_owned()],
            ],
            "registered and remembered labels both count; unknown labels count as nothing"
        );
    }

    // MARK: - Roster persistence bridge

    #[test]
    fn the_roster_round_trips_through_the_stored_records() {
        let entries = vec![
            RunnerRosterEntry {
                architecture: Some("ARM64".into()),
                // Remembered labels are what keep an absent runner in its
                // group across a restart; dropping them on either side of the
                // bridge would drop every one into `other` as not recorded.
                labels: Some(vec!["self-hosted".into(), "large".into()]),
                name: "mac-s1".to_owned(),
                os: RunnerOs::MacOs,
                last_seen: now(),
            },
            RunnerRosterEntry {
                architecture: None,
                labels: None,
                name: "ubu-1".to_owned(),
                os: RunnerOs::Linux,
                last_seen: now() - TimeDelta::seconds(60),
            },
            RunnerRosterEntry {
                architecture: None,
                labels: None,
                name: "win-1".to_owned(),
                os: RunnerOs::Other,
                last_seen: now(),
            },
        ];
        let records = roster_to_records(&entries, "acme");
        assert_eq!(
            records.iter().map(|r| r.os.as_str()).collect::<Vec<_>>(),
            vec!["macOS", "linux", "other"],
            "the stored spelling is the original raw value, not the display label"
        );
        assert!(
            records.iter().all(|r| r.org == "acme"),
            "every stored record names the org it was fetched from"
        );
        assert_eq!(roster_for_org(&records, "acme"), entries);
        assert!(
            roster_for_org(&records, "beta").is_empty(),
            "another org's read sees none of them"
        );
    }

    /// One unreadable entry must cost us that entry, not the whole roster.
    #[test]
    fn an_undatable_record_is_dropped_without_taking_the_roster_with_it() {
        let records = vec![
            RunnerRosterRecord {
                architecture: None,
                labels: None,
                name: "mac-s1".to_owned(),
                os: "macOS".to_owned(),
                last_seen: u64::MAX,
                org: "acme".to_owned(),
            },
            RunnerRosterRecord {
                architecture: None,
                labels: None,
                name: "ubu-1".to_owned(),
                os: "linux".to_owned(),
                last_seen: now_unix(),
                org: "acme".to_owned(),
            },
        ];
        let roster = roster_from_records(&records);
        assert_eq!(
            roster.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["ubu-1"]
        );
    }

    #[test]
    fn an_unrecognised_stored_os_reads_as_other() {
        let roster = roster_from_records(&[RunnerRosterRecord {
            architecture: None,
            labels: None,
            name: "bsd-1".to_owned(),
            os: "freebsd".to_owned(),
            last_seen: now_unix(),
            org: "acme".to_owned(),
        }]);
        assert_eq!(roster[0].os, RunnerOs::Other);
    }

    /// The store half of the right-click "Forget": one name gone, every other
    /// record untouched.
    #[test]
    fn forgetting_a_runner_record_drops_that_name_only() {
        let records = vec![
            RunnerRosterRecord {
                architecture: None,
                labels: None,
                name: "ubu-9ec2".to_owned(),
                os: "linux".to_owned(),
                last_seen: now_unix(),
                org: "acme".to_owned(),
            },
            RunnerRosterRecord {
                architecture: None,
                labels: None,
                name: "ubu-29ca".to_owned(),
                os: "linux".to_owned(),
                last_seen: now_unix(),
                org: "acme".to_owned(),
            },
        ];
        let kept = forget_runner_record(&records, "acme", "ubu-9ec2");
        assert_eq!(
            kept.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            vec!["ubu-29ca"]
        );
    }

    /// A name two orgs share is only forgotten where the operator clicked:
    /// the forget is computed over one org's slice, and
    /// `Store::set_runner_roster_for_org` replaces only that slice.
    #[test]
    fn forgetting_a_runner_forgets_it_in_one_org_only() {
        let shared = |org: &str| RunnerRosterRecord {
            architecture: None,
            labels: None,
            name: "runner-x".to_owned(),
            os: "linux".to_owned(),
            last_seen: now_unix(),
            org: org.to_owned(),
        };
        let records = vec![shared("acme"), shared("beta")];
        let kept = forget_runner_record(&records, "acme", "runner-x");
        assert!(kept.is_empty(), "acme's slice loses the name");
        assert_eq!(
            roster_for_org(&records, "beta").len(),
            1,
            "beta's slice was never part of the computation"
        );
    }

    // MARK: - Fixture

    /// The runner fixture carries what the label UI paints — a custom label, a
    /// GitHub one, a remembered absence nobody recorded labels for, a listed
    /// group label and labels a click could add — and splits nothing, because
    /// its listed label is one no runner carries. The suite's group assertions
    /// read the plain `OS · ARCH` groups.
    #[test]
    fn the_runner_fixture_covers_every_label_rendering() {
        let view = runners_view(
            &fixture_state(now()),
            &[FIXTURE_GROUP_LABEL.to_owned()],
            now_unix(),
        );
        let editor = &view["groupLabels"];
        assert_eq!(editor["rows"][0]["label"], FIXTURE_GROUP_LABEL);
        assert_eq!(
            editor["rows"][0]["carriers"],
            "no runner carries this label"
        );
        assert_eq!(editor["seen"], json!(["gpu", "xcode-16"]));
        let rows = rows(&view);
        assert!(rows
            .iter()
            .all(|row| !row["groupSplit"].as_bool().unwrap_or(true)));
        assert!(rows
            .iter()
            .any(|row| row["labelsText"] == viewmodel::dashboard::LABELS_NOT_RECORDED));
        let kinds: Vec<&str> = rows
            .iter()
            .filter_map(|row| row["labelChips"].as_array())
            .flatten()
            .filter_map(|chip| chip["kind"].as_str())
            .collect();
        assert!(kinds.contains(&"custom") && kinds.contains(&"standard"));
    }

    /// The dumped fixtures are what the Playwright suite renders, so the state
    /// behind them has to actually contain the cases those tests claim to
    /// cover — otherwise the suite passes against a payload with nothing in it.
    #[test]
    fn the_fixture_covers_every_rendering_the_panels_have() {
        let state = fixture_state(now());
        let repos = repos_view(&state, now());
        let rows = rows(&repos);
        assert_eq!(rows.len(), 6);

        let texts: Vec<Vec<&str>> = rows
            .iter()
            .map(|row| {
                row["cells"]
                    .as_array()
                    .expect("cells")
                    .iter()
                    .map(|c| c["text"].as_str().expect("text"))
                    .collect()
            })
            .collect();
        let flat: Vec<&str> = texts.iter().flatten().copied().collect();
        assert!(flat.contains(&"—"), "an unknown count");
        assert!(flat.contains(&"0"), "a genuine zero beside it");
        assert!(flat.contains(&"·"), "a repo with nothing running");
        assert!(
            rows.iter().any(|r| r["blinking"] == true),
            "a repo parked at an approval gate"
        );
        assert!(
            rows.iter().any(|r| r["dotColor"] == color::hex(color::RED)),
            "a failing repo"
        );
        assert!(
            rows.iter()
                .any(|r| r["dotColor"] == color::hex(color::MUTED)),
            "an unreachable repo"
        );
        assert_eq!(repos["health"]["text"], "✓ 4/6 healthy");

        let runners = runners_view(
            &state,
            &[],
            u64::try_from(now().timestamp()).expect("post-epoch"),
        );
        let kinds: Vec<&str> = super::tests::rows(&runners)
            .iter()
            .map(|r| r["kind"].as_str().expect("kind"))
            .collect();
        assert!(kinds.contains(&"registered"));
        assert!(kinds.contains(&"absent"));
        assert_eq!(runners["trailing"], "3/4 · 1 missing");
        assert_eq!(
            runners["chips"],
            json!(["macOS 2/2", "Linux 1/2", "Windows 0/0"]),
            "the Windows slot is empty on purpose — the fixture has to prove a \
             tracked platform still gets its chip at zero"
        );
        // `ubu-spare` is the offline runner, so the dumped fixture exercises a
        // non-zero OFFLINE stat. A fixture that only ever showed 0 could not
        // tell the amber rule from the muted one.
        assert_eq!(
            runners["stats"][2],
            json!({ "label": "OFFLINE", "value": "1", "color": color::hex(color::AMBER) })
        );
    }

    // MARK: - GitHub availability (the conjunction chip)

    fn service_status(actions: servicestatus::ComponentStatus) -> servicestatus::ServiceStatus {
        servicestatus::ServiceStatus {
            component: Some(actions),
            incident: None,
        }
    }

    /// A fleet in the 2026-08-06 shape: both macs up, every Linux runner dark.
    fn linux_dark() -> GitHubState {
        with_runners(
            &[
                runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle),
                runner("ubu-1", RunnerOs::Linux, RunnerState::Offline),
            ],
            &[],
        )
    }

    /// Both panels carry the chip — a tile's Full view shows only one of
    /// them, so one shared element would be orphaned from the other.
    #[test]
    fn both_panels_carry_the_availability_chip() {
        let state = linux_dark();
        for view in [
            repos_view(&state, now()),
            runners_view(&state, &[], now_unix()),
        ] {
            assert!(
                view["availability"]["label"].is_string(),
                "every payload carries a verdict"
            );
        }
    }

    /// The row that earns the feature: GitHub says Actions is fine, our Linux
    /// runners are dark anyway. Red, and it names the platform.
    #[test]
    fn operational_github_with_a_dark_platform_is_red_and_blames_us() {
        let mut state = linux_dark();
        state.apply_service_status(service_status(servicestatus::ComponentStatus::Operational));
        let chip = &runners_view(&state, &[], now_unix())["availability"];
        assert_eq!(chip["label"], github::status::ITS_US_LABEL);
        assert_eq!(chip["color"], color::hex(color::RED));
        assert!(
            chip["detail"].as_str().expect("detail").contains("Linux"),
            "{chip}"
        );
    }

    /// The 2026-08-06 reading: same dark fleet, but GitHub is admitting to it.
    /// Amber, not red — nobody needs to SSH anywhere.
    #[test]
    fn a_major_outage_is_red_and_says_so_even_with_a_dark_platform() {
        let mut state = linux_dark();
        state.apply_service_status(servicestatus::ServiceStatus {
            component: Some(servicestatus::ComponentStatus::MajorOutage),
            incident: Some(servicestatus::Incident {
                name: "Incident with Actions".to_owned(),
                impact: "critical".to_owned(),
            }),
        });
        let chip = &runners_view(&state, &[], now_unix())["availability"];
        assert_eq!(chip["label"], github::status::MAJOR_OUTAGE_LABEL);
        assert_eq!(chip["color"], color::hex(color::RED));
        // Red is shared with `Fleet Down`; the label is what says whose problem
        // it is, and the detail is what says the dark runners are expected.
        let detail = chip["detail"].as_str().expect("detail");
        assert!(detail.contains("expected"), "{detail}");
        assert!(detail.contains("Linux"), "{detail}");
        assert!(detail.contains("Incident with Actions"), "{detail}");
    }

    /// The 2026-08-07 screenshot, pinned at the panel. A laptop woke from a
    /// night's sleep, the runner list was hours old, and the chip painted a red
    /// "Fleet Down" while all twelve runners were online.
    ///
    /// The freshness window is the Runners footer's own, so the two agree by
    /// construction: one second inside it the chip still blames the fleet, one
    /// second outside it stops.
    #[test]
    fn a_runner_list_older_than_its_stale_window_stops_blaming_the_fleet() {
        let mut state = linux_dark();
        state.apply_service_status(service_status(servicestatus::ComponentStatus::Operational));

        let fresh =
            &runners_view(&state, &[], now_unix() + RUNNERS_STALE_AFTER_SECS)["availability"];
        assert_eq!(
            fresh["label"],
            github::status::ITS_US_LABEL,
            "at the edge of the window the reading still counts"
        );
        assert_eq!(fresh["color"], color::hex(color::RED));

        let stale =
            &runners_view(&state, &[], now_unix() + RUNNERS_STALE_AFTER_SECS + 1)["availability"];
        assert_ne!(
            stale["label"],
            github::status::ITS_US_LABEL,
            "one second past it, the fleet half can no longer be vouched for"
        );
        assert_ne!(stale["color"], color::hex(color::RED));
        assert!(
            stale["detail"]
                .as_str()
                .expect("detail")
                .contains("says nothing about our own fleet"),
            "…and it must not claim the fleet is healthy either: {stale}"
        );
    }

    /// Amber is reserved for "GitHub is slow" — the two middle Statuspage
    /// states — so it reads apart from a major outage at a glance.
    #[test]
    fn a_degraded_github_is_amber_and_named_as_degraded() {
        for actions in [
            servicestatus::ComponentStatus::DegradedPerformance,
            servicestatus::ComponentStatus::PartialOutage,
        ] {
            let mut state = linux_dark();
            state.apply_service_status(service_status(actions));
            let chip = &runners_view(&state, &[], now_unix())["availability"];
            assert_eq!(chip["label"], github::status::DEGRADED_LABEL, "{actions:?}");
            assert_eq!(chip["color"], color::hex(color::AMBER), "{actions:?}");
        }
    }

    /// Green is the dim one: this sits on two headers permanently, and the
    /// resting state of an always-on cockpit should not shout.
    #[test]
    fn a_healthy_fleet_under_a_healthy_github_is_dim_green() {
        let mut state = with_runners(&[runner("mac-s1", RunnerOs::MacOs, RunnerState::Idle)], &[]);
        state.apply_service_status(service_status(servicestatus::ComponentStatus::Operational));
        let chip = &runners_view(&state, &[], now_unix())["availability"];
        assert_eq!(chip["label"], github::status::ALL_GOOD_LABEL);
        assert_eq!(chip["color"], color::hex(color::GREEN_DIM));
    }

    /// Unreachable is not operational. Before the first read — and after a
    /// failed one — the chip is muted and says so, never green.
    #[test]
    fn an_unread_status_page_is_muted_and_never_green() {
        let state = linux_dark();
        let chip = &runners_view(&state, &[], now_unix())["availability"];
        assert_eq!(chip["label"], github::status::UNKNOWN_LABEL);
        assert_eq!(chip["color"], color::hex(color::MUTED));
        assert_ne!(chip["color"], color::hex(color::GREEN_DIM));
    }

    /// A failed refresh keeps the last good reading rather than falling back to
    /// unknown — GitHub's status does not change on the timescale of one
    /// dropped request, and flipping "it's GitHub" back to a red "it's us" on a
    /// single timeout is the misdirection this verdict exists to prevent.
    #[test]
    fn a_failed_refresh_keeps_the_last_good_verdict_and_notes_why() {
        let mut state = linux_dark();
        state.apply_service_status(service_status(servicestatus::ComponentStatus::MajorOutage));
        state.apply_service_status_error("couldn't reach GitHub's status page");
        let chip = &runners_view(&state, &[], now_unix())["availability"];
        assert_eq!(
            chip["label"],
            github::status::MAJOR_OUTAGE_LABEL,
            "the verdict survives"
        );
        assert!(
            chip["detail"]
                .as_str()
                .expect("detail")
                .contains("couldn't reach"),
            "…and explains why it is not newer: {chip}"
        );
    }

    /// The chip renders with no token at all. "GitHub is on fire" is most
    /// useful precisely when the panel is otherwise blank, and the statuspage
    /// needs no credential to say it.
    #[test]
    fn the_chip_renders_on_an_unauthenticated_panel() {
        let mut state = GitHubState::new();
        state.apply_unauthenticated();
        state.apply_service_status(service_status(servicestatus::ComponentStatus::MajorOutage));
        let view = runners_view(&state, &[], now_unix());
        assert_eq!(view["message"]["text"], UNAUTHENTICATED_MESSAGE);
        assert_eq!(
            view["availability"]["label"],
            github::status::MAJOR_OUTAGE_LABEL
        );
        assert_eq!(view["availability"]["color"], color::hex(color::RED));
    }
}
