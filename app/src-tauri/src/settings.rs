//! The Settings surface: the view-model the frontend paints, and the pure
//! rules behind every mutation it can make.
//!
//! Same discipline as the cockpit — every string the frontend shows is made
//! here, in Rust, so a label cannot drift between the two apps without a test
//! noticing. Ground truth is the original app (`SettingsView`,
//! `HostsSettingsView`, `PortfolioSettingsView`) plus
//! `RefreshInterval` and `CockpitBreakpoints`
//! for the two pickers' display names.
//!
//! Nothing in this module reads, writes, formats or returns a secret **value**.
//! Credentials travel between the frontend and `store::CredentialStore` and
//! stop there; what the view-model carries is a boolean per credential — that
//! is what the "stored" badge is drawn from.

use std::collections::{HashMap, HashSet};

use agentclient::AgentError;
use serde_json::{json, Value};
// The probe behind the Services tab's two-step add flow. The logic is the
// crate's; this module only decides how its findings are painted.
use servicestatus::discover::{self, Component, ProbeError};
use store::machine_alerts::MachineAlerts;
use store::settings::{interval_label, PanelInterval};
use store::{
    ContainerGroupRule, ContainerRuleAction, Host, HostOverflowMode, SecretKey, Settings,
    StatusVendor, Store, TrackedRepo, VendorAccount, VendorKind, DEFAULT_AGENT_PORT,
    LOCAL_HOST_SCOPE,
};
use uuid::Uuid;
use viewmodel::color;
use viewmodel::format::relative_age;

use crate::openclaw;

/// The app's marketing version — the git-derived CalVer, or `None`.
///
/// `build.rs` publishes `SOLADOR_MARKETING_VERSION` from
/// `scripts/get-version-info.sh` (the CalVer algorithm's single owner, per
/// `docs/VERSIONING.md`) and publishes **nothing** when it cannot derive one
/// honestly — a shallow clone, or a source tree with no git at all.
/// `option_env!` is what makes that absence representable here instead of
/// arriving as a plausible-looking number.
///
/// This used to be `env!("CARGO_PKG_VERSION")`, i.e. `Cargo.toml`'s unpublished
/// `0.1.0`. It rendered as `Version 0.1.0` in About and, after #309, as the
/// Sentry release name on every crash report — a number that has never been a
/// release, shown with exactly the confidence of one that had. An absent
/// version now renders `—`, which is the weaker and true claim.
pub const VERSION: Option<&str> = option_env!("SOLADOR_MARKETING_VERSION");

/// What About shows for the version, unknown included.
///
/// Kept beside `VERSION` rather than inlined at the call site so the `—` and
/// the number are chosen in one place; the frontend paints this string.
pub fn version_label() -> String {
    label_for(VERSION)
}

/// The rendering, split from the constant so both branches are reachable in a
/// test. `VERSION` is fixed at compile time, so a test that only reads it can
/// exercise whichever branch that build happens to be in — and the `None`
/// branch is the one that appears exactly where nobody is looking: a shallow
/// CI checkout, where the alternative would be a fabricated `<year>.<month>.1`.
fn label_for(version: Option<&str>) -> String {
    match version {
        Some(v) => format!("Version {v}"),
        None => "Version —".to_string(),
    }
}

/// The label on the button that opens this surface.
///
/// Lives here rather than in the cockpit payload's literal because both
/// payloads carry it: the cockpit needs it before Settings has ever been
/// opened, and the Settings view renders it as its own title.
pub const OPEN_LABEL: &str = "Settings";

/// The GitHub account card's button to its token and organization steps. One
/// constant so `settings_discover_repos`' no-token sentence names the button
/// as painted.
pub const ACCOUNT_EDIT_LABEL: &str = "Token and organizations…";

/// What a row, card or credential field says for a key the store would not
/// answer about.
const NOT_READ_LABEL: &str = "Not read";

/// The one name for taking a thing out: a walk source's Finish, a host's and a
/// status page's button (#819). Rust's word, so the three cannot drift apart.
const REMOVE_LABEL: &str = "Remove";

/// The consequence a host's Remove confirm shows before it acts (#819): only
/// what removing THIS host costs. The token is named when one is stored, named
/// as "any token it has" when the store would not answer, and left out only when
/// it is `Absent`; the pinned certificate only for a paired host, and the alert settings only
/// when it has overrides or an acknowledged warning (`Store::remove_host`
/// deletes both, and a re-added host gets a new id, so they never come back).
fn host_remove_prompt(host: &Host, token: StoredKey, alerts: &MachineAlerts) -> String {
    let key = host.id.to_string();
    let mut costs = vec!["it leaves the cockpit"];
    // `settings_remove_host` deletes the token whether or not it could be
    // read, so a store that would not answer is said, never rounded to none.
    match token {
        StoredKey::Stored => costs.push("its token is deleted from the credential store"),
        StoredKey::Unread => {
            costs.push("any token it has is deleted from the credential store");
        }
        StoredKey::Absent => {}
    }
    if host.tls_fingerprint.is_some() {
        costs.push("its pinned certificate is forgotten");
    }
    if alerts.overrides.contains_key(&key) || alerts.acknowledged_warnings.contains_key(&key) {
        costs.push("its alert settings are forgotten");
    }
    let last = costs.pop().expect("the first cost is always there");
    let said = if costs.is_empty() {
        last.to_owned()
    } else {
        format!("{} and {last}", costs.join(", "))
    };
    let mut chars = said.chars();
    let head = chars.next().map(|c| c.to_uppercase().collect::<String>());
    format!(
        "Remove {}? {}{}.",
        host.name,
        head.unwrap_or_default(),
        chars.as_str()
    )
}

/// The consequence a status page's Remove confirm shows before it acts (#819).
fn vendor_remove_prompt(vendor: &StatusVendor) -> String {
    format!(
        "Remove {}? It leaves the Service Health tile.",
        vendor.label
    )
}

/// What the credential store said about a source's key.
///
/// Three answers rather than a bool, because this one decides whether a source
/// exists, and a store that won't answer says nothing about that.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum StoredKey {
    #[default]
    Absent,
    Stored,
    /// The store would not answer: there may be a key and there may not.
    Unread,
}

impl StoredSecrets {
    /// One host's token in three states, for the Remove confirm (#819).
    fn host_token(&self, id: Uuid) -> StoredKey {
        if self.hosts.contains(&id) {
            StoredKey::Stored
        } else if self.hosts_unread.contains(&id) {
            StoredKey::Unread
        } else {
            StoredKey::Absent
        }
    }
}

impl StoredKey {
    /// This part on its source's row: whether to name it, and by what.
    fn row_part(self) -> (bool, &'static str) {
        match self {
            StoredKey::Absent => (false, API_PART_TITLE),
            StoredKey::Stored => (true, API_PART_TITLE),
            StoredKey::Unread => (true, API_PART_UNREAD_TITLE),
        }
    }
}

/// Which credentials currently hold a value.
///
/// Flags only, by construction: the badge needs "is something stored", and a
/// struct that could carry the value is a struct a value can leak out of.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StoredSecrets {
    pub neon: StoredKey,
    pub sentry: StoredKey,
    pub vercel: StoredKey,
    /// The Actions billing token, its own item and never an account's.
    pub actions_billing: StoredKey,
    /// Whether each vendor's Admin API key is stored, which is that part of the
    /// source being added.
    pub anthropic_admin: StoredKey,
    pub openai_admin: StoredKey,
    /// The Copilot source's personal token: its own item, and the only key that
    /// source owns (its organization half reads the Actions billing token).
    pub copilot_personal: StoredKey,
    /// Whether an OpenClaw *bearer* token is stored, which keeps the row alive
    /// when no gateway URL is saved. The device key is not represented here at
    /// all: it is minted by the app, and whether one exists is answered by the
    /// device id the Device Pairing block shows.
    pub openclaw: StoredKey,
    /// Host ids with a non-empty agent token.
    pub hosts: HashSet<Uuid>,
    /// Host ids whose token the store would not answer about: there may be one
    /// and there may not. Disjoint from `hosts`. The row's badge still reads
    /// these as no token; the Remove confirm does not (#819).
    pub hosts_unread: HashSet<Uuid>,
    /// Each account's token, read once from the credential item
    /// [`VendorAccount::secret_account`] names, in three states: a store that
    /// would not answer is [`StoredKey::Unread`], not "no token". The account's
    /// steps, its row and its card all read this one answer. An account whose
    /// stored item name this build cannot resolve is [`StoredKey::Absent`] --
    /// the weaker claim, and deliberately so: the *distinct* fact
    /// ("unrecognised credential item") is reported on the Repos panel's
    /// per-account footer, and the account's steps repair it (a token typed on
    /// the Token step moves the account onto its own `vendor-<id>` item). An id
    /// missing here is also `Absent`.
    pub account_keys: HashMap<Uuid, StoredKey>,
}

impl StoredSecrets {
    /// What the credential store said of this account's token.
    #[must_use]
    pub fn account_key(&self, id: Uuid) -> StoredKey {
        self.account_keys.get(&id).copied().unwrap_or_default()
    }
}

/// `HostOverflowMode.displayName` (ported).
#[must_use]
pub const fn host_overflow_label(mode: HostOverflowMode) -> &'static str {
    match mode {
        HostOverflowMode::Stack => "Stack vertically",
        HostOverflowMode::Tabs => "Show as tabs",
    }
}

/// The Settings "Test" button's result line, byte-for-byte the original strings
/// in `HostsSettingsView.test(_:)`.
///
/// The five failure/success shapes are the whole diagnostic value of the
/// button: a 401 and an unreachable host send an operator to different places,
/// and one generic "test failed" told them neither.
#[must_use]
pub fn health_result(result: &Result<wire::Health, AgentError>) -> String {
    match result {
        Ok(info) => {
            // An agent that could not be built from a full git checkout serves
            // no `version` at all (#390). Say so with the repo's em dash rather
            // than printing `agent v` and trailing off, and never substitute
            // a number the agent did not report.
            let version = match info.version.as_deref() {
                Some(v) => format!("v{v}"),
                None => "version —".to_string(),
            };
            let mut line = format!("✓ {} · agent {}", info.hostname, version);
            if info.sampler_stale == Some(true) {
                line.push_str(" · sampler stale");
            }
            line
        }
        Err(AgentError::AuthFailed) => "✗ auth failed (401) — check token".to_owned(),
        Err(AgentError::DecodeFailed(_)) => "✗ decode failed — agent/app version skew?".to_owned(),
        Err(AgentError::HttpStatus(code)) => format!("✗ HTTP {code}"),
        Err(AgentError::Unreachable(_)) => "✗ unreachable — host down or agent stopped".to_owned(),
        // The two pairing states (#448) name the pairing, not the network: the
        // machine answered. The first is the one the row's **Re-pair** button
        // is for.
        Err(AgentError::CertificateChanged) => {
            "✗ certificate changed — re-pair this host if that was expected".to_owned()
        }
        Err(AgentError::NoTls) => "✗ no TLS — this agent answers plain HTTP".to_owned(),
        // (#449) Nothing was sent: an unpaired host is only dialled over plain
        // HTTP on loopback or Tailscale. Says what to do, not that it is down.
        Err(AgentError::PlainHttpRefused(_)) => {
            "✗ not paired — the cockpit sends the token over plain HTTP only to loopback or \
             Tailscale addresses; check this host's certificate and trust it"
                .to_owned()
        }
    }
}

/// What Add Host and Save changes say: the save's own sentence, then the line
/// the Test button would print for the host just saved.
///
/// The save already happened and is never rolled back by the probe: this is an
/// answer, not a gate, because the operator may be adding a host that is down.
/// `probe` is `None` when nothing was asked (no token to ask with), and then
/// the save's sentence stands alone. The probe's words are
/// [`health_result`]'s, unchanged: there is no second vocabulary.
#[must_use]
pub fn host_saved_status(saved: &str, probe: Option<&str>) -> String {
    match probe {
        Some(line) => format!("{saved} {line}"),
        None => saved.to_owned(),
    }
}

/// The pairing step's answer for one address (#448), in the shape the Add and
/// Edit forms paint: `status` is `tls` / `no-tls` / `failed`, `fingerprint` is
/// set only for `tls`, and `message` is Rust's own sentence for what was found.
///
/// Deliberately not a `Result`, for the reason [`probe_answer`] is not: a probe
/// that finds nothing has *found something*, and the three findings send an
/// operator to three different places. `address` and `port` are echoed back as
/// probed so the frontend can tell an answer that belongs to what is now typed
/// in the form from one that does not.
///
/// Nothing here is a decision to trust. `tls` says only "this is the
/// certificate the peer presented and proved it holds"; the operator compares
/// its fingerprint with what the host printed and presses **Trust**, and only
/// that press carries a fingerprint back to be stored.
#[must_use]
pub fn host_probe_answer(
    address: &str,
    port: u16,
    outcome: &Result<agentclient::CertProbe, agentclient::ProbeError>,
) -> Value {
    let (status, fingerprint, message) = match outcome {
        Ok(agentclient::CertProbe::Tls { fingerprint }) => (
            "tls",
            Some(fingerprint.as_str()),
            "This agent presented the certificate below. Compare its fingerprint with the one \
             `solador-agent tls-fingerprint` printed on the host, and trust it only if they match."
                .to_owned(),
        ),
        Ok(agentclient::CertProbe::NoTls) => (
            "no-tls",
            None,
            "This agent answers plain HTTP: it isn't serving TLS, so there is no certificate to \
             pair. Set SOLADOR_AGENT_TLS=1 on the host to pair it. Unpaired, it is only polled \
             while its address is this machine or a Tailscale address: the cockpit never sends \
             the token over plain HTTP anywhere else."
                .to_owned(),
        ),
        Err(error) => ("failed", None, error.user_message()),
    };
    json!({
        "address": address,
        "port": port,
        "status": status,
        "fingerprint": fingerprint,
        "message": message,
    })
}

/// A pin the operator just confirmed, in the canonical form the store keeps.
///
/// The frontend sends back the fingerprint the probe reported — never one
/// typed in — but this is still the gate: whatever reaches `store.json` has
/// been through `crates/certpin`'s parser, so a malformed string cannot become
/// a pin that matches nothing and looks like one that matters.
pub fn validated_pin(raw: &str) -> Result<String, &'static str> {
    certpin::normalise(raw).ok_or("Skipped — that is not a certificate fingerprint.")
}

/// The Add-Host form's port field, with the original's `Int(newPort) ?? 7878`
/// tolerance: an unparseable port is the default, not a rejected form.
#[must_use]
pub fn parse_port(raw: &str) -> u16 {
    raw.trim().parse().unwrap_or(DEFAULT_AGENT_PORT)
}

/// Editing connection details must retain the host id (and therefore its
/// credential), monitoring preference and hidden-volume choices.
pub fn edit_host(
    host: &mut Host,
    name: &str,
    address: &str,
    port: &str,
) -> Result<(), &'static str> {
    if name.trim().is_empty() || address.trim().is_empty() {
        return Err("Skipped — name and address are required.");
    }
    host.name = name.trim().into();
    host.address = address.trim().into();
    host.port = parse_port(port);
    Ok(())
}

/// Whether a repo slug is addable, per `PortfolioStore.add(slug:)`.
///
/// Returns the trimmed slug. The duplicate check is case-insensitive because
/// GitHub's own is: `acme/gadget` and `Acme/gadget` are one repo,
/// and tracking both would double every count it feeds.
#[must_use]
pub fn validated_slug(raw: &str, existing: &[TrackedRepo]) -> Option<String> {
    let slug = raw.trim();
    if !slug.contains('/') || slug.starts_with('/') || slug.ends_with('/') {
        return None;
    }
    if existing
        .iter()
        .any(|repo| repo.slug.eq_ignore_ascii_case(slug))
    {
        return None;
    }
    Some(slug.to_owned())
}

/// A newly tracked repo, attributed **only when the answer is forced**.
///
/// With exactly one account there is no other account it could belong to, so
/// storing that is a deduction rather than a guess and the picker opens
/// pre-selected. With two or more there is no correct default — not the first,
/// not the most recently added, not the one that happens to be enabled — so the
/// repo is stored unattributed and the Portfolio row's picker is what resolves
/// it. Inventing an owner here is the fabrication rule applied to
/// configuration ([`TrackedRepo::account_id`]), and it would quietly undo the
/// property the per-account pass exists for: a repo is only ever fetched with
/// its own account's token.
///
/// With **no** account this returns `None` too, which is the v1 store's shape:
/// `plan_github_pass` reads a portfolio that names no account, in a store that
/// has none, as the single GitHub credential's.
///
/// `enabled` is deliberately not a filter. Disabling an account pauses its
/// polling; it does not stop it owning repos, so narrowing to the enabled ones
/// would turn an ambiguous store into a confident wrong answer.
#[must_use]
pub fn new_repo(slug: impl Into<String>, accounts: &[VendorAccount]) -> TrackedRepo {
    TrackedRepo {
        account_id: match accounts {
            [only] => Some(only.id),
            _ => None,
        },
        ..TrackedRepo::new(slug)
    }
}

/// What one repo-search checkbox change amounts to, decided before the
/// store is touched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackChange {
    /// Not tracked before: upsert this repo, attributed to the account.
    Add(TrackedRepo),
    /// Tracked but unattributed (or naming a removed account): set its
    /// `account_id` — the explicit adoption `plan_github_pass` refuses to
    /// perform silently, made legitimate here by being the operator's click.
    Adopt(String),
    /// Tracked by this account: remove it (its watched-workflows config goes
    /// with it — the payload's `untrackPrompt` is what warns beforehand).
    Remove(String),
    /// Already in the asked-for state — a double-click is harmless.
    Noop,
}

/// One checkbox change in the repo search, resolved to exactly one
/// action or the status line refusing it.
///
/// A repo another account fetches is refused **with the owner named**, in
/// both directions: checking it would be two accounts fetching one repo, and
/// unchecking it is not this search's business. A tracked-but-unattributed
/// repo unchecks nowhere either — its removal belongs to the portfolio row,
/// where the unattributed state is visible rather than merely absent.
///
/// # Errors
/// The status line to show, already worded as one.
pub fn tracked_change(
    slug: &str,
    account_id: Uuid,
    tracked: bool,
    repos: &[TrackedRepo],
    accounts: &[VendorAccount],
) -> Result<TrackChange, String> {
    let owner_label = |id: Uuid| {
        accounts
            .iter()
            .find(|account| account.id == id)
            .map(|account| account.label.clone())
    };
    let existing = repos
        .iter()
        .find(|repo| repo.slug.eq_ignore_ascii_case(slug.trim()));
    match (existing, tracked) {
        (Some(repo), true) if repo.account_id == Some(account_id) => Ok(TrackChange::Noop),
        (Some(repo), true) => match repo.account_id.and_then(owner_label) {
            Some(label) => Err(format!("Skipped — {} is fetched by {label}.", repo.slug)),
            None => Ok(TrackChange::Adopt(repo.slug.clone())),
        },
        (Some(repo), false) if repo.account_id == Some(account_id) => {
            Ok(TrackChange::Remove(repo.slug.clone()))
        }
        (Some(repo), false) => match repo.account_id.and_then(owner_label) {
            Some(label) => Err(format!("Skipped — {} is fetched by {label}.", repo.slug)),
            None => Err(format!(
                "Skipped — {} has no account; remove it from the tracked list instead.",
                repo.slug
            )),
        },
        (None, false) => Ok(TrackChange::Noop),
        (None, true) => match validated_slug(slug, repos) {
            Some(slug) => Ok(TrackChange::Add(TrackedRepo {
                account_id: Some(account_id),
                ..TrackedRepo::new(slug)
            })),
            None => Err("Skipped — invalid repo name.".to_owned()),
        },
    }
}

/// The consequence line an untrack checkbox carries, or `None` when
/// unchecking costs nothing beyond the row itself. The same
/// prompt-exactly-when-something-is-lost rule as `account_removal_prompt`.
fn untrack_prompt(repo: &TrackedRepo) -> Option<String> {
    let watched = repo
        .watched_workflows
        .as_deref()
        .filter(|w| !w.is_empty())?;
    Some(format!(
        "Stop tracking {}? Its watched workflows ({}) are forgotten.",
        repo.slug,
        watched.join(", ")
    ))
}

/// The one sentence a capped discovery walk must carry — reported, never
/// silent, because a search that quietly dropped page fifty-one reads as
/// "covered everything" to the one operator it did not.
const DISCOVERY_TRUNCATED_NOTE: &str =
    "This token can access more than 5,000 repositories, the most the search reads — the list is cut short. Add anything missing by its full owner/name.";

/// How many search results one answer carries. Past it the answer says how
/// many more match, so the operator types more rather than scrolls.
pub const SEARCH_RESULT_CAP: usize = 50;

/// `1031` as `1,031`.
fn count_text(n: usize) -> String {
    viewmodel::plan_usage::grouped(i64::try_from(n).unwrap_or(i64::MAX))
}

/// The organizations the grant derives, each with whether this account
/// watches it and which other account does.
fn org_rows(
    account: &VendorAccount,
    found: &github::AccessibleRepos,
    accounts: &[VendorAccount],
) -> Vec<Value> {
    let org_selected_by = |org: &str| {
        accounts
            .iter()
            .filter(|other| other.id != account.id)
            .find(|other| {
                other
                    .orgs
                    .iter()
                    .flatten()
                    .any(|watched| watched.eq_ignore_ascii_case(org))
            })
            .map(|other| other.label.clone())
    };
    let selected: Vec<&String> = account.orgs.iter().flatten().collect();
    github::discovery::organizations(&found.repos)
        .into_iter()
        .map(|org| {
            json!({
                "name": org,
                "selected": selected.iter().any(|watched| watched.eq_ignore_ascii_case(&org)),
                "selectedBy": org_selected_by(&org),
            })
        })
        .collect()
}

/// What one discovery walk found, said once when an account's repos screen
/// opens: how many repos the token can read, whether the walk was cut short,
/// and the organizations the grant derives. The list itself stays in the
/// app's cache, and the screen searches it ([`search_answer`]).
///
/// Ephemeral like the Services probe: never persisted, so the stored
/// selection stays editable with no request in flight.
#[must_use]
pub fn discovery_summary(
    account: &VendorAccount,
    found: &github::AccessibleRepos,
    accounts: &[VendorAccount],
) -> Value {
    let total = found.repos.len();
    let noun = if total == 1 { "repo" } else { "repos" };
    json!({
        "id": account.id.to_string(),
        "total": total,
        "totalLabel": format!("This token can read {} {noun}", count_text(total)),
        "truncatedNote": found.truncated.then_some(DISCOVERY_TRUNCATED_NOTE),
        "orgs": org_rows(account, found, accounts),
        "reason": Value::Null,
    })
}

/// One repo as the search lists it: its checkbox state, who else tracks it,
/// what unticking it costs, and where the query matched (char offsets).
fn search_row(
    account: &VendorAccount,
    accounts: &[VendorAccount],
    repos: &[TrackedRepo],
    slug: &str,
    granted: bool,
    archived: bool,
    query: &str,
) -> Value {
    let tracked = repos
        .iter()
        .find(|repo| repo.slug.eq_ignore_ascii_case(slug));
    let mine = tracked.is_some_and(|repo| repo.account_id == Some(account.id));
    let tracked_by = tracked
        .and_then(|repo| repo.account_id)
        .filter(|id| *id != account.id)
        .and_then(|id| accounts.iter().find(|other| other.id == id))
        .map(|other| other.label.clone());
    let (start, end) = github::discovery::match_range(slug, query).unzip();
    json!({
        "slug": slug,
        "tracked": mine,
        "trackedBy": tracked_by,
        "granted": granted,
        "archived": archived,
        "untrackPrompt": tracked.filter(|_| mine).and_then(untrack_prompt),
        "matchStart": start,
        "matchEnd": end,
    })
}

/// The repos screen's search: every repo this account's token can read whose
/// `owner/name` contains `query`, plus this account's tracked repos the grant
/// does not cover (added by name, or a grant since revoked — shown, not
/// vanished, so unticking stays possible). This account's tracked repos sort
/// first, then by slug; at most [`SEARCH_RESULT_CAP`] come back, with a line
/// saying how many more match.
///
/// A full `owner/name` the list does not hold and nothing tracks is offered
/// as **Add by name**: how a public repo the token was not granted is added.
#[must_use]
pub fn search_answer(
    account: &VendorAccount,
    found: &github::AccessibleRepos,
    repos: &[TrackedRepo],
    accounts: &[VendorAccount],
    query: &str,
) -> Value {
    let row = |slug: &str, granted: bool, archived: bool| {
        search_row(account, accounts, repos, slug, granted, archived, query)
    };
    let mut rows: Vec<Value> = github::discovery::search(&found.repos, query)
        .into_iter()
        .map(|repo| row(&repo.full_name, true, repo.archived))
        .collect();
    for repo in repos {
        let listed = found
            .repos
            .iter()
            .any(|found| found.full_name.eq_ignore_ascii_case(&repo.slug));
        if repo.account_id == Some(account.id)
            && !listed
            && github::discovery::match_range(&repo.slug, query).is_some()
        {
            rows.push(row(&repo.slug, false, false));
        }
    }
    rows.sort_by_cached_key(|row| {
        (
            row["tracked"] != true,
            row["slug"].as_str().unwrap_or_default().to_lowercase(),
        )
    });
    let matched = rows.len();
    let more = matched.saturating_sub(SEARCH_RESULT_CAP);
    rows.truncate(SEARCH_RESULT_CAP);
    let trimmed = query.trim();
    let add_by_name = add_by_name_offer(query, repos, &found.repos);
    json!({
        "id": account.id.to_string(),
        "query": query,
        "results": rows,
        "countLabel": (!trimmed.is_empty())
            .then(|| format!("{} of {} match", count_text(matched), count_text(found.repos.len()))),
        "moreLabel": (more > 0).then(|| format!("{} more match — keep typing", count_text(more))),
        "addByName": add_by_name,
    })
}

/// **Add `owner/name` by name**, offered for a full slug that nothing tracks
/// and `listed` does not hold — how a public repo the token was not granted is
/// added. `listed` is empty when the walk never answered (it failed), so the
/// offer still stands then: the retired modal's slug field never waited on
/// the walk either.
#[must_use]
pub fn add_by_name_offer(
    query: &str,
    repos: &[TrackedRepo],
    listed: &[github::RepoRef],
) -> Option<Value> {
    Some(query.trim())
        .filter(|q| q.contains('/'))
        .and_then(|q| validated_slug(q, repos))
        .filter(|slug| {
            !listed
                .iter()
                .any(|repo| repo.full_name.eq_ignore_ascii_case(slug))
        })
        .map(|slug| json!({"label": format!("Add {slug} by name"), "slug": slug}))
}

/// The comma-separated watched-workflow field, parsed the way
/// `PortfolioSettingsView.watchedBinding` parses it: split on commas and
/// newlines, trim, drop blanks. An empty result is `None` (the default
/// push+PR view), not `Some(vec![])`.
#[must_use]
pub fn parse_workflows(text: &str) -> Option<Vec<String>> {
    let parsed: Vec<String> = text
        .split([',', '\n'])
        .map(|part| part.trim().to_owned())
        .filter(|part| !part.is_empty())
        .collect();
    (!parsed.is_empty()).then_some(parsed)
}

/// The watched-workflow list as the text field shows it.
#[must_use]
pub fn workflows_text(repo: &TrackedRepo) -> String {
    repo.watched_workflows
        .as_deref()
        .unwrap_or_default()
        .join(", ")
}

/// `ContainerRuleAction`'s picker labels (the original's
/// `ContainerGroupRulesSection.ruleRow`).
#[must_use]
pub const fn rule_action_label(action: ContainerRuleAction) -> &'static str {
    match action {
        ContainerRuleAction::Collapse => "Collapse",
        ContainerRuleAction::Hide => "Hide",
        ContainerRuleAction::Expect => "Expect",
    }
}

/// One editable field of a container group rule — the Rust counterpart of the
/// `WritableKeyPath`s the original's bindings are built over.
///
/// A closed set, mapped from the identifier the frontend sends, so an unknown
/// field is a rejected command rather than a silently-ignored edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleField {
    Action,
    Pattern,
    Label,
    /// Collapse only: how many matches there should be.
    Expected,
    /// The host section the rule applies to. Empty string = every host.
    Host,
}

impl RuleField {
    /// Every field, so the payload and the parser cannot drift apart.
    pub const ALL: [RuleField; 5] = [
        RuleField::Action,
        RuleField::Pattern,
        RuleField::Label,
        RuleField::Expected,
        RuleField::Host,
    ];

    /// The identifier the payload carries and the frontend sends back.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            RuleField::Action => "action",
            RuleField::Pattern => "pattern",
            RuleField::Label => "label",
            RuleField::Expected => "expected",
            RuleField::Host => "host",
        }
    }

    /// Parses the identifier the frontend sent.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        RuleField::ALL.into_iter().find(|field| field.id() == raw)
    }
}

/// The expected-count field's `String -> Option<u32>` shim, and the line it
/// draws (#832).
///
/// **Blank clears the expectation**: that is how an operator removes one, and
/// an expectation of zero is no expectation, so the panel never renders `×0/0`
/// — a fabricated number the operator never typed. Anything else must be a
/// positive whole number; a non-blank value that is not one (`abc`, `-1`, `0`,
/// `3.5`, an overflowing figure) is **refused**, not quietly saved as "no
/// expectation", because a typo that deletes the expectation looks exactly like
/// a save that worked.
///
/// # Errors
/// [`NotACount`] for a non-blank value that is not a positive whole number.
pub fn parse_expected_count(raw: &str) -> Result<Option<u32>, NotACount> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    match trimmed.parse::<u32>() {
        Ok(count) if count > 0 => Ok(Some(count)),
        _ => Err(NotACount),
    }
}

/// A non-blank expected count that is not a positive whole number. The
/// sentence is [`apply_rule_edit`]'s, because it names the rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotACount;

const RULE_UNKNOWN: &str = "Skipped \u{2014} unknown rule.";
const RULE_ACTION_LABEL: &str = "Action";
const RULE_EXPECTED_LABEL: &str = "Expected count";

/// A blank rule, as **Add Rule** appends it.
///
/// `Collapse` with an empty pattern and label, matching the original's
/// `ContainerGroupRule(pattern: "", label: "")` — an empty pattern matches only
/// the empty name, so a half-filled row cannot start hiding containers before
/// the operator has finished typing.
#[must_use]
pub fn new_rule() -> ContainerGroupRule {
    ContainerGroupRule::new("", "", ContainerRuleAction::Collapse)
}

/// Writes one field of one rule, in place.
///
/// The pure half of the concurrent-edit guard: the caller re-reads the
/// persisted list, this writes **one** field into it, and the caller writes the
/// whole list back. That is the original's per-`keyPath` binding, which re-reads
/// `groupRulesData` on every access precisely so editing a rule's label cannot
/// clobber the pattern someone changed a moment earlier — a whole-row write
/// from a captured snapshot would.
///
/// A refused edit leaves `rules` untouched and says why, in Rust's words
/// (#832): an index no longer in the list, an action string no picker can
/// produce, or a non-blank expected count that is not a positive whole number.
/// The counterpart of the original's `guard let index … else { return }`, which
/// refused silently. The sentences name the field and the rule (by its position,
/// counted from 1, the way the editor reads) and say what is accepted, as a
/// refused cadence does.
///
/// # Errors
/// The sentence for each refusal.
pub fn apply_rule_edit(
    rules: &mut [ContainerGroupRule],
    index: usize,
    field: RuleField,
    value: &str,
) -> Result<(), String> {
    let Some(rule) = rules.get_mut(index) else {
        return Err(RULE_UNKNOWN.to_owned());
    };
    let position = index + 1;
    match field {
        RuleField::Action => match ContainerRuleAction::parse(value) {
            Some(action) => rule.action = action,
            None => {
                let accepted = ContainerRuleAction::ALL
                    .into_iter()
                    .map(rule_action_label)
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "Skipped \u{2014} rule {position}: {RULE_ACTION_LABEL} must be one of {accepted}."
                ));
            }
        },
        RuleField::Pattern => rule.pattern = value.to_owned(),
        RuleField::Label => rule.label = value.to_owned(),
        RuleField::Expected => match parse_expected_count(value) {
            Ok(count) => rule.expected_count = count,
            Err(NotACount) => {
                return Err(format!(
                    "Skipped \u{2014} rule {position}: {RULE_EXPECTED_LABEL} must be a positive whole number, or blank for no expectation."
                ));
            }
        },
        // The picker's "All hosts" is the empty string on the wire, because
        // `null` and `""` both survive a JSON round-trip but only one of them
        // survives a `<select>`'s value.
        RuleField::Host => {
            rule.host = if value.is_empty() {
                None
            } else {
                Some(value.to_owned())
            }
        }
    }
    Ok(())
}

/// Swaps one rule with its neighbour, so its position — which is its priority,
/// matching being first-wins — moves by one (#832).
///
/// # Errors
/// `Skipped — unknown rule.` for an index no longer in the list, and the
/// "already first" / "already last" sentence at the ends, in
/// `runner_groups::moved`'s style. `rules` is untouched on error.
pub fn move_rule(rules: &mut [ContainerGroupRule], index: usize, up: bool) -> Result<(), String> {
    if index >= rules.len() {
        return Err(RULE_UNKNOWN.to_owned());
    }
    let position = index + 1;
    let to = if up {
        index
            .checked_sub(1)
            .ok_or_else(|| format!("Skipped \u{2014} rule {position} is already first."))?
    } else if index + 1 < rules.len() {
        index + 1
    } else {
        return Err(format!("Skipped \u{2014} rule {position} is already last."));
    };
    rules.swap(index, to);
    Ok(())
}

/// One tile of the overview as the steps need it: its id (what a removal
/// sends), the name it carries now, and the tile source that feeds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverviewTile {
    pub id: String,
    pub title: String,
    pub source: String,
    /// Hidden from the overview. A hidden tile still counts for a source's
    /// "Add a tile" offer, but it has no Configure to open from the cadence
    /// index (#858).
    pub hidden: bool,
}

/// Everything [`view`] reads out of `store.json`, borrowed under one lock.
///
/// A struct rather than one parameter per section, because the list only grows
/// — every tab this surface gains is another section — and the two inputs that
/// are *not* store sections stay separate arguments precisely so that
/// distinction remains visible: [`StoredSecrets`] comes from the OS credential
/// store, and the OpenClaw facts are live session state that no file holds.
#[derive(Debug, Clone, Copy)]
pub struct StoreSections<'a> {
    pub settings: &'a Settings,
    pub hosts: &'a [Host],
    pub repos: &'a [TrackedRepo],
    pub vendors: &'a [StatusVendor],
    /// The vendor accounts, in user-visible order. Empty is a real state and
    /// not a missing one: a store that has never had a GitHub token has no
    /// account, and the v1 credential is what the GitHub tab still holds.
    pub accounts: &'a [VendorAccount],
    /// Every tile on the overview, hidden ones included, so a source's steps
    /// know whether to offer a tile, and which tiles a removal would leave
    /// with no source.
    pub tiles: &'a [OverviewTile],
    /// The hosts whose poll is failing because the certificate their agent
    /// presents is not the one pinned (#448) — a **live** fact, read from the
    /// poll set and not from any file, which is why it rides here beside the
    /// store's sections rather than in them. It is what makes a host row offer
    /// **Re-pair**: the pin is only ever replaced by the operator, and only
    /// after the cockpit has said the certificate changed. Empty is the normal
    /// case.
    pub certificate_changed: &'a [Uuid],
    /// The hosts whose poll is failing because they are **unpaired** and their
    /// address is neither loopback nor Tailscale (#449 part 3): the cockpit
    /// refused to send the token over plain HTTP. Live, like the list above,
    /// and it is what makes an unpaired host's edit form say why it is not
    /// being polled and point at the pairing step beside it.
    pub plain_refused: &'a [Uuid],
    /// The agent version each polled host last reported on `/v1/health` (#489),
    /// for the hosts that have reported one. Live, like the two lists above. A
    /// host **absent** from it has told the cockpit nothing, and its row says
    /// so; it is never given a default.
    pub agent_versions: &'a [(Uuid, String)],
    /// The newest verified agent release as the last hourly check left it
    /// (#489). `NotChecked` until the first check settles — a state of its own,
    /// never a verdict.
    pub agent_release: &'a viewmodel::agent_release::Latest,
    /// Each part's last read (see [`PartReads`]). Live, like the lists above,
    /// and only ever shown on a source's walk: a Sources row's status stays
    /// configuration alone, apart from OpenClaw's session state and a remote
    /// host's `certificate_changed` / `plain_refused` flags above (#857).
    pub part_reads: &'a PartReads,
}

/// What the loop last recorded about one part's read: the two facts
/// [`ProviderState`](crate::usage::ProviderState) and its siblings keep, and
/// nothing derived from them.
///
/// `last_updated` is the last **success** (Unix seconds), never the last
/// attempt; `last_error` is the stored sentence (`error.user_message()`, the
/// `crates/fault` vocabulary), which rides through unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PartRead {
    pub last_updated: Option<u64>,
    pub last_error: Option<String>,
}

impl PartRead {
    /// The read a [`ProviderState`](crate::usage::ProviderState) recorded.
    /// `None` for a provider a pass found no credential for: nothing is read
    /// for a part that is not set up, and a state that was cleared with it has
    /// nothing to say.
    #[must_use]
    pub fn of<S>(state: &crate::usage::ProviderState<S>) -> Option<Self> {
        if state.configured.is_absent() {
            return None;
        }
        Self::recorded(state.last_updated, state.last_error.clone())
    }

    /// The two facts as a read, or `None` when there is neither: a part still
    /// loading, or never looked at, has recorded nothing to say.
    #[must_use]
    pub fn recorded(last_updated: Option<u64>, last_error: Option<String>) -> Option<Self> {
        (last_updated.is_some() || last_error.is_some()).then_some(PartRead {
            last_updated,
            last_error,
        })
    }

    /// Two readings that make one part (Neon's consumption and invoice; Actions
    /// billing's usage and budget): a failure of either is the part's, and the
    /// success is as old as the older one. A half not read yet contributes
    /// nothing, so it can neither hide the other's failure nor invent a time.
    #[must_use]
    pub fn both(first: Option<Self>, second: Option<Self>) -> Option<Self> {
        match (first, second) {
            (Some(a), Some(b)) => Some(PartRead {
                last_updated: match (a.last_updated, b.last_updated) {
                    (Some(x), Some(y)) => Some(x.min(y)),
                    (x, y) => x.or(y),
                },
                last_error: a.last_error.or(b.last_error),
            }),
            (a, b) => a.or(b),
        }
    }
}

/// The live half of every part's last read, keyed by `(source kind, part id)`
/// as the walk names them, and the instant the ages are measured against.
///
/// Live state like `certificate_changed`: read from the polling states before
/// the store's lock is taken (`settings_payload`), never from a file. A part
/// absent from `reads` is one nobody has read, or one whose module keeps no
/// last read (GitHub's Token and Organizations, Azure's Monthly budget, This
/// machine, Service health): it gets no `lastRead`, and the walk says nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PartReads {
    pub now: u64,
    pub reads: Vec<(&'static str, &'static str, PartRead)>,
}

/// The reads of the three panels that keep their own state rather than a
/// `UsageState` field, keyed by the walk's `(source kind, part id)`. A panel
/// with no read says nothing. Kept apart from the locking in `main.rs` so the
/// mapping can be tested.
#[must_use]
pub fn panel_reads(
    crons: Option<PartRead>,
    azure: Option<PartRead>,
    billing: Option<PartRead>,
) -> Vec<(&'static str, &'static str, PartRead)> {
    [
        ("sentry", "crons", crons),
        ("azure", "export", azure),
        ("actionsBilling", "billing", billing),
    ]
    .into_iter()
    .filter_map(|(kind, part, read)| read.map(|read| (kind, part, read)))
    .collect()
}

/// The line a part's last read shows, worded here and painted as it is.
///
/// `None` until the part has a success or an error recorded (never read, or
/// its first read still in flight; a re-read keeps the previous record, so its
/// last line stays. Copilot's Organization part, like Actions billing's, drops
/// it on the next pass after the Actions billing organization changes;
/// Personal and Billed to you drop theirs after the Copilot username changes,
/// on the first pass that can read their token; every other part keeps it
/// until the next read lands. A credential-store refusal is cleared
/// when the next read begins, except on Sentry Crons, which keeps it until
/// that read lands): the part then has no `lastRead` key at all, so "not read
/// yet" can never paint as "OK". An error's text is the
/// stored sentence exactly, never re-worded, with
/// `detail` saying how long ago the part last read fine when it has. A success
/// is a short line with its age, frozen at the payload's `now`: the payload is
/// fetched when Settings opens and on navigation to a route, comes back with a
/// mutation's reply, and a plain repaint (a walk step) reuses it, so the age is
/// as old as that payload and nothing refreshes it on a timer.
///
/// A read that succeeded but measured nothing keeps its explanation in the same
/// field a failure does (`ProviderState::succeeded`'s `error`), so it reads as
/// that sentence plus the age of its last good read, which is true of both.
#[must_use]
pub fn last_read_line(read: &PartRead, now: u64) -> Option<Value> {
    let ok = |at: u64| relative_age(now.saturating_sub(at));
    match (read.last_error.as_deref(), read.last_updated) {
        (None, None) => None,
        (None, Some(at)) => {
            Some(json!({"text": format!("Read OK {}", ok(at)), "attention": false}))
        }
        (Some(error), None) => Some(json!({"text": error, "attention": true})),
        (Some(error), Some(at)) => Some(json!({
            "text": error, "attention": true,
            "detail": format!("Last read OK {}", ok(at)),
        })),
    }
}

/// Puts each part's `lastRead` on the walk's parts. Only a part that is **on**
/// gets one: a part that is off has nothing read, and a Plan limits part stays
/// behind its opt-in, because this builds from what the loop already recorded
/// and never reads another program's sign-in.
fn attach_last_reads(kind: &str, walk: &mut Value, reads: &PartReads) {
    let Some(parts) = walk["parts"].as_array_mut() else {
        return;
    };
    for part in parts {
        if part["on"] != true {
            continue;
        }
        let id = part["id"].as_str().unwrap_or_default();
        let line = reads
            .reads
            .iter()
            .find(|(k, p, _)| *k == kind && *p == id)
            .and_then(|(_, _, read)| last_read_line(read, reads.now));
        if let Some(line) = line {
            part["lastRead"] = line;
        }
    }
}

/// The sources a Check can read: each has a credential or an external read of
/// its own. This machine, Service health, hosts and status pages are not here,
/// and a GitHub account row is not either.
pub const CHECKABLE: [&str; 8] = [
    "anthropic",
    "openai",
    "copilot",
    "neon",
    "sentry",
    "vercel",
    "actionsBilling",
    "azure",
];

/// The poll loops a Check waits on. A part that no loop below reads (the two
/// plan opt-ins' sign-in reads, which sit on their own rate-limit schedule) is
/// never woken by a Check: forcing it would step past the schedule that keeps
/// another program's token from being hammered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadLoop {
    /// The metered providers half of the usage loop.
    Providers,
    /// The Claude log walk half of the usage loop.
    Rollups,
    Crons,
    Azure,
    ActionsBilling,
}

/// The loop that reads a part, or `None` for one no Check wakes.
#[must_use]
pub fn part_loop(kind: &str, part: &str) -> Option<ReadLoop> {
    match (kind, part) {
        ("anthropic", "local") => Some(ReadLoop::Rollups),
        ("anthropic", "api")
        | ("openai", "api")
        | ("copilot", _)
        | ("neon", _)
        | ("sentry", "usage")
        | ("vercel", _) => Some(ReadLoop::Providers),
        ("sentry", "crons") => Some(ReadLoop::Crons),
        ("azure", "export") => Some(ReadLoop::Azure),
        ("actionsBilling", "billing") => Some(ReadLoop::ActionsBilling),
        _ => None,
    }
}

/// How many passes one loop has begun and finished, so a Check can tell that
/// the pass its wake forced has ended: the part states keep only the last
/// success and the last failure, and a repeated failure looks the same twice.
#[derive(Debug, Default)]
pub struct ReadPass {
    started: std::sync::atomic::AtomicU64,
    finished: std::sync::atomic::AtomicU64,
}

impl ReadPass {
    /// The loop is starting a pass.
    pub fn begin(&self) {
        self.started
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// The pass has recorded whatever it read.
    pub fn end(&self) {
        self.finished
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// The number of the pass a wake made now forces: the first one to start
    /// after now, or the one after a pass already in flight. Taken **before**
    /// the wake.
    #[must_use]
    pub fn next(&self) -> u64 {
        self.started.load(std::sync::atomic::Ordering::SeqCst) + 1
    }

    /// Whether pass `number` has finished.
    #[must_use]
    pub fn reached(&self, number: u64) -> bool {
        self.finished.load(std::sync::atomic::Ordering::SeqCst) >= number
    }
}

/// One [`ReadPass`] per [`ReadLoop`].
#[derive(Debug, Default)]
pub struct ReadPasses {
    pub providers: ReadPass,
    pub rollups: ReadPass,
    pub crons: ReadPass,
    pub azure: ReadPass,
    pub actions_billing: ReadPass,
}

impl ReadPasses {
    #[must_use]
    pub fn of(&self, read_loop: ReadLoop) -> &ReadPass {
        match read_loop {
            ReadLoop::Providers => &self.providers,
            ReadLoop::Rollups => &self.rollups,
            ReadLoop::Crons => &self.crons,
            ReadLoop::Azure => &self.azure,
            ReadLoop::ActionsBilling => &self.actions_billing,
        }
    }
}

/// How far a Check got with one part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckOutcome {
    /// The pass the Check forced has finished.
    Settled,
    /// The wait ran out first.
    Pending,
    /// No loop a Check wakes reads this part.
    Scheduled,
}

/// One part of a source that is on, and how far its Check got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedPart {
    pub id: String,
    pub title: String,
    pub outcome: CheckOutcome,
}

/// The parts of a source's walk that are **on**, with the loop that reads
/// each. A part that is off is not listed, so it is neither waited for nor
/// answered, and a Plan limits part stays behind its opt-in.
#[must_use]
pub fn check_targets(kind: &str, walk: &Value) -> Vec<(String, String, Option<ReadLoop>)> {
    walk["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["on"] == true)
        .map(|part| {
            let id = part["id"].as_str().unwrap_or_default().to_owned();
            let title = part["title"].as_str().unwrap_or_default().to_owned();
            let read_loop = part_loop(kind, &id);
            (id, title, read_loop)
        })
        .collect()
}

const CHECK_STILL_READING: &str = "Still reading. The tile shows the answer when it lands.";
const CHECK_NOTHING_READ: &str = "Nothing was read: this part is not fully set up.";
const CHECK_NOTHING_ON: &str = "Nothing is set up to read.";
const CHECK_NO_RECORD: &str = "Nothing was read: the parts checked are not fully set up.";
const CHECK_NONE_FORCED: &str = "Nothing was read: these parts are read on their own schedule.";
const CHECK_DONE: &str = "Checked just now.";
const CHECK_SCHEDULED: &str = "Read on its own schedule, so a check does not force it.";
/// A Check was asked of a source that has none.
pub const CHECK_UNKNOWN_SOURCE: &str = "This source has nothing to check.";

/// What a Check answers: each part that is on, with the line its last read
/// shows once the forced pass has finished. A part whose pass had not finished
/// says so and **never** shows an earlier read, so a wait that ran out cannot
/// paint as OK. Worded here; the page paints it.
#[must_use]
pub fn check_reply(kind: &str, parts: &[CheckedPart], reads: &PartReads) -> Value {
    let pending = parts
        .iter()
        .any(|part| part.outcome == CheckOutcome::Pending);
    let lines: Vec<Value> = parts
        .iter()
        .filter_map(|part| {
            let read = reads
                .reads
                .iter()
                .find(|(k, p, _)| *k == kind && *p == part.id)
                .and_then(|(_, _, read)| last_read_line(read, reads.now));
            let line = match part.outcome {
                CheckOutcome::Pending => {
                    json!({"text": CHECK_STILL_READING, "attention": false})
                }
                CheckOutcome::Settled => {
                    read.unwrap_or_else(|| json!({"text": CHECK_NOTHING_READ, "attention": false}))
                }
                // Nothing recorded and nothing woken: nothing to say.
                CheckOutcome::Scheduled => {
                    let mut line = read?;
                    line["note"] = json!(CHECK_SCHEDULED);
                    line
                }
            };
            Some(json!({"id": part.id, "title": part.title, "line": line}))
        })
        .collect();
    let summary = if parts.is_empty() {
        CHECK_NOTHING_ON
    } else if pending {
        CHECK_STILL_READING
    } else if parts.iter().any(|part| {
        part.outcome == CheckOutcome::Settled
            && reads.reads.iter().any(|(k, p, read)| {
                *k == kind && *p == part.id && last_read_line(read, reads.now).is_some()
            })
    }) {
        CHECK_DONE
    } else if parts
        .iter()
        .any(|part| part.outcome == CheckOutcome::Settled)
    {
        // A loop ran but left no record for any part: its lines say why, and
        // the summary must not say it checked.
        CHECK_NO_RECORD
    } else {
        // Every part is read on its own schedule: nothing was read, so
        // nothing may say it was.
        CHECK_NONE_FORCED
    };
    json!({"kind": kind, "summary": summary, "pending": pending, "parts": lines})
}

/// What the crash-reporting section needs to say beyond the stored toggle.
///
/// Live facts, not a store section — none of this is in a file. It is the
/// difference between a toggle that claims to be doing something and one that
/// says what is actually true: on a build with no DSN, "on" sends nothing, and
/// the operator is entitled to be told that rather than left to infer it from
/// an absence of crash reports.
#[derive(Debug, Clone, Copy, Default)]
pub struct CrashFacts {
    /// Whether this build was compiled with a reporting destination at all.
    /// `false` on every local build that has not exported `SENTRY_DSN`.
    pub build_has_dsn: bool,
    /// Whether a report would actually be sent right now.
    pub active: bool,
    /// Whether the operator has said yes in a session that started with no —
    /// the one case where the toggle needs a relaunch.
    pub needs_restart: bool,
}

/// The whole Settings payload.
///
/// A pure function of the store's sections plus the credential badges — no
/// `Store`, no keyring, no I/O — so it is unit-testable and dumpable as a
/// fixture (`--dump-settings`) without a store file or a keychain prompt.
#[must_use]
pub fn view(
    store: StoreSections<'_>,
    stored: &StoredSecrets,
    openclaw: &openclaw::SettingsFacts,
    crash: CrashFacts,
    updates: Value,
) -> Value {
    let StoreSections {
        settings,
        hosts,
        repos,
        vendors,
        accounts,
        tiles,
        certificate_changed,
        plain_refused,
        agent_versions,
        agent_release,
        part_reads: _,
    } = store;
    json!({
        "title": OPEN_LABEL,
        "openLabel": OPEN_LABEL,
        "closeLabel": "Done",
        "tabs": [
            { "id": "connections", "title": SOURCES_LABEL },
            { "id": "general", "title": "Preferences" },
            { "id": "about", "title": "About", "badge": updates["badge"].clone() },
        ],
        "connections": connections_section(store, stored, openclaw),
        "general": general_tab(settings, tiles, crash),
        "accounts": accounts_tab(accounts, repos, stored),
        "hosts": hosts_tab(
            hosts,
            stored,
            certificate_changed,
            plain_refused,
            AgentRelease {
                versions: agent_versions,
                latest: agent_release,
            },
            &settings.machine_alerts,
        ),
        "services": services_tab(vendors),
        "openclaw": openclaw_tab(openclaw),
        "about": about_tab(updates),
    })
}

#[derive(Debug, serde::Deserialize)]
pub struct ConnectionRoute {
    pub source: String,
    #[serde(default)]
    pub scope: String,
}

/// Resolve ownership from configuration, never from whichever account happens
/// to be first or currently healthy. This runs only when Settings is opened;
/// refreshing a dashboard must not add credential-store reads.
pub fn connection_route(route: &ConnectionRoute, data: &store::StoreData) -> Value {
    let resource = route.scope.strip_prefix("item:");
    let editor = |kind: &str, id: Option<Uuid>| json!({"kind":kind,"entityId":id});
    let mut target = Value::Null;
    let (heading, kinds): (&str, &[&str]) = match route.source.as_str() {
        "hosts" | "containers" => {
            let host = resource.map(|id| id.split('|').next().unwrap_or(id));
            if route.scope == "local"
                || (route.source == "hosts" && host == Some("local"))
                || (route.source == "containers" && host == Some(LOCAL_HOST_SCOPE))
            {
                target = editor("local", None);
            } else if route.source == "containers" {
                let owners: Vec<_> = data
                    .hosts
                    .iter()
                    .filter(|h| resource.is_some_and(|r| r.starts_with(&format!("{}|", h.name))))
                    .collect();
                if let [owner] = owners.as_slice() {
                    target = editor("host", Some(owner.id));
                }
            } else if let Some(host) =
                host.and_then(|id| data.hosts.iter().find(|h| h.id.to_string() == id))
            {
                target = editor("host", Some(host.id));
            }
            (
                "Machine sources",
                if route.scope == "remote" {
                    &["host"]
                } else {
                    &["host", "local"]
                },
            )
        }
        "ghWorkflows" | "ghRunners" => {
            if let Some(resource) = resource {
                if route.source == "ghWorkflows" {
                    if let Some(repo) = data
                        .repos
                        .iter()
                        .find(|r| r.slug.eq_ignore_ascii_case(resource))
                    {
                        target = repo
                            .account_id
                            .filter(|id| data.accounts.iter().any(|a| a.id == *id))
                            .map_or_else(
                                || editor("unattributed", None),
                                |id| editor("account", Some(id)),
                            );
                    }
                } else if let Some((org, _)) = resource.split_once('/') {
                    let owners: Vec<_> = data
                        .accounts
                        .iter()
                        .filter(|a| {
                            a.orgs.as_ref().is_some_and(|orgs| {
                                orgs.iter().any(|o| o.eq_ignore_ascii_case(org))
                            })
                        })
                        .collect();
                    if let [owner] = owners.as_slice() {
                        target = editor("account", Some(owner.id));
                    }
                }
            }
            ("GitHub sources", &["account"])
        }
        "sentryCrons" => {
            target = editor("sentry", None);
            ("Scheduled jobs source", &["sentry"])
        }
        "azureCost" => {
            target = editor("azure", None);
            ("Azure Cost source", &["azure"])
        }
        "actionsBilling" => {
            target = editor("actionsBilling", None);
            ("Actions billing source", &["actionsBilling"])
        }
        "openclawAgents" => {
            target = editor("openclaw", None);
            ("OpenClaw source", &["openclaw"])
        }
        // Three sources feed this one tile: two hold their own Admin key, and
        // Copilot holds its personal token and reads the Actions billing one.
        // A scope or row that names one vendor goes to that vendor's editor;
        // `all`, `attention` and `plans` span them, so the operator chooses.
        "aiUsage" => {
            let vendor = match route.scope.as_str() {
                "anthropic" | "claude" => Some("anthropic"),
                "openai" => Some("openai"),
                "copilot" => Some("copilot"),
                "antigravity" => Some("antigravity"),
                _ => resource.and_then(crate::dashboard::vendor_of),
            };
            if let Some(vendor) = vendor {
                target = editor(vendor, None);
            }
            (
                "AI Usage sources",
                &["anthropic", "openai", "copilot", "antigravity"],
            )
        }
        "usage" => {
            if let Some((provider, _)) = resource.and_then(|id| id.split_once(':')) {
                if ["neon", "sentry", "vercel"].contains(&provider) {
                    target = editor(provider, None);
                }
            }
            ("Usage sources", &["neon", "sentry", "vercel"])
        }
        "services" => {
            if let Some(vendor) = resource.and_then(|id| {
                data.status_vendors
                    .iter()
                    .find(|v| format!("vendor-{}", v.id) == id)
            }) {
                target = editor("vendor", Some(vendor.id));
            } else if resource.is_some_and(|id| {
                crate::services::ServiceId::ALL
                    .iter()
                    .any(|service| service.id() == id)
            }) {
                target = editor("services", None);
            }
            ("Service health sources", &["vendor", "services"])
        }
        _ => (SOURCES_LABEL, &[]),
    };
    json!({"editor":target,"kinds":kinds,"heading":heading,
        "help":"Choose the source that supplies this tile. Tile names and placement stay on the overview."})
}

/// The Sources tab's title and its page's heading. Named once, because a tile
/// with nothing added sends the operator here by this name.
///
/// **Only the words are "source".** The code keeps `connection` for this
/// concept (`connections_section`, the `connections` payload key, the
/// `connections` tab id, `connectionsTab`), because `source` in code already
/// means what a tile shows (`dashboard::SOURCES`, `tile.source`), and one word
/// must not name both. A saved tab id or payload key never reaches the screen.
pub const SOURCES_LABEL: &str = "Sources";
/// Everything read about Claude: API spend, the plan's limits and local usage.
pub const ANTHROPIC_TITLE: &str = store::source_save::ANTHROPIC_TITLE;
/// Everything read about Codex and the OpenAI API.
pub const OPENAI_TITLE: &str = store::source_save::OPENAI_TITLE;
/// GitHub Copilot: its plan or seat limit, and additional usage for an organization and for a person.
pub const COPILOT_TITLE: &str = store::source_save::COPILOT_TITLE;
/// Google Antigravity: plan limits read from the `agy` CLI.
pub const ANTIGRAVITY_TITLE: &str = store::source_save::ANTIGRAVITY_TITLE;
/// The AI sources that feed the AI Usage tile, in the order its body lists them.
/// The sentence below is built from this, so a source added to the tile is named
/// by adding it here.
pub const AI_SOURCE_TITLES: &[&str] = &[
    ANTHROPIC_TITLE,
    OPENAI_TITLE,
    COPILOT_TITLE,
    ANTIGRAVITY_TITLE,
];

/// The one sentence the AI Usage tile shows when no part of any AI source is on:
/// "Anthropic, OpenAI or GitHub Copilot", built from [`AI_SOURCE_TITLES`].
#[must_use]
pub fn none_added_message() -> String {
    let names = match AI_SOURCE_TITLES {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [init @ .., last] => format!("{} or {last}", init.join(", ")),
    };
    format!(
        "No AI usage yet \u{2014} add {names} in \
         {OPEN_LABEL} \u{2192} {SOURCES_LABEL} \u{2192} {ADD_SOURCE_LABEL}"
    )
}

/// The one sentence a source with no part set up shows on its tile.
#[must_use]
pub fn not_set_up_message(title: &str) -> String {
    format!(
        "{title} isn\u{2019}t set up \u{2014} add it in \
         {OPEN_LABEL} \u{2192} {SOURCES_LABEL} \u{2192} {ADD_SOURCE_LABEL}"
    )
}

/// This Mac or PC's own metrics and containers.
pub const LOCAL_TITLE: &str = store::source_save::LOCAL_TITLE;
/// The status pages of the sources this store has added.
pub const SERVICES_TITLE: &str = store::source_save::SERVICES_TITLE;
/// Neon's database usage and estimated charges.
pub const NEON_TITLE: &str = store::source_save::NEON_TITLE;
/// Vercel's billing usage.
pub const VERCEL_TITLE: &str = store::source_save::VERCEL_TITLE;
/// Sentry's error usage and its scheduled-job monitors.
pub const SENTRY_TITLE: &str = store::source_save::SENTRY_TITLE;
/// Azure Cost's daily export and monthly budget.
pub const AZURE_TITLE: &str = store::source_save::AZURE_TITLE;
/// The GitHub organization's Actions billing.
pub const ACTIONS_BILLING_TITLE: &str = store::source_save::ACTIONS_BILLING_TITLE;
/// The button, and the heading of the catalog it opens.
pub const ADD_SOURCE_LABEL: &str = "Add source";

// The names of a source's parts, on its steps and on its row.
const API_PART_TITLE: &str = "API key";
const OPENCLAW_PART_TITLE: &str = "Gateway";
const API_PART_UNREAD_TITLE: &str = "API key not read";
const SENTRY_USAGE_PART_TITLE: &str = "Usage";
const SENTRY_CRONS_PART_TITLE: &str = "Scheduled jobs";
const AZURE_EXPORT_PART_TITLE: &str = "Cost export";
const AZURE_BUDGET_PART_TITLE: &str = "Monthly budget";
const SUBSCRIPTION_PART_TITLE: &str = "Plan limits";
const COPILOT_ORG_PART_TITLE: &str = "Organization";
const COPILOT_PERSONAL_PART_TITLE: &str = "Personal";
const COPILOT_BILLED_PART_TITLE: &str = "Billed to you";
const COPILOT_PERSONAL_UNREAD_TITLE: &str = "Personal token not read";
const LOCAL_PART_TITLE: &str = "Local usage";

/// A row's status: its words, and whether it needs the operator's attention.
fn row_status(text: &str, attention: bool) -> Value {
    json!({
        "text": text, "attention": attention,
        "color": color::hex(if attention { color::AMBER } else { color::MUTED }),
    })
}

/// What a source's row says when the credential store would not answer about its
/// key. Not "Token needed" or a missing-input status ("Organization slug needed"
/// and its kin), which name a piece known to be missing: a store that won't answer says nothing about that.
fn row_status_not_read() -> Value {
    row_status(NOT_READ_LABEL, true)
}

/// A host row's status when its pinned certificate changed (#857).
const HOST_REPAIR_NEEDED_LABEL: &str = "Re-pair needed";
/// A host row's status when the cockpit refuses to dial it over plain HTTP.
const HOST_NOT_PAIRED_LABEL: &str = "Not paired \u{2014} not polled";

/// The live `certificateChanged` flag, and only ever true for a pinned host:
/// the one state in which a host offers to replace its pin. The Sources row
/// and the editor body both read it here, so they cannot disagree.
fn certificate_changed_for(host: &Host, certificate_changed: &[Uuid]) -> bool {
    host.tls_fingerprint.is_some() && certificate_changed.contains(&host.id)
}

/// The live `plainRefused` flag, and only ever true for an UNPINNED host
/// (#449): a pinned one is dialled over TLS, which the guard does not touch.
fn plain_refused_for(host: &Host, plain_refused: &[Uuid]) -> bool {
    host.tls_fingerprint.is_none() && plain_refused.contains(&host.id)
}

/// The tile each Sources group is named for, and the row kinds listed under
/// it, in the order the page paints them. A source that feeds several tiles is
/// listed once, under its primary tile (`SourceSpec::tile_source`), so a row
/// never moves between groups when a part is ticked. `host` and
/// `vendor` have no save-table spec, so this table is the only place their
/// group is named; the drift tests keep the rest in step with
/// `store::source_save::SOURCES` and `connection_route`.
const SOURCE_GROUPS: [(&str, &[&str]); 8] = [
    ("ghWorkflows", &["account"]),
    ("hosts", &["host", "local"]),
    ("usage", &["neon", "sentry", "vercel"]),
    (
        "aiUsage",
        &["anthropic", "openai", "copilot", "antigravity"],
    ),
    ("azureCost", &["azure"]),
    ("actionsBilling", &["actionsBilling"]),
    ("services", &["services", "vendor"]),
    ("openclawAgents", &["openclaw"]),
];

/// A group's heading: its tile's default name as the overview paints it. GitHub
/// names no one tile (an account feeds Repos and Runners), so it is the source's
/// own title.
fn group_heading(tile_source: &str) -> String {
    if tile_source == "ghWorkflows" {
        return store::source_save::GITHUB_TITLE.to_owned();
    }
    crate::dashboard::SOURCES
        .iter()
        .find(|(id, _)| *id == tile_source)
        .map(|(_, title)| crate::dashboard::title_case(title))
        .unwrap_or_default()
}

/// Sort `rows` into [`SOURCE_GROUPS`]: the groups that have a row, each with
/// its row ids, and the flat rows in that same order. Rows within a group keep
/// the order they were pushed in. A row whose kind no group names is never
/// dropped (it is counted, so it must stay openable): it follows the grouped
/// rows in push order, and no group lists it.
fn group_rows(rows: Vec<Value>) -> (Vec<Value>, Vec<Value>) {
    let mut groups = Vec::new();
    let mut ordered = Vec::with_capacity(rows.len());
    for (tile_source, kinds) in SOURCE_GROUPS {
        let members: Vec<&Value> = rows
            .iter()
            .filter(|r| r["kind"].as_str().is_some_and(|k| kinds.contains(&k)))
            .collect();
        if members.is_empty() {
            continue;
        }
        groups.push(json!({
            "id": tile_source,
            "heading": group_heading(tile_source),
            "rows": members.iter().map(|r| r["id"].clone()).collect::<Vec<_>>(),
        }));
        ordered.extend(members.into_iter().cloned());
    }
    let named = |r: &Value| {
        SOURCE_GROUPS
            .iter()
            .any(|(_, kinds)| r["kind"].as_str().is_some_and(|k| kinds.contains(&k)))
    };
    ordered.extend(rows.iter().filter(|r| !named(r)).cloned());
    (groups, ordered)
}

/// The Sources page's one-line count.
fn connections_summary(count: usize, attention: usize) -> String {
    match attention {
        0 => format!("{count} configured"),
        1 => format!("{count} configured \u{b7} 1 needs attention"),
        many => format!("{count} configured \u{b7} {many} need attention"),
    }
}

/// Configuration status is deliberately distinct from liveness. A saved token
/// proves that setup exists, not that its provider accepted the last request.
/// OpenClaw has live facts here; other sources say only what this snapshot knows.
/// The one qualification is a remote host's row (#857): a changed certificate
/// or a refused plain-HTTP dial is a configuration fault whose fix is in
/// Settings, so the row says "Re-pair needed" or "Not paired — not polled"
/// when the live flag says so (never by inference), with attention. "Paused"
/// still wins.
///
/// What each part's last read returned is not here either: it is a `lastRead`
/// line on that part of the source's walk ([`attach_last_reads`]), under the
/// part's summary on the pick step and above its field on its own step. A row's
/// status never carries it.
fn connection_rows(
    store: StoreSections<'_>,
    stored: &StoredSecrets,
    openclaw: &openclaw::SettingsFacts,
) -> Vec<Value> {
    let status = row_status;
    let row = |id: String,
               kind: &str,
               entity: Option<String>,
               title: &str,
               identity: String,
               feeds: &str,
               state: Value| {
        json!({
            "id": id, "kind": kind, "entityId": entity, "title": title,
            "identity": identity, "feeds": feeds, "status": state,
        })
    };
    let mut rows = Vec::new();
    for account in store.accounts {
        rows.push(row(
            format!("account:{}", account.id),
            "account",
            Some(account.id.to_string()),
            "GitHub",
            account.label.clone(),
            "GitHub repos · Runners",
            if !account.enabled {
                status("Paused", false)
            } else if stored.account_key(account.id) == StoredKey::Unread {
                // A store that won't answer says nothing about the token.
                row_status_not_read()
            } else if stored.account_key(account.id) == StoredKey::Stored {
                status("Configured", false)
            } else {
                status("Token needed", true)
            },
        ));
    }
    let agent = AgentRelease {
        versions: store.agent_versions,
        latest: store.agent_release,
    };
    for host in store.hosts {
        let mut entry = row(
            format!("host:{}", host.id),
            "host",
            Some(host.id.to_string()),
            "Remote host",
            host.name.clone(),
            "Machines · Containers / VMs",
            if !host.enabled {
                // Paused wins: a paused host is not polled on purpose.
                status("Paused", false)
            } else if certificate_changed_for(host, store.certificate_changed) {
                status(HOST_REPAIR_NEEDED_LABEL, true)
            } else if plain_refused_for(host, store.plain_refused) {
                status(HOST_NOT_PAIRED_LABEL, true)
            } else {
                match stored.host_token(host.id) {
                    StoredKey::Stored => status("Configured", false),
                    // A store that won't answer says nothing about the token.
                    StoredKey::Unread => row_status_not_read(),
                    StoredKey::Absent => status("Token needed", true),
                }
            },
        );
        // The same line the host's editor carries, from the same builder, so
        // the two cannot differ (#865). Only a host row has one; "unknown" is a
        // line, never an absence. It is informational: it never enters
        // `attention` below.
        entry["agentRelease"] = agent.line(host);
        rows.push(entry);
    }
    let s = store.settings;
    // Unread counts as there: a store that won't answer says nothing about
    // whether a key exists, so the source stays a row.
    let (neon_there, sentry_there, vercel_there) = (
        stored.neon != StoredKey::Absent,
        stored.sentry != StoredKey::Absent,
        stored.vercel != StoredKey::Absent,
    );
    // Which of Sentry's parts are on is named, not implied by the token: the one
    // token feeds both.
    let sentry_feeds = added_parts(&[
        (s.sentry_usage_enabled, SENTRY_USAGE_PART_TITLE),
        (s.sentry_crons_enabled, SENTRY_CRONS_PART_TITLE),
    ]);
    let sentry_feeds = if sentry_feeds.is_empty() {
        "No part picked"
    } else {
        sentry_feeds.as_str()
    };
    // The words for a row whose token is stored and whose other input is not: what
    // is empty, named. Neon and Vercel need only a token, so theirs never shows.
    for (kind, title, identity, feeds, credential, configured, complete, unread, lacks) in [
        (
            "neon",
            "Neon",
            s.neon_org_id.as_str(),
            "Usage",
            neon_there,
            !s.neon_org_id.is_empty() || neon_there,
            stored.neon == StoredKey::Stored,
            stored.neon == StoredKey::Unread,
            "Token needed",
        ),
        (
            "sentry",
            "Sentry",
            s.sentry_org_slug.as_str(),
            sentry_feeds,
            sentry_there,
            !s.sentry_org_slug.is_empty() || sentry_there,
            stored.sentry == StoredKey::Stored && !s.sentry_org_slug.is_empty(),
            stored.sentry == StoredKey::Unread,
            "Organization slug needed",
        ),
        (
            "vercel",
            "Vercel",
            s.vercel_team_id.as_str(),
            "Usage",
            vercel_there,
            !s.vercel_team_id.is_empty() || vercel_there,
            stored.vercel == StoredKey::Stored,
            stored.vercel == StoredKey::Unread,
            "Token needed",
        ),
    ] {
        if configured {
            rows.push(row(
                kind.into(),
                kind,
                None,
                title,
                identity.into(),
                feeds,
                if unread {
                    row_status_not_read()
                } else if complete {
                    status("Configured", false)
                } else {
                    status(if credential { lacks } else { "Token needed" }, true)
                },
            ));
        }
    }
    // Its own token and its own org: the GitHub account's token never stands in
    // for it, and neither half alone is a working source.
    let billing_token_there = stored.actions_billing != StoredKey::Absent;
    if !s.actions_billing_org.is_empty() || billing_token_there {
        rows.push(row(
            "actionsBilling".into(),
            "actionsBilling",
            None,
            ACTIONS_BILLING_TITLE,
            s.actions_billing_org.clone(),
            "Actions billing",
            if stored.actions_billing == StoredKey::Unread {
                row_status_not_read()
            } else if stored.actions_billing == StoredKey::Stored
                && !s.actions_billing_org.is_empty()
            {
                status("Configured", false)
            } else {
                status(
                    if billing_token_there {
                        "Organization needed"
                    } else {
                        "Token needed"
                    },
                    true,
                )
            },
        ));
    }
    if azure_export_there(s) || azure_budget_there(s) {
        // A budget alone is a half-made source: the panel has no export to read.
        let complete = !s.azure_storage_account.is_empty() && !s.azure_cost_container.is_empty();
        rows.push(row(
            "azure".into(),
            "azure",
            None,
            "Azure Cost",
            s.azure_storage_account.clone(),
            "Azure Cost",
            status(
                if complete {
                    "Uses Azure CLI"
                } else {
                    "Cost export needed"
                },
                !complete,
            ),
        ));
    }
    if !s.openclaw_gateway_url.is_empty() || stored.openclaw != StoredKey::Absent {
        let (text, tint) = openclaw_status(&openclaw.connection);
        rows.push(row(
            "openclaw".into(),
            "openclaw",
            None,
            "OpenClaw",
            s.openclaw_gateway_url.clone(),
            "OpenClaw",
            if s.openclaw_gateway_url.is_empty() && stored.openclaw == StoredKey::Unread {
                // The row exists only because the token might be there.
                row_status_not_read()
            } else {
                json!({"text": text, "color": color::hex(tint),
                    "attention": openclaw.pairing.is_some() || tint == color::RED})
            },
        ));
    }
    if s.local_source_added() {
        // Added and paused is a row that stays, as a paused host's does. Its
        // `enabled` and `help` are what its editor paints; adding it goes
        // through the steps, which carry the same help.
        let mut entry = row(
            "local".into(),
            "local",
            None,
            LOCAL_TITLE,
            String::new(),
            "Machines · Containers / VMs",
            status(
                if s.local_monitoring_enabled {
                    "Configured"
                } else {
                    "Paused"
                },
                false,
            ),
        );
        entry["enabled"] = json!(s.local_monitoring_enabled);
        entry["help"] = json!(local_help());
        rows.push(entry);
    }
    let key_status = |key: StoredKey| {
        if key == StoredKey::Unread {
            row_status_not_read()
        } else {
            status("Configured", false)
        }
    };
    let anthropic = added_parts(&[
        stored.anthropic_admin.row_part(),
        (s.claude_plan_usage_enabled, SUBSCRIPTION_PART_TITLE),
        (s.claude_local_logs_enabled, LOCAL_PART_TITLE),
    ]);
    if !anthropic.is_empty() {
        rows.push(row(
            "anthropic".into(),
            "anthropic",
            None,
            ANTHROPIC_TITLE,
            String::new(),
            &anthropic,
            key_status(stored.anthropic_admin),
        ));
    }
    let openai = added_parts(&[
        stored.openai_admin.row_part(),
        (s.codex_plan_usage_enabled, SUBSCRIPTION_PART_TITLE),
    ]);
    if !openai.is_empty() {
        rows.push(row(
            "openai".into(),
            "openai",
            None,
            OPENAI_TITLE,
            String::new(),
            &openai,
            key_status(stored.openai_admin),
        ));
    }
    // Which personal parts are on is named, not implied by the token: the one
    // token feeds both, as Sentry's does. A token the store won't hand over is
    // one entry, since nothing can say which part it would feed.
    let personal_stored = stored.copilot_personal == StoredKey::Stored;
    let copilot = added_parts(&[
        (s.copilot_org_enabled, COPILOT_ORG_PART_TITLE),
        (
            stored.copilot_personal == StoredKey::Unread,
            COPILOT_PERSONAL_UNREAD_TITLE,
        ),
        (
            personal_stored && s.copilot_seat_enabled,
            COPILOT_PERSONAL_PART_TITLE,
        ),
        (
            personal_stored && s.copilot_personal_billing_enabled,
            COPILOT_BILLED_PART_TITLE,
        ),
    ]);
    if copilot_added(s, stored) {
        let copilot = if copilot.is_empty() {
            "No part picked".to_owned()
        } else {
            copilot
        };
        // The organization half reads Actions billing's token and organization,
        // so it is not a working part without them.
        let needs_billing = s.copilot_org_enabled
            && (stored.actions_billing == StoredKey::Absent || s.actions_billing_org.is_empty());
        let identity = [
            s.copilot_org_enabled
                .then_some(s.actions_billing_org.as_str()),
            (stored.copilot_personal != StoredKey::Absent).then_some(s.copilot_username.as_str()),
        ]
        .into_iter()
        .flatten()
        .filter(|login| !login.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
        rows.push(row(
            "copilot".into(),
            "copilot",
            None,
            COPILOT_TITLE,
            identity,
            &copilot,
            if stored.copilot_personal == StoredKey::Unread
                || (s.copilot_org_enabled && stored.actions_billing == StoredKey::Unread)
            {
                row_status_not_read()
            } else if needs_billing {
                status(COPILOT_NEEDS_BILLING_LABEL, true)
            } else {
                status("Configured", false)
            },
        ));
    }
    if s.antigravity_plan_usage_enabled {
        rows.push(row(
            "antigravity".into(),
            "antigravity",
            None,
            ANTIGRAVITY_TITLE,
            String::new(),
            SUBSCRIPTION_PART_TITLE,
            status("Configured", false),
        ));
    }
    if s.service_health_enabled {
        rows.push(row(
            "services".into(),
            "services",
            None,
            SERVICES_TITLE,
            String::new(),
            "Service Health",
            status("Configured", false),
        ));
    }
    for vendor in store.vendors {
        rows.push(row(
            format!("vendor:{}", vendor.id),
            "vendor",
            Some(vendor.id.to_string()),
            "Status page",
            vendor.label.clone(),
            "Service health",
            status(
                if vendor.enabled {
                    "Configured"
                } else {
                    "Paused"
                },
                false,
            ),
        ));
    }
    rows
}

/// The rows whose status asks for the operator's attention, from the same
/// builder the Sources page reads ([`connection_rows`]), so the overview's
/// "Sources · N" chip and the page's own count cannot disagree. Pure over its
/// inputs: it reads no credential store, which is why the overview may call it
/// on every refresh with a cached [`StoredSecrets`].
#[must_use]
pub fn setup_rows(
    store: StoreSections<'_>,
    stored: &StoredSecrets,
    openclaw: &openclaw::SettingsFacts,
) -> Vec<Value> {
    connection_rows(store, stored, openclaw)
        .into_iter()
        .filter(|r| r["status"]["attention"] == true)
        .collect()
}

/// The overview chip's words: "Sources · N".
#[must_use]
pub fn setup_chip_label(count: usize) -> String {
    format!("{SOURCES_LABEL} \u{b7} {count}")
}

/// The route the "Sources · N" chip opens Settings with. Not a source: it names
/// the page of rows that need setup, which [`setup_route`] answers.
pub const SETUP_ROUTE: &str = "setup";

/// What Settings → Sources lists for the [`SETUP_ROUTE`]: only the rows whose
/// status needs attention, by id, and no kind filter, so a GitHub account that
/// is fine does not ride in with the one that is not. `rows` are the Sources
/// page's own rows from the payload just built, never a second list of rules.
#[must_use]
pub fn setup_route(rows: &[Value]) -> Value {
    let ids: Vec<&Value> = rows
        .iter()
        .filter(|r| r["status"]["attention"] == true)
        .map(|r| &r["id"])
        .collect();
    json!({"editor":null,"kinds":[],"rows":ids,"heading":"Sources that need setup",
        "empty":"No source needs setup.",
        "help":"Finish each source below, or remove it. Sources that are set up are on All sources."})
}

/// The route Settings opens at: the page of rows that need setup for
/// [`SETUP_ROUTE`], whose rows are the Sources page's own (`rows`, from the
/// payload just built), and otherwise [`connection_route`].
#[must_use]
pub fn view_route(route: &ConnectionRoute, data: &store::StoreData, rows: &[Value]) -> Value {
    if route.source == SETUP_ROUTE {
        setup_route(rows)
    } else {
        connection_route(route, data)
    }
}

fn connections_section(
    store: StoreSections<'_>,
    stored: &StoredSecrets,
    openclaw: &openclaw::SettingsFacts,
) -> Value {
    let tile_sources: Vec<String> = store.tiles.iter().map(|tile| tile.source.clone()).collect();
    let tile_sources = tile_sources.as_slice();
    let mut rows = connection_rows(store, stored, openclaw);
    // The one source whose steps differ by row: each account opens its own.
    for entry in &mut rows {
        let Some(account) = entry["entityId"]
            .as_str()
            .filter(|_| entry["kind"] == "account")
            .and_then(|id| store.accounts.iter().find(|a| a.id.to_string() == id))
        else {
            continue;
        };
        let orphaned = account_removal_impact(store.repos, account.id);
        entry["walk"] = account_walk(
            Some(account),
            stored.account_key(account.id),
            account_removal_prompt(&orphaned, &account.orgs.clone().unwrap_or_default()),
            tile_sources,
        );
        attach_removal_tiles(
            &mut entry["walk"],
            "account",
            Some(account.id),
            &store,
            stored,
        );
    }
    let s = store.settings;
    let attention = rows
        .iter()
        .filter(|r| r["status"]["attention"] == true)
        .count();
    let count = rows.len();
    let (groups, rows) = group_rows(rows);
    let mut catalog = json!([
            {"kind":"account", "title":"GitHub", "feeds":"Repositories and self-hosted runners",
                "walk": account_walk(None, StoredKey::Absent, None, tile_sources)},
            {"kind":"host", "title":"Remote host", "feeds":"Machines, containers and virtual machines"},
            local_entry(s, tile_sources),
            anthropic_entry(s, stored, tile_sources),
            openai_entry(s, stored, tile_sources),
            copilot_entry(s, stored, tile_sources),
            antigravity_entry(s, tile_sources),
            neon_entry(s, stored, tile_sources),
            sentry_entry(s, stored, tile_sources),
            vercel_entry(s, stored, tile_sources),
            azure_entry(s, tile_sources),
            actions_billing_entry(s, stored, tile_sources),
            openclaw_entry(s, stored, tile_sources),
            services_entry(s, tile_sources),
            {"kind":"vendor", "title":"Status page", "feeds":"A custom service and its component"},
    ]);
    // Each source's steps carry the sentences its save table refuses with.
    for entry in catalog.as_array_mut().into_iter().flatten() {
        let kind = entry["kind"].as_str().unwrap_or_default().to_owned();
        if !entry["walk"].is_null() {
            stamp_from_save_table(&kind, &mut entry["walk"]);
            // An account's removal is its own row's (attached above); the
            // catalog's account steps are the blank ones Add source opens.
            if kind != "account" {
                attach_removal_tiles(&mut entry["walk"], &kind, None, &store, stored);
            }
            attach_last_reads(&kind, &mut entry["walk"], store.part_reads);
            // A source can be checked while a part that a loop reads is on: a
            // plan opt-in alone has no loop a Check wakes, so it has no button.
            entry["walk"]["checkable"] = json!(
                CHECKABLE.contains(&kind.as_str())
                    && check_targets(&kind, &entry["walk"])
                        .iter()
                        .any(|(_, _, read_loop)| read_loop.is_some())
            );
        }
    }
    json!({
        "heading": SOURCES_LABEL,
        "summary": connections_summary(count, attention),
        "attentionCount": if attention == 0 { String::new() } else { attention.to_string() },
        "groups": groups,
        "rows": rows,
        "empty": "Add a source to start monitoring.",
        "addLabel": ADD_SOURCE_LABEL,
        "backLabel": "← Sources",
        "allLabel": "All sources",
        "catalogHeading": ADD_SOURCE_LABEL,
        "catalogHelp": "One source can feed several tiles.",
        "catalog": catalog,
        "walkLabels": {
            "step": "{title} \u{b7} step {n} of {total}",
            "pickHeading": "What do you want to set up?",
            "nextLabel": "Next", "backLabel": "Back", "cancelLabel": "Cancel", "finishLabel": "Finish",
            "readyHeading": "Ready",
            "readyHelp": "This source will show:",
            "removeTitle": "Remove {title}?",
            "removeFinishLabel": REMOVE_LABEL,
            "removeHelp": "This removes the source.",
            "removeTiles": "Also remove {tiles}",
            "removeTilesJoin": " and ",
            "notSetUp": "not set up",
            "turnsOff": "turned off at Finish",
            "removeLabel": "Remove source",
            "alsoFor": "Also for {title}:",
            "moreLabel": "More about this step",
            "checkLabel": "Check",
            "checkingLabel": "Checking\u{2026}",
            "checkHelp": "Reads with what is saved, not what is typed here.",
        },
        "unattributedLabel": "Repositories needing an account",
        "layoutHelp": "Tile names, scope, placement and views are in each tile\u{2019}s Configure.",
        "advancedLabel": "Advanced options",
        "replaceLabel": "Replace…", "addCredentialLabel": "Add credential…",
        "cancelLabel": "Cancel", "saveLabel": "Save changes",
        "saveFailed": "Could not save these changes. Try again.",
        "monitorLabel": MONITOR_LABEL,
        "unsavedHeading": "Keep your changes?",
        "unsavedHelp": "This editor has unsaved changes.",
        "keepLabel": "Keep editing", "discardLabel": "Discard changes",
        "hostNameLabel": "Source name", "hostAddressLabel": "Address", "hostPortLabel": "Agent port",
    })
}

fn general_tab(settings: &Settings, tiles: &[OverviewTile], crash: CrashFacts) -> Value {
    json!({
        // Where each poll cadence is, and its value (#858). Read-only: a cadence
        // is edited in the Configure of the tile it feeds, which each row opens.
        "cadences": crate::cadence::index(settings, tiles),
        "crashReporting": crash_reporting_section(settings, crash),
        "windowSize": window_size_section(settings),
    })
}

/// The window-size readout's toggle. Saves on the spot, like the crash box:
/// it changes nothing but what is painted, so there is no draft to keep.
fn window_size_section(settings: &Settings) -> Value {
    json!({
        "heading": "Window Size",
        "label": "Show the window size",
        "value": settings.show_window_size,
        "help": "Shows the window\u{2019}s width \u{d7} height in CSS pixels at the top of the window, for picking layout breakpoints. It floats over the page and takes no space, so it never changes the size it reports. Off by default.",
        "readout": window_size_readout(settings),
    })
}

/// Whether the page floats its window size, and what it calls it: `null` when
/// the operator has not asked for it.
///
/// Carried by both `dashboard_view` and the Preferences tab, so the readout
/// appears the moment its box is ticked and stays right once Settings closes.
/// The numbers are not here: only the page can measure itself.
pub(crate) fn window_size_readout(settings: &Settings) -> Value {
    if settings.show_window_size {
        json!({ "label": "Window size" })
    } else {
        Value::Null
    }
}

/// The crash-reporting opt-in, and one line saying what it is currently doing.
///
/// Its own group rather than a third field beside the two Apply-gated ones,
/// and it saves on the spot like every other checkbox in this surface. Consent
/// is not a draft: an operator who unticks this box and closes the window has
/// withdrawn permission, and an unpressed Apply button is not a defensible
/// reason to keep reporting.
fn crash_reporting_section(settings: &Settings, crash: CrashFacts) -> Value {
    let enabled = settings.crash_reporting_enabled;
    // Four states, said plainly. The temptation is to render only the toggle
    // and let "on" imply "reporting" — but on a build with no DSN that is
    // false, and the operator would have no way to find out except by never
    // seeing a crash report, which is also what success looks like.
    let status = if !enabled {
        "Off. Nothing is sent."
    } else if !crash.build_has_dsn {
        "On — but this build carries no reporting destination, so nothing is sent. That is normal for a build you compiled yourself."
    } else if crash.needs_restart {
        "On. It starts reporting when you next launch Solador."
    } else if crash.active {
        "On. Panics are scrubbed and sent."
    } else {
        // Enabled in the store, a DSN present, not active and not waiting on a
        // restart: something refused it — an unparseable DSN, or a save that
        // did not persist. Say the true thing rather than the flattering one.
        "On in your settings, but not running in this session. Nothing is being sent."
    };
    json!({
        "heading": "Crash Reporting",
        "label": "Send crash reports",
        "value": enabled,
        "status": status,
        "help": "Off by default. When on, a panic is reported with its stack trace after scrubbing: host addresses, host names, tokens, absolute paths and local variables are removed before anything leaves this machine. No usage or analytics data is ever sent.",
    })
}

/// The names of a source's added parts, in step order, or `""` for none.
fn added_parts(parts: &[(bool, &str)]) -> String {
    parts
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, title)| *title)
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

/// A tile for a source's Ready step, or the fact that it has one.
fn tile_offer(source: &str, tile_sources: &[String]) -> Value {
    let title = crate::dashboard::SOURCES
        .iter()
        .find(|(id, _)| *id == source)
        .map_or("", |(_, title)| *title);
    // No `U`: the tile names that start with one ("Usage") say "you".
    let article = if title.starts_with(['A', 'E', 'I', 'O']) {
        "an"
    } else {
        "a"
    };
    json!({
        "source": source,
        "label": format!("Add {article} {title} tile"),
        "noun": format!("{article} {title} tile"),
        "present": tile_sources.iter().any(|id| id == source),
    })
}

/// The sentence for a removal that leaves no tile to offer, when the source has
/// no tile on the overview at all.
const REMOVE_NO_TILE: &str = "It has no tile on the overview.";

/// The sentence for a removal that leaves no tile to offer, when every tile the
/// source feeds is still fed by another source.
const REMOVE_TILE_STAYS: &str =
    "Its tile stays on the overview, because another source still feeds it.";

/// [`REMOVE_TILE_STAYS`] for a source with more than one such tile.
const REMOVE_TILES_STAY: &str =
    "Its tiles stay on the overview, because another source still feeds them.";

/// Whether the credential item `key` holds a value, or may (a store that won't
/// answer is [`StoredKey::Unread`], which counts as there, as the Sources list
/// counts it). The one mapping from a credential item to what [`StoredSecrets`]
/// read, for `store::source_save::FeedFacts`; the production walk and the test
/// that holds the save's definition of "set up" to the Sources list both use it.
fn stored_there(stored: &StoredSecrets, key: SecretKey) -> bool {
    match key {
        SecretKey::NeonApiKey => stored.neon != StoredKey::Absent,
        SecretKey::SentryUsageToken => stored.sentry != StoredKey::Absent,
        SecretKey::VercelApiToken => stored.vercel != StoredKey::Absent,
        SecretKey::ActionsBillingToken => stored.actions_billing != StoredKey::Absent,
        SecretKey::AnthropicAdminKey => stored.anthropic_admin != StoredKey::Absent,
        SecretKey::OpenAiAdminKey => stored.openai_admin != StoredKey::Absent,
        SecretKey::CopilotPersonalToken => stored.copilot_personal != StoredKey::Absent,
        SecretKey::OpenClawBearerToken => stored.openclaw != StoredKey::Absent,
        _ => false,
    }
}

/// What removing (or unticking a part of) the source `kind` could take off the
/// overview: the tiles whose tile source nothing but this source feeds, as
/// `{id, title, source, noun}` with Rust's noun for each ("the Usage tile"), and
/// the sentence to say when there is none. Which of them a given set of ticks
/// leaves orphaned is the steps' to work out from the part each tile source
/// belongs to; `store::source_save` refuses any the save does not leave so.
///
/// `row` is the account being removed, so another account still feeds what it
/// does.
fn attach_removal_tiles(
    walk: &mut Value,
    kind: &str,
    row: Option<Uuid>,
    store: &StoreSections<'_>,
    stored: &StoredSecrets,
) {
    let Some(spec) = store::source_save::spec(kind) else {
        return;
    };
    let there = |key: SecretKey| stored_there(stored, key);
    let facts = store::source_save::FeedFacts {
        settings: store.settings,
        accounts: store.accounts,
        hosts: store.hosts,
        vendors: store.vendors,
        there: &there,
    };
    let sources = store::source_save::tile_sources_of(spec);
    let tiles: Vec<Value> = store
        .tiles
        .iter()
        .filter(|tile| {
            sources.contains(&tile.source.as_str())
                && !store::source_save::fed_elsewhere(kind, row, &tile.source, &facts)
        })
        .map(|tile| {
            json!({
                "id": tile.id, "title": tile.title, "source": tile.source,
                "noun": format!("the {} tile", tile.title),
            })
        })
        .collect();
    let existing = store
        .tiles
        .iter()
        .filter(|tile| sources.contains(&tile.source.as_str()))
        .count();
    walk["removeTiles"] = json!(tiles);
    walk["removeKeeps"] = if !tiles.is_empty() {
        Value::Null
    } else if existing == 1 {
        json!(REMOVE_TILE_STAYS)
    } else if existing > 1 {
        json!(REMOVE_TILES_STAY)
    } else {
        json!(REMOVE_NO_TILE)
    };
}

/// One step of a source's walk. `ready` names it on the Ready step.
fn walk_part(id: &str, title: &str, summary: &str, on: bool, ready: &str, help: &str) -> Value {
    json!({"id": id, "title": title, "summary": summary, "on": on, "ready": ready, "help": help})
}

/// `part` with the one-line requirement a step leads with: the token type, its
/// resource owner and the one permission, or the one prerequisite. `help` keeps
/// the rest and does not say it again. A part with neither has no `need` key at
/// all, so the step paints its whole help as it always did.
fn with_need(mut part: Value, need: &str) -> Value {
    part["need"] = json!(need);
    part
}

/// The API key step. `stored` says a key exists and never what it is, and the
/// help names the kind of key, because an ordinary API key is the mistake this
/// step invites.
fn api_part(key: StoredKey, need: &str, help: &str, placeholder: &str) -> Value {
    // Ticked unless the store said there is none: an unticked key is removed at
    // Finish, and a store that won't answer can't remove anything.
    let on = key != StoredKey::Absent;
    let part = walk_part(
        "api",
        API_PART_TITLE,
        "Spend from an Admin API key",
        on,
        "API spend",
        help,
    );
    with_secret(
        with_need(part, need),
        key,
        "Admin API key",
        placeholder,
        "key",
    )
}

/// `part` with the credential it asks for. `stored` says a credential exists
/// and never what it is; `noun` is what the stored line calls it.
fn with_secret(
    mut part: Value,
    key: StoredKey,
    label: &str,
    placeholder: &str,
    noun: &str,
) -> Value {
    part["secret"] = json!({
        "label": label,
        "placeholder": placeholder,
        "stored": key != StoredKey::Absent,
        "storedLabel": if key == StoredKey::Unread {
            format!("The credential store didn\u{2019}t answer. Leave this empty to keep any {noun} it holds.")
        } else {
            format!("A {noun} is stored. Leave this empty to keep it.")
        },
    });
    part
}

/// A non-secret value a part asks for, written at Finish with the rest. `id`
/// is the input's name in `store::source_save`; `rate` makes it a number.
/// `required` is left null here: [`stamp_from_save_table`] fills it, and each
/// key's own refusal, from the table that applies the save.
fn walk_input(id: &str, label: &str, value: &str, rate: bool, advanced: bool) -> Value {
    json!({
        "id": id, "label": label, "value": value, "number": rate,
        "advanced": advanced, "required": null,
    })
}

/// `input` with the format hint its field shows while empty.
fn with_placeholder(mut input: Value, placeholder: &str) -> Value {
    input["placeholder"] = json!(placeholder);
    input
}

/// Puts on a source's steps the sentences its save table refuses with: each
/// input's `required` (the sentence, or null when an empty value is fine) and
/// each key's `secret.missing`. They are the table's own words, so the step
/// that asks and the Finish that refuses cannot say different things, and
/// none is authored in the frontend. A part or input the table does not name
/// is left as drawn.
fn stamp_from_save_table(kind: &str, walk: &mut Value) {
    let Some(spec) = store::source_save::spec(kind) else {
        return;
    };
    let Some(parts) = walk["parts"].as_array_mut() else {
        return;
    };
    for part in parts {
        let Some(saved) = spec
            .parts
            .iter()
            .find(|saved| Some(saved.id) == part["id"].as_str())
        else {
            continue;
        };
        if let (Some(key), true) = (&saved.key, part["secret"].is_object()) {
            // An optional key is never refused for being absent, so the step
            // has no sentence to show for it.
            part["secret"]["missing"] = if key.optional {
                Value::Null
            } else {
                json!(key.missing)
            };
        }
        let Some(inputs) = part["inputs"].as_array_mut() else {
            continue;
        };
        for input in inputs {
            if let Some(saved) = saved
                .inputs
                .iter()
                .find(|saved| Some(saved.id) == input["id"].as_str())
            {
                input["required"] = json!(saved.required);
            }
        }
    }
}

/// A quota as its field shows it: nothing for the zero that hides the bar.
fn quota_text(quota: u64) -> String {
    if quota == 0 {
        String::new()
    } else {
        quota.to_string()
    }
}

/// A rate as its field shows it: nothing for the zero that hides the row.
fn rate_text(rate: f64) -> String {
    if rate == 0.0 {
        String::new()
    } else {
        rate.to_string()
    }
}

const GITHUB_TOKEN_PART_TITLE: &str = "Token";
const GITHUB_ORGS_PART_TITLE: &str = "Organizations";

/// A GitHub account's steps: its token and name, then the organizations it
/// watches, then Ready. Both are always set up (`pick: false`); the alternative
/// is Remove source, which is what `removeHelp` words for an account that has
/// repos or organizations depending on it.
///
/// `account` is `None` for the steps Add source opens, which have no row until
/// Finish; the save then creates one. For a row, `row` names it so the save
/// touches that account and no other. Watched repos stay on the account's card
/// (`cardLabel` is the way there), since tracking is per repo and repeatable.
fn account_walk(
    account: Option<&VendorAccount>,
    key: StoredKey,
    removal_prompt: Option<String>,
    tile_sources: &[String],
) -> Value {
    let label = account.map(|a| a.label.as_str()).unwrap_or_default();
    let orgs = account
        .and_then(|a| a.orgs.as_ref())
        .map(|orgs| orgs.join(", "))
        .unwrap_or_default();
    let mut token = with_secret(
        with_need(
            walk_part(
                "token",
                GITHUB_TOKEN_PART_TITLE,
                "A fine-grained token and the account\u{2019}s name",
                true,
                "Repositories",
                "The token is stored in your OS credential store under this account\u{2019}s own item, never in the settings file. The name labels this account\u{2019}s lines on the Repos panel.",
            ),
            "A fine-grained personal access token with read access to Actions, Contents, Issues and Pull requests, plus the organization permission Projects (read) for the READY column.",
        ),
        key,
        "Fine-grained PAT",
        "github_pat_\u{2026}",
        "token",
    );
    token["inputs"] = json!([walk_input("name", "Name (e.g. work)", label, false, false)]);
    token["tile"] = tile_offer("ghWorkflows", tile_sources);
    let mut watched = with_need(
        walk_part(
            "orgs",
            GITHUB_ORGS_PART_TITLE,
            "Organizations whose self-hosted runners are watched",
            true,
            "Runner organizations",
            "The GitHub Runners panel lists each watched organization\u{2019}s self-hosted runners, polled with this account\u{2019}s token. Separate names with commas; leave it empty to watch none. An organization can be watched by one account.",
        ),
        "This account\u{2019}s token needs organization read access to Self-hosted runners.",
    );
    watched["inputs"] = json!([walk_input(
        "orgs",
        "Organizations (e.g. acme, globex)",
        &orgs,
        false,
        false
    )]);
    watched["tile"] = tile_offer("ghRunners", tile_sources);
    let mut walk = json!({
        "parts": [token, watched],
        "tile": tile_offer("ghWorkflows", tile_sources),
        "pick": false,
        "added": account.is_some(),
        "row": account.map(|a| a.id.to_string()),
        "removeHelp": removal_prompt,
        // The name the removal heading puts in `{title}`: the account's own,
        // since every account row's title is "GitHub".
        "removeName": account.map(|a| a.label.as_str()),
        "cardLabel": account.map(|_| "Watched repos\u{2026}"),
    });
    stamp_from_save_table("account", &mut walk);
    walk
}

fn neon_entry(s: &Settings, stored: &StoredSecrets, tile_sources: &[String]) -> Value {
    let key = stored.neon;
    let mut part = with_secret(
        with_need(
            walk_part(
                "neon",
                NEON_TITLE,
                "Compute and storage usage",
                // The same test as the row: an org id with no key is a half-made source.
                key != StoredKey::Absent || !s.neon_org_id.is_empty(),
                "Compute and storage usage",
                "Powers the Neon rows on the Usage tile (month-to-date compute and branch storage). The key is kept in your OS credential store; the organization ID is not a secret and is stored as a normal preference.",
            ),
            "Create an organization API key in the Neon console: it is scoped to the organization\u{2019}s projects and, unlike a personal key, isn\u{2019}t tied to one user account.",
        ),
        key,
        "Organization API key",
        "napi_\u{2026}",
        "key",
    );
    part["inputs"] = json!([
        walk_input("orgId", "Organization ID", &s.neon_org_id, false, false),
        walk_input(
            "usdPerCuHour",
            "$ per CU-hour",
            &rate_text(s.neon_usd_per_cu_hour),
            true,
            true
        ),
        walk_input(
            "usdPerGibMonth",
            "$ per GiB-month storage",
            &rate_text(s.neon_usd_per_gib_month),
            true,
            true
        ),
    ]);
    part["advancedHelp"] = json!("Your plan\u{2019}s usage-based rates from the Neon console\u{2019}s Billing page. Both empty hides the estimated-charges row; the app ships no price table, so the estimate can never silently rot when Neon reprices.");
    json!({
        "kind": "neon", "title": NEON_TITLE,
        "feeds": "Database usage and estimated charges",
        "walk": {"parts": [part], "tile": tile_offer("usage", tile_sources)},
    })
}

fn sentry_entry(s: &Settings, stored: &StoredSecrets, tile_sources: &[String]) -> Value {
    let key = stored.sentry;
    // A part is on only for a source that exists: a file from before the parts
    // keeps both flags on, which says nothing about a Sentry that was never set up.
    let there = key != StoredKey::Absent || !s.sentry_org_slug.is_empty();
    let shared = "The token is kept in your OS credential store; the organization slug is not a secret and is stored as a normal preference. One token and one slug serve both Usage and Scheduled jobs.";
    // Both parts name the token and the slug, and the steps ask for them once,
    // on the first picked part that has them. The paragraph about where they
    // are kept is the part's `inputsHelp`, which a step shows once, under the
    // fields, so a step that carries both parts does not say it twice.
    let part =
        |id: &str, title: &str, summary: &str, on: bool, ready: &str, need: &str, help: &str| {
            let mut part = with_secret(
                with_need(
                    walk_part(id, title, summary, on && there, ready, help),
                    need,
                ),
                key,
                "API token",
                "sntrys_\u{2026}",
                "token",
            );
            part["inputsHelp"] = json!(shared);
            part["inputs"] = json!([walk_input(
                "orgSlug",
                "Organization slug",
                &s.sentry_org_slug,
                false,
                false
            )]);
            part
        };
    let tile = |source: &str| tile_offer(source, tile_sources);
    let mut usage = part(
        "usage",
        SENTRY_USAGE_PART_TITLE,
        "Accepted error events",
        s.sentry_usage_enabled,
        "Accepted error events",
        "A personal token (User settings \u{2192} Auth Tokens) or an internal-integration token with the read-only org:read scope; organization auth tokens don\u{2019}t include it.",
        "Powers the Sentry row on the Usage tile (accepted error events over the last 30 days). Organization auth tokens carry a fixed CI-oriented scope set that doesn\u{2019}t include org:read.",
    );
    usage["inputs"] = json!([
        walk_input(
            "orgSlug",
            "Organization slug",
            &s.sentry_org_slug,
            false,
            false
        ),
        walk_input(
            "quota",
            "Monthly error quota (events)",
            &quota_text(s.sentry_monthly_event_quota),
            true,
            true
        ),
    ]);
    usage["advancedHelp"] = json!("Leave the quota empty to hide the quota bar.");
    usage["tile"] = tile("usage");
    let mut crons = part(
        "crons",
        SENTRY_CRONS_PART_TITLE,
        "Cron monitors that are not ok",
        s.sentry_crons_enabled,
        "Cron monitors that are not ok",
        "Reads with the same read-only org:read token and organization slug as Usage.",
        "Powers the Sentry Crons tile: every cron monitor environment that is not ok.",
    );
    // Each part has its own tile, so the Ready step offers one for each part
    // picked that has none.
    crons["tile"] = tile("sentryCrons");
    json!({
        "kind": "sentry", "title": SENTRY_TITLE,
        "feeds": "Usage and scheduled jobs",
        // `added` is sent, not derived from the parts: a token or slug with both
        // parts off is still a source that exists, and has something to remove.
        "walk": {"parts": [usage, crons], "tile": tile("usage"), "added": there},
    })
}

/// Whether any part of the Azure export location is saved.
fn azure_export_there(s: &Settings) -> bool {
    !s.azure_storage_account.is_empty() || !s.azure_cost_container.is_empty()
}

/// Whether a monthly budget is saved: zero is the shipped default, no budget.
fn azure_budget_there(s: &Settings) -> bool {
    s.azure_monthly_budget_usd > 0.0
}

/// Azure Cost: two parts and no key, because each read is signed by the `az`
/// CLI session and nothing is stored. A part is on when its values are saved,
/// which is all there is to say about whether it exists. Every input is
/// required of a ticked part (`store::source_save`): the steps carry the table's
/// sentence, so Next and Finish refuse a blank one in the same words.
fn azure_entry(s: &Settings, tile_sources: &[String]) -> Value {
    let mut export = with_need(
        walk_part(
            "export",
            AZURE_EXPORT_PART_TITLE,
            "Daily cost export in a storage account",
            azure_export_there(s),
            "Cost export",
            "The panel signs its own read-only request using the Azure CLI. Nothing is stored: the signature is minted per refresh and lives only as long as one read. Name the storage account and the container the daily cost export is written to.",
        ),
        "The Azure CLI (`az`) must be installed and signed in with `az login`.",
    );
    export["inputs"] = json!([
        walk_input(
            "account",
            "Storage account",
            &s.azure_storage_account,
            false,
            false
        ),
        walk_input(
            "container",
            "Container (e.g. cost-exports)",
            &s.azure_cost_container,
            false,
            false
        ),
    ]);
    let mut budget = walk_part(
        "budget",
        AZURE_BUDGET_PART_TITLE,
        "Projected month against a budget",
        azure_budget_there(s),
        "Projected vs budget",
        "Powers the projected-vs-budget bar on the Azure Cost panel. Untick this to hide the bar.",
    );
    budget["inputs"] = json!([walk_input(
        "budgetUsd",
        "Monthly budget (USD)",
        &rate_text(s.azure_monthly_budget_usd),
        true,
        false
    )]);
    json!({
        "kind": "azure", "title": AZURE_TITLE,
        "feeds": "Cost exports and monthly budget",
        "walk": {"parts": [export, budget], "tile": tile_offer("azureCost", tile_sources)},
    })
}

fn vercel_entry(s: &Settings, stored: &StoredSecrets, tile_sources: &[String]) -> Value {
    let key = stored.vercel;
    let mut part = with_secret(
        with_need(
            walk_part(
                "vercel",
                VERCEL_TITLE,
                "Billing usage",
                key != StoredKey::Absent || !s.vercel_team_id.is_empty(),
                "Billing usage",
                "Powers the Vercel rows on the Usage tile (month-to-date spend, and what falls beyond the plan). The token is kept in your OS credential store; the team ID is not a secret and is stored as a normal preference.",
            ),
            "Create a token under Account settings \u{2192} Tokens with read access to the team whose billing you want.",
        ),
        key,
        "API token",
        "",
        "token",
    );
    part["inputs"] = json!([walk_input(
        "teamId",
        "Team ID",
        &s.vercel_team_id,
        false,
        false
    )]);
    part["inputsHelp"] = json!("Leave the team ID blank for a personal account.");
    json!({
        "kind": "vercel", "title": VERCEL_TITLE,
        "feeds": "Billing usage",
        "walk": {"parts": [part], "tile": tile_offer("usage", tile_sources)},
    })
}

/// OpenClaw's steps: one part, the gateway. The requirement an operator needs
/// (the gateway's `controlUi.allowedOrigins`, and that most gateways pair by
/// device) is the part's own help, painted above the URL field, because the
/// bearer token is optional and an operator who correctly skips it must still
/// read it. The token's help says only what the token is. The live status and
/// Device Pairing group are not a step: they are session state, in
/// [`openclaw_tab`], and the page paints them below the steps.
fn openclaw_entry(s: &Settings, stored: &StoredSecrets, tile_sources: &[String]) -> Value {
    let mut part = with_secret(
        with_need(walk_part(
            "gateway",
            OPENCLAW_PART_TITLE,
            "Gateway activity and device pairing",
            // Mirrors the Sources row: a saved URL or a stored token is a
            // source that exists.
            !s.openclaw_gateway_url.is_empty() || stored.openclaw != StoredKey::Absent,
            "Gateway activity",
            "Solador monitors an OpenClaw agent farm over a WebSocket. The gateway\u{2019}s controlUi.allowedOrigins must permit this host, or it refuses Solador. Most gateways authenticate by device pairing, which is shown below once Solador connects; approve this device on the gateway host.",
        ),
            "The gateway\u{2019}s ws:// or wss:// address, from a gateway whose controlUi.allowedOrigins permits this host.",
        ),
        stored.openclaw,
        "Bearer token (optional)",
        "",
        "token",
    );
    part["secret"]["help"] = json!(
        "Only needed if the gateway requires a bearer token. A blank field keeps the saved token; to drop it, tick Forget the saved token. It is kept in your OS credential store."
    );
    // Both are offered only while a token is stored (`secret.stored`). What the
    // steps send is the intent, never the token (#911).
    part["secret"]["forget"] = json!({
        "label": "Forget the saved token",
        "help": "Finish deletes the saved bearer token. The gateway address and this device\u{2019}s pairing stay.",
    });
    part["secret"]["reuse"] = json!({
        "warning": store::source_save::OPENCLAW_REUSE_WARNING,
        "label": store::source_save::OPENCLAW_REUSE_LABEL,
        "input": "gatewayUrl",
    });
    part["inputs"] = json!([with_placeholder(
        walk_input(
            "gatewayUrl",
            "Gateway URL",
            &s.openclaw_gateway_url,
            false,
            false
        ),
        "ws://host:7878  or  wss://host",
    )]);
    json!({
        "kind": "openclaw", "title": store::source_save::OPENCLAW_TITLE,
        "feeds": "Gateway activity and device pairing",
        "walk": {"parts": [part], "tile": tile_offer("openclawAgents", tile_sources)},
    })
}

/// Actions billing: one part, a dedicated token and the organization it reads.
///
/// The token is **not** the GitHub account's, and the help says so in the words
/// a person creating it needs: which resource owner, which one permission, and
/// that an org admin must create it, because the endpoints require one. The
/// organization is required of a ticked part (`store::source_save`): the steps
/// carry the table's sentence, so Next and Finish refuse a blank one in the
/// same words.
fn actions_billing_entry(s: &Settings, stored: &StoredSecrets, tile_sources: &[String]) -> Value {
    let key = stored.actions_billing;
    let mut part = with_secret(
        with_need(
            walk_part(
                "billing",
                ACTIONS_BILLING_TITLE,
                "Hosted minutes, net spend and the Actions budget",
                key != StoredKey::Absent || !s.actions_billing_org.is_empty(),
                "Actions billing",
                "Powers the Actions billing tile: this month\u{2019}s hosted Actions minutes and net spend by repo and by SKU, and a bar for the organization\u{2019}s Actions budget. No permission named for billing or for Copilot reads these reports; Administration: Read is the one that does, and the Copilot source\u{2019}s Organization part reuses this token and organization. An organization admin must create the token, because GitHub\u{2019}s billing endpoints require one, and the organization needs GitHub\u{2019}s enhanced billing platform. The token is kept in your OS credential store; the organization\u{2019}s login is not a secret and is stored as a normal preference.",
            ),
            "A fine-grained personal access token separate from your GitHub account\u{2019}s, with the organization as resource owner and Organization permissions \u{2192} Administration: Read, nothing else.",
        ),
        key,
        "Billing token",
        "github_pat_\u{2026}",
        "token",
    );
    part["inputs"] = json!([walk_input(
        "org",
        "Organization (login)",
        &s.actions_billing_org,
        false,
        false
    )]);
    json!({
        "kind": "actionsBilling", "title": ACTIONS_BILLING_TITLE,
        "feeds": "Actions minutes, spend and budget",
        "walk": {"parts": [part], "tile": tile_offer("actionsBilling", tile_sources)},
    })
}

/// The plan opt-in's step. `need` is what the operator consents to, said before
/// anything else: it is another program\u{2019}s credential. `help` is the rest of
/// the toggle\u{2019}s text (which file, which keychain item), shown behind a
/// details; the Settings toggle keeps its own whole help.
fn subscription_part(plan: &Value, on: bool, summary: &str, need: &str, help: &str) -> Value {
    let mut part = with_need(
        walk_part(
            "subscription",
            SUBSCRIPTION_PART_TITLE,
            summary,
            on,
            SUBSCRIPTION_PART_TITLE,
            help,
        ),
        need,
    );
    part["status"] = plan["status"].clone();
    part
}

fn anthropic_entry(s: &Settings, stored: &StoredSecrets, tile_sources: &[String]) -> Value {
    json!({
        "kind": "anthropic", "title": ANTHROPIC_TITLE,
        "feeds": "Plan limits, API spend and local usage",
        "walk": {
            "parts": [
                api_part(
                    stored.anthropic_admin,
                    "An Admin API key, which starts with sk-ant-admin and which only a Console organization can create; an ordinary API key is refused.",
                    "Month-to-date spend for your organization, read from Anthropic\u{2019}s Admin API. Figures lag by hours. The key is kept in your OS credential store.",
                    "sk-ant-admin01-…",
                ),
                subscription_part(
                    &plan_usage_section(s)["claude"],
                    s.claude_plan_usage_enabled,
                    "Your plan\u{2019}s limits",
                    "Reads Claude Code\u{2019}s saved sign-in on each poll, sends one read-only request for your plan\u{2019}s limits to Anthropic, and never stores, refreshes or changes it.",
                    "Off by default. The sign-in is read from the keychain item \u{201c}Claude Code-credentials\u{201d} on a Mac, otherwise (or if the keychain has none) from ~/.claude/.credentials.json, and the token is dropped after the request. The plan\u{2019}s name comes from Claude Code\u{2019}s ~/.claude.json, keeping that one field and nothing else from the file. On a Mac, macOS may ask once whether to allow the read; if it is refused, the AI Usage panel says so and nothing is asked again until you turn this off and on, or restart Solador. The endpoint is undocumented and may change.",
                ),
                walk_part(
                    "local",
                    LOCAL_PART_TITLE,
                    "Tokens from Claude Code\u{2019}s logs",
                    s.claude_local_logs_enabled,
                    "Local usage",
                    "This machine\u{2019}s Claude Code usage, read from its local session logs. No account token is required.",
                ),
            ],
            "tile": tile_offer("aiUsage", tile_sources),
        },
    })
}

fn openai_entry(s: &Settings, stored: &StoredSecrets, tile_sources: &[String]) -> Value {
    json!({
        "kind": "openai", "title": OPENAI_TITLE,
        "feeds": "Plan limits and API spend",
        "walk": {
            "parts": [
                api_part(
                    stored.openai_admin,
                    "An Admin API key from your organization\u{2019}s settings; an ordinary API key is refused.",
                    "Month-to-date spend for your organization, read from OpenAI\u{2019}s costs API. The key is kept in your OS credential store.",
                    "sk-admin-…",
                ),
                subscription_part(
                    &plan_usage_section(s)["codex"],
                    s.codex_plan_usage_enabled,
                    "Your Codex plan\u{2019}s limits",
                    "Reads Codex\u{2019}s saved ChatGPT sign-in on each poll, sends one read-only request for your plan\u{2019}s limits to ChatGPT, and never stores, refreshes or changes it.",
                    "Off by default. The sign-in is read from $CODEX_HOME/auth.json, else ~/.codex/auth.json, and the token is dropped after the request. Solador never starts Codex. A Codex set to keep its sign-in in the OS keyring has no file, and reads as not signed in. The endpoint is undocumented and may change.",
                ),
            ],
            "tile": tile_offer("aiUsage", tile_sources),
        },
    })
}

fn antigravity_entry(s: &Settings, tile_sources: &[String]) -> Value {
    json!({
        "kind": "antigravity", "title": ANTIGRAVITY_TITLE,
        "feeds": "Plan limits",
        "walk": {
            "parts": [
                subscription_part(
                    &plan_usage_section(s)["antigravity"],
                    s.antigravity_plan_usage_enabled,
                    "Your Antigravity plan\u{2019}s limits",
                    "Runs the Antigravity CLI (`agy usage --json`) on each poll using its own sign-in; Solador never reads, stores or changes any credential.",
                    "Off by default. Requires the Antigravity CLI (`agy`) to be installed and signed in. Solador runs `agy usage --json` on the plan-limits cadence (default 15 minutes) and displays each model group\u{2019}s 5-hour and weekly quota meters. Nothing is stored in the credential store.",
                ),
            ],
            "tile": tile_offer("aiUsage", tile_sources),
        },
    })
}

/// What the Copilot source's status in Settings → Sources says while its organization part is
/// on and Actions billing, whose token and organization that part reads, is not set up. The organization part's
/// own summary opens with the same text.
const COPILOT_NEEDS_BILLING_LABEL: &str = "Needs Actions billing";

/// The button the organization part shows, beside its summary, while Actions
/// billing is not set up: it opens Actions billing's steps. The summary already
/// says why, so this is the action only.
const COPILOT_SET_UP_BILLING_LABEL: &str = "Set up Actions billing";

/// The organization part's help. It is the whole pool of an organization the
/// operator **administers**, not their own usage, and it says which permission
/// reads it: it is Administration, and no permission named for billing or for
/// Copilot does this.
const COPILOT_ORG_HELP: &str = "Month-to-date additional usage for the whole pool of an organization you administer, not your own usage, shown on the Copilot card as an Additional usage line with the organization\u{2019}s login beneath it. It counts every GitHub product billed in AI credits, Copilot among them, and lists them by product. Set Actions billing up first: no permission named for billing or for Copilot does this. Nothing new is stored, and removing this part leaves that token alone.";

/// The organization part's requirement: whose token it reads, the one
/// permission, and that the operator must administer the organization.
const COPILOT_ORG_NEED: &str = "Reads with the Actions billing source\u{2019}s token and organization, whose Organization permissions \u{2192} Administration: Read is the one permission, and you must administer that organization.";

/// The personal part's summary, which no longer says only "your own plan": an
/// employer's seat is read here too.
const COPILOT_PERSONAL_SUMMARY: &str = "Your plan or employer seat";

/// The personal part's help: the seat alone, which token, and why the plan and
/// seat figure degrades to an em dash rather than to a wrong number. It names
/// no permission for the seat: a token with none for Copilot or billing has
/// been read, and that is all that is known.
const COPILOT_PERSONAL_HELP: &str = "Your own Copilot plan, or a seat an employer assigns you: its limit and what you\u{2019}ve used of it this period, as a budget meter on the Copilot card. The token is kept in your OS credential store; the username is not a secret and is stored as a normal preference. The plan and seat figure comes from an endpoint GitHub doesn\u{2019}t document, so if GitHub changes it the budget shows \u{2014} rather than a wrong figure.";

/// The personal part's requirement: the token and the username, and that the
/// seat names no permission.
const COPILOT_PERSONAL_NEED: &str = "A fine-grained personal access token and your GitHub username; the seat needs no permission named for Copilot or for billing.";

/// The Billed to you part's help: what is billed to the token owner, the one
/// permission that reads it, and why an employer's seat has nothing here. A
/// token whose resource owner is an organization offers no account
/// permissions, so it can feed the seat but never this.
const COPILOT_BILLED_HELP: &str = "Month-to-date additional usage GitHub billed to your own account, shown on the Copilot card as an Additional usage line billed to your username. It counts every GitHub product billed in AI credits, Copilot among them, and lists them by product. It reads with the same token and username as Personal, asked once. A seat an employer assigns you is billed to the employer, not to you, so leave this off unless something is billed to your own account.";

/// The Billed to you part's requirement: the one permission, and whose token
/// can hold it. It stays visible on Personal\u{2019}s step, where the token is asked.
const COPILOT_BILLED_NEED: &str = "A token your own account owns, with User permissions \u{2192} Plan: Read; a token whose resource owner is an organization can\u{2019}t be given that permission.";

/// Whether the Copilot source exists: its organization part is on, or a
/// personal token is stored (or may be). Sent rather than derived from the
/// parts, as Sentry's is: a token with both personal parts off is still a
/// source, and has something to remove.
fn copilot_added(s: &Settings, stored: &StoredSecrets) -> bool {
    s.copilot_org_enabled || stored.copilot_personal != StoredKey::Absent
}

/// GitHub Copilot's steps: the organization half, which owns no credential and
/// reads the Actions billing token and organization, then the two personal
/// parts, the seat and what is billed to you, which share the source's only key
/// and its username, as Sentry's two parts share theirs. The organization half is refused at
/// Finish while Actions billing is not set up (`store::source_save::Requires`),
/// and its summary says so up front.
fn copilot_entry(s: &Settings, stored: &StoredSecrets, tile_sources: &[String]) -> Value {
    let billing_ready =
        stored.actions_billing != StoredKey::Absent && !s.actions_billing_org.is_empty();
    let org_summary = if billing_ready {
        format!("Additional usage for {}", s.actions_billing_org)
    } else {
        "Needs Actions billing \u{2014} set it up first".to_owned()
    };
    let mut org = with_need(
        walk_part(
            "org",
            COPILOT_ORG_PART_TITLE,
            &org_summary,
            s.copilot_org_enabled,
            "Organization usage",
            COPILOT_ORG_HELP,
        ),
        COPILOT_ORG_NEED,
    );
    // `Unread` is unknown, not missing, so it is not blocked: `Requires` still
    // refuses at Finish if the token is truly absent.
    if !billing_ready {
        org["blockedBy"] = json!({"kind": "actionsBilling", "label": COPILOT_SET_UP_BILLING_LABEL});
    }
    // Both personal parts carry the token and the username: the steps ask them
    // once, on whichever part is picked first.
    let keyed = stored.copilot_personal != StoredKey::Absent;
    let personal_part =
        |id: &str, title: &str, summary: &str, on: bool, ready: &str, need: &str, help: &str| {
            let mut part = with_secret(
                with_need(
                    walk_part(id, title, summary, keyed && on, ready, help),
                    need,
                ),
                stored.copilot_personal,
                "Fine-grained PAT",
                "github_pat_\u{2026}",
                "token",
            );
            part["inputs"] = json!([walk_input(
                "username",
                "GitHub username",
                &s.copilot_username,
                false,
                false
            )]);
            part
        };
    let personal = personal_part(
        "personal",
        COPILOT_PERSONAL_PART_TITLE,
        COPILOT_PERSONAL_SUMMARY,
        s.copilot_seat_enabled,
        "Plan or seat limit",
        COPILOT_PERSONAL_NEED,
        COPILOT_PERSONAL_HELP,
    );
    let billed_summary = if s.copilot_username.is_empty() {
        "Additional usage billed to your account".to_owned()
    } else {
        format!("Additional usage billed to {}", s.copilot_username)
    };
    let billed = personal_part(
        "billed",
        COPILOT_BILLED_PART_TITLE,
        &billed_summary,
        s.copilot_personal_billing_enabled,
        "Usage billed to you",
        COPILOT_BILLED_NEED,
        COPILOT_BILLED_HELP,
    );
    json!({
        "kind": "copilot", "title": COPILOT_TITLE,
        "feeds": "A Copilot card: your plan or seat\u{2019}s limit, and additional usage for an organization you administer or for you",
        "walk": {
            "parts": [org, personal, billed],
            "tile": tile_offer("aiUsage", tile_sources),
            "added": copilot_added(s, stored),
        },
    })
}

/// The label of the toggle that pauses a source and keeps its row. One const,
/// so the sentences that point at it cannot drift from it.
const MONITOR_LABEL: &str = "Monitor this source";

/// What Remove source does to This machine that the Monitor toggle does not,
/// and what it leaves. The tile's words are `removeTiles` and `removeKeeps`
/// (#834), so this says nothing about the tile.
fn local_remove_help() -> String {
    format!(
        "This takes the row out of Sources and stops sampling this computer. To stop sampling and keep the row, untick {MONITOR_LABEL} instead. Kept either way: its hidden volumes, container group rules that match it, and its alert override.",
    )
}

/// The This machine part's help: what it samples, and where the two settings
/// that are not on the steps live. The Volumes label and the tile's name are
/// the dashboard's own words, so the two cannot drift.
fn local_help() -> String {
    format!(
        "Samples this computer every second and lists its local containers. Container group rules live in the Containers tile\u{2019}s Configure. Hidden volumes live in the {} tile\u{2019}s Configure, under {}.",
        group_heading("hosts"),
        crate::dashboard::HIDDEN_VOLUMES_LABEL,
    )
}

fn local_entry(s: &Settings, tile_sources: &[String]) -> Value {
    json!({
        "kind": "local", "title": LOCAL_TITLE,
        "feeds": "This computer\u{2019}s metrics and containers",
        "walk": {
            "parts": [walk_part(
                "local",
                LOCAL_TITLE,
                "Metrics and containers",
                s.local_monitoring_enabled,
                "Metrics and containers",
                &local_help(),
            )],
            "tile": tile_offer("hosts", tile_sources),
            // Paused is still added: the steps keep Remove source for it.
            "added": s.local_source_added(),
            "removeHelp": local_remove_help(),
        },
    })
}

fn services_entry(s: &Settings, tile_sources: &[String]) -> Value {
    json!({
        "kind": "services", "title": SERVICES_TITLE,
        "feeds": "Status pages of the sources you add",
        "walk": {
            "parts": [walk_part(
                "services",
                SERVICES_TITLE,
                "Status of your sources",
                s.service_health_enabled,
                "Status of your sources",
                "Watches the public status pages of the sources you add: GitHub, Anthropic, Vercel, Neon and Azure. Add a Status page source to watch another service.",
            )],
            "tile": tile_offer("services", tile_sources),
        },
    })
}

/// The two plan opt-ins: what each reads, whether it is on, and what is never
/// done with the sign-in. The help is specific about the source because it is
/// someone else's credential: the operator should know exactly which file or
/// keychain item is read, and that it is only ever read.
fn plan_usage_section(settings: &Settings) -> Value {
    let cadence = interval_label(settings.panel_interval_secs(PanelInterval::PlanUsage));
    let entry = |enabled: bool, label: &str, holder: &str, help: &str| {
        json!({
            "label": label,
            "value": enabled,
            "status": if enabled {
                format!("On. Reads {holder}'s sign-in every {cadence}.")
            } else {
                "Off. Nothing is read.".to_owned()
            },
            "help": help,
        })
    };
    json!({
        "heading": "Plan limits",
        "claude": entry(
            settings.claude_plan_usage_enabled,
            "Read Claude Code's sign-in",
            "Claude Code",
            "Off by default. When on, Solador reads Claude Code's saved sign-in on each poll (on a Mac, the keychain item \u{201c}Claude Code-credentials\u{201d}; otherwise, or if the keychain has none, ~/.claude/.credentials.json), sends one read-only request for the plan's limits to Anthropic, and drops the token. It also reads the plan's name from Claude Code's ~/.claude.json, keeping that one field and nothing else from the file. It never stores, refreshes or changes the sign-in. On a Mac, macOS may ask once whether to allow the read; if it is refused, the AI Usage panel says so and nothing is asked again until you turn this off and on, or restart Solador. The endpoint is undocumented and may change.",
        ),
        "codex": entry(
            settings.codex_plan_usage_enabled,
            "Read Codex's sign-in",
            "Codex",
            "Off by default. When on, Solador reads Codex's saved ChatGPT sign-in on each poll ($CODEX_HOME/auth.json, else ~/.codex/auth.json), sends one read-only request for the plan's limits to ChatGPT, and drops the token. It never stores, refreshes or changes the sign-in, and never starts Codex. A Codex set to keep its sign-in in the OS keyring has no file, and reads as not signed in. The endpoint is undocumented and may change.",
        ),
        "antigravity": json!({
            "label": "Run Antigravity CLI for plan limits",
            "value": settings.antigravity_plan_usage_enabled,
            "status": if settings.antigravity_plan_usage_enabled {
                format!("On. Runs Antigravity CLI every {cadence}.")
            } else {
                "Off. Nothing is run.".to_owned()
            },
            "help": "Off by default. When on, Solador runs `agy usage --json` on each poll and shows each model group\u{2019}s 5-hour and weekly quota limits. The Antigravity CLI manages its own sign-in; Solador never reads, stores or refreshes any credential.",
        }),
    })
}

/// What the account picker calls the state a repo is in before anyone has
/// answered. Named rather than inlined because it is an *option* the operator
/// can pick deliberately, not the absence of one.
const UNATTRIBUTED_LABEL: &str = "Unattributed";

// MARK: - vendor accounts

/// The vendor an account authenticates against, as the payload spells it.
///
/// Deliberately the same spelling [`VendorKind`] serialises to, and asserted
/// against it in the tests: a second vocabulary here is how a picker starts
/// offering a value the store then refuses to load.
#[must_use]
pub const fn vendor_id(kind: VendorKind) -> &'static str {
    match kind {
        VendorKind::GitHub => "github",
    }
}

/// What the picker calls it.
#[must_use]
pub const fn vendor_label(kind: VendorKind) -> &'static str {
    match kind {
        VendorKind::GitHub => "GitHub",
    }
}

/// The repos that removing this account would leave unattributed, by slug.
///
/// Takes the repo section rather than the whole `Store`, for the reason [`view`]
/// does: nothing on this surface needs a store file or a keychain to answer a
/// question that is pure. `Store::repos()` is what the caller passes.
///
/// `store::Store::remove_account` deliberately does **not** rewrite these rows,
/// and nothing downstream does either: a repo whose account is gone renders
/// *unattributed* rather than being silently re-homed onto whichever account
/// survives — the invented owner [`TrackedRepo::account_id`] exists to prevent.
/// So this list is the whole of what a removal costs, which is why it is
/// reported **before** it happens: the account's Remove source step carries it
/// (`walk.removeHelp`) and the receipt repeats it ([`account_removed_status`]).
#[must_use]
pub fn account_removal_impact(repos: &[TrackedRepo], id: Uuid) -> Vec<String> {
    repos
        .iter()
        .filter(|repo| repo.account_id == Some(id))
        .map(|repo| repo.slug.clone())
        .collect()
}

/// The repo half of the removal consequence, or `None` when no repo names
/// this account.
fn orphaned_repos_clause(orphaned: &[String]) -> Option<String> {
    let slugs = orphaned.join(", ");
    match orphaned.len() {
        0 => None,
        1 => Some(format!("1 tracked repo becomes unattributed: {slugs}.")),
        n => Some(format!("{n} tracked repos become unattributed: {slugs}.")),
    }
}

/// The org half: runner watching stops with the account's token, because an
/// org selection has no independent existence to leave behind — unlike a repo,
/// there is nothing to render "unattributed".
fn stopped_orgs_clause(orgs: &[String]) -> Option<String> {
    if orgs.is_empty() {
        return None;
    }
    Some(format!("Runner watching stops for: {}.", orgs.join(", ")))
}

/// What a removal step says is lost, or `None` when nothing depends on this
/// account. The question itself, `Remove {name}?`, is the step's heading
/// (`walkLabels.removeTitle`, with the account's name from `removeName`), so
/// this is only its consequence.
///
/// `None` is not an empty warning: an account no repo names and no org rides
/// is removed the way a host is, in one click. A confirmation step over no
/// consequence is what teaches an operator to click through the one that has
/// a consequence.
fn account_removal_prompt(orphaned: &[String], orgs: &[String]) -> Option<String> {
    let clauses: Vec<String> = [orphaned_repos_clause(orphaned), stopped_orgs_clause(orgs)]
        .into_iter()
        .flatten()
        .collect();
    if clauses.is_empty() {
        return None;
    }
    Some(clauses.join(" "))
}

/// The receipt a completed removal leaves in the status line.
///
/// Names the same slugs and orgs the prompt did. The row said it beforehand;
/// this is what the operator is left holding after, so the two are worded from
/// one place and cannot disagree about what just lost its account.
#[must_use]
pub fn account_removed_status(label: &str, orphaned: &[String], orgs: &[String]) -> String {
    let slugs = orphaned.join(", ");
    let repos_clause = match orphaned.len() {
        0 => None,
        1 => Some(format!("1 tracked repo is now unattributed: {slugs}.")),
        n => Some(format!("{n} tracked repos are now unattributed: {slugs}.")),
    };
    let orgs_clause = if orgs.is_empty() {
        None
    } else {
        Some(format!("Runner watching stopped for: {}.", orgs.join(", ")))
    };
    let clauses: Vec<String> = [repos_clause, orgs_clause].into_iter().flatten().collect();
    if clauses.is_empty() {
        return format!("Removed {label}.");
    }
    format!("Removed {label}. {}", clauses.join(" "))
}

/// One org for the given account's selection, trimmed, or the status line
/// saying what is wrong.
///
/// **An org already watched by another GitHub account is refused at this
/// gate**, visibly, rather than resolved at poll time by store order: the
/// runners panel keys its rows and clocks by org, so two accounts polling one
/// org would be two writers to one entry, and first-owner-wins is a tie-break
/// the operator never chose. Re-selecting on the owning account itself is not
/// a conflict — the toggle command needs the round trip to be idempotent.
///
/// # Errors
/// The status line to show, already worded as one.
pub fn validated_org(
    org: &str,
    account_id: Uuid,
    accounts: &[VendorAccount],
) -> Result<String, String> {
    let org = org.trim();
    if org.is_empty() {
        return Err("Skipped — an organization name is required.".to_owned());
    }
    if let Some(owner) = store::accounts::org_watched_elsewhere(accounts, account_id, org) {
        return Err(format!(
            "Skipped — {org} is already watched by {}.",
            owner.label
        ));
    }
    Ok(org.to_owned())
}

/// One repo as an account card (or the unattributed section) renders it.
fn repo_row(repo: &TrackedRepo) -> Value {
    json!({
        "slug": repo.slug,
        "enabled": repo.enabled,
        "workflows": workflows_text(repo),
    })
}

/// An account's watched repos grouped by owner, the way the Repos tile groups
/// them: owners compared case-insensitively and labelled with the first
/// spelling, in owner order, each owner's repos in name order.
fn repo_groups(mine: &[&TrackedRepo]) -> Vec<Value> {
    let mut groups: std::collections::BTreeMap<String, (String, Vec<&TrackedRepo>)> =
        std::collections::BTreeMap::new();
    for repo in mine {
        let owner = viewmodel::repo_owners::owner_of(&repo.slug);
        groups
            .entry(owner.to_lowercase())
            .or_insert_with(|| (owner.to_owned(), Vec::new()))
            .1
            .push(repo);
    }
    groups
        .into_values()
        .map(|(owner, mut repos)| {
            repos.sort_by_cached_key(|repo| repo.slug.to_lowercase());
            json!({
                "label": format!("{owner} · {}", repos.len()),
                "owner": owner,
                "repos": repos.into_iter().map(repo_row).collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// What the bulk re-home answers when no repo is listed as needing an account.
pub(crate) const NOTHING_TO_REHOME_MESSAGE: &str = "Skipped — no repo needs an account.";

/// A repo no existing account claims: no account, or one that was removed.
/// The one rule behind the "Repositories needing an account" list and the bulk
/// re-home, so the button can never move a repo the page did not list.
fn needs_account(repo: &TrackedRepo, accounts: &[VendorAccount]) -> bool {
    !repo
        .account_id
        .is_some_and(|id| accounts.iter().any(|account| account.id == id))
}

/// Which repos "Fetch all with…" moves onto `account_id`: **every** repo
/// [`accounts_tab`] lists as unattributed, decided here from the store's own
/// repos rather than from the page's list, so a stale window cannot move a repo
/// it never showed. Returns their slugs; the caller sets them under one store
/// lock and saves once.
///
/// An id no account carries is refused with the unknown-account sentence, as
/// the per-repo picker's command does, and so is an empty set: nothing is
/// moved and the operator is told so rather than shown a bare `Saved.`.
pub(crate) fn rehome_unattributed(
    repos: &[TrackedRepo],
    accounts: &[VendorAccount],
    account_id: Uuid,
) -> Result<Vec<String>, String> {
    if !accounts.iter().any(|account| account.id == account_id) {
        return Err(store::accounts::UNKNOWN_ACCOUNT.to_owned());
    }
    let slugs: Vec<String> = repos
        .iter()
        .filter(|repo| needs_account(repo, accounts))
        .map(|repo| repo.slug.clone())
        .collect();
    if slugs.is_empty() {
        return Err(NOTHING_TO_REHOME_MESSAGE.to_owned());
    }
    Ok(slugs)
}

/// The status after a bulk re-home: how many repos moved, and to whom.
pub(crate) fn rehomed_status(count: usize, account_label: &str) -> String {
    match count {
        1 => format!("Moved 1 repo to {account_label}."),
        n => format!("Moved {n} repos to {account_label}."),
    }
}

/// The Accounts tab — the whole GitHub surface now: one card per *account*
/// with the repos it fetches and the orgs it watches, the unattributed repos
/// no card can claim, and the add form. The Portfolio tab retired into this
/// one, so every repo row is read under the token that fetches it.
///
/// Every card carries the repos attributed to it, so the consequence of
/// removing an account is on screen before the button is ever pressed — see
/// [`account_removal_impact`].
fn accounts_tab(
    accounts: &[VendorAccount],
    repos: &[TrackedRepo],
    stored: &StoredSecrets,
) -> Value {
    // Empty when there are no accounts: a picker whose only option is
    // "Unattributed" is a control that cannot be right, and in a v1-shaped
    // store every repo is already the single GitHub credential's.
    let options: Vec<Value> =
        if accounts.is_empty() {
            Vec::new()
        } else {
            std::iter::once(json!({ "value": "", "label": UNATTRIBUTED_LABEL }))
                .chain(accounts.iter().map(
                    |account| json!({ "value": account.id.to_string(), "label": account.label }),
                ))
                .collect()
        };
    // The bulk re-home's picker: no "Unattributed" entry (moving them to no
    // account is a no-op) and the placeholder first, so nothing is preselected.
    let fetch_all_options: Vec<Value> =
        if accounts.is_empty() {
            Vec::new()
        } else {
            std::iter::once(json!({ "value": "", "label": "Pick an account" }))
                .chain(accounts.iter().map(
                    |account| json!({ "value": account.id.to_string(), "label": account.label }),
                ))
                .collect()
        };
    // Repos no existing account claims — deliberately including those whose
    // account was removed, distinguished per row: the operator did configure
    // an account once, and a row that silently forgets that reads as a bug in
    // the app rather than a consequence of the removal.
    let unattributed: Vec<Value> = repos
        .iter()
        .filter(|repo| needs_account(repo, accounts))
        .map(|repo| {
            let mut row = repo_row(repo);
            row["accountMissing"] = json!(repo.account_id.is_some());
            row
        })
        .collect();
    let rows: Vec<Value> = accounts
        .iter()
        .map(|account| {
            let orgs = account.orgs.clone().unwrap_or_default();
            json!({
                "id": account.id.to_string(),
                "vendor": vendor_id(account.vendor),
                "vendorLabel": vendor_label(account.vendor),
                "label": account.label,
                "enabled": account.enabled,
                "stored": stored.account_key(account.id) == StoredKey::Stored,
                // A store that would not answer is neither stored nor missing.
                "unread": stored.account_key(account.id) == StoredKey::Unread,
                // Full rows, not just slugs: the card is where a repo is
                // enabled, configured and untracked now that the Portfolio
                // tab is gone.
                "repos": repos
                    .iter()
                    .filter(|repo| repo.account_id == Some(account.id))
                    .map(repo_row)
                    .collect::<Vec<_>>(),
                // The same repos as the screen lists them: under their owners.
                "repoGroups": repo_groups(
                    &repos
                        .iter()
                        .filter(|repo| repo.account_id == Some(account.id))
                        .collect::<Vec<_>>(),
                ),
                // The stored selection, always rendered — editable with no
                // discovery request in flight.
                "orgs": orgs,
            })
        })
        .collect();
    // Two literals merged into one object: a single `json!` this size trips
    // the macro's recursion limit, and the split is invisible on the wire.
    let mut tab = json!({
        "heading": "Vendor Accounts",
        "editLabel": ACCOUNT_EDIT_LABEL,
        "tokenStoredLabel": "Token stored",
        "noTokenLabel": "No token",
        "notReadLabel": NOT_READ_LABEL,
        "deleteLabel": "Delete",
        "cancelLabel": "Cancel",
        "reposHeading": "Watched repos",
        // The search that replaced the picker: type part of a name, tick to
        // watch. `untrackLabel` is the untrack confirm's proceed button.
        "searchLabel": "Add a repo",
        "searchPlaceholder": "Type part of a repo name",
        "untrackLabel": "Stop tracking",
        "watchingLabel": "watching",
        // The watched-repo row's checkbox: ticked, the repo is polled;
        // unticked, it stays listed but is skipped (#862).
        "pollLabel": "Polled",
        "noReposLabel": "No repos attributed yet",
        "configureLabel": "Configure…",
        "workflowsLabel": "Watched workflows (comma-separated, e.g. release.yml)",
        "discoverPendingLabel": "Reading what this token can access…",
        // The call itself refused (no `reason` ever came back): said, rather
        // than leaving the pending line up forever.
        "discoverFailedLabel": "Couldn't read what this token can access. Open this account again to retry.",
        "archivedLabel": "archived",
        "notGrantedLabel": "not in this token's grants",
        "fetchedByLabel": "fetched by",
        "fetchHereLabel": "Fetch with this account",
        "watchedByLabel": "watched by",
        "reposHelp": "Drives the Repos and GitHub Runners panels. Type part of a repo's name to find it among everything this account's token can read, and tick it to watch it; a full owner/name the token can't list, such as a public repo you'd rather not grant, is added by name. Disabled repos stay in the list but are skipped. Watched workflows: leave blank for the default ci.yml view, or list extra workflows (e.g. release.yml) whose failures should redden the panel — matched by display name or filename, case-insensitive. The panel polls 4 requests per repo per pass against GitHub's 5,000/hour per-token budget — about 20 repos at the default 60s cadence, about 100 at 5 minutes.",
    });
    let rest = json!({
        "orgsHeading": "Runner organizations",
        "noOrgsLabel": "No organizations watched",
        "orgAddButtonLabel": "Watch",
        "orgRemoveButtonLabel": "Unwatch",
        "accountLabel": "Fetched by",
        "accountOptions": options,
        "missingAccountLabel": "Account removed — pick one",
        "unattributedHeading": "Unattributed repos",
        "unattributedEmptyLabel": "No repo needs an account.",
        "unattributedHelp": "Tracked, but no account fetches them — their rows sit blank on the Repos panel until one is picked.",
        "unattributed": unattributed,
        "fetchAllLabel": "Fetch all with…",
        "fetchAllOptions": fetch_all_options,
        "rows": rows,
    });
    let (Some(map), Some(more)) = (tab.as_object_mut(), rest.as_object()) else {
        unreachable!("both literals are objects");
    };
    map.extend(more.clone());
    tab
}

fn rule_host_options(hosts: &[Host], current: Option<&str>) -> Vec<Value> {
    let mut names: Vec<String> = hosts.iter().map(|host| host.name.clone()).collect();
    names.sort();
    let mut options = vec![LOCAL_HOST_SCOPE.to_owned()];
    options.extend(names);
    if let Some(current) = current {
        if !options.iter().any(|option| option == current) {
            options.push(current.to_owned());
        }
    }
    // "All hosts" leads, and its value is the empty string — see `RuleField::Host`.
    std::iter::once(json!({ "value": "", "label": "All hosts" }))
        .chain(
            options
                .into_iter()
                .map(|name| json!({ "value": name, "label": name })),
        )
        .collect()
}

/// The Container Group Rules editor.
///
/// Rows are addressed by **index**, not by an id: the persisted rule model has
/// none (order is the contract — matching is first-match-wins), and every
/// mutation is a read-modify-write of the whole list under the store's lock, so
/// the index a row was rendered with addresses the same rule the frontend is
/// looking at. A row whose index no longer exists is a rejected edit, not a
/// misdirected one — see [`apply_rule_edit`].
pub(crate) fn rules_section(rules: &[ContainerGroupRule], hosts: &[Host]) -> Value {
    json!({
        "heading": "Container Group Rules",
        // Saved on the click and outside the dashboard's undo history, because
        // the list is not one tile's: rule 4 of "Where a setting lives".
        "shared": "Shared \u{b7} saved immediately \u{b7} applies everywhere containers appear: every Containers tile and its Full view.",
        "firstMatch": "Order is the contract: the first rule that matches a container decides what happens to it, so a Hide rule above a Collapse rule changes what the panel shows.",
        "addLabel": "Add Rule",
        "deleteLabel": "Delete",
        // The button's own wording after one press: it deletes on the next, and
        // loses the question when focus leaves it (#854).
        "deleteConfirmLabel": "Delete this rule?",
        "actionLabel": RULE_ACTION_LABEL,
        "actions": ContainerRuleAction::ALL
            .into_iter()
            .map(|action| json!({ "value": action.as_str(), "label": rule_action_label(action) }))
            .collect::<Vec<_>>(),
        "patternLabel": "Pattern",
        "patternPrompt": "api-*",
        "labelLabel": "Group label",
        "labelPrompt": "group label",
        "expectedLabel": RULE_EXPECTED_LABEL,
        "expectedPrompt": "expected ×",
        // The separator the original draws as an `arrow.right` SF Symbol between the
        // pattern and what it collapses into. A glyph the frontend picked would
        // be a string this file did not make.
        "arrow": "→",
        "hostLabel": "Host",
        // The words of the two arrows; the UI adds the rule's pattern to each
        // accessible name and nothing else.
        "moveUpLabel": "Move up",
        "moveDownLabel": "Move down",
        "rows": rules
            .iter()
            .enumerate()
            .map(|(index, rule)| json!({
                "index": index,
                // Rust decides which arrow is dead; the UI re-derives nothing.
                "first": index == 0,
                "last": index + 1 == rules.len(),
                "action": rule.action.as_str(),
                "pattern": rule.pattern,
                "label": rule.label,
                // A string, not a number: the field's empty state is "no
                // expectation", and a `0` here is exactly the fabricated
                // number `parse_expected_count` exists to refuse.
                "expected": rule.expected_count.map(|n| n.to_string()).unwrap_or_default(),
                "host": rule.host.clone().unwrap_or_default(),
                // Only a Collapse rule has an aggregate to label or count.
                // Hide renders no row at all, and Expect's row is the entity's
                // own name.
                "collapseOnly": rule.action == ContainerRuleAction::Collapse,
                "hostOptions": rule_host_options(hosts, rule.host.as_deref()),
            }))
            .collect::<Vec<_>>(),
        "help": "Collapse folds matching containers into one \u{201C}label ×N\u{201D} row on the Containers panel; Hide removes their rows entirely (they still count in the header rollup); Expect keeps a standing presence row for matching names — amber while briefly absent (recycling), red once absent past 5 minutes (missing). Expect globs track names actually observed at least once; only an exact name alarms without ever being seen. A Collapse rule's expected count renders ×matched/expected and warns amber when short. A rule only applies on its selected host, and a scoped Collapse rule shows a standing ×0 row there even with no matches. `*` matches any run of characters; everything else is literal and case-sensitive.",
    })
}

/// The two inputs of each host row's agent-release line (#489), bundled so
/// [`hosts_tab`] stays under the argument count the lint allows and the pair
/// travels together: a version means nothing without the release it is compared
/// against.
#[derive(Clone, Copy)]
struct AgentRelease<'a> {
    versions: &'a [(Uuid, String)],
    latest: &'a viewmodel::agent_release::Latest,
}

impl AgentRelease<'_> {
    /// One host's line, as the frontend paints it: the state's stable name (a
    /// data attribute), the sentence and the colour. **All three come from
    /// `viewmodel::agent_release`** — the frontend adds no wording and no
    /// opinion about which state is which colour.
    fn line(&self, host: &Host) -> Value {
        let version = self
            .versions
            .iter()
            .find(|(id, _)| *id == host.id)
            .map(|(_, v)| v.as_str());
        let line = viewmodel::agent_release::line(version, self.latest);
        json!({
            "state": line.state.as_str(),
            "text": line.text,
            "color": color::hex(line.color),
        })
    }
}

fn hosts_tab(
    hosts: &[Host],
    stored: &StoredSecrets,
    certificate_changed: &[Uuid],
    plain_refused: &[Uuid],
    agent: AgentRelease<'_>,
    alerts: &MachineAlerts,
) -> Value {
    json!({
        "heading": "Remote Hosts",
        "empty": "No remote hosts yet. Add one below, then it appears in the cockpit.",
        "testLabel": "Test",
        "testingLabel": "Testing…",
        "removeLabel": REMOVE_LABEL,
        "tokenStoredLabel": "Token stored",
        "noTokenLabel": "No token",
        "rows": hosts
            .iter()
            .map(|host| json!({
                "id": host.id.to_string(),
                "name": host.name,
                "endpoint": format!("{}:{}", host.address, host.port),
                "address": host.address,
                "port": host.port,
                "enabled": host.enabled,
                "removePrompt": host_remove_prompt(host, stored.host_token(host.id), alerts),
                "tokenStored": stored.hosts.contains(&host.id),
                // The pin is a public certificate's hash, so it is shown in
                // full: it is what the operator compares against the host.
                "pinned": host.tls_fingerprint.is_some(),
                "fingerprint": host.tls_fingerprint,
                // Live, and only ever true for a pinned host: this is the one
                // state in which the row offers to replace the pin.
                "certificateChanged": certificate_changed_for(host, certificate_changed),
                // Live, and only ever true for an UNPINNED host (#449): the
                // pinned ones are dialled over TLS, which the guard does not
                // touch. The row explains itself and points at Check.
                "plainRefused": plain_refused_for(host, plain_refused),
                // Live (#489): where this host's agent stands against the
                // newest verified release. Present on every row — "unknown" is
                // a line too, not an absence — so the frontend never decides
                // what a missing key means.
                "agentRelease": agent.line(host),
            }))
            .collect::<Vec<_>>(),
        "add": {
            "heading": "Add Host",
            // The three fields are named once, in `connections` (`hostNameLabel`,
            // `hostAddressLabel`, `hostPortLabel`), which the host's editor
            // paints too (#864). The guidance that used to ride in the label
            // is placeholder text here.
            "namePlaceholder": "e.g. ubu-01",
            "addressPlaceholder": "IP or host name the agent is reachable on",
            "portDefault": DEFAULT_AGENT_PORT.to_string(),
            "tokenLabel": "Agent token",
            "buttonLabel": "Add Host",
            "help": "The agent serves metrics on the address you enter here — Tailscale is optional. The token is stored in your OS credential store, never in the settings file. If the agent serves TLS, check its certificate first and trust it before adding the host. Or, from a terminal, run solador-app host add --ssh <user>@<host>: it reads the certificate fingerprint and the token over ssh and adds the host here.",
        },
        // Pairing (#448): the certificate an agent presents is fetched, shown,
        // and pinned only when the operator presses Trust. Nothing on this
        // block is persisted until the form it sits in is saved, and then only
        // a fingerprint that was trusted.
        "pair": {
            "checkLabel": "Check certificate",
            "checkingLabel": "Checking…",
            "fingerprintLabel": "Certificate fingerprint (SHA-256)",
            "trustLabel": "Trust",
            "trustedLabel": "Trusted. It is saved with this host.",
            "pinnedLabel": "Pinned certificate",
            "repairLabel": "Re-pair",
            "repairHelp": "The agent now presents a different certificate than the one pinned. If you replaced or reset its certificate, check it again and trust the new one; otherwise leave it, because something else may be answering at this address.",
            "unpairedHelp": "This host isn't paired, and its address is neither this machine nor a Tailscale address, so the cockpit is not polling it: it never sends the token over plain HTTP anywhere else. Check its certificate and trust it, then save.",
            "help": "Fetches the certificate this address presents so you can compare its fingerprint with the one solador-agent tls-fingerprint printed on the host. Nothing is trusted until you press Trust.",
        },
    })
}

// MARK: - operator-added status vendors

/// One probe's answer, in the two shapes the Services tab can paint.
///
/// `components` is a **non-empty** list, or `reason` is the finding that
/// stopped it — never both, and never neither. That exclusivity is the whole
/// point: an empty list and a failed read are different facts, and rendering a
/// failure as "this page lists no components" sends someone hunting for a
/// second status page when the real problem was DNS.
///
/// The reason is [`ProbeError::user_message`] and nothing else. Six findings,
/// six sentences, one source — a second copy of them here is how the two start
/// disagreeing about what "not JSON" means.
///
/// `baseUrl` is echoed so the field can be refilled from the answer: normalised
/// when it validated, and exactly what was typed when it did not, because a
/// rejected URL the operator can no longer see is one they cannot correct.
#[must_use]
pub fn probe_answer(base_url: &str, outcome: &Result<Vec<Component>, ProbeError>) -> Value {
    let echoed =
        discover::validate_base_url(base_url).unwrap_or_else(|_| base_url.trim().to_owned());

    // An empty `Ok` is unreachable through `discover::probe` — `parse_components`
    // already refuses one — and it is refused again here rather than trusted,
    // because the shape it would produce (a list with nothing in it and no
    // reason beside it) is the one this flow exists to prevent.
    let found = match outcome {
        Ok(components) if !components.is_empty() => components,
        Ok(_) => return probe_failed(echoed, &ProbeError::NoComponents),
        Err(e) => return probe_failed(echoed, e),
    };

    json!({
        "baseUrl": echoed,
        "components": found
            .iter()
            .map(|c| json!({ "id": c.id, "name": c.name }))
            .collect::<Vec<_>>(),
        "reason": Value::Null,
    })
}

fn probe_failed(base_url: String, error: &ProbeError) -> Value {
    json!({
        "baseUrl": base_url,
        // Null, not `[]`: nothing was read, so there is no list to be empty.
        "components": Value::Null,
        "reason": error.user_message(),
    })
}

/// The add form's four fields as a vendor, or the status line saying what is
/// missing.
///
/// The URL is re-validated here rather than carried over from the probe: the
/// field stays editable after an answer lands, so what was probed and what is
/// about to be stored are not necessarily the same string. It is refused in the
/// probe's own words for the same reason those words are single-sourced.
///
/// Both halves of the component are required. A stored id with no label hides
/// the vendor's next rename; a stored label with no id polls nothing at all.
///
/// # Errors
/// The status line to show, already worded as one.
pub fn validated_vendor(
    label: &str,
    base_url: &str,
    component_id: &str,
    component_label: &str,
) -> Result<StatusVendor, String> {
    let label = label.trim();
    if label.is_empty() {
        return Err("Skipped — a name is required.".to_owned());
    }
    let component_id = component_id.trim();
    let component_label = component_label.trim();
    if component_id.is_empty() || component_label.is_empty() {
        return Err("Skipped — pick a component first.".to_owned());
    }
    let base_url = discover::validate_base_url(base_url)
        .map_err(|e| format!("Skipped — {}.", e.user_message()))?;

    Ok(StatusVendor::new(
        label,
        base_url,
        component_id,
        component_label,
    ))
}

/// Stores the status page the form describes: a new row, or, when `id` names a
/// stored one, that row with its component and name changed.
///
/// A change keeps the row's `id`, its `enabled` flag and its address: the page
/// is the same page, watched through another component, and a paused one stays
/// paused. The replacement is built from the stored row rather than from
/// [`StatusVendor::new`], which would mint a new id and re-enable it. The
/// address is the stored one, so a change never repoints a row; `base_url` is
/// read only for an add.
///
/// An `id` that is not a stored row is refused before anything is written.
///
/// # Errors
/// The status line to show, already worded as one.
pub fn save_status_vendor(
    store: &mut Store,
    id: Option<&str>,
    label: &str,
    base_url: &str,
    component_id: &str,
    component_label: &str,
) -> Result<String, String> {
    const UNKNOWN: &str = "Skipped \u{2014} unknown status page.";
    let Some(id) = id else {
        let vendor = validated_vendor(label, base_url, component_id, component_label)?;
        let name = vendor.label.clone();
        store.upsert_status_vendor(vendor);
        return Ok(format!("Added {name}."));
    };
    let id = Uuid::parse_str(id).map_err(|_| UNKNOWN.to_owned())?;
    let stored = store
        .status_vendors()
        .iter()
        .find(|v| v.id == id)
        .cloned()
        .ok_or_else(|| UNKNOWN.to_owned())?;
    let edited = validated_vendor(label, &stored.base_url, component_id, component_label)?;
    let name = edited.label.clone();
    store.upsert_status_vendor(StatusVendor {
        id: stored.id,
        enabled: stored.enabled,
        ..edited
    });
    Ok(format!("Saved {name}."))
}

/// The Services tab: the status pages this cockpit watches, and the two-step
/// form that adds another.
///
/// Two steps because a vendor is not a URL — it is a URL plus the one component
/// this stack actually depends on, and those ids are opaque (`k8w3r06qmzrp`)
/// and published nowhere a person would look. A form asking for one would not
/// be used, so the host is asked instead.
fn services_tab(vendors: &[StatusVendor]) -> Value {
    json!({
        "heading": "Watched Status Pages",
        // Said out loud rather than left as a bare heading over nothing: an
        // empty list and a list that failed to load look identical otherwise.
        "empty": "No status pages added yet. Add one below by its address.",
        "componentLabel": "Watching",
        "removeLabel": REMOVE_LABEL,
        "change": {
            "label": "Change component\u{2026}",
            "probingLabel": "Looking\u{2026}",
            "componentSelectLabel": "Component to watch",
            "nameLabel": "Name",
            "saveLabel": "Save",
            "cancelLabel": "Cancel",
        },
        "rows": vendors
            .iter()
            .map(|vendor| json!({
                "id": vendor.id,
                "label": vendor.label,
                "baseUrl": vendor.base_url,
                // The component's name as it was when the operator picked it,
                // beside the id that is actually polled. When the two stop
                // agreeing, the disagreement is what shows.
                "component": vendor.component_label,
                "componentId": vendor.component_id,
                "enabled": vendor.enabled,
                "removePrompt": vendor_remove_prompt(vendor),
            }))
            .collect::<Vec<_>>(),
        "add": {
            "heading": "Add a Status Page",
            "urlLabel": "Status page address (e.g. https://status.railway.app)",
            "probeLabel": "Find components",
            "probingLabel": "Looking…",
            "componentSelectLabel": "Component to watch",
            "nameLabel": "Name (e.g. Railway)",
            "saveLabel": "Add",
            "help": "Reads the page's public summary to list what it publishes — no credential needed. https only.",
            "componentHelp": "Pick the component this stack depends on, not the vendor's headline status: an API can be down while the marketing site is fine. The component is stored by id, so renaming it at the vendor does not silently repoint this row.",
        },
    })
}

/// The Device Pairing block's status row: one word for the connection, plus the
/// colour that word is worth.
///
/// Port of `OpenClawSettingsView.connectionRow`, including the one place it
/// disagrees with the panel: a disconnect is **amber** here and red there. The
/// panel is a glance across the whole cockpit, where red means "go look"; this
/// row is what you see *after* you have gone and looked, on the screen where
/// you fix it, and shouting there adds nothing.
#[must_use]
pub fn openclaw_status(connection: &openclaw::RuntimeConnectionState) -> (String, u32) {
    use openclaw::RuntimeConnectionState as State;
    match connection {
        State::Connected => ("Connected".to_owned(), color::GREEN),
        State::Connecting => ("Connecting…".to_owned(), color::AMBER),
        State::Idle => ("Idle".to_owned(), color::MUTED),
        State::Disconnected { reason } => (reason.clone(), color::AMBER),
    }
}

/// The live half of OpenClaw: the status row and the Device Pairing block, which
/// the page paints below the source's steps (the gateway URL and the optional
/// bearer token are the steps, [`openclaw_entry`]).
///
/// The pairing block is the reason this tab is worth having a live half at all.
/// Without it an operator is told the gateway rejected them and left to find the
/// device id and the approve command themselves — which is the fingerprint of
/// the very key this app minted and never showed anyone.
fn openclaw_tab(facts: &openclaw::SettingsFacts) -> Value {
    let (status_text, status_color) = openclaw_status(&facts.connection);
    json!({
        "pairingHeading": "Device Pairing",
        "statusLabel": "Status",
        "status": { "text": status_text, "color": color::hex(status_color) },
        "deviceLabel": "Device ID",
        // Null until a key exists. Rendering an empty row instead would claim
        // an identity that has not been minted.
        "deviceId": facts.device_id,
        "noDeviceLabel": "Device key is generated on first connect.",
        "pairing": facts.pairing.as_ref().map(|pairing| json!({
            "explanation": match pairing.kind {
                openclaw::PairingKind::ScopeUpgrade =>
                    "The gateway needs to approve broader scopes for this device.",
                openclaw::PairingKind::FirstPair =>
                    "This device isn't paired yet. Approve it on the gateway host:",
            },
            // The literal line to paste, or nothing — never a command with a
            // placeholder where the request id should be.
            "command": pairing
                .request_id
                .as_ref()
                .map(|request| format!("openclaw devices approve {request}")),
            // The gateway's own words, shown verbatim when it sent any.
            "hint": pairing.remediation_hint,
            "retryLabel": "Retry now",
        })),
    })
}

/// The About tab's links: the one list both the payload and the opener read.
///
/// `about_tab` renders it and [`open_about_link`] resolves an index against it,
/// so the link a click opens is the link that was drawn, and the webview never
/// supplies a URL (#870).
const ABOUT_LINKS: [(&str, &str); 3] = [
    ("GitHub Repository", "https://github.com/Sassy-Dog/solador"),
    (
        "Report an Issue",
        "https://github.com/Sassy-Dog/solador/issues",
    ),
    (
        "Documentation",
        "https://github.com/Sassy-Dog/solador#readme",
    ),
];

/// What the About tab says when a link index names nothing.
const ABOUT_LINK_UNKNOWN: &str = "That link is not one of About's links, so nothing was opened.";

/// What it says when the system could not open a real link.
const ABOUT_LINK_FAILED: &str = "Solador could not open that link in your browser.";

/// Open the About link at `index` through `open`, refusing any other index
/// before `open` is reached. Pure over the opener so it needs no Tauri app.
pub fn open_about_link(index: usize, open: impl FnOnce(&str) -> bool) -> Result<(), String> {
    let Some((_, url)) = ABOUT_LINKS.get(index) else {
        return Err(ABOUT_LINK_UNKNOWN.to_string());
    };
    if open(url) {
        Ok(())
    } else {
        Err(ABOUT_LINK_FAILED.to_string())
    }
}

/// `updates` is `crate::update::view(...)` — the live half of this tab, built
/// from `App::update` rather than from any store section, exactly as
/// [`CrashFacts`] carries the live half of General.
///
/// It rides the settings payload *and* has its own `update_status` command:
/// this is what the tab renders from when it opens, and the command is what
/// keeps it current while a download runs. One shape, two deliveries — the
/// alternative was a tab that opened blank until the first poll landed.
fn about_tab(updates: Value) -> Value {
    let links: Vec<Value> = ABOUT_LINKS
        .iter()
        .map(|(label, url)| json!({ "label": label, "url": url }))
        .collect();
    json!({
        "name": "Solador",
        "version": version_label(),
        "updates": updates,
        "tagline": "Everything around your code, at a glance",
        "links": links,
        // The holder is the LLC, and `NOTICE` at the repo root is where that is
        // authoritative — this string had named an individual since before the
        // entity existed. `the_about_copyright_names_the_holder_in_notice`
        // pins the two together so they cannot drift apart again in silence.
        "copyright": "© 2026 Sassy Dog Enterprises LLC · Apache-2.0",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_connection_routes_follow_ownership_and_never_guess_an_account() {
        let mut data = store::StoreData {
            accounts: crate::dump_accounts(),
            ..store::StoreData::default()
        };
        let owner = data.accounts[1].id;
        data.repos.push(TrackedRepo {
            account_id: Some(owner),
            ..TrackedRepo::new("acme/widget")
        });
        data.repos.push(TrackedRepo::new("acme/orphan"));
        data.hosts.push(Host::new("build", "build.local"));
        data.status_vendors = crate::dump_status_vendors();
        let route = |source: &str, scope: &str, data: &store::StoreData| {
            connection_route(
                &ConnectionRoute {
                    source: source.into(),
                    scope: scope.into(),
                },
                data,
            )
        };
        assert_eq!(
            route("ghWorkflows", "item:acme/widget", &data)["editor"]["entityId"],
            owner.to_string()
        );
        assert_eq!(
            route("ghWorkflows", "item:acme/orphan", &data)["editor"]["kind"],
            "unattributed"
        );
        assert!(route("ghWorkflows", "item:acme/deleted", &data)["editor"].is_null());
        assert!(route("ghWorkflows", "all", &data)["editor"].is_null());
        assert_eq!(
            route("ghWorkflows", "all", &data)["kinds"],
            json!(["account"])
        );
        assert_eq!(
            route("ghRunners", "item:acme/runner-1", &data)["editor"]["entityId"],
            data.accounts[0].id.to_string()
        );
        data.accounts[1].orgs = Some(vec!["acme".into()]);
        assert!(route("ghRunners", "item:acme/runner-1", &data)["editor"].is_null());
        assert_eq!(
            route("hosts", &format!("item:{}", data.hosts[0].id), &data)["editor"]["entityId"],
            data.hosts[0].id.to_string()
        );
        assert_eq!(
            route("hosts", "item:local", &data)["editor"]["kind"],
            "local"
        );
        assert_eq!(
            route("containers", "item:this machine|cache", &data)["editor"]["kind"],
            "local"
        );
        assert_eq!(
            route("containers", "item:build|cache", &data)["editor"]["entityId"],
            data.hosts[0].id.to_string()
        );
        assert_eq!(
            route("usage", "item:neon:compute", &data)["editor"]["kind"],
            "neon"
        );
        assert!(route("usage", "all", &data)["editor"].is_null());
        assert_eq!(
            route("usage", "all", &data)["kinds"],
            json!(["neon", "sentry", "vercel"])
        );
        // A scope or row that names one vendor goes to that vendor's editor.
        for (scope, vendor) in [
            ("claude", "anthropic"),
            ("anthropic", "anthropic"),
            ("item:claude-plan", "anthropic"),
            ("item:claude-today", "anthropic"),
            ("item:anthropic-api", "anthropic"),
            ("openai", "openai"),
            ("item:codex-plan", "openai"),
            ("item:openai-api", "openai"),
            ("copilot", "copilot"),
            ("item:copilot-org", "copilot"),
            ("item:copilot-personal", "copilot"),
            ("item:copilot-plan", "copilot"),
            ("antigravity", "antigravity"),
            ("item:antigravity-plan", "antigravity"),
        ] {
            assert_eq!(
                route("aiUsage", scope, &data)["editor"]["kind"],
                vendor,
                "{scope}"
            );
        }
        // Anything that spans both, or names nothing, offers the chooser.
        for scope in ["all", "attention", "plans", "item:gone"] {
            let routed = route("aiUsage", scope, &data);
            assert!(routed["editor"].is_null(), "{scope}");
            assert_eq!(
                routed["kinds"],
                json!(["anthropic", "openai", "copilot", "antigravity"]),
                "{scope}"
            );
            assert_eq!(routed["heading"], "AI Usage sources", "{scope}");
        }
        assert_eq!(
            route("sentryCrons", "active", &data)["editor"]["kind"],
            "sentry"
        );
        assert_eq!(
            route(
                "services",
                &format!("item:vendor-{}", data.status_vendors[0].id),
                &data
            )["editor"]["entityId"],
            data.status_vendors[0].id.to_string()
        );
        data.hosts.push(Host::new("build", "another.local"));
        assert!(route("containers", "item:build|cache", &data)["editor"].is_null());
        data.hosts.push(Host::new("local", "remote.local"));
        assert_eq!(
            route("containers", "item:local|cache", &data)["editor"]["entityId"],
            data.hosts[2].id.to_string()
        );
        assert!(route("services", "item:vendor-removed", &data)["editor"].is_null());
    }
    use store::ContainerRuleAction as Action;

    fn health(hostname: &str, version: &str, stale: Option<bool>) -> wire::Health {
        wire::Health {
            status: "ok".to_owned(),
            hostname: hostname.to_owned(),
            version: Some(version.to_owned()),
            sample_age_seconds: Some(2),
            sampler_stale: stale,
        }
    }

    // MARK: the Test button's five result strings

    #[test]
    fn a_healthy_agent_reports_its_hostname_and_version() {
        assert_eq!(
            health_result(&Ok(health("ubu-01", "0.4.0", Some(false)))),
            "✓ ubu-01 · agent v0.4.0"
        );
    }

    /// The suffix exists so a redeploy that left the sampler wedged is visible
    /// from Settings — the agent still answers `/v1/health` with a 200 in that
    /// state, so a bare ✓ would call a frozen agent healthy.
    #[test]
    fn a_stale_sampler_is_appended_not_swallowed() {
        assert_eq!(
            health_result(&Ok(health("ubu-01", "0.4.0", Some(true)))),
            "✓ ubu-01 · agent v0.4.0 · sampler stale"
        );
        // An agent too old to send the field is not "stale" — it is silent.
        assert_eq!(
            health_result(&Ok(health("ubu-01", "0.3.0", None))),
            "✓ ubu-01 · agent v0.3.0"
        );
    }

    /// An agent built outside a full git checkout serves no `version` (#390),
    /// and the row says so with the repo's em dash. It must NOT read
    /// `agent v` with nothing after it, and it must not borrow a number from
    /// anywhere — the reachability the ✓ reports is still true.
    #[test]
    fn an_agent_that_cannot_name_itself_renders_an_em_dash_not_a_blank() {
        let unversioned = wire::Health {
            status: "ok".to_owned(),
            hostname: "ubu-01".to_owned(),
            version: None,
            sample_age_seconds: Some(2),
            sampler_stale: Some(false),
        };
        assert_eq!(
            health_result(&Ok(unversioned)),
            "✓ ubu-01 · agent version —"
        );
    }

    /// #856: Add Host and Save changes say the save, then exactly the line the
    /// Test button prints, for every outcome the probe has.
    #[test]
    fn a_saved_host_status_is_the_save_then_the_test_line() {
        let results = [
            Ok(health("ubu-01", "0.4.0", Some(false))),
            Err(AgentError::AuthFailed),
            Err(AgentError::Unreachable("refused".into())),
            Err(AgentError::CertificateChanged),
            Err(AgentError::PlainHttpRefused(agentclient::Refused::new(
                Some("nas.example".into()),
                vec![],
            ))),
        ];
        for result in &results {
            let line = health_result(result);
            assert_eq!(
                host_saved_status("Added box.", Some(&line)),
                format!("Added box. {line}")
            );
            assert_eq!(
                host_saved_status("Saved.", Some(&line)),
                format!("Saved. {line}")
            );
        }
        assert_eq!(host_saved_status("Saved.", None), "Saved.");
    }

    #[test]
    fn every_failure_names_the_layer_to_check() {
        assert_eq!(
            health_result(&Err(AgentError::AuthFailed)),
            "✗ auth failed (401) — check token"
        );
        assert_eq!(
            health_result(&Err(AgentError::DecodeFailed("expected `,`".into()))),
            "✗ decode failed — agent/app version skew?"
        );
        assert_eq!(
            health_result(&Err(AgentError::HttpStatus(503))),
            "✗ HTTP 503"
        );
        assert_eq!(
            health_result(&Err(AgentError::HttpStatus(500))),
            "✗ HTTP 500"
        );
        assert_eq!(
            health_result(&Err(AgentError::Unreachable("connection refused".into()))),
            "✗ unreachable — host down or agent stopped"
        );
    }

    /// The Test line for the two pairing states (#448) is its own, not
    /// "unreachable": the machine answered, and "host down or agent stopped"
    /// would send the operator to the wrong layer.
    #[test]
    fn the_pairing_failures_are_not_reported_as_unreachable() {
        let unreachable = health_result(&Err(AgentError::Unreachable("x".into())));
        let changed = health_result(&Err(AgentError::CertificateChanged));
        let no_tls = health_result(&Err(AgentError::NoTls));
        assert_eq!(
            changed,
            "✗ certificate changed — re-pair this host if that was expected"
        );
        assert_eq!(no_tls, "✗ no TLS — this agent answers plain HTTP");
        for line in [&changed, &no_tls] {
            assert_ne!(line, &unreachable);
            assert!(!line.contains("unreachable"), "{line}");
        }
    }

    /// An agent-release input that knows nothing: no version heard, no check run.
    fn no_agent() -> AgentRelease<'static> {
        AgentRelease {
            versions: &[],
            latest: &viewmodel::agent_release::Latest::NotChecked,
        }
    }

    /// (#489) Every host row carries an `agentRelease` line, and the three
    /// states the Settings fixture exists to show are three different lines:
    /// behind (amber), up to date, and a host that has reported nothing. All of
    /// the words and the colour are Rust's.
    #[test]
    fn each_host_row_carries_its_agent_release_line() {
        use viewmodel::agent_release::Latest;
        let (_, _, _, stored) = sample();
        let behind = Host::new("behind", "100.64.0.1");
        let current = Host::new("current", "100.64.0.2");
        let silent = Host::new("silent", "100.64.0.3");
        let hosts = [behind.clone(), current.clone(), silent.clone()];
        let versions = [
            (behind.id, "2026.10.13".to_owned()),
            (current.id, "2026.11.1".to_owned()),
        ];
        let latest = Latest::Published("2026.11.1".to_owned());
        let tab = hosts_tab(
            &hosts,
            &stored,
            &[],
            &[],
            AgentRelease {
                versions: &versions,
                latest: &latest,
            },
            &MachineAlerts::default(),
        );
        let line = |i: usize| tab["rows"][i]["agentRelease"].clone();
        assert_eq!(line(0)["state"], "behind");
        assert_eq!(line(0)["text"], "Agent v2026.10.13 · 2026.11.1 available");
        assert_eq!(line(0)["color"], color::hex(color::AMBER));
        assert_eq!(line(1)["state"], "up-to-date");
        assert_eq!(line(1)["color"], color::hex(color::GREEN_DIM));
        // A host that has said nothing is its own line, matched by id and not
        // by position, and never given a version.
        assert_eq!(line(2)["state"], "host-unknown");
        assert!(line(2)["text"].as_str().unwrap().contains('—'));
        assert_ne!(line(2)["color"], color::hex(color::AMBER));
    }

    /// (#865) Add Host names the terminal route, and nothing paints a backtick.
    #[test]
    fn add_host_help_names_the_cli_and_neither_help_carries_a_backtick() {
        let (_, _, _, stored) = sample();
        let tab = hosts_tab(
            &[],
            &stored,
            &[],
            &[],
            no_agent(),
            &MachineAlerts::default(),
        );
        let add = tab["add"]["help"].as_str().unwrap();
        let pair = tab["pair"]["help"].as_str().unwrap();
        assert!(add.contains("host add --ssh"), "{add}");
        assert!(add.contains("adds the host here"), "{add}");
        for help in [add, pair] {
            assert!(!help.contains('`'), "{help}");
        }
    }

    /// (#865) Every host row in Sources carries the editor's agent-release line;
    /// no other row does; and a host that is behind adds nothing to the count of
    /// rows needing attention.
    #[test]
    fn each_sources_host_row_carries_the_editors_agent_release_line() {
        use viewmodel::agent_release::Latest;
        let (settings, _, repos, stored) = sample();
        let behind = Host::new("behind", "100.64.0.1");
        let current = Host::new("current", "100.64.0.2");
        let silent = Host::new("silent", "100.64.0.3");
        let mut stored = stored;
        stored.hosts.extend([behind.id, current.id, silent.id]);
        let hosts = [behind.clone(), current.clone(), silent.clone()];
        let versions = [
            (behind.id, "2026.10.13".to_owned()),
            (current.id, "2026.11.1".to_owned()),
        ];
        let latest = Latest::Published("2026.11.1".to_owned());
        let connections = |versions: &[(Uuid, String)], latest: &Latest| {
            let vm = view(
                StoreSections {
                    agent_versions: versions,
                    agent_release: latest,
                    ..sections(&settings, &hosts, &repos)
                },
                &stored,
                &facts(),
                CrashFacts::default(),
                no_updates(),
            );
            vm
        };
        let vm = connections(&versions, &latest);
        let mut seen = 0;
        for row in vm["connections"]["rows"].as_array().unwrap() {
            if row["kind"] == "host" {
                let i = hosts
                    .iter()
                    .position(|h| row["id"] == format!("host:{}", h.id))
                    .unwrap();
                assert_eq!(row["agentRelease"], vm["hosts"]["rows"][i]["agentRelease"]);
                seen += 1;
            } else {
                assert!(row.get("agentRelease").is_none(), "{}", row["id"]);
            }
        }
        assert_eq!(seen, 3);
        let state = |i: usize| vm["hosts"]["rows"][i]["agentRelease"]["state"].clone();
        assert_eq!(state(0), "behind");
        assert_eq!(state(2), "host-unknown");
        // Behind is informational: the same hosts, none behind, count the same.
        let calm = connections(&[], &Latest::NotChecked);
        assert_eq!(
            vm["connections"]["attentionCount"],
            calm["connections"]["attentionCount"]
        );
        assert_eq!(vm["connections"]["summary"], calm["connections"]["summary"]);
    }

    /// (#489) Before the first check settles, a host that *has* a version says
    /// the check is pending; it is not "up to date", and not amber.
    #[test]
    fn a_host_row_before_the_first_check_is_not_checked() {
        let (_, _, _, stored) = sample();
        let host = Host::new("h", "100.64.0.1");
        let versions = [(host.id, "2026.10.13".to_owned())];
        let tab = hosts_tab(
            std::slice::from_ref(&host),
            &stored,
            &[],
            &[],
            AgentRelease {
                versions: &versions,
                latest: &viewmodel::agent_release::Latest::NotChecked,
            },
            &MachineAlerts::default(),
        );
        assert_eq!(tab["rows"][0]["agentRelease"]["state"], "not-checked");
    }

    /// (#449) An unpaired host at an address the cockpit will not put the token
    /// on plain HTTP for has its own Test line: nothing was sent, it is not
    /// "unreachable", and it says how to fix it.
    #[test]
    fn a_refused_plain_http_host_is_told_to_pair_not_that_it_is_down() {
        let line = health_result(&Err(AgentError::PlainHttpRefused(
            agentclient::Refused::new(None, vec!["192.168.1.20".parse().unwrap()]),
        )));
        assert!(line.contains("not paired"), "{line}");
        assert!(line.contains("trust it"), "{line}");
        assert_ne!(
            line,
            health_result(&Err(AgentError::Unreachable("x".into())))
        );
        assert!(!line.contains("unreachable"), "{line}");
    }

    /// The row says so only for an UNPINNED host: a pinned one is dialled over
    /// TLS, which the guard does not touch.
    #[test]
    fn only_an_unpinned_host_row_carries_the_plain_refused_flag() {
        let (_, mut hosts, _repos, stored) = sample();
        hosts[0].tls_fingerprint = Some("45:39:AF".into());
        let refused = [hosts[0].id, hosts[1].id];
        let tab = hosts_tab(
            &hosts,
            &stored,
            &[],
            &refused,
            no_agent(),
            &MachineAlerts::default(),
        );
        assert_eq!(tab["rows"][0]["plainRefused"], false);
        assert_eq!(tab["rows"][1]["plainRefused"], true);
        let calm = hosts_tab(
            &hosts,
            &stored,
            &[],
            &[],
            no_agent(),
            &MachineAlerts::default(),
        );
        assert_eq!(calm["rows"][1]["plainRefused"], false);
        assert!(tab["pair"]["unpairedHelp"].is_string());
    }

    /// (#857) A host row reads the live flags the editor body reads, with
    /// attention, and the Sources badge and summary count it.
    #[test]
    fn a_host_row_says_re_pair_needed_or_not_paired_from_the_live_flags() {
        let (settings, mut hosts, repos, mut stored) = sample();
        hosts[0].tls_fingerprint = Some("45:39:AF".into());
        let unpinned = Host::new("ubu-02", "192.168.1.20");
        stored.hosts.insert(unpinned.id);
        hosts.push(unpinned);
        let pinned_id = hosts[0].id;
        let unpinned_id = hosts[2].id;
        let connections = |changed: &[Uuid], refused: &[Uuid], hosts: &[Host]| {
            let vm = view(
                StoreSections {
                    certificate_changed: changed,
                    plain_refused: refused,
                    ..sections(&settings, hosts, &repos)
                },
                &stored,
                &facts(),
                CrashFacts::default(),
                no_updates(),
            );
            vm["connections"].clone()
        };
        let status_of = |c: &Value, id: Uuid| {
            c["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == format!("host:{id}"))
                .unwrap()["status"]
                .clone()
        };

        let calm = connections(&[], &[], &hosts);
        assert_eq!(status_of(&calm, pinned_id)["text"], "Configured");
        assert_eq!(status_of(&calm, unpinned_id)["text"], "Configured");
        // Some other row in the sample already needs attention.
        let baseline: usize = calm["attentionCount"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap_or(0);

        let c = connections(&[pinned_id], &[unpinned_id], &hosts);
        let pinned = status_of(&c, pinned_id);
        assert_eq!(pinned["text"], "Re-pair needed");
        assert_eq!(pinned["attention"], true);
        let unpaired = status_of(&c, unpinned_id);
        assert_eq!(unpaired["text"], "Not paired \u{2014} not polled");
        assert_eq!(unpaired["attention"], true);
        let flagged = (baseline + 2).to_string();
        assert_eq!(c["attentionCount"], flagged.as_str());
        assert!(
            c["summary"]
                .as_str()
                .unwrap()
                .ends_with(&format!("{flagged} need attention")),
            "{}",
            c["summary"]
        );

        // A flag that does not fit the host's pairing says nothing.
        let wrong = connections(&[unpinned_id], &[pinned_id], &hosts);
        assert_eq!(status_of(&wrong, pinned_id)["text"], "Configured");
        assert_eq!(status_of(&wrong, unpinned_id)["text"], "Configured");

        // Paused wins: a paused host is not being polled on purpose.
        hosts[0].enabled = false;
        hosts[2].enabled = false;
        let paused = connections(&[pinned_id], &[unpinned_id], &hosts);
        for id in [pinned_id, unpinned_id] {
            let st = status_of(&paused, id);
            assert_eq!(st["text"], "Paused");
            assert_eq!(st["attention"], false);
        }
    }

    /// The probe's plain-HTTP finding no longer suggests "add it as it is" as
    /// though that always worked: off loopback and the tailnet it is refused.
    #[test]
    fn the_no_tls_probe_answer_says_where_an_unpaired_host_is_polled() {
        let answer = probe_of(&Ok(agentclient::CertProbe::NoTls));
        let message = answer["message"].as_str().unwrap();
        assert!(message.contains("Tailscale"), "{message}");
        assert!(message.contains("never sends"), "{message}");
    }

    fn probe_of(outcome: &Result<agentclient::CertProbe, agentclient::ProbeError>) -> Value {
        host_probe_answer("100.100.100.100", 7878, outcome)
    }

    #[test]
    fn a_found_certificate_is_offered_not_trusted() {
        let answer = probe_of(&Ok(agentclient::CertProbe::Tls {
            fingerprint: "45:39:AF".into(),
        }));
        assert_eq!(answer["status"], "tls");
        assert_eq!(answer["fingerprint"], "45:39:AF");
        assert_eq!(answer["address"], "100.100.100.100");
        assert_eq!(answer["port"], 7878);
        assert!(
            answer["message"]
                .as_str()
                .unwrap()
                .contains("tls-fingerprint"),
            "the sentence must say what to compare it with: {answer}"
        );
    }

    /// The three findings send an operator to three different places, so none
    /// may read like another, and only `tls` carries a fingerprint at all —
    /// "no TLS" is never a fingerprint of nothing.
    #[test]
    fn the_three_findings_stay_apart_and_only_one_has_a_fingerprint() {
        let tls = probe_of(&Ok(agentclient::CertProbe::Tls {
            fingerprint: "AA".into(),
        }));
        let none = probe_of(&Ok(agentclient::CertProbe::NoTls));
        let failed = probe_of(&Err(agentclient::ProbeError::Unreachable("refused".into())));
        let unproven = probe_of(&Err(agentclient::ProbeError::Unproven));
        assert_eq!(none["status"], "no-tls");
        assert_eq!(failed["status"], "failed");
        assert_eq!(unproven["status"], "failed");
        for answer in [&none, &failed, &unproven] {
            assert!(answer["fingerprint"].is_null(), "{answer}");
        }
        let messages: Vec<&str> = [&tls, &none, &failed, &unproven]
            .iter()
            .map(|a| a["message"].as_str().unwrap())
            .collect();
        for (i, a) in messages.iter().enumerate() {
            for b in &messages[i + 1..] {
                assert_ne!(a, b);
            }
        }
        // The transport's own text (a URL, an OS error) never reaches the form.
        assert!(!failed["message"].as_str().unwrap().contains("refused"));
    }

    #[test]
    fn a_pin_is_stored_in_the_canonical_form_or_refused() {
        let canonical = certpin::format(&[0xAB; certpin::DIGEST_LEN]);
        assert_eq!(validated_pin(&canonical), Ok(canonical.clone()));
        assert_eq!(validated_pin(&canonical.to_lowercase()), Ok(canonical));
        for bad in ["", "AB:CD", "not a fingerprint"] {
            assert!(validated_pin(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_pinned_host_row_carries_its_fingerprint_and_an_unpinned_one_does_not() {
        let (_, mut hosts, _repos, stored) = sample();
        hosts[0].tls_fingerprint = Some("45:39:AF".into());
        let changed = [hosts[0].id, hosts[1].id];
        let tab = hosts_tab(
            &hosts,
            &stored,
            &changed,
            &[],
            no_agent(),
            &MachineAlerts::default(),
        );
        assert_eq!(tab["rows"][0]["pinned"], true);
        // Only a *pinned* host can have a changed certificate: the second is
        // in the live set but unpinned, so it must not offer to replace a pin
        // it does not have.
        assert_eq!(tab["rows"][0]["certificateChanged"], true);
        assert_eq!(tab["rows"][1]["certificateChanged"], false);
        let calm = hosts_tab(
            &hosts,
            &stored,
            &[],
            &[],
            no_agent(),
            &MachineAlerts::default(),
        );
        assert_eq!(calm["rows"][0]["certificateChanged"], false);
        assert_eq!(tab["rows"][0]["fingerprint"], "45:39:AF");
        assert_eq!(tab["rows"][1]["pinned"], false);
        assert!(tab["rows"][1]["fingerprint"].is_null());
        assert!(tab["pair"]["repairLabel"].is_string());
    }

    /// The transport detail inside `Unreachable`/`DecodeFailed` is diagnostic
    /// noise for this line, and can carry a URL. It must not reach the row.
    #[test]
    fn a_failure_line_never_leaks_the_underlying_error_text() {
        let line = health_result(&Err(AgentError::Unreachable(
            "error sending request for url (http://100.100.100.100:7878/v1/health)".into(),
        )));
        assert!(!line.contains("100.100.100.100"), "{line}");
        assert!(!line.contains("http"), "{line}");
    }

    // MARK: the Add-Host form

    #[test]
    fn a_port_falls_back_to_the_agent_default_rather_than_rejecting_the_form() {
        assert_eq!(parse_port("9000"), 9000);
        assert_eq!(parse_port(" 9000 "), 9000);
        for raw in ["", "seven", "-1", "99999"] {
            assert_eq!(parse_port(raw), DEFAULT_AGENT_PORT, "raw {raw:?}");
        }
    }

    // MARK: the Portfolio form

    #[test]
    fn a_slug_must_look_like_owner_name() {
        let existing = [];
        assert_eq!(
            validated_slug("  acme/gadget  ", &existing).as_deref(),
            Some("acme/gadget")
        );
        for raw in ["gadget", "/gadget", "acme/", "", "   "] {
            assert_eq!(validated_slug(raw, &existing), None, "raw {raw:?}");
        }
    }

    /// Case-insensitive, because GitHub's own identity is: tracking both
    /// spellings would double every count the slug feeds.
    #[test]
    fn a_duplicate_slug_is_rejected_whatever_its_case() {
        let existing = [TrackedRepo::new("acme/gadget")];
        assert_eq!(validated_slug("acme/gadget", &existing), None);
        assert_eq!(validated_slug("acme/GADGET", &existing), None);
        assert_eq!(
            validated_slug("acme/pipe-fitting", &existing).as_deref(),
            Some("acme/pipe-fitting")
        );
    }

    #[test]
    fn the_watched_workflow_field_round_trips_through_its_text() {
        assert_eq!(
            parse_workflows("release.yml, deploy.yml"),
            Some(vec!["release.yml".to_owned(), "deploy.yml".to_owned()])
        );
        // Blank clears it back to the default push+PR view -- `Some(vec![])`
        // would persist an "empty list" the original model spells as `nil`.
        for raw in ["", "   ", ",,", "\n"] {
            assert_eq!(parse_workflows(raw), None, "raw {raw:?}");
        }
        let mut repo = TrackedRepo::new("acme/gadget");
        repo.watched_workflows = parse_workflows(" release.yml ,, deploy.yml\n");
        assert_eq!(workflows_text(&repo), "release.yml, deploy.yml");
        repo.watched_workflows = parse_workflows(&workflows_text(&repo));
        assert_eq!(workflows_text(&repo), "release.yml, deploy.yml");
    }

    // MARK: the General tab

    #[test]
    fn the_picker_labels_match_the_original_display_names() {
        assert_eq!(
            host_overflow_label(HostOverflowMode::Stack),
            "Stack vertically"
        );
        assert_eq!(host_overflow_label(HostOverflowMode::Tabs), "Show as tabs");
    }

    // MARK: the payload

    fn sample() -> (Settings, Vec<Host>, Vec<TrackedRepo>, StoredSecrets) {
        let mut settings = Settings {
            neon_org_id: "org-abc".into(),
            sentry_org_slug: "acme".into(),
            sentry_monthly_event_quota: 50_000,
            sentry_usage_enabled: true,
            sentry_crons_enabled: true,
            azure_monthly_budget_usd: 250.0,
            azure_storage_account: "acmestorage".into(),
            azure_cost_container: "cost-exports".into(),
            neon_usd_per_cu_hour: 0.106,
            neon_usd_per_gib_month: 0.35,
            ..Settings::default()
        };
        settings.local_hidden_volume_mounts = vec!["/Volumes/Backup".into()];

        let mut host = Host::new("ubu-01", "100.100.100.100");
        host.port = 9000;
        host.hidden_volume_mounts = vec!["/mnt/scratch".into()];
        let mut off = Host::new("mac-mini", "100.64.0.2");
        off.enabled = false;

        let stored = StoredSecrets {
            neon: StoredKey::Absent,
            sentry: StoredKey::Stored,
            vercel: StoredKey::Absent,
            actions_billing: StoredKey::Absent,
            anthropic_admin: StoredKey::Absent,
            openai_admin: StoredKey::Absent,
            openclaw: StoredKey::Absent,
            hosts: [host.id].into_iter().collect(),
            // The Accounts tab's own tests name their accounts (see
            // `accounts_view`); every other test's store has none.
            ..StoredSecrets::default()
        };
        // Explicit, not `seeded_repos()`: nothing is seeded any more, and a
        // fixture built from an empty seed would leave every portfolio
        // assertion below passing over zero rows.
        let repos = vec![
            store::TrackedRepo::new("acme/widget"),
            store::TrackedRepo::new("acme/gadget"),
        ];
        (settings, vec![host, off], repos, stored)
    }

    /// The default OpenClaw facts: nothing connected, nothing paired, no key.
    /// Tests that care about a live state build their own.
    fn facts() -> openclaw::SettingsFacts {
        openclaw::SettingsFacts::default()
    }

    /// [`view`] over an otherwise empty store — what every test that is not
    /// *about* one section wants. The rules, layout and vendor tests below name
    /// the section they are about (see [`sections`]).
    ///
    /// Empty rules rather than `store::seeded_rules()`, which is the same list:
    /// nothing is seeded any more, deliberately.
    fn view_of(
        settings: &Settings,
        hosts: &[Host],
        repos: &[TrackedRepo],
        stored: &StoredSecrets,
        openclaw: &openclaw::SettingsFacts,
    ) -> Value {
        view(
            sections(settings, hosts, repos),
            stored,
            openclaw,
            CrashFacts::default(),
            no_updates(),
        )
    }

    /// The Updates group a fresh app has: nothing checked yet.
    ///
    /// Every helper below passes this, because every test below is about some
    /// other tab. `about_updates_*` builds its own states — the point of a
    /// separate argument is that this tab's live half can be named per test
    /// instead of being whatever the last check happened to leave behind.
    fn no_updates() -> Value {
        crate::update::view(&crate::update::UpdateState::new(), None)
    }

    /// The store's sections with everything the caller did not name left empty.
    ///
    /// Tests that care about one of those sections put it back with struct
    /// update syntax — `StoreSections { rules: &mine, ..sections(..) }` — which
    /// keeps each test naming only the section it is about.
    fn sections<'a>(
        settings: &'a Settings,
        hosts: &'a [Host],
        repos: &'a [TrackedRepo],
    ) -> StoreSections<'a> {
        StoreSections {
            settings,
            hosts,
            repos,
            vendors: &[],
            accounts: &[],
            tiles: &[],
            certificate_changed: &[],
            plain_refused: &[],
            agent_versions: &[],
            agent_release: &viewmodel::agent_release::Latest::NotChecked,
            part_reads: &NO_READS,
        }
    }

    /// No part has been read: the payload every test that is not about last
    /// reads is built from.
    static NO_READS: PartReads = PartReads {
        now: 0,
        reads: Vec::new(),
    };

    /// [`rules_section`] over one container-rule list -- every rules test's
    /// shape. The editor is the dashboard's now (#613), so it is read from the
    /// section itself, not from the Settings view.
    fn rules_view(rules: &[ContainerGroupRule]) -> Value {
        let (_, hosts, _, _) = sample();
        json!({ "hosts": { "rules": rules_section(rules, &hosts) } })
    }

    #[test]
    fn the_payload_carries_every_tab_the_window_shows() {
        let (settings, hosts, repos, stored) = sample();
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        let ids: Vec<&str> = vm["tabs"]
            .as_array()
            .expect("tabs")
            .iter()
            .map(|tab| tab["id"].as_str().expect("id"))
            .collect();
        assert_eq!(ids, vec!["connections", "general", "about"]);
        // Every tab id must address a section of the payload, or the frontend
        // renders a blank pane for a tab that exists.
        for id in ids {
            assert!(!vm[id].is_null(), "tab {id} has no payload section");
        }
    }

    #[test]
    fn host_edits_preserve_identity_credentials_scope_and_monitoring_choices() {
        let mut host = Host::new("before", "old.example");
        host.enabled = false;
        host.hidden_volume_mounts.push("/backup".into());
        let original = host.clone();
        edit_host(&mut host, " After ", " new.example ", "9000").unwrap();
        assert_eq!(host.id, original.id);
        assert_eq!(host.created_at, original.created_at);
        assert_eq!(host.enabled, original.enabled);
        assert_eq!(host.hidden_volume_mounts, original.hidden_volume_mounts);
        assert_eq!(host.name, "After");
        assert_eq!(host.address, "new.example");
        assert_eq!(host.port, 9000);
        let edited = host.clone();
        assert!(edit_host(&mut host, "", "another.example", "80").is_err());
        assert_eq!(host, edited, "a rejected edit must not partially apply");
    }

    /// #864: Add Host and the host's editor name the three fields identically,
    /// because both read `connections`' labels; Add Host carries no labels of
    /// its own to drift from them.
    #[test]
    fn add_host_and_the_host_editor_draw_the_same_field_names() {
        let (settings, hosts, repos, stored) = sample();
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        let add = &vm["hosts"]["add"];
        for own in ["nameLabel", "addressLabel", "portLabel"] {
            assert!(add.get(own).is_none(), "Add Host must not own {own}");
        }
        let c = &vm["connections"];
        assert_eq!(c["hostNameLabel"], "Source name");
        assert_eq!(c["hostAddressLabel"], "Address");
        assert_eq!(c["hostPortLabel"], "Agent port");
        assert_eq!(add["namePlaceholder"], "e.g. ubu-01");
        assert!(!add["addressPlaceholder"].as_str().unwrap().is_empty());
    }

    #[test]
    fn connections_share_sources_and_never_infer_liveness_from_saved_tokens() {
        let (mut settings, hosts, repos, mut stored) = sample();
        settings.sentry_org_slug = "sample-org".into();
        stored.sentry = StoredKey::Stored;
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        let rows = vm["connections"]["rows"].as_array().unwrap();
        let sentry = rows.iter().find(|r| r["kind"] == "sentry").unwrap();
        assert_eq!(sentry["feeds"], "Usage · Scheduled jobs");
        assert_eq!(sentry["status"]["text"], "Configured");
        assert_eq!(sentry["status"]["attention"], false);
        let remote = rows
            .iter()
            .find(|r| r["entityId"] == hosts[0].id.to_string())
            .unwrap();
        assert_eq!(remote["id"], format!("host:{}", hosts[0].id));
        assert_eq!(remote["feeds"], "Machines · Containers / VMs");
        stored.sentry = StoredKey::Absent;
        let missing = view_of(&settings, &hosts, &repos, &stored, &facts());
        let sentry = missing["connections"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["kind"] == "sentry")
            .unwrap();
        assert_eq!(sentry["status"]["text"], "Token needed");
        assert_eq!(sentry["status"]["attention"], true);
        stored.hosts.clear();
        let missing = view_of(&settings, &hosts, &repos, &stored, &facts());
        for host in &hosts {
            let row = missing["connections"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["entityId"] == host.id.to_string())
                .unwrap();
            assert_eq!(row["status"]["attention"], host.enabled);
        }
    }

    #[test]
    fn new_connections_are_offered_without_inventing_configured_providers() {
        let vm = view_of(
            &Settings::default(),
            &[],
            &[],
            &StoredSecrets::default(),
            &facts(),
        );
        assert_eq!(vm["connections"]["rows"], json!([]));
        assert_eq!(vm["connections"]["catalog"].as_array().unwrap().len(), 15);
        assert!(vm["connections"].get("automatic").is_none());
    }

    #[test]
    fn the_connections_summary_agrees_with_its_count() {
        assert_eq!(connections_summary(3, 0), "3 configured");
        assert_eq!(
            connections_summary(3, 1),
            "3 configured · 1 needs attention"
        );
        assert_eq!(
            connections_summary(10, 3),
            "10 configured · 3 need attention"
        );
    }

    /// Settings says Sources, and an empty store's page follows: its labels
    /// and catalog. Saved rows and `connection_route`'s editors are not
    /// visited. The code keeps `connection` (see `SOURCES_LABEL`), so this
    /// reads values only: a key or a tab id never reaches the screen.
    #[test]
    fn an_empty_sources_page_never_says_connection() {
        fn strings<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
            match value {
                Value::String(text) => out.push(text),
                Value::Array(items) => items.iter().for_each(|v| strings(v, out)),
                Value::Object(map) => map.values().for_each(|v| strings(v, out)),
                _ => {}
            }
        }
        let vm = view_of(
            &Settings::default(),
            &[],
            &[],
            &StoredSecrets::default(),
            &facts(),
        );
        let mut found = Vec::new();
        strings(&vm["connections"], &mut found);
        assert!(!found.is_empty());
        for text in found {
            assert!(!text.to_lowercase().contains("connection"), "{text}");
        }
        assert_eq!(vm["connections"]["heading"], "Sources");
        assert_eq!(vm["tabs"][0]["id"], "connections");
        assert_eq!(vm["tabs"][0]["title"], "Sources");
    }

    fn empty_view() -> Value {
        view_of(
            &Settings::default(),
            &[],
            &[],
            &StoredSecrets::default(),
            &facts(),
        )
    }

    /// A store with every source kind added, built from the same pieces the
    /// settings dump uses.
    fn every_source_view() -> Value {
        let settings = Settings {
            neon_org_id: "org-abc".into(),
            vercel_team_id: "team-abc".into(),
            sentry_org_slug: "acme".into(),
            sentry_usage_enabled: true,
            azure_storage_account: "acmestorage".into(),
            azure_cost_container: "cost-exports".into(),
            actions_billing_org: "acme".into(),
            copilot_org_enabled: true,
            openclaw_gateway_url: "ws://gateway.invalid".into(),
            local_monitoring_enabled: true,
            service_health_enabled: true,
            claude_local_logs_enabled: true,
            codex_plan_usage_enabled: true,
            ..Settings::default()
        };
        let hosts = [Host::new("ubu-01", "100.100.100.100")];
        let accounts = crate::dump_accounts();
        let vendors = crate::dump_status_vendors();
        view(
            StoreSections {
                accounts: &accounts,
                vendors: &vendors,
                ..sections(&settings, &hosts, &[])
            },
            &StoredSecrets::default(),
            &facts(),
            CrashFacts::default(),
            no_updates(),
        )
    }

    fn group_kinds(vm: &Value, group: &Value) -> Vec<String> {
        group["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| {
                let row = vm["connections"]["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| &r["id"] == id)
                    .expect("a group names a row that exists");
                row["kind"].as_str().unwrap().to_owned()
            })
            .collect()
    }

    /// The Sources list is painted under one heading per tile, in a fixed order,
    /// each row once, and the flat `rows` agree with the painted order.
    #[test]
    fn sources_are_grouped_under_the_tile_they_feed_in_a_fixed_order() {
        let vm = every_source_view();
        let groups = vm["connections"]["groups"].as_array().unwrap();
        let headings: Vec<_> = groups
            .iter()
            .map(|g| g["heading"].as_str().unwrap())
            .collect();
        assert_eq!(
            headings,
            [
                "GitHub",
                "Machines",
                "Usage",
                "AI Usage",
                "Azure Cost",
                "Actions Billing",
                "Service Health",
                "OpenClaw"
            ]
        );
        let expected: [&[&str]; 8] = [
            &["account"],
            &["host", "local"],
            &["neon", "sentry", "vercel"],
            &["anthropic", "openai", "copilot"],
            &["azure"],
            &["actionsBilling"],
            &["services", "vendor"],
            &["openclaw"],
        ];
        for (group, wanted) in groups.iter().zip(expected) {
            let mut kinds = group_kinds(&vm, group);
            kinds.dedup();
            assert_eq!(kinds, wanted, "{}", group["heading"]);
        }
        let rows = vm["connections"]["rows"].as_array().unwrap();
        let grouped: Vec<&Value> = groups
            .iter()
            .flat_map(|g| g["rows"].as_array().unwrap())
            .collect();
        let flat: Vec<&Value> = rows.iter().map(|r| &r["id"]).collect();
        assert_eq!(grouped, flat, "every row is in exactly one group, in order");
        let summary = vm["connections"]["summary"].as_str().unwrap();
        assert!(
            summary.starts_with(&format!("{} configured", rows.len())),
            "{summary}"
        );
        assert_eq!(empty_view()["connections"]["groups"], json!([]));
    }

    /// A row whose kind no group names is kept: it is counted, so it must stay
    /// on the page, after the grouped rows and under no heading.
    #[test]
    fn a_row_of_an_unknown_kind_is_kept_after_the_groups() {
        let row = |id: &str, kind: &str| json!({"id": id, "kind": kind});
        let input = vec![row("x", "mystery"), row("a", "account"), row("h", "host")];
        let (groups, rows) = group_rows(input.clone());
        assert_eq!(rows.len(), input.len());
        let ids: Vec<_> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["a", "h", "x"]);
        assert!(groups
            .iter()
            .all(|g| !g["rows"].as_array().unwrap().contains(&json!("x"))));
    }

    /// A row's group is fixed by its source's primary tile, not by which parts
    /// are on: a Sentry with only Scheduled jobs on stays under Usage.
    #[test]
    fn a_sentry_with_only_scheduled_jobs_on_stays_under_usage() {
        let settings = Settings {
            sentry_org_slug: "acme".into(),
            sentry_crons_enabled: true,
            ..Settings::default()
        };
        let accounts = crate::dump_accounts();
        let stored = StoredSecrets {
            sentry: StoredKey::Stored,
            ..StoredSecrets::default()
        };
        let vm = view(
            StoreSections {
                accounts: &accounts,
                ..sections(&settings, &[], &[])
            },
            &stored,
            &facts(),
            CrashFacts::default(),
            no_updates(),
        );
        let groups = vm["connections"]["groups"].as_array().unwrap();
        let of = |kind: &str| {
            groups
                .iter()
                .find(|g| group_kinds(&vm, g).iter().any(|k| k == kind))
                .map(|g| g["id"].as_str().unwrap().to_owned())
        };
        assert_eq!(of("sentry").as_deref(), Some("usage"));
        assert_eq!(of("account").as_deref(), Some("ghWorkflows"));
        assert_eq!(row_of(&vm, "sentry").unwrap()["feeds"], "Scheduled jobs");
    }

    /// Each fails when a source or a tile is renamed or added without the group
    /// table following.
    #[test]
    fn the_source_groups_cannot_drift_from_the_catalog_the_save_table_or_the_routes() {
        let vm = every_source_view();
        let group_of = |kind: &str| -> Vec<&str> {
            SOURCE_GROUPS
                .iter()
                .filter(|(_, kinds)| kinds.contains(&kind))
                .map(|(tile, _)| *tile)
                .collect()
        };
        for entry in vm["connections"]["catalog"].as_array().unwrap() {
            let kind = entry["kind"].as_str().unwrap();
            assert_eq!(group_of(kind).len(), 1, "{kind} is in exactly one group");
        }
        for spec in &store::source_save::SOURCES {
            assert_eq!(group_of(spec.kind), [spec.tile_source], "{}", spec.kind);
        }
        let data = store::StoreData::default();
        for (tile_source, kinds) in SOURCE_GROUPS {
            let route = connection_route(
                &ConnectionRoute {
                    source: tile_source.into(),
                    scope: "all".into(),
                },
                &data,
            );
            let listed: Vec<&str> = route["kinds"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| k.as_str().unwrap())
                .collect();
            for kind in kinds {
                assert!(listed.contains(kind), "{tile_source} route lacks {kind}");
            }
            if tile_source != "ghWorkflows" {
                let title = crate::dashboard::SOURCES
                    .iter()
                    .find(|(id, _)| *id == tile_source)
                    .map(|(_, title)| crate::dashboard::title_case(title))
                    .expect("a group's tile source is a dashboard source");
                assert_eq!(group_heading(tile_source), title);
            }
        }
        assert_eq!(
            group_heading("ghWorkflows"),
            store::source_save::GITHUB_TITLE
        );
    }
    fn catalog_entry(vm: &Value, kind: &str) -> Value {
        vm["connections"]["catalog"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["kind"] == kind)
            .cloned()
            .unwrap_or_else(|| panic!("{kind} is not in the catalog"))
    }

    fn part_ids(entry: &Value) -> Vec<&str> {
        entry["walk"]["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap())
            .collect()
    }

    fn row_of(vm: &Value, kind: &str) -> Option<Value> {
        vm["connections"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["kind"] == kind)
            .cloned()
    }

    /// Copilot is three parts, and the two personal ones share its one key, the
    /// personal token. The organization half owns none and reads Actions
    /// billing's, which its summary says before the operator ticks it.
    #[test]
    fn copilot_is_three_parts_with_one_key_and_reads_the_billing_org() {
        let none = StoredSecrets::default();
        let fresh = view_of(&Settings::default(), &[], &[], &none, &facts());
        assert!(row_of(&fresh, "copilot").is_none(), "nothing is built in");
        let entry = catalog_entry(&fresh, "copilot");
        assert_eq!(entry["title"], "GitHub Copilot");
        assert_eq!(part_ids(&entry), ["org", "personal", "billed"]);
        let parts = entry["walk"]["parts"].as_array().unwrap();
        assert!(parts[0]["secret"].is_null(), "the org half owns no key");
        assert_eq!(
            parts[0]["summary"],
            "Needs Actions billing \u{2014} set it up first"
        );
        assert_eq!(parts[0]["on"], false);
        // The seat and what is billed to you share one token and one username,
        // so each part carries both and the steps ask them once.
        for part in &parts[1..] {
            assert!(!part["secret"].is_null());
            assert_eq!(part["inputs"][0]["id"], "username");
            assert_eq!(part["on"], false);
        }
        // What each part says it is, so a member is not sent hunting for a
        // permission that does not exist: the organization is the whole pool of
        // one you administer, read with Administration: Read; personal covers an
        // employer's seat and says its plan figure is from an undocumented endpoint.
        let said = |part: &Value| {
            format!(
                "{} {}",
                part["need"].as_str().unwrap(),
                part["help"].as_str().unwrap()
            )
        };
        let org_help = said(&parts[0]);
        assert!(parts[0]["need"]
            .as_str()
            .unwrap()
            .contains("Administration: Read"));
        assert!(org_help.contains("Administration: Read"));
        assert!(org_help.contains("administer"));
        assert!(org_help.contains("no permission named for billing or for Copilot"));
        assert!(org_help.contains("not your own usage"));
        assert!(org_help.contains("with the organization\u{2019}s login beneath it"));
        assert!(org_help.contains("every GitHub product billed in AI credits"));
        assert!(org_help.contains("Nothing new is stored"));
        // The seat asks for no permission it is not known to need: a token
        // whose owner is the employer, with none for Copilot or billing, reads
        // it. Plan: Read is Billed to you's alone, and that part says an
        // employer's seat has nothing billed to the person.
        let personal_help = said(&parts[1]);
        assert!(personal_help.contains("a seat an employer assigns you"));
        assert!(personal_help.contains("no permission named for Copilot"));
        assert!(!personal_help.contains("Plan: Read"));
        assert!(personal_help.contains("doesn\u{2019}t document"));
        assert_eq!(parts[1]["summary"], "Your plan or employer seat");
        let billed_help = said(&parts[2]);
        // The one permission leads Billed to you's step: it is what #839 keeps visible.
        assert!(parts[2]["need"]
            .as_str()
            .unwrap()
            .contains("User permissions \u{2192} Plan: Read"));
        assert!(billed_help.contains("User permissions \u{2192} Plan: Read"));
        assert!(billed_help.contains("your own account owns"));
        assert!(billed_help.contains("billed to the employer"));
        assert!(billed_help.contains("leave this off"));
        assert_eq!(parts[2]["title"], "Billed to you");
        assert_eq!(
            parts[2]["summary"],
            "Additional usage billed to your account"
        );
        assert_eq!(entry["walk"]["added"], false);
        // Actions billing's walk says its token's permission feeds Copilot too.
        let billing_part = catalog_entry(&fresh, "actionsBilling")["walk"]["parts"][0].clone();
        let billing = said(&billing_part);
        assert!(billing_part["need"]
            .as_str()
            .unwrap()
            .contains("Administration: Read"));
        assert!(billing.contains("Administration: Read"));
        assert!(billing.contains("Copilot"));

        let settings = Settings {
            actions_billing_org: "example-org".into(),
            copilot_org_enabled: true,
            ..Settings::default()
        };
        let stored = StoredSecrets {
            actions_billing: StoredKey::Stored,
            ..StoredSecrets::default()
        };
        let vm = view_of(&settings, &[], &[], &stored, &facts());
        let parts = catalog_entry(&vm, "copilot")["walk"]["parts"].clone();
        assert_eq!(parts[0]["on"], true);
        assert!(parts[0]["summary"]
            .as_str()
            .unwrap()
            .contains("example-org"));
        assert_eq!(parts[1]["on"], false);
        let row = row_of(&vm, "copilot").expect("an org part on is a source");
        assert_eq!(row["status"]["text"], "Configured");
        assert_eq!(row["feeds"], "Organization");

        // Actions billing gone: the half is still on, and the row says why it
        // cannot be read.
        let vm = view_of(&settings, &[], &[], &none, &facts());
        let row = row_of(&vm, "copilot").expect("row");
        assert_eq!(row["status"]["text"], "Needs Actions billing");
        assert_eq!(row["status"]["attention"], true);

        // The personal token alone is a source too, and its row names which
        // of the two parts it feeds: the token cannot say.
        let stored = StoredSecrets {
            copilot_personal: StoredKey::Stored,
            ..StoredSecrets::default()
        };
        for (seat, billing, feeds) in [
            (true, false, "Personal"),
            (false, true, "Billed to you"),
            (true, true, "Personal \u{b7} Billed to you"),
            (false, false, "No part picked"),
        ] {
            let settings = Settings {
                copilot_username: "example-user".into(),
                copilot_seat_enabled: seat,
                copilot_personal_billing_enabled: billing,
                ..Settings::default()
            };
            let vm = view_of(&settings, &[], &[], &stored, &facts());
            let row = row_of(&vm, "copilot").expect("a stored token is a source");
            assert_eq!(row["feeds"], feeds);
            assert_eq!(row["status"]["text"], "Configured");
            let entry = catalog_entry(&vm, "copilot");
            assert_eq!(entry["walk"]["added"], true, "{feeds}");
            let parts = entry["walk"]["parts"].clone();
            assert_eq!(parts[1]["on"], seat, "{feeds}");
            assert_eq!(parts[2]["on"], billing, "{feeds}");
            assert_eq!(
                parts[2]["summary"],
                "Additional usage billed to example-user"
            );
        }

        // A flag on with no token is not a part on: the token is what reads.
        let settings = Settings {
            copilot_seat_enabled: true,
            copilot_personal_billing_enabled: true,
            ..Settings::default()
        };
        let vm = view_of(&settings, &[], &[], &none, &facts());
        assert!(row_of(&vm, "copilot").is_none());
        let entry = catalog_entry(&vm, "copilot");
        assert_eq!(entry["walk"]["added"], false);
        assert_eq!(entry["walk"]["parts"][1]["on"], false);
        assert_eq!(entry["walk"]["parts"][2]["on"], false);

        // A store that won't answer is one entry, whichever parts are on.
        let unread = StoredSecrets {
            copilot_personal: StoredKey::Unread,
            ..StoredSecrets::default()
        };
        let vm = view_of(&settings, &[], &[], &unread, &facts());
        let row = row_of(&vm, "copilot").expect("row");
        assert_eq!(row["feeds"], "Personal token not read");
    }

    /// The organization part is blocked, with the action to unblock it, only
    /// while Actions billing is known to be missing; an unreadable store is
    /// unknown, and `Requires` still refuses at Finish if it truly is.
    #[test]
    fn copilot_org_part_is_blocked_by_actions_billing_only_while_it_is_missing() {
        let org_of = |settings: &Settings, stored: &StoredSecrets| {
            let vm = view_of(settings, &[], &[], stored, &facts());
            catalog_entry(&vm, "copilot")["walk"]["parts"][0].clone()
        };
        let org_set = Settings {
            actions_billing_org: "example-org".into(),
            ..Settings::default()
        };
        let stored = |key| StoredSecrets {
            actions_billing: key,
            ..StoredSecrets::default()
        };
        for (settings, secrets, why) in [
            (Settings::default(), stored(StoredKey::Absent), "neither"),
            (
                Settings::default(),
                stored(StoredKey::Stored),
                "no organization",
            ),
            (org_set.clone(), stored(StoredKey::Absent), "no token"),
        ] {
            let org = org_of(&settings, &secrets);
            assert_eq!(org["blockedBy"]["kind"], "actionsBilling", "{why}");
            assert!(
                !org["blockedBy"]["label"].as_str().unwrap().is_empty(),
                "{why}"
            );
        }
        for key in [StoredKey::Stored, StoredKey::Unread] {
            let org = org_of(&org_set, &stored(key));
            assert!(org.get("blockedBy").is_none(), "{key:?} is not blocked");
        }
        let org = org_of(&Settings::default(), &stored(StoredKey::Unread));
        assert_eq!(
            org["blockedBy"]["kind"], "actionsBilling",
            "no organization"
        );
    }

    fn azure_view(settings: &Settings) -> Value {
        view_of(settings, &[], &[], &StoredSecrets::default(), &facts())
    }

    /// Azure Cost holds no credential, so a part exists exactly when its values
    /// are saved, and a fresh store has neither.
    #[test]
    fn azure_cost_has_two_parts_with_no_key_and_each_is_on_only_when_saved() {
        let fresh = azure_view(&Settings::default());
        assert!(row_of(&fresh, "azure").is_none(), "no source is built in");
        let entry = catalog_entry(&fresh, "azure");
        assert_eq!(part_ids(&entry), ["export", "budget"]);
        for part in entry["walk"]["parts"].as_array().unwrap() {
            assert_eq!(part["on"], false);
            assert!(
                part["secret"].is_null(),
                "the az CLI session signs each read"
            );
        }

        let saved = Settings {
            azure_storage_account: "acmestorage".into(),
            azure_cost_container: "cost-exports".into(),
            ..Settings::default()
        };
        let parts = catalog_entry(&azure_view(&saved), "azure")["walk"]["parts"].clone();
        assert_eq!(parts[0]["on"], true);
        assert_eq!(parts[1]["on"], false);
        assert_eq!(parts[1]["inputs"][0]["value"], "", "zero is no budget");
        let row = row_of(&azure_view(&saved), "azure").unwrap();
        assert_eq!(row["status"]["text"], "Uses Azure CLI");
        assert_eq!(row["status"]["attention"], false);
    }

    /// A token stored with the input beside it still empty is a row that names the
    /// empty input, in Rust's words, and still needs attention.
    #[test]
    fn a_token_without_its_org_slug_or_org_says_which_input_is_missing() {
        let sentry = StoredSecrets {
            sentry: StoredKey::Stored,
            ..StoredSecrets::default()
        };
        let vm = view_of(&Settings::default(), &[], &[], &sentry, &facts());
        let row = row_of(&vm, "sentry").expect("a stored token is a source");
        assert_eq!(row["status"]["text"], "Organization slug needed");
        assert_eq!(row["status"]["attention"], true);

        let billing = StoredSecrets {
            actions_billing: StoredKey::Stored,
            ..StoredSecrets::default()
        };
        let vm = view_of(&Settings::default(), &[], &[], &billing, &facts());
        let row = row_of(&vm, "actionsBilling").expect("a stored token is a source");
        assert_eq!(row["status"]["text"], "Organization needed");
        assert_eq!(row["status"]["attention"], true);
    }

    /// A budget with no export to read, or half an export, is a source that
    /// exists and is not finished: its row says so.
    #[test]
    fn a_budget_alone_or_half_an_export_is_a_row_that_needs_attention() {
        for settings in [
            Settings {
                azure_monthly_budget_usd: 100.0,
                ..Settings::default()
            },
            Settings {
                azure_storage_account: "acmestorage".into(),
                ..Settings::default()
            },
        ] {
            let vm = azure_view(&settings);
            let row = row_of(&vm, "azure").expect("saved values are a source");
            assert_eq!(row["status"]["text"], "Cost export needed");
            assert_eq!(row["status"]["attention"], true);
        }
        let budget_only = catalog_entry(
            &azure_view(&Settings {
                azure_monthly_budget_usd: 100.0,
                ..Settings::default()
            }),
            "azure",
        );
        assert_eq!(budget_only["walk"]["parts"][1]["on"], true);
        assert_eq!(budget_only["walk"]["parts"][1]["inputs"][0]["value"], "100");
        assert_eq!(budget_only["walk"]["parts"][0]["on"], false);
    }

    /// No source is built in: a new store has none, and each one is in Add
    /// source like any other.
    #[test]
    fn every_source_is_added_from_the_catalog() {
        let vm = empty_view();
        assert!(vm["connections"].get("automaticHeading").is_none());
        for kind in ["local", "anthropic", "openai", "services"] {
            assert!(row_of(&vm, kind).is_none(), "{kind}");
            catalog_entry(&vm, kind);
        }
    }

    fn this_machine_view(monitoring: bool, paused: bool) -> Value {
        let settings = Settings {
            local_monitoring_enabled: monitoring,
            local_source_paused: paused,
            ..Settings::default()
        };
        view_of(&settings, &[], &[], &StoredSecrets::default(), &facts())
    }

    /// #873: a paused This machine is a row that stays, in the words a paused
    /// host's row uses, and its editor is handed the toggle's state and help.
    #[test]
    fn a_paused_this_machine_is_a_row_reading_paused_and_not_enabled() {
        let vm = this_machine_view(false, true);
        let row = row_of(&vm, "local").expect("paused is still added");
        assert_eq!(row["status"]["text"], "Paused");
        assert_eq!(row["status"]["attention"], false);
        assert_eq!(row["enabled"], false);
        assert_eq!(row["help"], local_help());

        let on = row_of(&this_machine_view(true, false), "local").unwrap();
        assert_eq!(on["status"]["text"], "Configured");
        assert_eq!(on["enabled"], true);
        assert_eq!(
            on["help"],
            local_entry(&Settings::default(), &[])["walk"]["parts"][0]["help"]
        );
    }

    #[test]
    fn a_paused_this_machine_is_still_added_in_the_steps_and_removal_names_the_toggle() {
        let paused = catalog_entry(&this_machine_view(false, true), "local");
        assert_eq!(paused["walk"]["added"], true);
        assert_eq!(paused["walk"]["parts"][0]["on"], false);
        let help = paused["walk"]["removeHelp"].as_str().unwrap();
        assert!(help.contains(MONITOR_LABEL), "{help}");
        assert!(help.contains("hidden volumes"), "{help}");
        assert!(help.contains("alert override"), "{help}");
        let fresh = catalog_entry(&empty_view(), "local");
        assert_eq!(fresh["walk"]["added"], false);
    }

    /// The steps follow what the operator picks, and each vendor offers only
    /// what it has.
    #[test]
    fn each_source_offers_its_own_parts_to_pick_from() {
        let vm = empty_view();
        assert_eq!(
            part_ids(&catalog_entry(&vm, "anthropic")),
            ["api", "subscription", "local"]
        );
        assert_eq!(
            part_ids(&catalog_entry(&vm, "openai")),
            ["api", "subscription"]
        );
        assert_eq!(part_ids(&catalog_entry(&vm, "local")), ["local"]);
        assert_eq!(part_ids(&catalog_entry(&vm, "services")), ["services"]);
    }

    #[test]
    fn a_source_with_any_part_on_is_an_ordinary_row_naming_those_parts() {
        let settings = Settings {
            claude_plan_usage_enabled: true,
            ..Settings::default()
        };
        let vm = view_of(&settings, &[], &[], &StoredSecrets::default(), &facts());
        let row = row_of(&vm, "anthropic").expect("a row");
        assert_eq!(row["feeds"], "Plan limits");
        assert_eq!(row["status"]["text"], "Configured");
        assert!(row["entityId"].is_null());
        assert!(row_of(&vm, "openai").is_none());

        let settings = Settings {
            claude_plan_usage_enabled: true,
            claude_local_logs_enabled: true,
            ..Settings::default()
        };
        let stored = StoredSecrets {
            anthropic_admin: StoredKey::Stored,
            openai_admin: StoredKey::Stored,
            ..StoredSecrets::default()
        };
        let vm = view_of(&settings, &[], &[], &stored, &facts());
        assert_eq!(
            row_of(&vm, "anthropic").unwrap()["feeds"],
            "API key \u{b7} Plan limits \u{b7} Local usage"
        );
        assert_eq!(row_of(&vm, "openai").unwrap()["feeds"], "API key");
    }

    #[test]
    fn this_machine_and_service_health_are_rows_once_added() {
        let settings = Settings {
            local_monitoring_enabled: true,
            service_health_enabled: true,
            ..Settings::default()
        };
        let vm = view_of(&settings, &[], &[], &StoredSecrets::default(), &facts());
        assert_eq!(row_of(&vm, "local").unwrap()["title"], "This machine");
        assert_eq!(row_of(&vm, "services").unwrap()["title"], "Service health");
    }

    /// A store that won't answer is not "no key". A source whose one part is
    /// the key stays a row that says so, and its key step stays ticked, so
    /// Finish leaves the key alone rather than being refused for removing it.
    #[test]
    fn an_admin_key_the_store_would_not_read_keeps_its_row_and_its_tick() {
        let stored = StoredSecrets {
            anthropic_admin: StoredKey::Unread,
            ..StoredSecrets::default()
        };
        let vm = view_of(&Settings::default(), &[], &[], &stored, &facts());

        let row = row_of(&vm, "anthropic").expect("the row stays");
        assert_eq!(row["feeds"], "API key not read");
        assert_eq!(row["status"]["attention"], true);
        assert!(row_of(&vm, "openai").is_none(), "an observed absence");

        let part = &catalog_entry(&vm, "anthropic")["walk"]["parts"][0];
        assert_eq!(part["on"], true);
        assert_eq!(part["secret"]["stored"], true);
        assert!(part["secret"]["storedLabel"]
            .as_str()
            .unwrap()
            .contains("credential store"));
    }

    /// The steps the catalog draws and the save table that applies them are two
    /// lists, and a part or input in one and not the other is a step whose
    /// Finish drops what was typed, or a save that waits for a step never drawn.
    #[test]
    fn every_walk_in_the_catalog_matches_its_row_in_the_save_table() {
        let vm = empty_view();
        for spec in &store::source_save::SOURCES {
            let entry = catalog_entry(&vm, spec.kind);
            let wanted: Vec<_> = spec.parts.iter().map(|part| part.id).collect();
            assert_eq!(part_ids(&entry), wanted, "{}", spec.kind);
            for (drawn, part) in entry["walk"]["parts"]
                .as_array()
                .unwrap()
                .iter()
                .zip(spec.parts)
            {
                let inputs: Vec<_> = drawn["inputs"]
                    .as_array()
                    .map(|inputs| {
                        inputs
                            .iter()
                            .map(|i| {
                                (
                                    i["id"].as_str().unwrap(),
                                    i["number"].as_bool().unwrap(),
                                    i["advanced"].as_bool().unwrap(),
                                    i["required"].as_str(),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let saved: Vec<_> = part
                    .inputs
                    .iter()
                    .map(|input| (input.id, input.number, input.advanced, input.required))
                    .collect();
                assert_eq!(inputs, saved, "{} {}", spec.kind, part.id);
                if let Some(key) = &part.key {
                    assert_eq!(
                        drawn["secret"]["missing"].as_str(),
                        (!key.optional).then_some(key.missing),
                        "{} {}",
                        spec.kind,
                        part.id
                    );
                }
                assert_eq!(
                    !drawn["secret"].is_null(),
                    part.key.is_some(),
                    "{} {}",
                    spec.kind,
                    part.id
                );
            }
        }
    }

    /// An existing account's steps are built apart from the catalog's, so the
    /// sentences Next refuses with are pinned on them too: without
    /// `secret.missing` a blank key passes Next, and without the name's
    /// `required` the early Finish is offered with a blank name.
    #[test]
    fn an_existing_accounts_walk_carries_the_save_tables_sentences() {
        let spec = store::source_save::spec("account").expect("the account source");
        for key in [StoredKey::Absent, StoredKey::Stored] {
            let walk = account_walk(Some(&account("work")), key, None, &[]);
            let token = &walk["parts"][0];
            assert_eq!(
                token["secret"]["missing"].as_str(),
                spec.parts[0].key.as_ref().map(|key| key.missing)
            );
            assert_eq!(
                token["inputs"][0]["required"].as_str(),
                Some(store::accounts::NAME_REQUIRED)
            );
            assert_eq!(
                token["inputs"][0]["required"].as_str(),
                spec.parts[0].inputs[0].required
            );
            assert!(walk["parts"][1]["inputs"][0]["required"].is_null());
        }
    }

    /// The status every row shows for a store that would not answer, from one
    /// definition.
    #[test]
    fn every_key_the_store_would_not_read_paints_the_one_not_read_status() {
        assert_eq!(row_status_not_read(), row_status("Not read", true));
        let stored = StoredSecrets {
            neon: StoredKey::Unread,
            sentry: StoredKey::Unread,
            vercel: StoredKey::Unread,
            anthropic_admin: StoredKey::Unread,
            openai_admin: StoredKey::Unread,
            ..StoredSecrets::default()
        };
        let (settings, hosts, repos, _) = sample();
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        for kind in ["neon", "sentry", "vercel", "anthropic", "openai"] {
            let row = vm["connections"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["kind"] == kind)
                .unwrap_or_else(|| panic!("{kind} must stay a row"));
            assert_eq!(row["status"], row_status_not_read(), "{kind}");
        }
    }

    /// A host's Sources row: stored is Configured, a store that would not
    /// answer is Not read (never "Token needed"), absent is Token needed.
    #[test]
    fn a_hosts_sources_row_does_not_call_an_unread_token_missing() {
        let stored_host = Host::new("lab-a", "100.64.0.1");
        let unread_host = Host::new("lab-b", "100.64.0.2");
        let absent_host = Host::new("lab-c", "100.64.0.3");
        let hosts = [
            stored_host.clone(),
            unread_host.clone(),
            absent_host.clone(),
        ];
        let stored = StoredSecrets {
            hosts: [stored_host.id].into_iter().collect(),
            hosts_unread: [unread_host.id].into_iter().collect(),
            ..StoredSecrets::default()
        };
        let (settings, _, repos, _) = sample();
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        let status = |host: &Host| {
            vm["connections"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == json!(format!("host:{}", host.id)))
                .unwrap_or_else(|| panic!("{} must be a row", host.name))["status"]
                .clone()
        };
        assert_eq!(status(&stored_host), row_status("Configured", false));
        assert_eq!(status(&unread_host), row_status_not_read());
        assert_eq!(status(&absent_host), row_status("Token needed", true));
    }

    /// An unread bearer token is neither "a token is stored" nor "no token" on
    /// the gateway step: it says the store did not answer, and that leaving the
    /// field empty keeps whatever it holds.
    #[test]
    fn openclaws_token_field_claims_neither_a_token_nor_its_absence_when_unread() {
        let (settings, hosts, repos, _) = sample();
        let secret = |key: StoredKey| {
            let stored = StoredSecrets {
                openclaw: key,
                ..StoredSecrets::default()
            };
            let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
            walk_part_of(&vm, "openclaw", "gateway")["secret"].clone()
        };
        let unread = secret(StoredKey::Unread);
        assert!(unread["storedLabel"]
            .as_str()
            .is_some_and(|label| label.contains("didn\u{2019}t answer")));
        let stored = secret(StoredKey::Stored);
        assert_eq!(stored["stored"], json!(true));
        assert_eq!(
            stored["storedLabel"],
            json!("A token is stored. Leave this empty to keep it.")
        );
        assert_eq!(secret(StoredKey::Absent)["stored"], json!(false));
    }

    /// OpenClaw is on the steps (#867): one `gateway` part with a required URL
    /// and an optional bearer token, a tile offer, and the requirement on the
    /// part's own help (above the URL field) rather than on the token's.
    #[test]
    fn openclaw_has_steps_with_a_required_url_an_optional_token_and_the_requirement_on_the_part() {
        let (mut settings, hosts, repos, stored) = sample();
        settings.openclaw_gateway_url = "ws://gateway.invalid".into();
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        let entry = catalog_entry(&vm, "openclaw");
        assert_eq!(part_ids(&entry), ["gateway"]);
        assert_eq!(
            entry["walk"]["tile"]["source"],
            json!("openclawAgents"),
            "it offers the OpenClaw tile"
        );
        assert_eq!(
            entry["walk"]["tile"]["label"],
            json!("Add an OpenClaw tile")
        );
        assert_eq!(entry["walk"]["checkable"], json!(false));
        let part = &entry["walk"]["parts"][0];
        let inputs = part["inputs"].as_array().unwrap();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0]["id"], json!("gatewayUrl"));
        assert_eq!(
            inputs[0]["required"],
            json!("Enter the gateway\u{2019}s ws:// or wss:// address."),
            "the URL's refusal is the save table's own sentence"
        );
        assert!(part["secret"].is_object(), "the bearer token is asked");
        assert!(
            part["secret"]["missing"].is_null(),
            "an optional token has no sentence refusing its absence"
        );
        assert!(part["help"]
            .as_str()
            .is_some_and(|help| help.contains("controlUi.allowedOrigins")));
        assert!(part["secret"]["help"]
            .as_str()
            .is_some_and(|help| !help.contains("allowedOrigins") && !help.contains("pairing")));
        assert!(part["secret"]["help"]
            .as_str()
            .is_some_and(|help| help.contains("A blank field keeps the saved token")));
        // The same steps open from a configured source's row.
        let row = row_of(&vm, "openclaw").expect("a saved URL is a row");
        assert_eq!(row["kind"], json!("openclaw"));
        assert_eq!(part["on"], json!(true));
        assert_eq!(
            part["inputs"][0]["value"],
            json!(settings.openclaw_gateway_url)
        );
    }

    /// The Forget control and the reuse warning are Rust's words, and the steps
    /// show them only while `secret.stored` says a token is there (#911).
    #[test]
    fn openclaws_forget_control_and_reuse_warning_are_rusts_words_beside_the_stored_badge() {
        let (settings, hosts, repos, mut stored) = sample();
        for (key, there) in [(StoredKey::Absent, false), (StoredKey::Stored, true)] {
            stored.openclaw = key;
            let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
            let secret = walk_part_of(&vm, "openclaw", "gateway")["secret"].clone();
            assert_eq!(secret["stored"], json!(there));
            assert_eq!(secret["forget"]["label"], json!("Forget the saved token"));
            assert_eq!(
                secret["reuse"]["warning"],
                json!(store::source_save::OPENCLAW_REUSE_WARNING)
            );
            assert_eq!(
                secret["reuse"]["label"],
                json!(store::source_save::OPENCLAW_REUSE_LABEL)
            );
        }
    }

    /// With no gateway URL saved, the bearer token alone keeps OpenClaw's row;
    /// a store that won't answer must not read as "no token".
    #[test]
    fn openclaw_with_an_unreadable_keychain_and_no_url_reads_not_read() {
        let (mut settings, hosts, repos, mut stored) = sample();
        settings.openclaw_gateway_url.clear();
        let row_of = |stored: &StoredSecrets| {
            view_of(&settings, &hosts, &repos, stored, &facts())["connections"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["kind"] == "openclaw")
                .cloned()
        };
        stored.openclaw = StoredKey::Absent;
        assert!(row_of(&stored).is_none(), "no URL and no token is no row");
        stored.openclaw = StoredKey::Unread;
        let row = row_of(&stored).expect("an unread token may be there");
        assert_eq!(row["status"], row_status_not_read());
        stored.openclaw = StoredKey::Stored;
        let row = row_of(&stored).expect("a stored token keeps the row");
        assert_ne!(row["status"], row_status_not_read());
    }

    #[test]
    fn sentry_with_an_unreadable_keychain_stays_a_row_even_with_no_slug() {
        let (mut settings, hosts, repos, mut stored) = sample();
        settings.sentry_org_slug.clear();
        stored.sentry = StoredKey::Unread;
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        let row = vm["connections"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == "sentry")
            .expect("a store that won't answer says nothing about whether Sentry exists");
        assert_eq!(row["status"]["text"], "Not read");
        assert_eq!(row["status"]["attention"], true);

        let part = &catalog_entry(&vm, "sentry")["walk"]["parts"][0];
        assert_eq!(part["on"], true, "an unticked part would remove a key");
        assert_eq!(part["secret"]["stored"], true);
        assert!(part["secret"]["storedLabel"]
            .as_str()
            .unwrap()
            .contains("didn\u{2019}t answer"));
    }

    /// Sentry is two parts over one token and one slug, each with its own tile;
    /// a store written before the parts keeps both on, and a Sentry that was
    /// never set up shows neither on.
    #[test]
    fn sentry_is_two_parts_over_one_token_that_read_back_what_is_on() {
        let (mut settings, hosts, repos, stored) = sample();
        settings.sentry_crons_enabled = false;
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        let walk = &catalog_entry(&vm, "sentry")["walk"];
        assert_eq!(walk["parts"][0]["id"], "usage");
        assert_eq!(walk["parts"][1]["id"], "crons");
        assert_eq!(walk["parts"][0]["on"], true);
        assert_eq!(walk["parts"][1]["on"], false);
        assert_eq!(walk["parts"][0]["tile"]["source"], "usage");
        assert_eq!(walk["parts"][1]["tile"]["source"], "sentryCrons");
        assert_eq!(walk["parts"][1]["tile"]["present"], false);
        let row = vm["connections"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == "sentry")
            .unwrap();
        assert_eq!(row["feeds"], "Usage");

        let fresh = Settings {
            sentry_usage_enabled: true,
            sentry_crons_enabled: true,
            ..Settings::default()
        };
        let vm = view_of(&fresh, &hosts, &repos, &StoredSecrets::default(), &facts());
        assert!(vm["connections"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["kind"] != "sentry"));
        let walk = &catalog_entry(&vm, "sentry")["walk"];
        assert_eq!(walk["parts"][0]["on"], false);
        assert_eq!(walk["parts"][1]["on"], false);
    }

    /// A stored token (or slug) with both parts off is still an added source: its
    /// steps must offer Remove, which they only do for one that is added.
    #[test]
    fn a_sentry_token_with_both_parts_off_is_still_an_added_source() {
        let off = Settings::default();
        for (key, slug, added) in [
            (StoredKey::Stored, "", true),
            (StoredKey::Unread, "", true),
            (StoredKey::Absent, "acme", true),
            (StoredKey::Absent, "", false),
        ] {
            let settings = Settings {
                sentry_org_slug: slug.into(),
                ..off.clone()
            };
            let stored = StoredSecrets {
                sentry: key,
                ..StoredSecrets::default()
            };
            let vm = view_of(&settings, &[], &[], &stored, &facts());
            let walk = &catalog_entry(&vm, "sentry")["walk"];
            assert_eq!(walk["added"], added, "{key:?} {slug:?}");
            assert_eq!(walk["parts"][0]["on"], false);
            assert_eq!(walk["parts"][1]["on"], false);
        }
        // Neon's and Vercel's walks carry no such field: the steps read their one
        // part, as before.
        let vm = view_of(&off, &[], &[], &StoredSecrets::default(), &facts());
        assert!(catalog_entry(&vm, "neon")["walk"]["added"].is_null());
        assert!(catalog_entry(&vm, "vercel")["walk"]["added"].is_null());
    }

    /// A keychain that won't answer is not "no key": the source stays added,
    /// the step says it didn't answer, and Finish needs no typed key.
    #[test]
    fn neon_and_vercel_with_an_unreadable_keychain_keep_the_source_and_its_key() {
        let stored = StoredSecrets {
            neon: StoredKey::Unread,
            vercel: StoredKey::Unread,
            ..StoredSecrets::default()
        };
        let vm = view_of(&Settings::default(), &[], &[], &stored, &facts());
        for kind in ["neon", "vercel"] {
            let part = &catalog_entry(&vm, kind)["walk"]["parts"][0];
            assert_eq!(part["on"], true, "{kind}");
            assert_eq!(part["secret"]["stored"], true, "{kind}");
            assert!(
                part["secret"]["storedLabel"]
                    .as_str()
                    .unwrap()
                    .contains("didn\u{2019}t answer"),
                "{kind}"
            );
            let row = row_of(&vm, kind).unwrap_or_else(|| panic!("{kind} stays a row"));
            assert_eq!(row["status"]["text"], "Not read", "{kind}");
            assert_eq!(row["status"]["attention"], true, "{kind}");
        }
    }

    /// Neon and Vercel are one part each, so their steps skip the question; the
    /// current organization or team, and whether a key exists, read back.
    #[test]
    fn neon_and_vercel_read_back_their_ids_and_only_whether_a_key_exists() {
        let settings = Settings {
            neon_org_id: "org-1".into(),
            neon_usd_per_cu_hour: 0.106,
            vercel_team_id: "team_1".into(),
            ..Settings::default()
        };
        let stored = StoredSecrets {
            neon: StoredKey::Stored,
            ..StoredSecrets::default()
        };
        let vm = view_of(&settings, &[], &[], &stored, &facts());
        let neon = &catalog_entry(&vm, "neon")["walk"]["parts"][0];
        assert_eq!(neon["on"], true);
        assert_eq!(neon["secret"]["stored"], true);
        assert_eq!(neon["inputs"][0]["value"], "org-1");
        assert_eq!(neon["inputs"][1]["value"], "0.106");
        assert_eq!(neon["inputs"][2]["value"], "");
        let vercel = &catalog_entry(&vm, "vercel")["walk"]["parts"][0];
        assert_eq!(vercel["on"], true, "a team with no token is half made");
        assert_eq!(vercel["secret"]["stored"], false);
        assert_eq!(vercel["inputs"][0]["value"], "team_1");
        assert_eq!(
            catalog_entry(&vm, "neon")["walk"]["tile"]["label"],
            "Add a Usage tile"
        );

        let vm = empty_view();
        for kind in ["neon", "vercel"] {
            let part = &catalog_entry(&vm, kind)["walk"]["parts"][0];
            assert_eq!(part["on"], false, "{kind}");
            assert_eq!(part["secret"]["stored"], false, "{kind}");
        }
    }

    /// Reopening a source shows what it has, without showing the key.
    #[test]
    fn a_walk_reads_back_the_current_choices_and_only_whether_a_key_exists() {
        let settings = Settings {
            claude_plan_usage_enabled: true,
            ..Settings::default()
        };
        let stored = StoredSecrets {
            anthropic_admin: StoredKey::Stored,
            ..StoredSecrets::default()
        };
        let vm = view_of(&settings, &[], &[], &stored, &facts());
        let entry = catalog_entry(&vm, "anthropic");
        let parts = entry["walk"]["parts"].as_array().unwrap();
        assert_eq!(parts[0]["on"], true);
        assert_eq!(parts[0]["secret"]["stored"], true);
        assert_eq!(parts[1]["on"], true);
        assert_eq!(
            parts[1]["status"],
            "On. Reads Claude Code's sign-in every 15 minutes."
        );
        assert_eq!(parts[2]["on"], false);
    }

    /// The likely mistake is an ordinary API key, so the step says which kind.
    #[test]
    fn the_key_step_names_the_kind_of_key_it_needs() {
        let vm = empty_view();
        for kind in ["anthropic", "openai"] {
            let entry = catalog_entry(&vm, kind);
            let part = &entry["walk"]["parts"][0];
            let help = format!(
                "{} {}",
                part["need"].as_str().unwrap(),
                part["help"].as_str().unwrap()
            );
            assert!(
                part["need"].as_str().unwrap().contains("Admin API key"),
                "{kind}"
            );
            assert!(help.contains("Admin API key"), "{kind}: {help}");
            assert!(help.contains("ordinary API key"), "{kind}: {help}");
        }
    }

    /// Each step leads with one line, its requirement (#826): a part that asks
    /// for a credential or has a prerequisite carries a `need` of one short
    /// sentence, `help` does not say it again, and a part with neither has no
    /// `need` key at all.
    #[test]
    fn every_step_with_a_credential_or_prerequisite_leads_with_one_line() {
        let vm = empty_view();
        // The parts that ask for nothing and need nothing: absent, not empty.
        let needless = [
            ("local", "local"),
            ("services", "services"),
            ("anthropic", "local"),
            ("azure", "budget"),
        ];
        let mut seen = 0;
        for entry in vm["connections"]["catalog"].as_array().unwrap() {
            let kind = entry["kind"].as_str().unwrap();
            for part in entry["walk"]["parts"].as_array().into_iter().flatten() {
                let id = part["id"].as_str().unwrap();
                let at = format!("{kind}/{id}");
                if needless.contains(&(kind, id)) {
                    assert!(part.get("need").is_none(), "{at} has a need");
                    assert!(part["secret"].is_null(), "{at}");
                    continue;
                }
                let need = part["need"]
                    .as_str()
                    .unwrap_or_else(|| panic!("{at} has no need"));
                assert!(!need.is_empty(), "{at}");
                assert!(need.ends_with('.'), "{at}: {need}");
                assert!(
                    !need.contains(". "),
                    "{at} is more than one sentence: {need}"
                );
                assert!(need.split_whitespace().count() <= 30, "{at}: {need}");
                assert!(
                    !part["help"].as_str().unwrap().contains(need),
                    "{at} says its need twice"
                );
                seen += 1;
            }
        }
        // Every part but the four above, so a new part cannot skip the rule.
        assert_eq!(seen, 17);
    }

    fn tile(id: &str, title: &str, source: &str) -> OverviewTile {
        OverviewTile {
            id: id.to_owned(),
            title: title.to_owned(),
            source: source.to_owned(),
            hidden: false,
        }
    }

    /// The Sources payload for `settings`, `accounts` and `stored`, with `tiles`
    /// on the overview.
    fn view_with_tiles(
        settings: &Settings,
        accounts: &[VendorAccount],
        stored: &StoredSecrets,
        tiles: &[OverviewTile],
    ) -> Value {
        view(
            StoreSections {
                tiles,
                accounts,
                ..sections(settings, &[], &[])
            },
            stored,
            &facts(),
            CrashFacts::default(),
            no_updates(),
        )
    }

    /// #834: a removal names the tiles only this source feeds, in Rust's words.
    #[test]
    fn a_walk_names_the_tiles_a_removal_could_take_and_says_so_in_rusts_words() {
        let tiles = [tile("added-usage-1", "Usage", "usage")];
        let vm = view_with_tiles(&Settings::default(), &[], &StoredSecrets::default(), &tiles);
        let labels = &vm["connections"]["walkLabels"];
        assert_eq!(labels["removeHelp"], "This removes the source.");
        assert_eq!(labels["removeTiles"], "Also remove {tiles}");
        assert_eq!(labels["removeTilesJoin"], " and ");
        let walk = catalog_entry(&vm, "neon")["walk"].clone();
        assert_eq!(
            walk["removeTiles"],
            json!([{
                "id": "added-usage-1", "title": "Usage", "source": "usage",
                "noun": "the Usage tile",
            }])
        );
        assert!(walk["removeKeeps"].is_null());
        // Sentry's parts feed two tile sources, and only the one that exists is named.
        let sentry = catalog_entry(&vm, "sentry")["walk"].clone();
        assert_eq!(sentry["removeTiles"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_walk_lists_no_candidate_when_no_tile_exists_and_says_why() {
        let vm = view_with_tiles(
            &Settings::default(),
            &[],
            &StoredSecrets::default(),
            &[tile("overview-hosts", "Machines", "hosts")],
        );
        let walk = catalog_entry(&vm, "neon")["walk"].clone();
        assert_eq!(walk["removeTiles"], json!([]));
        assert_eq!(walk["removeKeeps"], "It has no tile on the overview.");
    }

    #[test]
    fn a_tile_another_source_still_feeds_is_not_offered_and_the_step_says_it_stays() {
        let settings = Settings {
            vercel_team_id: "team_x".to_owned(),
            ..Settings::default()
        };
        let vm = view_with_tiles(
            &settings,
            &[],
            &StoredSecrets::default(),
            &[tile("added-usage-1", "Usage", "usage")],
        );
        // Vercel is set up and feeds Usage, so Neon's removal leaves it alone.
        let walk = catalog_entry(&vm, "neon")["walk"].clone();
        assert_eq!(walk["removeTiles"], json!([]));
        assert_eq!(
            walk["removeKeeps"],
            "Its tile stays on the overview, because another source still feeds it."
        );
        // Vercel is the last one feeding it, so its removal offers the tile.
        let vercel = catalog_entry(&vm, "vercel")["walk"].clone();
        assert_eq!(vercel["removeTiles"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn an_account_row_offers_the_tiles_only_when_it_is_the_last_account() {
        let work = VendorAccount::new(VendorKind::GitHub, "work", "vendor-work");
        let personal = VendorAccount::new(VendorKind::GitHub, "personal", "vendor-personal");
        let tiles = [
            tile("overview-ghWorkflows", "GitHub Repos", "ghWorkflows"),
            tile("overview-ghRunners", "GitHub Runners", "ghRunners"),
        ];
        let stored = StoredSecrets::default();
        let vm = view_with_tiles(
            &Settings::default(),
            &[work.clone(), personal.clone()],
            &stored,
            &tiles,
        );
        for row in vm["connections"]["rows"].as_array().unwrap() {
            assert_eq!(row["walk"]["removeTiles"], json!([]), "{}", row["id"]);
            assert_eq!(
                row["walk"]["removeKeeps"],
                "Its tiles stay on the overview, because another source still feeds them.",
                "two tiles stay, so the sentence is plural"
            );
        }
        let vm = view_with_tiles(&Settings::default(), &[work], &stored, &tiles);
        let row = row_of(&vm, "account").unwrap();
        let ids: Vec<_> = row["walk"]["removeTiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tile| tile["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["overview-ghWorkflows", "overview-ghRunners"]);
    }

    /// One definition of "set up": the save's answer and the Sources list's row
    /// agree for every source, over states that each switch one thing on.
    #[test]
    fn the_save_and_the_sources_list_agree_on_which_sources_are_set_up() {
        let on = |edit: fn(&mut Settings)| {
            let mut settings = Settings::default();
            edit(&mut settings);
            (settings, StoredSecrets::default())
        };
        let keyed = |edit: fn(&mut StoredSecrets)| {
            let mut stored = StoredSecrets::default();
            edit(&mut stored);
            (Settings::default(), stored)
        };
        let states: Vec<(Settings, StoredSecrets)> = vec![
            (Settings::default(), StoredSecrets::default()),
            on(|s| s.claude_plan_usage_enabled = true),
            on(|s| s.claude_local_logs_enabled = true),
            on(|s| s.codex_plan_usage_enabled = true),
            on(|s| s.copilot_org_enabled = true),
            on(|s| s.local_monitoring_enabled = true),
            on(|s| s.service_health_enabled = true),
            on(|s| s.neon_org_id = "org".to_owned()),
            on(|s| s.vercel_team_id = "team".to_owned()),
            on(|s| s.sentry_org_slug = "acme".to_owned()),
            on(|s| s.azure_storage_account = "sa".to_owned()),
            on(|s| s.azure_cost_container = "c".to_owned()),
            on(|s| s.azure_monthly_budget_usd = 10.0),
            on(|s| s.actions_billing_org = "acme".to_owned()),
            keyed(|k| k.neon = StoredKey::Stored),
            keyed(|k| k.sentry = StoredKey::Unread),
            keyed(|k| k.vercel = StoredKey::Stored),
            keyed(|k| k.actions_billing = StoredKey::Stored),
            keyed(|k| k.anthropic_admin = StoredKey::Stored),
            keyed(|k| k.openai_admin = StoredKey::Unread),
            keyed(|k| k.copilot_personal = StoredKey::Stored),
        ];
        let accounts = [VendorAccount::new(
            VendorKind::GitHub,
            "work",
            "vendor-work",
        )];
        for (settings, stored) in &states {
            for accounts in [&[][..], &accounts[..]] {
                let vm = view_with_tiles(settings, accounts, stored, &[]);
                let there = |key: SecretKey| stored_there(stored, key);
                let facts = store::source_save::FeedFacts {
                    settings,
                    accounts,
                    hosts: &[],
                    vendors: &[],
                    there: &there,
                };
                for spec in &store::source_save::SOURCES {
                    assert_eq!(
                        store::source_save::source_added(spec.kind, &facts, None),
                        row_of(&vm, spec.kind).is_some(),
                        "{}",
                        spec.kind
                    );
                }
            }
        }
    }

    /// Ready offers a tile only for a source that has none on the overview.
    #[test]
    fn a_walk_offers_a_tile_unless_one_exists() {
        let vm = empty_view();
        // Both vendors feed the one AI Usage tile, so both offer that tile.
        for kind in ["anthropic", "openai"] {
            let tile = catalog_entry(&vm, kind)["walk"]["tile"].clone();
            assert_eq!(tile["source"], "aiUsage", "{kind}");
            assert_eq!(tile["label"], "Add an AI Usage tile", "{kind}");
            assert_eq!(tile["present"], false, "{kind}");
        }
        let local = catalog_entry(&vm, "local")["walk"]["tile"].clone();
        assert_eq!(local["source"], "hosts");
        assert_eq!(local["label"], "Add a Machines tile");

        let settings = Settings::default();
        let tiles = [tile("overview-aiUsage", "AI Usage", "aiUsage")];
        let vm = view(
            StoreSections {
                tiles: &tiles,
                ..sections(&settings, &[], &[])
            },
            &StoredSecrets::default(),
            &facts(),
            CrashFacts::default(),
            no_updates(),
        );
        // One AI Usage tile satisfies both vendors: adding the second source
        // never offers a second tile.
        for kind in ["anthropic", "openai"] {
            assert_eq!(
                catalog_entry(&vm, kind)["walk"]["tile"]["present"],
                true,
                "{kind}"
            );
        }
    }

    /// The help says what is read, that nothing is stored or refreshed, and
    /// that the endpoint is not a documented one.
    #[test]
    fn plan_limit_help_names_the_source_and_what_is_never_done_with_it() {
        let vm = view_of(
            &Settings::default(),
            &[],
            &[],
            &StoredSecrets::default(),
            &facts(),
        );
        let help = |kind: &str| -> String {
            let part = &catalog_entry(&vm, kind)["walk"]["parts"][1];
            // The consent leads the step, so it is in `need`, never behind the details.
            let need = part["need"].as_str().unwrap();
            for needle in [
                "on each poll",
                "one read-only request",
                "never stores, refreshes or changes",
            ] {
                assert!(need.contains(needle), "{kind}: {needle}: {need}");
            }
            format!("{need} {}", part["help"].as_str().unwrap())
        };
        let claude = help("anthropic");
        for needle in [
            "Claude Code-credentials",
            ".credentials.json",
            "never stores",
            "undocumented",
        ] {
            assert!(claude.contains(needle), "{needle}: {claude}");
        }
        let codex = help("openai");
        for needle in [
            "auth.json",
            "CODEX_HOME",
            "never stores",
            "keyring",
            "undocumented",
        ] {
            assert!(codex.contains(needle), "{needle}: {codex}");
        }
    }

    #[test]
    fn the_general_tab_shows_the_stored_values_and_the_offered_choices() {
        let (settings, hosts, repos, stored) = sample();
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        let general = &vm["general"];
        // The shared Refresh Interval is gone from Preferences (#615): each
        // source's cadence is in its tile's Configure, and this says so.
        assert!(general["refreshInterval"].is_null());
        assert!(general["cadenceNote"].is_null());
        assert_eq!(
            general["cadences"]["rows"].as_array().map(Vec::len),
            Some(store::settings::PanelInterval::ALL.len())
        );
        // CPU core rows and Row spacing left Preferences for each tile's
        // Configure (#647); nothing here may offer them, or it would write a
        // setting nothing reads.
        for gone in ["coreRowSpan", "rowGapPx", "hostOverflow", "saveLabel"] {
            assert!(general[gone].is_null(), "{gone} is a tile setting now");
        }
        assert!(vm["layout"].is_null(), "the Full view layout tab is gone");
    }

    // MARK: - crash reporting

    /// The General tab's crash section, for one combination of stored toggle
    /// and live facts.
    fn crash_section(enabled: bool, crash: CrashFacts) -> Value {
        let settings = Settings {
            crash_reporting_enabled: enabled,
            ..Settings::default()
        };
        view(
            sections(&settings, &[], &[]),
            &StoredSecrets::default(),
            &facts(),
            crash,
            no_updates(),
        )["general"]["crashReporting"]
            .clone()
    }

    #[test]
    fn crash_reporting_renders_off_on_a_default_store() {
        // The acceptance item as the operator meets it: a store nobody has
        // touched shows the box unticked and says nothing is sent.
        let section = crash_section(false, CrashFacts::default());
        assert_eq!(section["value"], false);
        assert_eq!(section["status"], "Off. Nothing is sent.");
        // And a DSN in the build changes none of that. The DSN is not consent.
        let with_dsn = crash_section(
            false,
            CrashFacts {
                build_has_dsn: true,
                ..CrashFacts::default()
            },
        );
        assert_eq!(with_dsn["value"], false);
        assert_eq!(with_dsn["status"], "Off. Nothing is sent.");
    }

    #[test]
    fn crash_reporting_says_when_it_is_on_but_going_nowhere() {
        // The common local build: opted in, no DSN compiled in. "On" without
        // this sentence would be a claim the build cannot keep.
        let section = crash_section(true, CrashFacts::default());
        assert_eq!(section["value"], true);
        let status = section["status"].as_str().expect("status");
        assert!(status.contains("no reporting destination"), "{status}");
        assert!(status.contains("nothing is sent"), "{status}");
    }

    #[test]
    fn crash_reporting_distinguishes_running_from_waiting_for_a_relaunch() {
        let waiting = crash_section(
            true,
            CrashFacts {
                build_has_dsn: true,
                active: false,
                needs_restart: true,
            },
        );
        let status = waiting["status"].as_str().expect("status");
        assert!(status.contains("next launch"), "{status}");

        let running = crash_section(
            true,
            CrashFacts {
                build_has_dsn: true,
                active: true,
                needs_restart: false,
            },
        );
        assert_eq!(running["status"], "On. Panics are scrubbed and sent.");

        // Stored yes, DSN present, and yet nothing is running and nothing is
        // pending a relaunch. Somebody's DSN did not parse. Say the true thing.
        let refused = crash_section(
            true,
            CrashFacts {
                build_has_dsn: true,
                active: false,
                needs_restart: false,
            },
        );
        let status = refused["status"].as_str().expect("status");
        assert!(status.contains("not running in this session"), "{status}");
    }

    // MARK: - window size

    fn window_size_group(shown: bool) -> Value {
        let settings = Settings {
            show_window_size: shown,
            ..Settings::default()
        };
        view(
            sections(&settings, &[], &[]),
            &StoredSecrets::default(),
            &facts(),
            CrashFacts::default(),
            no_updates(),
        )["general"]["windowSize"]
            .clone()
    }

    #[test]
    fn the_window_size_box_is_unticked_and_paints_nothing_on_a_default_store() {
        let group = window_size_group(false);
        assert_eq!(group["value"], false);
        assert!(group["readout"].is_null(), "{group}");
    }

    #[test]
    fn a_ticked_window_size_box_hands_the_page_its_readout() {
        let group = window_size_group(true);
        assert_eq!(group["value"], true);
        assert_eq!(group["readout"], json!({ "label": "Window size" }));
    }

    #[test]
    fn the_hosts_tab_lists_every_host_enabled_or_not_with_its_endpoint() {
        let (settings, hosts, repos, stored) = sample();
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        let rows = vm["hosts"]["rows"].as_array().expect("rows");
        // Settings edits a *configuration*, so a disabled host must still be
        // listed -- the cockpit is what filters on `enabled`.
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["name"], "ubu-01");
        assert_eq!(rows[0]["endpoint"], "100.100.100.100:9000");
        assert_eq!(rows[0]["enabled"], true);
        assert_eq!(rows[0]["tokenStored"], true);
        assert!(
            rows[0].get("volumes").is_none() && rows[0].get("machineAlerts").is_none(),
            "volumes and alert limits are the Machines tile's Configure (#612), not a source's"
        );
        assert_eq!(rows[0]["id"], hosts[0].id.to_string());

        assert_eq!(rows[1]["enabled"], false);
        assert_eq!(rows[1]["tokenStored"], false);
        assert!(vm["hosts"].get("localVolumes").is_none());
        assert!(vm["hosts"].get("localMachineAlerts").is_none());
        assert!(vm["general"].get("machineAlerts").is_none());
        assert_eq!(vm["hosts"]["add"]["portDefault"], "7878");
    }

    // MARK: the container group rules editor

    /// A rule list covering all three actions, both host-scope shapes and both
    /// sides of the expected-count field.
    fn rules() -> Vec<ContainerGroupRule> {
        let mut collapse =
            ContainerGroupRule::new("api-*", "workflow jobs", Action::Collapse).on_host("ubu-01");
        collapse.expected_count = Some(4);
        vec![
            collapse,
            ContainerGroupRule::new("ghcr.io/*", "", Action::Hide),
            ContainerGroupRule::new("build-vm", "", Action::Expect).on_host(LOCAL_HOST_SCOPE),
        ]
    }

    fn rules_of(vm: &Value) -> &Value {
        &vm["hosts"]["rules"]
    }

    #[test]
    fn the_rules_editor_shows_every_persisted_field_of_every_rule() {
        let vm = rules_view(&rules());
        let rows = rules_of(&vm)["rows"].as_array().expect("rule rows");
        assert_eq!(rows.len(), 3);

        // Rows are addressed by index, and the index is the position in the
        // persisted list — order is the rule engine's contract (first match
        // wins), so a row that reported the wrong one would edit the wrong rule.
        assert_eq!(rows[0]["index"], 0);
        assert_eq!(rows[0]["action"], "collapse");
        assert_eq!(rows[0]["pattern"], "api-*");
        assert_eq!(rows[0]["label"], "workflow jobs");
        assert_eq!(rows[0]["host"], "ubu-01");
        assert_eq!(rows[0]["collapseOnly"], true);

        assert_eq!(rows[1]["index"], 1);
        assert_eq!(rows[1]["action"], "hide");
        // "All hosts" is the empty string on the wire, not null: a `<select>`
        // can only carry a string, and null would arrive as the literal "null".
        assert_eq!(rows[1]["host"], "");
        assert_eq!(rows[1]["collapseOnly"], false);

        assert_eq!(rows[2]["action"], "expect");
        assert_eq!(rows[2]["host"], LOCAL_HOST_SCOPE);
        assert_eq!(rows[2]["collapseOnly"], false);

        // The picker offers exactly the three actions the engine implements.
        let actions: Vec<&str> = rules_of(&vm)["actions"]
            .as_array()
            .expect("actions")
            .iter()
            .map(|a| a["value"].as_str().expect("value"))
            .collect();
        assert_eq!(actions, vec!["collapse", "hide", "expect"]);
        assert_eq!(rules_of(&vm)["actions"][0]["label"], "Collapse");
        assert_eq!(rules_of(&vm)["actions"][2]["label"], "Expect");
        assert_eq!(rules_of(&vm)["addLabel"], "Add Rule");
        assert_eq!(rules_of(&vm)["patternPrompt"], "api-*");
        assert_eq!(rules_of(&vm)["expectedPrompt"], "expected ×");
    }

    /// An expectation is a **string** in the payload, and its unset state is
    /// empty — never `0`. A `0` here would render as an expectation the
    /// operator never set, which is the fabricated number the whole
    /// `Option<u32>` exists to refuse.
    #[test]
    fn an_unset_expected_count_is_empty_not_zero() {
        let vm = rules_view(&rules());
        let rows = rules_of(&vm)["rows"].as_array().expect("rule rows");
        assert_eq!(rows[0]["expected"], "4");
        assert_eq!(rows[1]["expected"], "");
        assert_eq!(rows[2]["expected"], "");
        for row in rows {
            assert!(row["expected"].is_string(), "{row}");
        }
    }

    /// A picker whose selection is absent from its options renders blank — so a
    /// rule scoped to a host that has since been removed would read as
    /// unscoped while still matching nothing on every host.
    #[test]
    fn the_host_picker_keeps_a_scope_whose_host_no_longer_exists() {
        let orphan = vec![
            ContainerGroupRule::new("legacy-*", "legacy", Action::Collapse).on_host("retired-box"),
        ];
        let vm = rules_view(&orphan);
        let options: Vec<&str> = rules_of(&vm)["rows"][0]["hostOptions"]
            .as_array()
            .expect("host options")
            .iter()
            .map(|o| o["value"].as_str().expect("value"))
            .collect();
        // "All hosts", this machine, both stored hosts by name, then the orphan.
        assert_eq!(
            options,
            vec!["", LOCAL_HOST_SCOPE, "mac-mini", "ubu-01", "retired-box"]
        );
        assert_eq!(
            rules_of(&vm)["rows"][0]["hostOptions"][0]["label"],
            "All hosts"
        );

        // A scope that *does* exist is not duplicated into the list.
        let scoped =
            vec![ContainerGroupRule::new("api-*", "jobs", Action::Collapse).on_host("ubu-01")];
        let vm = rules_view(&scoped);
        let options = rules_of(&vm)["rows"][0]["hostOptions"]
            .as_array()
            .expect("host options")
            .clone();
        assert_eq!(options.len(), 4);
    }

    #[test]
    fn an_empty_rule_list_renders_the_editor_with_no_rows() {
        let vm = rules_view(&[]);
        assert!(rules_of(&vm)["rows"]
            .as_array()
            .expect("rule rows")
            .is_empty());
        // The chrome is still there: an emptied list is a configuration, and
        // Add Rule is how it stops being one.
        assert_eq!(rules_of(&vm)["addLabel"], "Add Rule");
    }

    // MARK: the rule mutations

    #[test]
    fn every_rule_field_id_round_trips() {
        for field in RuleField::ALL {
            assert_eq!(RuleField::parse(field.id()), Some(field));
        }
        assert_eq!(RuleField::parse(""), None);
        assert_eq!(RuleField::parse("expectedCount"), None);
    }

    /// One field at a time, into a freshly-read list — the port of the original's
    /// per-`keyPath` bindings. Editing the label must leave the pattern,
    /// action, scope and count exactly as they were on disk.
    #[test]
    fn an_edit_writes_one_field_and_leaves_the_rest_of_the_rule_alone() {
        let mut list = rules();
        let before = list[0].clone();
        apply_rule_edit(&mut list, 0, RuleField::Label, "ci jobs").expect("applies");
        assert_eq!(list[0].label, "ci jobs");
        assert_eq!(list[0].pattern, before.pattern);
        assert_eq!(list[0].action, before.action);
        assert_eq!(list[0].host, before.host);
        assert_eq!(list[0].expected_count, before.expected_count);
        // …and no other rule moved.
        assert_eq!(list[1], rules()[1]);
        assert_eq!(list[2], rules()[2]);
    }

    #[test]
    fn each_field_writes_the_value_it_names() {
        let mut list = rules();
        apply_rule_edit(&mut list, 1, RuleField::Action, "expect").expect("applies");
        assert_eq!(list[1].action, Action::Expect);
        apply_rule_edit(&mut list, 1, RuleField::Pattern, "vm-*").expect("applies");
        assert_eq!(list[1].pattern, "vm-*");
        apply_rule_edit(&mut list, 1, RuleField::Host, "ubu-01").expect("applies");
        assert_eq!(list[1].host.as_deref(), Some("ubu-01"));
        apply_rule_edit(&mut list, 1, RuleField::Expected, "7").expect("applies");
        assert_eq!(list[1].expected_count, Some(7));
    }

    /// "All hosts" is the empty string, and it must reach the store as `None`
    /// — a rule scoped to the literal `""` would apply to no host at all.
    #[test]
    fn the_empty_host_scope_means_every_host() {
        let mut list = rules();
        apply_rule_edit(&mut list, 0, RuleField::Host, "").expect("applies");
        assert_eq!(list[0].host, None);
        assert!(list[0].applies_to("ubu-01"));
        assert!(list[0].applies_to(LOCAL_HOST_SCOPE));
    }

    /// Blank clears the expectation and a positive whole number sets it; a
    /// non-blank value that is neither is refused (#832), where it used to be
    /// saved as "no expectation" without a word.
    #[test]
    fn a_blank_expected_count_clears_and_a_bad_one_is_refused() {
        assert_eq!(parse_expected_count("4"), Ok(Some(4)));
        assert_eq!(parse_expected_count("  12  "), Ok(Some(12)));
        for raw in ["", "   "] {
            assert_eq!(parse_expected_count(raw), Ok(None), "raw {raw:?}");
        }
        for raw in ["0", "-1", "two", "abc", "3.5", "99999999999999999999"] {
            assert_eq!(parse_expected_count(raw), Err(NotACount), "raw {raw:?}");
        }

        let mut list = rules();
        assert_eq!(list[0].expected_count, Some(4));
        apply_rule_edit(&mut list, 0, RuleField::Expected, "").expect("blank clears");
        assert_eq!(list[0].expected_count, None, "cleared, never coerced to 0");
        apply_rule_edit(&mut list, 0, RuleField::Expected, "4").expect("sets");
        assert_eq!(list[0].expected_count, Some(4));

        for raw in ["abc", "-1", "0"] {
            let before = list.clone();
            let refusal = apply_rule_edit(&mut list, 0, RuleField::Expected, raw)
                .expect_err("a bad count is refused");
            assert_eq!(list, before, "raw {raw:?} leaves the rule unchanged");
            assert_eq!(
                refusal,
                "Skipped \u{2014} rule 1: Expected count must be a positive whole number, or blank for no expectation."
            );
        }
    }

    /// An index that no longer names a rule, or an action no picker can
    /// produce, must change nothing and say so — the original's `guard let
    /// index … else { return }`, made audible, and the reason an unknown action
    /// is rejected here where the *file* decoder tolerates one.
    #[test]
    fn an_edit_that_addresses_nothing_leaves_the_list_untouched() {
        let mut list = rules();
        let before = list.clone();
        let unknown = Err("Skipped \u{2014} unknown rule.".to_owned());

        assert_eq!(
            apply_rule_edit(&mut list, 3, RuleField::Pattern, "x"),
            unknown
        );
        assert_eq!(
            apply_rule_edit(&mut list, usize::MAX, RuleField::Label, "x"),
            unknown
        );
        for raw in ["quarantine", ""] {
            assert_eq!(
                apply_rule_edit(&mut list, 0, RuleField::Action, raw),
                Err(
                    "Skipped \u{2014} rule 1: Action must be one of Collapse, Hide, Expect."
                        .to_owned()
                )
            );
        }
        assert_eq!(list, before);

        assert_eq!(
            apply_rule_edit(&mut Vec::new(), 0, RuleField::Pattern, "x"),
            unknown
        );
    }

    /// Position is priority, so a move swaps with the neighbour, refuses at the
    /// ends and for a stale index, and touches no other rule's fields (#832).
    #[test]
    fn move_rule_swaps_with_the_neighbour_and_refuses_at_the_edges() {
        let original = rules();
        assert_eq!(original.len(), 3);

        let mut list = original.clone();
        move_rule(&mut list, 0, false).expect("down");
        assert_eq!(
            list,
            [
                original[1].clone(),
                original[0].clone(),
                original[2].clone()
            ]
        );

        let mut list = original.clone();
        move_rule(&mut list, 2, true).expect("up");
        assert_eq!(
            list,
            [
                original[0].clone(),
                original[2].clone(),
                original[1].clone()
            ]
        );

        let mut list = original.clone();
        assert_eq!(
            move_rule(&mut list, 0, true),
            Err("Skipped \u{2014} rule 1 is already first.".to_owned())
        );
        assert_eq!(
            move_rule(&mut list, 2, false),
            Err("Skipped \u{2014} rule 3 is already last.".to_owned())
        );
        for index in [3, usize::MAX] {
            assert_eq!(
                move_rule(&mut list, index, true),
                Err("Skipped \u{2014} unknown rule.".to_owned())
            );
            assert_eq!(
                move_rule(&mut list, index, false),
                Err("Skipped \u{2014} unknown rule.".to_owned())
            );
        }
        assert_eq!(list, original, "every refusal leaves the list alone");
        assert_eq!(
            move_rule(&mut [], 0, true),
            Err("Skipped \u{2014} unknown rule.".to_owned())
        );
    }

    /// Rust decides which arrow is dead, and says what each one is called.
    #[test]
    fn the_rules_section_flags_the_ends_and_words_the_arrows() {
        let section = rules_section(&rules(), &[]);
        assert_eq!(section["moveUpLabel"], "Move up");
        assert_eq!(section["moveDownLabel"], "Move down");
        let rows = section["rows"].as_array().expect("rows");
        let flags: Vec<(bool, bool)> = rows
            .iter()
            .map(|row| (row["first"] == true, row["last"] == true))
            .collect();
        assert_eq!(flags, [(true, false), (false, false), (false, true)]);
        let only = rules_section(&rules()[..1], &[]);
        assert_eq!(only["rows"][0]["first"], true);
        assert_eq!(only["rows"][0]["last"], true);
    }

    /// A rule's Delete asks first, in Rust's words (#854).
    #[test]
    fn the_rules_section_words_the_delete_confirm() {
        let section = rules_section(&rules(), &[]);
        assert_eq!(section["deleteLabel"], "Delete");
        assert_eq!(section["deleteConfirmLabel"], "Delete this rule?");
    }

    /// **Add Rule** appends a blank Collapse rule, and its empty pattern is
    /// load-bearing: it matches only the empty name, so a half-typed row cannot
    /// start collapsing or hiding containers before the operator is done.
    #[test]
    fn a_new_rule_starts_blank_and_matches_nothing_real() {
        let rule = new_rule();
        assert_eq!(rule.action, Action::Collapse);
        assert_eq!(rule.pattern, "");
        assert_eq!(rule.label, "");
        assert_eq!(rule.host, None);
        assert_eq!(rule.expected_count, None);
        assert!(!rule.matches("api-1"));
        assert!(!rule.matches("anything"));
    }

    #[test]
    fn repo_rows_carry_their_watched_workflows_and_enabled_state() {
        let (settings, hosts, mut repos, stored) = sample();
        repos[0].watched_workflows = Some(vec!["release.yml".into()]);
        repos[1].enabled = false;
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        // The sample store has no accounts, so every repo sits in the
        // unattributed section — the Portfolio tab's rows, relocated.
        let rows = vm["accounts"]["unattributed"].as_array().expect("rows");
        assert_eq!(rows.len(), repos.len());
        assert_eq!(rows[0]["slug"], repos[0].slug);
        assert_eq!(rows[0]["workflows"], "release.yml");
        assert_eq!(rows[1]["enabled"], false);
        assert_eq!(rows[1]["workflows"], "");
    }

    // MARK: - the account picker (the retired Portfolio tab's, relocated)

    /// [`view`]'s Accounts tab over a given portfolio and account list.
    fn portfolio_view(accounts: &[VendorAccount], repos: &[TrackedRepo]) -> Value {
        let (settings, _, _, stored) = sample();
        view(
            StoreSections {
                accounts,
                ..sections(&settings, &[], repos)
            },
            &stored,
            &facts(),
            CrashFacts::default(),
            no_updates(),
        )["accounts"]
            .clone()
    }

    /// A newly tracked repo takes the only account there is. One option is not
    /// a choice — it is the answer, and asking for it is a dialog with one
    /// button.
    #[test]
    fn a_new_repo_is_attributed_automatically_when_there_is_only_one_account() {
        let only = account("work");
        let repo = new_repo("acme/new", std::slice::from_ref(&only));
        assert_eq!(repo.slug, "acme/new");
        assert_eq!(repo.account_id, Some(only.id));
    }

    /// The load-bearing one. Two accounts and no correct default: not the
    /// first, not the most recently added, not the enabled one. An invented
    /// owner is the fabrication rule applied to configuration, and it would
    /// undo the property #290 shipped — that a repo is only ever fetched with
    /// its own account's token.
    #[test]
    fn a_new_repo_with_two_accounts_is_not_guessed() {
        let accounts = [account("work"), account("personal")];
        assert_eq!(new_repo("acme/new", &accounts).account_id, None);
    }

    /// Disabling an account pauses its polling; it does not stop the account
    /// owning repos. Two accounts with one switched off is still two possible
    /// owners, so it is still a question.
    #[test]
    fn a_disabled_second_account_still_makes_the_answer_ambiguous() {
        let paused = VendorAccount {
            enabled: false,
            ..account("personal")
        };
        let accounts = [account("work"), paused];
        assert_eq!(new_repo("acme/new", &accounts).account_id, None);

        // …and one account that happens to be paused is still the only one it
        // could belong to.
        let only = VendorAccount {
            enabled: false,
            ..account("work")
        };
        assert_eq!(
            new_repo("acme/new", std::slice::from_ref(&only)).account_id,
            Some(only.id)
        );
    }

    /// No accounts at all is the v1 store, where every repo is the single
    /// GitHub token's. There is nothing to attribute to, and `None` is what
    /// that pass reads.
    #[test]
    fn a_store_with_no_accounts_attributes_nothing_and_offers_no_picker() {
        let repos = [TrackedRepo::new("acme/new")];
        assert_eq!(new_repo("acme/new", &[]).account_id, None);

        let tab = portfolio_view(&[], &repos);
        assert_eq!(
            tab["accountOptions"],
            json!([]),
            "a picker over nothing is a control that can only be wrong"
        );
        assert_eq!(tab["unattributed"].as_array().expect("rows").len(), 1);
    }

    /// A repo sits under the card of the account that fetches it, orphans sit
    /// in their own section, and the picker offers every account plus the
    /// unattributed state it starts in at N > 1.
    #[test]
    fn a_repo_sits_under_the_account_that_fetches_it() {
        let work = account("work");
        let personal = account("personal");
        let repos = [owned_by(&work, "acme/widget"), TrackedRepo::new("acme/new")];

        let tab = portfolio_view(&[work.clone(), personal.clone()], &repos);
        let rows = tab["rows"].as_array().expect("account rows");
        assert_eq!(rows[0]["repos"][0]["slug"], "acme/widget");
        assert_eq!(
            rows[1]["repos"],
            json!([]),
            "personal fetches nothing, and its card says so with an empty list"
        );
        let orphans = tab["unattributed"].as_array().expect("unattributed");
        assert_eq!(orphans.len(), 1);
        assert_eq!(
            orphans[0]["slug"], "acme/new",
            "an unattributed repo sits apart rather than under the first account"
        );

        assert_eq!(
            tab["accountOptions"],
            json!([
                { "value": "", "label": UNATTRIBUTED_LABEL },
                { "value": work.id.to_string(), "label": "work" },
                { "value": personal.id.to_string(), "label": "personal" },
            ]),
            "the unattributed state is an option, not an absence"
        );
    }

    /// A repo pointing at an account that has since been removed is neither
    /// silently re-homed nor quietly rendered as a deliberate "unattributed":
    /// the row says the account is gone, which is what makes picking a new one
    /// an obvious next step rather than a mystery.
    #[test]
    fn a_row_naming_a_removed_account_says_so_rather_than_reading_as_unattributed() {
        let work = account("work");
        let removed = account("personal");
        let repos = [owned_by(&removed, "acme/orphan")];

        let tab = portfolio_view(std::slice::from_ref(&work), &repos);
        let row = &tab["unattributed"][0];
        assert_eq!(row["slug"], "acme/orphan");
        assert_eq!(row["accountMissing"], json!(true));

        // …and an honestly unattributed row is not accused of it.
        let tab = portfolio_view(std::slice::from_ref(&work), &[TrackedRepo::new("acme/new")]);
        assert_eq!(tab["unattributed"][0]["accountMissing"], json!(false));
    }

    #[test]
    fn a_stored_credential_is_a_badge_and_nothing_more() {
        let (settings, hosts, repos, stored) = sample();
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        // The Usage providers have no form of their own any more: their steps say
        // only whether a key exists.
        assert!(vm["usage"].is_null());
        let step = |kind: &str, part: usize| {
            catalog_entry(&vm, kind)["walk"]["parts"][part]["secret"].clone()
        };
        assert_eq!(step("neon", 0)["stored"], false);
        assert_eq!(step("sentry", 0)["stored"], true);
        assert_eq!(step("sentry", 1)["stored"], true);

        // The retired GitHub tab must stay retired: its token lives on
        // accounts, and a resurrected top-level section would be a second
        // place a GitHub credential could be written.
        assert!(vm["github"].is_null());
    }

    /// The whole reason `StoredSecrets` is booleans: a payload that could
    /// carry a credential is a payload that will eventually be logged, and it
    /// crosses into a webview where the DOM is inspectable.
    #[test]
    fn the_payload_can_carry_no_credential_value_at_all() {
        let (settings, hosts, repos, stored) = sample();
        let raw = view_of(&settings, &hosts, &repos, &stored, &facts()).to_string();
        // Every credential-store account name, so a section that ever grew a
        // value field under its own key would be caught here too.
        for account in [
            SecretKey::GitHubAccessToken.account(),
            SecretKey::NeonApiKey.account(),
            SecretKey::SentryUsageToken.account(),
            SecretKey::OpenClawBearerToken.account(),
            // The one credential that is raw key material. Nothing on this
            // surface may name it, let alone carry it.
            SecretKey::OpenClawDeviceKey.account(),
            SecretKey::HostToken(hosts[0].id).account(),
        ] {
            assert!(!raw.contains(&account), "payload names {account}");
        }

        // …and structurally: a step's credential is a label, a placeholder, a
        // boolean and the sentences about it. The moment one grows a field that
        // could *hold* a value, this fails — which a substring search over the
        // rendered payload could not do, because it cannot know what the value
        // would have been.
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        for secret in [
            &catalog_entry(&vm, "neon")["walk"]["parts"][0]["secret"],
            &catalog_entry(&vm, "sentry")["walk"]["parts"][0]["secret"],
            &catalog_entry(&vm, "sentry")["walk"]["parts"][1]["secret"],
        ] {
            let mut keys: Vec<&str> = secret
                .as_object()
                .expect("a step's credential")
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort_unstable();
            assert_eq!(
                keys,
                ["label", "missing", "placeholder", "stored", "storedLabel"]
            );
            assert!(secret["missing"].as_str().is_some_and(|s| !s.is_empty()));
            assert!(secret["stored"].is_boolean());
        }
        // …and OpenClaw's, which has the same shape plus its own help line and the two intents' words (#911).
        let secret = &walk_part_of(&vm, "openclaw", "gateway")["secret"];
        let mut keys: Vec<&str> = secret
            .as_object()
            .expect("a step's credential")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "forget",
                "help",
                "label",
                "missing",
                "placeholder",
                "reuse",
                "stored",
                "storedLabel"
            ]
        );
        assert!(secret["stored"].is_boolean());
    }

    /// The device id is a *public* SHA-256 fingerprint the operator has to read
    /// off this screen and approve on the gateway — the opposite of a secret,
    /// and the reason the Device Pairing block exists. The seed behind it never
    /// appears here in any form.
    #[test]
    fn the_pairing_block_shows_the_fingerprint_and_the_approve_command() {
        let (settings, hosts, repos, stored) = sample();
        let live = openclaw::fixture_state(openclaw::Fixture::Pairing).settings_facts();
        let vm = view_of(&settings, &hosts, &repos, &stored, &live);
        let tab = &vm["openclaw"];

        assert_eq!(tab["deviceId"], live.device_id.expect("a device id"));
        assert_eq!(
            tab["pairing"]["explanation"],
            "This device isn't paired yet. Approve it on the gateway host:"
        );
        assert_eq!(
            tab["pairing"]["command"],
            "openclaw devices approve req-7f31"
        );
        assert_eq!(tab["pairing"]["retryLabel"], "Retry now");
        assert_eq!(tab["status"]["text"], "awaiting device pairing");
    }

    /// Nothing configured yet: no pairing block at all, and a sentence saying
    /// the key does not exist rather than an empty Device ID row claiming an
    /// identity that has never been minted.
    #[test]
    fn with_no_device_key_the_tab_says_so_instead_of_showing_a_blank_id() {
        let (settings, hosts, repos, stored) = sample();
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        let tab = &vm["openclaw"];

        assert!(tab["deviceId"].is_null());
        assert_eq!(
            tab["noDeviceLabel"],
            "Device key is generated on first connect."
        );
        assert!(tab["pairing"].is_null());
        assert_eq!(tab["status"]["text"], "Idle");
    }

    /// The status row is amber for a disconnect where the *panel* is red. Two
    /// audiences: the cockpit glance says "go look", and this screen — the one
    /// you went and looked at — says what to fix without shouting it twice.
    #[test]
    fn the_status_row_names_each_connection_state_in_its_own_colour() {
        use self::openclaw::RuntimeConnectionState as State;
        let hex = viewmodel::color::hex;
        assert_eq!(
            openclaw_status(&State::Connected),
            ("Connected".to_owned(), viewmodel::color::GREEN)
        );
        assert_eq!(
            openclaw_status(&State::Connecting),
            ("Connecting…".to_owned(), viewmodel::color::AMBER)
        );
        assert_eq!(
            openclaw_status(&State::Idle),
            ("Idle".to_owned(), viewmodel::color::MUTED)
        );
        let (text, colour) = openclaw_status(&State::Disconnected {
            reason: "gateway rejected: nope".to_owned(),
        });
        assert_eq!(text, "gateway rejected: nope", "the gateway's own words");
        assert_eq!(hex(colour), hex(viewmodel::color::AMBER));
    }

    #[test]
    fn the_non_secret_provider_settings_are_shown_so_they_can_be_edited() {
        let (settings, hosts, repos, stored) = sample();
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        let neon = &catalog_entry(&vm, "neon")["walk"]["parts"][0]["inputs"];
        assert_eq!(neon[0]["value"], "org-abc");
        assert_eq!(neon[1]["value"], "0.106");
        assert_eq!(neon[1]["label"], "$ per CU-hour");
        assert_eq!(neon[2]["value"], "0.35");
        assert_eq!(neon[2]["label"], "$ per GiB-month storage");
        let sentry = &catalog_entry(&vm, "sentry")["walk"]["parts"];
        assert_eq!(sentry[0]["inputs"][0]["value"], "acme");
        assert_eq!(sentry[0]["inputs"][1]["value"], "50000");
        assert_eq!(sentry[1]["inputs"][0]["value"], "acme");
        assert_eq!(sentry[1]["inputs"].as_array().unwrap().len(), 1);
        let azure = &catalog_entry(&vm, "azure")["walk"]["parts"];
        assert_eq!(azure[0]["inputs"][0]["value"], "acmestorage");
        assert_eq!(azure[0]["inputs"][1]["value"], "cost-exports");
        assert_eq!(azure[1]["inputs"][0]["value"], "250");
        assert!(vm["azure"].is_null(), "Azure Cost has no tab of its own");
    }

    #[test]
    fn an_underivable_version_renders_an_em_dash_not_a_number() {
        // The branch a shallow CI checkout takes. Before build.rs, this build
        // reported `Version 0.1.0` — Cargo.toml's unpublished placeholder,
        // shown with the confidence of a release that existed.
        assert_eq!(label_for(None), "Version —");
        assert!(!label_for(None).contains("0.1.0"));
    }

    #[test]
    fn the_wired_version_is_calver_or_absent_never_the_cargo_placeholder() {
        // The regression guard. Reverting build.rs to `env!("CARGO_PKG_VERSION")`
        // compiles, renders "Version 0.1.0", and passes every other test here —
        // this is the one that notices. `None` is allowed because a shallow
        // checkout must refuse to derive rather than invent a count.
        if let Some(v) = VERSION {
            assert_ne!(
                v,
                env!("CARGO_PKG_VERSION"),
                "About is back on the Cargo placeholder"
            );
            let parts: Vec<&str> = v.split('.').collect();
            assert_eq!(parts.len(), 3, "not CalVer: {v}");
            for p in &parts {
                assert!(
                    p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty(),
                    "not CalVer: {v}"
                );
            }
            assert!(parts[0].len() == 4, "year is not four digits: {v}");
            assert!(!parts[1].starts_with('0'), "month must be non-padded: {v}");
            assert_ne!(parts[2], "0", "patch is floored at 1: {v}");
        }
    }

    #[test]
    fn a_derived_version_is_rendered_verbatim() {
        assert_eq!(label_for(Some("2026.8.105")), "Version 2026.8.105");
    }

    #[test]
    fn the_about_copyright_names_the_holder_in_notice() {
        // `NOTICE` is the authoritative attribution and it named the LLC while
        // this string named an individual — a disagreement nothing was checking,
        // in the one place a user actually reads it. Comparing against the file
        // rather than a second literal is the point: a transcribed copy would
        // agree with itself and keep passing after the holder changed.
        const NOTICE: &str = include_str!("../../../NOTICE");
        let holder = NOTICE
            .lines()
            .find_map(|l| l.strip_prefix("Copyright "))
            .expect("NOTICE carries a `Copyright <year> <holder>` line")
            .trim();
        // Drop the leading year; what has to match is who owns it.
        let holder = holder
            .split_once(' ')
            .map_or(holder, |(_year, rest)| rest)
            .trim();
        assert!(!holder.is_empty(), "NOTICE names no holder");

        let shown = about_tab(no_updates())["copyright"]
            .as_str()
            .expect("copyright is a string")
            .to_owned();
        assert!(
            shown.contains(holder),
            "About shows {shown:?}, which does not name NOTICE's holder {holder:?}"
        );
    }

    #[test]
    fn an_about_link_opens_only_the_url_the_tab_rendered_at_that_index() {
        let rendered = about_tab(no_updates());
        let links = rendered["links"].as_array().expect("links");
        assert_eq!(links.len(), 3);
        for (index, link) in links.iter().enumerate() {
            let mut opened = Vec::new();
            open_about_link(index, |url| {
                opened.push(url.to_string());
                true
            })
            .expect("a rendered index opens");
            assert_eq!(opened, vec![link["url"].as_str().unwrap().to_string()]);
        }
    }

    #[test]
    fn an_out_of_range_about_link_is_refused_before_the_opener_is_reached() {
        for index in [3, 4, 1000, usize::MAX] {
            let mut reached = false;
            let answer = open_about_link(index, |_| {
                reached = true;
                true
            });
            assert_eq!(answer, Err(ABOUT_LINK_UNKNOWN.to_string()));
            assert!(!reached, "index {index} reached the opener");
        }
    }

    #[test]
    fn a_failed_open_answers_with_rusts_sentence() {
        assert_eq!(
            open_about_link(0, |_| false),
            Err(ABOUT_LINK_FAILED.to_string())
        );
    }

    #[test]
    fn the_about_tab_names_the_app_and_its_version() {
        let (settings, hosts, repos, stored) = sample();
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        assert_eq!(vm["about"]["name"], "Solador");
        assert_eq!(vm["about"]["version"], version_label());
        assert_eq!(vm["about"]["links"].as_array().expect("links").len(), 3);
    }

    /// The About tab's badge is Rust's, and present only while an update is
    /// waiting (#866).
    #[test]
    fn the_about_tab_is_badged_only_while_an_update_is_waiting() {
        let (settings, hosts, repos, stored) = sample();
        let badge_of = |updates: Value| {
            let vm = view(
                sections(&settings, &hosts, &repos),
                &stored,
                &facts(),
                CrashFacts::default(),
                updates,
            );
            let tabs = vm["tabs"].as_array().expect("tabs").clone();
            let about = tabs.iter().find(|t| t["id"] == "about").expect("about");
            about["badge"].clone()
        };
        assert_eq!(badge_of(no_updates()), Value::Null);
        let mut state = crate::update::UpdateState::new();
        state.found("2026.8.114".to_string(), None);
        assert_eq!(
            badge_of(crate::update::view(&state, None)),
            json!(crate::update::WAITING_BADGE)
        );
        state.installed();
        assert_eq!(badge_of(crate::update::view(&state, None)), Value::Null);
    }
    /// The Updates group rides the settings payload, so the About tab renders
    /// complete the moment it opens rather than blank until the first
    /// `update_status` poll lands.
    #[test]
    fn the_about_tab_carries_the_updates_group_it_was_given() {
        let (settings, hosts, repos, stored) = sample();
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        let updates = &vm["about"]["updates"];
        assert_eq!(updates["heading"], json!(crate::update::HEADING));
        assert_eq!(
            updates["help"],
            json!(viewmodel::update::help(crate::update::install_effect()))
        );
        // `no_updates()` is a state nothing has checked in, which must read as
        // "checking", not as "up to date" — the distinction this whole feature
        // rests on, asserted where the tab is assembled and not only where the
        // sentence is chosen.
        assert_eq!(updates["status"]["text"], json!("Checking for updates…"));
        assert_eq!(updates["installLabel"], Value::Null);
    }

    /// And the group really is a parameter, not a constant the tab rebuilds:
    /// two different app states have to produce two different tabs.
    #[test]
    fn the_updates_group_reflects_the_state_it_is_handed() {
        let mut found = crate::update::UpdateState::new();
        found.found("2026.9.1".to_owned(), None);
        let offered = about_tab(crate::update::view(&found, Some("2026.8.113")));
        // The label is the current platform's: Windows says the app reopens
        // (#705), macOS keeps its exact string.
        let label = if cfg!(windows) {
            "Install 2026.9.1 and reopen"
        } else {
            "Install 2026.9.1"
        };
        assert_eq!(offered["updates"]["installLabel"], json!(label));
        assert_ne!(
            offered["updates"]["status"],
            about_tab(no_updates())["updates"]["status"]
        );
    }

    // MARK: - adding a status vendor by probing it

    fn api() -> Component {
        Component {
            id: "k8w3r06qmzrp".to_owned(),
            name: "API".to_owned(),
        }
    }

    /// Every finding crosses the IPC boundary as its own sentence.
    ///
    /// `discover`'s own tests hold the two *shape* failures apart at the
    /// source; this one holds all six apart where the operator actually reads
    /// them, because a payload that flattened them to "probe failed" would pass
    /// every test in that crate. The strings are asserted verbatim rather than
    /// merely for distinctness — a second source of these sentences here is how
    /// the two copies start disagreeing, which is why
    /// [`ProbeError::user_message`] is the only one.
    #[test]
    fn every_probe_failure_reaches_the_ui_as_its_own_reason() {
        let reasons: Vec<String> = [
            ProbeError::Malformed,
            ProbeError::Insecure,
            ProbeError::Unreachable("dns error: no record".to_owned()),
            ProbeError::Http(503),
            ProbeError::NotJson,
            ProbeError::NoComponents,
        ]
        .into_iter()
        .map(|e| {
            probe_answer("https://status.example.com", &Err(e))["reason"]
                .as_str()
                .expect("a reason")
                .to_owned()
        })
        .collect();

        assert_eq!(
            reasons,
            vec![
                "that isn't a URL — try something like https://status.example.com",
                "only https URLs can be probed",
                "couldn't reach that host",
                // A 5xx is one of the two status classes that mean the same
                // thing wherever they come from, so #354 has it name the state
                // as well as the code.
                "that host is failing on its side (HTTP 503)",
                "that host answered, but not with JSON",
                "that page is JSON but lists no components, so it isn't a Statuspage",
            ]
        );

        let distinct: HashSet<&String> = reasons.iter().collect();
        assert_eq!(
            distinct.len(),
            reasons.len(),
            "two findings would read identically to the operator: {reasons:?}"
        );
    }

    /// The transport detail inside `Unreachable` can carry the operator's own
    /// URL. It is diagnostic noise for this line and must not ride it.
    #[test]
    fn a_reason_never_carries_the_transport_detail() {
        let reason = probe_answer(
            "https://status.example.com",
            &Err(ProbeError::Unreachable(
                "dns error: no record found for status.internal.example".to_owned(),
            )),
        )["reason"]
            .as_str()
            .expect("a reason")
            .to_owned();
        assert_eq!(reason, "couldn't reach that host");
    }

    /// A failure and an empty list are different facts, and only one of them is
    /// "this page has nothing worth watching". The payload carries a non-empty
    /// list **or** a reason — never both, and never neither.
    #[test]
    fn a_failed_probe_never_arrives_as_an_empty_component_list() {
        let failed = probe_answer(
            "https://status.example.com",
            &Err(ProbeError::Unreachable("dns".to_owned())),
        );
        assert!(
            failed["components"].is_null(),
            "a page nothing could read has no list, not an empty one"
        );
        assert!(failed["reason"].is_string());

        let found = probe_answer("https://status.example.com", &Ok(vec![api()]));
        assert!(found["reason"].is_null());
        assert_eq!(
            found["components"],
            json!([{ "id": "k8w3r06qmzrp", "name": "API" }])
        );
    }

    /// The second lock on the same shape. `parse_components` already refuses an
    /// empty success, so this is unreachable through `probe` — and an empty
    /// list with no reason beside it is exactly the rendering this flow exists
    /// to prevent, so it is refused here too rather than trusted upstream.
    #[test]
    fn an_empty_success_is_reported_as_the_finding_it_is() {
        let answer = probe_answer("https://status.example.com", &Ok(Vec::new()));
        assert!(answer["components"].is_null());
        assert_eq!(
            answer["reason"],
            json!(ProbeError::NoComponents.user_message())
        );
    }

    /// The field is refilled from the answer, so what comes back has to be
    /// what was probed: normalised when it validated, and exactly what was
    /// typed when it did not — a rejected URL the operator can no longer see
    /// is a URL they cannot correct.
    #[test]
    fn the_answer_echoes_what_was_probed() {
        assert_eq!(
            probe_answer("  https://status.example.com/  ", &Ok(vec![api()]))["baseUrl"],
            json!("https://status.example.com")
        );
        assert_eq!(
            probe_answer("  status.example.com  ", &Err(ProbeError::Malformed))["baseUrl"],
            json!("status.example.com")
        );
    }

    #[test]
    fn this_machine_help_names_where_hidden_volumes_live_in_the_dashboards_words() {
        let vm = view_of(
            &Settings::default(),
            &[],
            &[],
            &StoredSecrets::default(),
            &facts(),
        );
        let part = catalog_entry(&vm, "local")["walk"]["parts"][0].clone();
        let help = part["help"].as_str().unwrap();
        // The words are the dashboard's own, read from the labels it ships to
        // the Configure page, so renaming the setting there fails here.
        let setting = crate::dashboard::labels()["hiddenVolumes"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(setting, crate::dashboard::HIDDEN_VOLUMES_LABEL);
        let machines = crate::dashboard::SOURCES
            .iter()
            .find(|(id, _)| *id == "hosts")
            .map(|(_, title)| *title)
            .unwrap();
        assert!(
            help.contains(&format!(
                "{machines} tile\u{2019}s Configure, under {setting}"
            )),
            "the help does not point at the Machines tile's setting"
        );
    }

    #[test]
    fn the_plan_opt_in_has_one_name_on_its_step_and_its_section() {
        let vm = view_of(
            &Settings::default(),
            &[],
            &[],
            &StoredSecrets::default(),
            &facts(),
        );
        for kind in ["anthropic", "openai"] {
            let part = catalog_entry(&vm, kind)["walk"]["parts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["id"] == "subscription")
                .cloned()
                .unwrap();
            assert_eq!(part["title"], "Plan limits");
            assert_eq!(part["ready"], "Plan limits");
        }
        assert_eq!(
            plan_usage_section(&Settings::default())["heading"],
            "Plan limits"
        );
    }

    fn store_with_one_status_page(enabled: bool) -> (tempfile::TempDir, Store, Uuid) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_in(dir.path(), false).unwrap();
        let mut vendor =
            StatusVendor::new("Railway", "https://status.railway.app", "abc123", "API");
        vendor.enabled = enabled;
        let id = vendor.id;
        store.upsert_status_vendor(vendor);
        (dir, store, id)
    }

    #[test]
    fn a_status_page_change_replaces_the_component_and_name_and_keeps_the_rest() {
        let (_dir, mut store, id) = store_with_one_status_page(false);
        let before = store.status_vendors().len();

        let said = save_status_vendor(
            &mut store,
            Some(&id.to_string()),
            " Railway Builds ",
            // A different address is ignored: a change never repoints a row.
            "https://elsewhere.example.com",
            "def456",
            "Builds",
        )
        .expect("a change");
        assert_eq!(said, "Saved Railway Builds.");

        let vendors = store.status_vendors();
        assert_eq!(vendors.len(), before, "replaced, not appended");
        assert_eq!(vendors[0].id, id);
        assert_eq!(vendors[0].label, "Railway Builds");
        assert_eq!(vendors[0].component_id, "def456");
        assert_eq!(vendors[0].component_label, "Builds");
        assert_eq!(vendors[0].base_url, "https://status.railway.app");
        assert!(!vendors[0].enabled, "a paused page stays paused");
    }

    #[test]
    fn a_status_page_change_with_an_unknown_id_is_refused_and_writes_nothing() {
        let (_dir, mut store, id) = store_with_one_status_page(true);
        let before = store.status_vendors().to_vec();

        for unknown in [Uuid::new_v4().to_string(), "not-a-uuid".to_owned()] {
            let refused = save_status_vendor(
                &mut store,
                Some(&unknown),
                "Other",
                "https://status.railway.app",
                "def456",
                "Builds",
            );
            assert_eq!(
                refused,
                Err("Skipped \u{2014} unknown status page.".to_owned())
            );
        }
        assert_eq!(store.status_vendors(), before.as_slice());
        assert_eq!(store.status_vendors()[0].id, id);
    }

    #[test]
    fn a_status_page_change_still_needs_a_name_and_a_component() {
        let (_dir, mut store, id) = store_with_one_status_page(true);
        let before = store.status_vendors().to_vec();
        let id = id.to_string();
        assert!(save_status_vendor(&mut store, Some(&id), " ", "", "def456", "Builds").is_err());
        assert!(save_status_vendor(&mut store, Some(&id), "Railway", "", "", "").is_err());
        assert_eq!(store.status_vendors(), before.as_slice());
    }

    #[test]
    fn a_status_page_with_no_id_is_added_under_a_new_one() {
        let (_dir, mut store, id) = store_with_one_status_page(true);
        let said = save_status_vendor(
            &mut store,
            None,
            "Neon",
            "https://neonstatus.com",
            "x1",
            "Compute",
        )
        .expect("an add");
        assert_eq!(said, "Added Neon.");
        assert_eq!(store.status_vendors().len(), 2);
        assert_ne!(store.status_vendors()[1].id, id);
    }
    #[test]
    fn a_vendor_needs_a_name_a_component_and_an_https_url() {
        let vendor = validated_vendor(
            "  Railway ",
            " https://status.railway.app/ ",
            "abc123",
            "API",
        )
        .expect("a complete form");
        assert_eq!(vendor.label, "Railway");
        assert_eq!(
            vendor.base_url, "https://status.railway.app",
            "stored normalised, so the adapter's own path is never doubled"
        );
        assert_eq!(vendor.component_id, "abc123");
        assert_eq!(vendor.component_label, "API");
        assert!(vendor.enabled);

        assert_eq!(
            validated_vendor("  ", "https://status.railway.app", "abc123", "API"),
            Err("Skipped — a name is required.".to_owned())
        );
        // Both halves, because a stored id with no label hides a later rename
        // and a stored label with no id polls nothing.
        assert_eq!(
            validated_vendor("Railway", "https://status.railway.app", "", "API"),
            Err("Skipped — pick a component first.".to_owned())
        );
        assert_eq!(
            validated_vendor("Railway", "https://status.railway.app", "abc123", ""),
            Err("Skipped — pick a component first.".to_owned())
        );
    }

    /// The URL is re-checked at save, and says the same thing it said at probe:
    /// the field stays editable after an answer lands, so what was probed and
    /// what is about to be stored are not necessarily the same string.
    #[test]
    fn a_rejected_url_is_refused_at_save_in_the_probes_own_words() {
        assert_eq!(
            validated_vendor("Railway", "http://status.railway.app", "abc123", "API"),
            Err(format!(
                "Skipped — {}.",
                ProbeError::Insecure.user_message()
            ))
        );
        assert_eq!(
            validated_vendor("Railway", "status.railway.app", "abc123", "API"),
            Err(format!(
                "Skipped — {}.",
                ProbeError::Malformed.user_message()
            ))
        );
    }

    /// #819: removing a host or a status page asks first, in Rust's words, and
    /// the act has the one name the walk's removal step uses.
    #[test]
    fn removing_a_host_or_a_status_page_says_what_it_costs_in_rusts_words() {
        let (mut settings, hosts, repos, stored) = sample();
        // One host carries an alert override, keyed the way the store keys it.
        settings.machine_alerts.overrides.insert(
            hosts[0].id.to_string(),
            store::machine_alerts::MachineThresholds::default(),
        );
        let vendor = StatusVendor::new("Example Cloud", "https://status.example.com", "abc", "API");
        let vm = view(
            StoreSections {
                vendors: std::slice::from_ref(&vendor),
                ..sections(&settings, &hosts, &repos)
            },
            &stored,
            &facts(),
            CrashFacts::default(),
            no_updates(),
        );
        // The row's sentence is the one built for that host's own facts.
        for (i, host) in hosts.iter().enumerate() {
            assert_eq!(
                vm["hosts"]["rows"][i]["removePrompt"],
                json!(host_remove_prompt(
                    host,
                    stored.host_token(host.id),
                    &settings.machine_alerts
                ))
            );
        }
        let first = vm["hosts"]["rows"][0]["removePrompt"].as_str().unwrap();
        assert!(
            first.ends_with("its alert settings are forgotten."),
            "{first}"
        );
        for row in &vm["hosts"]["rows"].as_array().unwrap()[1..] {
            let prompt = row["removePrompt"].as_str().unwrap();
            assert!(!prompt.contains("alert"), "{prompt}");
        }
        assert_eq!(
            vm["services"]["rows"][0]["removePrompt"],
            "Remove Example Cloud? It leaves the Service Health tile."
        );
        let walk = &vm["connections"]["walkLabels"]["removeFinishLabel"];
        assert_eq!(vm["hosts"]["removeLabel"], *walk);
        assert_eq!(vm["services"]["removeLabel"], *walk);
        assert!(vm["hosts"]["deleteLabel"].is_null());
        assert!(vm["services"]["deleteLabel"].is_null());
    }

    /// #819: a host's token in all three states, through the rendered rows and
    /// not through the helper production calls.
    #[test]
    fn each_host_row_says_its_token_state_in_the_remove_prompt() {
        let stored_host = Host::new("lab-a", "100.64.0.1");
        let unread_host = Host::new("lab-b", "100.64.0.2");
        let bare_host = Host::new("lab-c", "100.64.0.3");
        let hosts = [stored_host.clone(), unread_host.clone(), bare_host.clone()];
        let stored = StoredSecrets {
            hosts: [stored_host.id].into_iter().collect(),
            hosts_unread: [unread_host.id].into_iter().collect(),
            ..StoredSecrets::default()
        };
        let tab = hosts_tab(
            &hosts,
            &stored,
            &[],
            &[],
            no_agent(),
            &MachineAlerts::default(),
        );
        let prompt = |i: usize| tab["rows"][i]["removePrompt"].as_str().unwrap().to_owned();
        assert_eq!(
            prompt(0),
            "Remove lab-a? It leaves the cockpit and its token is deleted from the credential store."
        );
        assert_eq!(
            prompt(1),
            "Remove lab-b? It leaves the cockpit and any token it has is deleted from the credential store."
        );
        assert_eq!(prompt(2), "Remove lab-c? It leaves the cockpit.");
        // The Hosts badge still reads an unread token as no token; the Sources
        // row is pinned in `a_hosts_sources_row_does_not_call_an_unread_token_missing`.
        assert_eq!(tab["rows"][1]["tokenStored"], false);
    }

    /// #819: the host confirm names only what removing THAT host costs.
    #[test]
    fn a_hosts_remove_prompt_names_only_what_it_has() {
        let mut alerts = MachineAlerts::default();
        let bare = Host::new("lab-edge", "100.64.0.9");
        assert_eq!(
            host_remove_prompt(&bare, StoredKey::Absent, &alerts),
            "Remove lab-edge? It leaves the cockpit."
        );
        // A plain-HTTP host with a token: no pin is mentioned.
        assert_eq!(
            host_remove_prompt(&bare, StoredKey::Stored, &alerts),
            "Remove lab-edge? It leaves the cockpit and its token is deleted from the credential store."
        );
        // A paired host without a token: no token is mentioned.
        let mut paired = Host::new("ubu-01", "100.64.0.1");
        paired.tls_fingerprint = Some("45:39:AF".into());
        assert_eq!(
            host_remove_prompt(&paired, StoredKey::Absent, &alerts),
            "Remove ubu-01? It leaves the cockpit and its pinned certificate is forgotten."
        );
        // A store that would not answer is not "no token": removal deletes
        // whatever is there.
        assert_eq!(
            host_remove_prompt(&bare, StoredKey::Unread, &alerts),
            "Remove lab-edge? It leaves the cockpit and any token it has is deleted from the credential store."
        );
        // Alert overrides, or only an acknowledged warning, are a cost too.
        alerts.overrides.insert(
            bare.id.to_string(),
            store::machine_alerts::MachineThresholds::default(),
        );
        assert_eq!(
            host_remove_prompt(&bare, StoredKey::Absent, &alerts),
            "Remove lab-edge? It leaves the cockpit and its alert settings are forgotten."
        );
        let mut acked = MachineAlerts::default();
        acked.acknowledged_warnings.insert(
            paired.id.to_string(),
            store::machine_alerts::AcknowledgedWarnings::default(),
        );
        assert_eq!(
            host_remove_prompt(&paired, StoredKey::Stored, &acked),
            "Remove ubu-01? It leaves the cockpit, its token is deleted from the credential store, its pinned certificate is forgotten and its alert settings are forgotten."
        );
    }

    #[test]
    fn the_services_tab_lists_every_configured_vendor() {
        let (settings, hosts, repos, stored) = sample();
        let mut vendor =
            StatusVendor::new("Railway", "https://status.railway.app", "abc123", "API");
        vendor.enabled = false;
        let vm = view(
            StoreSections {
                vendors: std::slice::from_ref(&vendor),
                ..sections(&settings, &hosts, &repos)
            },
            &stored,
            &facts(),
            CrashFacts::default(),
            no_updates(),
        );
        let rows = vm["services"]["rows"].as_array().expect("rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], json!(vendor.id.to_string()));
        assert_eq!(rows[0]["label"], "Railway");
        assert_eq!(rows[0]["baseUrl"], "https://status.railway.app");
        assert_eq!(
            rows[0]["component"], "API",
            "the component's name at the moment it was picked, so a vendor's \
             later rename is visible rather than resolved by guesswork"
        );
        assert_eq!(rows[0]["enabled"], json!(false));
    }

    /// A store with no vendors says so — it does not render an empty list under
    /// a heading and leave the operator to infer whether anything is watched.
    #[test]
    fn a_store_with_no_vendors_says_so_rather_than_showing_nothing() {
        let (settings, hosts, repos, stored) = sample();
        let vm = view_of(&settings, &hosts, &repos, &stored, &facts());
        assert_eq!(vm["services"]["rows"].as_array().expect("rows").len(), 0);
        assert!(vm["services"]["empty"]
            .as_str()
            .expect("an empty line")
            .contains("No status pages"));
    }

    // MARK: - the Accounts tab

    /// One GitHub account pointing at its own credential item — what
    /// `store::source_save` mints for a created account.
    fn account(label: &str) -> VendorAccount {
        let account = VendorAccount::new(VendorKind::GitHub, label, "");
        VendorAccount {
            secret_account: SecretKey::VendorToken(account.id).account(),
            ..account
        }
    }

    fn owned_by(account: &VendorAccount, slug: &str) -> TrackedRepo {
        TrackedRepo {
            account_id: Some(account.id),
            ..TrackedRepo::new(slug)
        }
    }

    /// The issue's fixture: one account and the two repos it fetches.
    fn one_account_and_two_repos() -> (VendorAccount, Vec<TrackedRepo>) {
        let account = account("work");
        let repos = vec![
            owned_by(&account, "acme/widget"),
            owned_by(&account, "acme/gadget"),
        ];
        (account, repos)
    }

    /// [`view`] over one account list — every Accounts-tab test's shape.
    fn accounts_view(
        accounts: &[VendorAccount],
        repos: &[TrackedRepo],
        stored: &StoredSecrets,
    ) -> Value {
        let settings = sample().0;
        view(
            StoreSections {
                accounts,
                ..sections(&settings, &[], repos)
            },
            stored,
            &facts(),
            CrashFacts::default(),
            no_updates(),
        )
    }

    fn account_rows(vm: &Value) -> Vec<Value> {
        vm["accounts"]["rows"].as_array().expect("rows").clone()
    }

    /// The sentence the account's Remove source step shows, if removal costs
    /// something.
    fn remove_help(vm: &Value, id: Uuid) -> Option<String> {
        vm["connections"]["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|row| row["entityId"] == id.to_string())
            .expect("the account's row")["walk"]["removeHelp"]
            .as_str()
            .map(str::to_owned)
    }

    /// #863: the bulk re-home picks exactly what the unattributed list shows
    /// (no account, or one that was removed) and nothing already attributed.
    #[test]
    fn rehome_unattributed_picks_exactly_the_listed_repos() {
        let (work, mut repos) = one_account_and_two_repos();
        let accounts = vec![work.clone(), account("personal")];
        repos.push(TrackedRepo::new("acme/orphan"));
        let mut gone = TrackedRepo::new("acme/removed");
        gone.account_id = Some(Uuid::from_u128(404));
        repos.push(gone);
        let target = accounts[1].id;

        let moved = rehome_unattributed(&repos, &accounts, target).expect("moves");
        assert_eq!(
            moved,
            vec!["acme/orphan".to_owned(), "acme/removed".to_owned()]
        );
        let tab = accounts_tab(&accounts, &repos, &StoredSecrets::default());
        assert_eq!(
            tab["unattributed"].as_array().expect("rows").len(),
            moved.len()
        );
    }

    #[test]
    fn rehome_unattributed_refuses_an_unknown_account_and_an_empty_list() {
        let (work, mut repos) = one_account_and_two_repos();
        repos.push(TrackedRepo::new("acme/orphan"));
        assert_eq!(
            rehome_unattributed(&repos, std::slice::from_ref(&work), Uuid::from_u128(1)),
            Err(store::accounts::UNKNOWN_ACCOUNT.to_owned())
        );
        let (work, repos) = one_account_and_two_repos();
        assert_eq!(
            rehome_unattributed(&repos, std::slice::from_ref(&work), work.id),
            Err(NOTHING_TO_REHOME_MESSAGE.to_owned())
        );
    }

    /// #863: the card, the unwatch button and the bulk re-home are all worded
    /// by Rust.
    #[test]
    fn the_accounts_tab_words_fetch_here_unwatch_and_fetch_all() {
        let (work, repos) = one_account_and_two_repos();
        let tab = accounts_tab(&[work], &repos, &StoredSecrets::default());
        for field in ["fetchHereLabel", "orgRemoveButtonLabel", "fetchAllLabel"] {
            assert!(
                tab[field].as_str().is_some_and(|label| !label.is_empty()),
                "{field} is empty"
            );
        }
        let options = tab["fetchAllOptions"].as_array().expect("options");
        assert_eq!(
            options[0]["value"],
            json!(""),
            "the placeholder comes first"
        );
        assert!(options
            .iter()
            .all(|o| o["label"] != json!(UNATTRIBUTED_LABEL)));
    }

    #[test]
    fn rehomed_status_counts() {
        assert_eq!(rehomed_status(1, "work"), "Moved 1 repo to work.");
        assert_eq!(rehomed_status(3, "work"), "Moved 3 repos to work.");
    }

    /// The reason this function exists at all: a repo whose account is removed
    /// is unattributed, and the operator is owed that list *before* the removal
    /// rather than after.
    #[test]
    fn removing_an_account_reports_the_repos_it_orphans() {
        let (account, repos) = one_account_and_two_repos();
        assert_eq!(
            account_removal_impact(&repos, account.id),
            vec!["acme/widget".to_owned(), "acme/gadget".to_owned()]
        );
    }

    /// Only the repos this account actually fetches. An unattributed repo is
    /// already unattributed — counting it would overstate the damage — and one
    /// belonging to another account is not this removal's business.
    #[test]
    fn the_impact_counts_only_the_repos_this_account_fetches() {
        let (work, mut repos) = one_account_and_two_repos();
        let personal = account("personal");
        repos.push(owned_by(&personal, "acme/pipe-fitting"));
        repos.push(TrackedRepo::new("acme/orphan"));

        assert_eq!(
            account_removal_impact(&repos, personal.id),
            vec!["acme/pipe-fitting".to_owned()]
        );
        assert_eq!(account_removal_impact(&repos, work.id).len(), 2);
        assert!(account_removal_impact(&repos, Uuid::from_u128(999)).is_empty());
    }

    /// `stored` is the credential badge and is never defaulted: an account with
    /// no token yet is `false`, not a row missing the key.
    #[test]
    fn the_settings_view_reports_whether_each_account_has_a_credential() {
        let (account, repos) = one_account_and_two_repos();
        let one = std::slice::from_ref(&account);

        let vm = accounts_view(one, &repos, &StoredSecrets::default());
        let rows = account_rows(&vm);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], json!(account.id.to_string()));
        assert_eq!(rows[0]["label"], "work");
        assert_eq!(rows[0]["vendor"], "github");
        assert_eq!(rows[0]["enabled"], json!(true));
        assert_eq!(
            rows[0]["stored"],
            json!(false),
            "an account with no token yet is false, not absent from the payload"
        );

        let stored = StoredSecrets {
            account_keys: [(account.id, StoredKey::Stored)].into_iter().collect(),
            ..StoredSecrets::default()
        };
        let rows = account_rows(&accounts_view(one, &repos, &stored));
        assert_eq!(rows[0]["stored"], json!(true));
    }

    /// The row carries the consequence before anything is clicked, so the
    /// operator decides knowingly rather than discovering it afterwards.
    #[test]
    fn an_account_row_names_the_repos_its_removal_would_orphan() {
        let (account, repos) = one_account_and_two_repos();
        let rows = account_rows(&accounts_view(
            std::slice::from_ref(&account),
            &repos,
            &StoredSecrets::default(),
        ));
        let slugs: Vec<&str> = rows[0]["repos"]
            .as_array()
            .expect("repo rows")
            .iter()
            .map(|repo| repo["slug"].as_str().expect("slug"))
            .collect();
        assert_eq!(
            slugs,
            vec!["acme/widget", "acme/gadget"],
            "the slugs themselves, not just a count — a number names nothing"
        );
        let vm = accounts_view(
            std::slice::from_ref(&account),
            &repos,
            &StoredSecrets::default(),
        );
        let prompt = remove_help(&vm, account.id).expect("a prompt");
        assert!(prompt.contains("acme/widget"), "{prompt}");
        assert!(prompt.contains("acme/gadget"), "{prompt}");
    }

    fn discovered(full_name: &str, owner: &str, is_org: bool, archived: bool) -> github::RepoRef {
        github::RepoRef {
            full_name: full_name.into(),
            owner_login: owner.into(),
            owner_is_org: is_org,
            archived,
        }
    }

    /// The search's whole vocabulary in one answer: checked (tracked by this
    /// account, with the untrack consequence when workflows are configured),
    /// foreign (another account's, named), by-name (tracked but not in this
    /// token's grants), archived, and offered (granted, untracked).
    #[test]
    fn search_marks_tracked_foreign_and_archived() {
        let mut mine = account("work");
        mine.orgs = Some(vec!["acme".into()]);
        let other = account("personal");
        let repos = vec![
            TrackedRepo {
                account_id: Some(mine.id),
                watched_workflows: Some(vec!["release.yml".into()]),
                ..TrackedRepo::new("acme/gadget")
            },
            TrackedRepo {
                account_id: Some(other.id),
                ..TrackedRepo::new("acme/other")
            },
            TrackedRepo {
                account_id: Some(mine.id),
                ..TrackedRepo::new("acme/byname")
            },
        ];
        let found = github::AccessibleRepos {
            repos: vec![
                discovered("acme/fresh", "acme", true, false),
                discovered("acme/gadget", "acme", true, false),
                discovered("acme/other", "acme", true, true),
                discovered("beta/tool", "beta", true, false),
                discovered("jdoe/dotfiles", "jdoe", false, false),
            ],
            truncated: false,
        };
        let accounts = [mine.clone(), other.clone()];

        let answer = search_answer(&mine, &found, &repos, &accounts, "ACME");
        assert_eq!(answer["id"], json!(mine.id.to_string()));
        assert_eq!(answer["query"], "ACME");
        let rows = answer["results"].as_array().expect("result rows");
        assert!(
            !rows.iter().any(|row| row["slug"] == "beta/tool"),
            "only what matches"
        );
        let row = |slug: &str| {
            rows.iter()
                .find(|row| row["slug"] == slug)
                .unwrap_or_else(|| panic!("no row for {slug}"))
                .clone()
        };
        let gadget = row("acme/gadget");
        assert_eq!(gadget["tracked"], json!(true));
        assert!(gadget["trackedBy"].is_null());
        assert_eq!(gadget["granted"], json!(true));
        let prompt = gadget["untrackPrompt"].as_str().expect("a consequence");
        assert!(prompt.contains("release.yml"), "{prompt}");
        assert_eq!(
            (gadget["matchStart"].clone(), gadget["matchEnd"].clone()),
            (json!(0), json!(4))
        );

        let foreign = row("acme/other");
        assert_eq!(foreign["tracked"], json!(false));
        assert_eq!(foreign["trackedBy"], json!("personal"));
        assert_eq!(foreign["archived"], json!(true));

        let byname = row("acme/byname");
        assert_eq!(byname["tracked"], json!(true));
        assert_eq!(
            byname["granted"],
            json!(false),
            "tracked by name, outside this token's grants — shown, not vanished"
        );
        assert!(byname["untrackPrompt"].is_null(), "no workflows, no prompt");

        let fresh = row("acme/fresh");
        assert_eq!(fresh["tracked"], json!(false));
        assert!(fresh["trackedBy"].is_null());
        // Three granted acme repos and the tracked-by-name one, of the five
        // the token can read.
        assert_eq!(answer["countLabel"], "4 of 5 match");
        assert!(answer["moreLabel"].is_null());
    }

    #[test]
    fn search_puts_this_accounts_tracked_first_then_slug_order() {
        let mine = account("work");
        let repos = vec![owned_by(&mine, "acme/zeta")];
        let found = github::AccessibleRepos {
            repos: vec![
                discovered("acme/mid", "acme", true, false),
                discovered("acme/zeta", "acme", true, false),
                discovered("Acme/Alpha", "Acme", true, false),
            ],
            truncated: false,
        };
        let answer = search_answer(&mine, &found, &repos, std::slice::from_ref(&mine), "acme");
        let slugs: Vec<&str> = answer["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["slug"].as_str().unwrap())
            .collect();
        assert_eq!(slugs, ["acme/zeta", "Acme/Alpha", "acme/mid"]);
    }

    #[test]
    fn search_caps_results_and_says_how_many_more() {
        let mine = account("work");
        let found = github::AccessibleRepos {
            repos: (0..900)
                .map(|i| discovered(&format!("acme/repo-{i:03}"), "acme", true, false))
                .collect(),
            truncated: false,
        };
        let answer = search_answer(&mine, &found, &[], std::slice::from_ref(&mine), "repo");
        assert_eq!(
            answer["results"].as_array().unwrap().len(),
            SEARCH_RESULT_CAP
        );
        assert_eq!(SEARCH_RESULT_CAP, 50);
        assert_eq!(answer["countLabel"], "900 of 900 match");
        assert_eq!(answer["moreLabel"], "850 more match — keep typing");
        // An empty box answers nothing and says nothing.
        let empty = search_answer(&mine, &found, &[], std::slice::from_ref(&mine), "  ");
        assert!(empty["results"].as_array().unwrap().is_empty());
        assert!(empty["countLabel"].is_null());
        assert!(empty["moreLabel"].is_null());
    }

    #[test]
    fn search_offers_add_by_name_only_for_an_unlisted_full_slug() {
        let mine = account("work");
        let other = account("personal");
        let repos = vec![owned_by(&other, "beta/elsewhere")];
        let found = github::AccessibleRepos {
            repos: vec![discovered("acme/gadget", "acme", true, false)],
            truncated: false,
        };
        let accounts = [mine.clone(), other];
        let ask = |query: &str| {
            search_answer(&mine, &found, &repos, &accounts, query)["addByName"].clone()
        };
        let offer = ask(" globex/ledger ");
        assert_eq!(offer["slug"], "globex/ledger");
        assert_eq!(offer["label"], "Add globex/ledger by name");
        assert!(ask("acme/gadget").is_null(), "listed: tick it instead");
        assert!(ask("ACME/Gadget").is_null(), "listed, in any case");
        assert!(ask("beta/elsewhere").is_null(), "already tracked");
        assert!(ask("cargo").is_null(), "not a full owner/name");
        assert!(ask("acme/").is_null());
    }

    #[test]
    fn the_truncated_note_names_the_cap() {
        assert!(
            DISCOVERY_TRUNCATED_NOTE.contains("5,000"),
            "{DISCOVERY_TRUNCATED_NOTE}"
        );
    }

    /// The organizations offered on the card: one this account watches, one
    /// another account watches (named), and never a person's login.
    #[test]
    fn discovered_orgs_say_who_watches_them() {
        let mut mine = account("work");
        mine.orgs = Some(vec!["acme".into()]);
        let mut home = account("home");
        home.orgs = Some(vec!["BETA".into()]);
        let found = github::AccessibleRepos {
            repos: vec![
                discovered("acme/r", "acme", true, false),
                discovered("beta/x", "beta", true, false),
                discovered("jdoe/dotfiles", "jdoe", false, false),
            ],
            truncated: false,
        };
        let summary = discovery_summary(&mine, &found, &[mine.clone(), home]);
        assert_eq!(
            summary["orgs"],
            json!([
                {"name": "acme", "selected": true, "selectedBy": null},
                {"name": "beta", "selected": false, "selectedBy": "home"},
            ])
        );
    }

    #[test]
    fn the_summary_counts_and_formats_the_total() {
        let mut mine = account("work");
        mine.orgs = Some(vec!["acme".into()]);
        let found = github::AccessibleRepos {
            repos: (0..1031)
                .map(|i| discovered(&format!("acme/r{i}"), "acme", true, false))
                .collect(),
            truncated: false,
        };
        let summary = discovery_summary(&mine, &found, std::slice::from_ref(&mine));
        assert_eq!(summary["id"], json!(mine.id.to_string()));
        assert_eq!(summary["total"], json!(1031));
        assert_eq!(summary["totalLabel"], "This token can read 1,031 repos");
        assert!(summary["truncatedNote"].is_null());
        assert!(summary["reason"].is_null());
        assert_eq!(
            summary["orgs"],
            json!([{"name": "acme", "selected": true, "selectedBy": null}])
        );
        let one = github::AccessibleRepos {
            repos: vec![discovered("acme/r", "acme", true, false)],
            truncated: false,
        };
        assert_eq!(
            discovery_summary(&mine, &one, std::slice::from_ref(&mine))["totalLabel"],
            "This token can read 1 repo"
        );
    }

    #[test]
    fn a_truncated_discovery_says_so_rather_than_reading_as_complete() {
        let mine = account("work");
        let found = github::AccessibleRepos {
            repos: Vec::new(),
            truncated: true,
        };
        let summary = discovery_summary(&mine, &found, std::slice::from_ref(&mine));
        assert!(
            summary["truncatedNote"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "a capped walk must say so, or it reads as covered-everything"
        );
    }

    #[test]
    fn account_rows_group_repos_by_owner() {
        let mine = account("work");
        let repos = vec![
            owned_by(&mine, "acme/b"),
            owned_by(&mine, "jdoe/x"),
            owned_by(&mine, "acme/a"),
        ];
        let rows = account_rows(&accounts_view(
            std::slice::from_ref(&mine),
            &repos,
            &StoredSecrets::default(),
        ));
        let groups = rows[0]["repoGroups"].as_array().expect("groups");
        let shape: Vec<(String, String, Vec<String>)> = groups
            .iter()
            .map(|g| {
                (
                    g["owner"].as_str().unwrap().to_owned(),
                    g["label"].as_str().unwrap().to_owned(),
                    g["repos"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|r| r["slug"].as_str().unwrap().to_owned())
                        .collect(),
                )
            })
            .collect();
        assert_eq!(
            shape,
            vec![
                (
                    "acme".into(),
                    "acme · 2".into(),
                    vec!["acme/a".into(), "acme/b".into()]
                ),
                ("jdoe".into(), "jdoe · 1".into(), vec!["jdoe/x".into()]),
            ]
        );
        // The flat list stays, for the tracked check.
        assert_eq!(rows[0]["repos"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn the_repos_screen_labels_are_rusts() {
        let mine = account("work");
        let vm = accounts_view(std::slice::from_ref(&mine), &[], &StoredSecrets::default());
        let tab = &vm["accounts"];
        assert_eq!(tab["reposHeading"], "Watched repos");
        assert_eq!(tab["searchLabel"], "Add a repo");
        assert_eq!(tab["searchPlaceholder"], "Type part of a repo name");
        assert_eq!(tab["untrackLabel"], "Stop tracking");
        assert_eq!(tab["watchingLabel"], "watching");
        assert!(
            tab["pollLabel"].as_str().is_some_and(|s| !s.is_empty()),
            "the watched-repo checkbox needs a caption and accessible name"
        );
        assert_eq!(
            tab["discoverFailedLabel"],
            "Couldn't read what this token can access. Open this account again to retry."
        );
        // The modal's own words went with it.
        for retired in [
            "configureReposLabel",
            "pickerHeading",
            "closeLabel",
            "slugLabel",
            "addLabel",
        ] {
            assert!(tab.get(retired).is_none(), "{retired} outlived the modal");
        }
    }

    /// Every branch of the checkbox: add, adopt, refuse-foreign, remove, and
    /// the idempotent no-ops that make a double-click harmless.
    #[test]
    fn a_tracked_checkbox_change_resolves_to_exactly_one_action() {
        let mine = account("work");
        let other = account("personal");
        let accounts = [mine.clone(), other.clone()];
        let repos = vec![
            TrackedRepo {
                account_id: Some(mine.id),
                ..TrackedRepo::new("acme/mine")
            },
            TrackedRepo {
                account_id: Some(other.id),
                ..TrackedRepo::new("acme/theirs")
            },
            TrackedRepo::new("acme/orphan"),
        ];

        match tracked_change("acme/new", mine.id, true, &repos, &accounts) {
            Ok(TrackChange::Add(repo)) => {
                assert_eq!(repo.slug, "acme/new");
                assert_eq!(repo.account_id, Some(mine.id));
            }
            wrong => panic!("expected Add, got {wrong:?}"),
        }
        assert!(
            matches!(
                tracked_change("acme/mine", mine.id, true, &repos, &accounts),
                Ok(TrackChange::Noop)
            ),
            "re-checking what is already checked is not an error"
        );
        assert!(
            matches!(
                tracked_change("acme/orphan", mine.id, true, &repos, &accounts),
                Ok(TrackChange::Adopt(slug)) if slug == "acme/orphan"
            ),
            "checking an unattributed repo is the explicit adoption the pass refuses to guess"
        );
        let err = tracked_change("acme/theirs", mine.id, true, &repos, &accounts)
            .expect_err("another account's repo is refused");
        assert!(
            err.contains("personal"),
            "the refusal names the owner: {err}"
        );
        assert!(
            tracked_change("not-a-slug", mine.id, true, &repos, &accounts).is_err(),
            "an invalid name is refused, not stored"
        );

        assert!(matches!(
            tracked_change("acme/mine", mine.id, false, &repos, &accounts),
            Ok(TrackChange::Remove(slug)) if slug == "acme/mine"
        ));
        assert!(
            matches!(
                tracked_change("acme/gone", mine.id, false, &repos, &accounts),
                Ok(TrackChange::Noop)
            ),
            "unchecking what is not tracked is not an error"
        );
        assert!(
            tracked_change("acme/theirs", mine.id, false, &repos, &accounts).is_err(),
            "another account's repo is not this checkbox's to remove"
        );
        assert!(
            tracked_change("acme/orphan", mine.id, false, &repos, &accounts).is_err(),
            "an unattributed repo's removal belongs to the portfolio, not a picker"
        );
    }

    /// The stored selection always renders — the panel must be editable
    /// offline, so the checked rows never depend on a discovery request.
    #[test]
    fn an_accounts_row_carries_its_selected_orgs() {
        let mut watching = account("work");
        watching.orgs = Some(vec!["acme".into(), "beta".into()]);
        let fresh = account("personal");
        let rows = account_rows(&accounts_view(
            &[watching, fresh],
            &[],
            &StoredSecrets::default(),
        ));
        assert_eq!(rows[0]["orgs"], json!(["acme", "beta"]));
        assert_eq!(
            rows[1]["orgs"],
            json!([]),
            "never-configured renders as an empty list, not a missing key"
        );
    }

    /// First-owner-wins-at-poll was the alternative; a refusal at the gate is
    /// visible, testable, and keeps the poll planner free of tie-break policy.
    #[test]
    fn an_org_already_watched_by_another_account_is_refused() {
        let mut work = account("work");
        work.orgs = Some(vec!["acme".into()]);
        let personal = account("personal");
        let accounts = [work.clone(), personal.clone()];

        let err = validated_org("acme", personal.id, &accounts).expect_err("must refuse");
        assert!(err.contains("work"), "the refusal names the owner: {err}");
        assert_eq!(
            validated_org(" acme ", work.id, &accounts).expect("own selection is fine"),
            "acme",
            "trimmed, and re-selecting on the owning account is not a conflict"
        );
        assert!(
            validated_org("   ", personal.id, &accounts).is_err(),
            "a stray space is not an organization"
        );
        assert_eq!(
            validated_org("beta", personal.id, &accounts).expect("a free org"),
            "beta"
        );
    }

    /// The removal consequence now has two halves, worded from one place: the
    /// repos that become unattributed, and the orgs whose runner watching
    /// stops with the account's token.
    #[test]
    fn the_removal_prompt_names_the_orgs_that_stop_being_watched() {
        let mut watching = account("work");
        watching.orgs = Some(vec!["acme".into()]);
        let vm = accounts_view(
            std::slice::from_ref(&watching),
            &[],
            &StoredSecrets::default(),
        );
        let prompt = remove_help(&vm, watching.id).expect("a prompt");
        assert!(prompt.contains("acme"), "{prompt}");

        let status = account_removed_status("work", &[], &["acme".to_owned()]);
        assert!(status.contains("acme"), "{status}");
        assert_eq!(
            account_removed_status("work", &[], &[]),
            "Removed work.",
            "no orgs, no repos — no clause invented for either"
        );
    }

    /// Null, not an empty warning: an account nothing depends on is removed the
    /// way a host is, and a confirmation step over no consequence is noise that
    /// teaches the operator to click through the one that matters.
    #[test]
    fn an_account_with_no_repos_has_nothing_to_warn_about() {
        let account = account("spare");
        let vm = accounts_view(
            std::slice::from_ref(&account),
            &[],
            &StoredSecrets::default(),
        );
        assert_eq!(account_rows(&vm)[0]["repos"], json!([]));
        assert_eq!(remove_help(&vm, account.id), None);
    }

    /// The removal's own receipt names them too. The row said it beforehand;
    /// this is what the operator is left holding after.
    #[test]
    fn the_removal_status_names_what_was_left_unattributed() {
        let line = account_removed_status("work", &[], &[]);
        assert_eq!(line, "Removed work.");

        let line = account_removed_status("work", &["acme/widget".to_owned()], &[]);
        assert!(line.starts_with("Removed work."), "{line}");
        assert!(line.contains("acme/widget"), "{line}");
        assert!(line.contains("unattributed"), "{line}");
    }

    /// A credential store that would not answer is not "no token stored": the
    /// steps say so and Next does not demand a new token, so the account can
    /// still be renamed or its organizations changed. The row says `Not read`.
    #[test]
    fn a_store_that_will_not_answer_is_not_a_missing_token_on_the_steps() {
        let (work, repos) = one_account_and_two_repos();
        let stored = StoredSecrets {
            account_keys: [(work.id, StoredKey::Unread)].into_iter().collect(),
            ..StoredSecrets::default()
        };
        let vm = accounts_view(std::slice::from_ref(&work), &repos, &stored);
        let row = vm["connections"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["entityId"] == work.id.to_string())
            .unwrap()
            .clone();
        let secret = &row["walk"]["parts"][0]["secret"];
        assert_eq!(secret["stored"], true, "the step must not demand a token");
        assert!(secret["storedLabel"]
            .as_str()
            .unwrap()
            .contains("didn\u{2019}t answer"));
        assert_eq!(row["status"], row_status_not_read());
        // ...and the card's token badge, which is neither "stored" nor "none".
        let card = &account_rows(&vm)[0];
        assert_eq!(card["unread"], true);
        assert_eq!(card["stored"], false);

        // An account whose item name nothing recognises is a distinct finding:
        // it stays absent, so the repair path still asks for a token.
        let vm = accounts_view(
            std::slice::from_ref(&work),
            &repos,
            &StoredSecrets::default(),
        );
        let walk = &vm["connections"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["entityId"] == work.id.to_string())
            .unwrap()["walk"];
        assert_eq!(walk["parts"][0]["secret"]["stored"], false);
        assert_eq!(account_rows(&vm)[0]["unread"], false);
    }

    /// A store with no accounts has no row, and the steps Add source opens have
    /// none either: the account is created at Finish, so they name no row.
    #[test]
    fn a_store_with_no_accounts_offers_steps_that_name_no_row() {
        let vm = accounts_view(&[], &[], &StoredSecrets::default());
        assert!(account_rows(&vm).is_empty());
        let walk = &catalog_entry(&vm, "account")["walk"];
        assert!(walk["row"].is_null());
        assert_eq!(walk["added"], false);
        assert_eq!(walk["pick"], false);
        assert!(walk["cardLabel"].is_null(), "a new account has no card yet");
        assert_eq!(walk["parts"][0]["secret"]["stored"], false);
        assert_eq!(walk["parts"][0]["inputs"][0]["value"], "");
        assert_eq!(walk["parts"][1]["inputs"][0]["value"], "");
    }

    /// Each account's row carries its own steps, filled from that account, so
    /// opening one cannot show or edit another's.
    #[test]
    fn each_account_row_carries_steps_keyed_by_that_account() {
        let (mut work, repos) = one_account_and_two_repos();
        work.orgs = Some(vec!["acme".to_owned(), "globex".to_owned()]);
        let personal = account("personal");
        let stored = StoredSecrets {
            account_keys: [(work.id, StoredKey::Stored)].into_iter().collect(),
            ..StoredSecrets::default()
        };
        let vm = accounts_view(&[work.clone(), personal.clone()], &repos, &stored);
        let rows = vm["connections"]["rows"].as_array().unwrap();
        let walk_of = |id: Uuid| {
            rows.iter()
                .find(|row| row["entityId"] == id.to_string())
                .unwrap()["walk"]
                .clone()
        };
        let (a, b) = (walk_of(work.id), walk_of(personal.id));
        assert_eq!(a["row"], work.id.to_string());
        assert_eq!(b["row"], personal.id.to_string());
        assert_eq!(a["added"], true);
        assert_eq!(a["parts"][0]["inputs"][0]["value"], "work");
        assert_eq!(a["parts"][1]["inputs"][0]["value"], "acme, globex");
        assert_eq!(a["parts"][0]["secret"]["stored"], true);
        assert_eq!(b["parts"][0]["inputs"][0]["value"], "personal");
        assert_eq!(b["parts"][1]["inputs"][0]["value"], "");
        assert_eq!(b["parts"][0]["secret"]["stored"], false);
        // The removal that costs something says so on the Remove step.
        assert!(a["removeHelp"].as_str().unwrap().contains("acme/widget"));
        assert!(b["removeHelp"].is_null());
    }

    /// The vendor id on the wire is the store's own spelling. Two copies of it
    /// is how the payload starts naming a vendor `VendorKind` refuses.
    #[test]
    fn the_vendor_id_is_the_one_the_store_serialises() {
        assert_eq!(
            serde_json::to_value(VendorKind::GitHub).expect("serialize"),
            json!(vendor_id(VendorKind::GitHub))
        );
    }

    // MARK: each part's last read (#855)

    /// The part each source's walk can say a last read for, as `(kind, id)`:
    /// every one of the parts whose module keeps a last read. GitHub's Token
    /// and Organizations, Azure's Monthly budget, This machine and Service
    /// health are not here, because nothing records one.
    const READ_PARTS: [(&str, &str); 14] = [
        ("anthropic", "api"),
        ("anthropic", "subscription"),
        ("anthropic", "local"),
        ("openai", "api"),
        ("openai", "subscription"),
        ("copilot", "org"),
        ("copilot", "personal"),
        ("copilot", "billed"),
        ("neon", "neon"),
        ("sentry", "usage"),
        ("sentry", "crons"),
        ("vercel", "vercel"),
        ("azure", "export"),
        ("actionsBilling", "billing"),
    ];

    /// A store with every source set up and every part on.
    fn everything_on() -> (Settings, StoredSecrets) {
        let settings = Settings {
            neon_org_id: "org-abc".into(),
            sentry_org_slug: "acme".into(),
            sentry_usage_enabled: true,
            sentry_crons_enabled: true,
            vercel_team_id: "team-abc".into(),
            azure_storage_account: "acmestorage".into(),
            azure_cost_container: "cost-exports".into(),
            actions_billing_org: "acme".into(),
            claude_plan_usage_enabled: true,
            claude_local_logs_enabled: true,
            codex_plan_usage_enabled: true,
            copilot_org_enabled: true,
            copilot_seat_enabled: true,
            copilot_personal_billing_enabled: true,
            copilot_username: "octocat".into(),
            ..Settings::default()
        };
        let stored = StoredSecrets {
            neon: StoredKey::Stored,
            sentry: StoredKey::Stored,
            vercel: StoredKey::Stored,
            actions_billing: StoredKey::Stored,
            anthropic_admin: StoredKey::Stored,
            openai_admin: StoredKey::Stored,
            copilot_personal: StoredKey::Stored,
            ..StoredSecrets::default()
        };
        (settings, stored)
    }

    fn view_with_reads(settings: &Settings, stored: &StoredSecrets, reads: &PartReads) -> Value {
        view(
            StoreSections {
                part_reads: reads,
                ..sections(settings, &[], &[])
            },
            stored,
            &facts(),
            CrashFacts::default(),
            no_updates(),
        )
    }

    fn walk_part_of(vm: &Value, kind: &str, id: &str) -> Value {
        catalog_entry(vm, kind)["walk"]["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{kind} has no part {id}"))
    }

    fn failed(text: &str) -> PartRead {
        PartRead {
            last_updated: None,
            last_error: Some(text.into()),
        }
    }

    #[test]
    fn a_part_never_read_has_no_line_and_so_never_says_ok() {
        assert_eq!(last_read_line(&PartRead::default(), 1_000), None);
    }

    #[test]
    fn an_error_is_the_stored_sentence_exactly() {
        let line = last_read_line(&failed("GitHub refused the token."), 1_000).unwrap();
        assert_eq!(
            line,
            json!({"text": "GitHub refused the token.", "attention": true})
        );
    }

    #[test]
    fn a_success_is_a_short_line_with_its_age_frozen_at_the_payload() {
        let read = PartRead {
            last_updated: Some(700),
            last_error: None,
        };
        assert_eq!(
            last_read_line(&read, 1_000).unwrap(),
            json!({"text": "Read OK 5m ago", "attention": false})
        );
    }

    #[test]
    fn a_success_that_carries_an_explanation_keeps_it_beside_its_age() {
        let read = PartRead {
            last_updated: Some(2_800),
            last_error: Some("Answered, but nothing was measured.".into()),
        };
        let line = last_read_line(&read, 10_000).unwrap();
        assert_eq!(line["text"], "Answered, but nothing was measured.");
        assert_eq!(line["detail"], "Last read OK 2h ago");
    }

    #[test]
    fn a_clock_behind_the_read_is_zero_seconds_and_not_a_wrap() {
        let read = PartRead {
            last_updated: Some(2_000),
            last_error: None,
        };
        assert_eq!(
            last_read_line(&read, 1_000).unwrap()["text"],
            "Read OK 0s ago"
        );
    }

    /// Neon's consumption and invoice, and Actions billing's usage and budget,
    /// are one part each: a failure of either is the part's, and a half that
    /// has not read cannot hide the other's.
    #[test]
    fn two_reads_that_make_one_part_report_a_failure_of_either() {
        let ok = |at| PartRead {
            last_updated: Some(at),
            last_error: None,
        };
        let both = PartRead::both(Some(ok(900)), Some(failed("Invoice refused."))).unwrap();
        assert_eq!(both.last_error.as_deref(), Some("Invoice refused."));
        assert_eq!(both.last_updated, Some(900));
        let older = PartRead::both(Some(ok(900)), Some(ok(500))).unwrap();
        assert_eq!(older.last_updated, Some(500));
        assert_eq!(PartRead::both(None, None), None);
        assert_eq!(PartRead::both(Some(ok(1)), None), Some(ok(1)));
    }

    /// For every part whose module records a last read, a recorded error
    /// reaches that part of the walk, in the stored words.
    #[test]
    fn every_read_part_carries_its_recorded_error_on_the_walk() {
        let (settings, stored) = everything_on();
        let reads = PartReads {
            now: 1_000,
            reads: READ_PARTS
                .iter()
                .map(|(kind, id)| (*kind, *id, failed(&format!("error for {kind}/{id}"))))
                .collect(),
        };
        let vm = view_with_reads(&settings, &stored, &reads);
        for (kind, id) in READ_PARTS {
            let part = walk_part_of(&vm, kind, id);
            assert_eq!(part["on"], true, "{kind}/{id} is on in this store");
            assert_eq!(
                part["lastRead"]["text"],
                json!(format!("error for {kind}/{id}")),
                "{kind}/{id}"
            );
        }
        // Nothing else carries one: the parts whose module keeps no last read.
        let carrying: usize = vm["connections"]["catalog"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|e| e["walk"]["parts"].as_array().cloned().unwrap_or_default())
            .filter(|p| !p["lastRead"].is_null())
            .count();
        assert_eq!(carrying, READ_PARTS.len());
    }

    /// The Sources row's status is configuration alone: the same with and
    /// without a recorded read.
    #[test]
    fn a_last_read_never_changes_a_sources_row() {
        let (settings, stored) = everything_on();
        let reads = PartReads {
            now: 1_000,
            reads: READ_PARTS
                .iter()
                .map(|(kind, id)| (*kind, *id, failed("failed")))
                .collect(),
        };
        let without = view_with_reads(&settings, &stored, &PartReads::default());
        let with = view_with_reads(&settings, &stored, &reads);
        assert_eq!(
            with["connections"]["rows"], without["connections"]["rows"],
            "the rows are unchanged"
        );
    }

    /// A part that is off has nothing read, even if a state is still held for
    /// it, and a part that is on with nothing recorded carries no key at all.
    #[test]
    fn no_line_is_built_for_a_part_that_is_off_or_not_read() {
        let reads = PartReads {
            now: 1_000,
            reads: READ_PARTS
                .iter()
                .map(|(kind, id)| (*kind, *id, failed("stale")))
                .collect(),
        };
        let vm = view_with_reads(&Settings::default(), &StoredSecrets::default(), &reads);
        for (kind, id) in READ_PARTS {
            let part = walk_part_of(&vm, kind, id);
            assert!(
                part.get("lastRead").is_none(),
                "{kind}/{id} is off, so nothing was read"
            );
        }
        let (settings, stored) = everything_on();
        let vm = view_with_reads(&settings, &stored, &PartReads::default());
        for (kind, id) in READ_PARTS {
            assert!(walk_part_of(&vm, kind, id).get("lastRead").is_none());
        }
    }

    /// Each polling state reaches the part of the walk it belongs to, and only
    /// that one: a distinct message in every state, read back by `(kind, id)`.
    #[test]
    fn every_polling_state_maps_to_its_own_part() {
        use crate::usage::UsageState;
        use subscription::Provider;
        let msg = |kind: &str, id: &str| format!("failed {kind}/{id}");
        let mut state = UsageState::new();
        state.anthropic_api_mut().failed(msg("anthropic", "api"));
        state
            .plan_mut(Provider::Claude)
            .state
            .failed(msg("anthropic", "subscription"));
        state.apply_claude(None, 900, Some(msg("anthropic", "local")));
        state.openai_api_mut().failed(msg("openai", "api"));
        state
            .plan_mut(Provider::Codex)
            .state
            .failed(msg("openai", "subscription"));
        state.copilot_org_mut().read.failed(msg("copilot", "org"));
        state
            .copilot_plan_mut()
            .read
            .failed(msg("copilot", "personal"));
        state
            .copilot_personal_mut()
            .read
            .failed(msg("copilot", "billed"));
        state.neon_mut().failed(msg("neon", "neon"));
        state.sentry_mut().failed(msg("sentry", "usage"));
        state.vercel_mut().failed(msg("vercel", "vercel"));

        let reads = state.part_reads();
        let usage_parts: Vec<_> = READ_PARTS
            .iter()
            .filter(|(k, id)| {
                !matches!(
                    (*k, *id),
                    ("sentry", "crons") | ("azure", "export") | ("actionsBilling", "billing")
                )
            })
            .collect();
        assert_eq!(reads.len(), usage_parts.len(), "one read for each part");
        for (kind, id) in usage_parts {
            let read = reads
                .iter()
                .find(|(k, p, _)| k == kind && p == id)
                .unwrap_or_else(|| panic!("{kind}/{id} has no read"));
            assert_eq!(read.2.last_error, Some(msg(kind, id)), "{kind}/{id}");
        }

        // Neon is one part over two reads: the invoice alone failing is its failure.
        let mut invoice_only = UsageState::new();
        invoice_only.neon_mut().begin();
        invoice_only
            .neon_invoice_mut()
            .failed("invoice refused".into());
        assert_eq!(
            invoice_only.part_reads(),
            [("neon", "neon", failed("invoice refused"))]
        );
    }

    /// The three panels that keep their own state: each read maps to its own
    /// part, and a panel that gave `None` adds nothing. Whether a panel gives
    /// `None` without a credential is each module's own test.
    #[test]
    fn the_panel_reads_map_to_their_parts_and_none_adds_nothing() {
        let mapped = panel_reads(
            Some(failed("crons")),
            Some(failed("azure")),
            Some(failed("billing")),
        );
        assert_eq!(
            mapped,
            [
                ("sentry", "crons", failed("crons")),
                ("azure", "export", failed("azure")),
                ("actionsBilling", "billing", failed("billing")),
            ]
        );
        assert_eq!(panel_reads(None, Some(failed("azure")), None).len(), 1);
        assert!(panel_reads(None, None, None).is_empty());
    }

    /// The states the loops keep become reads only for a part a pass found
    /// configured and has settled: a fresh state, a provider with no key and a
    /// read still in flight all say nothing.
    #[test]
    fn the_polling_states_give_a_read_only_to_a_part_that_was_read() {
        use crate::usage::UsageState;
        let mut state = UsageState::new();
        assert!(state.part_reads().is_empty(), "nothing has been looked at");

        state.sentry_mut().unconfigure();
        assert!(
            state.part_reads().is_empty(),
            "no credential, so nothing was read"
        );

        state.sentry_mut().begin();
        assert!(
            state.part_reads().is_empty(),
            "loading has neither a success nor an error, so there is nothing to say"
        );

        state
            .sentry_mut()
            .failed("Sentry refused the token.".into());
        let reads = state.part_reads();
        assert_eq!(
            reads[0],
            ("sentry", "usage", failed("Sentry refused the token."))
        );

        state.apply_claude(None, 900, Some("No Claude Code logs here.".into()));
        let reads = state.part_reads();
        let local = reads.iter().find(|(_, id, _)| *id == "local").unwrap();
        assert_eq!(local.2.last_updated, None, "an error is not a success");
        assert_eq!(
            local.2.last_error.as_deref(),
            Some("No Claude Code logs here.")
        );
    }

    fn walk_of(kind: &str, on: &[&str], off: &[&str]) -> Value {
        let part =
            |id: &&str, is_on: bool| json!({"id": id, "title": format!("{id} title"), "on": is_on});
        json!({
            "kind": kind,
            "parts": on.iter().map(|id| part(id, true))
                .chain(off.iter().map(|id| part(id, false)))
                .collect::<Vec<_>>(),
        })
    }

    fn checked(id: &str, outcome: CheckOutcome) -> CheckedPart {
        CheckedPart {
            id: id.to_owned(),
            title: format!("{id} title"),
            outcome,
        }
    }

    #[test]
    fn a_check_lists_only_the_parts_that_are_on_and_never_the_subscription_loop() {
        let walk = walk_of("anthropic", &["api"], &["subscription", "local"]);
        let targets = check_targets("anthropic", &walk);
        assert_eq!(
            targets,
            vec![("api".into(), "api title".into(), Some(ReadLoop::Providers))]
        );
        // An opt-in that is on is listed but belongs to no loop a Check wakes.
        let walk = walk_of("openai", &["subscription"], &[]);
        assert_eq!(check_targets("openai", &walk)[0].2, None);
        assert_eq!(part_loop("anthropic", "subscription"), None);
        assert_eq!(part_loop("anthropic", "local"), Some(ReadLoop::Rollups));
        assert_eq!(part_loop("sentry", "crons"), Some(ReadLoop::Crons));
        assert!(check_targets("neon", &walk_of("neon", &[], &["neon"])).is_empty());
    }

    #[test]
    fn a_pass_counts_from_the_one_a_wake_forces() {
        let pass = ReadPass::default();
        let target = pass.next();
        assert!(!pass.reached(target));
        pass.begin();
        assert!(!pass.reached(target), "begun is not finished");
        pass.end();
        assert!(pass.reached(target));
        // A pass already in flight at the wake does not count: the forced one
        // is the next.
        pass.begin();
        let target = pass.next();
        pass.end();
        assert!(
            !pass.reached(target),
            "the in-flight pass is not the forced one"
        );
        pass.begin();
        pass.end();
        assert!(pass.reached(target));
    }

    #[test]
    fn a_check_that_ran_out_says_still_reading_never_an_earlier_ok() {
        let reads = PartReads {
            now: 1_000,
            reads: vec![(
                "vercel",
                "vercel",
                PartRead {
                    last_updated: Some(900),
                    last_error: None,
                },
            )],
        };
        let reply = check_reply(
            "vercel",
            &[checked("vercel", CheckOutcome::Pending)],
            &reads,
        );
        assert_eq!(reply["pending"], true);
        assert_eq!(reply["summary"], CHECK_STILL_READING);
        let line = &reply["parts"][0]["line"];
        assert_eq!(line["text"], CHECK_STILL_READING);
        assert_eq!(line["attention"], false);
        assert!(!reply.to_string().contains("Read OK"));
    }

    #[test]
    fn a_settled_check_carries_the_stored_sentence_or_the_fresh_ok() {
        let reads = PartReads {
            now: 1_000,
            reads: vec![
                ("neon", "neon", failed("Neon refused the key.")),
                (
                    "sentry",
                    "usage",
                    PartRead {
                        last_updated: Some(990),
                        last_error: None,
                    },
                ),
            ],
        };
        let reply = check_reply("neon", &[checked("neon", CheckOutcome::Settled)], &reads);
        assert_eq!(reply["pending"], false);
        assert_eq!(reply["summary"], CHECK_DONE);
        assert_eq!(reply["parts"][0]["line"]["text"], "Neon refused the key.");
        assert_eq!(reply["parts"][0]["line"]["attention"], true);
        let reply = check_reply("sentry", &[checked("usage", CheckOutcome::Settled)], &reads);
        assert_eq!(reply["parts"][0]["line"]["attention"], false);
        assert!(reply["parts"][0]["line"]["text"]
            .as_str()
            .unwrap()
            .starts_with("Read OK"));
    }

    #[test]
    fn a_settled_part_with_nothing_recorded_says_so_and_a_scheduled_one_stays_quiet() {
        let none = PartReads::default();
        let reply = check_reply("neon", &[checked("neon", CheckOutcome::Settled)], &none);
        assert_eq!(reply["parts"][0]["line"]["text"], CHECK_NOTHING_READ);
        let reply = check_reply(
            "openai",
            &[checked("subscription", CheckOutcome::Scheduled)],
            &none,
        );
        assert_eq!(reply["parts"], json!([]), "nothing recorded, nothing woken");
        let reads = PartReads {
            now: 10,
            reads: vec![("openai", "subscription", failed("Codex refused."))],
        };
        let reply = check_reply(
            "openai",
            &[checked("subscription", CheckOutcome::Scheduled)],
            &reads,
        );
        assert_eq!(reply["parts"][0]["line"]["note"], CHECK_SCHEDULED);
        assert_eq!(reply["parts"][0]["line"]["text"], "Codex refused.");
        assert_eq!(check_reply("neon", &[], &none)["summary"], CHECK_NOTHING_ON);
    }

    #[test]
    fn a_plan_opt_in_alone_is_not_checkable_in_the_view() {
        let checkable = |settings: &Settings, kind: &str| {
            let vm = view_with_reads(settings, &StoredSecrets::default(), &PartReads::default());
            let entry = catalog_entry(&vm, kind);
            entry["walk"]["checkable"] == true
        };
        let settings = Settings {
            claude_plan_usage_enabled: true,
            codex_plan_usage_enabled: true,
            ..Settings::default()
        };
        assert!(!checkable(&settings, "anthropic"));
        assert!(!checkable(&settings, "openai"));
        // Beside a part a loop reads, the source is checkable again.
        let settings = Settings {
            claude_local_logs_enabled: true,
            ..settings
        };
        assert!(checkable(&settings, "anthropic"));
        // And beside an Admin API key, for either vendor.
        let stored = StoredSecrets {
            anthropic_admin: StoredKey::Stored,
            openai_admin: StoredKey::Stored,
            ..StoredSecrets::default()
        };
        let plans = Settings {
            claude_plan_usage_enabled: true,
            codex_plan_usage_enabled: true,
            ..Settings::default()
        };
        let vm = view_with_reads(&plans, &stored, &PartReads::default());
        for kind in ["anthropic", "openai"] {
            assert_eq!(
                catalog_entry(&vm, kind)["walk"]["checkable"],
                true,
                "{kind}"
            );
        }
    }

    #[test]
    fn a_settled_part_with_no_record_is_not_a_checked_summary() {
        let reply = check_reply(
            "neon",
            &[checked("neon", CheckOutcome::Settled)],
            &PartReads::default(),
        );
        assert_eq!(reply["parts"][0]["line"]["text"], CHECK_NOTHING_READ);
        assert_eq!(reply["summary"], CHECK_NO_RECORD);
        let reads = PartReads {
            now: 10,
            reads: vec![("neon", "neon", failed("Neon refused the key."))],
        };
        let reply = check_reply(
            "neon",
            &[
                checked("neon", CheckOutcome::Settled),
                checked("other", CheckOutcome::Settled),
            ],
            &reads,
        );
        assert_eq!(reply["summary"], CHECK_DONE, "one part has a record");
    }

    #[test]
    fn a_plan_opt_in_alone_has_no_loop_and_a_reply_of_scheduled_parts_is_not_done() {
        let has_loop = |kind: &str, on: &[&str]| {
            let walk = walk_of(kind, on, &[]);
            check_targets(kind, &walk)
                .iter()
                .any(|(_, _, l)| l.is_some())
        };
        assert!(!has_loop("anthropic", &["subscription"]));
        assert!(!has_loop("openai", &["subscription"]));
        assert!(has_loop("anthropic", &["subscription", "api"]));
        assert!(has_loop("openai", &["subscription", "api"]));
        let reads = PartReads {
            now: 10,
            reads: vec![("openai", "subscription", failed("Codex refused."))],
        };
        let reply = check_reply(
            "openai",
            &[checked("subscription", CheckOutcome::Scheduled)],
            &reads,
        );
        assert_eq!(reply["summary"], CHECK_NONE_FORCED);
        assert_ne!(reply["summary"], CHECK_DONE);
    }

    #[test]
    fn only_a_source_with_a_part_on_offers_a_check() {
        let catalog_of = |vm: &Value| vm["connections"]["catalog"].as_array().unwrap().clone();
        let vm = view_with_reads(
            &Settings::default(),
            &StoredSecrets::default(),
            &PartReads::default(),
        );
        for entry in catalog_of(&vm) {
            assert_ne!(
                entry["walk"]["checkable"], true,
                "{}: nothing is on",
                entry["kind"]
            );
        }
        let (settings, stored) = everything_on();
        let vm = view_with_reads(&settings, &stored, &PartReads::default());
        for entry in catalog_of(&vm) {
            let kind = entry["kind"].as_str().unwrap();
            assert_eq!(
                entry["walk"]["checkable"] == true,
                CHECKABLE.contains(&kind),
                "{kind}"
            );
        }
        let labels = &vm["connections"]["walkLabels"];
        assert_eq!(labels["checkLabel"], "Check");
        assert_eq!(labels["checkingLabel"], "Checking\u{2026}");
    }
}
