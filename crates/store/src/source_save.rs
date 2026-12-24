//! What a source's guided steps apply when the operator presses Finish: the
//! table of sources, every refusal, the credential write, the plan toggle and
//! the one flag, input and tile save with its rollback.
//!
//! This is the logic behind the shell's `settings_save_source` command, so
//! each source #721 puts on the steps starts as a row in [`SOURCES`] and is
//! testable without the shell. A row describes its parts as data (a key, a
//! plan, a flag, typed non-secret inputs, any of them required); [`SOURCES`]
//! says what a row still cannot hold. What only the shell can do comes in
//! through [`SourceSaveEnv`]: the store and credential handles, the dashboard
//! rules, the plan opt-in (it resets the shell's in-memory state) and the
//! wakes.
//!
//! **The pure dashboard helpers were passed in, not moved**: `validate`,
//! `check_tile_count` and `with_source_tile` read the shell's panel catalogue
//! (`dashboard::SOURCES`, scopes, view settings), so they stay beside it and
//! reach this module through [`SourceSaveEnv::tile_added`],
//! [`SourceSaveEnv::tiles_removed`] and [`SourceSaveEnv::persist_dashboard`].

use std::sync::Mutex;

use uuid::Uuid;

use crate::accounts::{org_watched_elsewhere, NAME_REQUIRED, NAME_TAKEN, UNKNOWN_ACCOUNT};
use crate::secrets::{read_credential, Credential};
use crate::{
    CredentialStore, DashboardLayout, Host, SecretKey, Settings, StatusVendor, Store,
    VendorAccount, VendorKind,
};

/// Everything read about Claude: API spend, the plan's limits and local usage.
pub const ANTHROPIC_TITLE: &str = "Anthropic";
/// Everything read about Codex and the OpenAI API.
pub const OPENAI_TITLE: &str = "OpenAI";
/// This Mac or PC's own metrics and containers.
pub const LOCAL_TITLE: &str = "This machine";
/// The status pages of the sources this store has added.
pub const SERVICES_TITLE: &str = "Service health";
/// Neon's database usage and estimated charges.
pub const NEON_TITLE: &str = "Neon";
/// Vercel's billing usage.
pub const VERCEL_TITLE: &str = "Vercel";
/// Sentry's error usage and its scheduled-job monitors.
pub const SENTRY_TITLE: &str = "Sentry";
/// Azure Cost's daily export and monthly budget.
pub const AZURE_TITLE: &str = "Azure Cost";
/// The GitHub organization's Actions billing: hosted minutes, net spend and its
/// Actions budget.
pub const ACTIONS_BILLING_TITLE: &str = "Actions billing";
/// The OpenClaw gateway's activity and device pairing.
pub const OPENCLAW_TITLE: &str = "OpenClaw";
/// A GitHub account: the repos it fetches and the organizations it watches.
pub const GITHUB_TITLE: &str = "GitHub";
/// GitHub's AI credits, for an organization and for a person.
pub const COPILOT_TITLE: &str = "GitHub Copilot";
/// Google Antigravity's plan limits, read from the `agy` CLI.
pub const ANTIGRAVITY_TITLE: &str = "Google Antigravity";

/// A provider whose plan limits a plan opt-in reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanProvider {
    Claude,
    Codex,
    Antigravity,
}

/// The in-memory API spend figure an Admin key feeds, which goes with the key
/// when the key is removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpendFigure {
    Anthropic,
    OpenAi,
    /// The Copilot organization half's figure. It rides the Actions billing
    /// token, so it goes with *that* key.
    CopilotOrg,
    /// The Copilot personal half's figure, which goes with its own key.
    CopilotPersonal,
}

/// The poll loop a save wakes. Every save also wakes the status pages, since
/// any part can add or remove a watched page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceWake {
    /// Both halves of the usage loop.
    UsageEverything,
    /// The metered providers only.
    UsageProviders,
    /// The metered providers and the Sentry Crons loop, which read one token.
    UsageProvidersAndCrons,
    /// The containers loop.
    Containers,
    /// The Azure Cost loop, whose four-hour rhythm would otherwise leave a
    /// corrected export location unread until the next pass.
    Azure,
    /// The Actions billing loop, whose hourly rhythm would otherwise leave a
    /// newly saved token or organization unread until the next pass, and the
    /// metered providers: the same token and organization are Copilot's
    /// organization half's, which the metered loop polls.
    ActionsBillingAndUsageProviders,
    /// The GitHub pass, whose identities are the accounts, and the Service
    /// Health pass, which derives its watched set from them.
    Accounts,
    /// The OpenClaw session, which a changed gateway URL or bearer token must
    /// tear down so a live socket does not stay on the previous gateway.
    OpenClaw,
    /// Nothing besides the status pages.
    StatusPagesOnly,
}

/// Where a part's credential lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAt {
    /// One item, the same for every save of the source.
    Item(SecretKey),
    /// The item the saved row names: each GitHub account keeps its own token, so
    /// the save resolves it from the row.
    Row,
}

/// The credential a part of a source holds, the sentences that refuse it, and
/// the spend figure it feeds, if any.
///
/// Several parts of one source may name the same `secret` (Sentry's token feeds
/// Usage and Scheduled jobs). It is then one key: asked once, kept while any of
/// those parts is ticked, and deleted only when none is. Their sentences and
/// spend figure must agree; the first such part's are the ones used.
#[derive(Debug, Clone, Copy)]
pub struct PartKey {
    pub secret: KeyAt,
    /// Refuses a ticked part that has no key typed and none stored.
    pub missing: &'static str,
    /// Refuses unticking a part whose stored key cannot be read, because a store
    /// that won't answer can't say whether there is anything to delete.
    pub unreadable: &'static str,
    /// The in-memory figure that goes with the key when it is removed.
    pub spend: Option<SpendFigure>,
    /// A key the source works without (OpenClaw's bearer token: most gateways
    /// pair by device instead). A ticked part is never refused for it, and an
    /// empty value keeps what is stored; unticking the part still deletes it,
    /// and so does Finish with the forget intent (`SaveIntents`).
    pub optional: bool,
}

/// A credential a part *reads* and never writes: another source's key, which
/// the part needs before it can be ticked (Copilot's organization half reads
/// the Actions billing token). It is checked among the refusals, before
/// anything is written, and a stored value is dropped at once.
#[derive(Debug, Clone, Copy)]
pub struct Requires {
    pub key: SecretKey,
    /// The non-secret setting that must go with the key (its organization).
    pub setting: fn(&Settings) -> &str,
    /// Refuses a ticked part whose key is absent, or whose setting is blank.
    pub missing: &'static str,
    /// Refuses a ticked part whose key cannot be read, because a store that
    /// won't answer can't say whether it is there.
    pub unreadable: &'static str,
}

/// Writes one typed, non-secret value into the settings. `Err` is the sentence
/// refusing the value, and it is raised before anything is written.
type ApplyInput = fn(&mut Settings, &str) -> Result<(), &'static str>;

/// Writes one typed value into the row being saved, given every other row of the
/// source (for the names and organizations that may not repeat). `Err` is the
/// sentence refusing it.
type ApplyRow = fn(&mut VendorAccount, &[VendorAccount], &str) -> Result<(), String>;

/// Where an input's value is written.
#[derive(Clone, Copy)]
pub enum Apply {
    /// Into the app-wide settings.
    Setting(ApplyInput),
    /// Into the row the save is for. Only a source with rows may name one.
    Row(ApplyRow),
}

/// A non-secret value a part writes at Finish, such as an organization id.
///
/// The value arrives trimmed. An empty value is the empty setting, and a part
/// left unticked writes empty too, so removing a source forgets what it was
/// told. A value the walk did not send is left as it is, unless the input is
/// [`Self::required`].
#[derive(Clone, Copy)]
pub struct SourceInput {
    pub id: &'static str,
    /// A number rather than text, and kept behind Advanced options. How the
    /// steps draw the field; the catalog is tested against them so a drawn
    /// field cannot drift from the input that saves it.
    pub number: bool,
    pub advanced: bool,
    /// The sentence refusing a ticked part that sends this input empty or not at
    /// all (Azure's storage account), or `None` when an empty value is fine. It
    /// is checked with every other refusal, before anything is written, and
    /// only while a part that names the input is ticked: an unticked part is
    /// being removed, and removing needs no value.
    pub required: Option<&'static str>,
    apply: Apply,
}

/// One step of a source's walk: the part's id, as the frontend names it, and
/// what ticking it sets. Every field is optional, so a part is any mix of a key,
/// a plan opt-in, a flag and typed values.
#[derive(Clone, Copy)]
pub struct SourcePart {
    pub id: &'static str,
    pub key: Option<PartKey>,
    pub plan: Option<PlanProvider>,
    /// A credential this part only reads. See [`Requires`].
    pub requires: Option<Requires>,
    /// The flag this part sets: on when ticked, off when not.
    flag: Option<fn(&mut Settings) -> &mut bool>,
    /// A flag every save of this part sets off, ticked or not: a fact that
    /// only means something beside the part's own (This machine's pause).
    cleared: Option<fn(&mut Settings) -> &mut bool>,
    pub inputs: &'static [SourceInput],
    /// The dashboard tile source this part's tile is added under, when it is not
    /// the source's own [`SourceSpec::tile_source`] (Sentry's Scheduled jobs).
    pub tile_source: Option<&'static str>,
}

impl SourcePart {
    const fn new(id: &'static str) -> Self {
        Self {
            id,
            key: None,
            plan: None,
            requires: None,
            flag: None,
            cleared: None,
            inputs: &[],
            tile_source: None,
        }
    }
}

/// A source with a row for each account, rather than one configuration.
pub struct RowSpec {
    /// The vendor a created row authenticates against.
    pub vendor: VendorKind,
}

/// One source the steps can add, change or remove.
pub struct SourceSpec {
    pub kind: &'static str,
    pub title: &'static str,
    /// The dashboard tile source its tile is added under, unless a part names
    /// its own.
    pub tile_source: &'static str,
    pub parts: &'static [SourcePart],
    pub wake: SourceWake,
    /// `Some` for a source whose saves are keyed by a row as well as by kind
    /// (GitHub: one row, one token, one set of organizations per account).
    pub rows: Option<RowSpec>,
}

const ADMIN_KEY_MISSING: &str = "Enter an Admin API key, or untick API key.";
const ADMIN_KEY_UNREADABLE: &str = "Couldn't read the credential store, so a stored API key \
    can't be removed. Nothing changed.";

const NO_BUDGET: &str = "Enter a monthly budget above zero.";
const NO_RATE: &str = "Enter a rate of zero or more.";
const NO_QUOTA: &str = "Enter a whole number of events, or leave the quota empty.";

/// Sentry's one token, named by both of its parts.
const SENTRY_KEY: PartKey = PartKey {
    secret: KeyAt::Item(SecretKey::SentryUsageToken),
    missing: "Enter a Sentry API token.",
    unreadable: "Couldn't read the credential store, so a stored Sentry token can't be \
        removed. Nothing changed.",
    spend: None,
    optional: false,
};

/// Sentry's organization slug, which both of its parts read.
const SENTRY_SLUG: SourceInput = SourceInput {
    id: "orgSlug",
    number: false,
    advanced: false,
    required: Some("Enter your Sentry organization slug."),
    apply: Apply::Setting(|settings, value| {
        value.clone_into(&mut settings.sentry_org_slug);
        Ok(())
    }),
};

/// Copilot's personal token, named by both of its personal parts: the seat
/// (`personal`) and what is billed to the account (`billed`). Removing it drops
/// both readings (`SpendFigure::CopilotPersonal`).
const COPILOT_PERSONAL_KEY: PartKey = PartKey {
    secret: KeyAt::Item(SecretKey::CopilotPersonalToken),
    missing: "Enter a fine-grained token.",
    unreadable: "Couldn't read the credential store, so a stored token can't be \
        removed. Nothing changed.",
    spend: Some(SpendFigure::CopilotPersonal),
    optional: false,
};

/// The GitHub username both of Copilot's personal parts read for.
const COPILOT_USERNAME: SourceInput = SourceInput {
    id: "username",
    number: false,
    advanced: false,
    required: Some("Enter the GitHub username whose Copilot plan to read."),
    apply: Apply::Setting(|settings, value| {
        value.clone_into(&mut settings.copilot_username);
        Ok(())
    }),
};

/// OpenClaw's bearer token. Optional: most gateways authenticate by device
/// pairing, so a ticked part with none typed and none stored is not refused.
const OPENCLAW_KEY: PartKey = PartKey {
    secret: KeyAt::Item(SecretKey::OpenClawBearerToken),
    missing: "Enter a bearer token, or leave it empty.",
    unreadable: "Couldn't read the credential store, so a stored bearer token can't be \
        removed. Nothing changed.",
    spend: None,
    optional: true,
};

/// What Finish says when it refuses to send a saved bearer token to a gateway
/// address the operator has not confirmed it for (#911). The Ready step shows the
/// same words before Finish, so the refusal and the warning cannot differ.
pub const OPENCLAW_REUSE_WARNING: &str = "The saved bearer token would be sent to this new \
    gateway address. Tick the box to send it there, or choose to forget the saved token.";

/// The label of the box that confirms [`OPENCLAW_REUSE_WARNING`].
pub const OPENCLAW_REUSE_LABEL: &str = "Send the saved token to this address";

/// What Finish says when asked both to forget the saved bearer token and to
/// replace it.
const FORGET_AND_TYPED: &str =
    "Choose one: forget the saved token, or type a new one to replace it.";

/// What the operator chose on a source's steps beyond its ticked parts and typed
/// values: intents, never a credential (#911).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SaveIntents<'a> {
    /// Delete the stored value of an optional key of a ticked part, without
    /// removing the source (OpenClaw's bearer token). Refused beside a typed
    /// replacement.
    pub forget_key: bool,
    /// The gateway address the operator confirmed the saved bearer token may be
    /// sent to. It counts only if it is the address this very save writes.
    pub reuse_url: Option<&'a str>,
    /// The parts whose tile an `add_tile` save adds, as their ids; `None` is
    /// every ticked part, which is what the steps offer. A source's own page
    /// names the parts it turned on, so that changing one field never brings
    /// back a tile the operator removed. An unticked part adds none.
    pub add_tiles_for: Option<&'a [String]>,
}

/// The gateway's address. Whether it is usable is the session's to say
/// (`upgrade_request`), not this table's: a second rule here could bless a URL
/// the client then refuses, or refuse one it would have accepted.
const OPENCLAW_GATEWAY_URL: SourceInput = SourceInput {
    id: "gatewayUrl",
    number: false,
    advanced: false,
    required: Some("Enter the gateway\u{2019}s ws:// or wss:// address."),
    apply: Apply::Setting(|settings, value| {
        value.clone_into(&mut settings.openclaw_gateway_url);
        Ok(())
    }),
};

/// A monthly event quota: empty is zero (no quota, which hides the bar), and
/// anything else must be a whole number.
fn quota(value: &str) -> Result<u64, &'static str> {
    if value.is_empty() {
        return Ok(0);
    }
    value.parse::<u64>().map_err(|_| NO_QUOTA)
}

/// A rate in dollars: empty is zero (the shipped default, which hides the row),
/// and anything else must be a finite number of zero or more.
fn rate(value: &str) -> Result<f64, &'static str> {
    if value.is_empty() {
        return Ok(0.0);
    }
    value
        .parse::<f64>()
        .ok()
        .filter(|rate| rate.is_finite() && *rate >= 0.0)
        .ok_or(NO_RATE)
}

/// A monthly budget in dollars: empty is zero (no budget, which hides the bar),
/// and anything else must be a finite number above zero. A ticked budget with
/// nothing typed is refused by the input's `required` sentence first, so zero
/// here is only ever a part being removed.
fn budget(value: &str) -> Result<f64, &'static str> {
    if value.is_empty() {
        return Ok(0.0);
    }
    value
        .parse::<f64>()
        .ok()
        .filter(|amount| amount.is_finite() && *amount > 0.0)
        .ok_or(NO_BUDGET)
}

/// The GitHub account's name: the label every per-account line on the Repos
/// panel carries. A name another account has is refused, and an empty one is
/// left as it is, because a ticked part that sends it empty is already refused
/// by the input's `required` sentence.
fn account_name(
    account: &mut VendorAccount,
    others: &[VendorAccount],
    value: &str,
) -> Result<(), String> {
    if value.is_empty() {
        return Ok(());
    }
    if others
        .iter()
        .any(|other| other.label.eq_ignore_ascii_case(value))
    {
        return Err(NAME_TAKEN.to_owned());
    }
    value.clone_into(&mut account.label);
    Ok(())
}

/// The organizations an account watches, typed as a list: names separated by
/// commas or spaces, each once, in the order typed. A list equal to what the
/// account watches now changes nothing, so a never-configured account
/// (`None`) stays unknown until a name is typed; any other list is a deliberate
/// selection, the empty one included ("watch nothing"). An organization another
/// account watches is refused.
fn account_orgs(
    account: &mut VendorAccount,
    others: &[VendorAccount],
    value: &str,
) -> Result<(), String> {
    let mut orgs: Vec<String> = Vec::new();
    for org in value.split(|c: char| c == ',' || c.is_whitespace()) {
        if org.is_empty() || orgs.iter().any(|seen| seen.eq_ignore_ascii_case(org)) {
            continue;
        }
        if let Some(owner) = org_watched_elsewhere(others, account.id, org) {
            return Err(format!(
                "Skipped \u{2014} {org} is already watched by {}.",
                owner.label
            ));
        }
        orgs.push(org.to_owned());
    }
    if orgs != account.orgs.clone().unwrap_or_default() {
        account.orgs = Some(orgs);
    }
    Ok(())
}

/// Every source the steps know.
///
/// A row is a source's whole description, as parts: each part names its id, and
/// may hold a key (with its refusal sentences and the spend figure it feeds), a
/// plan opt-in, a flag and typed non-secret inputs. [`save_source_with`] reads
/// nothing else. Parts may share a key (Sentry's token feeds Usage and
/// Scheduled jobs) or an input id (its organization slug): a shared one is
/// kept while any part that names it is ticked, and forgotten only when none
/// is. What a later source still has to add is a new wake, spend or plan
/// variant, which needs an arm in the shell's `match` on it, and anything the
/// shape cannot say: several different credentials in one source, since the
/// typed secret goes to the source's first keyed part. GitHub has a token per
/// account, which is not that case: its row is [`SourceSpec::rows`], its key is
/// [`KeyAt::Row`], and [`save_source_with`] is told which row it is saving.
///
/// An input may be `required`: a ticked part that sends it empty, or not at all,
/// is refused with the input's own sentence (Azure Cost's export location and
/// budget). A source with no key at all is a source whose reads are signed
/// elsewhere; Azure Cost's are by the `az` CLI session, so its parts hold inputs
/// and nothing else.
pub const SOURCES: [SourceSpec; 13] = [
    SourceSpec {
        kind: "anthropic",
        title: ANTHROPIC_TITLE,
        tile_source: "aiUsage",
        parts: &[
            SourcePart {
                key: Some(PartKey {
                    secret: KeyAt::Item(SecretKey::AnthropicAdminKey),
                    missing: ADMIN_KEY_MISSING,
                    unreadable: ADMIN_KEY_UNREADABLE,
                    spend: Some(SpendFigure::Anthropic),
                    optional: false,
                }),
                ..SourcePart::new("api")
            },
            SourcePart {
                plan: Some(PlanProvider::Claude),
                ..SourcePart::new("subscription")
            },
            SourcePart {
                flag: Some(|settings| &mut settings.claude_local_logs_enabled),
                ..SourcePart::new("local")
            },
        ],
        wake: SourceWake::UsageEverything,
        rows: None,
    },
    SourceSpec {
        kind: "openai",
        title: OPENAI_TITLE,
        tile_source: "aiUsage",
        parts: &[
            SourcePart {
                key: Some(PartKey {
                    secret: KeyAt::Item(SecretKey::OpenAiAdminKey),
                    missing: ADMIN_KEY_MISSING,
                    unreadable: ADMIN_KEY_UNREADABLE,
                    spend: Some(SpendFigure::OpenAi),
                    optional: false,
                }),
                ..SourcePart::new("api")
            },
            SourcePart {
                plan: Some(PlanProvider::Codex),
                ..SourcePart::new("subscription")
            },
        ],
        wake: SourceWake::UsageProviders,
        rows: None,
    },
    SourceSpec {
        kind: "copilot",
        title: COPILOT_TITLE,
        tile_source: "aiUsage",
        parts: &[
            // Reads the Actions billing token and organization; owns no key, so
            // unticking it can never delete that token.
            SourcePart {
                flag: Some(|settings| &mut settings.copilot_org_enabled),
                requires: Some(Requires {
                    key: SecretKey::ActionsBillingToken,
                    setting: |settings| settings.actions_billing_org.as_str(),
                    missing: "Set up Actions billing first \u{2014} Copilot's organization \
                        figures use its token and organization.",
                    unreadable: "Couldn't read the credential store, so Actions billing's token \
                        can't be checked. Nothing changed.",
                }),
                ..SourcePart::new("org")
            },
            // The seat: the token owner's own plan or employer seat limit.
            SourcePart {
                key: Some(COPILOT_PERSONAL_KEY),
                flag: Some(|settings| &mut settings.copilot_seat_enabled),
                inputs: &[COPILOT_USERNAME],
                ..SourcePart::new("personal")
            },
            // What GitHub billed to the token owner's own account. The same
            // token and username as the seat, asked once, so either part can be
            // on alone: an employer's seat has nothing billed to the person, and
            // a token whose owner is that employer can't be given Plan: Read.
            SourcePart {
                key: Some(COPILOT_PERSONAL_KEY),
                flag: Some(|settings| &mut settings.copilot_personal_billing_enabled),
                inputs: &[COPILOT_USERNAME],
                ..SourcePart::new("billed")
            },
        ],
        wake: SourceWake::UsageProviders,
        rows: None,
    },
    SourceSpec {
        kind: "antigravity",
        title: ANTIGRAVITY_TITLE,
        tile_source: "aiUsage",
        parts: &[SourcePart {
            plan: Some(PlanProvider::Antigravity),
            ..SourcePart::new("subscription")
        }],
        wake: SourceWake::StatusPagesOnly,
        rows: None,
    },
    SourceSpec {
        kind: "local",
        title: LOCAL_TITLE,
        tile_source: "hosts",
        parts: &[SourcePart {
            flag: Some(|settings| &mut settings.local_monitoring_enabled),
            cleared: Some(|settings| &mut settings.local_source_paused),
            ..SourcePart::new("local")
        }],
        wake: SourceWake::Containers,
        rows: None,
    },
    SourceSpec {
        kind: "services",
        title: SERVICES_TITLE,
        tile_source: "services",
        parts: &[SourcePart {
            flag: Some(|settings| &mut settings.service_health_enabled),
            ..SourcePart::new("services")
        }],
        wake: SourceWake::StatusPagesOnly,
        rows: None,
    },
    SourceSpec {
        kind: "neon",
        title: NEON_TITLE,
        tile_source: "usage",
        parts: &[SourcePart {
            key: Some(PartKey {
                secret: KeyAt::Item(SecretKey::NeonApiKey),
                missing: "Enter an organization API key.",
                unreadable: "Couldn't read the credential store, so a stored organization API \
                    key can't be removed. Nothing changed.",
                spend: None,
                optional: false,
            }),
            inputs: &[
                SourceInput {
                    id: "orgId",
                    number: false,
                    advanced: false,
                    required: None,
                    apply: Apply::Setting(|settings, value| {
                        value.clone_into(&mut settings.neon_org_id);
                        Ok(())
                    }),
                },
                SourceInput {
                    id: "usdPerCuHour",
                    number: true,
                    advanced: true,
                    required: None,
                    apply: Apply::Setting(|settings, value| {
                        settings.neon_usd_per_cu_hour = rate(value)?;
                        Ok(())
                    }),
                },
                SourceInput {
                    id: "usdPerGibMonth",
                    number: true,
                    advanced: true,
                    required: None,
                    apply: Apply::Setting(|settings, value| {
                        settings.neon_usd_per_gib_month = rate(value)?;
                        Ok(())
                    }),
                },
            ],
            ..SourcePart::new("neon")
        }],
        wake: SourceWake::UsageProviders,
        rows: None,
    },
    SourceSpec {
        kind: "vercel",
        title: VERCEL_TITLE,
        tile_source: "usage",
        parts: &[SourcePart {
            key: Some(PartKey {
                secret: KeyAt::Item(SecretKey::VercelApiToken),
                missing: "Enter an API token.",
                unreadable: "Couldn't read the credential store, so a stored API token can't \
                    be removed. Nothing changed.",
                spend: None,
                optional: false,
            }),
            inputs: &[SourceInput {
                id: "teamId",
                number: false,
                advanced: false,
                required: None,
                apply: Apply::Setting(|settings, value| {
                    value.clone_into(&mut settings.vercel_team_id);
                    Ok(())
                }),
            }],
            ..SourcePart::new("vercel")
        }],
        wake: SourceWake::UsageProviders,
        rows: None,
    },
    SourceSpec {
        kind: "sentry",
        title: SENTRY_TITLE,
        tile_source: "usage",
        parts: &[
            SourcePart {
                key: Some(SENTRY_KEY),
                flag: Some(|settings| &mut settings.sentry_usage_enabled),
                inputs: &[
                    SENTRY_SLUG,
                    SourceInput {
                        id: "quota",
                        number: true,
                        advanced: true,
                        required: None,
                        apply: Apply::Setting(|settings, value| {
                            settings.sentry_monthly_event_quota = quota(value)?;
                            Ok(())
                        }),
                    },
                ],
                ..SourcePart::new("usage")
            },
            SourcePart {
                key: Some(SENTRY_KEY),
                flag: Some(|settings| &mut settings.sentry_crons_enabled),
                inputs: &[SENTRY_SLUG],
                tile_source: Some("sentryCrons"),
                ..SourcePart::new("crons")
            },
        ],
        wake: SourceWake::UsageProvidersAndCrons,
        rows: None,
    },
    SourceSpec {
        kind: "azure",
        title: AZURE_TITLE,
        tile_source: "azureCost",
        parts: &[
            SourcePart {
                inputs: &[
                    SourceInput {
                        id: "account",
                        number: false,
                        advanced: false,
                        required: Some("Enter the storage account that holds the cost export."),
                        apply: Apply::Setting(|settings, value| {
                            value.clone_into(&mut settings.azure_storage_account);
                            Ok(())
                        }),
                    },
                    SourceInput {
                        id: "container",
                        number: false,
                        advanced: false,
                        required: Some("Enter the container the cost export is written to."),
                        apply: Apply::Setting(|settings, value| {
                            value.clone_into(&mut settings.azure_cost_container);
                            Ok(())
                        }),
                    },
                ],
                ..SourcePart::new("export")
            },
            SourcePart {
                inputs: &[SourceInput {
                    id: "budgetUsd",
                    number: true,
                    advanced: false,
                    required: Some(NO_BUDGET),
                    apply: Apply::Setting(|settings, value| {
                        settings.azure_monthly_budget_usd = budget(value)?;
                        Ok(())
                    }),
                }],
                ..SourcePart::new("budget")
            },
        ],
        wake: SourceWake::Azure,
        rows: None,
    },
    SourceSpec {
        kind: "actionsBilling",
        title: ACTIONS_BILLING_TITLE,
        tile_source: "actionsBilling",
        parts: &[SourcePart {
            key: Some(PartKey {
                secret: KeyAt::Item(SecretKey::ActionsBillingToken),
                missing: "Enter a billing token.",
                unreadable: "Couldn't read the credential store, so a stored billing token \
                    can't be removed. Nothing changed.",
                spend: Some(SpendFigure::CopilotOrg),
                optional: false,
            }),
            inputs: &[SourceInput {
                id: "org",
                number: false,
                advanced: false,
                required: Some("Enter the GitHub organization whose Actions billing to read."),
                apply: Apply::Setting(|settings, value| {
                    value.clone_into(&mut settings.actions_billing_org);
                    Ok(())
                }),
            }],
            ..SourcePart::new("billing")
        }],
        wake: SourceWake::ActionsBillingAndUsageProviders,
        rows: None,
    },
    SourceSpec {
        kind: "openclaw",
        title: OPENCLAW_TITLE,
        tile_source: "openclawAgents",
        parts: &[SourcePart {
            key: Some(OPENCLAW_KEY),
            inputs: &[OPENCLAW_GATEWAY_URL],
            ..SourcePart::new("gateway")
        }],
        wake: SourceWake::OpenClaw,
        rows: None,
    },
    SourceSpec {
        kind: "account",
        title: GITHUB_TITLE,
        tile_source: "ghWorkflows",
        parts: &[
            SourcePart {
                key: Some(PartKey {
                    secret: KeyAt::Row,
                    missing: "Enter a fine-grained token.",
                    unreadable: "Couldn't read the credential store, so a stored token can't be \
                        removed. Nothing changed.",
                    spend: None,
                    optional: false,
                }),
                inputs: &[SourceInput {
                    id: "name",
                    number: false,
                    advanced: false,
                    required: Some(NAME_REQUIRED),
                    apply: Apply::Row(account_name),
                }],
                ..SourcePart::new("token")
            },
            SourcePart {
                inputs: &[SourceInput {
                    id: "orgs",
                    number: false,
                    advanced: false,
                    required: None,
                    apply: Apply::Row(account_orgs),
                }],
                tile_source: Some("ghRunners"),
                ..SourcePart::new("orgs")
            },
        ],
        wake: SourceWake::Accounts,
        rows: Some(RowSpec {
            vendor: VendorKind::GitHub,
        }),
    },
];

/// The source named `kind`, or `None` for one the steps do not know.
#[must_use]
pub fn spec(kind: &str) -> Option<&'static SourceSpec> {
    SOURCES.iter().find(|spec| spec.kind == kind)
}

/// What a save needs from the shell.
pub trait SourceSaveEnv {
    /// The store. The save takes its lock itself. [`Self::tile_added`],
    /// [`Self::tiles_removed`] and [`Self::persist_dashboard`] run under it (the
    /// last is handed the locked store), so none of them may touch the store;
    /// every other method here is called with the lock free.
    fn store(&self) -> &Mutex<Store>;
    /// The OS credential store.
    fn credentials(&self) -> &dyn CredentialStore;
    /// `current` with a tile of `source` added, or `None` when it already has
    /// one. Everything the shell's dashboard rules can refuse is refused here,
    /// so a caller can ask before it writes anything.
    ///
    /// # Errors
    /// The sentence to show when the layout refuses the tile.
    fn tile_added(
        &self,
        current: &DashboardLayout,
        source: &str,
    ) -> Result<Option<DashboardLayout>, String>;
    /// `current` without the tiles whose ids are `ids`, or `None` when it has
    /// none of them (an id that went while Finish ran is already removed).
    /// The inverse of [`Self::tile_added`], with the same rule: whatever the
    /// shell's dashboard rules can refuse is refused here, before any write.
    ///
    /// # Errors
    /// The sentence to show when the layout refuses the edit.
    fn tiles_removed(
        &self,
        current: &DashboardLayout,
        ids: &[String],
    ) -> Result<Option<DashboardLayout>, String>;
    /// Validates and saves `layout`, which was read at `expected_revision`.
    ///
    /// # Errors
    /// The sentence to show when the layout is refused or the write fails.
    fn persist_dashboard(
        &self,
        store: &mut Store,
        layout: DashboardLayout,
        expected_revision: u64,
    ) -> Result<(), String>;
    /// Whether the plan opt-in for `provider` is on now.
    fn plan_enabled(&self, provider: PlanProvider) -> bool;
    /// Applies one plan opt-in, and says how it went (a status starting with
    /// `Failed` is a failed save).
    fn set_plan(&self, provider: PlanProvider, enabled: bool) -> Option<String>;
    /// Drops the spend figure a removed key fed.
    fn unconfigure_spend(&self, spend: SpendFigure);
    /// Wakes `wake`'s loop and the status pages, after a save.
    fn wake(&self, wake: SourceWake);
    /// What removing `row` cost, as the save reports it, or `None` for the plain
    /// "removed". Called with the store locked and the row already gone from it,
    /// so it may read what the row leaves behind (the repos it fetched) but must
    /// not lock the store.
    fn row_removed(&self, _store: &Store, _row: &VendorAccount) -> Option<String> {
        None
    }
}

/// The tile sources a save adds tiles for: each ticked part's own, or the
/// source's, once each.
fn tile_sources<'a>(spec: &'a SourceSpec, wants: &dyn Fn(&str) -> bool) -> Vec<&'a str> {
    let mut sources: Vec<&str> = Vec::new();
    for part in spec.parts.iter().filter(|part| wants(part.id)) {
        let source = part.tile_source.unwrap_or(spec.tile_source);
        if !sources.contains(&source) {
            sources.push(source);
        }
    }
    // A part id the table does not know still asks for the source's tile.
    if sources.is_empty() {
        sources.push(spec.tile_source);
    }
    sources
}

/// The sentence refusing a `removeTiles` id this save does not leave without a
/// source: no such tile, or one another source still feeds.
const UNKNOWN_TILE: &str = "Skipped \u{2014} unknown tile.";

/// What decides whether another source still feeds a tile source: the store's
/// own sections and which credentials are stored. Borrowed, so the one
/// definition of "a source is set up" is shared by what the steps offer and
/// what the save accepts.
pub struct FeedFacts<'a> {
    pub settings: &'a Settings,
    pub accounts: &'a [VendorAccount],
    pub hosts: &'a [Host],
    pub vendors: &'a [StatusVendor],
    /// Whether a credential item holds a value, or may (a store that won't
    /// answer counts as there, as the Sources list counts it).
    pub there: &'a dyn Fn(SecretKey) -> bool,
}

/// Whether the source `kind` is added: the test the Sources list uses to give
/// it a row. `skip` is an account row to leave out of the count.
#[must_use]
pub fn source_added(kind: &str, facts: &FeedFacts<'_>, skip: Option<Uuid>) -> bool {
    let s = facts.settings;
    let there = facts.there;
    match kind {
        "anthropic" => {
            there(SecretKey::AnthropicAdminKey)
                || s.claude_plan_usage_enabled
                || s.claude_local_logs_enabled
        }
        "openai" => there(SecretKey::OpenAiAdminKey) || s.codex_plan_usage_enabled,
        "copilot" => s.copilot_org_enabled || there(SecretKey::CopilotPersonalToken),
        "antigravity" => s.antigravity_plan_usage_enabled,
        "local" => s.local_source_added(),
        "services" => s.service_health_enabled,
        "neon" => !s.neon_org_id.is_empty() || there(SecretKey::NeonApiKey),
        "vercel" => !s.vercel_team_id.is_empty() || there(SecretKey::VercelApiToken),
        "sentry" => !s.sentry_org_slug.is_empty() || there(SecretKey::SentryUsageToken),
        "azure" => {
            !s.azure_storage_account.is_empty()
                || !s.azure_cost_container.is_empty()
                || s.azure_monthly_budget_usd > 0.0
        }
        "actionsBilling" => {
            !s.actions_billing_org.is_empty() || there(SecretKey::ActionsBillingToken)
        }
        "openclaw" => !s.openclaw_gateway_url.is_empty() || there(SecretKey::OpenClawBearerToken),
        "account" => facts
            .accounts
            .iter()
            .any(|account| Some(account.id) != skip),
        _ => false,
    }
}

/// The tile source a part's tile is under.
fn part_tile_source(spec: &SourceSpec, part: &SourcePart) -> &'static str {
    part.tile_source.unwrap_or(spec.tile_source)
}

/// Every tile source `spec` can feed, once each.
#[must_use]
pub fn tile_sources_of(spec: &SourceSpec) -> Vec<&'static str> {
    let mut sources = vec![spec.tile_source];
    for part in spec.parts {
        let source = part_tile_source(spec, part);
        if !sources.contains(&source) {
            sources.push(source);
        }
    }
    sources
}

/// Whether `part` of an added source feeds its tile source. Where a source's
/// parts feed different tiles (Sentry's Usage and Scheduled jobs), a part that
/// has a flag feeds only while it is on; elsewhere an added source feeds all.
fn part_feeds(spec: &SourceSpec, part: &SourcePart, settings: &Settings) -> bool {
    let split = spec
        .parts
        .iter()
        .any(|other| part_tile_source(spec, other) != spec.tile_source);
    match part.flag {
        Some(flag) if split => *flag(&mut settings.clone()),
        _ => true,
    }
}

/// Whether anything other than the source `kind` (and, for an account, other
/// than `row`) still feeds `tile_source`: another added source with a part
/// under it, a remote host for Machines, a status page for Service health.
#[must_use]
pub fn fed_elsewhere(
    kind: &str,
    row: Option<Uuid>,
    tile_source: &str,
    facts: &FeedFacts<'_>,
) -> bool {
    match tile_source {
        "hosts" if !facts.hosts.is_empty() => return true,
        "services" if !facts.vendors.is_empty() => return true,
        _ => {}
    }
    SOURCES.iter().any(|other| {
        let mine = other.kind == kind;
        // Another account feeds what this one does; any other source of the
        // same kind is the one being saved.
        if mine && other.rows.is_none() {
            return false;
        }
        source_added(other.kind, facts, mine.then_some(row).flatten())
            && other.parts.iter().any(|part| {
                part_tile_source(other, part) == tile_source
                    && part_feeds(other, part, facts.settings)
            })
    })
}

/// Whether `spec`, as the store has it now, feeds `tile_source` through a part
/// that is on: the added source's parts, where a split source's flagged part
/// counts only while its flag is on.
fn fed_before(spec: &SourceSpec, tile_source: &str, facts: &FeedFacts<'_>) -> bool {
    source_added(spec.kind, facts, None)
        && spec.parts.iter().any(|part| {
            part_tile_source(spec, part) == tile_source && part_feeds(spec, part, facts.settings)
        })
}

/// The tile sources a save of `spec` leaves with no feeder: one of this
/// source's, that none of the parts still ticked feeds (`kept`, empty for a
/// removal), and that nothing else feeds.
///
/// A save that keeps some part only takes a tile source away by turning off a
/// part that fed it (it was on before this save); a part that was already off is
/// not being unticked. A removal offers every tile source the source can feed.
#[must_use]
pub fn orphaned_tile_sources(
    spec: &SourceSpec,
    row: Option<Uuid>,
    kept: &[&str],
    facts: &FeedFacts<'_>,
) -> Vec<&'static str> {
    tile_sources_of(spec)
        .into_iter()
        .filter(|source| {
            !kept.contains(source)
                && (kept.is_empty() || fed_before(spec, source, facts))
                && !fed_elsewhere(spec.kind, row, source, facts)
        })
        .collect()
}

/// The layout this save leaves the dashboard with, and the revision it was read
/// at, or `None` when nothing changes: the tiles in `remove` taken out, then a
/// tile of each of `sources` put in unless it is there. Everything
/// `persist_dashboard` can refuse is refused here, so a caller can ask before it
/// writes anything.
fn layout_with_tiles(
    env: &dyn SourceSaveEnv,
    store: &Store,
    sources: &[&str],
    remove: &[String],
) -> Result<Option<(DashboardLayout, u64)>, String> {
    let current = store
        .dashboard()
        .cloned()
        .unwrap_or_else(DashboardLayout::shipped);
    let mut next: Option<DashboardLayout> = None;
    if !remove.is_empty() {
        next = env.tiles_removed(&current, remove)?;
    }
    for source in sources {
        if let Some(added) = env.tile_added(next.as_ref().unwrap_or(&current), source)? {
            next = Some(added);
        }
    }
    Ok(next.map(|next| (next, current.revision)))
}

/// What the save offered to remove, checked before the first write: each id
/// must be a tile whose tile source this very save leaves with no feeder. The
/// answer is the sentence naming them once they are gone.
fn removal_check(
    env: &dyn SourceSaveEnv,
    spec: &SourceSpec,
    row: Option<Uuid>,
    kept: &[&str],
    remove: &[String],
) -> Result<String, String> {
    if remove.is_empty() {
        return Ok(String::new());
    }
    let credentials = env.credentials();
    let there = |key: SecretKey| !matches!(read_credential(credentials, key), Credential::Absent);
    let store = env.store().lock().expect("store poisoned");
    let facts = FeedFacts {
        settings: store.settings(),
        accounts: store.accounts(),
        hosts: store.hosts(),
        vendors: store.status_vendors(),
        there: &there,
    };
    let orphaned = orphaned_tile_sources(spec, row, kept, &facts);
    let layout = store
        .dashboard()
        .cloned()
        .unwrap_or_else(DashboardLayout::shipped);
    for id in remove {
        layout
            .tiles
            .iter()
            .find(|tile| tile.id == *id)
            .filter(|tile| orphaned.contains(&tile.source.as_str()))
            .ok_or_else(|| UNKNOWN_TILE.to_owned())?;
    }
    // Named in the order the overview shows them.
    let nouns: Vec<String> = layout
        .tiles
        .iter()
        .filter(|tile| remove.contains(&tile.id))
        .map(|tile| format!("the {} tile", tile.title))
        .collect();
    Ok(if nouns.is_empty() {
        String::new()
    } else {
        format!(" Removed {}.", nouns.join(" and "))
    })
}

/// What the typed inputs are written into: the settings, and the row a source
/// with rows is saving (`None` for a source without, and for a removal, which
/// writes nothing into the row it deletes), beside the source's other rows.
struct Draft<'a> {
    settings: &'a mut Settings,
    row: Option<&'a mut VendorAccount>,
    others: &'a [VendorAccount],
}

/// Every typed input the parts a save leaves ticked were sent, written into
/// `draft`; an unticked part writes empty, and an input not sent is left as
/// it is, unless it is required of a ticked part, which refuses it.
///
/// # Errors
/// The sentence refusing a value, the sentence of a required input a ticked part
/// sent empty or not at all, or an input no part of the source declares.
fn apply_inputs(
    spec: &SourceSpec,
    wants: &dyn Fn(&str) -> bool,
    inputs: &[(String, String)],
    draft: &mut Draft<'_>,
) -> Result<(), String> {
    let declared = |id: &str| {
        spec.parts
            .iter()
            .any(|part| part.inputs.iter().any(|input| input.id == id))
    };
    if inputs.iter().any(|(id, _)| !declared(id)) {
        return Err("Skipped \u{2014} unknown field.".to_owned());
    }
    // An input several parts name is one value: written while any of them is
    // ticked, and forgotten only when none is.
    let mut done: Vec<&str> = Vec::new();
    for part in spec.parts {
        for input in part.inputs {
            if done.contains(&input.id) {
                continue;
            }
            done.push(input.id);
            let ticked = spec
                .parts
                .iter()
                .any(|other| wants(other.id) && other.inputs.iter().any(|i| i.id == input.id));
            let sent = inputs.iter().find(|(id, _)| id == input.id);
            let value = match (ticked, sent) {
                (true, Some((_, value))) => value.trim(),
                (true, None) if input.required.is_none() => continue,
                (true, None) | (false, _) => "",
            };
            if let (true, true, Some(missing)) = (ticked, value.is_empty(), input.required) {
                return Err(missing.to_owned());
            }
            match input.apply {
                Apply::Setting(apply) => apply(draft.settings, value).map_err(str::to_owned)?,
                Apply::Row(apply) => {
                    if let Some(row) = draft.row.as_deref_mut() {
                        apply(row, draft.others, value)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// [`save_source_removing`] for a save that offers no tile for removal: every
/// call that never offered one is the call it always was.
///
/// # Errors
/// As [`save_source_removing`].
pub fn save_source_with(
    env: &dyn SourceSaveEnv,
    kind: &str,
    row: Option<&str>,
    parts: &[String],
    secret: Option<&str>,
    inputs: &[(String, String)],
    add_tile: bool,
) -> Result<String, String> {
    save_source_removing(env, kind, row, parts, secret, inputs, add_tile, &[])
}

/// [`save_source_with`] for a source that has no rows and is sent no typed
/// input.
///
/// # Errors
/// As [`save_source_with`].
pub fn save_source(
    env: &dyn SourceSaveEnv,
    kind: &str,
    parts: &[String],
    secret: Option<&str>,
    add_tile: bool,
) -> Result<String, String> {
    save_source_with(env, kind, None, parts, secret, &[], add_tile)
}

/// The sentence for a source with rows sent some of its parts: a row is set up
/// with all of them, or removed with none.
const PARTIAL_ROW: &str =
    "Skipped \u{2014} an account is set up with all of its steps, or removed.";

/// The sentence for a new row asked to be removed: it has nothing to remove.
const NOTHING_TO_SET_UP: &str = "Skipped \u{2014} nothing to set up.";

/// The row a save is for, once it has been looked up.
struct Row {
    /// The row as it is saved now, or `None` for one the save creates.
    before: Option<VendorAccount>,
    /// The row as it will be saved: the one it was, or the one being created.
    draft: VendorAccount,
    /// Where its token lives.
    key: SecretKey,
    /// Whether the row's stored item name is one nothing recognises, which a
    /// typed token repairs by adopting the row's own `vendor-<id>` item.
    adopts: bool,
}

/// The row `row` names for a source that has rows, a new one when it names
/// none, or `None` for a source that has none.
///
/// # Errors
/// The sentence refusing the row: one sent to a source without rows, an id no
/// row has, or a new row with nothing to set up.
fn resolve_row(
    env: &dyn SourceSaveEnv,
    spec: &SourceSpec,
    row: Option<&str>,
    parts: &[String],
) -> Result<Option<Row>, String> {
    match (&spec.rows, row) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err("Skipped \u{2014} unknown source.".to_owned()),
        (Some(rows), None) => {
            if parts.is_empty() {
                return Err(NOTHING_TO_SET_UP.to_owned());
            }
            let mut draft = VendorAccount::new(rows.vendor, "", "");
            let key = SecretKey::VendorToken(draft.id);
            draft.secret_account = key.account();
            Ok(Some(Row {
                before: None,
                draft,
                key,
                adopts: false,
            }))
        }
        (Some(_), Some(raw)) => {
            let id = Uuid::parse_str(raw).map_err(|_| UNKNOWN_ACCOUNT.to_owned())?;
            let before = env
                .store()
                .lock()
                .expect("store poisoned")
                .account(id)
                .cloned()
                .ok_or_else(|| UNKNOWN_ACCOUNT.to_owned())?;
            let named = before.secret_key();
            Ok(Some(Row {
                key: named.unwrap_or(SecretKey::VendorToken(id)),
                adopts: named.is_none(),
                draft: before.clone(),
                before: Some(before),
            }))
        }
    }
}

/// Everything a source's steps apply, all at once on Finish.
///
/// `Err` is the sentence to show, and the steps stay open with the operator's
/// choices. Every refusal is checked before the first write, so it changes
/// nothing. Only a failure can follow a write: an I/O error, or a dashboard edit
/// that filled the last slot while Finish ran, because the tile is derived again
/// inside the save's lock. Finish is safe to repeat after either: the flags, the
/// typed inputs and the tile go back, and a key or plan already written stays
/// (a token minted for a row the save was creating is deleted again, since
/// nothing would name it).
///
/// `row` is the row of a source that has rows ([`SourceSpec::rows`]): the id of
/// the account the steps were opened on, or `None` for one that does not exist
/// yet and is created here, under an id minted at Finish. It must be `None` for
/// a source without rows. The row's token is the source's key
/// ([`KeyAt::Row`]), and no parts is that row removed.
///
/// `secret` is the key the operator typed, if any, for the source's first keyed
/// part. It goes straight to the credential store and is never logged.
/// `inputs` are the non-secret values typed on the parts, as `(input id, value)`;
/// they are checked first, like every refusal, and written under the same lock
/// and in the same save as the flags and the tile.
///
/// `remove_tiles` are the ids of tiles the operator agreed to remove with the
/// source: a request, not a command. Each must be a tile whose tile source this
/// very save leaves with no feeder (every part under it unticked, and no other
/// added source, remote host or status page feeding it), or the save is refused
/// before the first write. The accepted ones go in the same dashboard write as
/// the tile the save may add.
///
/// # Errors
/// The refusal or failure sentence, as above.
///
/// # Panics
/// If the store's lock is poisoned.
#[allow(clippy::too_many_arguments)]
pub fn save_source_removing(
    env: &dyn SourceSaveEnv,
    kind: &str,
    row: Option<&str>,
    parts: &[String],
    secret: Option<&str>,
    inputs: &[(String, String)],
    add_tile: bool,
    remove_tiles: &[String],
) -> Result<String, String> {
    save_source_intending(
        env,
        kind,
        row,
        parts,
        secret,
        inputs,
        add_tile,
        remove_tiles,
        SaveIntents::default(),
    )
}

/// [`save_source_removing`] with what else the operator chose (`intents`).
///
/// A forget intent deletes an optional key's stored value at Finish, before the
/// source's loops are woken, and leaves the rest of the source as saved. A
/// stored OpenClaw bearer token that would go to a gateway address differing
/// from the saved one is refused, with every other refusal and before the first
/// write, unless `intents.reuse_url` confirms that address (#911).
///
/// # Errors
/// As [`save_source_removing`], and the sentences above.
///
/// # Panics
/// If the store's lock is poisoned.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
pub fn save_source_intending(
    env: &dyn SourceSaveEnv,
    kind: &str,
    row: Option<&str>,
    parts: &[String],
    secret: Option<&str>,
    inputs: &[(String, String)],
    add_tile: bool,
    remove_tiles: &[String],
    intents: SaveIntents<'_>,
) -> Result<String, String> {
    let wants = |part: &str| parts.iter().any(|id| id == part);
    let Some(spec) = spec(kind) else {
        return Err("Skipped \u{2014} unknown source.".to_owned());
    };
    // Unticking the token deletes it, and a row created without it has no name:
    // the steps always send every part, so anything between is refused.
    if spec.rows.is_some() && !parts.is_empty() && !spec.parts.iter().all(|part| wants(part.id)) {
        return Err(PARTIAL_ROW.to_owned());
    }
    let mut row = resolve_row(env, spec, row, parts)?;
    let removing = row.is_some() && parts.is_empty();
    let row_id = row.as_ref().map(|row| row.draft.id);

    // Whatever can refuse goes first.
    let secret = secret.map(str::trim).filter(|value| !value.is_empty());
    // Where a key lives: its own item, or the row's.
    let row_key = row.as_ref().map(|row| row.key);
    let item_of = |key: PartKey| match key.secret {
        KeyAt::Item(item) => Some(item),
        KeyAt::Row => row_key,
    };
    // Each distinct key, its credential as read now, the key typed for it, and
    // whether any part that uses it is ticked. Parts that share a key are one
    // entry, so unticking one of them cannot delete what another still needs.
    let mut keyed: Vec<(PartKey, SecretKey, Credential, Option<&str>, bool)> = Vec::new();
    for key in spec.parts.iter().filter_map(|part| part.key) {
        let Some(item) = item_of(key) else { continue };
        if keyed.iter().any(|(_, seen, ..)| *seen == item) {
            continue;
        }
        let ticked = spec.parts.iter().any(|part| {
            wants(part.id)
                && part
                    .key
                    .and_then(item_of)
                    .is_some_and(|other| other == item)
        });
        let credential = read_credential(env.credentials(), item);
        let typed = secret.filter(|_| keyed.is_empty());
        keyed.push((key, item, credential, typed, ticked));
    }
    for (key, _, credential, typed, ticked) in &keyed {
        if *ticked && !key.optional && typed.is_none() && matches!(credential, Credential::Absent) {
            return Err(key.missing.to_owned());
        }
    }
    // An optional key is forgotten or replaced, not both, and a stored one that
    // would be sent to an address the operator has not confirmed is refused.
    for (key, _, credential, typed, ticked) in &keyed {
        if !*ticked || !key.optional {
            continue;
        }
        if intents.forget_key {
            if typed.is_some() {
                return Err(FORGET_AND_TYPED.to_owned());
            }
            if matches!(credential, Credential::Unreadable) {
                return Err(key.unreadable.to_owned());
            }
        } else if kind == "openclaw" && typed.is_none() && !matches!(credential, Credential::Absent)
        {
            let saved = env
                .store()
                .lock()
                .expect("store poisoned")
                .settings()
                .openclaw_gateway_url
                .trim()
                .to_owned();
            let sent = inputs
                .iter()
                .find(|(id, _)| id == OPENCLAW_GATEWAY_URL.id)
                .map(|(_, value)| value.trim());
            // An address not sent is refused later by `apply_inputs` as missing
            // (the URL is required), so it is no new destination to confirm. One
            // that differs from the saved address is, so the operator must have
            // said so.
            if let Some(new) = sent.filter(|new| *new != saved) {
                if intents.reuse_url.map(str::trim) != Some(new) {
                    return Err(OPENCLAW_REUSE_WARNING.to_owned());
                }
            }
        }
    }
    // A part that reads another source's key needs it stored, readable and
    // with its setting. Present is dropped at once: the value is never held.
    for part in spec.parts.iter().filter(|part| wants(part.id)) {
        let Some(requires) = part.requires else {
            continue;
        };
        let blank = {
            let store = env.store().lock().expect("store poisoned");
            (requires.setting)(store.settings()).trim().is_empty()
        };
        match read_credential(env.credentials(), requires.key) {
            Credential::Unreadable => return Err(requires.unreadable.to_owned()),
            Credential::Absent => return Err(requires.missing.to_owned()),
            Credential::Present(_) if blank => return Err(requires.missing.to_owned()),
            Credential::Present(_) => {}
        }
    }
    // Unticked means delete, and a store that won't answer can't say whether
    // there is anything to delete. "Removed" would be a guess.
    for (key, _, credential, _, ticked) in &keyed {
        if !*ticked && matches!(credential, Credential::Unreadable) {
            return Err(key.unreadable.to_owned());
        }
    }
    {
        // A scratch copy takes the values first, so a refused one changes nothing.
        let store = env.store().lock().expect("store poisoned");
        let mut scratch = store.settings().clone();
        let mut scratch_row = row
            .as_ref()
            .filter(|_| !removing)
            .map(|row| row.draft.clone());
        let others: Vec<VendorAccount> = store
            .accounts()
            .iter()
            .filter(|other| row_id != Some(other.id))
            .cloned()
            .collect();
        drop(store);
        apply_inputs(
            spec,
            &wants,
            inputs,
            &mut Draft {
                settings: &mut scratch,
                row: scratch_row.as_mut(),
                others: &others,
            },
        )?;
    }
    let tiles = tile_sources(spec, &wants);
    let chosen = |part: &str| {
        wants(part)
            && intents
                .add_tiles_for
                .is_none_or(|ids| ids.iter().any(|id| id == part))
    };
    let wants_tile = add_tile
        && !parts.is_empty()
        && (intents.add_tiles_for.is_none() || spec.parts.iter().any(|part| chosen(part.id)));
    let added = tile_sources(spec, &chosen);
    // What no ticked part feeds any more: nothing ticked is a removal.
    let kept: Vec<&str> = if parts.is_empty() {
        Vec::new()
    } else {
        tiles.clone()
    };
    let mut remove_tiles: Vec<String> = remove_tiles.to_vec();
    remove_tiles.sort();
    remove_tiles.dedup();
    let removed_saying = removal_check(env, spec, row_id, &kept, &remove_tiles)?;
    let adds: &[&str] = if wants_tile { &added } else { &[] };
    if wants_tile || !remove_tiles.is_empty() {
        layout_with_tiles(
            env,
            &env.store().lock().expect("store poisoned"),
            adds,
            &remove_tiles,
        )?;
    }

    let mut wrote_row_token = false;
    for (key, item, credential, typed, ticked) in &keyed {
        let stored = matches!(credential, Credential::Present(_));
        let written = match (ticked, typed) {
            (true, Some(value)) => env.credentials().set_secret(*item, value),
            (false, _) if stored => env.credentials().delete_secret(*item),
            // Forgotten at Finish: the value goes, the source and the rest stay.
            (true, None) if stored && key.optional && intents.forget_key => {
                env.credentials().delete_secret(*item)
            }
            _ => Ok(()),
        };
        if let Err(e) = written {
            // `SecretError` carries the account name and never the value.
            eprintln!("could not store a credential: {e}");
            return Err(
                "Failed to save \u{2014} the credential store rejected the write.".to_owned(),
            );
        }
        if let (true, Some(row)) = (*ticked && typed.is_some(), row.as_mut()) {
            // A token under an item nothing recognises is repaired by moving the
            // row onto its own item, but only once a token is written there.
            if row.adopts && *item == row.key {
                row.draft.secret_account = item.account();
            }
            wrote_row_token = true;
        }
        // The figure goes with the key, rather than when a pass reaches it.
        if let (true, false, Some(spend)) = (stored, ticked, key.spend) {
            env.unconfigure_spend(spend);
        }
    }

    // Only on a change: a toggle resets the provider, which would un-park a
    // refused keychain and re-read a sign-in because a walk was reopened.
    for part in spec.parts {
        if let Some(provider) = part.plan {
            if env.plan_enabled(provider) != wants(part.id) {
                let status = env.set_plan(provider, wants(part.id));
                if let Some(failed) = status.filter(|status| status.starts_with("Failed")) {
                    return Err(failed);
                }
            }
        }
    }

    // One lock and one save, with the tile derived inside it: no dashboard edit
    // can land between the read and the write.
    let saying = {
        let mut store = env.store().lock().expect("store poisoned");
        // Taken under the lock and put back under it, so nothing else is undone.
        let before = store.settings().clone();
        let accounts_before = store.accounts().to_vec();
        for part in spec.parts {
            if let Some(flag) = part.flag {
                *flag(store.settings_mut()) = wants(part.id);
            }
            if let Some(cleared) = part.cleared {
                *cleared(store.settings_mut()) = false;
            }
        }
        let others: Vec<VendorAccount> = accounts_before
            .iter()
            .filter(|other| row_id != Some(other.id))
            .cloned()
            .collect();
        let mut draft_row = row
            .as_ref()
            .filter(|_| !removing)
            .map(|row| row.draft.clone());
        let applied = apply_inputs(
            spec,
            &wants,
            inputs,
            &mut Draft {
                settings: store.settings_mut(),
                row: draft_row.as_mut(),
                others: &others,
            },
        );
        // What the row's change says it did, once it is made.
        let mut said: Option<String> = None;
        // Set in the closure, reported once the removal is saved: a failed save
        // rolls the account back, and a line printed first would have implied a
        // removal that did not happen.
        let mut left_unrecognised = false;
        let row_written = applied.and_then(|()| match (&row, draft_row) {
            (Some(row), _) if removing => {
                if row.adopts {
                    left_unrecognised = true;
                }
                let removed = store.remove_account(row.draft.id);
                said = removed.map(|removed| {
                    env.row_removed(&store, &removed)
                        .unwrap_or_else(|| format!("{} removed.", removed.label))
                });
                Ok(())
            }
            // The row went while Finish ran: saving it would bring it back.
            (Some(row), Some(_))
                if row.before.is_some() && store.account(row.draft.id).is_none() =>
            {
                Err(UNKNOWN_ACCOUNT.to_owned())
            }
            (Some(_), Some(draft)) => {
                said = Some(format!("{} saved.", draft.label));
                store.upsert_account(draft);
                Ok(())
            }
            _ => Ok(()),
        });
        let tile = if wants_tile || !remove_tiles.is_empty() {
            layout_with_tiles(env, &store, adds, &remove_tiles)
        } else {
            Ok(None)
        };
        let written = row_written.and(tile).and_then(|tile| match tile {
            Some((next, revision)) => env.persist_dashboard(&mut store, next, revision),
            None => store.save().map_err(|error| format!("Failed: {error}")),
        });
        if let Err(failed) = written {
            *store.settings_mut() = before;
            store.replace_accounts(accounts_before);
            // A token written for a row that was never saved would be named by
            // nothing, and the next try mints another. The same goes for one
            // written for a row removed while Finish ran: its remover has already
            // deleted the item this write put back.
            let orphaned = row.as_ref().filter(|row| {
                wrote_row_token && (row.before.is_none() || store.account(row.draft.id).is_none())
            });
            let orphaned_key = orphaned.map(|row| row.key);
            drop(store);
            if let Some(key) = orphaned_key {
                // `SecretError` carries the account name and never the value.
                if let Err(e) = env.credentials().delete_secret(key) {
                    eprintln!("could not delete a token no account names: {e}");
                }
            }
            return Err(failed);
        }
        if left_unrecognised {
            // A fixed sentence: it names no item and carries no token.
            eprintln!("left an unrecognised credential item in place: nothing here can name it");
        }
        said
    };

    env.wake(spec.wake);
    let word = if parts.is_empty() { "removed" } else { "saved" };
    Ok(format!(
        "{}{removed_saying}",
        saying.unwrap_or_else(|| format!("{} {word}.", spec.title))
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MemoryCredentialStore, SecretError};
    use std::cell::{Cell, RefCell};

    /// A credential store that can be told to refuse a read or a write.
    #[derive(Default)]
    struct Flaky {
        inner: MemoryCredentialStore,
        fail_read: Cell<bool>,
        fail_write: Cell<bool>,
        /// Every credential item a write was made to, in order.
        written: RefCell<Vec<SecretKey>>,
    }

    impl Flaky {
        fn refusal(key: SecretKey) -> SecretError {
            SecretError::CorruptBlob {
                account: key.account(),
            }
        }
    }

    impl CredentialStore for Flaky {
        fn secret(&self, key: SecretKey) -> Result<Option<String>, SecretError> {
            if self.fail_read.get() {
                return Err(Self::refusal(key));
            }
            self.inner.secret(key)
        }
        fn set_secret(&self, key: SecretKey, value: &str) -> Result<(), SecretError> {
            if self.fail_write.get() {
                return Err(Self::refusal(key));
            }
            self.written.borrow_mut().push(key);
            self.inner.set_secret(key, value)
        }
        fn delete_secret(&self, key: SecretKey) -> Result<(), SecretError> {
            if self.fail_write.get() {
                return Err(Self::refusal(key));
            }
            self.inner.delete_secret(key)
        }
        fn secret_bytes(&self, key: SecretKey) -> Result<Option<Vec<u8>>, SecretError> {
            self.inner.secret_bytes(key)
        }
        fn set_secret_bytes(&self, key: SecretKey, value: &[u8]) -> Result<(), SecretError> {
            self.inner.set_secret_bytes(key, value)
        }
    }

    /// A shell with nothing in it: plan toggles and wakes are recorded, and the
    /// dashboard rules accept any tile unless told otherwise.
    struct Fake {
        store: Mutex<Store>,
        credentials: Flaky,
        plans: RefCell<Vec<(PlanProvider, bool)>>,
        woken: RefCell<Vec<SourceWake>>,
        spend_dropped: RefCell<Vec<SpendFigure>>,
        refuse_tile: Cell<bool>,
        /// Offers a tile even where the layout has one, so a save has a
        /// dashboard write to fail.
        offer_tile: Cell<bool>,
        /// Refuses the dashboard write the save ends in.
        fail_persist: Cell<bool>,
        /// Lets the dashboard write through to the store and fails the disk
        /// under it, so the store's own restore is what puts the tiles back.
        fail_disk: Cell<bool>,
        /// Every tile source the save asked the dashboard rules about.
        tiles_asked: RefCell<Vec<String>>,
        _dir: tempfile::TempDir,
    }

    impl Fake {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open_in(dir.path(), false).unwrap();
            Self {
                store: Mutex::new(store),
                credentials: Flaky::default(),
                plans: RefCell::default(),
                woken: RefCell::default(),
                spend_dropped: RefCell::default(),
                refuse_tile: Cell::new(false),
                offer_tile: Cell::new(false),
                fail_persist: Cell::new(false),
                fail_disk: Cell::new(false),
                tiles_asked: RefCell::default(),
                _dir: dir,
            }
        }
    }

    impl SourceSaveEnv for Fake {
        fn store(&self) -> &Mutex<Store> {
            &self.store
        }
        fn credentials(&self) -> &dyn CredentialStore {
            &self.credentials
        }
        fn tile_added(
            &self,
            current: &DashboardLayout,
            source: &str,
        ) -> Result<Option<DashboardLayout>, String> {
            if self.refuse_tile.get() {
                return Err("full".to_owned());
            }
            let mut asked = self.tiles_asked.borrow_mut();
            if !asked.iter().any(|seen| seen == source) {
                asked.push(source.to_owned());
            }
            drop(asked);
            if !self.offer_tile.get() && current.tiles.iter().any(|tile| tile.source == source) {
                return Ok(None);
            }
            let mut next = current.clone();
            next.tiles.push(crate::DashboardTile::new(
                format!("added-{source}-1"),
                source,
                source,
                "all",
            ));
            Ok(Some(next))
        }
        fn tiles_removed(
            &self,
            current: &DashboardLayout,
            ids: &[String],
        ) -> Result<Option<DashboardLayout>, String> {
            let mut next = current.clone();
            next.tiles.retain(|tile| !ids.contains(&tile.id));
            Ok((next.tiles.len() != current.tiles.len()).then_some(next))
        }
        fn persist_dashboard(
            &self,
            store: &mut Store,
            mut layout: DashboardLayout,
            _expected_revision: u64,
        ) -> Result<(), String> {
            if self.fail_disk.get() {
                // A directory where the file goes makes the write fail.
                let file = store.path().to_owned();
                std::fs::remove_file(&file).ok();
                std::fs::create_dir_all(&file).unwrap();
                layout.revision += 1;
                return store
                    .save_dashboard(layout)
                    .map_err(|error| format!("Could not save the dashboard: {error}"));
            }
            if self.fail_persist.get() {
                return Err("persist refused".to_owned());
            }
            layout.revision += 1;
            store
                .save_dashboard(layout)
                .map_err(|error| format!("Could not save the dashboard: {error}"))
        }
        fn plan_enabled(&self, provider: PlanProvider) -> bool {
            self.plans
                .borrow()
                .iter()
                .rev()
                .find(|(p, _)| *p == provider)
                .is_some_and(|(_, on)| *on)
        }
        fn set_plan(&self, provider: PlanProvider, enabled: bool) -> Option<String> {
            self.plans.borrow_mut().push((provider, enabled));
            None
        }
        fn unconfigure_spend(&self, spend: SpendFigure) {
            self.spend_dropped.borrow_mut().push(spend);
        }
        fn wake(&self, wake: SourceWake) {
            self.woken.borrow_mut().push(wake);
        }
    }

    fn parts(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn every_kind_is_listed_once_and_found_by_name() {
        let kinds: Vec<_> = SOURCES.iter().map(|spec| spec.kind).collect();
        assert_eq!(
            kinds,
            [
                "anthropic",
                "openai",
                "copilot",
                "antigravity",
                "local",
                "services",
                "neon",
                "vercel",
                "sentry",
                "azure",
                "actionsBilling",
                "openclaw",
                "account"
            ]
        );
        for kind in kinds {
            assert_eq!(spec(kind).map(|spec| spec.kind), Some(kind));
        }
        assert!(spec("not-a-source").is_none());
    }

    #[test]
    fn an_unknown_source_is_skipped_before_anything_else() {
        let env = Fake::new();
        let refusal = save_source(&env, "not-a-source", &parts(&["api"]), Some("k"), true);
        assert_eq!(refusal.unwrap_err(), "Skipped \u{2014} unknown source.");
        assert!(env.woken.borrow().is_empty());
    }

    #[test]
    fn a_walk_saves_the_flag_and_the_tile_and_wakes_its_loop() {
        let env = Fake::new();
        let status = save_source(&env, "anthropic", &parts(&["local"]), None, true).unwrap();
        assert_eq!(status, "Anthropic saved.");
        let store = env.store.lock().unwrap();
        assert!(store.settings().claude_local_logs_enabled);
        assert!(store
            .dashboard()
            .unwrap()
            .tiles
            .iter()
            .any(|tile| tile.source == "aiUsage"));
        drop(store);
        assert_eq!(*env.woken.borrow(), [SourceWake::UsageEverything]);
    }

    #[test]
    fn a_refused_tile_changes_nothing() {
        let env = Fake::new();
        env.refuse_tile.set(true);
        let refusal = save_source(&env, "anthropic", &parts(&["subscription"]), None, true);
        assert_eq!(refusal.unwrap_err(), "full");
        assert!(env.plans.borrow().is_empty());
        assert!(env.woken.borrow().is_empty());
    }

    #[test]
    fn the_api_part_with_no_key_is_refused_before_a_write() {
        let env = Fake::new();
        let refusal = save_source(&env, "openai", &parts(&["api"]), Some("  "), false);
        assert_eq!(
            refusal.unwrap_err(),
            "Enter an Admin API key, or untick API key."
        );
        assert!(env
            .credentials
            .secret(SecretKey::OpenAiAdminKey)
            .unwrap()
            .is_none());
    }

    #[test]
    fn a_key_is_stored_and_removing_the_source_drops_it_and_its_figure() {
        let env = Fake::new();
        save_source(&env, "openai", &parts(&["api"]), Some(" sk-x "), false).unwrap();
        assert_eq!(
            env.credentials
                .secret(SecretKey::OpenAiAdminKey)
                .unwrap()
                .as_deref(),
            Some("sk-x")
        );
        let status = save_source(&env, "openai", &parts(&[]), None, false).unwrap();
        assert_eq!(status, "OpenAI removed.");
        assert!(env
            .credentials
            .secret(SecretKey::OpenAiAdminKey)
            .unwrap()
            .is_none());
        assert_eq!(*env.spend_dropped.borrow(), [SpendFigure::OpenAi]);
    }

    #[test]
    fn the_plan_toggles_only_on_a_change() {
        let env = Fake::new();
        save_source(&env, "anthropic", &parts(&["subscription"]), None, false).unwrap();
        save_source(&env, "anthropic", &parts(&["subscription"]), None, false).unwrap();
        assert_eq!(*env.plans.borrow(), [(PlanProvider::Claude, true)]);
    }

    #[test]
    fn a_failed_save_puts_the_flag_back() {
        let env = Fake::new();
        // A directory where the file goes makes the write fail.
        let file = env.store.lock().unwrap().path().to_owned();
        std::fs::remove_file(&file).ok();
        std::fs::create_dir_all(&file).unwrap();
        let refusal = save_source(&env, "services", &parts(&["services"]), None, false);
        assert!(refusal.unwrap_err().starts_with("Failed"));
        assert!(!env.store.lock().unwrap().settings().service_health_enabled);
        assert!(env.woken.borrow().is_empty());
    }

    #[test]
    fn an_unreadable_credential_store_refuses_a_removal_and_changes_nothing() {
        let env = Fake::new();
        env.credentials.fail_read.set(true);
        let refusal = save_source(&env, "openai", &parts(&[]), None, true);
        assert_eq!(
            refusal.unwrap_err(),
            "Couldn't read the credential store, so a stored API key can't be removed. \
             Nothing changed."
        );
        env.credentials.fail_read.set(false);
        assert!(env
            .credentials
            .secret(SecretKey::OpenAiAdminKey)
            .unwrap()
            .is_none());
        assert!(env.store.lock().unwrap().dashboard().is_none());
        assert!(env.plans.borrow().is_empty());
        assert!(env.spend_dropped.borrow().is_empty());
        assert!(env.woken.borrow().is_empty());
    }

    #[test]
    fn a_credential_write_the_store_refuses_answers_failed_and_changes_nothing_else() {
        let env = Fake::new();
        env.credentials.fail_write.set(true);
        let refusal = save_source(&env, "openai", &parts(&["api"]), Some("sk-x"), true);
        assert_eq!(
            refusal.unwrap_err(),
            "Failed to save \u{2014} the credential store rejected the write."
        );
        env.credentials.fail_write.set(false);
        assert!(env
            .credentials
            .secret(SecretKey::OpenAiAdminKey)
            .unwrap()
            .is_none());
        assert!(env.store.lock().unwrap().dashboard().is_none());
        assert!(
            !env.store
                .lock()
                .unwrap()
                .settings()
                .claude_local_logs_enabled
        );
        assert!(env.plans.borrow().is_empty());
        assert!(env.woken.borrow().is_empty());
    }

    #[test]
    fn a_credential_delete_the_store_refuses_keeps_the_key_and_its_figure() {
        let env = Fake::new();
        env.credentials
            .set_secret(SecretKey::OpenAiAdminKey, "sk-x")
            .unwrap();
        env.credentials.fail_write.set(true);
        let refusal = save_source(&env, "openai", &parts(&[]), None, false);
        assert_eq!(
            refusal.unwrap_err(),
            "Failed to save \u{2014} the credential store rejected the write."
        );
        env.credentials.fail_write.set(false);
        assert!(env
            .credentials
            .secret(SecretKey::OpenAiAdminKey)
            .unwrap()
            .is_some());
        assert!(env.spend_dropped.borrow().is_empty());
        assert!(env.woken.borrow().is_empty());
    }

    fn typed(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(id, value)| ((*id).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn a_walk_with_typed_inputs_writes_the_key_and_the_values_only_at_finish() {
        let env = Fake::new();
        let status = save_source_with(
            &env,
            "neon",
            None,
            &parts(&["neon"]),
            Some(" napi_x "),
            &typed(&[
                ("orgId", " org-1 "),
                ("usdPerCuHour", "0.106"),
                ("usdPerGibMonth", ""),
            ]),
            true,
        )
        .unwrap();
        assert_eq!(status, "Neon saved.");
        assert_eq!(
            env.credentials
                .secret(SecretKey::NeonApiKey)
                .unwrap()
                .as_deref(),
            Some("napi_x")
        );
        let store = env.store.lock().unwrap();
        assert_eq!(store.settings().neon_org_id, "org-1");
        assert!((store.settings().neon_usd_per_cu_hour - 0.106).abs() < f64::EPSILON);
        assert!(store.settings().neon_usd_per_gib_month.abs() < f64::EPSILON);
        assert!(store
            .dashboard()
            .unwrap()
            .tiles
            .iter()
            .any(|tile| tile.source == "usage"));
        drop(store);
        assert_eq!(*env.woken.borrow(), [SourceWake::UsageProviders]);
    }

    #[test]
    fn a_ticked_part_with_no_key_is_refused_in_its_own_words_and_writes_no_value() {
        for (kind, part, input, sentence) in [
            ("neon", "neon", "orgId", "Enter an organization API key."),
            ("vercel", "vercel", "teamId", "Enter an API token."),
        ] {
            let env = Fake::new();
            let refusal = save_source_with(
                &env,
                kind,
                None,
                &parts(&[part]),
                Some("  "),
                &typed(&[(input, "typed")]),
                true,
            );
            assert_eq!(refusal.unwrap_err(), sentence, "{kind}");
            let store = env.store.lock().unwrap();
            assert!(store.settings().neon_org_id.is_empty(), "{kind}");
            assert!(store.settings().vercel_team_id.is_empty(), "{kind}");
            assert!(store.dashboard().is_none(), "{kind}");
            assert!(env.woken.borrow().is_empty(), "{kind}");
        }
    }

    #[test]
    fn a_refused_value_or_unknown_field_changes_nothing_not_even_the_key() {
        for (input, value, sentence) in [
            ("usdPerCuHour", "-1", "Enter a rate of zero or more."),
            ("usdPerGibMonth", "lots", "Enter a rate of zero or more."),
            ("usdPerCuHour", "inf", "Enter a rate of zero or more."),
            ("teamId", "team", "Skipped \u{2014} unknown field."),
        ] {
            let env = Fake::new();
            let refusal = save_source_with(
                &env,
                "neon",
                None,
                &parts(&["neon"]),
                Some("napi_x"),
                &typed(&[("orgId", "org-1"), (input, value)]),
                true,
            );
            assert_eq!(refusal.unwrap_err(), sentence, "{input}={value}");
            assert!(env
                .credentials
                .secret(SecretKey::NeonApiKey)
                .unwrap()
                .is_none());
            let store = env.store.lock().unwrap();
            assert!(store.settings().neon_org_id.is_empty());
            assert!(store.dashboard().is_none());
            assert!(env.woken.borrow().is_empty());
        }
    }

    #[test]
    fn a_value_not_sent_is_kept_and_removing_the_source_forgets_every_value_and_the_key() {
        let env = Fake::new();
        save_source_with(
            &env,
            "vercel",
            None,
            &parts(&["vercel"]),
            Some("tok"),
            &typed(&[("teamId", "team_1")]),
            false,
        )
        .unwrap();
        // Reopened and left alone: the key stays and so does the team.
        save_source_with(&env, "vercel", None, &parts(&["vercel"]), None, &[], false).unwrap();
        assert_eq!(
            env.store.lock().unwrap().settings().vercel_team_id,
            "team_1"
        );
        assert!(env
            .credentials
            .secret(SecretKey::VercelApiToken)
            .unwrap()
            .is_some());

        let status = save_source_with(&env, "vercel", None, &parts(&[]), None, &[], true).unwrap();
        assert_eq!(status, "Vercel removed.");
        assert!(env
            .store
            .lock()
            .unwrap()
            .settings()
            .vercel_team_id
            .is_empty());
        assert!(env
            .credentials
            .secret(SecretKey::VercelApiToken)
            .unwrap()
            .is_none());
        // Vercel's token has no spend figure to drop.
        assert!(env.spend_dropped.borrow().is_empty());
    }

    #[test]
    fn a_failed_save_puts_the_typed_values_back() {
        let env = Fake::new();
        env.store.lock().unwrap().settings_mut().neon_org_id = "org-before".to_owned();
        // A directory where the file goes makes the write fail.
        let file = env.store.lock().unwrap().path().to_owned();
        std::fs::remove_file(&file).ok();
        std::fs::create_dir_all(&file).unwrap();
        let refusal = save_source_with(
            &env,
            "neon",
            None,
            &parts(&["neon"]),
            Some("napi_x"),
            &typed(&[("orgId", "org-after"), ("usdPerCuHour", "1")]),
            false,
        );
        assert!(refusal.unwrap_err().starts_with("Failed"));
        let store = env.store.lock().unwrap();
        assert_eq!(store.settings().neon_org_id, "org-before");
        assert!(store.settings().neon_usd_per_cu_hour.abs() < f64::EPSILON);
        assert!(env.woken.borrow().is_empty());
    }

    #[test]
    fn an_unreadable_credential_store_refuses_removing_neon_or_vercel_in_its_own_words() {
        for (kind, sentence) in [
            (
                "neon",
                "Couldn't read the credential store, so a stored organization API key can't \
                 be removed. Nothing changed.",
            ),
            (
                "vercel",
                "Couldn't read the credential store, so a stored API token can't be removed. \
                 Nothing changed.",
            ),
        ] {
            let env = Fake::new();
            env.credentials.fail_read.set(true);
            let refusal = save_source_with(&env, kind, None, &parts(&[]), None, &[], true);
            assert_eq!(refusal.unwrap_err(), sentence, "{kind}");
            assert!(env.store.lock().unwrap().dashboard().is_none());
            assert!(env.woken.borrow().is_empty());
        }
    }

    #[test]
    fn removing_neon_forgets_its_rates_and_org_and_an_unreadable_store_keeps_a_ticked_part() {
        let env = Fake::new();
        save_source_with(
            &env,
            "neon",
            None,
            &parts(&["neon"]),
            Some("napi_x"),
            &typed(&[
                ("orgId", "org-1"),
                ("usdPerCuHour", "0.106"),
                ("usdPerGibMonth", "0.35"),
            ]),
            false,
        )
        .unwrap();
        // A store that won't answer is not "no key": a ticked part needs none typed.
        env.credentials.fail_read.set(true);
        save_source_with(&env, "neon", None, &parts(&["neon"]), None, &[], false).unwrap();
        env.credentials.fail_read.set(false);

        save_source_with(&env, "neon", None, &parts(&[]), None, &[], false).unwrap();
        let store = env.store.lock().unwrap();
        assert!(store.settings().neon_org_id.is_empty());
        assert!(store.settings().neon_usd_per_cu_hour.abs() < f64::EPSILON);
        assert!(store.settings().neon_usd_per_gib_month.abs() < f64::EPSILON);
    }

    fn sentry_token(env: &Fake) -> Option<String> {
        env.credentials.secret(SecretKey::SentryUsageToken).unwrap()
    }

    fn sentry_flags(env: &Fake) -> (bool, bool) {
        let store = env.store.lock().unwrap();
        (
            store.settings().sentry_usage_enabled,
            store.settings().sentry_crons_enabled,
        )
    }

    /// Both parts ticked: one token, one slug and the quota, written once.
    fn sentry_with_both(env: &Fake) {
        let status = save_source_with(
            env,
            "sentry",
            None,
            &parts(&["usage", "crons"]),
            Some(" sntrys_x "),
            &typed(&[("orgSlug", " acme "), ("quota", "50000")]),
            true,
        )
        .unwrap();
        assert_eq!(status, "Sentry saved.");
    }

    #[test]
    fn sentry_takes_one_token_and_one_slug_for_both_parts_and_wakes_both_loops() {
        let env = Fake::new();
        sentry_with_both(&env);
        assert_eq!(sentry_token(&env).as_deref(), Some("sntrys_x"));
        assert_eq!(sentry_flags(&env), (true, true));
        let store = env.store.lock().unwrap();
        assert_eq!(store.settings().sentry_org_slug, "acme");
        assert_eq!(store.settings().sentry_monthly_event_quota, 50_000);
        drop(store);
        assert_eq!(*env.woken.borrow(), [SourceWake::UsageProvidersAndCrons]);
    }

    /// Sentry's save with a choice of which parts get a tile; the sources of
    /// the tiles it added.
    fn sentry_tiles_added(ticked: &[&str], add_tiles_for: Option<&[String]>) -> Vec<String> {
        let env = Fake::new();
        sentry_token_only(&env);
        let before = layout_sources(&env);
        save_source_intending(
            &env,
            "sentry",
            None,
            &parts(ticked),
            None,
            &typed(&[("orgSlug", "acme"), ("quota", "")]),
            true,
            &[],
            SaveIntents {
                add_tiles_for,
                ..SaveIntents::default()
            },
        )
        .unwrap();
        layout_sources(&env)
            .into_iter()
            .filter(|source| !before.contains(source))
            .collect()
    }

    /// A stored token and a dashboard with no tile of Sentry's.
    fn sentry_token_only(env: &Fake) {
        env.credentials
            .set_secret(SecretKey::SentryUsageToken, "sntrys_x")
            .unwrap();
        let mut store = env.store.lock().unwrap();
        let mut layout = DashboardLayout::shipped();
        layout
            .tiles
            .retain(|tile| tile.source != "usage" && tile.source != "sentryCrons");
        store.save_dashboard(layout).unwrap();
    }

    fn layout_sources(env: &Fake) -> Vec<String> {
        let store = env.store.lock().unwrap();
        let tiles = &store.dashboard().unwrap().tiles;
        tiles.iter().map(|tile| tile.source.clone()).collect()
    }

    /// Changing one part must not bring back the tile of another, which the
    /// operator may have removed on purpose.
    #[test]
    fn a_part_turned_on_adds_only_its_own_tile() {
        let both = ["usage", "crons"];
        assert_eq!(sentry_tiles_added(&both, None), ["usage", "sentryCrons"]);
        assert_eq!(
            sentry_tiles_added(&both, Some(&parts(&["crons"]))),
            ["sentryCrons"]
        );
        assert!(sentry_tiles_added(&["usage"], Some(&parts(&["crons"]))).is_empty());
    }

    #[test]
    fn an_empty_tile_choice_adds_nothing() {
        assert!(sentry_tiles_added(&["usage", "crons"], Some(&[])).is_empty());
    }

    /// The account's page saves its name and token and leaves the organizations
    /// out: they are changed one at a time, and an older copy must not come back.
    #[test]
    fn an_account_saved_without_orgs_keeps_them() {
        for orgs in [Some(vec!["acme".to_owned()]), Some(Vec::new()), None] {
            let env = Fake::new();
            add_account(&env, "work", "ghp_x", "").unwrap();
            let mut account = only_account(&env);
            account.orgs.clone_from(&orgs);
            let id = account.id.to_string();
            env.store.lock().unwrap().upsert_account(account);
            save_source_with(
                &env,
                "account",
                Some(&id),
                &parts(&["token", "orgs"]),
                None,
                &typed(&[("name", "renamed")]),
                false,
            )
            .unwrap();
            assert_eq!(only_account(&env).label, "renamed");
            assert_eq!(only_account(&env).orgs, orgs);
        }
    }

    #[test]
    fn unticking_usage_keeps_the_token_and_slug_for_crons_and_forgets_the_quota() {
        let env = Fake::new();
        sentry_with_both(&env);
        save_source_with(
            &env,
            "sentry",
            None,
            &parts(&["crons"]),
            None,
            &typed(&[("orgSlug", "acme")]),
            false,
        )
        .unwrap();
        assert_eq!(
            sentry_token(&env).as_deref(),
            Some("sntrys_x"),
            "crons still needs it"
        );
        assert_eq!(sentry_flags(&env), (false, true));
        let store = env.store.lock().unwrap();
        assert_eq!(store.settings().sentry_org_slug, "acme");
        assert_eq!(store.settings().sentry_monthly_event_quota, 0);
        drop(store);

        // Then the last part: nothing uses the token now.
        save_source_with(&env, "sentry", None, &parts(&[]), None, &[], false).unwrap();
        assert_eq!(sentry_token(&env), None);
        assert_eq!(sentry_flags(&env), (false, false));
        assert!(env
            .store
            .lock()
            .unwrap()
            .settings()
            .sentry_org_slug
            .is_empty());
    }

    #[test]
    fn unticking_crons_keeps_the_token_slug_and_quota_for_usage_and_then_the_last_part_deletes_it()
    {
        let env = Fake::new();
        sentry_with_both(&env);
        save_source_with(
            &env,
            "sentry",
            None,
            &parts(&["usage"]),
            None,
            &typed(&[("orgSlug", "acme"), ("quota", "50000")]),
            false,
        )
        .unwrap();
        assert_eq!(
            sentry_token(&env).as_deref(),
            Some("sntrys_x"),
            "usage still needs it"
        );
        assert_eq!(sentry_flags(&env), (true, false));
        let store = env.store.lock().unwrap();
        assert_eq!(store.settings().sentry_org_slug, "acme");
        assert_eq!(store.settings().sentry_monthly_event_quota, 50_000);
        drop(store);

        save_source_with(&env, "sentry", None, &parts(&[]), None, &[], false).unwrap();
        assert_eq!(sentry_token(&env), None);
        assert_eq!(sentry_flags(&env), (false, false));
        let store = env.store.lock().unwrap();
        assert!(store.settings().sentry_org_slug.is_empty());
        assert_eq!(store.settings().sentry_monthly_event_quota, 0);
    }

    #[test]
    fn removing_sentry_in_one_save_deletes_the_shared_token() {
        let env = Fake::new();
        sentry_with_both(&env);
        let status = save_source_with(&env, "sentry", None, &parts(&[]), None, &[], false).unwrap();
        assert_eq!(status, "Sentry removed.");
        assert_eq!(sentry_token(&env), None);
        assert_eq!(sentry_flags(&env), (false, false));
    }

    #[test]
    fn either_sentry_part_alone_needs_the_token_and_names_it_in_its_own_words() {
        for ticked in [&["usage"][..], &["crons"][..], &["usage", "crons"][..]] {
            let env = Fake::new();
            let refusal = save_source_with(&env, "sentry", None, &parts(ticked), None, &[], true);
            assert_eq!(
                refusal.unwrap_err(),
                "Enter a Sentry API token.",
                "{ticked:?}"
            );
            assert_eq!(sentry_flags(&env), (false, false));
            assert!(env.store.lock().unwrap().dashboard().is_none());
            assert!(env.woken.borrow().is_empty());
        }
        // One typed token covers whichever part was picked.
        let env = Fake::new();
        save_source_with(
            &env,
            "sentry",
            None,
            &parts(&["crons"]),
            Some("t"),
            &typed(&[("orgSlug", "acme")]),
            false,
        )
        .unwrap();
        assert_eq!(sentry_flags(&env), (false, true));
        assert_eq!(sentry_token(&env).as_deref(), Some("t"));
    }

    #[test]
    fn a_sentry_part_ticked_with_no_slug_is_refused_and_removal_is_not() {
        for ticked in [&["usage"][..], &["crons"][..], &["usage", "crons"][..]] {
            for slug in ["", "   "] {
                let env = Fake::new();
                let refusal = save_source_with(
                    &env,
                    "sentry",
                    None,
                    &parts(ticked),
                    Some("t"),
                    &typed(&[("orgSlug", slug)]),
                    true,
                );
                assert_eq!(
                    refusal.unwrap_err(),
                    "Enter your Sentry organization slug.",
                    "{ticked:?}"
                );
                assert_eq!(sentry_token(&env), None, "a refused save writes nothing");
                assert_eq!(sentry_flags(&env), (false, false));
                assert!(env.woken.borrow().is_empty());
            }
        }
        // Unticking everything is a removal, which a required input never blocks.
        let env = Fake::new();
        sentry_with_both(&env);
        let status = save_source_with(
            &env,
            "sentry",
            None,
            &parts(&[]),
            None,
            &typed(&[("orgSlug", "")]),
            false,
        )
        .unwrap();
        assert_eq!(status, "Sentry removed.");
        assert_eq!(sentry_token(&env), None);
    }

    #[test]
    fn each_picked_sentry_part_asks_for_its_own_tile_and_only_that() {
        for (picked, expected) in [
            (&["usage", "crons"][..], vec!["sentryCrons", "usage"]),
            (&["usage"][..], vec!["usage"]),
            (&["crons"][..], vec!["sentryCrons"]),
        ] {
            let env = Fake::new();
            save_source_with(
                &env,
                "sentry",
                None,
                &parts(picked),
                Some("t"),
                &typed(&[("orgSlug", "acme")]),
                true,
            )
            .unwrap();
            let mut asked = env.tiles_asked.borrow().clone();
            asked.sort();
            assert_eq!(asked, expected, "{picked:?}");
        }

        let env = Fake::new();
        save_source_with(
            &env,
            "sentry",
            None,
            &parts(&["crons"]),
            Some("t"),
            &typed(&[("orgSlug", "acme")]),
            false,
        )
        .unwrap();
        assert!(env.tiles_asked.borrow().is_empty(), "no tile was asked for");
    }

    #[test]
    fn a_stored_sentry_token_covers_either_part_without_typing_it_again() {
        let env = Fake::new();
        sentry_with_both(&env);
        let slug = typed(&[("orgSlug", "acme")]);
        save_source_with(&env, "sentry", None, &parts(&["crons"]), None, &slug, false).unwrap();
        save_source_with(&env, "sentry", None, &parts(&["usage"]), None, &slug, false).unwrap();
        assert_eq!(sentry_token(&env).as_deref(), Some("sntrys_x"));
        assert_eq!(sentry_flags(&env), (true, false));
    }

    #[test]
    fn an_unreadable_store_refuses_removing_sentry_but_keeps_a_ticked_part() {
        let env = Fake::new();
        sentry_with_both(&env);
        env.credentials.fail_read.set(true);
        // A part still ticked means the token is not being removed, so a store
        // that won't answer is not in the way.
        let slug = typed(&[("orgSlug", "acme")]);
        save_source_with(&env, "sentry", None, &parts(&["usage"]), None, &slug, false).unwrap();
        let refusal = save_source_with(&env, "sentry", None, &parts(&[]), None, &[], false);
        assert_eq!(
            refusal.unwrap_err(),
            "Couldn't read the credential store, so a stored Sentry token can't be removed. \
             Nothing changed."
        );
        assert_eq!(
            sentry_flags(&env),
            (true, false),
            "the refusal changed nothing"
        );
    }

    #[test]
    fn a_whole_number_of_events_or_nothing_is_the_quota() {
        let env = Fake::new();
        let refusal = save_source_with(
            &env,
            "sentry",
            None,
            &parts(&["usage"]),
            Some("t"),
            &typed(&[("orgSlug", "acme"), ("quota", "1.5")]),
            false,
        );
        assert_eq!(
            refusal.unwrap_err(),
            "Enter a whole number of events, or leave the quota empty."
        );
        assert_eq!(sentry_token(&env), None, "a refused value writes nothing");
        assert_eq!(sentry_flags(&env), (false, false));
    }

    #[test]
    fn parts_sharing_a_key_declare_it_the_same_way() {
        for spec in &SOURCES {
            for part in spec.parts {
                for other in spec.parts {
                    let (Some(a), Some(b)) = (part.key, other.key) else {
                        continue;
                    };
                    if a.secret == b.secret {
                        assert_eq!(a.missing, b.missing, "{}", spec.kind);
                        assert_eq!(a.unreadable, b.unreadable, "{}", spec.kind);
                        assert_eq!(a.spend.is_some(), b.spend.is_some(), "{}", spec.kind);
                    }
                }
            }
        }
    }

    #[test]
    fn every_part_id_is_unique_within_its_source() {
        for spec in &SOURCES {
            let mut ids: Vec<_> = spec.parts.iter().map(|part| part.id).collect();
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(ids.len(), spec.parts.len(), "{}", spec.kind);
        }
    }

    fn azure_settings(env: &Fake) -> (String, String, f64) {
        let store = env.store.lock().unwrap();
        let settings = store.settings();
        (
            settings.azure_storage_account.clone(),
            settings.azure_cost_container.clone(),
            settings.azure_monthly_budget_usd,
        )
    }

    fn azure_export(env: &Fake) {
        save_source_with(
            env,
            "azure",
            None,
            &parts(&["export", "budget"]),
            None,
            &typed(&[
                ("account", "acmestorage"),
                ("container", "cost-exports"),
                ("budgetUsd", "250"),
            ]),
            false,
        )
        .unwrap();
        env.woken.borrow_mut().clear();
    }

    #[test]
    fn azure_saves_its_export_and_budget_with_no_key_and_wakes_its_loop() {
        let env = Fake::new();
        let status = save_source_with(
            &env,
            "azure",
            None,
            &parts(&["export", "budget"]),
            Some("never-a-key"),
            &typed(&[
                ("account", " acmestorage "),
                ("container", "cost-exports"),
                ("budgetUsd", "250.5"),
            ]),
            true,
        )
        .unwrap();
        assert_eq!(status, "Azure Cost saved.");
        assert_eq!(
            azure_settings(&env),
            ("acmestorage".to_owned(), "cost-exports".to_owned(), 250.5)
        );
        assert_eq!(*env.tiles_asked.borrow(), ["azureCost"]);
        assert_eq!(*env.woken.borrow(), [SourceWake::Azure]);
        for key in [SecretKey::NeonApiKey, SecretKey::VercelApiToken] {
            assert!(env.credentials.secret(key).unwrap().is_none());
        }
    }

    #[test]
    fn a_ticked_export_with_no_location_is_refused_in_its_own_words_before_a_write() {
        for (account, container, sentence) in [
            (
                "",
                "cost-exports",
                "Enter the storage account that holds the cost export.",
            ),
            (
                "  ",
                "cost-exports",
                "Enter the storage account that holds the cost export.",
            ),
            (
                "acmestorage",
                "",
                "Enter the container the cost export is written to.",
            ),
        ] {
            let env = Fake::new();
            let refusal = save_source_with(
                &env,
                "azure",
                None,
                &parts(&["export"]),
                None,
                &typed(&[("account", account), ("container", container)]),
                true,
            );
            assert_eq!(refusal.unwrap_err(), sentence);
            assert_eq!(azure_settings(&env), (String::new(), String::new(), 0.0));
            assert!(env.woken.borrow().is_empty());
            assert!(env.store.lock().unwrap().dashboard().is_none());
        }
    }

    #[test]
    fn a_ticked_input_that_was_not_sent_at_all_is_refused_when_it_is_required() {
        let env = Fake::new();
        let refusal = save_source_with(&env, "azure", None, &parts(&["budget"]), None, &[], false);
        assert_eq!(refusal.unwrap_err(), "Enter a monthly budget above zero.");
        // A source whose inputs are optional still leaves an unsent one alone.
        let status = save_source_with(
            &env,
            "vercel",
            None,
            &parts(&["vercel"]),
            Some("t"),
            &[],
            false,
        );
        assert_eq!(status.unwrap(), "Vercel saved.");
    }

    #[test]
    fn a_ticked_budget_needs_an_amount_above_zero() {
        for amount in ["", "0", "-5", "nan", "inf", "ten"] {
            let env = Fake::new();
            let refusal = save_source_with(
                &env,
                "azure",
                None,
                &parts(&["budget"]),
                None,
                &typed(&[("budgetUsd", amount)]),
                false,
            );
            assert_eq!(
                refusal.unwrap_err(),
                "Enter a monthly budget above zero.",
                "{amount:?}"
            );
            assert_eq!(azure_settings(&env).2, 0.0, "{amount:?}");
        }
    }

    #[test]
    fn a_refused_azure_save_leaves_what_was_saved_exactly_as_it_was() {
        let env = Fake::new();
        azure_export(&env);
        let refusal = save_source_with(
            &env,
            "azure",
            None,
            &parts(&["export", "budget"]),
            None,
            &typed(&[("account", ""), ("container", "other"), ("budgetUsd", "9")]),
            false,
        );
        assert!(refusal.is_err());
        assert_eq!(
            azure_settings(&env),
            ("acmestorage".to_owned(), "cost-exports".to_owned(), 250.0)
        );
        assert!(env.woken.borrow().is_empty());
    }

    #[test]
    fn unticking_one_azure_part_forgets_only_its_values_and_needs_none_typed() {
        let env = Fake::new();
        azure_export(&env);
        // The budget part is unticked and its field arrives empty: that is how a
        // budget is removed, and a required input does not refuse a removal.
        save_source_with(
            &env,
            "azure",
            None,
            &parts(&["export"]),
            None,
            &typed(&[
                ("account", "acmestorage"),
                ("container", "cost-exports"),
                ("budgetUsd", ""),
            ]),
            false,
        )
        .unwrap();
        assert_eq!(
            azure_settings(&env),
            ("acmestorage".to_owned(), "cost-exports".to_owned(), 0.0)
        );
        save_source_with(
            &env,
            "azure",
            None,
            &parts(&["budget"]),
            None,
            &typed(&[("budgetUsd", "40")]),
            false,
        )
        .unwrap();
        assert_eq!(azure_settings(&env), (String::new(), String::new(), 40.0));
    }

    #[test]
    fn removing_azure_forgets_the_export_and_the_budget() {
        let env = Fake::new();
        azure_export(&env);
        let status = save_source(&env, "azure", &parts(&[]), None, true).unwrap();
        assert_eq!(status, "Azure Cost removed.");
        assert_eq!(azure_settings(&env), (String::new(), String::new(), 0.0));
        assert_eq!(*env.woken.borrow(), [SourceWake::Azure]);
    }

    #[test]
    fn actions_billing_saves_its_token_and_org_and_wakes_its_loop() {
        let env = Fake::new();
        let status = save_source_with(
            &env,
            "actionsBilling",
            None,
            &parts(&["billing"]),
            Some(" billing_secret "),
            &typed(&[("org", " acme ")]),
            true,
        )
        .unwrap();
        assert_eq!(status, "Actions billing saved.");
        assert_eq!(
            env.credentials
                .secret(SecretKey::ActionsBillingToken)
                .unwrap()
                .as_deref(),
            Some("billing_secret")
        );
        assert_eq!(
            env.credentials
                .secret(SecretKey::GitHubAccessToken)
                .unwrap(),
            None,
            "the account token is a different item"
        );
        let store = env.store.lock().unwrap();
        assert_eq!(store.settings().actions_billing_org, "acme");
        assert!(store
            .dashboard()
            .unwrap()
            .tiles
            .iter()
            .any(|tile| tile.source == "actionsBilling"));
        drop(store);
        assert_eq!(
            *env.woken.borrow(),
            [SourceWake::ActionsBillingAndUsageProviders]
        );
    }

    #[test]
    fn actions_billing_refuses_an_empty_org_or_token_in_its_own_words_and_writes_nothing() {
        let env = Fake::new();
        let no_org = save_source_with(
            &env,
            "actionsBilling",
            None,
            &parts(&["billing"]),
            Some("billing_secret"),
            &typed(&[("org", "  ")]),
            false,
        );
        assert_eq!(
            no_org.unwrap_err(),
            "Enter the GitHub organization whose Actions billing to read."
        );
        let no_token = save_source_with(
            &env,
            "actionsBilling",
            None,
            &parts(&["billing"]),
            None,
            &typed(&[("org", "acme")]),
            false,
        );
        assert_eq!(no_token.unwrap_err(), "Enter a billing token.");
        assert_eq!(
            env.credentials
                .secret(SecretKey::ActionsBillingToken)
                .unwrap(),
            None
        );
        assert!(env
            .store
            .lock()
            .unwrap()
            .settings()
            .actions_billing_org
            .is_empty());
        assert!(env.woken.borrow().is_empty());
    }

    #[test]
    fn removing_actions_billing_forgets_the_token_and_the_org() {
        let env = Fake::new();
        save_source_with(
            &env,
            "actionsBilling",
            None,
            &parts(&["billing"]),
            Some("billing_secret"),
            &typed(&[("org", "acme")]),
            false,
        )
        .unwrap();
        let status = save_source(&env, "actionsBilling", &parts(&[]), None, true).unwrap();
        assert_eq!(status, "Actions billing removed.");
        assert_eq!(
            env.credentials
                .secret(SecretKey::ActionsBillingToken)
                .unwrap(),
            None
        );
        assert!(env
            .store
            .lock()
            .unwrap()
            .settings()
            .actions_billing_org
            .is_empty());
    }

    #[test]
    fn only_azure_actions_billing_sentry_copilot_openclaw_and_a_github_name_require_an_input() {
        for spec in &SOURCES {
            let required: Vec<_> = spec
                .parts
                .iter()
                .flat_map(|part| part.inputs)
                .filter(|input| input.required.is_some())
                .map(|input| input.id)
                .collect();
            if spec.kind == "azure" {
                assert_eq!(required, ["account", "container", "budgetUsd"]);
            } else if spec.kind == "actionsBilling" {
                assert_eq!(required, ["org"]);
            } else if spec.kind == "sentry" {
                // Usage and Scheduled jobs name the one slug.
                assert_eq!(required, ["orgSlug", "orgSlug"]);
            } else if spec.kind == "copilot" {
                // Personal and Billed to you name the one username.
                assert_eq!(required, ["username", "username"]);
            } else if spec.kind == "openclaw" {
                assert_eq!(required, ["gatewayUrl"]);
            } else if spec.kind == "account" {
                assert_eq!(required, ["name"]);
            } else {
                assert!(required.is_empty(), "{}", spec.kind);
            }
        }
    }

    // ---- OpenClaw ----

    fn openclaw_url(env: &Fake) -> String {
        env.store
            .lock()
            .unwrap()
            .settings()
            .openclaw_gateway_url
            .clone()
    }

    fn openclaw_bearer_there(env: &Fake) -> bool {
        env.credentials
            .secret(SecretKey::OpenClawBearerToken)
            .unwrap()
            .is_some()
    }

    #[test]
    fn openclaw_with_an_empty_url_is_refused_in_rusts_words_before_anything_is_written() {
        let env = Fake::new();
        for url in ["", "   "] {
            let refused = save_source_with(
                &env,
                "openclaw",
                None,
                &parts(&["gateway"]),
                Some("typed-bearer"),
                &typed(&[("gatewayUrl", url)]),
                true,
            );
            assert_eq!(
                refused.unwrap_err(),
                "Enter the gateway\u{2019}s ws:// or wss:// address."
            );
        }
        // Not sent at all is the same refusal: the URL is required of a ticked part.
        let unsent = save_source_with(
            &env,
            "openclaw",
            None,
            &parts(&["gateway"]),
            None,
            &[],
            true,
        );
        assert!(unsent.is_err(), "an unsent URL must be refused");
        assert!(openclaw_url(&env).is_empty());
        assert!(!openclaw_bearer_there(&env), "nothing may be stored");
        assert!(env.credentials.written.borrow().is_empty());
        assert!(env.woken.borrow().is_empty());
        assert!(env.store.lock().unwrap().dashboard().is_none());
    }

    #[test]
    fn openclaw_with_a_url_and_no_token_saves_and_writes_nothing_to_the_credential_store() {
        let env = Fake::new();
        let status = save_source_with(
            &env,
            "openclaw",
            None,
            &parts(&["gateway"]),
            None,
            &typed(&[("gatewayUrl", " wss://gateway.invalid ")]),
            true,
        )
        .unwrap();
        assert_eq!(status, "OpenClaw saved.");
        assert_eq!(openclaw_url(&env), "wss://gateway.invalid");
        assert!(
            env.credentials.written.borrow().is_empty(),
            "an optional token left empty must write nothing"
        );
        assert!(!openclaw_bearer_there(&env));
        assert!(env
            .store
            .lock()
            .unwrap()
            .dashboard()
            .unwrap()
            .tiles
            .iter()
            .any(|tile| tile.source == "openclawAgents"));
        assert_eq!(*env.woken.borrow(), [SourceWake::OpenClaw]);
    }

    #[test]
    fn openclaw_keeps_a_stored_bearer_token_when_saved_again_with_none_typed() {
        let env = Fake::new();
        save_source_with(
            &env,
            "openclaw",
            None,
            &parts(&["gateway"]),
            Some("typed-bearer"),
            &typed(&[("gatewayUrl", "ws://gateway.invalid")]),
            false,
        )
        .unwrap();
        assert!(openclaw_bearer_there(&env));
        // The same address, no intent: kept without a question.
        save_source_with(
            &env,
            "openclaw",
            None,
            &parts(&["gateway"]),
            None,
            &typed(&[("gatewayUrl", " ws://gateway.invalid ")]),
            false,
        )
        .unwrap();
        assert!(
            openclaw_bearer_there(&env),
            "an empty token keeps the stored one"
        );
        // Another address, confirmed for exactly that address: kept.
        save_openclaw(
            &env,
            None,
            "ws://other.invalid",
            SaveIntents {
                forget_key: false,
                reuse_url: Some("ws://other.invalid"),
                add_tiles_for: None,
            },
        )
        .unwrap();
        assert!(openclaw_bearer_there(&env), "a confirmed reuse keeps it");
        assert_eq!(openclaw_url(&env), "ws://other.invalid");
    }

    /// OpenClaw's steps with the intents, as Finish sends them.
    fn save_openclaw(
        env: &Fake,
        secret: Option<&str>,
        url: &str,
        intents: SaveIntents<'_>,
    ) -> Result<String, String> {
        save_source_intending(
            env,
            "openclaw",
            None,
            &parts(&["gateway"]),
            secret,
            &typed(&[("gatewayUrl", url)]),
            false,
            &[],
            intents,
        )
    }

    /// A saved gateway with a stored bearer token and a device key.
    fn openclaw_with_token_and_device_key() -> Fake {
        let env = Fake::new();
        save_openclaw(
            &env,
            Some("typed-bearer"),
            "ws://gateway.invalid",
            SaveIntents::default(),
        )
        .unwrap();
        env.credentials
            .set_secret_bytes(SecretKey::OpenClawDeviceKey, &[7; 32])
            .unwrap();
        env.woken.borrow_mut().clear();
        env.credentials.written.borrow_mut().clear();
        env
    }

    fn device_key_there(env: &Fake) -> bool {
        env.credentials
            .secret_bytes(SecretKey::OpenClawDeviceKey)
            .unwrap()
            .is_some()
    }

    #[test]
    fn forgetting_the_bearer_token_deletes_it_keeps_the_url_and_the_device_key_and_wakes() {
        let env = openclaw_with_token_and_device_key();
        let forget = SaveIntents {
            forget_key: true,
            reuse_url: None,
            add_tiles_for: None,
        };
        let status = save_openclaw(&env, None, "ws://new.invalid", forget).unwrap();
        assert_eq!(status, "OpenClaw saved.");
        assert!(!openclaw_bearer_there(&env), "the token is forgotten");
        assert_eq!(openclaw_url(&env), "ws://new.invalid");
        assert!(device_key_there(&env), "the device key is never touched");
        assert!(env.credentials.written.borrow().is_empty());
        assert_eq!(*env.woken.borrow(), [SourceWake::OpenClaw]);
    }

    #[test]
    fn forgetting_beside_an_unchanged_url_deletes_the_token_too() {
        let env = openclaw_with_token_and_device_key();
        let forget = SaveIntents {
            forget_key: true,
            reuse_url: None,
            add_tiles_for: None,
        };
        save_openclaw(&env, None, "ws://gateway.invalid", forget).unwrap();
        assert!(!openclaw_bearer_there(&env));
        assert!(device_key_there(&env));
    }

    #[test]
    fn a_changed_url_with_a_stored_token_and_no_confirmation_is_refused_before_anything_changes() {
        let env = openclaw_with_token_and_device_key();
        for reuse_url in [None, Some("ws://elsewhere.invalid"), Some("")] {
            let refused = save_openclaw(
                &env,
                None,
                "ws://new.invalid",
                SaveIntents {
                    forget_key: false,
                    reuse_url,
                    add_tiles_for: None,
                },
            );
            assert_eq!(refused.unwrap_err(), OPENCLAW_REUSE_WARNING);
        }
        assert_eq!(openclaw_url(&env), "ws://gateway.invalid");
        assert!(openclaw_bearer_there(&env), "the token is as it was");
        assert!(device_key_there(&env));
        assert!(env.credentials.written.borrow().is_empty());
        assert!(env.woken.borrow().is_empty());
        assert!(env.store.lock().unwrap().dashboard().is_none());
    }

    #[test]
    fn a_confirmation_is_for_the_address_it_was_given_for() {
        let env = openclaw_with_token_and_device_key();
        let confirmed = SaveIntents {
            forget_key: false,
            reuse_url: Some(" ws://new.invalid "),
            add_tiles_for: None,
        };
        save_openclaw(&env, None, "ws://new.invalid", confirmed).unwrap();
        assert!(openclaw_bearer_there(&env), "a confirmed reuse keeps it");
        assert_eq!(openclaw_url(&env), "ws://new.invalid");
        assert_eq!(*env.woken.borrow(), [SourceWake::OpenClaw]);
    }

    #[test]
    fn a_new_token_or_a_forget_never_reuses_the_old_token_so_needs_no_confirmation() {
        let env = openclaw_with_token_and_device_key();
        save_openclaw(
            &env,
            Some("another-bearer"),
            "ws://new.invalid",
            SaveIntents::default(),
        )
        .unwrap();
        assert_eq!(
            env.credentials
                .secret(SecretKey::OpenClawBearerToken)
                .unwrap()
                .as_deref(),
            Some("another-bearer")
        );
        let forget = SaveIntents {
            forget_key: true,
            reuse_url: None,
            add_tiles_for: None,
        };
        save_openclaw(&env, None, "ws://third.invalid", forget).unwrap();
        assert!(!openclaw_bearer_there(&env));
    }

    #[test]
    fn with_no_token_stored_a_changed_url_needs_no_confirmation() {
        let env = Fake::new();
        save_openclaw(&env, None, "ws://gateway.invalid", SaveIntents::default()).unwrap();
        save_openclaw(&env, None, "ws://new.invalid", SaveIntents::default()).unwrap();
        assert_eq!(openclaw_url(&env), "ws://new.invalid");
    }

    #[test]
    fn forgetting_and_typing_a_token_together_is_refused_before_anything_changes() {
        let env = openclaw_with_token_and_device_key();
        let forget = SaveIntents {
            forget_key: true,
            reuse_url: None,
            add_tiles_for: None,
        };
        let refused = save_openclaw(&env, Some("another-bearer"), "ws://new.invalid", forget);
        assert_eq!(
            refused.unwrap_err(),
            "Choose one: forget the saved token, or type a new one to replace it."
        );
        assert!(openclaw_bearer_there(&env));
        assert_eq!(openclaw_url(&env), "ws://gateway.invalid");
        assert!(env.woken.borrow().is_empty());
    }

    #[test]
    fn forgetting_with_an_unreadable_store_is_refused_and_changes_nothing() {
        let env = openclaw_with_token_and_device_key();
        env.credentials.fail_read.set(true);
        let forget = SaveIntents {
            forget_key: true,
            reuse_url: None,
            add_tiles_for: None,
        };
        let refused = save_openclaw(&env, None, "ws://new.invalid", forget);
        assert_eq!(
            refused.unwrap_err(),
            "Couldn't read the credential store, so a stored bearer token can't be removed. \
             Nothing changed."
        );
        env.credentials.fail_read.set(false);
        assert!(openclaw_bearer_there(&env));
        assert_eq!(openclaw_url(&env), "ws://gateway.invalid");
        assert!(env.woken.borrow().is_empty());
    }

    #[test]
    fn a_changed_url_with_an_unreadable_store_needs_confirmation_as_the_token_may_exist() {
        let env = openclaw_with_token_and_device_key();
        env.credentials.fail_read.set(true);
        let refused = save_openclaw(&env, None, "ws://new.invalid", SaveIntents::default());
        assert_eq!(refused.unwrap_err(), OPENCLAW_REUSE_WARNING);
        assert_eq!(openclaw_url(&env), "ws://gateway.invalid");
    }

    #[test]
    fn a_forget_with_no_token_stored_is_a_plain_save() {
        let env = Fake::new();
        let forget = SaveIntents {
            forget_key: true,
            reuse_url: None,
            add_tiles_for: None,
        };
        save_openclaw(&env, None, "ws://gateway.invalid", forget).unwrap();
        assert_eq!(openclaw_url(&env), "ws://gateway.invalid");
        assert!(env.credentials.written.borrow().is_empty());
    }

    #[test]
    fn removing_openclaw_clears_the_url_and_the_bearer_token_and_leaves_the_device_key() {
        let env = Fake::new();
        save_source_with(
            &env,
            "openclaw",
            None,
            &parts(&["gateway"]),
            Some("typed-bearer"),
            &typed(&[("gatewayUrl", "ws://gateway.invalid")]),
            false,
        )
        .unwrap();
        env.credentials
            .set_secret_bytes(SecretKey::OpenClawDeviceKey, &[7; 32])
            .unwrap();
        env.woken.borrow_mut().clear();
        let status = save_source(&env, "openclaw", &parts(&[]), None, false).unwrap();
        assert_eq!(status, "OpenClaw removed.");
        assert!(openclaw_url(&env).is_empty());
        assert!(!openclaw_bearer_there(&env), "the bearer token goes");
        assert!(
            env.credentials
                .secret_bytes(SecretKey::OpenClawDeviceKey)
                .unwrap()
                .is_some(),
            "the device key is the pairing identity, not the source's credential"
        );
        assert_eq!(*env.woken.borrow(), [SourceWake::OpenClaw]);
    }

    #[test]
    fn removing_openclaw_with_an_unreadable_store_is_refused_and_changes_nothing() {
        let env = Fake::new();
        save_source_with(
            &env,
            "openclaw",
            None,
            &parts(&["gateway"]),
            None,
            &typed(&[("gatewayUrl", "ws://gateway.invalid")]),
            false,
        )
        .unwrap();
        env.credentials.fail_read.set(true);
        let refused = save_source(&env, "openclaw", &parts(&[]), None, false);
        assert_eq!(
            refused.unwrap_err(),
            "Couldn't read the credential store, so a stored bearer token can't be removed. \
             Nothing changed."
        );
        assert_eq!(openclaw_url(&env), "ws://gateway.invalid");
    }

    // ---- GitHub Copilot ----

    const NEEDS_BILLING: &str = "Set up Actions billing first \u{2014} Copilot's organization \
        figures use its token and organization.";

    fn set_up_actions_billing(env: &Fake) {
        save_source_with(
            env,
            "actionsBilling",
            None,
            &parts(&["billing"]),
            Some("billing_secret"),
            &typed(&[("org", "acme")]),
            false,
        )
        .unwrap();
        env.woken.borrow_mut().clear();
        env.credentials.written.borrow_mut().clear();
    }

    fn billing_token(env: &Fake) -> Option<String> {
        env.credentials
            .secret(SecretKey::ActionsBillingToken)
            .unwrap()
    }

    #[test]
    fn the_copilot_source_types_one_key_and_never_touches_the_billing_token() {
        let keyed: Vec<_> = SOURCES
            .iter()
            .find(|spec| spec.kind == "copilot")
            .unwrap()
            .parts
            .iter()
            .filter_map(|part| part.key)
            .collect();
        assert_eq!(keyed.len(), 2, "the two personal parts, and not org");
        for key in keyed {
            assert!(matches!(
                key.secret,
                KeyAt::Item(SecretKey::CopilotPersonalToken)
            ));
        }

        let env = Fake::new();
        set_up_actions_billing(&env);
        save_source_with(
            &env,
            "copilot",
            None,
            &parts(&["org", "personal", "billed"]),
            Some(" copilot_secret "),
            &typed(&[("username", " example-user ")]),
            true,
        )
        .unwrap();
        assert_eq!(
            *env.credentials.written.borrow(),
            [SecretKey::CopilotPersonalToken],
            "only the personal token is written, once for both parts that name it"
        );
        assert_eq!(billing_token(&env).as_deref(), Some("billing_secret"));
        let store = env.store.lock().unwrap();
        assert!(store.settings().copilot_org_enabled);
        assert!(store.settings().copilot_seat_enabled);
        assert!(store.settings().copilot_personal_billing_enabled);
        assert_eq!(store.settings().copilot_username, "example-user");
        assert_eq!(store.settings().actions_billing_org, "acme");
        assert!(store
            .dashboard()
            .unwrap()
            .tiles
            .iter()
            .any(|tile| tile.source == "aiUsage"));
        drop(store);
        assert_eq!(*env.woken.borrow(), [SourceWake::UsageProviders]);
    }

    #[test]
    fn ticking_org_without_actions_billing_is_refused_and_writes_nothing() {
        let env = Fake::new();
        let refusal =
            save_source_with(&env, "copilot", None, &parts(&["org"]), None, &[], true).unwrap_err();
        assert_eq!(refusal, NEEDS_BILLING);
        let store = env.store.lock().unwrap();
        assert!(!store.settings().copilot_org_enabled);
        assert!(store.dashboard().is_none());
        drop(store);
        assert!(env.credentials.written.borrow().is_empty());
        assert!(env.woken.borrow().is_empty());
    }

    #[test]
    fn ticking_org_with_a_token_but_no_organization_is_refused() {
        let env = Fake::new();
        env.credentials
            .set_secret(SecretKey::ActionsBillingToken, "billing_secret")
            .unwrap();
        let refusal = save_source_with(&env, "copilot", None, &parts(&["org"]), None, &[], false)
            .unwrap_err();
        assert_eq!(refusal, NEEDS_BILLING);
    }

    #[test]
    fn an_unreadable_billing_token_refuses_org_in_its_own_words() {
        let env = Fake::new();
        set_up_actions_billing(&env);
        env.credentials.fail_read.set(true);
        let refusal = save_source_with(&env, "copilot", None, &parts(&["org"]), None, &[], false)
            .unwrap_err();
        assert!(refusal.contains("Actions billing's token can't be checked"));
        assert_ne!(refusal, NEEDS_BILLING);
        env.credentials.fail_read.set(false);
        assert!(!env.store.lock().unwrap().settings().copilot_org_enabled);
    }

    #[test]
    fn the_personal_part_needs_its_username() {
        let env = Fake::new();
        let refusal = save_source_with(
            &env,
            "copilot",
            None,
            &parts(&["personal"]),
            Some("copilot_secret"),
            &[],
            false,
        )
        .unwrap_err();
        assert_eq!(
            refusal,
            "Enter the GitHub username whose Copilot plan to read."
        );
        assert!(env.credentials.written.borrow().is_empty());
    }

    #[test]
    fn billed_to_you_needs_the_same_username() {
        let env = Fake::new();
        let refusal = save_source_with(
            &env,
            "copilot",
            None,
            &parts(&["billed"]),
            Some("copilot_secret"),
            &[],
            false,
        )
        .unwrap_err();
        assert_eq!(
            refusal,
            "Enter the GitHub username whose Copilot plan to read."
        );
        assert!(env.credentials.written.borrow().is_empty());
    }

    fn copilot_flags(env: &Fake) -> (bool, bool) {
        let store = env.store.lock().unwrap();
        let settings = store.settings();
        (
            settings.copilot_seat_enabled,
            settings.copilot_personal_billing_enabled,
        )
    }

    fn personal_token(env: &Fake) -> Option<String> {
        env.credentials
            .secret(SecretKey::CopilotPersonalToken)
            .unwrap()
    }

    /// An employer's seat: the token reads the seat, and nothing asks GitHub
    /// what was billed to the person, which that token cannot read.
    #[test]
    fn personal_alone_keeps_the_token_and_turns_billed_to_you_off() {
        let env = Fake::new();
        save_source_with(
            &env,
            "copilot",
            None,
            &parts(&["personal"]),
            Some("copilot_secret"),
            &typed(&[("username", "example-user")]),
            false,
        )
        .unwrap();
        assert_eq!(copilot_flags(&env), (true, false));
        assert_eq!(personal_token(&env).as_deref(), Some("copilot_secret"));
    }

    #[test]
    fn billed_to_you_alone_keeps_the_token_and_turns_the_seat_off() {
        let env = Fake::new();
        save_source_with(
            &env,
            "copilot",
            None,
            &parts(&["billed"]),
            Some("copilot_secret"),
            &typed(&[("username", "example-user")]),
            false,
        )
        .unwrap();
        assert_eq!(copilot_flags(&env), (false, true));
        assert_eq!(personal_token(&env).as_deref(), Some("copilot_secret"));
        assert_eq!(
            env.store.lock().unwrap().settings().copilot_username,
            "example-user"
        );
    }

    /// The operator's case: both were on, and the billing read is refused for
    /// a token the employer owns. Unticking it keeps the token, the username
    /// and the seat's figure.
    #[test]
    fn unticking_billed_to_you_keeps_the_token_the_username_and_the_seat() {
        let env = Fake::new();
        save_source_with(
            &env,
            "copilot",
            None,
            &parts(&["personal", "billed"]),
            Some("copilot_secret"),
            &typed(&[("username", "example-user")]),
            false,
        )
        .unwrap();
        env.credentials.written.borrow_mut().clear();
        save_source_with(
            &env,
            "copilot",
            None,
            &parts(&["personal"]),
            None,
            &typed(&[("username", "example-user")]),
            false,
        )
        .unwrap();
        assert_eq!(copilot_flags(&env), (true, false));
        assert_eq!(personal_token(&env).as_deref(), Some("copilot_secret"));
        assert!(env.credentials.written.borrow().is_empty());
        assert!(
            env.spend_dropped.borrow().is_empty(),
            "the seat keeps its figure"
        );
        assert_eq!(
            env.store.lock().unwrap().settings().copilot_username,
            "example-user"
        );
    }

    #[test]
    fn unticking_both_personal_parts_deletes_the_token_and_drops_both_readings() {
        let env = Fake::new();
        set_up_actions_billing(&env);
        save_source_with(
            &env,
            "copilot",
            None,
            &parts(&["org", "personal", "billed"]),
            Some("copilot_secret"),
            &typed(&[("username", "example-user")]),
            false,
        )
        .unwrap();
        save_source(&env, "copilot", &parts(&["org"]), None, false).unwrap();
        assert_eq!(personal_token(&env), None);
        assert_eq!(copilot_flags(&env), (false, false));
        assert!(env
            .store
            .lock()
            .unwrap()
            .settings()
            .copilot_username
            .is_empty());
        assert_eq!(*env.spend_dropped.borrow(), [SpendFigure::CopilotPersonal]);
    }

    #[test]
    fn removing_copilot_keeps_the_actions_billing_token_and_org() {
        let env = Fake::new();
        set_up_actions_billing(&env);
        save_source_with(
            &env,
            "copilot",
            None,
            &parts(&["org", "personal"]),
            Some("copilot_secret"),
            &typed(&[("username", "example-user")]),
            false,
        )
        .unwrap();
        let status = save_source(&env, "copilot", &parts(&[]), None, true).unwrap();
        assert_eq!(status, "GitHub Copilot removed.");
        assert_eq!(billing_token(&env).as_deref(), Some("billing_secret"));
        assert_eq!(
            env.credentials
                .secret(SecretKey::CopilotPersonalToken)
                .unwrap(),
            None
        );
        let store = env.store.lock().unwrap();
        assert!(!store.settings().copilot_org_enabled);
        assert!(store.settings().copilot_username.is_empty());
        assert_eq!(store.settings().actions_billing_org, "acme");
        drop(store);
        assert_eq!(*env.spend_dropped.borrow(), [SpendFigure::CopilotPersonal]);
    }

    #[test]
    fn removing_actions_billing_drops_the_copilot_org_figure_on_the_same_frame() {
        let env = Fake::new();
        set_up_actions_billing(&env);
        save_source(&env, "actionsBilling", &parts(&[]), None, true).unwrap();
        assert_eq!(*env.spend_dropped.borrow(), [SpendFigure::CopilotOrg]);
        assert_eq!(
            *env.woken.borrow(),
            [SourceWake::ActionsBillingAndUsageProviders]
        );
    }

    #[test]
    fn unticking_org_deletes_nothing_and_drops_no_figure() {
        // `org` owns no key, so the key path drops no spend figure; the flag
        // alone hides the row.
        let env = Fake::new();
        set_up_actions_billing(&env);
        save_source(&env, "copilot", &parts(&["org"]), None, false).unwrap();
        save_source(&env, "copilot", &parts(&[]), None, false).unwrap();
        assert!(env.spend_dropped.borrow().is_empty());
        assert_eq!(billing_token(&env).as_deref(), Some("billing_secret"));
    }
    fn token_of(env: &Fake, id: Uuid) -> Option<String> {
        env.credentials.secret(SecretKey::VendorToken(id)).unwrap()
    }

    fn only_account(env: &Fake) -> VendorAccount {
        let store = env.store.lock().unwrap();
        assert_eq!(store.accounts().len(), 1);
        store.accounts()[0].clone()
    }

    fn add_account(env: &Fake, name: &str, token: &str, orgs: &str) -> Result<String, String> {
        save_source_with(
            env,
            "account",
            None,
            &parts(&["token", "orgs"]),
            Some(token),
            &typed(&[("name", name), ("orgs", orgs)]),
            false,
        )
    }

    #[test]
    fn a_new_account_is_created_only_at_finish_with_its_token_and_organizations() {
        let env = Fake::new();
        let status = add_account(&env, " work ", " ghp_x ", "acme, Globex acme").unwrap();
        assert_eq!(status, "work saved.");
        let account = only_account(&env);
        assert_eq!(account.label, "work");
        assert!(account.enabled);
        assert_eq!(
            account.orgs,
            Some(vec!["acme".to_owned(), "Globex".to_owned()])
        );
        assert_eq!(
            account.secret_account,
            SecretKey::VendorToken(account.id).account()
        );
        assert_eq!(token_of(&env, account.id).as_deref(), Some("ghp_x"));
        assert_eq!(*env.woken.borrow(), [SourceWake::Accounts]);
    }

    #[test]
    fn a_refused_new_account_writes_no_row_and_no_token() {
        let env = Fake::new();
        for (name, token, orgs, sentence) in [
            ("  ", "ghp_x", "", NAME_REQUIRED),
            ("work", "  ", "", "Enter a fine-grained token."),
        ] {
            let refusal = add_account(&env, name, token, orgs).unwrap_err();
            assert_eq!(refusal, sentence);
        }
        assert!(env.store.lock().unwrap().accounts().is_empty());
        assert!(env.woken.borrow().is_empty());
        let nothing = save_source_with(&env, "account", None, &parts(&[]), None, &[], false);
        assert_eq!(nothing.unwrap_err(), NOTHING_TO_SET_UP);
    }

    #[test]
    fn a_failed_credential_write_creates_no_account() {
        let env = Fake::new();
        env.credentials.fail_write.set(true);
        let refusal = add_account(&env, "work", "ghp_x", "").unwrap_err();
        assert!(refusal.starts_with("Failed to save"));
        assert!(env.store.lock().unwrap().accounts().is_empty());
    }

    #[test]
    fn two_accounts_are_set_up_one_after_the_other_without_touching_each_other() {
        let env = Fake::new();
        add_account(&env, "work", "tok-work", "acme").unwrap();
        add_account(&env, "personal", "tok-personal", "").unwrap();
        let store = env.store.lock().unwrap();
        let [work, personal] = store.accounts() else {
            panic!("two accounts");
        };
        assert_ne!(work.id, personal.id);
        assert_eq!(work.orgs, Some(vec!["acme".to_owned()]));
        assert_eq!(personal.orgs, None, "never configured stays unknown");
        let (work_id, personal_id) = (work.id, personal.id);
        drop(store);
        assert_eq!(token_of(&env, work_id).as_deref(), Some("tok-work"));
        assert_eq!(token_of(&env, personal_id).as_deref(), Some("tok-personal"));
    }

    #[test]
    fn a_name_or_an_organization_another_account_has_is_refused_before_a_write() {
        let env = Fake::new();
        add_account(&env, "work", "tok-work", "acme").unwrap();
        let taken = add_account(&env, "WORK", "tok-2", "").unwrap_err();
        assert_eq!(taken, NAME_TAKEN);
        let watched = add_account(&env, "personal", "tok-2", "ACME").unwrap_err();
        assert_eq!(watched, "Skipped \u{2014} ACME is already watched by work.");
        assert_eq!(env.store.lock().unwrap().accounts().len(), 1);
    }

    #[test]
    fn editing_an_account_changes_only_that_account() {
        let env = Fake::new();
        add_account(&env, "work", "tok-work", "acme").unwrap();
        add_account(&env, "personal", "tok-personal", "globex").unwrap();
        let (work, personal) = {
            let store = env.store.lock().unwrap();
            (store.accounts()[0].clone(), store.accounts()[1].clone())
        };
        let id = work.id.to_string();
        // An empty token keeps the stored one; the list replaces the organizations.
        save_source_with(
            &env,
            "account",
            Some(&id),
            &parts(&["token", "orgs"]),
            None,
            &typed(&[("name", "work-2"), ("orgs", "acme initech")]),
            false,
        )
        .unwrap();
        let store = env.store.lock().unwrap();
        assert_eq!(store.accounts().len(), 2);
        assert_eq!(store.accounts()[0].label, "work-2");
        assert_eq!(
            store.accounts()[0].orgs,
            Some(vec!["acme".to_owned(), "initech".to_owned()])
        );
        assert_eq!(store.accounts()[1], personal);
        drop(store);
        assert_eq!(token_of(&env, work.id).as_deref(), Some("tok-work"));
        assert_eq!(token_of(&env, personal.id).as_deref(), Some("tok-personal"));

        // A typed token replaces only this account's.
        save_source_with(
            &env,
            "account",
            Some(&id),
            &parts(&["token", "orgs"]),
            Some("tok-new"),
            &typed(&[("name", "work-2"), ("orgs", "acme initech")]),
            false,
        )
        .unwrap();
        assert_eq!(token_of(&env, work.id).as_deref(), Some("tok-new"));
        assert_eq!(token_of(&env, personal.id).as_deref(), Some("tok-personal"));
    }

    #[test]
    fn clearing_the_organizations_is_a_deliberate_watch_nothing() {
        let env = Fake::new();
        add_account(&env, "work", "tok", "").unwrap();
        assert_eq!(only_account(&env).orgs, None);
        add_account(&env, "other", "tok", "acme").unwrap();
        let id = env.store.lock().unwrap().accounts()[1].id.to_string();
        save_source_with(
            &env,
            "account",
            Some(&id),
            &parts(&["token", "orgs"]),
            None,
            &typed(&[("name", "other"), ("orgs", "")]),
            false,
        )
        .unwrap();
        assert_eq!(env.store.lock().unwrap().accounts()[1].orgs, Some(vec![]));
    }

    #[test]
    fn removing_an_account_removes_only_that_account_and_its_token() {
        let env = Fake::new();
        add_account(&env, "work", "tok-work", "acme").unwrap();
        add_account(&env, "personal", "tok-personal", "").unwrap();
        let (work, personal) = {
            let store = env.store.lock().unwrap();
            (store.accounts()[0].id, store.accounts()[1].id)
        };
        let status = save_source_with(
            &env,
            "account",
            Some(&work.to_string()),
            &parts(&[]),
            None,
            &[],
            true,
        )
        .unwrap();
        assert_eq!(status, "work removed.");
        let store = env.store.lock().unwrap();
        assert_eq!(store.accounts().len(), 1);
        assert_eq!(store.accounts()[0].id, personal);
        drop(store);
        assert_eq!(token_of(&env, work), None);
        assert_eq!(token_of(&env, personal).as_deref(), Some("tok-personal"));
    }

    #[test]
    fn a_row_that_does_not_exist_or_does_not_belong_is_refused() {
        let env = Fake::new();
        for row in ["not-an-id", "00000000-0000-0000-0000-00000000dead"] {
            let refusal = save_source_with(
                &env,
                "account",
                Some(row),
                &parts(&["token", "orgs"]),
                Some("t"),
                &typed(&[("name", "x")]),
                false,
            );
            assert_eq!(refusal.unwrap_err(), UNKNOWN_ACCOUNT, "{row}");
        }
        let refusal = save_source_with(&env, "neon", Some("x"), &parts(&[]), None, &[], false);
        assert_eq!(refusal.unwrap_err(), "Skipped \u{2014} unknown source.");
        assert!(env.woken.borrow().is_empty());
    }

    #[test]
    fn an_account_on_the_v1_item_keeps_its_token_where_the_pass_reads_it() {
        let env = Fake::new();
        env.credentials
            .set_secret(SecretKey::GitHubAccessToken, "legacy")
            .unwrap();
        let legacy = VendorAccount::new(
            VendorKind::GitHub,
            "legacy",
            SecretKey::GitHubAccessToken.account(),
        );
        let id = legacy.id.to_string();
        env.store.lock().unwrap().upsert_account(legacy);
        save_source_with(
            &env,
            "account",
            Some(&id),
            &parts(&["token", "orgs"]),
            Some("replacement"),
            &typed(&[("name", "legacy"), ("orgs", "")]),
            false,
        )
        .unwrap();
        assert_eq!(
            env.credentials
                .secret(SecretKey::GitHubAccessToken)
                .unwrap()
                .as_deref(),
            Some("replacement")
        );
        assert_eq!(
            env.store.lock().unwrap().accounts()[0].secret_account,
            SecretKey::GitHubAccessToken.account()
        );
    }

    fn edit_account(
        env: &Fake,
        id: Uuid,
        token: Option<&str>,
        name: &str,
        orgs: &str,
    ) -> Result<String, String> {
        save_source_with(
            env,
            "account",
            Some(&id.to_string()),
            &parts(&["token", "orgs"]),
            token,
            &typed(&[("name", name), ("orgs", orgs)]),
            false,
        )
    }

    fn account_named(env: &Fake, label: &str) -> VendorAccount {
        let store = env.store.lock().unwrap();
        store
            .accounts()
            .iter()
            .find(|account| account.label == label)
            .unwrap()
            .clone()
    }

    #[test]
    fn an_account_takes_all_of_its_parts_or_none() {
        let env = Fake::new();
        add_account(&env, "work", "tok-work", "acme").unwrap();
        let work = account_named(&env, "work");
        // A partial list would delete the token (`["orgs"]`) or create a row with
        // no name and no token; neither is a thing the steps can send.
        let edited = save_source_with(
            &env,
            "account",
            Some(&work.id.to_string()),
            &parts(&["orgs"]),
            None,
            &typed(&[("orgs", "acme")]),
            false,
        );
        assert_eq!(edited.unwrap_err(), PARTIAL_ROW);
        let created = save_source_with(
            &env,
            "account",
            None,
            &parts(&["orgs"]),
            Some("tok"),
            &typed(&[("orgs", "acme")]),
            false,
        );
        assert_eq!(created.unwrap_err(), PARTIAL_ROW);
        assert_eq!(account_named(&env, "work"), work);
        assert_eq!(env.store.lock().unwrap().accounts().len(), 1);
        assert_eq!(token_of(&env, work.id).as_deref(), Some("tok-work"));
    }

    #[test]
    fn a_failed_save_deletes_the_token_minted_for_the_row_it_never_saved() {
        let env = Fake::new();
        env.offer_tile.set(true);
        env.fail_persist.set(true);
        let refusal = save_source_with(
            &env,
            "account",
            None,
            &parts(&["token", "orgs"]),
            Some("tok-new"),
            &typed(&[("name", "work"), ("orgs", "")]),
            true,
        );
        assert_eq!(refusal.unwrap_err(), "persist refused");
        assert!(env.store.lock().unwrap().accounts().is_empty());
        let written = env.credentials.written.borrow().clone();
        assert_eq!(written.len(), 1, "the token was written before the save");
        for key in written {
            assert!(
                env.credentials.secret(key).unwrap().is_none(),
                "nothing may name the minted token"
            );
        }
        assert!(env.woken.borrow().is_empty());
    }

    #[test]
    fn a_refused_edit_leaves_the_token_and_the_row_as_they_were() {
        let env = Fake::new();
        add_account(&env, "alpha", "tok-alpha", "acme").unwrap();
        add_account(&env, "beta", "tok-beta", "globex").unwrap();
        let alpha = account_named(&env, "alpha");
        let taken = edit_account(&env, alpha.id, Some("tok-new"), "BETA", "acme");
        assert_eq!(taken.unwrap_err(), NAME_TAKEN);
        let watched = edit_account(&env, alpha.id, Some("tok-new"), "alpha", "acme, Globex");
        assert_eq!(
            watched.unwrap_err(),
            "Skipped \u{2014} Globex is already watched by beta."
        );
        assert_eq!(account_named(&env, "alpha"), alpha);
        assert_eq!(token_of(&env, alpha.id).as_deref(), Some("tok-alpha"));
    }

    #[test]
    fn removing_an_account_on_the_v1_item_deletes_that_item() {
        let env = Fake::new();
        env.credentials
            .set_secret(SecretKey::GitHubAccessToken, "legacy")
            .unwrap();
        let legacy = VendorAccount::new(
            VendorKind::GitHub,
            "legacy",
            SecretKey::GitHubAccessToken.account(),
        );
        let id = legacy.id.to_string();
        env.store.lock().unwrap().upsert_account(legacy);
        let status =
            save_source_with(&env, "account", Some(&id), &parts(&[]), None, &[], false).unwrap();
        assert_eq!(status, "legacy removed.");
        assert!(env.store.lock().unwrap().accounts().is_empty());
        assert!(env
            .credentials
            .secret(SecretKey::GitHubAccessToken)
            .unwrap()
            .is_none());
    }

    #[test]
    fn an_account_on_an_unrecognised_item_is_repaired_by_a_typed_token() {
        let env = Fake::new();
        let stray = VendorAccount::new(VendorKind::GitHub, "stray", "vendor-somebody-else");
        let id = stray.id;
        env.store.lock().unwrap().upsert_account(stray);
        // Nothing is readable under its own item yet, so a token is asked for.
        let asked = edit_account(&env, id, None, "stray", "");
        assert_eq!(asked.unwrap_err(), "Enter a fine-grained token.");
        assert_eq!(
            env.store.lock().unwrap().accounts()[0].secret_account,
            "vendor-somebody-else"
        );
        edit_account(&env, id, Some("tok-repair"), "stray", "").unwrap();
        assert_eq!(
            env.store.lock().unwrap().accounts()[0].secret_account,
            SecretKey::VendorToken(id).account()
        );
        assert_eq!(token_of(&env, id).as_deref(), Some("tok-repair"));
    }

    #[test]
    fn a_store_that_will_not_answer_still_lets_a_name_and_organizations_finish() {
        let env = Fake::new();
        add_account(&env, "work", "tok-work", "acme").unwrap();
        let work = account_named(&env, "work");
        env.credentials.fail_read.set(true);
        // No typed token: the steps painted "didn't answer", not "no token".
        edit_account(&env, work.id, None, "work-2", "acme, initech").unwrap();
        env.credentials.fail_read.set(false);
        let saved = account_named(&env, "work-2");
        assert_eq!(
            saved.orgs,
            Some(vec!["acme".to_owned(), "initech".to_owned()])
        );
        assert_eq!(token_of(&env, work.id).as_deref(), Some("tok-work"));
    }

    #[test]
    fn removing_an_account_while_the_store_will_not_answer_changes_nothing() {
        let env = Fake::new();
        add_account(&env, "work", "tok-work", "acme").unwrap();
        add_account(&env, "personal", "tok-personal", "").unwrap();
        let work = account_named(&env, "work");
        let personal = account_named(&env, "personal");
        env.woken.borrow_mut().clear();
        env.credentials.fail_read.set(true);
        // Unticked means delete, and a store that won't answer can't say whether
        // there is anything to delete.
        let refusal = save_source_with(
            &env,
            "account",
            Some(&work.id.to_string()),
            &parts(&[]),
            None,
            &[],
            false,
        );
        assert_eq!(
            refusal.unwrap_err(),
            "Couldn't read the credential store, so a stored token can't be removed. \
             Nothing changed."
        );
        env.credentials.fail_read.set(false);
        assert_eq!(account_named(&env, "work"), work);
        assert_eq!(account_named(&env, "personal"), personal);
        assert_eq!(token_of(&env, work.id).as_deref(), Some("tok-work"));
        assert_eq!(token_of(&env, personal.id).as_deref(), Some("tok-personal"));
        assert!(env.woken.borrow().is_empty(), "a refusal wakes nothing");
    }
    // ---- #834: removing a source offers its tile ----

    /// The ids of the tiles on the overview now (the shipped ones before any
    /// dashboard was saved).
    fn tile_ids(env: &Fake) -> Vec<String> {
        let store = env.store.lock().unwrap();
        store
            .dashboard()
            .cloned()
            .unwrap_or_else(DashboardLayout::shipped)
            .tiles
            .into_iter()
            .map(|tile| tile.id)
            .collect()
    }

    /// A save that removes `kind`, asking for the tiles in `remove`.
    fn remove_source(
        env: &Fake,
        kind: &str,
        row: Option<&str>,
        ticked: &[&str],
        remove: &[&str],
    ) -> Result<String, String> {
        let remove: Vec<String> = remove.iter().map(|id| (*id).to_owned()).collect();
        save_source_removing(env, kind, row, &parts(ticked), None, &[], false, &remove)
    }

    /// The tile sources a save of `kind` would leave unfed, read from the store
    /// as it is now.
    fn orphaned(env: &Fake, kind: &str, row: Option<Uuid>, ticked: &[&str]) -> Vec<&'static str> {
        let spec = spec(kind).unwrap();
        let kept: Vec<&str> = if ticked.is_empty() {
            Vec::new()
        } else {
            tile_sources(spec, &|part| ticked.contains(&part))
        };
        let credentials = &env.credentials;
        let there =
            |key: SecretKey| !matches!(read_credential(credentials, key), Credential::Absent);
        let store = env.store.lock().unwrap();
        orphaned_tile_sources(
            spec,
            row,
            &kept,
            &FeedFacts {
                settings: store.settings(),
                accounts: store.accounts(),
                hosts: store.hosts(),
                vendors: store.status_vendors(),
                there: &there,
            },
        )
    }

    #[test]
    fn removing_a_source_whose_only_tile_source_has_a_tile_removes_that_tile_in_the_same_save() {
        let env = Fake::new();
        save_source_with(&env, "neon", None, &parts(&["neon"]), Some("nk"), &[], true).unwrap();
        assert!(tile_ids(&env).contains(&"added-usage-1".to_owned()));
        assert_eq!(orphaned(&env, "neon", None, &[]), ["usage"]);
        let status = remove_source(&env, "neon", None, &[], &["added-usage-1"]).unwrap();
        assert_eq!(status, "Neon removed. Removed the usage tile.");
        assert!(!tile_ids(&env).contains(&"added-usage-1".to_owned()));
        // The shipped tiles are not this source's and stay.
        assert!(tile_ids(&env).contains(&"overview-hosts".to_owned()));
        assert!(env
            .credentials
            .secret(SecretKey::NeonApiKey)
            .unwrap()
            .is_none());
    }

    #[test]
    fn removing_a_source_with_no_tile_ids_leaves_the_tile_as_it_always_did() {
        let env = Fake::new();
        save_source_with(&env, "neon", None, &parts(&["neon"]), Some("nk"), &[], true).unwrap();
        let status = remove_source(&env, "neon", None, &[], &[]).unwrap();
        assert_eq!(status, "Neon removed.");
        assert!(tile_ids(&env).contains(&"added-usage-1".to_owned()));
    }

    #[test]
    fn removing_anthropic_while_openai_is_set_up_offers_and_removes_nothing() {
        let env = Fake::new();
        save_source_with(
            &env,
            "openai",
            None,
            &parts(&["api"]),
            Some("ok"),
            &[],
            true,
        )
        .unwrap();
        save_source_with(&env, "anthropic", None, &parts(&["local"]), None, &[], true).unwrap();
        assert!(orphaned(&env, "anthropic", None, &[]).is_empty());
        let refusal = remove_source(&env, "anthropic", None, &[], &["added-aiUsage-1"]);
        assert_eq!(refusal.unwrap_err(), "Skipped \u{2014} unknown tile.");
        assert!(tile_ids(&env).contains(&"added-aiUsage-1".to_owned()));
        assert!(
            env.store
                .lock()
                .unwrap()
                .settings()
                .claude_local_logs_enabled,
            "a refusal is before the first write"
        );
        // Without the ask the removal goes through and the tile stays.
        remove_source(&env, "anthropic", None, &[], &[]).unwrap();
        assert!(tile_ids(&env).contains(&"added-aiUsage-1".to_owned()));
    }

    #[test]
    fn removing_the_last_ai_source_offers_the_ai_usage_tile() {
        let env = Fake::new();
        save_source_with(
            &env,
            "openai",
            None,
            &parts(&["api"]),
            Some("ok"),
            &[],
            true,
        )
        .unwrap();
        save_source_with(
            &env,
            "anthropic",
            None,
            &parts(&["local"]),
            None,
            &[],
            false,
        )
        .unwrap();
        remove_source(&env, "anthropic", None, &[], &[]).unwrap();
        assert_eq!(orphaned(&env, "openai", None, &[]), ["aiUsage"]);
        remove_source(&env, "openai", None, &[], &["added-aiUsage-1"]).unwrap();
        assert!(!tile_ids(&env).contains(&"added-aiUsage-1".to_owned()));
    }

    #[test]
    fn removing_one_of_two_github_accounts_offers_nothing() {
        let env = Fake::new();
        add_account(&env, "work", "tok-work", "acme").unwrap();
        add_account(&env, "personal", "tok-personal", "").unwrap();
        let work = account_named(&env, "work");
        let personal = account_named(&env, "personal");
        assert!(orphaned(&env, "account", Some(work.id), &[]).is_empty());
        let refusal = remove_source(
            &env,
            "account",
            Some(&work.id.to_string()),
            &[],
            &["overview-ghWorkflows"],
        );
        assert_eq!(refusal.unwrap_err(), "Skipped \u{2014} unknown tile.");
        assert_eq!(account_named(&env, "work"), work, "nothing was written");
        assert!(tile_ids(&env).contains(&"overview-ghWorkflows".to_owned()));
        // The last account offers both of its tile sources.
        remove_source(&env, "account", Some(&work.id.to_string()), &[], &[]).unwrap();
        assert_eq!(
            orphaned(&env, "account", Some(personal.id), &[]),
            ["ghWorkflows", "ghRunners"]
        );
        let status = remove_source(
            &env,
            "account",
            Some(&personal.id.to_string()),
            &[],
            &["overview-ghWorkflows", "overview-ghRunners"],
        )
        .unwrap();
        assert!(status.ends_with(" Removed the GitHub Repos tile and the GitHub Runners tile."));
        assert!(!tile_ids(&env).contains(&"overview-ghRunners".to_owned()));
    }

    #[test]
    fn unticking_sentry_scheduled_jobs_while_usage_stays_offers_the_crons_tile_only() {
        let env = Fake::new();
        sentry_with_both(&env);
        assert_eq!(orphaned(&env, "sentry", None, &["usage"]), ["sentryCrons"]);
        let slug = typed(&[("orgSlug", "acme")]);
        // The Usage tile keeps its feeder, so asking for it is refused.
        let remove = vec!["added-usage-1".to_owned()];
        let refusal = save_source_removing(
            &env,
            "sentry",
            None,
            &parts(&["usage"]),
            None,
            &slug,
            false,
            &remove,
        );
        assert_eq!(refusal.unwrap_err(), "Skipped \u{2014} unknown tile.");
        assert_eq!(sentry_flags(&env), (true, true), "nothing was written");
        let remove = vec!["overview-sentryCrons".to_owned()];
        let status = save_source_removing(
            &env,
            "sentry",
            None,
            &parts(&["usage"]),
            None,
            &slug,
            false,
            &remove,
        )
        .unwrap();
        assert_eq!(status, "Sentry saved. Removed the Sentry Crons tile.");
        assert!(tile_ids(&env).contains(&"added-usage-1".to_owned()));
        assert!(!tile_ids(&env).contains(&"overview-sentryCrons".to_owned()));
        assert_eq!(sentry_flags(&env), (true, false));
    }

    #[test]
    fn a_shared_tile_source_stays_while_another_source_feeds_it() {
        let env = Fake::new();
        save_source_with(&env, "neon", None, &parts(&["neon"]), Some("nk"), &[], true).unwrap();
        sentry_with_both(&env);
        // Sentry's Usage part and Neon both feed Usage.
        assert!(orphaned(&env, "neon", None, &[]).is_empty());
        assert_eq!(orphaned(&env, "sentry", None, &[]), ["sentryCrons"]);
    }

    #[test]
    fn two_tiles_of_one_source_are_both_removed() {
        let env = Fake::new();
        save_source_with(&env, "neon", None, &parts(&["neon"]), Some("nk"), &[], true).unwrap();
        {
            let mut store = env.store.lock().unwrap();
            let mut layout = store.dashboard().cloned().unwrap();
            layout.tiles.push(crate::DashboardTile::new(
                "added-usage-2",
                "usage",
                "Usage (Neon)",
                "all",
            ));
            store.save_dashboard(layout).unwrap();
        }
        let status =
            remove_source(&env, "neon", None, &[], &["added-usage-1", "added-usage-2"]).unwrap();
        assert_eq!(
            status,
            "Neon removed. Removed the usage tile and the Usage (Neon) tile."
        );
        let ids = tile_ids(&env);
        assert!(!ids.iter().any(|id| id.starts_with("added-usage")));
    }

    #[test]
    fn a_hidden_tile_is_removed_like_any_other() {
        let env = Fake::new();
        save_source_with(&env, "neon", None, &parts(&["neon"]), Some("nk"), &[], true).unwrap();
        {
            let mut store = env.store.lock().unwrap();
            let mut layout = store.dashboard().cloned().unwrap();
            for tile in &mut layout.tiles {
                tile.hidden = tile.source == "usage";
            }
            store.save_dashboard(layout).unwrap();
        }
        remove_source(&env, "neon", None, &[], &["added-usage-1"]).unwrap();
        assert!(!tile_ids(&env).contains(&"added-usage-1".to_owned()));
    }

    #[test]
    fn remote_hosts_and_status_pages_feed_their_tiles() {
        let env = Fake::new();
        save_source_with(&env, "local", None, &parts(&["local"]), None, &[], false).unwrap();
        save_source_with(
            &env,
            "services",
            None,
            &parts(&["services"]),
            None,
            &[],
            false,
        )
        .unwrap();
        assert_eq!(orphaned(&env, "local", None, &[]), ["hosts"]);
        assert_eq!(orphaned(&env, "services", None, &[]), ["services"]);
        {
            let mut store = env.store.lock().unwrap();
            store.upsert_host(Host::new("box", "10.0.0.1"));
            store.upsert_status_vendor(StatusVendor::new(
                "Acme",
                "https://status.example.test",
                "c1",
                "API",
            ));
        }
        assert!(orphaned(&env, "local", None, &[]).is_empty());
        assert!(orphaned(&env, "services", None, &[]).is_empty());
    }

    fn paused_this_machine(env: &Fake) {
        save_source(env, "local", &parts(&["local"]), None, false).unwrap();
        let mut store = env.store.lock().unwrap();
        store.settings_mut().local_hidden_volume_mounts = vec!["/Volumes/Backup".into()];
        store.settings_mut().set_local_monitoring(false).unwrap();
        // What the removal sentence says is kept: a group rule that matches
        // This machine and its alert override.
        let mut rule =
            crate::ContainerGroupRule::new("web-*", "Web", crate::ContainerRuleAction::Collapse);
        rule.host = Some(crate::LOCAL_HOST_SCOPE.into());
        store.set_container_rules(vec![rule]);
        store.settings_mut().machine_alerts.overrides.insert(
            "local".into(),
            crate::machine_alerts::MachineThresholds {
                cpu_warning: 61,
                ..Default::default()
            },
        );
    }

    #[test]
    fn removing_a_paused_this_machine_leaves_it_not_added_and_keeps_what_the_sentence_says() {
        let env = Fake::new();
        paused_this_machine(&env);
        assert!(env.store.lock().unwrap().settings().local_source_added());
        save_source(&env, "local", &parts(&[]), None, false).unwrap();
        let store = env.store.lock().unwrap();
        assert!(!store.settings().local_source_added());
        assert!(!store.settings().local_source_paused);
        assert_eq!(
            store.settings().local_hidden_volume_mounts,
            ["/Volumes/Backup"]
        );
        assert_eq!(store.container_rules().len(), 1);
        assert_eq!(
            store.container_rules()[0].host.as_deref(),
            Some(crate::LOCAL_HOST_SCOPE)
        );
        assert_eq!(
            store
                .settings()
                .machine_alerts
                .for_host("local")
                .cpu_warning,
            61
        );
    }

    #[test]
    fn finishing_this_machine_samples_it_and_clears_the_pause() {
        let env = Fake::new();
        paused_this_machine(&env);
        save_source(&env, "local", &parts(&["local"]), None, false).unwrap();
        let store = env.store.lock().unwrap();
        assert!(store.settings().local_monitoring_enabled);
        assert!(!store.settings().local_source_paused);
    }

    #[test]
    fn a_paused_this_machine_still_feeds_the_machines_tile() {
        let env = Fake::new();
        paused_this_machine(&env);
        let there = |_: SecretKey| false;
        let store = env.store.lock().unwrap();
        let facts = FeedFacts {
            settings: store.settings(),
            accounts: store.accounts(),
            hosts: store.hosts(),
            vendors: store.status_vendors(),
            there: &there,
        };
        assert!(source_added("local", &facts, None));
        assert!(fed_elsewhere("services", None, "hosts", &facts));
    }

    #[test]
    fn a_tile_id_that_is_not_a_tile_is_refused_before_any_write() {
        let env = Fake::new();
        save_source_with(&env, "neon", None, &parts(&["neon"]), Some("nk"), &[], true).unwrap();
        env.woken.borrow_mut().clear();
        let refusal = remove_source(&env, "neon", None, &[], &["no-such-tile"]);
        assert_eq!(refusal.unwrap_err(), "Skipped \u{2014} unknown tile.");
        assert_eq!(
            env.credentials
                .secret(SecretKey::NeonApiKey)
                .unwrap()
                .as_deref(),
            Some("nk"),
            "the key is still stored"
        );
        assert!(tile_ids(&env).contains(&"added-usage-1".to_owned()));
        assert!(env.woken.borrow().is_empty());
    }

    #[test]
    fn a_part_that_was_already_off_offers_no_tile_and_a_request_for_it_is_refused() {
        let env = Fake::new();
        save_source_with(
            &env,
            "sentry",
            None,
            &parts(&["usage"]),
            Some("sntrys_x"),
            &typed(&[("orgSlug", "acme")]),
            false,
        )
        .unwrap();
        assert!(tile_ids(&env).contains(&"overview-sentryCrons".to_owned()));
        // An edit that keeps Usage on unticks nothing.
        assert!(orphaned(&env, "sentry", None, &["usage"]).is_empty());
        let slug = typed(&[("orgSlug", "acme")]);
        let remove = vec!["overview-sentryCrons".to_owned()];
        let refusal = save_source_removing(
            &env,
            "sentry",
            None,
            &parts(&["usage"]),
            None,
            &slug,
            false,
            &remove,
        );
        assert_eq!(refusal.unwrap_err(), "Skipped \u{2014} unknown tile.");
        assert!(tile_ids(&env).contains(&"overview-sentryCrons".to_owned()));
        // Removing the whole source still offers it.
        assert_eq!(
            orphaned(&env, "sentry", None, &[]),
            ["usage", "sentryCrons"]
        );
    }

    #[test]
    fn a_dashboard_write_the_disk_refuses_puts_the_removed_tiles_back() {
        let env = Fake::new();
        sentry_with_both(&env);
        env.fail_disk.set(true);
        let slug = typed(&[("orgSlug", "acme")]);
        let remove = vec!["overview-sentryCrons".to_owned()];
        let refusal = save_source_removing(
            &env,
            "sentry",
            None,
            &parts(&["usage"]),
            None,
            &slug,
            false,
            &remove,
        );
        assert!(refusal
            .unwrap_err()
            .starts_with("Could not save the dashboard"));
        assert!(
            tile_ids(&env).contains(&"overview-sentryCrons".to_owned()),
            "the store put the removed tile back"
        );
        assert_eq!(sentry_flags(&env), (true, true), "the flags went back");
    }

    #[test]
    fn a_refused_dashboard_write_puts_the_flags_back() {
        let env = Fake::new();
        sentry_with_both(&env);
        env.fail_persist.set(true);
        let slug = typed(&[("orgSlug", "acme")]);
        let remove = vec!["overview-sentryCrons".to_owned()];
        let refusal = save_source_removing(
            &env,
            "sentry",
            None,
            &parts(&["usage"]),
            None,
            &slug,
            false,
            &remove,
        );
        assert_eq!(refusal.unwrap_err(), "persist refused");
        assert_eq!(sentry_flags(&env), (true, true), "the flags went back");
    }
}
