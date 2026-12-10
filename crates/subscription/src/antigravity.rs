//! Antigravity plan usage: one read-only invocation of the official
//! Antigravity CLI (`agy usage --json`).
//!
//! Unlike Claude and Codex, Solador never reads Antigravity's credentials or
//! calls an undocumented HTTP endpoint: `agy` owns its own sign-in and exposes
//! a documented `usage --json` subcommand (the same arrangement the Azure Cost
//! panel has with `az`).
//!
//! # Where `agy` lives
//!
//! A macOS app launched from Finder or the Dock inherits a minimal
//! `/usr/bin:/bin:/usr/sbin:/sbin`, not the shell's `PATH`, while the official
//! Antigravity CLI installer places `agy` in `~/.local/bin/agy` on macOS/Linux
//! and `%LOCALAPPDATA%\agy\bin\agy.exe` on Windows. So [`candidates`] tries the
//! bare name on `PATH` first and then the known install locations by absolute
//! path.
//!
//! # Unknown is not zero
//!
//! - A bucket without a finite `remaining_fraction` in `0.0..=1.0` is absent,
//!   never 0% used or 100% used.
//! - A missing or unparseable `reset_time` is `None`, never "now" (an untouched
//!   100%-remaining bucket carries no `reset_time`).
//! - `agy usage --json` reports no plan tier name, so [`PlanUsage::plan`] is
//!   `None` and the card reads `Antigravity` rather than guessing a tier.
//! - Every model group `agy` reports is kept verbatim (`scope = Some(group.name)`);
//!   within each group the 5-hour session window is placed before the weekly one
//!   so sibling meters pair cleanly in the two-column grid.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::{
    PlanErrorKind, PlanUsage, PlanUsageError, PlanWindow, Provider, Slot, WindowSpan,
    SESSION_MINUTES, WEEK_MINUTES,
};

/// Long enough for `agy` to start its local helper and fetch quota, short
/// enough that a hung process cannot wedge the plan poll loop.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum character length kept for a model group's name.
const GROUP_NAME_MAX_CHARS: usize = 64;

/// Runs `agy usage --json`. A trait so every unit test drives a fake runner
/// and never invokes the real CLI.
pub trait CliRunner {
    /// Returns the raw stdout of `agy usage --json` on exit 0.
    ///
    /// # Errors
    /// [`PlanErrorKind::NotSignedIn`] when no `agy` executable could be found,
    /// [`PlanErrorKind::Unreachable`] on a timeout, or
    /// [`PlanErrorKind::CliFailed`] when `agy` ran and exited non-zero.
    fn run_usage(&self) -> Result<String, PlanErrorKind>;
}

/// The executable paths to try, in order, for the current platform.
///
/// Bare names come first so an operator's own `PATH` wins; absolute install
/// prefixes follow because GUI launches on macOS do not inherit shell profiles
/// where `~/.local/bin` is added.
#[must_use]
pub fn candidates(home: Option<&Path>, local_app_data: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(windows) {
        out.push(PathBuf::from("agy.exe"));
        out.push(PathBuf::from("agy.cmd"));
        out.push(PathBuf::from("agy"));
        if let Some(dir) = local_app_data {
            out.push(dir.join("agy").join("bin").join("agy.exe"));
        }
        if let Some(dir) = home {
            out.push(dir.join(".local").join("bin").join("agy.exe"));
        }
    } else {
        out.push(PathBuf::from("agy"));
        if let Some(dir) = home {
            out.push(dir.join(".local").join("bin").join("agy"));
        }
        out.push(PathBuf::from("/opt/homebrew/bin/agy"));
        out.push(PathBuf::from("/usr/local/bin/agy"));
        out.push(PathBuf::from("/usr/bin/agy"));
    }
    out
}

/// [`CliRunner`] backed by the real `agy` subprocess.
#[derive(Debug, Clone)]
pub struct AgyCli {
    candidates: Vec<PathBuf>,
    timeout: Duration,
}

impl Default for AgyCli {
    fn default() -> Self {
        let home = dirs::home_dir();
        let local_app_data = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        AgyCli {
            candidates: candidates(home.as_deref(), local_app_data.as_deref()),
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

impl AgyCli {
    /// A runner targeting explicit candidate paths, for tests.
    #[must_use]
    pub fn with_candidates(candidates: Vec<PathBuf>, timeout: Duration) -> Self {
        AgyCli {
            candidates,
            timeout,
        }
    }
}

impl CliRunner for AgyCli {
    fn run_usage(&self) -> Result<String, PlanErrorKind> {
        for program in &self.candidates {
            let mut command = Command::new(program);
            command
                .args(["usage", "--json"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                command.creation_flags(CREATE_NO_WINDOW);
            }
            let mut child = match command.spawn() {
                Ok(child) => child,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(PlanErrorKind::CliFailed(error.kind().to_string())),
            };

            // Drain both pipes on dedicated threads so a chatty child cannot
            // block on a full OS pipe buffer while we wait for it to exit.
            let mut stdout = child.stdout.take().expect("piped stdout");
            let mut stderr = child.stderr.take().expect("piped stderr");
            let out = std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = stdout.read_to_end(&mut buf);
                buf
            });
            let err = std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = stderr.read_to_end(&mut buf);
                buf
            });

            let started = Instant::now();
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status,
                    Ok(None) if started.elapsed() >= self.timeout => {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = out.join();
                        let _ = err.join();
                        return Err(PlanErrorKind::Unreachable("timed out".into()));
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                    Err(error) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = out.join();
                        let _ = err.join();
                        return Err(PlanErrorKind::CliFailed(error.kind().to_string()));
                    }
                }
            };
            let stdout = out.join().unwrap_or_default();
            let _stderr = err.join().unwrap_or_default();

            if !status.success() {
                let code = status
                    .code()
                    .map_or_else(|| "signal".to_owned(), |c| format!("exit {c}"));
                return Err(PlanErrorKind::CliFailed(code));
            }
            return String::from_utf8(stdout)
                .map_err(|_| PlanErrorKind::Undecodable("output was not UTF-8".into()));
        }
        Err(PlanErrorKind::NotSignedIn)
    }
}

/// Runs `runner` and decodes its `agy usage --json` output.
///
/// # Errors
/// [`PlanUsageError`] with [`Provider::Antigravity`].
pub fn read_usage(runner: &dyn CliRunner) -> Result<PlanUsage, PlanUsageError> {
    let raw = runner
        .run_usage()
        .map_err(|kind| PlanUsageError::new(Provider::Antigravity, kind))?;
    parse_usage(&raw).map_err(|kind| PlanUsageError::new(Provider::Antigravity, kind))
}

/// This machine's `agy usage --json`. The one production entry point; **no
/// test calls it**. The shell calls it only behind the opt-in.
///
/// # Errors
/// [`PlanUsageError`] with [`Provider::Antigravity`].
pub fn read_this_machine() -> Result<PlanUsage, PlanUsageError> {
    read_usage(&AgyCli::default())
}

/// Decodes one `agy usage --json` payload into a [`PlanUsage`].
///
/// # Errors
/// [`PlanErrorKind::Undecodable`] when the payload is not a JSON object or
/// lacks `command.data.groups`, and [`PlanErrorKind::CliFailed`] when `status`
/// is present and not `"SUCCESS"`.
pub fn parse_usage(body: &str) -> Result<PlanUsage, PlanErrorKind> {
    let doc: Value =
        serde_json::from_str(body).map_err(|e| PlanErrorKind::Undecodable(e.to_string()))?;
    if !doc.is_object() {
        return Err(PlanErrorKind::Undecodable("not a JSON object".into()));
    }
    if let Some(status) = doc.get("status").and_then(Value::as_str) {
        if status != "SUCCESS" {
            return Err(PlanErrorKind::CliFailed(format!("status {status}")));
        }
    }
    let Some(groups) = doc
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
    else {
        return Err(PlanErrorKind::Undecodable(
            "missing command.data.groups".into(),
        ));
    };

    let mut windows = Vec::new();
    for group in groups {
        let scope = group
            .get("name")
            .and_then(Value::as_str)
            .and_then(group_name);
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        let mut group_windows: Vec<PlanWindow> = buckets
            .iter()
            .enumerate()
            .filter_map(|(idx, bucket)| parse_bucket(bucket, scope.as_deref(), idx))
            .collect();
        // Put the 5-hour session window ahead of the weekly one (matching
        // Claude and Codex), preserving wire order for any other window.
        group_windows.sort_by_key(|w| match w.span {
            WindowSpan::Minutes(SESSION_MINUTES) => 0_u8,
            WindowSpan::Minutes(WEEK_MINUTES) => 1,
            _ => 2,
        });
        windows.extend(group_windows);
    }

    Ok(PlanUsage {
        plan: None,
        windows,
        spend: None,
    })
}

fn group_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    let ok = !name.is_empty()
        && name.chars().count() <= GROUP_NAME_MAX_CHARS
        && !name.chars().any(char::is_control);
    ok.then(|| name.to_owned())
}

fn parse_bucket(raw: &Value, scope: Option<&str>, index: usize) -> Option<PlanWindow> {
    let remaining = raw
        .get("remaining_fraction")
        .and_then(Value::as_f64)
        .filter(|f| f.is_finite() && (0.0..=1.0).contains(f))?;
    let used_percent = ((1.0 - remaining) * 100.0).max(0.0);
    let span = raw
        .get("window")
        .and_then(Value::as_str)
        .and_then(parse_window_span)
        .unwrap_or(WindowSpan::Unstated(if index == 0 {
            Slot::Primary
        } else {
            Slot::Secondary
        }));
    let resets_at = raw
        .get("reset_time")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    Some(PlanWindow {
        span,
        scope: scope.map(str::to_owned),
        used_percent,
        resets_at,
    })
}

fn parse_window_span(raw: &str) -> Option<WindowSpan> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "5h" => return Some(WindowSpan::Minutes(SESSION_MINUTES)),
        "weekly" | "week" | "7d" => return Some(WindowSpan::Minutes(WEEK_MINUTES)),
        "daily" | "day" | "24h" | "1d" => return Some(WindowSpan::Minutes(24 * 60)),
        _ => {}
    }
    if let Some(num) = s.strip_suffix('d').and_then(|n| n.parse::<u32>().ok()) {
        return num
            .checked_mul(24 * 60)
            .filter(|m| *m > 0)
            .map(WindowSpan::Minutes);
    }
    if let Some(num) = s.strip_suffix('h').and_then(|n| n.parse::<u32>().ok()) {
        return num
            .checked_mul(60)
            .filter(|m| *m > 0)
            .map(WindowSpan::Minutes);
    }
    if let Some(num) = s.strip_suffix('m').and_then(|n| n.parse::<u32>().ok()) {
        return (num > 0).then_some(WindowSpan::Minutes(num));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const USAGE: &str = include_str!("../tests/fixtures/antigravity_usage.json");

    fn at(ts: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(ts).expect("timestamp").into()
    }

    #[test]
    fn the_fixture_reads_both_model_groups_with_5h_before_week() {
        let usage = parse_usage(USAGE).expect("parses");
        assert_eq!(usage.plan, None);
        assert_eq!(usage.spend, None);
        assert_eq!(usage.windows.len(), 4);

        let w0 = &usage.windows[0];
        assert_eq!(w0.span, WindowSpan::Minutes(SESSION_MINUTES));
        assert_eq!(w0.scope.as_deref(), Some("Gemini Models"));
        assert!((w0.used_percent - 4.95133996009827).abs() < 1e-9);
        assert_eq!(w0.resets_at, Some(at("2026-12-09T20:43:29Z")));

        let w1 = &usage.windows[1];
        assert_eq!(w1.span, WindowSpan::Minutes(WEEK_MINUTES));
        assert_eq!(w1.scope.as_deref(), Some("Gemini Models"));
        assert!((w1.used_percent - 1.68526768684387).abs() < 1e-9);
        assert_eq!(w1.resets_at, Some(at("2026-12-16T15:43:29Z")));

        let w2 = &usage.windows[2];
        assert_eq!(w2.span, WindowSpan::Minutes(SESSION_MINUTES));
        assert_eq!(w2.scope.as_deref(), Some("Claude and GPT models"));
        assert!((w2.used_percent - 0.0).abs() < 1e-12);
        assert_eq!(w2.resets_at, None);

        let w3 = &usage.windows[3];
        assert_eq!(w3.span, WindowSpan::Minutes(WEEK_MINUTES));
        assert_eq!(w3.scope.as_deref(), Some("Claude and GPT models"));
        assert!((w3.used_percent - 0.0).abs() < 1e-12);
        assert_eq!(w3.resets_at, None);
    }

    #[test]
    fn exhausted_remaining_fraction_is_100_percent_and_out_of_range_is_dropped() {
        let body = r#"{
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [{
                        "name": "Gemini Models",
                        "buckets": [
                            {"window": "5h", "remaining_fraction": 0},
                            {"window": "weekly", "remaining_fraction": -0.1},
                            {"window": "daily", "remaining_fraction": 1.2},
                            {"window": "2h"}
                        ]
                    }]
                }
            }
        }"#;
        let usage = parse_usage(body).expect("parses");
        assert_eq!(usage.windows.len(), 1);
        assert!((usage.windows[0].used_percent - 100.0).abs() < 1e-12);
        assert_eq!(usage.windows[0].span, WindowSpan::Minutes(SESSION_MINUTES));
    }

    #[test]
    fn empty_groups_is_no_windows_not_an_error() {
        let body = r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[]}}}"#;
        assert!(parse_usage(body).expect("parses").is_empty());
    }

    #[test]
    fn non_success_status_is_cli_failed_and_missing_groups_is_undecodable() {
        let failed = r#"{"status":"ERROR","response":"not signed in"}"#;
        assert!(matches!(
            parse_usage(failed),
            Err(PlanErrorKind::CliFailed(_))
        ));
        for bad in ["", "[]", "{}", r#"{"status":"SUCCESS","command":{}}"#] {
            assert!(
                matches!(parse_usage(bad), Err(PlanErrorKind::Undecodable(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn candidates_include_default_install_path() {
        let home = Path::new("/Users/tester");
        let list = candidates(Some(home), Some(Path::new("/AppData/Local")));
        assert!(!list.is_empty());
        if cfg!(windows) {
            assert!(list.iter().any(|p| p.ends_with("agy/bin/agy.exe")
                || p.to_string_lossy().contains("agy\\bin\\agy.exe")));
        } else {
            assert_eq!(list[0], PathBuf::from("agy"));
            assert!(list.contains(&PathBuf::from("/Users/tester/.local/bin/agy")));
        }
    }

    #[test]
    fn missing_binary_maps_to_not_signed_in() {
        let dir = tempfile::tempdir().unwrap();
        let cli =
            AgyCli::with_candidates(vec![dir.path().join("no-such-agy")], Duration::from_secs(2));
        let err = read_usage(&cli).expect_err("missing");
        assert_eq!(err.provider, Provider::Antigravity);
        assert_eq!(err.kind, PlanErrorKind::NotSignedIn);
        assert_eq!(
            err.user_message(),
            "Antigravity CLI not found \u{2014} install it and sign in"
        );
    }

    #[cfg(unix)]
    #[test]
    fn stub_script_round_trips_usage_failure_and_timeout() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let write_script = |name: &str, body: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };

        // 1. Success (skipping a missing earlier candidate)
        let fixture_path = dir.path().join("fixture.json");
        std::fs::write(&fixture_path, USAGE).unwrap();
        let ok = write_script(
            "agy-ok",
            &format!(
                "if [ \"$1\" = \"usage\" ] && [ \"$2\" = \"--json\" ]; then cat \"{}\"; else exit 2; fi",
                fixture_path.display()
            ),
        );
        let cli =
            AgyCli::with_candidates(vec![dir.path().join("absent"), ok], Duration::from_secs(5));
        let usage = read_usage(&cli).expect("reads fixture");
        assert_eq!(usage.windows.len(), 4);

        // 2. Non-zero exit
        let fail = write_script("agy-fail", "echo 'boom' >&2; exit 1");
        let err = read_usage(&AgyCli::with_candidates(vec![fail], Duration::from_secs(5)))
            .expect_err("fails");
        assert_eq!(err.kind, PlanErrorKind::CliFailed("exit 1".into()));
        assert_eq!(
            err.user_message(),
            "Antigravity CLI failed \u{2014} details in the log"
        );

        // 3. Timeout (`exec` replaces the shell so `kill` terminates `sleep`
        // and closes its pipes at once).
        let slow = write_script("agy-slow", "exec sleep 5");
        let err = read_usage(&AgyCli::with_candidates(
            vec![slow],
            Duration::from_millis(100),
        ))
        .expect_err("times out");
        assert!(matches!(err.kind, PlanErrorKind::Unreachable(_)));
    }
}
