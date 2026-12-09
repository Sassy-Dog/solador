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
mod tests;
