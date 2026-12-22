//! The plan's own limits for a **Claude** or **Codex** subscription — its
//! limit windows (the 5-hour session, the week, any model-scoped week) with
//! their reset instants, an Enterprise seat's spend cap, and the plan's name —
//! read the way the subscription itself reports them.
//!
//! This is a different reading from `crates/usage`'s Claude token rollups, and
//! it must never be merged with them. The rollups walk `~/.claude/projects` and
//! record what was consumed on this machine, never who paid for it (docs/APP-INTERNALS.md,
//! "Usage → Claude"). This crate asks the service, using the sign-in a program
//! on this machine already holds, and gets back that subscription's utilisation
//! of its own plan limits. One source knows the subscription and the other
//! knows the machine.
//!
//! # The one crate that reads a credential another program owns
//!
//! Claude Code keeps its login in the macOS keychain item
//! `Claude Code-credentials`, or in `~/.claude/.credentials.json`. Codex keeps
//! its login in `~/.codex/auth.json`. Reading them is the whole capability,
//! and the rules around it are what make it acceptable:
//!
//! - **Read only. Never refresh, rotate or write.** A refresh would rotate the
//!   owner's refresh token and sign the owning program out. An expired token is
//!   reported as [`PlanErrorKind::SignInExpired`], whose fix is to run the
//!   owning program, which renews its own login.
//! - **Read when needed, used once, dropped.** A token lives in an
//!   [`AccessToken`] for one request. It is never copied into Solador's
//!   credential store, never logged, and never in a `Debug` or an error.
//! - **Nothing here decides *whether* to read.** The opt-in is the caller's: the
//!   app's (`app/src-tauri/src/plan_usage.rs`) or a host's agent's
//!   (`agent/src/plans.rs`), each off by default. This crate only says how, when
//!   one read may follow another ([`poller`]) and whose the figures are
//!   ([`account`]).
//!
//! The plan's **name** comes from a different file, Claude Code's cached
//! profile `~/.claude.json`, which is not a credential but sits beside one: it
//! can hold an API key and the account's identity. Only
//! `oauthAccount.planDisplayName` is taken from it. Two IDs beside it
//! (`accountUuid`, `organizationUuid`) are read only to be hashed on this
//! machine into a one-way [`identity::Fingerprint`] and dropped, through a typed
//! parse that never holds the rest ([`claude::read_profile`]), and only behind
//! the same opt-in. Codex's `auth.json` is read the same way, for its access
//! token, account ID and the user ID in its id_token ([`codex::read_fingerprint`]).
//! The fingerprint is kept, with when it was first seen, in [`schedule`]'s file,
//! and is not sent anywhere by this crate: [`report`] only shapes it, with the
//! rest of a reading, into the JSON contract, which the agent serves at
//! `GET /v1/plans`. [`machine::read`] is the one read that gives a plan together
//! with it.
//!
//! The method is the one `stablyai/orca` uses for the same job. Each module
//! cites the orca file and line it follows, and says where it parts from
//! orca.
//!
//! # Two private endpoints
//!
//! Neither endpoint is documented: `api.anthropic.com/api/oauth/usage` and
//! `chatgpt.com/backend-api/wham/usage`. Every failure is a classified
//! [`PlanUsageError`], which the panel renders as `—` plus one footer reason.
//! It never breaks the rest of the panel.
//!
//! # Unknown is not zero
//!
//! - An absent window is no [`PlanWindow`], never a 0% one. A verified Ultra
//!   account has no 5-hour window, and an Enterprise seat has none at all.
//! - An amount with no stated currency is a bare amount, never dollars, and a
//!   percentage in a field whose unit is ambiguous is not read at all.
//! - A missing reset instant is `None`, never "now".
//! - A Codex window that states no length is [`WindowSpan::Unstated`]. It
//!   never borrows a 5-hour or weekly label it did not state.
//!
//! # No wall clock
//!
//! `now` is always an argument, and chrono's `clock` feature is off. That is
//! `crates/usage`'s rule, and for the same reason.

pub mod account;
pub mod antigravity;
pub mod claude;
pub mod codex;
mod http;
pub mod identity;
pub mod keychain;
pub mod machine;
pub mod poller;
pub mod report;
mod retry;
pub mod schedule;
mod secret;
pub mod statusline;

use std::io::Read as _;
use std::path::Path;

use chrono::{DateTime, Utc};
use fault::Fault;

pub use retry::MAX_RETRY_AFTER_SECS;
pub use secret::{AccessToken, SecretText};

/// The `User-Agent` both clients send. It is honest on purpose: orca sends
/// `claude-code/2.1.0` and `codex-cli` / `originator: Codex Desktop`, so the
/// service believes another program is calling. Solador does not.
pub const USER_AGENT: &str = "Solador";

/// What a successful read that reported no window says. It is a measurement,
/// not a failure, and is rendered as the em dash with this reason rather than
/// as a fabricated 0%.
pub const NO_WINDOWS_MESSAGE: &str = "no plan windows reported";

/// Whose subscription a reading or a failure belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    Claude,
    Codex,
    Antigravity,
}

impl Provider {
    /// Every subscription plan provider, in canonical order.
    pub const ALL: [Provider; 3] = [Provider::Claude, Provider::Codex, Provider::Antigravity];

    /// Stable wire/command identifier for this provider (`"claude"`, `"codex"`,
    /// `"antigravity"`).
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Antigravity => "antigravity",
        }
    }

    /// Parses a [`Self::id`] back into a [`Provider`].
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }

    /// The program whose saved sign-in is borrowed (or, for Antigravity, the
    /// official CLI asked for its usage). Credential and tool states name it,
    /// because the fix for every one of them is in that program.
    #[must_use]
    pub const fn holder(self) -> &'static str {
        match self {
            Provider::Claude => "Claude Code",
            Provider::Codex => "Codex",
            Provider::Antigravity => "Antigravity CLI",
        }
    }

    /// What a card says while its sign-in is read from the file because the
    /// keychain refused. Not a failure, so no [`PlanErrorKind`]: the read
    /// works, and this says which of the two sign-ins it is made with and how
    /// to have the keychain asked again.
    #[must_use]
    pub fn keychain_fallback_note(self) -> String {
        format!(
            "keychain didn't share {}'s sign-in — reading its saved file; re-enable to retry",
            self.holder()
        )
    }

    /// The service the request goes to. Transport states name it, because
    /// "couldn't reach Claude Code" would send the operator looking at a local
    /// program that was never asked anything.
    #[must_use]
    pub const fn service(self) -> &'static str {
        match self {
            Provider::Claude => "Anthropic",
            Provider::Codex => "ChatGPT",
            Provider::Antigravity => "Antigravity",
        }
    }
}

/// One subscription's limits, as the service reported them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlanUsage {
    /// The plan's name as the owning program displays it (`"Ultra"`,
    /// `"Enterprise"`, Codex's `"plus"`), or `None` when nothing said. Never
    /// derived from a tier code: Anthropic renamed Max 20x to Ultra on
    /// 2026-10-30 while the tier code still read `default_claude_max_20x`.
    pub plan: Option<String>,
    /// In the order the service presents them: session, then weekly, then any
    /// model-scoped weekly. Empty for an Enterprise seat, which has none.
    pub windows: Vec<PlanWindow>,
    /// A dollar (or other currency) spend against a cap: an Enterprise seat's
    /// budget, or a plan's extra usage past its windows. `None` when the reply
    /// carried no spend.
    pub spend: Option<PlanSpend>,
}

impl PlanUsage {
    /// No limit at all: no window and no spend. That is
    /// [`NO_WINDOWS_MESSAGE`], not an error. A plan name alone is not a
    /// reading.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.windows.is_empty() && self.spend.is_none()
    }
}

/// An amount of money as the service sends it: whole minor units at a stated
/// exponent, so 50000 at exponent 2 is 500.00.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Money {
    /// Non-negative, in minor units.
    pub minor: i64,
    /// Decimal places, 0 to 6.
    pub exponent: u8,
    /// An ISO 4217 code (`"USD"`), or `None` when the reply named none. Never
    /// defaulted: an unnamed currency is shown as a bare amount.
    pub currency: Option<String>,
}

/// A spend against a cap.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanSpend {
    /// What has been spent, or `None` when the reply did not say.
    pub used: Option<Money>,
    /// The cap, or `None` when the reply did not say.
    pub limit: Option<Money>,
    /// The service's own percentage of the cap, finite and non-negative, when
    /// it stated one in a field whose unit is known.
    pub stated_percent: Option<f64>,
    /// Whether spending past the plan's windows is switched on, when stated.
    pub enabled: Option<bool>,
}

/// One limit window.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanWindow {
    /// How long the window is.
    pub span: WindowSpan,
    /// The model a window is scoped to, as the service names it (`"Fable"`), or
    /// `None` for a window covering the whole plan.
    pub scope: Option<String>,
    /// Utilisation as a percentage of the window's allowance. It is finite and
    /// non-negative. It is **not** clamped to 100, because a service reporting
    /// 104% is saying something true.
    pub used_percent: f64,
    /// When the window resets. `None` when the service did not say, or said
    /// something unparseable. It is never defaulted to "now".
    pub resets_at: Option<DateTime<Utc>>,
}

/// A window's length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowSpan {
    /// A stated length in whole minutes. 300 is the 5-hour session and 10080
    /// the week. Codex's one-minute drift is folded onto those two, as orca does.
    Minutes(u32),
    /// The service sent a window without saying how long it is, so all that is
    /// known is its slot.
    Unstated(Slot),
}

/// Codex's two window slots, named as the wire names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Primary,
    Secondary,
}

/// A wire percentage: a finite, non-negative number. Anything else, a
/// negative included, is unknown and never a measured 0%.
pub(crate) fn used_percent(value: Option<&serde_json::Value>) -> Option<f64> {
    value
        .and_then(serde_json::Value::as_f64)
        .filter(|p| p.is_finite() && *p >= 0.0)
}

/// The longest plan name kept. Real ones are a word or two (`"Ultra"`,
/// `"Enterprise"`, `"plus"`); anything longer is not a name.
pub const PLAN_NAME_MAX_CHARS: usize = 40;

/// A plan name as another program wrote it: [`bounded_name`] at
/// [`PLAN_NAME_MAX_CHARS`].
pub(crate) fn plan_name(raw: &str) -> Option<String> {
    bounded_name(raw, PLAN_NAME_MAX_CHARS)
}

/// The rule for every name this crate takes from another program or another
/// machine: trimmed, and `None` when blank, over `max_chars`, or carrying a
/// character that does not show ([`is_invisible`]).
pub(crate) fn bounded_name(raw: &str, max_chars: usize) -> Option<String> {
    let name = raw.trim();
    let ok =
        !name.is_empty() && name.chars().count() <= max_chars && !name.chars().any(is_invisible);
    ok.then(|| name.to_owned())
}

/// A control character, or one that reorders the text around it (bidirectional
/// controls), breaks its line or takes no width. On a card, such a name could
/// pass for another one or rearrange the words beside it.
fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}' // soft hyphen
                | '\u{61c}' // Arabic letter mark
                | '\u{180e}' // Mongolian vowel separator
                | '\u{200b}'..='\u{200f}' // zero-width space and joiners, LRM, RLM
                | '\u{2028}'..='\u{202e}' // line and paragraph separators, bidi embeddings
                | '\u{2060}'..='\u{206f}' // word joiner, bidi isolates
                | '\u{feff}' // zero-width no-break space
                | '\u{e0000}'..='\u{e007f}' // tags
        )
}

/// Opens a file another program writes, to read at most `max` bytes of it.
/// `None` when it is absent, over `max`, cannot be opened, or is not a regular
/// file: opening a FIFO would wait for a writer that may never come.
///
/// A file that grew past `max` since it was measured is cut short there, so it
/// fails to parse rather than being read whole.
pub(crate) fn open_capped(path: &Path, max: u64) -> Option<std::io::Take<std::fs::File>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    Some(std::fs::File::open(path).ok()?.take(max))
}

/// The 5-hour session window, in minutes.
pub const SESSION_MINUTES: u32 = 300;
/// The weekly window, in minutes.
pub const WEEK_MINUTES: u32 = 7 * 24 * 60;

/// A failed read, and whose it was.
#[derive(Debug, thiserror::Error)]
#[error("{} plan usage: {kind}", provider.holder())]
pub struct PlanUsageError {
    pub provider: Provider,
    pub kind: PlanErrorKind,
}

impl PlanUsageError {
    #[must_use]
    pub const fn new(provider: Provider, kind: PlanErrorKind) -> Self {
        PlanUsageError { provider, kind }
    }

    /// How long the service asked us to wait, when it throttled the read.
    #[must_use]
    pub fn retry_after_secs(&self) -> Option<u64> {
        match self.kind {
            PlanErrorKind::RateLimited { retry_after_secs } => retry_after_secs,
            _ => None,
        }
    }

    /// The operator's sentence for this failure, from `crates/fault` wherever
    /// that vocabulary has a word, and the crate's own otherwise.
    ///
    /// Written out arm by arm: a `self.to_string()` fallback is how transport
    /// detail used to reach panel footers (#352).
    #[must_use]
    pub fn user_message(&self) -> String {
        let holder = self.provider.holder();
        let service = self.provider.service();
        match &self.kind {
            // "installed and not signed in" is exactly the case the variant
            // documents, and on this machine nothing else can be told apart:
            // no saved sign-in at any location the program uses.
            PlanErrorKind::NotSignedIn => Fault::ToolUnavailable.message(holder),
            // Not a fault: a login with an API key, or none, has no plan to
            // report on. "Signed in with an API key" would be a guess: a
            // logged-out Claude Code item can still hold other entries.
            PlanErrorKind::NoSubscription => {
                format!("{holder} isn't signed in with a subscription")
            }
            PlanErrorKind::KeychainRefused => {
                format!("keychain didn't share {holder}'s sign-in — re-enable to retry")
            }
            PlanErrorKind::CredentialUnreadable => {
                format!("couldn't read {holder}'s saved sign-in")
            }
            PlanErrorKind::SignInExpired => Fault::SignInExpired.message(holder),
            PlanErrorKind::MissingScope => {
                format!("{holder}'s token can't read usage — sign in with /login")
            }
            PlanErrorKind::RateLimited { .. } => Fault::RateLimited.message(service),
            PlanErrorKind::Http { status } => fault::http_status_message(*status, service),
            PlanErrorKind::Unreachable(_) => Fault::Unreachable.message(service),
            PlanErrorKind::Undecodable(_) => Fault::Undecodable.message(service),
            PlanErrorKind::CliFailed(_) => Fault::Unexpected.message(holder),
            PlanErrorKind::AccountChanged => {
                format!("{holder}'s account could not be confirmed — will read it again")
            }
        }
    }

    /// [`user_message`](Self::user_message) for a read made from the saved file
    /// because the keychain refused. An expired or rejected sign-in is the one
    /// that differs: running the program may renew only the keychain's copy,
    /// so the way out is to have the keychain asked again.
    #[must_use]
    pub fn user_message_reading_the_file(&self) -> String {
        match self.kind {
            PlanErrorKind::SignInExpired => format!(
                "{}'s saved file sign-in has expired — re-enable and allow the keychain",
                self.provider.holder()
            ),
            _ => self.user_message(),
        }
    }

    /// [`user_message`](Self::user_message) for a failure on **another**
    /// machine, read here. A fix that is done at a machine says it is done on
    /// the host, and a refused keychain names the host's own way back: there it
    /// stays parked until that agent restarts, and this app's switch is not it.
    #[must_use]
    pub fn host_message(&self) -> String {
        match &self.kind {
            PlanErrorKind::KeychainRefused => format!(
                "keychain didn't share {}'s sign-in — restart the agent",
                self.provider.holder()
            ),
            // Also what a word this build does not know arrives as
            // (`report::from_wire`). The agent starts neither program, so it
            // must not say that one failed.
            PlanErrorKind::CliFailed(_) => format!(
                "couldn't read {}'s plan limits — details in the agent's log",
                self.provider.holder()
            ),
            PlanErrorKind::NotSignedIn
            | PlanErrorKind::SignInExpired
            | PlanErrorKind::MissingScope => format!("{} on the host", self.user_message()),
            PlanErrorKind::NoSubscription
            | PlanErrorKind::CredentialUnreadable
            | PlanErrorKind::RateLimited { .. }
            | PlanErrorKind::Http { .. }
            | PlanErrorKind::Unreachable(_)
            | PlanErrorKind::Undecodable(_)
            | PlanErrorKind::AccountChanged => self.user_message(),
        }
    }
}

/// What went wrong. Classifies; [`PlanUsageError::user_message`] owns the
/// words.
///
/// No variant carries a token, a response body or a URL. The two `String`s
/// are transport and decode detail for the log, and `reqwest`'s URL is
/// stripped before it becomes one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanErrorKind {
    /// No saved sign-in at any location the owning program uses.
    #[error("no saved sign-in found")]
    NotSignedIn,
    /// A saved sign-in document exists and holds no subscription login: an
    /// API-key user, or a logged-out one. Either way there is no plan.
    #[error("signed in without a subscription")]
    NoSubscription,
    /// macOS keychain access failed — refused at a prompt, timed out, or
    /// denied — and no file fallback held a token. The shell parks the
    /// provider on this one, so a "Deny" is not asked again every poll.
    #[error("the keychain did not answer")]
    KeychainRefused,
    /// The saved sign-in exists and could not be read or parsed.
    #[error("the saved sign-in is unreadable")]
    CredentialUnreadable,
    /// The service answered 401, or 403 for a reason other than scope: the
    /// owner's sign-in expired or was revoked.
    #[error("the sign-in has expired")]
    SignInExpired,
    /// Claude only: a token without the `user:profile` scope, such as one from
    /// `claude setup-token`.
    #[error("the token lacks the usage scope")]
    MissingScope,
    /// HTTP 429. `retry_after_secs` is the service's own `Retry-After`,
    /// capped at a day.
    #[error("rate limited")]
    RateLimited { retry_after_secs: Option<u64> },
    /// Any other non-2xx, including a redirect, which is never followed with a
    /// bearer token.
    #[error("HTTP {status}")]
    Http { status: u16 },
    #[error("unreachable: {0}")]
    Unreachable(String),
    #[error("undecodable: {0}")]
    Undecodable(String),
    /// A CLI-backed reader (`agy`) ran and failed.
    #[error("cli failed: {0}")]
    CliFailed(String),
    /// The sign-in's account was not the same one before and after the
    /// request, or not the one the caller is reading for, so nobody can say
    /// whose the figures are. They are dropped.
    #[error("the account changed during the read")]
    AccountChanged,
}

/// [`PlanErrorKind::code`] of a 429.
pub(crate) const RATE_LIMITED_CODE: &str = "rate-limited";

impl PlanErrorKind {
    /// A name for this failure that is safe to write to the log: a fixed word
    /// per variant, never the `Unreachable` / `Undecodable` detail (which can
    /// carry transport text) and never a header, a URL or a token. `Http`
    /// carries its status code (a `u16` from a fixed field, not server text),
    /// so a 401 turning into a 503 is a different kind.
    #[must_use]
    pub fn code(&self) -> String {
        let word = match self {
            PlanErrorKind::NotSignedIn => "not-signed-in",
            PlanErrorKind::NoSubscription => "no-subscription",
            PlanErrorKind::KeychainRefused => "keychain-refused",
            PlanErrorKind::CredentialUnreadable => "credential-unreadable",
            PlanErrorKind::SignInExpired => "sign-in-expired",
            PlanErrorKind::MissingScope => "missing-scope",
            PlanErrorKind::RateLimited { .. } => RATE_LIMITED_CODE,
            PlanErrorKind::Http { status } => return format!("http-status {status}"),
            PlanErrorKind::Unreachable(_) => "unreachable",
            PlanErrorKind::Undecodable(_) => "undecodable",
            PlanErrorKind::CliFailed(_) => "cli-failed",
            PlanErrorKind::AccountChanged => "account-changed",
        };
        word.to_owned()
    }

    /// The kind a [`code`](Self::code) names, or `None` for a word this build
    /// does not know. A code carries no detail, so a detail string comes back
    /// empty and a throttled read without its wait.
    #[must_use]
    pub fn from_code(code: &str) -> Option<Self> {
        if let Some(status) = code.strip_prefix("http-status ") {
            let kind = PlanErrorKind::Http {
                status: status.parse().ok()?,
            };
            // `parse` takes `+503`, which `code` never writes.
            return (kind.code() == code).then_some(kind);
        }
        Some(match code {
            "not-signed-in" => PlanErrorKind::NotSignedIn,
            "no-subscription" => PlanErrorKind::NoSubscription,
            "keychain-refused" => PlanErrorKind::KeychainRefused,
            "credential-unreadable" => PlanErrorKind::CredentialUnreadable,
            "sign-in-expired" => PlanErrorKind::SignInExpired,
            "missing-scope" => PlanErrorKind::MissingScope,
            RATE_LIMITED_CODE => PlanErrorKind::RateLimited {
                retry_after_secs: None,
            },
            "unreachable" => PlanErrorKind::Unreachable(String::new()),
            "undecodable" => PlanErrorKind::Undecodable(String::new()),
            "cli-failed" => PlanErrorKind::CliFailed(String::new()),
            "account-changed" => PlanErrorKind::AccountChanged,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(provider: Provider, kind: PlanErrorKind) -> String {
        PlanUsageError::new(provider, kind).user_message()
    }

    /// Credential states name the program, transport states the service.
    #[test]
    fn each_failure_names_the_party_that_can_fix_it() {
        assert_eq!(
            message(Provider::Claude, PlanErrorKind::NotSignedIn),
            "Claude Code not found — install it and sign in"
        );
        assert_eq!(
            message(Provider::Codex, PlanErrorKind::SignInExpired),
            "Codex's sign-in has expired — run it to refresh"
        );
        assert_eq!(
            message(Provider::Claude, PlanErrorKind::Unreachable("x".into())),
            "couldn't reach Anthropic"
        );
        assert_eq!(
            message(
                Provider::Codex,
                PlanErrorKind::RateLimited {
                    retry_after_secs: Some(60)
                }
            ),
            "ChatGPT is rate-limiting this read"
        );
        assert_eq!(
            message(Provider::Claude, PlanErrorKind::Http { status: 503 }),
            "Anthropic is failing on its side (HTTP 503)"
        );
        assert_eq!(
            message(Provider::Codex, PlanErrorKind::Undecodable("x".into())),
            "couldn't read ChatGPT's response"
        );
        assert_eq!(
            message(Provider::Claude, PlanErrorKind::AccountChanged),
            "Claude Code's account could not be confirmed — will read it again"
        );
    }

    /// An expired sign-in is its own state: never "unreachable", and never
    /// "update it in Settings", because Settings holds no copy of it.
    #[test]
    fn an_expired_sign_in_never_reads_as_a_network_or_settings_problem() {
        for provider in Provider::ALL {
            let expired = message(provider, PlanErrorKind::SignInExpired);
            assert_ne!(
                expired,
                message(provider, PlanErrorKind::Unreachable(String::new()))
            );
            assert!(!expired.contains("Settings"), "{expired}");
        }
    }

    /// The kinds whose code says everything: no detail string, no status.
    fn all_kinds_without_detail() -> Vec<PlanErrorKind> {
        // A new variant stops compiling here, so it cannot miss the list below.
        match PlanErrorKind::NotSignedIn {
            PlanErrorKind::NotSignedIn
            | PlanErrorKind::NoSubscription
            | PlanErrorKind::KeychainRefused
            | PlanErrorKind::CredentialUnreadable
            | PlanErrorKind::SignInExpired
            | PlanErrorKind::MissingScope
            | PlanErrorKind::AccountChanged
            | PlanErrorKind::RateLimited { .. }
            | PlanErrorKind::Http { .. }
            | PlanErrorKind::Unreachable(_)
            | PlanErrorKind::Undecodable(_)
            | PlanErrorKind::CliFailed(_) => {}
        }
        vec![
            PlanErrorKind::NotSignedIn,
            PlanErrorKind::NoSubscription,
            PlanErrorKind::KeychainRefused,
            PlanErrorKind::CredentialUnreadable,
            PlanErrorKind::SignInExpired,
            PlanErrorKind::MissingScope,
            PlanErrorKind::AccountChanged,
            PlanErrorKind::RateLimited {
                retry_after_secs: None,
            },
        ]
    }

    #[test]
    fn every_code_round_trips() {
        for kind in all_kinds_without_detail() {
            assert_eq!(PlanErrorKind::from_code(&kind.code()), Some(kind));
        }
        assert_eq!(
            PlanErrorKind::from_code("http-status 503"),
            Some(PlanErrorKind::Http { status: 503 })
        );
        // Detail is never in a code, so it comes back empty.
        for (with, without) in [
            (
                PlanErrorKind::Unreachable("x".into()),
                PlanErrorKind::Unreachable(String::new()),
            ),
            (
                PlanErrorKind::Undecodable("x".into()),
                PlanErrorKind::Undecodable(String::new()),
            ),
            (
                PlanErrorKind::CliFailed("x".into()),
                PlanErrorKind::CliFailed(String::new()),
            ),
        ] {
            assert_eq!(PlanErrorKind::from_code(&with.code()), Some(without));
        }
        for unknown in [
            "something-new",
            "",
            "http-status",
            "http-status x",
            "http-status +503",
            "http-status 70000",
        ] {
            assert_eq!(PlanErrorKind::from_code(unknown), None, "{unknown:?}");
        }
    }

    /// Every sentence fits a panel header, carries no URL and no detail, and
    /// no two of them read alike.
    #[test]
    fn every_sentence_is_short_distinct_and_detail_free() {
        for provider in Provider::ALL {
            let sentences: Vec<String> = every_kind()
                .into_iter()
                .map(|kind| message(provider, kind))
                .collect();
            assert_short_distinct_and_detail_free(&sentences);
        }
    }

    /// Every kind once, with detail that must not reach a sentence.
    fn every_kind() -> Vec<PlanErrorKind> {
        let mut kinds = all_kinds_without_detail();
        kinds.extend([
            PlanErrorKind::Http { status: 400 },
            PlanErrorKind::Unreachable("https://secret.example/?token=abc".into()),
            PlanErrorKind::Undecodable("expected value at line 1".into()),
            PlanErrorKind::CliFailed("exit 1".into()),
        ]);
        kinds
    }

    fn assert_short_distinct_and_detail_free(sentences: &[String]) {
        for s in sentences {
            assert!(s.chars().count() <= 72, "{s}");
            for forbidden in ["://", "token=", "line 1"] {
                assert!(!s.contains(forbidden), "{s}");
            }
        }
        for (i, a) in sentences.iter().enumerate() {
            for b in &sentences[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    fn host_message(provider: Provider, kind: PlanErrorKind) -> String {
        PlanUsageError::new(provider, kind).host_message()
    }

    /// A host's failure is read on another machine, so a fix says where it is
    /// done, and none names a switch or a log of this app's.
    #[test]
    fn a_hosts_failure_names_a_fix_on_the_host() {
        let claude = |kind| host_message(Provider::Claude, kind);
        assert_eq!(
            claude(PlanErrorKind::NotSignedIn),
            "Claude Code not found — install it and sign in on the host"
        );
        assert_eq!(
            claude(PlanErrorKind::SignInExpired),
            "Claude Code's sign-in has expired — run it to refresh on the host"
        );
        assert_eq!(
            claude(PlanErrorKind::MissingScope),
            "Claude Code's token can't read usage — sign in with /login on the host"
        );
        assert_eq!(
            claude(PlanErrorKind::CliFailed(String::new())),
            "couldn't read Claude Code's plan limits — details in the agent's log",
            "the agent never starts it, so it did not fail"
        );
        assert_eq!(
            claude(PlanErrorKind::KeychainRefused),
            "keychain didn't share Claude Code's sign-in — restart the agent"
        );
        // Nothing to do, or nothing that depends on where: the same words.
        for kind in [
            PlanErrorKind::NoSubscription,
            PlanErrorKind::CredentialUnreadable,
            PlanErrorKind::AccountChanged,
            PlanErrorKind::RateLimited {
                retry_after_secs: None,
            },
            PlanErrorKind::Http { status: 503 },
            PlanErrorKind::Unreachable(String::new()),
            PlanErrorKind::Undecodable(String::new()),
        ] {
            assert_eq!(claude(kind.clone()), message(Provider::Claude, kind));
        }
    }

    /// [`every_sentence_is_short_distinct_and_detail_free`]'s rules, for the
    /// two providers a host reports.
    #[test]
    fn every_host_sentence_is_short_distinct_and_detail_free() {
        for provider in [Provider::Claude, Provider::Codex] {
            let sentences: Vec<String> = every_kind()
                .into_iter()
                .map(|kind| host_message(provider, kind))
                .collect();
            assert_short_distinct_and_detail_free(&sentences);
            for s in &sentences {
                assert!(!s.contains("re-enable") && !s.contains("Settings"), "{s}");
            }
        }
    }

    #[test]
    fn a_name_is_trimmed_bounded_and_holds_nothing_invisible() {
        assert_eq!(bounded_name("  Ultra ", 5).as_deref(), Some("Ultra"));
        assert_eq!(bounded_name("Größe 5", 7).as_deref(), Some("Größe 5"));
        assert_eq!(bounded_name("Ultras", 5), None);
        assert_eq!(bounded_name("   ", 5), None);
        for hidden in [
            '\n',
            '\u{7f}',
            '\u{85}',
            '\u{ad}',
            '\u{61c}',
            '\u{200b}',
            '\u{200d}',
            '\u{200e}',
            '\u{200f}',
            '\u{2028}',
            '\u{202a}',
            '\u{202e}',
            '\u{2060}',
            '\u{2066}',
            '\u{2069}',
            '\u{feff}',
            '\u{e0041}',
        ] {
            assert_eq!(bounded_name(&format!("a{hidden}b"), 40), None, "{hidden:?}");
        }
    }

    #[test]
    fn only_a_throttled_read_carries_a_retry_after() {
        let throttled = PlanUsageError::new(
            Provider::Claude,
            PlanErrorKind::RateLimited {
                retry_after_secs: Some(90),
            },
        );
        assert_eq!(throttled.retry_after_secs(), Some(90));
        let expired = PlanUsageError::new(Provider::Claude, PlanErrorKind::SignInExpired);
        assert_eq!(expired.retry_after_secs(), None);
    }

    #[test]
    fn provider_ids_are_unique_and_round_trip_over_all() {
        let mut seen = std::collections::BTreeSet::new();
        for provider in Provider::ALL {
            let id = provider.id();
            assert!(seen.insert(id), "duplicate provider id {id}");
            assert_eq!(Provider::from_id(id), Some(provider));
        }
        assert_eq!(Provider::from_id("unknown"), None);
    }

    /// With the keychain refused, running the program may renew only the copy
    /// that is not read, so the expired file sign-in names the way back to the
    /// keychain. Every other failure keeps its own words.
    #[test]
    fn an_expired_file_sign_in_after_a_refusal_says_how_to_reach_the_keychain() {
        let failed = |kind| PlanUsageError::new(Provider::Claude, kind);
        assert_eq!(
            failed(PlanErrorKind::SignInExpired).user_message_reading_the_file(),
            "Claude Code's saved file sign-in has expired — re-enable and allow the keychain"
        );
        for kind in [
            PlanErrorKind::KeychainRefused,
            PlanErrorKind::MissingScope,
            PlanErrorKind::Http { status: 503 },
        ] {
            let error = failed(kind);
            assert_eq!(error.user_message_reading_the_file(), error.user_message());
        }
    }
}
