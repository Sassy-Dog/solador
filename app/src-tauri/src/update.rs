//! The in-app updater's state, its Settings surface, and the one banner it may
//! show.
//!
//! # Everything here is pure
//!
//! The plugin call lives in `main.rs`, where the `AppHandle` is; this module
//! holds what the app learned from it. That split is the same one
//! `github::notify` makes and for the same reason — the rules about *what the
//! operator is told* have to be testable without a network, a release, or a
//! notification centre.
//!
//! # The ACL is untouched, deliberately
//!
//! `tauri-plugin-updater` is granted **nothing** in
//! `capabilities/default.json`, exactly like `tauri-plugin-notification`: every
//! call into it is made from Rust ([`crate::run_update_check`],
//! [`crate::run_update_install`]), so the webview never invokes it and needs no
//! permission to. The frontend's whole share of this feature is three
//! app-defined commands, which Tauri's ACL always permits. An `updater:default`
//! grant would hand the one seam with no automated coverage (#123) the ability
//! to download and execute code.
//!
//! # One banner per version, per process
//!
//! The launch check is the only automatic one, so at most one banner can fire
//! per launch anyway — but a manual re-check must not re-announce something
//! already announced. [`UpdateState::notice`] is the ledger, the same shape as
//! `ApprovalWatch`: it decides, `main.rs` delivers.
//!
//! # Some builds never get that far
//!
//! [`not_updatable`] is asked before the plugin is reached at all (#353). It
//! supplies the one fact `viewmodel::update::not_updatable` cannot know — which
//! cargo profile this is — and its answer is the whole of this module's share
//! of that decision; the rule, the sentence and the colour are all in
//! `viewmodel`.

use serde_json::{json, Value};
use viewmodel::color;
use viewmodel::update::{self, Channel, Check, Install, InstallEffect, NotUpdatable, Provenance};

/// The Settings group's heading.
pub const HEADING: &str = "Updates";

/// The manual re-check button.
pub const CHECK_LABEL: &str = "Check for updates";

/// What pressing Install does to the running app, on this platform.
///
/// The one fact only the shell can know about the words (#705); the words
/// themselves are `viewmodel::update`'s. A `cfg!` rather than a probe, for the
/// reason the cargo profile is: it cannot drift at runtime.
///
/// On Windows the updater plugin runs the installer and calls
/// `std::process::exit(0)` inside `download_and_install`, so Install closes
/// Solador and the installer reopens it on the new version (`passive` mode with
/// restart after install, `tauri.conf.json`). Everywhere else the bundle is
/// replaced and the running process is left alone until the operator relaunches
/// it.
#[must_use]
pub const fn install_effect() -> InstallEffect {
    if cfg!(windows) {
        InstallEffect::ClosesAndReopens
    } else {
        InstallEffect::NextLaunch
    }
}

/// Said when the plugin cannot be reached because the app is not up yet.
///
/// Only reachable if a check is ever started before `setup` has handed over the
/// `AppHandle`. It is recorded as a *failure* rather than skipped, because "we
/// never looked" is not "there is nothing there" — and it is deliberately not
/// [`NotUpdatable`], which is a statement about the build rather than about the
/// moment.
pub const NO_HANDLE: &str = "the app is not up yet";

/// Why this build is outside the update path, or `None` when it is inside it.
///
/// The rule is [`update::not_updatable`]; this supplies the one fact only the
/// shell can know. `cfg!(debug_assertions)` is that fact: `./dev` and `./dev
/// run --tauri` build the debug profile, and the signed bundle an update is
/// unpacked over only ever comes off `cargo tauri build --release`.
///
/// It is a compile-time constant rather than something sniffed off disk at
/// runtime, and that choice has a direction. Deriving it from the running
/// `.app`'s path, or from whether `package_info().version` still reads
/// `0.1.0`, would misclassify a *shipped* build the first time either
/// assumption broke — and a shipped build misread as development stops updates
/// reaching users silently, which is a far worse failure than the launch-time
/// nag being fixed here. So the ambiguous cases fall towards checking. The one
/// build this does not catch is `./dev run --release`, a release-profile build
/// made at the operator's own request; [`update::is_newer`] is what keeps that
/// one honest, by comparing the CalVer it actually is.
#[must_use]
pub fn not_updatable(current: Option<&str>) -> Option<NotUpdatable> {
    let provenance = if cfg!(debug_assertions) {
        Provenance::Development
    } else {
        Provenance::Released
    };
    not_updatable_on(
        current,
        provenance,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

/// [`not_updatable`], with the platform as an argument so each platform's
/// answer can be tested from any host.
fn not_updatable_on(
    current: Option<&str>,
    provenance: Provenance,
    os: &str,
    arch: &str,
) -> Option<NotUpdatable> {
    update::not_updatable(current, provenance, channel_for(os, arch))
}

/// Whether the feed has an artifact for this platform (#368, #705).
///
/// The second fact only the shell can know. `latest.json` carries
/// `darwin-aarch64`, `darwin-x86_64` and `windows-x86_64`, and nothing else —
/// `crates/updatefeed`'s `manifest.rs` is the source of truth and this mirrors
/// it, because the app deliberately does not depend on the release tooling.
/// macOS ships one universal bundle, so either architecture is covered; the
/// Windows installer is x86_64 only, so a Windows build on another
/// architecture would ask for a `windows-aarch64` key the feed does not have
/// and report a failed check on every launch. It is told there is no channel
/// instead. When a platform gains a payload, this is the match that changes,
/// and `crates/updatefeed` is the file to change with it.
fn channel_for(os: &str, arch: &str) -> Channel {
    match (os, arch) {
        ("macos", _) | ("windows", "x86_64") => Channel::Published,
        _ => Channel::Absent,
    }
}

/// Run by the updater plugin on Windows, after the download is verified and
/// just before it launches the installer and calls `std::process::exit(0)`
/// (#705).
///
/// A normal quit saves the window's size and position from the window-state
/// plugin's `RunEvent::Exit` handler; `process::exit` skips that, so this does
/// it first. Everything else the app persists is written when it changes. A
/// failed save is logged and not fatal: losing a window position must not stand
/// between an operator and the update they asked for.
///
/// **This deliberately does not call `cleanup_before_exit`**, which the plugin's
/// default hook would have (handing the plugin a hook replaces that default).
/// The plugin runs this hook BEFORE `ShellExecuteW`, and if the launch fails it
/// returns `Err` WITHOUT exiting. `cleanup_before_exit` hides every window on
/// Windows and clears the resource tables, which would leave a running,
/// invisible Solador and no way to show `install_failed`'s text. Skipping it
/// leaves nothing orphaned on the success path either: the app has no tray icon
/// (the one thing it would clear that outlives a process), and the process is
/// about to end.
#[cfg(windows)]
pub fn before_exit(handle: &tauri::AppHandle) {
    use tauri_plugin_window_state::AppHandleExt as _;
    if let Err(e) = handle.save_window_state(crate::window_state::state_flags()) {
        eprintln!("update: could not save the window state before exiting: {e}");
    }
}

/// The About page's badge while an update is waiting.
pub const WAITING_BADGE: &str = "Update";

/// The Settings gear's accessible name and tooltip while an update is waiting.
pub const WAITING_SETTINGS_LABEL: &str = "Settings \u{2014} an update is waiting";

/// Everything the Updates group renders from, plus the banner ledger.
#[derive(Debug, Default)]
pub struct UpdateState {
    check: Check,
    install: Install,
    /// The version already announced by a desktop banner, if any. Not a `bool`:
    /// a second, newer version found by a manual re-check is a second thing
    /// worth saying.
    announced: Option<String>,
}

impl UpdateState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A check is in flight.
    ///
    /// Returns the check to [`Check::Unknown`], which is the honest state: what
    /// the last check found is no longer what we are claiming, and the panel
    /// renders "checking…" rather than a stale verdict beside a spinner.
    pub fn checking(&mut self) {
        self.check = Check::Unknown;
    }

    /// A check completed and the feed offers something newer.
    pub fn found(&mut self, version: String, notes: Option<String>) {
        self.check = Check::Available { version, notes };
    }

    /// A check completed and there is nothing newer.
    ///
    /// This also clears any install outcome: an applied install that the
    /// operator has since relaunched into shows up here as "up to date", and
    /// leaving the old "installed, relaunch to apply" line beside it would be
    /// describing a relaunch that already happened. A failed install goes the
    /// same way, including the "no longer offered" refusal of
    /// [`offer_withdrawn`](Self::offer_withdrawn): a fresh check that finds
    /// nothing newer has answered it.
    pub fn up_to_date(&mut self) {
        self.check = Check::UpToDate;
        if matches!(self.install, Install::Applied | Install::Failed { .. }) {
            self.install = Install::Idle;
        }
    }

    /// The pre-install re-check found the feed no longer offers anything newer
    /// (#909).
    ///
    /// Ends the offer, so [`can_install`](Self::can_install) and
    /// [`offer`](Self::offer) turn false together, and records `reason` as the
    /// install's failure so the status line still says why nothing was
    /// installed. Not [`up_to_date`](Self::up_to_date), which would also reset
    /// the install outcome and lose that reason. An `Err` from the same
    /// re-check is a transient failure, not an answer, and goes through
    /// [`install_failed`](Self::install_failed) alone, leaving the offer
    /// standing for a retry.
    pub fn offer_withdrawn(&mut self, reason: String) {
        self.check = Check::UpToDate;
        self.install = Install::Failed { reason };
    }

    /// A check ran and failed. **Never** folded into [`up_to_date`](Self::up_to_date).
    pub fn check_failed(&mut self, reason: String) {
        self.check = Check::Failed { reason };
    }

    /// No check will run: this build is not one a release can replace (#353).
    ///
    /// Set *instead of* [`checking`](Self::checking), never after it. Nothing
    /// is in flight, and "Checking for updates…" beside a check that will never
    /// happen is the stale-verdict problem in the other direction — a sentence
    /// promising an answer that is not coming.
    pub fn not_updatable(&mut self, why: NotUpdatable) {
        self.check = Check::NotUpdatable(why);
    }

    pub fn installing(&mut self) {
        self.install = Install::Running;
    }

    pub fn installed(&mut self) {
        self.install = Install::Applied;
    }

    pub fn install_failed(&mut self, reason: String) {
        self.install = Install::Failed { reason };
    }

    /// Whether an install may be started right now.
    ///
    /// Asked by the command before it spawns anything, so two clicks in quick
    /// succession cannot start two downloads over the same bundle.
    #[must_use]
    pub fn can_install(&self) -> bool {
        update::can_install(&self.check, &self.install)
    }

    /// The version an update is waiting for, or `None`.
    ///
    /// Only while the check has *seen* a newer version and the install is idle
    /// (or has failed, so it can be retried): once an install starts it is no
    /// longer waiting, and once applied the next launch is the answer, not a
    /// click. Rust decides this so no surface infers it from a button label.
    #[must_use]
    pub fn offer(&self) -> Option<&str> {
        match (&self.check, &self.install) {
            (Check::Available { version, .. }, Install::Idle | Install::Failed { .. }) => {
                Some(version.as_str())
            }
            _ => None,
        }
    }

    /// The banner for a newly-found version, or `None`.
    ///
    /// Mutating, like `ApprovalWatch::observe`: answering *and* recording is
    /// what makes "once per version" true rather than aspirational.
    pub fn notice(&mut self) -> Option<(String, String)> {
        let Check::Available { version, .. } = &self.check else {
            return None;
        };
        if self.announced.as_deref() == Some(version.as_str()) {
            return None;
        }
        self.announced = Some(version.clone());
        Some((
            format!("Solador {version} is available"),
            "Open Settings → About to install it.".to_string(),
        ))
    }
}

/// The Updates group, as the About page paints it.
///
/// `current` is `settings::VERSION` — `None` on a build whose CalVer could not
/// be derived. It is passed rather than read here so this stays a pure function
/// of its arguments, and so a test can name a version.
#[must_use]
pub fn view(state: &UpdateState, current: Option<&str>) -> Value {
    view_with(state, current, install_effect())
}

/// [`view`], with what Install does passed in so both platforms' words can be
/// asserted from any host.
#[must_use]
pub fn view_with(state: &UpdateState, current: Option<&str>, effect: InstallEffect) -> Value {
    let status = update::status(&state.check, &state.install, current, effect);
    json!({
        "heading": HEADING,
        "status": { "text": status.text, "color": color::hex(status.color) },
        "notes": update::notes(&state.check),
        // Null suppresses the button entirely rather than disabling it: a
        // greyed-out control invites a click that will do nothing, and the two
        // moments it is suppressed (the first check, and a running install) are
        // both moments where the honest answer is "not yet".
        "checkLabel": update::can_check(&state.check, &state.install).then_some(CHECK_LABEL),
        "installLabel": update::install_label(&state.check, &state.install, effect),
        // The version while an update is waiting, else null; and the About
        // tab's short badge, which is present exactly when it is.
        "available": state.offer(),
        "badge": state.offer().map(|_| WAITING_BADGE),
        "help": update::help(effect),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The existing tests assert the macOS words wherever they run; the Windows
    /// words are asserted in `windows_*` below through `view_with`.
    fn view(state: &UpdateState, current: Option<&str>) -> Value {
        view_with(state, current, InstallEffect::NextLaunch)
    }

    fn found(state: &mut UpdateState) {
        state.found("2026.8.114".to_string(), Some("notes".to_string()));
    }

    #[test]
    fn a_fresh_state_is_checking_not_up_to_date() {
        let view = view(&UpdateState::new(), Some("2026.8.113"));
        assert_eq!(view["status"]["text"], json!("Checking for updates…"));
        assert_eq!(view["status"]["color"], json!(color::hex(color::MUTED)));
        assert_eq!(view["checkLabel"], Value::Null);
        assert_eq!(view["installLabel"], Value::Null);
        assert_eq!(view["notes"], Value::Null);
    }

    #[test]
    fn an_available_update_offers_exactly_one_install_button() {
        let mut state = UpdateState::new();
        found(&mut state);
        let view = view(&state, Some("2026.8.113"));
        assert_eq!(view["installLabel"], json!("Install 2026.8.114"));
        assert_eq!(view["checkLabel"], json!(CHECK_LABEL));
        assert_eq!(view["notes"], json!("notes"));
    }

    #[test]
    fn an_update_is_offered_only_while_available_and_idle() {
        let mut state = UpdateState::new();
        assert_eq!(state.offer(), None, "checking");
        state.check_failed("offline".to_string());
        assert_eq!(state.offer(), None, "failed");
        state.up_to_date();
        assert_eq!(state.offer(), None, "up to date");
        found(&mut state);
        assert_eq!(state.offer(), Some("2026.8.114"));
        assert_eq!(view(&state, None)["available"], json!("2026.8.114"));
        assert_eq!(view(&state, None)["badge"], json!(WAITING_BADGE));
        state.install_failed("disk full".to_string());
        assert_eq!(
            state.offer(),
            Some("2026.8.114"),
            "a failed install can retry"
        );
        state.installing();
        assert_eq!(state.offer(), None, "installing");
        assert_eq!(view(&state, None)["available"], Value::Null);
        assert_eq!(view(&state, None)["badge"], Value::Null);
        state.installed();
        assert_eq!(state.offer(), None, "applied");
        assert_eq!(view(&state, None)["available"], Value::Null);
        let mut dev = UpdateState::new();
        dev.not_updatable(NotUpdatable::DevelopmentBuild);
        assert_eq!(dev.offer(), None, "a build with nothing to replace");
        assert_eq!(view(&dev, None)["available"], Value::Null);
    }

    #[test]
    fn a_withdrawn_offer_ends_the_install_but_keeps_the_reason() {
        let mut state = UpdateState::new();
        found(&mut state);
        state.installing();
        state.offer_withdrawn("the update is no longer offered".to_string());
        assert!(!state.can_install());
        assert_eq!(state.offer(), None);
        let shown = view(&state, Some("2026.8.113"));
        assert_eq!(shown["available"], Value::Null);
        assert_eq!(shown["badge"], Value::Null);
        assert_eq!(shown["installLabel"], Value::Null);
        assert_eq!(
            shown["status"]["text"],
            json!("Could not install the update: the update is no longer offered")
        );
        // A later check that finds nothing newer retires the stale refusal.
        state.checking();
        state.up_to_date();
        assert_eq!(
            view(&state, Some("2026.8.113"))["status"]["text"],
            json!("Solador 2026.8.113 is the latest version.")
        );
    }

    #[test]
    fn a_transient_failure_of_the_pre_install_check_keeps_the_offer() {
        let mut state = UpdateState::new();
        found(&mut state);
        state.installing();
        state.install_failed("Network Error".to_string());
        assert!(state.can_install());
        assert_eq!(state.offer(), Some("2026.8.114"));
    }

    /// The mark and the Install button are one question: they cannot drift.
    #[test]
    fn the_mark_and_the_install_button_agree_in_every_state() {
        let checks = [
            Check::Unknown,
            Check::UpToDate,
            Check::Available {
                version: "2026.8.114".to_string(),
                notes: None,
            },
            Check::Failed {
                reason: "offline".to_string(),
            },
            Check::NotUpdatable(NotUpdatable::DevelopmentBuild),
        ];
        let installs = [
            Install::Idle,
            Install::Running,
            Install::Applied,
            Install::Failed {
                reason: "disk full".to_string(),
            },
        ];
        for check in &checks {
            for install in &installs {
                let state = UpdateState {
                    check: check.clone(),
                    install: install.clone(),
                    announced: None,
                };
                assert_eq!(
                    state.offer().is_some(),
                    state.can_install(),
                    "{check:?} x {install:?}"
                );
            }
        }
        let mut withdrawn = UpdateState::new();
        found(&mut withdrawn);
        withdrawn.offer_withdrawn("the update is no longer offered".to_string());
        assert_eq!(withdrawn.offer().is_some(), withdrawn.can_install());
    }

    /// The one that matters: a check that could not run must not paint the same
    /// thing as a check that ran and found nothing.
    #[test]
    fn a_failed_check_is_a_different_payload_from_up_to_date() {
        let mut failed = UpdateState::new();
        failed.check_failed("the network is unreachable".to_string());
        let mut ok = UpdateState::new();
        ok.up_to_date();

        let failed = view(&failed, Some("2026.8.113"));
        let ok = view(&ok, Some("2026.8.113"));
        assert_ne!(failed["status"]["text"], ok["status"]["text"]);
        assert_ne!(failed["status"]["color"], ok["status"]["color"]);
        assert!(failed["status"]["text"]
            .as_str()
            .expect("a status sentence")
            .contains("the network is unreachable"));
        // Both still offer a re-check: a failure is the state most worth
        // retrying, and being up to date is cheap to re-confirm.
        assert_eq!(failed["checkLabel"], json!(CHECK_LABEL));
        assert_eq!(ok["checkLabel"], json!(CHECK_LABEL));
    }

    #[test]
    fn a_running_install_cannot_be_started_a_second_time() {
        let mut state = UpdateState::new();
        found(&mut state);
        assert!(state.can_install());
        state.installing();
        assert!(!state.can_install());
        let view = view(&state, Some("2026.8.113"));
        assert_eq!(view["installLabel"], Value::Null);
        assert_eq!(view["checkLabel"], Value::Null);
    }

    #[test]
    fn one_banner_per_version_and_a_newer_one_still_gets_its_own() {
        let mut state = UpdateState::new();
        assert_eq!(state.notice(), None, "nothing found yet, nothing to say");

        found(&mut state);
        let (title, body) = state.notice().expect("the first sighting announces");
        assert!(title.contains("2026.8.114"), "{title}");
        assert!(body.contains("Settings"), "{body}");
        assert_eq!(
            state.notice(),
            None,
            "the same version must not re-announce"
        );

        // A manual re-check that finds the SAME version stays quiet…
        state.checking();
        found(&mut state);
        assert_eq!(state.notice(), None);

        // …and one that finds a newer one does not.
        state.found("2026.9.1".to_string(), None);
        assert!(state
            .notice()
            .expect("a newer version is a new thing to say")
            .0
            .contains("2026.9.1"));
    }

    #[test]
    fn being_up_to_date_clears_a_stale_relaunch_notice() {
        let mut state = UpdateState::new();
        found(&mut state);
        state.installed();
        assert!(view(&state, Some("2026.8.113"))["status"]["text"]
            .as_str()
            .expect("a status sentence")
            .contains("next time"));

        // The operator relaunched; the launch check now finds nothing newer.
        state.checking();
        state.up_to_date();
        let view = view(&state, Some("2026.8.114"));
        assert_eq!(
            view["status"]["text"],
            json!("Solador 2026.8.114 is the latest version.")
        );
    }

    #[test]
    fn a_failed_check_does_not_erase_an_install_that_did_work() {
        let mut state = UpdateState::new();
        found(&mut state);
        state.installed();
        state.check_failed("offline".to_string());
        // The install outcome outranks the check, and it is still true.
        assert!(view(&state, None)["status"]["text"]
            .as_str()
            .expect("a status sentence")
            .contains("next time"));
    }

    // MARK: - #353

    /// The bug this fixes, at the seam that would have delivered the banner.
    ///
    /// `notice()` is the only thing `main.rs` will deliver an `update-available`
    /// banner from, so a `None` here is the property the acceptance asks for:
    /// no banner can fire on a build with nothing to replace, however the feed
    /// answers.
    #[test]
    fn a_build_with_nothing_to_replace_can_never_deliver_a_banner() {
        for why in [
            NotUpdatable::DevelopmentBuild,
            NotUpdatable::UnnameableBuild,
        ] {
            let mut state = UpdateState::new();
            state.not_updatable(why);
            assert_eq!(state.notice(), None, "{why:?}");
            // …and pressing it a second time cannot shake one loose either.
            assert_eq!(state.notice(), None, "{why:?}");
            assert!(!state.can_install(), "{why:?}");
        }
    }

    /// The payload the About page paints: one sentence, no buttons, no notes.
    #[test]
    fn a_build_with_nothing_to_replace_renders_its_own_payload() {
        let mut state = UpdateState::new();
        state.not_updatable(NotUpdatable::DevelopmentBuild);
        let mine = view(&state, Some("2026.8.113"));

        assert_eq!(mine["installLabel"], Value::Null);
        assert_eq!(mine["checkLabel"], Value::Null);
        assert_eq!(mine["notes"], Value::Null);

        // And it is none of the other four sentences — most of all not the
        // green one, which would be a verdict nothing looked for.
        let mut fresh = UpdateState::new();
        fresh.up_to_date();
        for other in [
            view(&UpdateState::new(), Some("2026.8.113")),
            view(&fresh, Some("2026.8.113")),
        ] {
            assert_ne!(mine["status"]["text"], other["status"]["text"]);
            assert_ne!(mine["status"]["color"], other["status"]["color"]);
        }
    }

    /// The shell's whole share of the decision: which profile, and which
    /// platform. Asserted against the profile and target the test itself was
    /// compiled at, because that is the only honest thing to assert about a
    /// `cfg!`; the platform table is covered for every platform below.
    #[test]
    fn the_cargo_profile_and_platform_are_what_decide_whether_this_build_checks() {
        let named = Some("2026.8.113");
        let published = matches!(
            (std::env::consts::OS, std::env::consts::ARCH),
            ("macos", _) | ("windows", "x86_64")
        );
        if cfg!(debug_assertions) {
            assert_eq!(not_updatable(named), Some(NotUpdatable::DevelopmentBuild));
        } else if published {
            assert_eq!(not_updatable(named), None);
        } else {
            // #368: a release build on a platform the feed carries no key for
            // is outside the update path by platform — and says so, instead of
            // asking and reporting the refusal as a failure.
            assert_eq!(not_updatable(named), Some(NotUpdatable::NoChannel));
        }
        // Either way, a build that cannot name itself never compares itself
        // against anything.
        assert!(not_updatable(None).is_some());
    }

    /// #705: a released Windows build is `Channel::Published`, macOS still is,
    /// and every other platform is not — each from any host.
    #[test]
    fn a_released_build_is_compared_on_macos_and_windows_and_nowhere_else() {
        let named = Some("2026.8.113");
        let released = Provenance::Released;
        for (os, arch) in [
            ("macos", "aarch64"),
            ("macos", "x86_64"),
            ("windows", "x86_64"),
        ] {
            assert_eq!(channel_for(os, arch), Channel::Published, "{os}-{arch}");
            assert_eq!(
                not_updatable_on(named, released, os, arch),
                None,
                "{os}-{arch}"
            );
        }
        for (os, arch) in [
            ("linux", "x86_64"),
            ("linux", "aarch64"),
            ("freebsd", "x86_64"),
            // The feed has no `windows-aarch64` key; asking for one would be a
            // failed check on every launch.
            ("windows", "aarch64"),
        ] {
            assert_eq!(channel_for(os, arch), Channel::Absent, "{os}-{arch}");
            assert_eq!(
                not_updatable_on(named, released, os, arch),
                Some(NotUpdatable::NoChannel),
                "{os}-{arch}"
            );
        }
        // A local build is still, first, a local build — on Windows too.
        assert_eq!(
            not_updatable_on(named, Provenance::Development, "windows", "x86_64"),
            Some(NotUpdatable::DevelopmentBuild)
        );
        // And a Windows build that cannot name itself is not compared.
        assert_eq!(
            not_updatable_on(None, released, "windows", "x86_64"),
            Some(NotUpdatable::UnnameableBuild)
        );
    }

    /// What the shell hands `viewmodel` is decided by the target, and only by
    /// it.
    #[test]
    fn install_closes_and_reopens_only_on_windows() {
        assert_eq!(
            install_effect() == InstallEffect::ClosesAndReopens,
            cfg!(windows)
        );
    }

    /// #705: the Windows payload says before the click what Install does, and
    /// the macOS payload is the sentence it always was.
    #[test]
    fn windows_words_are_in_the_payload_before_the_click_and_macos_is_unchanged() {
        let mut state = UpdateState::new();
        found(&mut state);

        let windows = view_with(&state, Some("2026.8.113"), InstallEffect::ClosesAndReopens);
        let status = windows["status"]["text"].as_str().expect("a sentence");
        assert!(status.contains("closes Solador and reopens it"), "{status}");
        assert!(windows["help"]
            .as_str()
            .expect("a sentence")
            .contains("closes Solador"));
        assert_eq!(
            windows["installLabel"],
            json!("Install 2026.8.114 and reopen")
        );

        let mac = view_with(&state, Some("2026.8.113"), InstallEffect::NextLaunch);
        assert_eq!(
            mac["status"]["text"],
            json!("Solador 2026.8.114 is available. You have 2026.8.113.")
        );
        assert_eq!(mac["installLabel"], json!("Install 2026.8.114"));
        assert_eq!(mac["help"], json!(update::help(InstallEffect::NextLaunch)));
        assert!(!mac["help"]
            .as_str()
            .expect("a sentence")
            .contains("closes Solador"));
    }
}
