//! PAT-authenticated GitHub REST client. Port of
//! `GitHubService`, plus the per-repo and
//! per-org fetch orchestration from `GHWorkflowsService` /
//! `GHRunnersService`.
//!
//! Read-only: REST GETs, plus one `POST /graphql` for the one thing REST
//! cannot answer (the Projects v2 board column behind [`ready`]). The token is
//! a fine-grained PAT and travels in an `Authorization: Bearer` header — never
//! in a URL, which is what keeps it out of `reqwest`'s error strings and any
//! log line built from them.

use chrono::{DateTime, Utc};
use fault::Fault;
use futures_util::future::join4;
use serde::Deserialize;

use crate::discovery;
use crate::link;
use crate::ready;
use crate::roster::{apply_fetch, RosterUpdate, RunnerRosterEntry};
use crate::runners::{self, RunnersResponse};
use crate::workflows::{self, RepoCounts, RepoWorkflowHealth, WorkflowRun, WorkflowRunsResponse};

pub const DEFAULT_BASE_URL: &str = "https://api.github.com";
pub const API_VERSION: &str = "2022-11-28";

/// The operator-facing name of what failed, and the only thing
/// [`Fault::message`] interpolates.
const VENDOR: &str = "GitHub";

/// How many runs the Repos panel classifies per repo.
const RUNS_PER_PAGE: &str = "30";
/// Page size of the org-runners walk; the walk follows `Link: rel="next"`, so
/// an org with more runners than this is read page by page, never truncated.
const RUNNERS_PER_PAGE: &str = "100";

/// The discovery walk's page backstop: 50 pages × 100 per page = 5,000 repos.
/// An organization this cockpit watches can hold close to a thousand, and the
/// repos screen searches the whole list, so the cap sits well past that.
/// Hitting it sets [`discovery::AccessibleRepos::truncated`] rather than
/// looping on.
pub const DISCOVERY_PAGE_CAP: usize = 50;
/// Pages of 100 the open-PR walk reads before refusing: 1,000 open PRs. Past
/// it the walk reports [`GitHubError::TooManyToCount`], never a truncation.
pub const PULLS_PAGE_CAP: usize = 10;
/// Pages of 100 the org-runners walk reads before refusing: 1,000 runners, as
/// [`PULLS_PAGE_CAP`] is 1,000 PRs. Past it the walk reports
/// [`GitHubError::TooManyToCount`] rather than hand the roster a partial list
/// it would read as the whole registered set.
pub const RUNNERS_PAGE_CAP: usize = 10;
/// The author Dependabot's pull requests carry: its GitHub App's bot login.
pub const DEPENDABOT_LOGIN: &str = "dependabot[bot]";

#[derive(Debug, thiserror::Error)]
pub enum GitHubError {
    #[error("not authenticated with GitHub")]
    NotAuthenticated,
    /// 403 with `X-RateLimit-Remaining: 0`. `reset` is `None` when GitHub did
    /// not send `X-RateLimit-Reset` — an unknown reset time, not "now".
    #[error("GitHub rate limit exceeded")]
    RateLimited { reset: Option<DateTime<Utc>> },
    #[error("GitHub returned HTTP {0}")]
    HttpStatus(u16),
    #[error("unreachable: {0}")]
    Unreachable(String),
    #[error("could not decode the GitHub payload: {0}")]
    DecodeFailed(String),
    /// The collection paginates by cursor, so the `per_page=1` last-page trick
    /// cannot count it. Deliberately an error: the alternative is reporting the
    /// page size as the total and undercounting every repo.
    #[error("cannot count via the last-page trick (cursor pagination)")]
    UnsupportedPagination,
    /// GraphQL refused a field with `FORBIDDEN`: the token can read the repo
    /// but not its boards. The one cause of a missing READY that is the
    /// operator's to fix, so it gets the sentence that names the permission.
    /// Carries GitHub's message, which is what the Repos footer prints.
    #[error("GitHub refused the board read: {0}")]
    ProjectsForbidden(String),
    /// The board walk could not produce a number for any other reason — an
    /// `errors[]` entry of another type, a `null` where a field should be, a
    /// repo GitHub reports as absent, an issue on more boards than the walk
    /// asks for, a walk past its page cap, or a slug that will not split into
    /// `owner`/`name`. The reason is the sentence: none of these is a
    /// permission, and telling the operator to grant one would be wrong.
    #[error("GitHub could not answer the board read: {0}")]
    BoardUnavailable(String),
    /// A list walk reached its page cap with more pages advertised. The count
    /// would be a truncation, so there is none; the reason names the cap.
    #[error("too many to count: {0}")]
    TooManyToCount(String),
}

impl GitHubError {
    /// Cause-specific guidance, so the operator chases the right layer.
    ///
    /// Every state the `fault` vocabulary names renders through it (#354),
    /// with the one thing only this crate knows appended: the Settings tab that
    /// holds the PAT, the instant a rate limit resets, the network to check. A
    /// stock sentence is the floor a message may not fall below, never a cap on
    /// how specific one may be — and this arm set was the bar #354 was held to,
    /// so nothing here got shorter by being migrated.
    ///
    /// [`GitHubError::UnsupportedPagination`] keeps its own sentence because
    /// the vocabulary has no word for it and must not be stretched to invent
    /// one: it is not a transport failure at all, it is this build declining to
    /// report a count it cannot obtain.
    #[must_use]
    pub fn user_message(&self) -> String {
        match self {
            GitHubError::NotAuthenticated => {
                format!(
                    "{} → Sources → GitHub",
                    Fault::CredentialRejected.message(VENDOR)
                )
            }
            GitHubError::RateLimited { reset: Some(reset) } => format!(
                "{}. Resets at {}.",
                Fault::RateLimited.message(VENDOR),
                reset.format("%Y-%m-%d %H:%M:%SZ")
            ),
            GitHubError::RateLimited { reset: None } => Fault::RateLimited.message(VENDOR),
            // A 404 here is a repo the PAT cannot see, not an account that does
            // not exist, so the status stays the sharpest true thing said —
            // see `fault::http_status_message`.
            GitHubError::HttpStatus(code) => fault::http_status_message(*code, VENDOR),
            GitHubError::Unreachable(_) => format!(
                "{} — check the network connection",
                Fault::Unreachable.message(VENDOR)
            ),
            GitHubError::DecodeFailed(_) => format!(
                "{} — likely an API contract change",
                Fault::Undecodable.message(VENDOR)
            ),
            GitHubError::UnsupportedPagination => {
                "GitHub paginates this collection by cursor, so the count is unavailable.".into()
            }
            // Their own sentences for the same reason as above: neither is a
            // transport failure the vocabulary has a word for. A refused field
            // is a fine-grained PAT never granted the org's Projects
            // permission, which no HTTP status ever says; everything else
            // names its own cause rather than pointing at a permission the
            // operator may well hold.
            GitHubError::ProjectsForbidden(_) => {
                "GitHub refused the board read — grant the token Projects (read) for the org".into()
            }
            GitHubError::BoardUnavailable(reason) => {
                format!("GitHub could not answer the board read — {reason}")
            }
            GitHubError::TooManyToCount(reason) => {
                format!("GitHub has more than this build will count — {reason}")
            }
        }
    }
}

pub struct GitHubClient {
    base_url: String,
    token: String,
    http: reqwest::Client,
}

impl GitHubClient {
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        Self::with_base_url(DEFAULT_BASE_URL, token)
    }

    /// # Invariant: no credentials in `base_url`
    ///
    /// `base_url` must be scheme/host/port only. The token is a separate
    /// argument and travels only via `bearer_auth()`, which puts it in a
    /// header. URLs leak where headers do not: `reqwest` attaches the request
    /// URL to its errors and does not redact userinfo, so anything embedded
    /// here can reach a log line or an operator-facing error string.
    ///
    /// Exists so tests (and only tests) can point the client at a mock server.
    #[must_use]
    pub fn with_base_url(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        GitHubClient {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            token: token.into(),
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(15))
                // GitHub's REST API rejects requests without a User-Agent with
                // a blanket 403, token permissions notwithstanding. reqwest
                // sends none by default (URLSession always does, which is why
                // The original port never hit this). Observed live, issue #186.
                .user_agent(concat!("Solador/", env!("CARGO_PKG_VERSION")))
                .build()
                .expect("reqwest client"),
        }
    }

    /// Whether a usable token is loaded — without exposing it.
    #[must_use]
    pub fn has_token(&self) -> bool {
        !self.token.is_empty()
    }

    /// An authenticated GET against an arbitrary REST endpoint, returning the
    /// raw body.
    pub async fn get_raw(&self, path: &str, query: &[(&str, &str)]) -> Result<String, GitHubError> {
        Ok(self.get(path, query).await?.body)
    }

    /// The one REST request path every endpoint goes through: bearer auth, the
    /// two GitHub-mandated headers, [`classify_status`], body read.
    ///
    /// Unlike `crates/agentclient`, which pins an exact 200 against an agent we
    /// ship ourselves, the classification accepts any 2xx — see
    /// [`classify_status`] for why.
    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Response, GitHubError> {
        if !self.has_token() {
            return Err(GitHubError::NotAuthenticated);
        }
        let resp = self
            .http
            .get(format!("{}{path}", self.base_url))
            .query(query)
            .bearer_auth(&self.token)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", API_VERSION)
            .send()
            .await
            .map_err(|e| GitHubError::Unreachable(e.to_string()))?;

        let link = header(&resp, "link");
        classify_status(&resp)?;

        let body = resp
            .text()
            .await
            .map_err(|e| GitHubError::Unreachable(e.to_string()))?;
        Ok(Response { body, link })
    }

    /// The GraphQL counterpart of [`Self::get`]: one `POST /graphql` with the
    /// same bearer auth and version header and the same [`classify_status`],
    /// returning the raw envelope.
    ///
    /// Only the HTTP layer is classified here. GraphQL reports a refused
    /// field — and a spent rate limit — as a 200 with `errors[]`, so the
    /// caller decodes the envelope and decides; this method must not read a
    /// 200 as consent.
    async fn post_graphql(
        &self,
        query: &str,
        variables: serde_json::Value,
    ) -> Result<String, GitHubError> {
        if !self.has_token() {
            return Err(GitHubError::NotAuthenticated);
        }
        let resp = self
            .http
            .post(format!("{}/graphql", self.base_url))
            .bearer_auth(&self.token)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", API_VERSION)
            .json(&serde_json::json!({ "query": query, "variables": variables }))
            .send()
            .await
            .map_err(|e| GitHubError::Unreachable(e.to_string()))?;

        classify_status(&resp)?;
        resp.text()
            .await
            .map_err(|e| GitHubError::Unreachable(e.to_string()))
    }

    /// Open issues in the project board's `Ready` column — the groomed,
    /// dispatchable backlog. Requires the PAT's org **Projects (read)**
    /// permission on top of Issues.
    ///
    /// Walks the repo's open issues page by page (see [`ready`] for why the
    /// read is issue-side) and stops at [`ready::PAGE_CAP`] with an error
    /// rather than a number: the pages read so far are an undercount.
    pub async fn ready_issue_count(&self, repo: &str) -> Result<u32, GitHubError> {
        let (owner, name) = repo
            .split_once('/')
            .filter(|(o, n)| !o.is_empty() && !n.is_empty())
            .ok_or_else(|| {
                GitHubError::BoardUnavailable(format!("not an owner/name slug: {repo}"))
            })?;
        let mut total = 0u32;
        let mut after: Option<String> = None;
        for _ in 0..ready::PAGE_CAP {
            let body = self
                .post_graphql(
                    ready::QUERY,
                    serde_json::json!({ "owner": owner, "name": name, "after": after }),
                )
                .await?;
            // A body that is JSON but not the shape this decoder expects is
            // named — the stock "likely an API contract change" is what the
            // footer read for five repos while the actual reason was one
            // nullable slot the decoder had not allowed for, and the serde
            // message says which field. A body that is not JSON at all (a
            // captive portal, a truncated read) stays the transport-level
            // `DecodeFailed` the REST paths report for it. serde's position
            // is dropped: the footer groups segments by exact text, and a
            // line/column would make every repo its own segment.
            let envelope: ready::Envelope =
                serde_json::from_str(&body).map_err(|e| match e.classify() {
                    serde_json::error::Category::Data => GitHubError::BoardUnavailable(format!(
                        "unexpected response shape ({})",
                        e.to_string().split(" at line ").next().unwrap_or_default()
                    )),
                    _ => decode_failed(e),
                })?;
            let page = ready::count_page(envelope).map_err(|e| match e {
                // GraphQL's own classification: a spent budget is the same
                // state the REST 403-with-zero-remaining is, and a refused
                // field is the permission. Anything else is unavailable
                // for the reason GitHub gave.
                ready::PageError::Refused {
                    error_type,
                    message,
                } => match error_type.as_str() {
                    "RATE_LIMITED" => GitHubError::RateLimited { reset: None },
                    "FORBIDDEN" | "INSUFFICIENT_SCOPES" => GitHubError::ProjectsForbidden(message),
                    _ => GitHubError::BoardUnavailable(message),
                },
                // No `errors[]` to classify, but a null board item is what an
                // unreadable board looks like, so the likely cause is named
                // as likely — not asserted the way `FORBIDDEN` is. No slug:
                // the footer groups by exact text so a portfolio says this
                // once, and the rows carrying the dash are on screen already.
                // "The board's owner", not "the org": a user-owned board or
                // another org's is the same null under a token scoped
                // elsewhere.
                ready::PageError::NullField => GitHubError::BoardUnavailable(
                    "an issue's board items came back null with no error attached — \
                     likely the token lacks Projects (read) for the board's owner"
                        .into(),
                ),
                ready::PageError::NoRepository => {
                    GitHubError::BoardUnavailable(format!("no such repository: {repo}"))
                }
                ready::PageError::TooManyBoards => GitHubError::BoardUnavailable(format!(
                    "an issue in {repo} sits on more than {} boards",
                    ready::PROJECT_ITEMS_PER_ISSUE
                )),
            })?;
            total += page.ready;
            match page.next {
                Some(cursor) => after = Some(cursor),
                None => return Ok(total),
            }
        }
        Err(GitHubError::BoardUnavailable(format!(
            "{repo} has more than {} open issues; the count would be a truncation",
            ready::PAGE_CAP * ready::ISSUES_PER_PAGE as usize
        )))
    }

    /// Every repository the token can access — what Settings' repo search
    /// looks through.
    ///
    /// `GET /user/repos`, 100 per page, server-side `full_name` sort (a
    /// stable order the client does not have to invent), walking each
    /// advertised `rel="next"` up to [`DISCOVERY_PAGE_CAP`] pages. The cap is
    /// a runaway backstop well past the largest organization this cockpit
    /// watches, and hitting it is **reported** (`truncated`) rather than
    /// silent — a search that quietly dropped page fifty-one would read as
    /// "covered everything" to the one operator it did not. Settings-time
    /// only, never the poll loop: discovery spends requests only when the
    /// operator opens a GitHub account's editor.
    pub async fn list_accessible_repos(&self) -> Result<discovery::AccessibleRepos, GitHubError> {
        let mut repos = Vec::new();
        for page in 1..=DISCOVERY_PAGE_CAP {
            let page_query = page.to_string();
            let resp = self
                .get(
                    "/user/repos",
                    &[
                        ("per_page", "100"),
                        ("sort", "full_name"),
                        ("page", &page_query),
                    ],
                )
                .await?;
            let dtos: Vec<discovery::UserRepoDto> =
                serde_json::from_str(&resp.body).map_err(decode_failed)?;
            repos.extend(discovery::map(dtos));
            if !link::has_next_page(resp.link.as_deref()) {
                return Ok(discovery::AccessibleRepos {
                    repos,
                    truncated: false,
                });
            }
        }
        Ok(discovery::AccessibleRepos {
            repos,
            truncated: true,
        })
    }

    /// Total number of branches for a repo.
    pub async fn branch_count(&self, repo: &str) -> Result<u32, GitHubError> {
        self.open_count(&format!("/repos/{repo}/branches"), &[])
            .await
    }

    /// The **open** pull requests for a repo: how many, and how many of those
    /// Dependabot opened. Requires the PAT's Pull requests (read) permission.
    ///
    /// A walk of the list, 100 per page, rather than [`Self::open_count`]'s
    /// `per_page=1` trick: the trick yields a total but never an author. For a
    /// repo with up to 100 open PRs it is still exactly one request. Both
    /// numbers come from the one walk, so they are known or unknown together;
    /// past [`PULLS_PAGE_CAP`] pages it refuses rather than undercount.
    pub async fn open_pull_requests(&self, repo: &str) -> Result<PullRequestCounts, GitHubError> {
        let mut counts = PullRequestCounts::default();
        for page in 1..=PULLS_PAGE_CAP {
            let page_query = page.to_string();
            let resp = self
                .get(
                    &format!("/repos/{repo}/pulls"),
                    &[
                        ("state", "open"),
                        ("per_page", "100"),
                        ("page", &page_query),
                    ],
                )
                .await?;
            let pulls: Vec<PullDto> = serde_json::from_str(&resp.body).map_err(decode_failed)?;
            let dependabot = pulls
                .iter()
                .filter(|pr| {
                    pr.user
                        .as_ref()
                        .is_some_and(|u| u.login == DEPENDABOT_LOGIN)
                })
                .count();
            counts.open += u32::try_from(pulls.len()).unwrap_or(u32::MAX);
            counts.dependabot += u32::try_from(dependabot).unwrap_or(u32::MAX);
            if !link::has_next_page(resp.link.as_deref()) {
                return Ok(counts);
            }
        }
        Err(GitHubError::TooManyToCount(format!(
            "{repo} has more than {} open pull requests",
            PULLS_PAGE_CAP * 100
        )))
    }

    /// Open issue+PR count, read from the repo object's accurate
    /// `open_issues_count`. GitHub counts every pull request as an issue, so
    /// this is `open issues + open PRs`; callers subtract the open-PR count for
    /// a pure open-issue count.
    ///
    /// This deliberately does NOT use the `/issues` list endpoint: `/issues`
    /// serves cursor-based pagination (`rel="next"` with an opaque `after=`
    /// cursor, no `rel="last"`), so the `per_page=1` last-page trick cannot
    /// count it and would silently undercount every repo with >1 open issue
    /// to 1.
    pub async fn open_issues_including_prs_count(&self, repo: &str) -> Result<u32, GitHubError> {
        let body = self.get_raw(&format!("/repos/{repo}"), &[]).await?;
        let repo: RepoDto = serde_json::from_str(&body).map_err(decode_failed)?;
        Ok(repo.open_issues_count)
    }

    /// The cheap `per_page=1` + `Link: rel="last"` count: with one item per
    /// page, the last page number equals the total.
    ///
    /// Falls back to the returned array's length only when there is genuinely a
    /// single page (no `Link` header at all). When the header advertises a
    /// `rel="next"` but no `rel="last"`, the total is unknowable via this trick,
    /// so this errors rather than silently undercounting to the page size.
    async fn open_count(&self, path: &str, extra: &[(&str, &str)]) -> Result<u32, GitHubError> {
        let mut query = vec![("per_page", "1")];
        query.extend_from_slice(extra);
        let resp = self.get(path, &query).await?;

        if let Some(last) = link::last_page(resp.link.as_deref()) {
            return Ok(last);
        }
        if link::has_next_page(resp.link.as_deref()) {
            // More pages exist but the count is unknowable from the header —
            // refuse to lie with a per_page=1 undercount.
            return Err(GitHubError::UnsupportedPagination);
        }
        // Single page: the body IS the collection. A body that is not an array
        // is skew, not an empty collection — reporting 0 there would invent a
        // count out of a payload we failed to understand.
        let page: Vec<serde_json::Value> =
            serde_json::from_str(&resp.body).map_err(decode_failed)?;
        Ok(u32::try_from(page.len()).unwrap_or(u32::MAX))
    }

    /// Recent workflow runs for one repo — the Repos panel's raw input.
    pub async fn workflow_runs(&self, repo: &str) -> Result<Vec<WorkflowRun>, GitHubError> {
        let body = self
            .get_raw(
                &format!("/repos/{repo}/actions/runs"),
                &[("per_page", RUNS_PER_PAGE)],
            )
            .await?;
        let resp: WorkflowRunsResponse = serde_json::from_str(&body).map_err(decode_failed)?;
        Ok(resp.workflow_runs)
    }

    /// One repo's full health row.
    ///
    /// Infallible on purpose: a repo whose runs cannot be fetched comes back
    /// [`RepoWorkflowHealth::unreachable`] so one failing repo never takes the
    /// rest of the panel with it. That row carries the failure's
    /// [`GitHubError::user_message`] as `unreadable_reason`.
    ///
    /// The four side counts are best-effort and fired concurrently. Any of
    /// them failing — including a PAT missing the Issues, Pull requests or
    /// Projects permission — yields `None`, which renders as "—" and never
    /// marks the repo unreachable: its runs decoded fine, and a missing
    /// permission is not an outage. READY's failure additionally keeps its
    /// [`GitHubError::user_message`] as `ready_error`, because it is the one
    /// count gated by a permission no older guidance names — a `—` there
    /// needs the footer to say why.
    pub async fn repo_health(
        &self,
        repo: &str,
        watched: Option<&[String]>,
        now: DateTime<Utc>,
    ) -> RepoWorkflowHealth {
        let runs = match self.workflow_runs(repo).await {
            Ok(runs) => runs,
            // The classified message, never `Display`: the row says why it
            // could not be read, and a transport error's text can carry more.
            Err(e) => return RepoWorkflowHealth::unreachable_because(repo, e.user_message()),
        };
        let (branches, open_prs, open_issues_incl_prs, ready) = join4(
            self.branch_count(repo),
            self.open_pull_requests(repo),
            self.open_issues_including_prs_count(repo),
            self.ready_issue_count(repo),
        )
        .await;

        workflows::health(
            repo,
            &runs,
            watched,
            RepoCounts {
                remote_branches: branches.ok(),
                open_issues_including_prs: open_issues_incl_prs.ok(),
                open_pull_requests: open_prs.as_ref().ok().map(|c| c.open),
                open_dependabot_prs: open_prs.as_ref().ok().map(|c| c.dependabot),
                ready_issues: ready.as_ref().ok().copied(),
                ready_error: ready.err().map(|e| e.user_message()),
            },
            now,
        )
    }

    /// Every self-hosted runner registered with the org.
    ///
    /// A walk of `/orgs/{org}/actions/runners`, 100 per page, following the
    /// `Link: rel="next"` header; past [`RUNNERS_PAGE_CAP`] pages it refuses
    /// with [`GitHubError::TooManyToCount`] and never returns a partial list
    /// as `Ok`, because the roster reads the result as the complete registered
    /// set and would mark every runner beyond it absent.
    ///
    /// This is not a snapshot: the endpoint pages by offset and runners
    /// register and deregister while the walk runs, so a deregistration
    /// between two page reads can shift a runner across a page boundary.
    /// Runners are de-duplicated by `id`; one skipped by a shift reads as
    /// absent (amber `recycling`) for a single poll, which the roster's grace
    /// window absorbs.
    pub async fn org_runners(&self, org: &str) -> Result<Vec<runners::GhRunner>, GitHubError> {
        let mut all: Vec<runners::GhRunner> = Vec::new();
        for page in 1..=RUNNERS_PAGE_CAP {
            let page_query = page.to_string();
            let resp = self
                .get(
                    &format!("/orgs/{org}/actions/runners"),
                    &[("per_page", RUNNERS_PER_PAGE), ("page", &page_query)],
                )
                .await?;
            let decoded: RunnersResponse =
                serde_json::from_str(&resp.body).map_err(decode_failed)?;
            for runner in runners::map(&decoded.runners) {
                if !all.iter().any(|seen| seen.id == runner.id) {
                    all.push(runner);
                }
            }
            if !link::has_next_page(resp.link.as_deref()) {
                return Ok(all);
            }
        }
        Err(GitHubError::TooManyToCount(format!(
            "{org} has more than {} self-hosted runners",
            RUNNERS_PAGE_CAP * 100
        )))
    }

    /// Fetch the org's runners and fold them into `roster`.
    ///
    /// The roster is only ever advanced through here, and this only returns
    /// `Ok` on a successful fetch — so a failing GitHub leaves the caller
    /// holding its previous roster with every absence clock frozen at the last
    /// successful poll.
    pub async fn runner_roster(
        &self,
        org: &str,
        roster: &[RunnerRosterEntry],
        now: DateTime<Utc>,
        grace_secs: i64,
    ) -> Result<RosterUpdate, GitHubError> {
        let registered = self.org_runners(org).await?;
        Ok(apply_fetch(roster, &registered, now, grace_secs))
    }
}

struct Response {
    body: String,
    link: Option<String>,
}

/// One repo's open pull requests, as [`GitHubClient::open_pull_requests`]
/// counted them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PullRequestCounts {
    pub open: u32,
    /// Of `open`, those whose author is [`DEPENDABOT_LOGIN`].
    pub dependabot: u32,
}

/// Minimal decode of one `GET /repos/{owner}/{repo}/pulls` entry: only its
/// author. `user` is nullable for a deleted ("ghost") account.
#[derive(Debug, Deserialize)]
struct PullDto {
    user: Option<PullUserDto>,
}

#[derive(Debug, Deserialize)]
struct PullUserDto {
    login: String,
}

/// Minimal decode of `GET /repos/{owner}/{repo}` — only the accurate
/// `open_issues_count` (open issues + open PRs) the Repos panel needs.
#[derive(Debug, Clone, Deserialize)]
pub struct RepoDto {
    pub open_issues_count: u32,
}

fn header(resp: &reqwest::Response, name: &str) -> Option<String> {
    resp.headers().get(name)?.to_str().ok().map(str::to_string)
}

/// The one status classification both transports share, so REST and GraphQL
/// cannot disagree about what a 401 or a 403 means.
///
/// Accepts any 2xx: GitHub is a third-party API whose success codes are its
/// own to choose, and a client that hard-fails on an unexpected-but-successful
/// code would break on GitHub's schedule rather than ours.
///
/// Reads the rate-limit pair off *this* response. A 403 is only a rate limit
/// when this very response says the budget is spent; a 403 for a missing
/// scope must stay a plain HTTP 403 so the operator fixes the PAT instead of
/// waiting for a reset that will not help.
fn classify_status(resp: &reqwest::Response) -> Result<(), GitHubError> {
    let status = resp.status().as_u16();
    if (200..300).contains(&status) {
        return Ok(());
    }
    let remaining = header(resp, "x-ratelimit-remaining").and_then(|v| v.parse::<u64>().ok());
    let reset = header(resp, "x-ratelimit-reset")
        .and_then(|v| v.parse::<i64>().ok())
        .and_then(|secs| DateTime::from_timestamp(secs, 0));
    Err(match status {
        401 => GitHubError::NotAuthenticated,
        403 if remaining == Some(0) => GitHubError::RateLimited { reset },
        other => GitHubError::HttpStatus(other),
    })
}

/// One place that turns a deserialisation failure into `DecodeFailed`, so every
/// endpoint reports an API contract change identically.
fn decode_failed(e: serde_json::Error) -> GitHubError {
    GitHubError::DecodeFailed(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presence::{PresenceState, DEFAULT_GRACE_SECS};
    use crate::runners::{RunnerOs, RunnerState};
    use crate::workflows::RunConclusion;
    use wiremock::matchers::{header as header_matcher, header_exists, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const RUNS_FIXTURE: &str = include_str!("../tests/fixtures/workflow_runs.json");
    const RUNNERS_FIXTURE: &str = include_str!("../tests/fixtures/runners.json");

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-05-29T12:05:00Z")
            .expect("valid timestamp")
            .with_timezone(&Utc)
    }

    fn json(body: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_raw(body, "application/json")
    }

    /// A mock GitHub that answers `route` with `template` and nothing else.
    async fn github_replying(route: &str, template: ResponseTemplate) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(template)
            .mount(&server)
            .await;
        server
    }

    /// The three headers GitHub's REST API expects on every request. The
    /// matchers ARE the assertion: without them the mock never matches and the
    /// call comes back `HttpStatus(404)`.
    #[tokio::test]
    async fn sends_the_bearer_token_and_the_api_version_headers() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/widget/actions/runs"))
            .and(header_matcher("authorization", "Bearer ghp_s3cret"))
            .and(header_matcher("accept", "application/vnd.github+json"))
            .and(header_matcher("x-github-api-version", API_VERSION))
            .and(header_exists("user-agent"))
            .and(query_param("per_page", RUNS_PER_PAGE))
            .respond_with(json(RUNS_FIXTURE))
            .mount(&server)
            .await;

        let runs = GitHubClient::with_base_url(server.uri(), "ghp_s3cret")
            .workflow_runs("acme/widget")
            .await
            .expect("should decode");
        assert_eq!(runs.len(), 6);
        assert_eq!(runs[0].name, "CI");
    }

    const USER_REPOS_FIXTURE: &str = include_str!("../tests/fixtures/user_repos.json");

    /// One page, no `Link` header — the whole answer, and nothing truncated.
    /// The matchers pin the query: 100 per page, server-side `full_name` sort
    /// (a stable order the client does not have to invent).
    #[tokio::test]
    async fn accessible_repos_are_fetched_in_one_sorted_page_when_one_suffices() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/user/repos"))
            .and(query_param("per_page", "100"))
            .and(query_param("sort", "full_name"))
            .and(query_param("page", "1"))
            .respond_with(json(USER_REPOS_FIXTURE))
            .mount(&server)
            .await;

        let found = GitHubClient::with_base_url(server.uri(), "t")
            .list_accessible_repos()
            .await
            .expect("decode");
        assert_eq!(found.repos.len(), 3);
        assert_eq!(found.repos[0].full_name, "acme/gadget");
        assert!(found.repos[1].archived);
        assert!(!found.truncated, "a complete walk is not a truncated one");
    }

    /// A `rel="next"` is an instruction, not a hint: every advertised page is
    /// walked and concatenated in order.
    #[tokio::test]
    async fn discovery_walks_every_advertised_page() {
        let server = MockServer::start().await;
        let next = format!(
            "<{}/user/repos?per_page=100&page=2>; rel=\"next\"",
            server.uri()
        );
        Mock::given(method("GET"))
            .and(path("/user/repos"))
            .and(query_param("page", "1"))
            .respond_with(json(USER_REPOS_FIXTURE).insert_header("link", next.as_str()))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/user/repos"))
            .and(query_param("page", "2"))
            .respond_with(json(r#"[{"full_name":"acme/tail","archived":false,"owner":{"login":"acme","type":"Organization"}}]"#))
            .mount(&server)
            .await;

        let found = GitHubClient::with_base_url(server.uri(), "t")
            .list_accessible_repos()
            .await
            .expect("decode");
        assert_eq!(found.repos.len(), 4);
        assert_eq!(found.repos[3].full_name, "acme/tail");
        assert!(!found.truncated);
    }

    /// The cap is reported, never silent: a walk that stops with more pages
    /// advertised says so, because a search that quietly dropped page
    /// fifty-one would read as "covered everything" to the one operator it
    /// did not.
    #[tokio::test]
    async fn discovery_reports_the_cap_rather_than_walking_forever() {
        let server = MockServer::start().await;
        // Every page advertises another — the pathological endless collection.
        let next = format!(
            "<{}/user/repos?per_page=100&page=99>; rel=\"next\"",
            server.uri()
        );
        Mock::given(method("GET"))
            .and(path("/user/repos"))
            .respond_with(json(USER_REPOS_FIXTURE).insert_header("link", next.as_str()))
            .mount(&server)
            .await;

        let found = GitHubClient::with_base_url(server.uri(), "t")
            .list_accessible_repos()
            .await
            .expect("decode");
        assert_eq!(
            found.repos.len(),
            3 * DISCOVERY_PAGE_CAP,
            "exactly the cap's worth of pages, no more"
        );
        assert!(found.truncated, "the cut must be said out loud");
    }

    /// No token means no request at all — the client must not fire an
    /// unauthenticated call and let GitHub explain the problem.
    #[tokio::test]
    async fn an_empty_token_is_not_authenticated_before_any_request() {
        let server = MockServer::start().await;
        let client = GitHubClient::with_base_url(server.uri(), "");
        assert!(!client.has_token());
        let err = client.workflow_runs("o/r").await.unwrap_err();
        assert!(matches!(err, GitHubError::NotAuthenticated));
        assert!(server
            .received_requests()
            .await
            .unwrap_or_default()
            .is_empty());
    }

    #[tokio::test]
    async fn a_401_is_not_authenticated() {
        let server = github_replying("/repos/o/r/actions/runs", ResponseTemplate::new(401)).await;
        let err = GitHubClient::with_base_url(server.uri(), "stale")
            .workflow_runs("o/r")
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubError::NotAuthenticated), "got {err:?}");
        // The stock sentence plus the tab that holds the PAT — the migration in
        // #354 was not allowed to drop the second half.
        let message = err.user_message();
        assert!(
            message.starts_with(&Fault::CredentialRejected.message("GitHub")),
            "{message}"
        );
        assert!(
            message.ends_with("Settings → Sources → GitHub"),
            "{message}"
        );
    }

    /// A 403 whose response says the budget is spent is a rate limit, and it
    /// carries the reset instant so the panel can say when to look again.
    #[tokio::test]
    async fn a_403_with_no_remaining_budget_is_rate_limited_with_its_reset() {
        let server = github_replying(
            "/repos/o/r/actions/runs",
            ResponseTemplate::new(403)
                .insert_header("x-ratelimit-remaining", "0")
                .insert_header("x-ratelimit-reset", "1780000000"),
        )
        .await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .workflow_runs("o/r")
            .await
            .unwrap_err();
        let GitHubError::RateLimited { reset } = err else {
            panic!("expected RateLimited, got {err:?}");
        };
        assert_eq!(reset, DateTime::from_timestamp(1_780_000_000, 0));
    }

    /// The other 403: a PAT missing a scope. Budget intact, so it must stay a
    /// plain HTTP 403 — telling the operator to wait for a reset would send
    /// them to fix the wrong thing.
    #[tokio::test]
    async fn a_403_with_budget_remaining_is_a_plain_http_error() {
        let server = github_replying(
            "/repos/o/r/actions/runs",
            ResponseTemplate::new(403).insert_header("x-ratelimit-remaining", "4999"),
        )
        .await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .workflow_runs("o/r")
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubError::HttpStatus(403)), "got {err:?}");
        assert!(err.user_message().contains("403"));
    }

    /// A 403 with no rate-limit headers at all is likewise not a rate limit —
    /// "no budget stated" is not "no budget left".
    #[tokio::test]
    async fn a_403_without_rate_limit_headers_is_a_plain_http_error() {
        let server = github_replying("/repos/o/r/actions/runs", ResponseTemplate::new(403)).await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .workflow_runs("o/r")
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubError::HttpStatus(403)), "got {err:?}");
    }

    /// Two different failures must not read identically to the operator. Both
    /// are 5xx, so both name the state as well as the code (#354) — and the
    /// code is still there, which is what keeps them apart.
    #[test]
    fn status_user_messages_name_the_code() {
        assert_eq!(
            GitHubError::HttpStatus(503).user_message(),
            "GitHub is failing on its side (HTTP 503)"
        );
        assert_eq!(
            GitHubError::HttpStatus(500).user_message(),
            "GitHub is failing on its side (HTTP 500)"
        );
    }

    /// A 404 from a repo read is a repo this PAT cannot see, not an account
    /// that does not exist. The vocabulary's account-shaped reading of that
    /// status is the one thing this arm must not borrow.
    #[test]
    fn a_404_is_not_dressed_up_as_a_missing_account() {
        let message = GitHubError::HttpStatus(404).user_message();
        assert_eq!(message, "GitHub returned HTTP 404");
        assert!(!message.contains("account"), "{message}");
    }

    /// An unknown reset must not be dressed up as a timestamp — the message
    /// says the limit was hit and stops there.
    #[test]
    fn a_rate_limit_without_a_reset_does_not_invent_one() {
        let message = GitHubError::RateLimited { reset: None }.user_message();
        assert_eq!(message, Fault::RateLimited.message("GitHub"));
        assert!(!message.contains("Resets"));
    }

    /// …and a known one still reaches the operator. The reset instant is the
    /// single thing this arm knows that the vocabulary cannot, so it survives
    /// the migration or the migration made the message worse.
    #[test]
    fn a_rate_limit_with_a_reset_still_says_when() {
        let message = GitHubError::RateLimited {
            reset: DateTime::from_timestamp(1_780_000_000, 0),
        }
        .user_message();
        assert!(
            message.starts_with(&Fault::RateLimited.message("GitHub")),
            "{message}"
        );
        assert!(
            message.contains("Resets at 2026-05-28 20:26:40Z"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn malformed_json_is_decode_failed() {
        let server = github_replying("/repos/o/r/actions/runs", json("{\"nope\":1}")).await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .workflow_runs("o/r")
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubError::DecodeFailed(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn an_unroutable_host_is_unreachable() {
        let err = GitHubClient::with_base_url("http://127.0.0.1:1", "t")
            .workflow_runs("o/r")
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubError::Unreachable(_)), "got {err:?}");
    }

    // MARK: - The per_page=1 + rel="last" count trick

    #[tokio::test]
    async fn branch_count_reads_the_last_page_number() {
        let server = github_replying(
            "/repos/o/r/branches",
            json("[{\"name\":\"main\"}]").insert_header(
                "link",
                "<https://api.github.com/repositories/1/branches?per_page=1&page=2>; rel=\"next\", \
                 <https://api.github.com/repositories/1/branches?per_page=1&page=37>; rel=\"last\"",
            ),
        )
        .await;
        let count = GitHubClient::with_base_url(server.uri(), "t")
            .branch_count("o/r")
            .await
            .expect("count");
        assert_eq!(count, 37, "page 37 of 1-per-page == 37 branches");
    }

    /// No `Link` header at all is a genuinely single-page result: the body IS
    /// the whole collection, so its length is the count.
    #[tokio::test]
    async fn a_single_page_falls_back_to_the_array_length() {
        let server = github_replying("/repos/o/r/branches", json("[{\"name\":\"main\"}]")).await;
        let count = GitHubClient::with_base_url(server.uri(), "t")
            .branch_count("o/r")
            .await
            .expect("count");
        assert_eq!(count, 1);
    }

    /// An empty collection is a real answer of zero, not an unknown.
    #[tokio::test]
    async fn an_empty_collection_counts_as_zero() {
        let server = github_replying("/repos/o/r/branches", json("[]")).await;
        let count = GitHubClient::with_base_url(server.uri(), "t")
            .branch_count("o/r")
            .await
            .expect("count");
        assert_eq!(count, 0);
    }

    /// The load-bearing one. Cursor pagination advertises `rel="next"` with no
    /// `rel="last"`; the total is unknowable, and answering "1" (the page size)
    /// would undercount every repo with more than one item. It must refuse.
    #[tokio::test]
    async fn cursor_pagination_refuses_to_undercount() {
        let server = github_replying(
            "/repos/o/r/branches",
            json("[{\"name\":\"main\"}]").insert_header(
                "link",
                "<https://api.github.com/repositories/1/branches?per_page=1&after=Y3Vyc29y&page=2>; \
                 rel=\"next\"",
            ),
        )
        .await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .branch_count("o/r")
            .await
            .unwrap_err();
        assert!(
            matches!(err, GitHubError::UnsupportedPagination),
            "a cursor-paginated collection must not report the page size as the total, got {err:?}"
        );
    }

    /// A single-page body that is not an array is skew, not an empty
    /// collection — reporting 0 would invent a count from a payload we failed
    /// to understand.
    #[tokio::test]
    async fn a_non_array_single_page_body_is_decode_failed_not_zero() {
        let server =
            github_replying("/repos/o/r/branches", json("{\"message\":\"Not Found\"}")).await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .branch_count("o/r")
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubError::DecodeFailed(_)), "got {err:?}");
    }

    /// One pull request per entry of `authors`, opened by that login, as
    /// `GET /pulls` serves them.
    fn pulls_by(authors: &[&str]) -> String {
        let entries: Vec<String> = authors
            .iter()
            .enumerate()
            .map(|(i, login)| {
                format!(
                    "{{\"number\":{},\"user\":{{\"login\":\"{login}\"}}}}",
                    i + 1
                )
            })
            .collect();
        format!("[{}]", entries.join(","))
    }

    #[tokio::test]
    async fn open_pull_requests_counts_dependabots_share_of_the_open_list() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/pulls"))
            .and(query_param("state", "open"))
            .and(query_param("per_page", "100"))
            .and(query_param("page", "1"))
            .respond_with(json(&pulls_by(&[
                DEPENDABOT_LOGIN,
                "octocat",
                DEPENDABOT_LOGIN,
            ])))
            .expect(1)
            .mount(&server)
            .await;
        let counts = GitHubClient::with_base_url(server.uri(), "t")
            .open_pull_requests("o/r")
            .await
            .expect("counts");
        assert_eq!(
            counts,
            PullRequestCounts {
                open: 3,
                dependabot: 2
            }
        );
    }

    /// A deleted author arrives as `"user": null`: still an open PR, and not
    /// Dependabot's.
    #[tokio::test]
    async fn a_ghost_author_counts_as_open_but_not_dependabot() {
        let server =
            github_replying("/repos/o/r/pulls", json("[{\"number\":1,\"user\":null}]")).await;
        let counts = GitHubClient::with_base_url(server.uri(), "t")
            .open_pull_requests("o/r")
            .await
            .expect("counts");
        assert_eq!(
            counts,
            PullRequestCounts {
                open: 1,
                dependabot: 0
            }
        );
    }

    #[tokio::test]
    async fn open_pull_requests_walks_every_advertised_page() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/pulls"))
            .and(query_param("page", "1"))
            .respond_with(json(&pulls_by(&[DEPENDABOT_LOGIN; 100])).insert_header(
                "link",
                "<https://api.github.com/x?per_page=100&page=2>; rel=\"next\", \
                 <https://api.github.com/x?per_page=100&page=2>; rel=\"last\"",
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/pulls"))
            .and(query_param("page", "2"))
            .respond_with(json(&pulls_by(&["octocat", DEPENDABOT_LOGIN])))
            .mount(&server)
            .await;
        let counts = GitHubClient::with_base_url(server.uri(), "t")
            .open_pull_requests("o/r")
            .await
            .expect("counts");
        assert_eq!(
            counts,
            PullRequestCounts {
                open: 102,
                dependabot: 101
            }
        );
    }

    /// Past the cap the walk refuses: reporting the first 1,000 as the total
    /// would be a truncation passed off as a count.
    #[tokio::test]
    async fn open_pull_requests_refuses_past_its_page_cap() {
        let server = github_replying(
            "/repos/o/r/pulls",
            json(&pulls_by(&["octocat"])).insert_header(
                "link",
                "<https://api.github.com/x?per_page=100&page=99>; rel=\"next\"",
            ),
        )
        .await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .open_pull_requests("o/r")
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubError::TooManyToCount(_)), "got {err:?}");
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            PULLS_PAGE_CAP
        );
    }

    /// A body that is not a list is skew, never zero open PRs.
    #[tokio::test]
    async fn a_non_array_pulls_body_is_decode_failed_not_zero() {
        let server = github_replying("/repos/o/r/pulls", json("{\"message\":\"Not Found\"}")).await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .open_pull_requests("o/r")
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubError::DecodeFailed(_)), "got {err:?}");
    }

    /// The issue+PR total comes from the repo object, NOT the cursor-paginated
    /// `/issues` list.
    #[tokio::test]
    async fn open_issues_come_from_the_repo_object() {
        let server = github_replying(
            "/repos/acme/toolkit",
            json("{\"name\":\"platform\",\"open_issues_count\":2}"),
        )
        .await;
        let count = GitHubClient::with_base_url(server.uri(), "t")
            .open_issues_including_prs_count("acme/toolkit")
            .await
            .expect("count");
        assert_eq!(count, 2);
    }

    // MARK: - repo_health orchestration

    /// Mount the four per-repo endpoints a healthy fetch touches.
    async fn full_repo_server() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/actions/runs"))
            .respond_with(json(RUNS_FIXTURE))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/branches"))
            .respond_with(json("[]").insert_header(
                "link",
                "<https://api.github.com/x?per_page=1&page=37>; rel=\"last\"",
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/pulls"))
            .respond_with(json(&pulls_by(&[
                "octocat",
                DEPENDABOT_LOGIN,
                "hubot",
                DEPENDABOT_LOGIN,
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r"))
            .respond_with(json("{\"open_issues_count\":12}"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(json(&ready_page(&["Ready", "Backlog", "Ready"], None)))
            .mount(&server)
            .await;
        server
    }

    /// One GraphQL page of open issues, each on exactly one board in the
    /// given `Status` column; `next` is the cursor a further page hangs off.
    fn ready_page(statuses: &[&str], next: Option<&str>) -> String {
        let nodes: Vec<String> = statuses
            .iter()
            .map(|s| {
                format!(
                    r#"{{"projectItems":{{"pageInfo":{{"hasNextPage":false}},"nodes":[{{"fieldValueByName":{{"name":"{s}"}}}}]}}}}"#
                )
            })
            .collect();
        let page_info = match next {
            Some(c) => format!(r#"{{"hasNextPage":true,"endCursor":"{c}"}}"#),
            None => r#"{"hasNextPage":false,"endCursor":null}"#.into(),
        };
        format!(
            r#"{{"data":{{"repository":{{"issues":{{"pageInfo":{page_info},"nodes":[{}]}}}}}}}}"#,
            nodes.join(",")
        )
    }

    #[tokio::test]
    async fn repo_health_threads_the_runs_and_the_side_counts() {
        let server = full_repo_server().await;
        let health = GitHubClient::with_base_url(server.uri(), "t")
            .repo_health("o/r", None, now())
            .await;

        assert!(health.reachable);
        assert_eq!(
            health.main.as_ref().and_then(|r| r.conclusion),
            Some(RunConclusion::Success)
        );
        assert_eq!(health.remote_branches, Some(37));
        assert_eq!(health.open_prs, Some(4));
        assert_eq!(health.dependabot_prs, Some(2));
        assert_eq!(health.open_issues, Some(8), "12 inclusive − 4 PRs");
        assert_eq!(
            health.ready_issues,
            Some(2),
            "two of three open issues sit in Ready"
        );
    }

    /// A failed runs fetch marks that repo unreachable — and only that repo.
    #[tokio::test]
    async fn a_failed_runs_fetch_marks_only_that_repo_unreachable() {
        let broken = github_replying("/repos/o/r/actions/runs", ResponseTemplate::new(500)).await;
        let unreachable = GitHubClient::with_base_url(broken.uri(), "t")
            .repo_health("o/r", None, now())
            .await;
        assert!(!unreachable.reachable);
        assert!(!unreachable.is_healthy());
        assert_eq!(unreachable.open_issues, None);
        assert_eq!(unreachable.remote_branches, None);
        assert_eq!(
            unreachable.unreadable_reason,
            Some(GitHubError::HttpStatus(500).user_message()),
            "the row says why it could not be read, in the classified words"
        );

        let healthy_server = full_repo_server().await;
        let healthy = GitHubClient::with_base_url(healthy_server.uri(), "t")
            .repo_health("o/r", None, now())
            .await;
        assert!(
            healthy.reachable,
            "one repo's failure must not affect another's"
        );
        assert_eq!(healthy.unreadable_reason, None, "a readable repo has none");
    }

    /// The reason is `user_message()`, never the error's `Display`. A payload
    /// that fails to decode makes serde quote the offending value in the
    /// error's text, so a secret in the body reaches `Display` and must not
    /// reach the row.
    #[tokio::test]
    async fn an_unreadable_reason_never_carries_the_errors_display() {
        let secret = "ghp_FIXTURE_SECRET_0123456789";
        let leaky = github_replying(
            "/repos/o/r/actions/runs",
            ResponseTemplate::new(200)
                .set_body_string(format!(r#"{{"workflow_runs": "{secret}"}}"#)),
        )
        .await;
        let client = GitHubClient::with_base_url(leaky.uri(), "t");
        let err = client
            .workflow_runs("o/r")
            .await
            .expect_err("does not decode");
        assert!(
            err.to_string().contains(secret),
            "precondition: Display carries the secret: {err}"
        );

        let health = client.repo_health("o/r", None, now()).await;
        let reason = health
            .unreadable_reason
            .expect("an unreadable row says why");
        assert!(!reason.contains(secret), "{reason}");
        assert_eq!(reason, err.user_message());
    }

    /// A PAT missing the Issues/Pull requests scope fails only the side counts.
    /// Those render "—" (None) while the repo stays reachable — its runs
    /// decoded fine, and a missing scope is not an outage.
    #[tokio::test]
    async fn missing_side_count_scopes_render_unknown_not_zero() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/actions/runs"))
            .respond_with(json(RUNS_FIXTURE))
            .mount(&server)
            .await;
        // Everything else 403s the way a scope-starved PAT does — the board
        // walk's POST included, so its failure is the HTTP one, not a refused
        // field.
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;

        let health = GitHubClient::with_base_url(server.uri(), "t")
            .repo_health("o/r", None, now())
            .await;
        assert!(health.reachable, "the runs decoded — the repo is reachable");
        assert_eq!(health.remote_branches, None);
        assert_eq!(health.open_prs, None);
        assert_eq!(
            health.open_issues, None,
            "an unfetchable count is unknown, never zero"
        );
        assert_eq!(health.ready_issues, None);
    }

    /// The GraphQL walk: `POST /graphql` with the bearer token, the repo split
    /// into `$owner`/`$name`, and the second page requested at the first
    /// page's cursor. The tally spans both pages.
    #[tokio::test]
    async fn ready_issue_count_walks_every_page_at_the_advertised_cursor() {
        use wiremock::matchers::body_partial_json;
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(header_matcher("authorization", "Bearer ghp_s3cret"))
            .and(header_matcher("x-github-api-version", API_VERSION))
            .and(body_partial_json(serde_json::json!({
                "variables": {"owner": "acme", "name": "widget", "after": null}
            })))
            .respond_with(json(&ready_page(&["Ready", "Backlog"], Some("c1"))))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_partial_json(serde_json::json!({
                "variables": {"owner": "acme", "name": "widget", "after": "c1"}
            })))
            .respond_with(json(&ready_page(&["Ready", "Ready", "Done"], None)))
            .mount(&server)
            .await;

        let count = GitHubClient::with_base_url(server.uri(), "ghp_s3cret")
            .ready_issue_count("acme/widget")
            .await
            .expect("both pages decode");
        assert_eq!(count, 3);
    }

    #[tokio::test]
    async fn ready_issue_count_of_a_repo_with_no_open_issues_is_zero() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(json(&ready_page(&[], None)))
            .mount(&server)
            .await;
        let count = GitHubClient::with_base_url(server.uri(), "t")
            .ready_issue_count("o/r")
            .await
            .expect("decodes");
        assert_eq!(count, 0);
    }

    /// The fail-closed rule at the transport: GraphQL answers HTTP 200 with
    /// `errors[]` beside complete-looking `data` when the PAT lacks the
    /// Projects permission. That is an error, not an empty board.
    #[tokio::test]
    async fn ready_issue_count_refuses_a_page_that_carries_errors() {
        let server = MockServer::start().await;
        let body = r#"{"data":{"repository":{"issues":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"projectItems":null}]}}},"errors":[{"type":"FORBIDDEN","message":"Resource not accessible by personal access token"}]}"#;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(json(body))
            .mount(&server)
            .await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .ready_issue_count("o/r")
            .await
            .unwrap_err();
        assert!(
            matches!(&err, GitHubError::ProjectsForbidden(m) if m.contains("not accessible")),
            "got {err:?}"
        );
        assert!(
            err.user_message().contains("Projects (read)"),
            "the operator is pointed at the permission: {}",
            err.user_message()
        );
    }

    /// GraphQL reports a spent budget as HTTP 200 + `errors[].type ==
    /// RATE_LIMITED`. That is the state REST's 403-with-zero-remaining is,
    /// and must not read as "grant a permission".
    #[tokio::test]
    async fn ready_issue_count_reads_a_graphql_rate_limit_as_the_rate_limit() {
        let server = MockServer::start().await;
        let body = r#"{"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded"}]}"#;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(json(body))
            .mount(&server)
            .await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .ready_issue_count("o/r")
            .await
            .unwrap_err();
        assert!(
            matches!(err, GitHubError::RateLimited { reset: None }),
            "got {err:?}"
        );
    }

    /// Any other `errors[]` type is unavailable for the reason GitHub gave —
    /// never the permission sentence, which would send the operator to grant
    /// something they hold.
    #[tokio::test]
    async fn ready_issue_count_keeps_an_unclassified_graphql_error_as_its_own_reason() {
        let server = MockServer::start().await;
        let body = r#"{"data":{"repository":null},"errors":[{"type":"NOT_FOUND","message":"Could not resolve to a Repository with the name 'o/r'."}]}"#;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(json(body))
            .mount(&server)
            .await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .ready_issue_count("o/r")
            .await
            .unwrap_err();
        assert!(
            matches!(&err, GitHubError::BoardUnavailable(m) if m.contains("Could not resolve")),
            "got {err:?}"
        );
        assert!(
            !err.user_message().contains("Projects"),
            "{}",
            err.user_message()
        );
    }

    /// The HTTP layer is classified identically to REST: the same helper, so
    /// each branch is exercised once through `/graphql` here.
    #[tokio::test]
    async fn post_graphql_classifies_http_the_way_get_does() {
        for (status, remaining, expect) in [
            (401, None, "NotAuthenticated"),
            (403, Some("0"), "RateLimited"),
            (403, Some("12"), "HttpStatus(403)"),
            (500, None, "HttpStatus(500)"),
        ] {
            let server = MockServer::start().await;
            let mut template = ResponseTemplate::new(status);
            if let Some(remaining) = remaining {
                template = template.insert_header("x-ratelimit-remaining", remaining);
            }
            Mock::given(method("POST"))
                .and(path("/graphql"))
                .respond_with(template)
                .mount(&server)
                .await;
            let err = GitHubClient::with_base_url(server.uri(), "t")
                .ready_issue_count("o/r")
                .await
                .unwrap_err();
            assert!(
                format!("{err:?}").starts_with(expect),
                "{status}/{remaining:?}: got {err:?}"
            );
        }
        // No token: no request at all, the same refusal `get` makes.
        let server = MockServer::start().await;
        let err = GitHubClient::with_base_url(server.uri(), "")
            .ready_issue_count("o/r")
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubError::NotAuthenticated), "got {err:?}");
        assert_eq!(
            server.received_requests().await.expect("recording").len(),
            0
        );
    }

    /// A shape this decoder does not anticipate is refused with the serde
    /// message — the field's name — never the stock "API contract change"
    /// that hid the null-item slot from the footer for five repos.
    #[tokio::test]
    async fn ready_issue_count_names_the_field_an_unexpected_shape_breaks_on() {
        let server = MockServer::start().await;
        let body = r#"{"data":{"repository":{"issues":{"pageInfo":{"hasNextPage":false},"nodes":[{"projectItems":{"nodes":[]}}]}}}}"#;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(json(body))
            .mount(&server)
            .await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .ready_issue_count("o/r")
            .await
            .unwrap_err();
        assert!(
            matches!(&err, GitHubError::BoardUnavailable(m) if m.contains("pageInfo") && !m.contains("line")),
            "the field, not serde's position: {err:?}"
        );
        assert!(
            err.user_message().contains("pageInfo"),
            "{}",
            err.user_message()
        );
    }

    /// The shape that reached production, end to end: a decoded connection
    /// whose *item* is `null`, no `errors[]`. The REST counts survive, the
    /// repo stays reachable, READY is unknown, and the reason names the
    /// permission — with no slug in it, so the footer can group it.
    #[tokio::test]
    async fn a_null_board_item_fails_only_ready_and_names_the_likely_permission() {
        let server = full_repo_server().await;
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/actions/runs"))
            .respond_with(json(RUNS_FIXTURE))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r"))
            .respond_with(json("{\"open_issues_count\":12}"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .respond_with(json("[]"))
            .mount(&server)
            .await;
        let body = r#"{"data":{"repository":{"issues":{"pageInfo":{"hasNextPage":false,"endCursor":"c"},"nodes":[{"projectItems":{"pageInfo":{"hasNextPage":false},"nodes":[null]}}]}}}}"#;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(json(body))
            .mount(&server)
            .await;

        let health = GitHubClient::with_base_url(server.uri(), "t")
            .repo_health("o/r", None, now())
            .await;
        assert!(health.reachable);
        assert_eq!(health.open_prs, Some(0));
        assert_eq!(health.open_issues, Some(12));
        assert_eq!(health.ready_issues, None);
        let reason = health.ready_error.expect("a reason travels");
        assert!(reason.contains("Projects (read)"), "{reason}");
        assert!(
            !reason.contains("o/r"),
            "no slug, so the footer groups it: {reason}"
        );
    }

    /// A body that is not JSON at all is the transport's failure, not the
    /// board's: it stays `DecodeFailed`, like every REST path's.
    #[tokio::test]
    async fn a_non_json_graphql_body_is_a_decode_failure_not_a_board_state() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw("<html>portal</html>", "text/html"),
            )
            .mount(&server)
            .await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .ready_issue_count("o/r")
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubError::DecodeFailed(_)), "got {err:?}");
    }

    /// The isolation `repo_health` promises: only the board walk fails, the
    /// three REST counts survive, the repo stays reachable — and the reason
    /// travels as `ready_error` so the footer can say it.
    #[tokio::test]
    async fn a_refused_board_read_fails_only_ready_and_carries_its_reason() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/actions/runs"))
            .respond_with(json(RUNS_FIXTURE))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/branches"))
            .respond_with(json("[]").insert_header(
                "link",
                "<https://api.github.com/x?per_page=1&page=37>; rel=\"last\"",
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/pulls"))
            .respond_with(json(&pulls_by(&[
                "octocat",
                DEPENDABOT_LOGIN,
                "hubot",
                DEPENDABOT_LOGIN,
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r"))
            .respond_with(json("{\"open_issues_count\":12}"))
            .mount(&server)
            .await;
        // The no-Projects-permission shape: 200, nulled field, FORBIDDEN.
        let refused = r#"{"data":{"repository":{"issues":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"projectItems":null}]}}},"errors":[{"type":"FORBIDDEN","message":"Resource not accessible by personal access token"}]}"#;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(json(refused))
            .mount(&server)
            .await;

        let health = GitHubClient::with_base_url(server.uri(), "t")
            .repo_health("o/r", None, now())
            .await;
        assert!(health.reachable);
        assert_eq!(health.remote_branches, Some(37));
        assert_eq!(health.open_prs, Some(4));
        assert_eq!(health.open_issues, Some(8));
        assert_eq!(health.ready_issues, None);
        assert_eq!(
            health.ready_error.as_deref(),
            Some("GitHub refused the board read — grant the token Projects (read) for the org")
        );

        // And a 403 at the HTTP layer — the shape a scope-starved classic
        // token gets — is the plain HTTP sentence, not the permission one.
        let server = full_repo_server().await;
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/actions/runs"))
            .respond_with(json(RUNS_FIXTURE))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        let health = GitHubClient::with_base_url(server.uri(), "t")
            .repo_health("o/r", None, now())
            .await;
        assert!(health.reachable);
        assert_eq!(health.ready_issues, None);
        assert_eq!(
            health.ready_error.as_deref(),
            Some(GitHubError::HttpStatus(403).user_message().as_str())
        );
    }

    /// A walk that would exceed the page cap gets no number at all — the
    /// pages read so far are an undercount, not a partial answer.
    #[tokio::test]
    async fn ready_issue_count_refuses_past_the_page_cap() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .respond_with(json(&ready_page(&["Ready"], Some("again"))))
            .mount(&server)
            .await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .ready_issue_count("o/r")
            .await
            .unwrap_err();
        assert!(
            matches!(err, GitHubError::BoardUnavailable(_)),
            "got {err:?}"
        );
        let hits = server.received_requests().await.expect("recording").len();
        assert_eq!(
            hits,
            crate::ready::PAGE_CAP,
            "stops at the cap, never loops"
        );
    }

    #[tokio::test]
    async fn ready_issue_count_of_a_malformed_repo_slug_is_refused_without_a_request() {
        let server = MockServer::start().await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .ready_issue_count("no-slash")
            .await
            .unwrap_err();
        assert!(
            matches!(err, GitHubError::BoardUnavailable(_)),
            "got {err:?}"
        );
        assert_eq!(
            server.received_requests().await.expect("recording").len(),
            0
        );
    }

    /// Half the inputs is not an answer: the issue count needs both totals, so
    /// a working repo object with a failing PR count still renders "—".
    #[tokio::test]
    async fn a_half_known_issue_count_stays_unknown() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/actions/runs"))
            .respond_with(json(RUNS_FIXTURE))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r"))
            .respond_with(json("{\"open_issues_count\":12}"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/pulls"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/o/r/branches"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;

        let health = GitHubClient::with_base_url(server.uri(), "t")
            .repo_health("o/r", None, now())
            .await;
        assert_eq!(health.open_prs, None);
        assert_eq!(health.dependabot_prs, None, "unknown together, never 0");
        assert_eq!(
            health.open_issues, None,
            "12 inclusive with an unknown PR count is not 12 issues"
        );
    }

    // MARK: - Runner roster

    #[tokio::test]
    async fn org_runners_decode_and_map() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/orgs/acme/actions/runners"))
            .and(query_param("per_page", RUNNERS_PER_PAGE))
            .respond_with(json(RUNNERS_FIXTURE))
            .mount(&server)
            .await;

        let runners = GitHubClient::with_base_url(server.uri(), "t")
            .org_runners("acme")
            .await
            .expect("decode");
        assert_eq!(runners.len(), 4);
        assert_eq!(runners[0].os, RunnerOs::MacOs);
        assert_eq!(runners[0].state, RunnerState::Busy);
    }

    fn runners_page(ids: &[i64]) -> String {
        let entries: Vec<String> = ids
            .iter()
            .map(|id| {
                format!(
                    "{{\"id\":{id},\"name\":\"r{id}\",\"os\":\"Linux\",\"status\":\"online\",\"busy\":false,\"labels\":[]}}"
                )
            })
            .collect();
        format!(
            "{{\"total_count\":{},\"runners\":[{}]}}",
            ids.len(),
            entries.join(",")
        )
    }

    const NEXT_LINK: &str = "<https://api.github.com/x?per_page=100&page=2>; rel=\"next\"";

    #[tokio::test]
    async fn org_runners_walks_every_advertised_page() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/orgs/acme/actions/runners"))
            .and(query_param("page", "1"))
            .respond_with(json(&runners_page(&[1, 2])).insert_header("link", NEXT_LINK))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/orgs/acme/actions/runners"))
            .and(query_param("page", "2"))
            .respond_with(json(&runners_page(&[3])))
            .mount(&server)
            .await;
        let runners = GitHubClient::with_base_url(server.uri(), "t")
            .org_runners("acme")
            .await
            .expect("runners");
        let ids: Vec<i64> = runners.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![1, 2, 3]);
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    /// A deregistration between page reads shifts a runner across the boundary
    /// and lists it twice; it must count once.
    #[tokio::test]
    async fn org_runners_lists_a_runner_seen_on_two_pages_once() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/orgs/acme/actions/runners"))
            .and(query_param("page", "1"))
            .respond_with(json(&runners_page(&[1, 2])).insert_header("link", NEXT_LINK))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/orgs/acme/actions/runners"))
            .and(query_param("page", "2"))
            .respond_with(json(&runners_page(&[2, 3])))
            .mount(&server)
            .await;
        let runners = GitHubClient::with_base_url(server.uri(), "t")
            .org_runners("acme")
            .await
            .expect("runners");
        let ids: Vec<i64> = runners.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![1, 2, 3]);
    }

    /// Past the cap the walk refuses: a partial list read as the whole set
    /// would walk every runner beyond it from `recycling` to `missing`.
    #[tokio::test]
    async fn org_runners_refuses_past_its_page_cap() {
        let server = github_replying(
            "/orgs/acme/actions/runners",
            json(&runners_page(&[1])).insert_header("link", NEXT_LINK),
        )
        .await;
        let err = GitHubClient::with_base_url(server.uri(), "t")
            .org_runners("acme")
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubError::TooManyToCount(_)), "got {err:?}");
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            RUNNERS_PAGE_CAP
        );
    }

    /// The clock-freeze contract at the client boundary: a failed fetch returns
    /// `Err` and hands back no roster, so the caller keeps the one it had and
    /// every absence clock stays where the last successful poll left it.
    #[tokio::test]
    async fn a_failed_runner_fetch_returns_err_and_advances_nothing() {
        let server =
            github_replying("/orgs/acme/actions/runners", ResponseTemplate::new(500)).await;
        let client = GitHubClient::with_base_url(server.uri(), "t");

        let seeded = vec![RunnerRosterEntry {
            architecture: None,
            labels: None,
            name: "mac-s2".into(),
            os: RunnerOs::MacOs,
            last_seen: now(),
        }];
        let err = client
            .runner_roster(
                "acme",
                &seeded,
                now() + chrono::TimeDelta::seconds(3_600),
                DEFAULT_GRACE_SECS,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubError::HttpStatus(500)), "got {err:?}");
        assert_eq!(
            seeded[0].last_seen,
            now(),
            "the caller's roster is untouched"
        );
    }

    #[tokio::test]
    async fn a_successful_runner_fetch_learns_the_roster_and_reports_absences() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/orgs/acme/actions/runners"))
            .respond_with(json(RUNNERS_FIXTURE))
            .mount(&server)
            .await;

        // A runner remembered from an earlier poll that GitHub no longer lists.
        let seeded = vec![RunnerRosterEntry {
            architecture: None,
            labels: None,
            name: "mac-gone".into(),
            os: RunnerOs::MacOs,
            last_seen: now() - chrono::TimeDelta::seconds(600),
        }];
        let update = GitHubClient::with_base_url(server.uri(), "t")
            .runner_roster("acme", &seeded, now(), DEFAULT_GRACE_SECS)
            .await
            .expect("fetch");

        assert_eq!(update.runners.len(), 4);
        assert_eq!(update.summary.online, 3);
        assert_eq!(update.roster.len(), 5, "4 registered + 1 remembered");
        assert_eq!(
            update.absent.first().map(|a| a.state),
            Some(PresenceState::Missing { absence_secs: 600 })
        );
    }
}
