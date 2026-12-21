//! One read of a plan **together with the account it belongs to**.
//!
//! A reading says nothing about whose it is, and the sign-in it was made with
//! can be swapped while the request is out. So [`read`] takes the account's
//! one-way fingerprint ([`crate::identity`]) before and after the request, and
//! a reading whose two differ is [`PlanErrorKind::AccountChanged`], never a
//! figure put on the wrong account.
//!
//! [`Machine`] is every file and keychain access that takes. [`ThisMachine`] is
//! the real one, and **no test uses it**; [`FilesUnder`] is the same file
//! readers under a directory of the test's own, with no keychain.
//!
//! Nothing here decides *whether* to read: the caller's opt-in comes first.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::identity::Fingerprint;
use crate::keychain::KeychainRefusal;
use crate::{claude, codex, AccessToken, PlanErrorKind, PlanUsage, PlanUsageError, Provider};

/// How many times a profile that does not parse is read before it counts as
/// unreadable: Claude Code rewrites the file often, and a read can land in the
/// middle of one.
const PROFILE_TRIES: u32 = 3;

/// The wait between two of them.
const PROFILE_PAUSE: Duration = Duration::from_millis(50);

/// A reading, and the subscription it belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct Identified {
    pub usage: PlanUsage,
    /// `None` when the machine names no account for it.
    pub fingerprint: Option<Fingerprint>,
}

/// Every file and keychain access a read makes. A fake replaces all of it in
/// tests. The calls block, the profile's retry sleeps and the keychain can wait
/// on a prompt, so an async caller makes them on the blocking pool, as [`read`]
/// does.
pub trait Machine: Send + Sync + 'static {
    /// Claude Code's access token. A keychain refusal is recorded in
    /// `refusal`, and one already there leaves the keychain unasked
    /// ([`claude::read_token_remembering`]).
    ///
    /// # Errors
    /// See [`claude::read_token`].
    fn claude_token(&self, refusal: &KeychainRefusal) -> Result<AccessToken, PlanErrorKind>;
    /// The plan's name and fingerprint from Claude Code's profile.
    fn claude_profile(&self) -> Option<claude::Profile>;
    /// Codex's ChatGPT login.
    ///
    /// # Errors
    /// See [`codex::read_login`].
    fn codex_login(&self) -> Result<codex::Login, PlanErrorKind>;
    /// The fingerprint of that login's account.
    fn codex_fingerprint(&self) -> Option<Fingerprint>;
}

/// The files a read opens, wherever they are. Both machines below read them
/// through this, so a test over [`FilesUnder`] runs what production runs.
struct Files {
    claude_profile: Option<PathBuf>,
    codex_auth: Option<PathBuf>,
}

impl Files {
    fn at(home: Option<&Path>, codex_home: Option<&Path>) -> Self {
        Files {
            claude_profile: home.map(claude::profile_file),
            codex_auth: codex::auth_file(codex_home, home),
        }
    }

    fn this_machine() -> Self {
        let codex_home = std::env::var_os("CODEX_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        Files::at(dirs::home_dir().as_deref(), codex_home.as_deref())
    }

    fn claude_profile(&self) -> Option<claude::Profile> {
        settled_profile(self.claude_profile.as_deref()?, std::thread::sleep)
    }

    fn codex_login(&self) -> Result<codex::Login, PlanErrorKind> {
        codex::read_login(self.codex_auth.as_deref())
    }

    fn codex_fingerprint(&self) -> Option<Fingerprint> {
        settled_fingerprint(self.codex_auth.as_deref(), std::thread::sleep)
    }
}

/// The profile at `path`, read again after a `pause` while it is there and does
/// not parse. A file that is absent or past the size cap is not waited on.
fn settled_profile(path: &Path, pause: impl FnMut(Duration)) -> Option<claude::Profile> {
    settled(
        || claude::try_read_profile(path),
        |e| *e == claude::ProfileError::Unparsed,
        pause,
    )
}

/// Codex's account, read again after a `pause` while `auth.json` is there and
/// does not parse. A file that is absent, unreadable, or whole and naming no
/// account is not waited on.
fn settled_fingerprint(path: Option<&Path>, pause: impl FnMut(Duration)) -> Option<Fingerprint> {
    settled(
        || codex::try_read_fingerprint(path),
        |e| *e == codex::TokensError::Unparsed,
        pause,
    )
    .flatten()
}

/// `read` up to [`PROFILE_TRIES`] times, with a `pause` before each repeat, and
/// only while it fails in a way `retry` calls half-written.
fn settled<T, E>(
    mut read: impl FnMut() -> Result<T, E>,
    retry: impl Fn(&E) -> bool,
    mut pause: impl FnMut(Duration),
) -> Option<T> {
    for _ in 1..PROFILE_TRIES {
        match read() {
            Err(e) if retry(&e) => pause(PROFILE_PAUSE),
            settled => return settled.ok(),
        }
    }
    read().ok()
}

/// The machine this process runs on: the real home directory and, on a Mac,
/// the real keychain. The one production entry point.
pub struct ThisMachine;

impl Machine for ThisMachine {
    fn claude_token(&self, refusal: &KeychainRefusal) -> Result<AccessToken, PlanErrorKind> {
        claude::read_this_machine(refusal)
    }
    fn claude_profile(&self) -> Option<claude::Profile> {
        Files::this_machine().claude_profile()
    }
    fn codex_login(&self) -> Result<codex::Login, PlanErrorKind> {
        Files::this_machine().codex_login()
    }
    fn codex_fingerprint(&self) -> Option<Fingerprint> {
        Files::this_machine().codex_fingerprint()
    }
}

/// The credential files under one home directory and no keychain, for tests
/// outside this crate.
pub struct FilesUnder(pub PathBuf);

impl Machine for FilesUnder {
    fn claude_token(&self, _: &KeychainRefusal) -> Result<AccessToken, PlanErrorKind> {
        claude::read_token(None, Some(&claude::credentials_file(&self.0)))
    }
    fn claude_profile(&self) -> Option<claude::Profile> {
        Files::at(Some(&self.0), None).claude_profile()
    }
    fn codex_login(&self) -> Result<codex::Login, PlanErrorKind> {
        Files::at(Some(&self.0), None).codex_login()
    }
    fn codex_fingerprint(&self) -> Option<Fingerprint> {
        Files::at(Some(&self.0), None).codex_fingerprint()
    }
}

/// The two services. The default is production.
#[derive(Default)]
pub struct Clients {
    pub claude: claude::Client,
    pub codex: codex::Client,
}

/// Which subscription `provider` is signed in to on `machine`, without reading
/// a sign-in's token or sending anything. `None` when nothing names it, and
/// always for Antigravity, whose CLI keeps its sign-in to itself.
///
/// Blocks: see [`Machine`].
pub fn identity_of<M: Machine>(machine: &M, provider: Provider) -> Option<Fingerprint> {
    match provider {
        Provider::Claude => machine.claude_profile()?.fingerprint,
        Provider::Codex => machine.codex_fingerprint(),
        Provider::Antigravity => None,
    }
}

/// Asks `machine` on the blocking pool. A reader that panicked is an unreadable
/// sign-in; the panic's payload is dropped unformatted.
async fn ask<M: Machine, T: Send + 'static>(
    machine: &Arc<M>,
    question: impl FnOnce(&M) -> T + Send + 'static,
) -> Result<T, PlanErrorKind> {
    let machine = Arc::clone(machine);
    tokio::task::spawn_blocking(move || question(&machine))
        .await
        .map_err(|_| PlanErrorKind::CredentialUnreadable)
}

/// The one fingerprint a reading taken between `before` and `after` belongs to.
fn unchanged(
    before: Option<Fingerprint>,
    after: Option<Fingerprint>,
) -> Result<Option<Fingerprint>, PlanErrorKind> {
    if before == after {
        Ok(after)
    } else {
        Err(PlanErrorKind::AccountChanged)
    }
}

/// One read of `provider`'s plan: its figures, its name and whose they are. The
/// sign-in's token goes into the one request and is dropped with it.
///
/// Antigravity's reader is not this one ([`crate::antigravity`]), so it is
/// [`PlanErrorKind::NotSignedIn`] here.
///
/// # Errors
/// [`PlanErrorKind::AccountChanged`] when the account differed before and after
/// the request, or was named on only one side of it; otherwise whatever reading
/// the sign-in or making the request gave.
pub async fn read<M: Machine>(
    machine: Arc<M>,
    clients: &Clients,
    provider: Provider,
    refusal: KeychainRefusal,
    now: DateTime<Utc>,
) -> Result<Identified, PlanUsageError> {
    let fail = |kind| PlanUsageError::new(provider, kind);
    match provider {
        Provider::Claude => {
            let before = ask(&machine, |m| identity_of(m, Provider::Claude))
                .await
                .map_err(fail)?;
            let token = ask(&machine, move |m| m.claude_token(&refusal))
                .await
                .and_then(|token| token)
                .map_err(fail)?;
            let mut usage = clients.claude.usage(&token, now).await?;
            let profile = ask(&machine, M::claude_profile).await.map_err(fail)?;
            let after = profile.as_ref().and_then(|profile| profile.fingerprint);
            let fingerprint = unchanged(before, after).map_err(fail)?;
            // The plan's name is not in the reply.
            usage.plan = profile.and_then(|profile| profile.plan_name);
            Ok(Identified { usage, fingerprint })
        }
        Provider::Codex => {
            let before = ask(&machine, M::codex_fingerprint).await.map_err(fail)?;
            let login = ask(&machine, M::codex_login)
                .await
                .and_then(|login| login)
                .map_err(fail)?;
            let usage = clients.codex.usage(&login, now).await?;
            let after = ask(&machine, M::codex_fingerprint).await.map_err(fail)?;
            let fingerprint = unchanged(before, after).map_err(fail)?;
            Ok(Identified { usage, fingerprint })
        }
        Provider::Antigravity => Err(fail(PlanErrorKind::NotSignedIn)),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use std::time::Instant;

    use wiremock::{matchers, Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::account::Account;

    const CLAUDE_USAGE: &str = include_str!("../tests/fixtures/claude_usage.json");
    const CODEX_USAGE: &str = include_str!("../tests/fixtures/codex_usage.json");

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_792_843_200, 0).unwrap()
    }

    fn print(provider: Provider, account: &str) -> Fingerprint {
        crate::identity::fingerprint(provider, [account, "org-1"]).unwrap()
    }

    /// A machine whose profile and Codex identity answer from a script, one
    /// entry per call, and whose sign-ins are always there.
    #[derive(Default)]
    struct Scripted {
        profiles: Mutex<VecDeque<Option<claude::Profile>>>,
        codex: Mutex<VecDeque<Option<Fingerprint>>>,
        signed_out: bool,
    }

    impl Scripted {
        fn claude(accounts: [Option<&str>; 2]) -> Arc<Self> {
            Arc::new(Scripted {
                profiles: Mutex::new(
                    accounts
                        .into_iter()
                        .map(|account| {
                            account.map(|account| claude::Profile {
                                plan_name: Some("Ultra".into()),
                                fingerprint: Some(print(Provider::Claude, account)),
                            })
                        })
                        .collect(),
                ),
                ..Scripted::default()
            })
        }

        fn codex(accounts: [Option<&str>; 2]) -> Arc<Self> {
            Arc::new(Scripted {
                codex: Mutex::new(
                    accounts
                        .into_iter()
                        .map(|account| account.map(|account| print(Provider::Codex, account)))
                        .collect(),
                ),
                ..Scripted::default()
            })
        }
    }

    impl Machine for Scripted {
        fn claude_token(&self, _: &KeychainRefusal) -> Result<AccessToken, PlanErrorKind> {
            if self.signed_out {
                return Err(PlanErrorKind::NotSignedIn);
            }
            Ok(AccessToken::new("tok-1").unwrap())
        }
        fn claude_profile(&self) -> Option<claude::Profile> {
            let mut script = self.profiles.lock().unwrap();
            script.pop_front().expect("a scripted profile")
        }
        fn codex_login(&self) -> Result<codex::Login, PlanErrorKind> {
            let home = tempfile::tempdir().unwrap();
            write_codex(home.path(), "acct-1", "user-1");
            FilesUnder(home.path().to_path_buf()).codex_login()
        }
        fn codex_fingerprint(&self) -> Option<Fingerprint> {
            let mut script = self.codex.lock().unwrap();
            script.pop_front().expect("a scripted fingerprint")
        }
    }

    /// A machine nothing may ask anything of.
    struct Untouchable;

    impl Machine for Untouchable {
        fn claude_token(&self, _: &KeychainRefusal) -> Result<AccessToken, PlanErrorKind> {
            panic!("the sign-in was read")
        }
        fn claude_profile(&self) -> Option<claude::Profile> {
            panic!("the profile was read")
        }
        fn codex_login(&self) -> Result<codex::Login, PlanErrorKind> {
            panic!("the sign-in was read")
        }
        fn codex_fingerprint(&self) -> Option<Fingerprint> {
            panic!("the identity was read")
        }
    }

    fn write_claude(home: &Path, account: &str) {
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(
            claude::credentials_file(home),
            r#"{"claudeAiOauth":{"accessToken":"tok-1"}}"#,
        )
        .unwrap();
        std::fs::write(claude::profile_file(home), profile_text(account)).unwrap();
    }

    fn profile_text(account: &str) -> String {
        format!(
            r#"{{"oauthAccount":{{"planDisplayName":"Ultra","accountUuid":"{account}","organizationUuid":"org-1"}}}}"#
        )
    }

    fn auth_text(account: &str, user: &str) -> String {
        use base64::Engine as _;
        let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!(
            r#"{{"https://api.openai.com/auth":{{"chatgpt_user_id":"{user}"}}}}"#
        ));
        format!(
            r#"{{"tokens":{{"access_token":"tok-1","account_id":"{account}","id_token":"h.{claims}.s"}}}}"#
        )
    }

    fn write_codex(home: &Path, account: &str, user: &str) {
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::write(
            home.join(".codex").join("auth.json"),
            auth_text(account, user),
        )
        .unwrap();
    }

    /// Both endpoints, answering with the fixtures.
    async fn service() -> MockServer {
        let server = MockServer::start().await;
        for (path, body) in [
            ("/api/oauth/usage", CLAUDE_USAGE),
            ("/backend-api/wham/usage", CODEX_USAGE),
        ] {
            Mock::given(matchers::method("GET"))
                .and(matchers::path(path))
                .respond_with(ResponseTemplate::new(200).set_body_raw(body, "application/json"))
                .mount(&server)
                .await;
        }
        server
    }

    fn clients_at(server: &MockServer) -> Clients {
        Clients {
            claude: claude::Client::with_base_url(&server.uri()),
            codex: codex::Client::with_base_url(&server.uri()),
        }
    }

    async fn requests(server: &MockServer) -> usize {
        server.received_requests().await.unwrap().len()
    }

    /// Negative control: return the reading without comparing the two
    /// fingerprints and every one of these is an `Ok`.
    #[tokio::test]
    async fn an_account_switched_mid_read_is_discarded() {
        let server = service().await;
        // Switched, signed in during the read, and signed out during it.
        for (case, accounts) in [
            ("switched", [Some("acct-1"), Some("acct-2")]),
            ("signed in", [None, Some("acct-1")]),
            ("signed out", [Some("acct-1"), None]),
        ] {
            for (machine, provider) in [
                (Scripted::claude(accounts), Provider::Claude),
                (Scripted::codex(accounts), Provider::Codex),
            ] {
                let error = read(
                    machine,
                    &clients_at(&server),
                    provider,
                    KeychainRefusal::default(),
                    now(),
                )
                .await
                .unwrap_err();
                assert_eq!(error.provider, provider);
                assert_eq!(error.kind, PlanErrorKind::AccountChanged, "{case}");
            }
        }
    }

    /// Both readers end to end, over real files: the figures, the name and the
    /// account they belong to.
    #[tokio::test]
    async fn a_reading_carries_its_plan_name_and_fingerprint() {
        let server = service().await;
        let home = tempfile::tempdir().unwrap();
        write_claude(home.path(), "acct-1");
        write_codex(home.path(), "acct-1", "user-1");
        let machine = Arc::new(FilesUnder(home.path().to_path_buf()));
        let clients = clients_at(&server);

        let claude = read(
            Arc::clone(&machine),
            &clients,
            Provider::Claude,
            KeychainRefusal::default(),
            now(),
        )
        .await
        .unwrap();
        assert_eq!(claude.usage.plan.as_deref(), Some("Ultra"));
        assert_eq!(claude.usage.windows.len(), 3);
        assert_eq!(
            claude.fingerprint,
            Some(print(Provider::Claude, "acct-1")),
            "the account in the profile"
        );
        assert_eq!(
            identity_of(&*machine, Provider::Claude),
            claude.fingerprint,
            "asked alone, it is the same one"
        );

        let codex = read(
            Arc::clone(&machine),
            &clients,
            Provider::Codex,
            KeychainRefusal::default(),
            now(),
        )
        .await
        .unwrap();
        assert_eq!(codex.usage.plan.as_deref(), Some("plus"));
        assert_eq!(
            codex.fingerprint,
            crate::identity::fingerprint(Provider::Codex, ["acct-1", "user-1"])
        );
        assert_eq!(identity_of(&*machine, Provider::Codex), codex.fingerprint);
    }

    /// No identity either side of the request is a reading with none, not a
    /// failure.
    #[tokio::test]
    async fn a_machine_that_names_no_account_still_gives_a_reading() {
        let server = service().await;
        for (machine, provider) in [
            (Scripted::claude([None, None]), Provider::Claude),
            (Scripted::codex([None, None]), Provider::Codex),
        ] {
            let reading = read(
                machine,
                &clients_at(&server),
                provider,
                KeychainRefusal::default(),
                now(),
            )
            .await
            .unwrap();
            assert_eq!(reading.fingerprint, None);
            assert!(!reading.usage.is_empty());
        }
    }

    #[tokio::test]
    async fn without_a_sign_in_nothing_is_sent() {
        let server = service().await;
        let machine = Arc::new(Scripted {
            profiles: Mutex::new([None, None].into()),
            signed_out: true,
            ..Scripted::default()
        });
        let error = read(
            machine,
            &clients_at(&server),
            Provider::Claude,
            KeychainRefusal::default(),
            now(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind, PlanErrorKind::NotSignedIn);
        assert_eq!(requests(&server).await, 0);
    }

    /// A panic in the reader is the state it always was, and its payload is
    /// dropped with it.
    #[tokio::test]
    async fn a_reader_that_panics_is_an_unreadable_sign_in() {
        let server = service().await;
        for provider in [Provider::Claude, Provider::Codex] {
            let error = read(
                Arc::new(Untouchable),
                &clients_at(&server),
                provider,
                KeychainRefusal::default(),
                now(),
            )
            .await
            .unwrap_err();
            assert_eq!(error.kind, PlanErrorKind::CredentialUnreadable);
        }
        assert_eq!(requests(&server).await, 0);
    }

    /// Antigravity's sign-in is its own CLI's, so there is none to read here.
    #[tokio::test]
    async fn antigravity_has_no_sign_in_and_no_identity_to_read() {
        let server = service().await;
        let error = read(
            Arc::new(Untouchable),
            &clients_at(&server),
            Provider::Antigravity,
            KeychainRefusal::default(),
            now(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind, PlanErrorKind::NotSignedIn);
        assert_eq!(identity_of(&Untouchable, Provider::Antigravity), None);
    }

    /// Claude Code rewrites its profile in place. The pauses are counted rather
    /// than slept, so the file completes 60 ms in however slow the machine is.
    #[test]
    fn a_half_written_profile_is_read_again() {
        let home = tempfile::tempdir().unwrap();
        let path = claude::profile_file(home.path());
        let whole = profile_text("acct-1");
        std::fs::write(&path, &whole[..whole.len() / 2]).unwrap();
        let mut waited = Duration::ZERO;
        let profile = settled_profile(&path, |pause| {
            waited += pause;
            if waited >= Duration::from_millis(60) {
                std::fs::write(&path, &whole).unwrap();
            }
        });
        assert_eq!(
            profile.and_then(|p| p.fingerprint),
            Some(print(Provider::Claude, "acct-1"))
        );
        assert_eq!(waited, Duration::from_millis(100), "the third try");
    }

    /// Codex rewrites `auth.json` in place too: a read in the middle is not an
    /// account change.
    #[test]
    fn a_half_written_auth_file_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        let whole = auth_text("acct-1", "user-1");
        std::fs::write(&path, &whole[..whole.len() / 2]).unwrap();
        let mut waited = Duration::ZERO;
        let found = settled_fingerprint(Some(&path), |pause| {
            waited += pause;
            if waited >= Duration::from_millis(60) {
                std::fs::write(&path, &whole).unwrap();
            }
        });
        assert!(found.is_some());
        assert_eq!(waited, Duration::from_millis(100), "the third try");
    }

    #[test]
    fn only_an_auth_file_that_does_not_parse_is_waited_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        let pauses = AtomicUsize::new(0);
        let pause = |_| {
            pauses.fetch_add(1, Ordering::SeqCst);
        };
        assert_eq!(settled_fingerprint(Some(&path), pause), None, "no file");
        assert_eq!(settled_fingerprint(None, pause), None, "no path");
        // Whole, and naming no account: there is nothing to wait for.
        std::fs::write(&path, "{}").unwrap();
        assert_eq!(settled_fingerprint(Some(&path), pause), None);
        assert_eq!(pauses.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn only_a_profile_that_does_not_parse_is_waited_on() {
        let home = tempfile::tempdir().unwrap();
        let path = claude::profile_file(home.path());
        let pauses = AtomicUsize::new(0);
        let pause = |_| {
            pauses.fetch_add(1, Ordering::SeqCst);
        };
        assert_eq!(settled_profile(&path, pause), None, "there is no file");
        // Whole, and naming no account: there is nothing to wait for.
        std::fs::write(&path, "{}").unwrap();
        assert!(settled_profile(&path, pause).is_some());
        assert_eq!(pauses.load(Ordering::SeqCst), 0);
    }

    /// The real pause, through the path production takes. A lower bound only,
    /// so a slow machine cannot fail it.
    #[test]
    fn a_profile_that_stays_broken_is_given_up_on_after_three_tries() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(claude::profile_file(home.path()), "{\"oauth").unwrap();
        let started = Instant::now();
        assert_eq!(FilesUnder(home.path().to_path_buf()).claude_profile(), None);
        assert!(started.elapsed() >= Duration::from_millis(100));
    }

    // ---- a refused keychain beside a sign-in in the file (#953) -----------

    /// A keychain that refuses every read, and counts them.
    #[derive(Default)]
    struct Refuses(AtomicUsize);

    impl crate::keychain::KeychainReader for Refuses {
        fn generic_password(
            &self,
            _: &str,
            _: Option<&str>,
        ) -> Result<Option<crate::secret::SecretText>, crate::keychain::KeychainError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(crate::keychain::KeychainError::TimedOut)
        }
    }

    /// A Mac: the refusing keychain beside the files of a temp home, read by
    /// the function [`claude::read_this_machine`] uses.
    struct Mac {
        files: FilesUnder,
        keychain: Refuses,
    }

    impl Mac {
        fn over(home: &Path) -> Arc<Self> {
            Arc::new(Mac {
                files: FilesUnder(home.to_path_buf()),
                keychain: Refuses::default(),
            })
        }

        fn asked(&self) -> usize {
            self.keychain.0.load(Ordering::SeqCst)
        }
    }

    impl Machine for Mac {
        fn claude_token(&self, refusal: &KeychainRefusal) -> Result<AccessToken, PlanErrorKind> {
            claude::read_token_remembering(
                Some((&self.keychain, "me")),
                Some(&claude::credentials_file(&self.files.0)),
                refusal,
            )
        }
        fn claude_profile(&self) -> Option<claude::Profile> {
            self.files.claude_profile()
        }
        fn codex_login(&self) -> Result<codex::Login, PlanErrorKind> {
            self.files.codex_login()
        }
        fn codex_fingerprint(&self) -> Option<Fingerprint> {
            self.files.codex_fingerprint()
        }
    }

    /// One whole pass, as the app and the agent make it.
    async fn pass(
        account: &mut Account,
        mac: &Arc<Mac>,
        server: &MockServer,
    ) -> (Result<PlanUsage, PlanUsageError>, Vec<String>) {
        let poller = account.poller_mut();
        let (generation, refusal) = (poller.begin(0), poller.keychain_refusal());
        let outcome = read(
            Arc::clone(mac),
            &clients_at(server),
            Provider::Claude,
            refusal,
            now(),
        )
        .await;
        let settled = account
            .settle(generation, Provider::Claude, "claude-plan", outcome, 0, 900)
            .expect("the generation is current");
        (settled.result, settled.lines)
    }

    /// Negative control: make `KeychainRefusal::record` do nothing and the
    /// keychain is asked twice.
    #[tokio::test]
    async fn a_refused_keychain_is_not_asked_again_while_the_file_is_read() {
        let server = service().await;
        let home = tempfile::tempdir().unwrap();
        write_claude(home.path(), "acct-1");
        let mac = Mac::over(home.path());
        let mut account = Account::default();

        let (first, lines) = pass(&mut account, &mac, &server).await;
        assert!(first.is_ok(), "the file's sign-in is used");
        assert_eq!(mac.asked(), 1);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("keychain refused"), "{lines:?}");

        let (second, lines) = pass(&mut account, &mac, &server).await;
        assert!(second.is_ok());
        assert_eq!(mac.asked(), 1, "asked again");
        assert!(lines.is_empty(), "{lines:?}");
        assert!(!account.poller().is_parked(), "the card keeps its figures");
        assert!(account.poller().keychain_refusal().is_set());
    }

    #[tokio::test]
    async fn turning_the_part_off_and_on_asks_the_keychain_again() {
        let server = service().await;
        let home = tempfile::tempdir().unwrap();
        write_claude(home.path(), "acct-1");
        let mac = Mac::over(home.path());
        let mut account = Account::default();

        let _ = pass(&mut account, &mac, &server).await;
        account.reset();
        assert!(!account.poller().keychain_refusal().is_set());
        let _ = pass(&mut account, &mac, &server).await;
        assert_eq!(mac.asked(), 2);
    }

    /// Another account signing in is not the operator asking again.
    #[tokio::test]
    async fn an_account_switch_does_not_ask_the_keychain_again() {
        let server = service().await;
        let home = tempfile::tempdir().unwrap();
        write_claude(home.path(), "acct-1");
        let mac = Mac::over(home.path());
        let mut account = Account::default();

        let _ = pass(&mut account, &mac, &server).await;
        write_claude(home.path(), "acct-2");
        assert!(account.note(Some(print(Provider::Claude, "acct-2")), true, 1));
        let (read, _) = pass(&mut account, &mac, &server).await;
        assert!(read.is_ok());
        assert_eq!(mac.asked(), 1);
    }

    /// The refusal is remembered even when the request after it fails.
    #[tokio::test]
    async fn a_read_that_fails_after_a_refusal_still_remembers_it() {
        let server = MockServer::start().await;
        Mock::given(matchers::any())
            .respond_with(ResponseTemplate::new(429))
            .mount(&server)
            .await;
        let home = tempfile::tempdir().unwrap();
        write_claude(home.path(), "acct-1");
        let mac = Mac::over(home.path());
        let mut account = Account::default();

        for _ in 0..2 {
            let (result, _) = pass(&mut account, &mac, &server).await;
            assert!(matches!(
                result.unwrap_err().kind,
                PlanErrorKind::RateLimited { .. }
            ));
        }
        assert_eq!(mac.asked(), 1);
    }

    /// With nothing usable in the file it parks, as before, on the first read
    /// and also when the file's sign-in goes away later.
    #[tokio::test]
    async fn a_refusal_with_no_sign_in_in_the_file_parks() {
        let server = service().await;
        let home = tempfile::tempdir().unwrap();
        let mac = Mac::over(home.path());
        let mut account = Account::default();
        let (result, lines) = pass(&mut account, &mac, &server).await;
        assert_eq!(result.unwrap_err().kind, PlanErrorKind::KeychainRefused);
        assert!(account.poller().is_parked());
        assert_eq!(lines.len(), 2, "{lines:?}");

        account.reset();
        write_claude(home.path(), "acct-1");
        let (result, _) = pass(&mut account, &mac, &server).await;
        assert!(result.is_ok());
        std::fs::remove_file(claude::credentials_file(home.path())).unwrap();
        let (result, _) = pass(&mut account, &mac, &server).await;
        assert_eq!(result.unwrap_err().kind, PlanErrorKind::KeychainRefused);
        assert!(account.poller().is_parked());
        assert_eq!(mac.asked(), 2, "once before the reset and once after");
    }
}
