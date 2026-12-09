//! Which third-party services we watch, and the transitions worth a banner.
//!
//! The cockpit's availability verdict is only true while someone is looking at
//! it, and during an outage the whole point is to stop looking. This is the
//! other half: the app notices that GitHub went down — or came back — and says
//! so once.
//!
//! Everything here is pure. [`StatusWatch::observe`] takes one pass's readings
//! and answers with the notices it produced; delivery, the part that needs a
//! live `AppHandle` and an OS willing to show a banner, lives in `main.rs`. Same
//! split as [`crate::github::notify`], for the same reason: the rule that
//! decides *whether* to alert is testable without a notification centre.
//!
//! Three rules, inherited from `ApprovalWatch`:
//!
//! **Transition, not state.** GitHub Actions stayed in `major_outage` for hours
//! on 2026-08-06. One banner when it started and one when it ended is a signal;
//! one every sixty seconds is noise.
//!
//! **The first reading only seeds.** Launching mid-outage must not announce an
//! outage that was already under way.
//!
//! **The baseline advances even when the preference is off.** Turning
//! notifications off and back on must not replay everything that happened in
//! between.
//!
//! And one that is this module's own, because the source can fail in a way a
//! repo list cannot:
//!
//! **Unknown is not a transition.** A statuspage we could not reach is not a
//! status, so an unreadable pass leaves the baseline exactly where it was.
//! Treating `None → Operational` as a recovery would fire a "GitHub is back!"
//! every time a CDN blip resolved, having never said it was down.
//! `ApprovalWatch` documents the mirror-image wart it chose to live with (an
//! unreachable repo re-alerting on its return); here the source is a single
//! endpoint rather than one call per repo, so the honest reading is available
//! and worth taking.

use crate::panel::Configured;
use serde_json::{json, Value};
use servicestatus::{ComponentStatus, Incident, ServiceStatus};
use std::collections::BTreeMap;
use store::{CredentialStore, SecretKey, StatusVendor, Store, VendorKind};
use uuid::Uuid;
use viewmodel::cockpit::PanelKind;
use viewmodel::color;

/// A service whose availability the cockpit watches.
///
/// **Not a closed set.** The five named variants are the vendors this build
/// ships an adapter for; [`Custom`](ServiceId::Custom) is an operator-added
/// status page (#294), keyed by its store record. Which of them are actually
/// watched is [`active_vendors`]'s answer, derived from configuration — this
/// enum names what *can* be watched, never what is.
///
/// `BTreeMap`-keyed rather than `HashMap`, so the notices a pass emits come out
/// in a stable order — three banners in a different sequence on every launch
/// would be a diff nobody asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ServiceId {
    GitHub,
    Anthropic,
    Vercel,
    Neon,
    Azure,
    /// An operator-added Atlassian Statuspage, identified by its
    /// [`StatusVendor::id`]. It names itself from its record rather than from
    /// this build, which is why [`label`](Self::label) and
    /// [`subject`](Self::subject) have nothing to say about it.
    Custom(Uuid),
}

impl ServiceId {
    /// The vendors this build ships an adapter for, in the order the Services
    /// panel lists them — roughly by how loudly this stack notices each one
    /// going down.
    ///
    /// **This is not the watched set.** It used to be, and that was the bug
    /// #284 exists to fix: five vendors hardcoded here are one operator's
    /// stack, shipped to everyone. [`active_vendors`] derives the watched set
    /// from configuration; this array is the menu it derives *from*, and the
    /// order it derives in.
    pub const ALL: [ServiceId; 5] = [
        ServiceId::GitHub,
        ServiceId::Anthropic,
        ServiceId::Vercel,
        ServiceId::Neon,
        ServiceId::Azure,
    ];

    /// The stable key the frontend addresses a row by. Never the label: a
    /// display name is free to change and an id is not.
    #[must_use]
    pub fn id(self) -> String {
        match self {
            ServiceId::GitHub => "github".to_owned(),
            ServiceId::Anthropic => "anthropic".to_owned(),
            ServiceId::Vercel => "vercel".to_owned(),
            ServiceId::Neon => "neon".to_owned(),
            ServiceId::Azure => "azure".to_owned(),
            // The record's id, which is the only stable name an operator-added
            // vendor has — the same `vendor-{uuid}` spelling `SecretKey`
            // already uses for a per-account credential.
            ServiceId::Custom(id) => format!("vendor-{id}"),
        }
    }

    /// The vendor, for the banner's title. Short: a notification is glanced at.
    ///
    /// `None` for [`Custom`](Self::Custom): this build does not name an
    /// operator's vendor, their record does, and [`ActiveVendor::label`] is the
    /// one place every renderer reads a label from. Answering with the id here
    /// would put `vendor-9f3c…` in a notification title, which is a fabricated
    /// name wearing a true one's clothes.
    #[must_use]
    pub fn label(self) -> Option<&'static str> {
        match self {
            ServiceId::GitHub => Some("GitHub"),
            ServiceId::Anthropic => Some("Anthropic"),
            ServiceId::Vercel => Some("Vercel"),
            ServiceId::Neon => Some("Neon"),
            ServiceId::Azure => Some("Azure"),
            ServiceId::Custom(_) => None,
        }
    }

    /// The specific thing we watch, for the banner's body. Not the vendor —
    /// "GitHub is operational again" would overclaim from one component, and
    /// every one of these is a single component of a much larger service.
    ///
    /// `None` for [`Custom`](Self::Custom), for [`label`](Self::label)'s reason.
    #[must_use]
    pub fn subject(self) -> Option<&'static str> {
        match self {
            ServiceId::GitHub => Some("GitHub Actions"),
            ServiceId::Anthropic => Some("the Claude API"),
            ServiceId::Vercel => Some("Vercel Builds"),
            ServiceId::Neon => Some("Neon"),
            ServiceId::Azure => Some("Azure"),
            ServiceId::Custom(_) => None,
        }
    }

    /// Whether this vendor can say "everything is fine".
    ///
    /// Azure alone cannot: its feed lists active incidents and never publishes
    /// health, so a quiet feed is *no known incidents* rather than operational.
    /// The panel words its healthy row differently for that reason, and the
    /// distinction is here rather than in the renderer so there is one place to
    /// read it from. An operator-added vendor is an Atlassian Statuspage, which
    /// publishes a component status, so it answers like the other four.
    #[must_use]
    pub fn publishes_health(self) -> bool {
        !matches!(self, ServiceId::Azure)
    }
}

/// One vendor whose availability the cockpit watches this pass.
///
/// Carries its own strings rather than deriving them from
/// [`service`](Self::service), because an operator-added vendor has none in
/// this build: its label and the component it watches are the operator's, and
/// this is where every renderer reads them from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveVendor {
    /// The stable key the watch and the panel address this vendor by.
    pub service: ServiceId,
    /// The vendor, for the row and the banner's title.
    pub label: String,
    /// The specific component being watched, for the banner's body.
    pub subject: String,
    /// Where its status is read from.
    pub source: VendorSource,
}

/// How a watched vendor's status is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VendorSource {
    /// One of the vendors this build ships an adapter for — see [`read`],
    /// which knows both the endpoint *and* which component of it matters.
    Builtin,
    /// An operator-added Atlassian Statuspage (#294): the page they probed and
    /// the component they picked out of it. Both halves, because a vendor is
    /// not a URL — `CLAUDE_API_COMPONENT` is the API rather than `claude.ai`
    /// for exactly that reason, and that judgement is theirs to make.
    Statuspage {
        base_url: String,
        component_id: String,
    },
}

impl ActiveVendor {
    /// One of [`ServiceId::ALL`], watched. `None` for a
    /// [`ServiceId::Custom`], which this build cannot name — those are built
    /// from their record by [`ActiveVendor::from_record`].
    fn builtin(service: ServiceId) -> Option<Self> {
        Some(ActiveVendor {
            service,
            label: service.label()?.to_owned(),
            subject: service.subject()?.to_owned(),
            source: VendorSource::Builtin,
        })
    }

    /// An operator-added vendor, as its record describes it.
    fn from_record(vendor: &StatusVendor) -> Self {
        let label = vendor.label.trim();
        let component = vendor.component_label.trim();
        ActiveVendor {
            service: ServiceId::Custom(vendor.id),
            label: label.to_owned(),
            // The component, qualified by the vendor, for the same reason the
            // built-in subjects are ("GitHub Actions", not "GitHub"): a banner
            // reading "API: major outage" names nothing. When the operator
            // called the component after the vendor, or left it blank, the
            // vendor's own name is the whole of it — "Neon Neon" is not a
            // second fact.
            subject: if component.is_empty() || component.eq_ignore_ascii_case(label) {
                label.to_owned()
            } else {
                format!("{label} {component}")
            },
            source: VendorSource::Statuspage {
                base_url: vendor.base_url.clone(),
                component_id: vendor.component_id.clone(),
            },
        }
    }
}

/// Which vendors' availability this cockpit watches — **derived from
/// configuration, never shipped**.
///
/// A vendor is watched when that vendor's data is already in the cockpit. A
/// stranger with one token sees one tile; the operator this app was written on
/// sees the same five they saw before, because all five are configured. Nobody
/// gets a shipped opinion — the same rule `docs/APP-INTERNALS.md` records for container
/// grouping, where a shipped example rule *"silently groups a stranger's
/// containers by a rule they never wrote"*. A shipped vendor list is that
/// error with a different noun.
///
/// **Per vendor, not per account.** A status page is one page however many
/// credentials point at it, so three GitHub accounts derive one tile. That
/// falls out of the shape: each vendor contributes a single [`Configured`], and
/// a single `Configured` cannot produce a second tile.
///
/// **`Unknown` is not `Absent`.** A credential store that refused to answer has
/// not told us there is no token, so its vendor is left out of this pass rather
/// than derived from a guess — and, because
/// [`StatusWatch::observe`] forgets whatever leaves the pass, the pass that
/// gets an answer seeds instead of alerting. A locked keychain is silent in
/// both directions, which is the only honest thing it can be.
///
/// Operator-added vendors (#294) are appended after the derived ones, in the
/// order the operator arranged them, and a disabled one is not watched. They
/// are sources in their own right, so they stay with Service health off.
///
/// **Re-derived every pass**, never captured at startup: that is what makes an
/// add, a remove or an enable-toggle in Settings apply on the next poll rather
/// than on the next launch — the same rule `poll_github` follows for the token
/// it fetches with. [`ServiceStatuses::watching`] is where the answer lands,
/// and [`StatusWatch::observe`] is what forgets a vendor that has left it.
pub fn active_vendors(store: &Store, credentials: &dyn CredentialStore) -> Vec<ActiveVendor> {
    // In `ServiceId::ALL`'s order, so upgrading to a derived list does not also
    // reshuffle the rows of an operator for whom nothing else changed.
    let derived = [
        (ServiceId::GitHub, github_configured(store, credentials)),
        (
            ServiceId::Anthropic,
            anthropic_configured(store, credentials),
        ),
        (
            ServiceId::Vercel,
            credential_configured(credentials, SecretKey::VercelApiToken),
        ),
        (
            ServiceId::Neon,
            credential_configured(credentials, SecretKey::NeonApiKey),
        ),
        (ServiceId::Azure, azure_configured(store)),
    ];

    let mut vendors: Vec<ActiveVendor> = derived
        .into_iter()
        // Service health is a source too: off, nothing is derived.
        .filter(|_| store.settings().service_health_enabled)
        // `is_present`, never `!is_absent`: `Unknown` is neither.
        .filter(|(_, configured)| configured.is_present())
        .filter_map(|(service, _)| ActiveVendor::builtin(service))
        .collect();

    vendors.extend(
        store
            .status_vendors()
            .iter()
            .filter(|vendor| vendor.enabled)
            .map(ActiveVendor::from_record),
    );
    vendors
}

/// Whether any part of the Anthropic source is added. The two settings answer
/// without asking the credential store, so a locked keychain only matters for an
/// operator whose one part is the Admin key.
fn anthropic_configured(store: &Store, credentials: &dyn CredentialStore) -> Configured {
    let settings = store.settings();
    if settings.claude_plan_usage_enabled || settings.claude_local_logs_enabled {
        Configured::Present
    } else {
        credential_configured(credentials, SecretKey::AnthropicAdminKey)
    }
}

/// Whether GitHub is configured — **one answer for the vendor**, however many
/// accounts hold a credential.
///
/// A fold over the v2 account list (#288), which is what keeps the cardinality
/// right: this returns a single [`Configured`], so three GitHub accounts cannot
/// produce a second tile. Disabled accounts *"stay configured but are not
/// polled"*, so a vendor whose every account is switched off has nothing in the
/// cockpit and is not watched.
///
/// The credential read is the fallback for **no GitHub account at all**, not
/// for "none enabled": that is a v1 store whose `migrate_v1_to_v2` has not run,
/// and the reason it has not run may be the very credential store this asks.
/// `Absent` and `Unknown` are the two answers that distinguishes, and collapsing
/// them here would let a locked keychain read as "there is no GitHub".
fn github_configured(store: &Store, credentials: &dyn CredentialStore) -> Configured {
    let mut accounts = store
        .accounts()
        .iter()
        .filter(|account| account.vendor == VendorKind::GitHub)
        .peekable();
    if accounts.peek().is_none() {
        return credential_configured(credentials, SecretKey::GitHubAccessToken);
    }
    if accounts.any(|account| account.enabled) {
        Configured::Present
    } else {
        Configured::Absent
    }
}

/// Whether a credential is stored, keeping "there is none" apart from "we could
/// not ask" — the same three-way read `store::secrets::read_credential` makes, minus
/// the value, which this has no reason to hold.
fn credential_configured(credentials: &dyn CredentialStore, key: SecretKey) -> Configured {
    match credentials.secret(key) {
        Ok(Some(value)) if !value.trim().is_empty() => Configured::Present,
        Ok(_) => Configured::Absent,
        Err(e) => {
            // The account name only — `SecretError` is value-free by
            // construction and this must stay that way.
            eprintln!("could not read a stored credential: {e}");
            Configured::Unknown
        }
    }
}

/// Whether the Azure cost export's address is configured.
///
/// Azure is the one derived vendor with no credential to look for: the panel
/// mints a container-scoped SAS per poll from the operator's own `az` session
/// and stores nothing. Its evidence is the export's address, and **both halves
/// of it** — `poll_azure` gates on the pair, so an account without a container
/// is a panel with no Azure data in it.
fn azure_configured(store: &Store) -> Configured {
    let settings = store.settings();
    if settings.azure_storage_account.trim().is_empty()
        || settings.azure_cost_container.trim().is_empty()
    {
        Configured::Absent
    } else {
        Configured::Present
    }
}

/// One pass's reading for one service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading<'a> {
    pub service: ServiceId,
    /// How to name this vendor in a banner — from its record for an
    /// operator-added vendor, from the table for one of this build's own.
    ///
    /// Carried rather than looked up from [`Reading::service`], because
    /// [`ServiceId::label`] has no answer for a [`ServiceId::Custom`] and a
    /// notice must never be worded from a name this build invented.
    pub label: &'a str,
    /// The specific component being watched, for the banner's body. See
    /// [`Reading::label`] for why it travels with the reading.
    pub subject: &'a str,
    /// `None` when the statuspage could not be read, or answered with a status
    /// word this build does not recognise. Not a status — see the module doc.
    pub status: Option<ComponentStatus>,
    /// The active incident's name, when the vendor published one.
    pub incident: Option<&'a str>,
    /// Which component of the page is being read: an operator-added vendor's
    /// stored component id, `None` for one of this build's own. Part of the
    /// identity a baseline is kept under, because an operator can change a
    /// page's component while keeping its row (and so its [`ServiceId`]), and
    /// a different component's status is not a transition of the old one.
    pub component: Option<&'a str>,
}

/// One notification, already worded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusNotice {
    /// `"GitHub · recovered"` / `"GitHub · major outage"`.
    pub title: String,
    /// `"GitHub Actions is operational again."`.
    pub body: String,
}

impl StatusNotice {
    fn new(reading: &Reading<'_>, previous: ComponentStatus, current: ComponentStatus) -> Self {
        if current == ComponentStatus::Operational {
            return Self {
                title: format!("{} · recovered", reading.label),
                body: format!(
                    "{} is operational again, after {}.",
                    reading.subject,
                    previous.label()
                ),
            };
        }
        let incident = reading
            .incident
            .map(|name| format!(" Incident: {name}."))
            .unwrap_or_default();
        Self {
            title: format!("{} · {}", reading.label, current.label()),
            body: format!("{}: {}.{incident}", reading.subject, current.label()),
        }
    }
}

/// The last *known* status per service — the memory that turns a repeated
/// reading into a one-off event.
///
/// There is no global `seeded` flag, unlike [`crate::github::notify::ApprovalWatch`]:
/// seeding is per service, and "no previous entry for this service" already says
/// it. That matters once more than one vendor is watched, because they are added
/// to the map at whatever pass each one first answers — a global flag would let
/// the second vendor's very first reading fire a banner.
///
/// The key set follows the pass, so it holds a baseline only for the vendors
/// currently being watched. See [`observe`](Self::observe).
#[derive(Debug, Default)]
pub struct StatusWatch {
    /// The baseline per service, with the component it was read from.
    seen: BTreeMap<ServiceId, (Option<String>, ComponentStatus)>,
}

impl StatusWatch {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Diff one pass's readings against the last, and answer with the notices to
    /// deliver.
    ///
    /// `enabled` is the store's `notify_on_service_change`, re-read every pass so
    /// a change applies without a relaunch. It suppresses the *notices*, never
    /// the bookkeeping.
    ///
    /// A vendor **absent from `readings`** is one this watch is no longer
    /// watching — the vendor list is the operator's (#284), so it shrinks when
    /// they remove one — and its baseline is dropped with it. Adding that
    /// vendor back seeds afresh, because what its page said while nobody was
    /// looking is *unknown*, not the last value we happened to hold: alerting
    /// off a stale baseline announces a transition nobody had, for a state
    /// that was true before the vendor was added.
    ///
    /// A vendor whose **component changed** is a new thing being watched, so
    /// its baseline is dropped like a removed vendor's and it seeds afresh: the
    /// new component never had the old one's outage, and announcing a recovery
    /// from it would be false. A change to the vendor's name alone reads the
    /// same component, so it keeps its baseline.
    ///
    /// Membership is **presence in the pass, not the reading in it**. A vendor
    /// whose page could not be read is still watched: it arrives with
    /// `status: None`, keeps its baseline, and the next successful read is
    /// compared against the last thing we actually knew. Forgetting on an
    /// unreadable pass instead would swallow the recovery that follows it.
    pub fn observe(&mut self, readings: &[Reading<'_>], enabled: bool) -> Vec<StatusNotice> {
        self.seen.retain(|service, (component, _)| {
            readings
                .iter()
                .any(|r| r.service == *service && r.component == component.as_deref())
        });

        let mut notices = Vec::new();
        for reading in readings {
            // An unreadable page leaves the baseline untouched, so the next
            // successful read is compared against the last thing we actually
            // knew rather than against nothing.
            let Some(current) = reading.status else {
                continue;
            };
            let previous = self
                .seen
                .insert(
                    reading.service,
                    (reading.component.map(str::to_owned), current),
                )
                .map(|(_, status)| status);
            // Outside the `enabled` check on purpose: the insert above has
            // already happened, so a disabled stretch advances the baseline and
            // does not replay on re-enable.
            if !enabled {
                continue;
            }
            match previous {
                // First known reading for this service: seed, say nothing.
                None => {}
                Some(previous) if previous == current => {}
                Some(previous) => notices.push(StatusNotice::new(reading, previous, current)),
            }
        }
        notices
    }
}

/// One vendor's last read, plus why the last refresh did not happen.
#[derive(Debug, Default, Clone)]
pub struct ServiceEntry {
    /// The last **successful** read. Deliberately kept through a failure: a
    /// page that answered a minute ago is better evidence than nothing, and a
    /// vendor's status does not change on the timescale of one dropped request.
    pub status: Option<ServiceStatus>,
    pub error: Option<String>,
}

/// Every watched vendor's availability, as the app holds it — **and which
/// vendors those are**.
///
/// The watched set travels *with* the readings rather than beside them, because
/// the panel and the notifier must never be reading two different lists. A row
/// painted for a vendor no pass polled, and a vendor polled and then left off
/// the panel, are the two halves of the same bug (#375); one lock holding one
/// answer is what makes them unrepresentable.
#[derive(Debug, Default)]
pub struct ServiceStatuses {
    /// What [`active_vendors`] answered on the last pass.
    ///
    /// `None` until a pass has declared one, and that is **not** the empty
    /// list: "the watched set has not been derived yet" and "nothing is
    /// configured to watch" are different facts, and [`view`] words them apart.
    /// Same [`Configured`] discipline every other panel follows — a defaulted
    /// state is as much a fabrication as a defaulted number.
    vendors: Option<Vec<ActiveVendor>>,
    entries: BTreeMap<ServiceId, ServiceEntry>,
    /// When the last **successful** pass finished, unix seconds. See
    /// [`ServiceStatuses::pass_finished`] for what succeeded means. `None`
    /// until one has, and the footer then says nothing rather than a made-up age.
    last_success: Option<u64>,
    /// Set when the last pass read nothing although it watched something; the
    /// footer's error arm. Cleared by the next successful pass.
    pass_error: Option<String>,
    /// The Services cadence the staleness window follows. `None` until told:
    /// the default's window.
    cadence_secs: Option<u64>,
}

/// Shown beside `last ok …` when a pass watched vendors and every read failed.
pub const PASS_FAILED_MESSAGE: &str = "couldn't read any status page";

/// The edge a Services pass can cross that is worth one log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassTransition {
    /// The previous pass read something (or none had run) and this one read nothing.
    Entered,
    /// The previous pass read nothing and this one read something.
    Recovered,
}

/// Whether a pass crossed into or out of "every vendor failed". A later failed
/// pass while already failing is `None`: the line is for the *entry*, like
/// `refusal_transition`, not a drumbeat.
#[must_use]
pub fn pass_transition(
    was_failing: bool,
    failing_now: bool,
    read_any: bool,
) -> Option<PassTransition> {
    match (was_failing, failing_now) {
        (false, true) => Some(PassTransition::Entered),
        // "Readable again" is a claim that a vendor answered. A pass that
        // watched nothing (the operator removed the last vendor) ends the
        // failing state without reading anything, and says nothing.
        (true, false) if read_any => Some(PassTransition::Recovered),
        _ => None,
    }
}

/// The log line for a pass entering the all-failed state: how many vendors were
/// watched and each failed one's label and classified kind. Labels and fixed
/// kind words only -- no URL, header or token is in reach.
#[must_use]
pub fn pass_failed_log_line(watched: usize, failures: &[(String, &str)]) -> String {
    let detail = failures
        .iter()
        .map(|(label, kind)| format!("{label}: {kind}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "services: no status page could be read; all {watched} watched vendor(s) failed ({detail})"
    )
}

impl ServiceStatuses {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Declare the vendors this pass watches, and **forget every reading that
    /// is not one of them**.
    ///
    /// The watched set is the operator's (#284), so it changes while the app is
    /// running: adding a status page in Settings puts a vendor into it,
    /// removing or disabling one takes it out. Dropping the departed vendor's
    /// entry is what stops a re-added vendor from rendering the status it
    /// carried when it left as though that had just been read — the identical
    /// rule [`StatusWatch::observe`] applies to its baseline, for the identical
    /// reason: what a page said while nobody was looking is *unknown*, not the
    /// last value we happened to be holding.
    ///
    /// Called **before** the pass's results are folded in, so `succeeded` and
    /// `failed` cannot write an entry this immediately discards.
    ///
    /// A vendor still present but now **read from a different source** (the
    /// operator changed a status page's component, keeping its row and so its
    /// key) loses its entry too: the old component's last status must not be
    /// painted under the new one while its first read has yet to land or has
    /// failed.
    pub fn watching(&mut self, vendors: Vec<ActiveVendor>) {
        let before = self.vendors.take().unwrap_or_default();
        self.entries.retain(|service, _| {
            let Some(now) = vendors.iter().find(|vendor| vendor.service == *service) else {
                return false;
            };
            before
                .iter()
                .find(|old| old.service == *service)
                .is_none_or(|old| old.source == now.source)
        });
        self.vendors = Some(vendors);
    }

    /// The vendors the last pass watched — `None` when no pass has declared a
    /// set yet, which is not the same as an empty one.
    #[must_use]
    pub fn watched(&self) -> Option<&[ActiveVendor]> {
        self.vendors.as_deref()
    }

    /// Records the Services cadence the staleness window follows. Told by the
    /// loop at the top of each pass and again by `panel_interval_save` /
    /// `_clear`, so a saved cadence moves the window before the next pass.
    pub fn set_cadence_secs(&mut self, cadence_secs: u64) {
        self.cadence_secs = Some(cadence_secs);
    }

    /// The staleness window of the cadence last told, or the default's.
    #[must_use]
    pub fn stale_after_secs(&self) -> u64 {
        self.cadence_secs.map_or(
            crate::panel::MIN_STALE_AFTER_SECS,
            crate::panel::stale_after_for_cadence,
        )
    }

    /// Closes a pass: `read` vendors answered, `failed` did not.
    ///
    /// **The rule for "a successful pass":** the loop ran to the end and either
    /// had nothing to watch or read at least one vendor. This clock answers "is
    /// the Services loop alive and reaching anyone", which is what a hung or
    /// dead loop would stop doing; one vendor's page being down is already on
    /// its own row (`readFailed`) and must not turn the whole panel amber. A
    /// pass that watched vendors and read none is not a success: the clock
    /// stays on the last success and the footer says why, with `last ok`.
    ///
    /// Answers the log-worthy transition, if this pass made one: see
    /// [`pass_transition`].
    pub fn pass_finished(
        &mut self,
        now: u64,
        read: usize,
        failed: usize,
    ) -> Option<PassTransition> {
        let was_failing = self.pass_error.is_some();
        if failed > 0 && read == 0 {
            self.pass_error = Some(PASS_FAILED_MESSAGE.to_owned());
        } else {
            self.last_success = Some(now);
            self.pass_error = None;
        }
        pass_transition(was_failing, self.pass_error.is_some(), read > 0)
    }

    pub fn succeeded(&mut self, service: ServiceId, status: ServiceStatus) {
        let entry = self.entries.entry(service).or_default();
        entry.status = Some(status);
        entry.error = None;
    }

    /// Records why a refresh failed **without** dropping the last good read.
    pub fn failed(&mut self, service: ServiceId, message: impl Into<String>) {
        self.entries.entry(service).or_default().error = Some(message.into());
    }

    #[must_use]
    pub fn get(&self, service: ServiceId) -> Option<&ServiceEntry> {
        self.entries.get(&service)
    }

    /// This pass's readings, for [`StatusWatch::observe`].
    ///
    /// A vendor whose last read **failed** reports `None` even though
    /// [`ServiceEntry::status`] still holds its last good value. The two
    /// consumers want different things from the same state: the panel renders
    /// the retained status because a minute-old reading beats a blank chip,
    /// while the watch must not treat a value it did not just observe as a
    /// fresh observation — that would make an unreachable page look like a
    /// steady state forever, and `StatusWatch` would never notice the recovery
    /// when the page came back saying something new.
    ///
    /// Walks the **watched** list [`watching`](Self::watching) was last handed,
    /// never [`ServiceId::ALL`]: the set is derived from configuration (#284),
    /// so it holds the operator's own status pages alongside this build's, and
    /// each vendor's `label` and `subject` come from its
    /// [`ActiveVendor`] record rather than from [`ServiceId::label`] — which
    /// answers `None` for a [`ServiceId::Custom`] by design, and would have
    /// dropped every operator-added vendor on the floor between the poll and
    /// the banner.
    ///
    /// Empty before the first pass, which is exactly right: a watch with
    /// nothing to compare has nothing to say, and [`StatusWatch::observe`]
    /// forgets nothing it was never told about.
    #[must_use]
    pub fn readings(&self) -> Vec<Reading<'_>> {
        self.watched()
            .unwrap_or_default()
            .iter()
            .map(|vendor| {
                let fresh = self
                    .entries
                    .get(&vendor.service)
                    .filter(|e| e.error.is_none())
                    .and_then(|e| e.status.as_ref());
                Reading {
                    service: vendor.service,
                    label: &vendor.label,
                    subject: &vendor.subject,
                    status: fresh.and_then(|s| s.component),
                    incident: fresh
                        .and_then(|s| s.incident.as_ref())
                        .map(|i| i.name.as_str()),
                    component: match &vendor.source {
                        VendorSource::Builtin => None,
                        VendorSource::Statuspage { component_id, .. } => Some(component_id),
                    },
                }
            })
            .collect()
    }
}

/// Shown until a pass has derived the watched set. The panel has genuinely not
/// looked yet, and the alternative — an empty body under "all clear" — is the
/// empty green panel this whole area exists to make impossible.
pub const LOADING_MESSAGE: &str = "reading status pages…";

/// Shown once a pass *has* looked and found nothing to watch. The watched set
/// is derived from configuration (#284), so a cockpit with no credentials and
/// no added status pages watches nothing — and says so, rather than reporting
/// the happy path about vendors it is not reading.
pub const NOTHING_WATCHED_MESSAGE: &str =
    "nothing to watch yet — vendors appear as you configure them in Settings";

/// The Services panel payload: one row per watched vendor.
///
/// Every string and colour is decided here, like every other panel's. The row
/// order is the **watched list's**, which [`active_vendors`] builds in
/// [`ServiceId::ALL`]'s order and then appends the operator's own pages to, in
/// the order they arranged them. Fixed either way, so a vendor never moves
/// between polls — a list that re-sorted itself as things broke would be
/// unreadable in exactly the moment it matters.
///
/// Three states, worded apart: no pass yet, a pass that watches nothing, and
/// rows. Collapsing the first two into "all clear" over an empty body would be
/// the panel claiming coverage it does not have. `added` is whether the operator
/// added Service health: a pass that watches nothing because they have not is
/// the setup sentence, since [`NOTHING_WATCHED_MESSAGE`]'s promise that vendors
/// appear would be false.
#[must_use]
pub fn view(statuses: &ServiceStatuses, added: bool) -> Value {
    view_at(statuses, crate::panel::now_unix(), added)
}

/// [`view`] against an explicit clock, for the footer's tests.
#[must_use]
pub fn view_at(statuses: &ServiceStatuses, now: u64, added: bool) -> Value {
    let kind = PanelKind::Services;
    let watched = statuses.watched();
    let rows: Vec<Value> = watched
        .unwrap_or_default()
        .iter()
        .map(|vendor| row(vendor, statuses))
        .collect();
    // "2 degraded" / "all clear". Counted from the rendered rows so the
    // trailing label can never disagree with what is under it — and left empty
    // when there are none, because both "all clear" and "0 degraded" are
    // verdicts about vendors nobody read.
    let degraded = rows.iter().filter(|r| r["degraded"] == json!(true)).count();
    let trailing = match (rows.is_empty(), degraded) {
        (true, _) => String::new(),
        (false, 0) => "all clear".to_owned(),
        (false, n) => format!("{n} degraded"),
    };
    json!({
        "id": kind.id(),
        "title": kind.title(),
        "trailing": trailing,
        // One sentence, not a blank body: an unconfigured panel and a panel
        // still filling in must not look the same, and neither may look like a
        // clean bill of health. Same shape as the Containers panel's.
        "empty": match watched {
            None => json!({ "message": LOADING_MESSAGE }),
            Some(_) if rows.is_empty() && !added => {
                json!({ "message": crate::settings::not_set_up_message(crate::settings::SERVICES_TITLE) })
            }
            Some(_) if rows.is_empty() => json!({ "message": NOTHING_WATCHED_MESSAGE }),
            Some(_) => Value::Null,
        },
        "rows": rows,
        // Drives the frontend's refresh cadence while the panel fills in —
        // published rather than inferred from every row reading "Unknown",
        // which stopped being the pre-first-pass rendering when the vendor list
        // became the operator's.
        "loading": watched.is_none(),
        // The last successful pass against the Services cadence's window. Null
        // before any pass (the loading line speaks then) and while healthy.
        "footer": crate::panel::status_footer(
            statuses.last_success,
            statuses.pass_error.as_deref(),
            now,
            statuses.stale_after_secs(),
        ),
    })
}

/// One watched vendor's row. Total, unlike the [`ServiceId`]-keyed version
/// before it: an [`ActiveVendor`] carries its own label and subject, so there
/// is no vendor this can fail to name and none it needs to invent a name for.
fn row(vendor: &ActiveVendor, statuses: &ServiceStatuses) -> Value {
    let service = vendor.service;
    let (label, subject) = (vendor.label.as_str(), vendor.subject.as_str());
    let entry = statuses.get(service);
    let status = entry.and_then(|e| e.status.as_ref());
    let component = status.and_then(|s| s.component);

    let (state, color) = match component {
        Some(ComponentStatus::Operational) => ("Operational", color::GREEN_DIM),
        Some(ComponentStatus::MajorOutage) => ("Major Outage", color::RED),
        Some(ComponentStatus::PartialOutage) => ("Partial Outage", color::AMBER),
        Some(ComponentStatus::DegradedPerformance) => ("Degraded", color::AMBER),
        // Nothing decoded. For Azure that is the *healthy* reading, because its
        // feed lists incidents and never publishes health — so the two are
        // worded apart rather than sharing one muted "unknown" that would be
        // true of one and misleading about the other.
        None if entry.is_some_and(|e| e.error.is_none()) && !service.publishes_health() => {
            ("No Incidents", color::GREEN_DIM)
        }
        None => ("Unknown", color::MUTED),
    };

    // The reason a refresh failed explains why the row is not newer; it never
    // replaces the row, because the last good reading still stands.
    let detail = match (
        entry.and_then(|e| e.error.as_deref()),
        status.and_then(|s| s.incident.as_ref()),
    ) {
        (Some(error), _) => format!("{subject} — {error}"),
        (None, Some(incident)) => {
            format!("{subject}: {} ({}).", incident.name, incident.impact)
        }
        (None, None) => subject.to_owned(),
    };

    json!({
        "id": service.id(),
        "label": label,
        "state": state,
        "color": color::hex(color),
        "detail": detail,
        // Published rather than derived from the colour: the panel's trailing
        // count reads this, and counting amber pixels would be a second
        // definition of "degraded" free to disagree with the first.
        "degraded": component.is_some_and(ComponentStatus::is_degraded),
        "unknown": state == "Unknown",
        "readFailed": entry.is_some_and(|entry| entry.error.is_some()),
    })
}

/// A fixture covering every rendering the Services panel has: one healthy
/// vendor, one degraded, one in a major outage, one Azure-style "no incidents",
/// and one never read.
///
/// Watches the five built-ins — the fully-configured machine, which is the one
/// the panel's rows are worth a picture of. The empty and still-loading
/// renderings are the *absence* of this, and are covered where they belong: in
/// this module's tests and, for the frontend, by an inline override.
#[must_use]
pub fn fixture_statuses() -> ServiceStatuses {
    let mut s = ServiceStatuses::new();
    s.watching(
        ServiceId::ALL
            .iter()
            .filter_map(|&id| ActiveVendor::builtin(id))
            .collect(),
    );
    let status = |c: Option<ComponentStatus>, incident: Option<&str>| ServiceStatus {
        component: c,
        incident: incident.map(|name| Incident {
            name: name.to_owned(),
            impact: "critical".to_owned(),
        }),
    };
    s.succeeded(
        ServiceId::GitHub,
        status(Some(ComponentStatus::Operational), None),
    );
    s.succeeded(
        ServiceId::Anthropic,
        status(
            Some(ComponentStatus::MajorOutage),
            Some("Elevated API errors"),
        ),
    );
    s.succeeded(
        ServiceId::Vercel,
        status(Some(ComponentStatus::DegradedPerformance), None),
    );
    // Azure's healthy reading: nothing decoded, and no error either.
    s.succeeded(ServiceId::Azure, status(None, None));
    // Neon is left untouched — the never-read row.
    s
}

/// The marketing counterpart of [`fixture_statuses`] (`--dump-services
/// --showcase`): the same five built-ins, every one of them read and fine.
///
/// Neon is read too. An unread vendor is `Unknown`, and the dashboard counts
/// an unknown as needing attention — correctly, so the showcase has to have
/// looked at it rather than leave it out.
#[must_use]
pub fn showcase_statuses() -> ServiceStatuses {
    let mut s = ServiceStatuses::new();
    s.watching(
        ServiceId::ALL
            .iter()
            .filter_map(|&id| ActiveVendor::builtin(id))
            .collect(),
    );
    for id in [
        ServiceId::GitHub,
        ServiceId::Anthropic,
        ServiceId::Vercel,
        ServiceId::Neon,
    ] {
        s.succeeded(
            id,
            ServiceStatus {
                component: Some(ComponentStatus::Operational),
                incident: None,
            },
        );
    }
    // Azure's healthy reading: nothing decoded, and no error either.
    s.succeeded(
        ServiceId::Azure,
        ServiceStatus {
            component: None,
            incident: None,
        },
    );
    s
}

/// Read one **built-in** vendor's status page.
///
/// The three transports differ enough to need their own clients and the same
/// enough to answer one type, which is the whole point of `crates/servicestatus`.
///
/// # Errors
/// [`servicestatus::StatusError`] as each adapter classifies it.
///
/// # Panics
/// On a [`ServiceId::Custom`], which carries no page. **Call [`read_vendor`]
/// instead** — it takes the whole [`ActiveVendor`], so the page an
/// operator-added vendor carries never has to be reconstructed from its id, and
/// this arm stays unreachable by construction.
///
/// The alternative was returning a [`servicestatus::StatusError`], and every
/// variant of that blames a status page — for a vendor whose page this build
/// was never given, that is a fabricated failure, and it would reach the panel
/// wearing a real one's words.
pub async fn read(service: ServiceId) -> Result<ServiceStatus, servicestatus::StatusError> {
    match service {
        ServiceId::GitHub => github::status::client().status().await,
        // `status.claude.com`, not `status.anthropic.com` — the latter 302s
        // here, and a redirect is a convenience a vendor can retire.
        ServiceId::Anthropic => {
            servicestatus::StatusPageClient::new("https://status.claude.com", CLAUDE_API_COMPONENT)
                .status()
                .await
        }
        ServiceId::Vercel => {
            servicestatus::StatusPageClient::new(
                "https://www.vercel-status.com",
                VERCEL_BUILDS_COMPONENT,
            )
            .status()
            .await
        }
        ServiceId::Neon => {
            servicestatus::StatusIoClient::new(servicestatus::statusio::NEON_PAGE_ID, None)
                .status()
                .await
        }
        ServiceId::Azure => servicestatus::AzureFeedClient::new().status().await,
        ServiceId::Custom(id) => {
            unreachable!("operator-added vendor {id} has no built-in status page")
        }
    }
}

/// Read one watched vendor's status page, whoever configured it.
///
/// The total reader over [`active_vendors`]'s list, and the one the poll pass
/// takes: it routes an operator-added vendor to the page **its record
/// carries**, which is the only place that page exists.
/// `crates/servicestatus`'s Statuspage adapter is already parameterized by base
/// URL, so this adds no transport — #284 moves the vendor list from code to
/// data and nothing else.
///
/// # Errors
/// [`servicestatus::StatusError`] as each adapter classifies it.
pub async fn read_vendor(
    vendor: &ActiveVendor,
) -> Result<ServiceStatus, servicestatus::StatusError> {
    match &vendor.source {
        VendorSource::Builtin => read(vendor.service).await,
        VendorSource::Statuspage {
            base_url,
            component_id,
        } => {
            servicestatus::StatusPageClient::new(base_url, component_id)
                .status()
                .await
        }
    }
}

/// `Claude API (api.anthropic.com)` on `status.claude.com`. The API rather than
/// `claude.ai`: this stack calls the API, and the web app can be down while it
/// is fine.
const CLAUDE_API_COMPONENT: &str = "k8w3r06qmzrp";

/// `Builds` on `www.vercel-status.com`. Builds rather than the edge network:
/// a Vercel outage this cockpit cares about is one that stops a deploy.
const VERCEL_BUILDS_COMPONENT: &str = "7ckq6xr6nsbv";

/// Whether a monitored host is answering.
///
/// Two states, not the card's five: `connecting` and `sampler-stalled` are
/// facts about a host we *can* reach, and a banner for either would fire on
/// every launch and every agent restart respectively.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reachability {
    Reachable,
    Unreachable,
}

/// One pass's verdict for one host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostReading<'a> {
    /// The stable id, so a rename does not read as a new host.
    pub id: &'a str,
    pub name: &'a str,
    /// `None` before the host's first poll settles — the same "not a status"
    /// rule the statuspage readings follow.
    pub state: Option<Reachability>,
}

/// The last known reachability of each monitored host.
///
/// A separate watch from [`StatusWatch`] rather than another `ServiceId`
/// variant: a host answers with [`Reachability`] rather than a
/// [`ComponentStatus`], and the two are worded apart to the last sentence.
/// Both key sets change at runtime and both forget what leaves the pass, for
/// the same reason — removal in Settings is not an outage.
///
/// They differ in what an *unsettled* entry means. This watch drops a host
/// whose verdict is `None`, because that is a host whose first poll has not
/// landed and there is nothing to keep; [`StatusWatch`] keeps a vendor whose
/// page it could not read, because that vendor has a baseline worth comparing
/// the next successful read against.
#[derive(Debug, Default)]
pub struct HostWatch {
    seen: BTreeMap<String, Reachability>,
}

impl HostWatch {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget every host's baseline, so the next pass seeds instead of firing.
    ///
    /// Called when the machine resumes from sleep. The tailnet takes a few
    /// seconds to come back, so the first polls after a lid-open fail — and
    /// with the debounce at two ticks that would banner "unreachable" and then
    /// "back online" for every host, every single time. Re-seeding reuses the
    /// rule this watch already has for a host it has never seen, which is
    /// exactly what a host on the far side of a suspend is.
    pub fn reset(&mut self) {
        self.seen.clear();
    }

    /// Diff one poll pass against the last.
    ///
    /// Hosts absent from `readings` are **forgotten**, not reported: a host
    /// removed in Settings has not gone down, and carrying its last state
    /// forever would fire a spurious "back online" if it were ever re-added.
    pub fn observe(&mut self, readings: &[HostReading<'_>], enabled: bool) -> Vec<StatusNotice> {
        self.seen
            .retain(|id, _| readings.iter().any(|r| r.id == id && r.state.is_some()));

        let mut notices = Vec::new();
        for reading in readings {
            let Some(current) = reading.state else {
                continue;
            };
            let previous = self.seen.insert(reading.id.to_owned(), current);
            if !enabled {
                continue;
            }
            match previous {
                None => {}
                Some(previous) if previous == current => {}
                Some(_) => notices.push(match current {
                    Reachability::Reachable => StatusNotice {
                        title: format!("{} · back online", reading.name),
                        body: format!("{} is answering again.", reading.name),
                    },
                    Reachability::Unreachable => StatusNotice {
                        title: format!("{} · unreachable", reading.name),
                        body: format!(
                            "Couldn't reach {}. Check the host is up and the agent is running.",
                            reading.name
                        ),
                    },
                }),
            }
        }
        notices
    }
}

#[cfg(test)]
mod tests;
