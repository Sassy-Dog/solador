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

/// The heading over what a source's own page asks for: its key, name and IDs.
pub const SETUP_HEADING: &str = "Setup";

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
    /// "Add a tile" offer; the cadence index prefers one that is shown (#858).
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
    /// Each host's sentence about the plan limits its agent reports
    /// ([`crate::plan_usage::host_line`]), for the hosts that report any. Live,
    /// like the lists above, and shown on the host's own row alone.
    pub plan_lines: &'a [(Uuid, String)],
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
    /// The Plan limits parts whose reads are left to a host's agent for now,
    /// keyed the same way.
    pub left_to: Vec<(&'static str, &'static str, LeftToHost)>,
}

/// A host's agent already has a current reading of the plan this machine's
/// sign-in is on, so its limits are not requested from here meanwhile. Whose
/// sign-in it is still is checked, which for Codex opens the sign-in's own file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftToHost {
    /// Whose sign-in it is (`Claude Code`).
    pub holder: &'static str,
    /// The host's name, as Settings spells it.
    pub host: String,
}

impl LeftToHost {
    /// Until when, and why: true of a parked or waiting provider too, which the
    /// end of the host's reading would not get read.
    fn meanwhile(&self) -> String {
        format!("while {} has a current reading of the same plan", self.host)
    }

    /// A Check's whole answer for the part.
    fn note(&self) -> String {
        format!("Not requested from here {}.", self.meanwhile())
    }
}

impl PartReads {
    /// The host a part's reads are left to, if one has them.
    fn left(&self, kind: &str, part: &str) -> Option<&LeftToHost> {
        self.left_to
            .iter()
            .find(|(k, p, _)| *k == kind && *p == part)
            .map(|(_, _, left)| left)
    }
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

/// Puts each part's `lastRead` on the walk's parts, and the true status on a
/// Plan limits part whose reads are left to a host. Only a part that is **on**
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
        let left = reads.left(kind, id);
        if let Some(line) = line {
            part["lastRead"] = line;
        }
        if let Some(left) = left {
            part["status"] = json!(format!(
                "On. Its limits aren't requested from here {}. {}'s account is still checked every minute.",
                left.meanwhile(),
                left.holder
            ));
        }
    }
}

/// The sources a Check can read: each has a credential or an external read of
/// its own. This machine, Service health, hosts and status pages are not here,
/// and a GitHub account row is not either.
pub const CHECKABLE: [&str; 9] = [
    "anthropic",
    "openai",
    "copilot",
    "antigravity",
    "neon",
    "sentry",
    "vercel",
    "actionsBilling",
    "azure",
];

/// The poll loops a Check waits on. Claude and Codex's sign-in plan reads sit
/// on their own rate-limit schedule and are never woken by a Check: forcing
/// them would step past the schedule that keeps another program's token from
/// being hammered. Antigravity invokes the local `agy` CLI directly and can be
/// checked on demand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadLoop {
    /// The metered providers half of the usage loop.
    Providers,
    /// The Claude log walk half of the usage loop.
    Rollups,
    /// The Antigravity CLI check inside the plan-usage loop.
    AntigravityPlan,
    Crons,
    Azure,
    ActionsBilling,
}

/// The loop that reads a part, or `None` for one no Check wakes.
#[must_use]
pub fn part_loop(kind: &str, part: &str) -> Option<ReadLoop> {
    match (kind, part) {
        ("anthropic", "local") => Some(ReadLoop::Rollups),
        ("antigravity", "subscription") => Some(ReadLoop::AntigravityPlan),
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
    pub antigravity_plan: ReadPass,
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
            ReadLoop::AntigravityPlan => &self.antigravity_plan,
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
                CheckOutcome::Scheduled => match (read, reads.left(kind, &part.id)) {
                    (None, None) => return None,
                    (None, Some(left)) => json!({"text": left.note(), "attention": false}),
                    (Some(mut line), left) => {
                        line["note"] =
                            left.map_or_else(|| json!(CHECK_SCHEDULED), |left| json!(left.note()));
                        line
                    }
                },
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
        plan_lines,
        part_reads: _,
    } = store;
    let connections = connections_section(store, stored, openclaw);
    let fed = fed_tile_sources(settings, accounts, hosts, vendors, stored);
    let tiles_group = crate::dashboard::tiles_group(tiles, Some(&fed));
    json!({
        "title": OPEN_LABEL,
        "openLabel": OPEN_LABEL,
        "closeLabel": "Done",
        "nav": nav_section(tiles_group, &connections, &updates),
        "connections": connections,
        "general": general_tab(settings, tiles, &fed, crash),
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
            plan_lines,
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

/// The settings list's Sources heading and All sources' own. Named once, because a tile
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

/// What an AI Usage tile says in place of a setup instruction while a host that
/// may have the plan has not answered: `No AI usage yet — studio-mac hasn’t
/// answered`. `what` is `AI` for the whole tile, or the vendor's title.
#[must_use]
pub fn awaiting_hosts_message(what: &str, awaiting: &str) -> String {
    format!("No {what} usage yet \u{2014} {awaiting}")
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
        // What only a source's own page says; the steps never show these.
        "sourcePage": {
            "setupHeading": SETUP_HEADING,
            "partsHeading": "What to read",
            "addTile": "Also add {tile}",
            "turnOffTitle": "Turn off {parts}?",
            "turnOffHelp": "Keys and values nothing else here uses are deleted.",
            "turnOffLabel": "Save and turn off",
        },
        "unattributedLabel": "Repositories needing an account",
        "layoutHelp": "Tile names, scope, placement and views are on each tile\u{2019}s own page, under Tiles.",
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

/// The settings window's left list: every page there is, grouped, in order.
///
/// Built from the Sources page's own payload (`connections`), so the list and
/// that page cannot disagree about which sources exist or what they need. A
/// source's page id is `source:` and its row id.
fn nav_section(tiles_group: Value, connections: &Value, updates: &Value) -> Value {
    let rows = connections["rows"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let item = |row: &Value| {
        // Several of a kind go by their own names. A source there is only one
        // of goes by its title: its identity is an org slug or an address.
        let named = !row["entityId"].is_null() && row["identity"].as_str() != Some("");
        json!({
            "page": format!("source:{}", row["id"].as_str().unwrap_or_default()),
            "title": if named { &row["identity"] } else { &row["title"] },
            "status": row["status"],
        })
    };
    let mut grouped = Vec::new();
    let mut sections = Vec::new();
    for group in connections["groups"].as_array().into_iter().flatten() {
        let ids = group["rows"].as_array().map_or(&[][..], Vec::as_slice);
        let items: Vec<Value> = ids
            .iter()
            .filter_map(|id| rows.iter().find(|r| r["id"] == *id))
            .map(item)
            .collect();
        grouped.extend(ids);
        sections.push(json!({"id": group["id"], "heading": group["heading"], "items": items}));
    }
    // A row no group names is still a source, as it is on the Sources page.
    let rest: Vec<Value> = rows
        .iter()
        .filter(|r| !grouped.contains(&&r["id"]))
        .map(item)
        .collect();
    if !rest.is_empty() {
        sections.push(json!({"id": "", "heading": "", "items": rest}));
    }
    let attention = connections["attentionCount"]
        .as_str()
        .filter(|count| !count.is_empty());
    json!({
        "label": OPEN_LABEL,
        "backLabel": format!("\u{2190} {OPEN_LABEL}"),
        "groups": [
            tiles_group,
            {"id": "sources", "heading": SOURCES_LABEL, "sections": sections, "items": [
                {"page": "add-source", "title": ADD_SOURCE_LABEL},
                {"page": "sources", "title": "All sources", "badge": attention},
            ]},
            {"id": "app", "heading": "App", "sections": [], "items": [
                {"page": "refresh", "title": "Refresh rates"},
                {"page": "window", "title": "Window"},
                {"page": "privacy", "title": "Privacy"},
                {"page": "about", "title": "About", "badge": updates["badge"]},
            ]},
        ],
    })
}

fn general_tab(
    settings: &Settings,
    tiles: &[OverviewTile],
    fed: &[&str],
    crash: CrashFacts,
) -> Value {
    json!({
        // Where each poll cadence is, and its value (#858). Read-only: a cadence
        // is edited on the page of a tile it feeds, which each row opens.
        "cadences": crate::cadence::index(settings, tiles, fed),
        "crashReporting": crash_reporting_section(settings, crash),
        "windowSize": window_size_section(settings),
        "layoutBreakpoints": layout_breakpoints_section(settings),
    })
}

/// Editable CSS-px cutoffs separating Compact, Standard and Wide overview
/// layouts. Each tile remembers its own width per breakpoint.
fn layout_breakpoints_section(settings: &Settings) -> Value {
    let bp = settings.layout_breakpoints.sanitized();
    json!({
        "heading": "Layout Breakpoints",
        "help": "Overview widths (CSS px) that switch between Compact, Standard and Wide layouts. Each tile remembers its own size at each breakpoint.",
        "compactLabel": "Compact below (px)",
        "wideLabel": "Wide from (px)",
        "compactMaxPx": bp.compact_max_px,
        "wideMinPx": bp.wide_min_px,
        "minPx": *store::BREAKPOINT_PX_RANGE.start(),
        "maxPx": *store::BREAKPOINT_PX_RANGE.end(),
        "minGapPx": store::MIN_BREAKPOINT_GAP_PX,
        "defaultCompactPx": store::DEFAULT_COMPACT_BREAKPOINT_PX,
        "defaultWidePx": store::DEFAULT_WIDE_BREAKPOINT_PX,
        "saveLabel": "Save breakpoints",
        "resetLabel": "Reset defaults",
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
/// Carried by both `dashboard_view` and the settings payload, so the readout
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

/// The tile types something set up here feeds, in [`crate::dashboard::SOURCES`]
/// order: the ones that get a settings page with no tile on the overview.
///
/// `store::source_save` owns the rule. It names no feeder for Containers, whose
/// tile reads the same agents Machines does, so that type goes by Machines.
#[must_use]
pub fn fed_tile_sources(
    settings: &Settings,
    accounts: &[VendorAccount],
    hosts: &[Host],
    vendors: &[StatusVendor],
    stored: &StoredSecrets,
) -> Vec<&'static str> {
    let there = |key: SecretKey| stored_there(stored, key);
    let facts = store::source_save::FeedFacts {
        settings,
        accounts,
        hosts,
        vendors,
        there: &there,
    };
    crate::dashboard::SOURCES
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| {
            let feeder = if *id == "containers" { "hosts" } else { id };
            // No kind is left out, so this asks whether anything feeds it.
            store::source_save::fed_elsewhere("", None, feeder, &facts)
        })
        .collect()
}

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
    // Only the steps that create an account ask for the list. A saved account's
    // page changes it one organization at a time, and a form that carried a
    // copy would put an older one back.
    if account.is_none() {
        watched["inputs"] = json!([walk_input(
            "orgs",
            "Organizations (e.g. acme, globex)",
            "",
            false,
            false
        )]);
    }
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
                    "Each plan read sends one read-only request to Anthropic with Claude Code\u{2019}s sign-in, never storing, refreshing or changing it; Solador checks the account each minute, keeping only a one-way hash.",
                    "Off by default. The sign-in is read from ~/.claude/.credentials.json and, on a Mac, also from the keychain item \u{201c}Claude Code-credentials\u{201d}; the one that expires later is used, and the token is dropped after the request. The plan\u{2019}s name comes from Claude Code\u{2019}s ~/.claude.json, and so do the account and organization IDs, which are hashed on this machine and dropped: only the one-way hash is kept, to notice when you switch accounts, and it is not sent anywhere. While this is on, that file is also opened about once a minute to check whose account it is. Nothing else is kept from the file. On a Mac, macOS may ask once whether to allow the read; if it is refused, the AI Usage panel says so and nothing is asked again until you turn this off and on, or restart Solador. The endpoint is undocumented and may change.",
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
                    "Each plan read sends one read-only request to ChatGPT with Codex\u{2019}s ChatGPT sign-in, never storing, refreshing or changing it; Solador checks the account each minute, keeping only a one-way hash.",
                    "Off by default. The sign-in is read from $CODEX_HOME/auth.json, else ~/.codex/auth.json, and the token is dropped after the request. The account ID in that file (which goes with that request) and the user ID are hashed on this machine and dropped: only the one-way hash is kept, to notice when you switch accounts, and it is not sent anywhere. While this is on, that file is also opened about once a minute to check whose account it is. Solador never starts Codex. A Codex set to keep its sign-in in the OS keyring has no file, and reads as not signed in. The endpoint is undocumented and may change.",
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
        "Samples this computer every second and lists its local containers. Container group rules are on the Containers tile\u{2019}s page, and hidden volumes on the {} tile\u{2019}s page, under {}.",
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
                format!("On. Reads {holder}'s sign-in every {cadence}, and checks its account every minute.")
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
            "Off by default. When on, each time it reads the plan Solador reads Claude Code's saved sign-in (~/.claude/.credentials.json and, on a Mac, also the keychain item \u{201c}Claude Code-credentials\u{201d}, using the one that expires later), sends one read-only request for the plan's limits to Anthropic, and drops the token. It also reads the plan's name from Claude Code's ~/.claude.json, plus the account and organization IDs, which are hashed on this machine and dropped: only the one-way hash is kept, to notice when you switch accounts, and it is not sent anywhere. While this is on, that file is also opened about once a minute to check whose account it is. Nothing else is kept from the file. It never stores, refreshes or changes the sign-in. On a Mac, macOS may ask once whether to allow the read; if it is refused, the AI Usage panel says so and nothing is asked again until you turn this off and on, or restart Solador. The endpoint is undocumented and may change.",
        ),
        "codex": entry(
            settings.codex_plan_usage_enabled,
            "Read Codex's sign-in",
            "Codex",
            "Off by default. When on, each time it reads the plan Solador reads Codex's saved ChatGPT sign-in ($CODEX_HOME/auth.json, else ~/.codex/auth.json), sends one read-only request for the plan's limits to ChatGPT, and drops the token. It also reads the account ID in that file (which goes with that request) and the user ID; both are hashed on this machine and dropped: only the one-way hash is kept, to notice when you switch accounts, and it is not sent anywhere. While this is on, that file is also opened about once a minute to check whose account it is. It never stores, refreshes or changes the sign-in, and never starts Codex. A Codex set to keep its sign-in in the OS keyring has no file, and reads as not signed in. The endpoint is undocumented and may change.",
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
        "orgAddLabel": "Organization",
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
    plan_lines: &[(Uuid, String)],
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
                // Live: which plans this host's agent reports, or why it can't
                // read one. `null` when it reports none, and then there is no
                // line to paint.
                "plans": plan_lines
                    .iter()
                    .find(|(id, _)| *id == host.id)
                    .map(|(_, line)| line.as_str()),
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

/// The About page's links: the one list both the payload and the opener read.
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

/// What the About page says when a link index names nothing.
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

/// `updates` is `crate::update::view(...)` — the live half of this page, built
/// from `App::update` rather than from any store section, exactly as
/// [`CrashFacts`] carries the live half of Privacy.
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
mod tests;
