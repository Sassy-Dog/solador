//! Claude Code's own account of the plan's limits, as its **status line** hands
//! them to the operator's status-line command.
//!
//! The plan read (`api.anthropic.com/api/oauth/usage`, [`crate::claude`]) is
//! refused with 429s often enough that the Claude card is mostly a dash. Claude
//! Code gets the same 5-hour and weekly utilisation with no call of its own and
//! passes it to the status-line command as `rate_limits`
//! (<https://code.claude.com/docs/en/statusline>):
//!
//! ```json
//! "rate_limits": {
//!   "five_hour": { "used_percentage": 23.5, "resets_at": 1738425600 },
//!   "seven_day": { "used_percentage": 41.2, "resets_at": 1738857600 }
//! }
//! ```
//!
//! # Whose file, who writes it
//!
//! [`FILE_NAME`], in the directory `store.json` lives in. **The operator's own
//! status-line command writes it**: `docs/APP-INTERNALS.md` gives the snippet,
//! which keeps `rate_limits` and the instant it ran and nothing else from the
//! status-line input (which also carries paths and session ids), through a
//! temporary file and a rename. Solador never edits the operator's status line or
//! `~/.claude/settings.json`, and never writes this file.
//!
//! It is **not a credential**, and nothing here reads one. It is still parsed as
//! if it were someone else's: through a typed parse that names the fields it
//! keeps and skips every other key unread ([`parse`]), so a file that grows
//! fields, or that a snippet wrote too much into, does not carry them anywhere.
//!
//! # What it is allowed to say
//!
//! - An absent file, field or window is no window, never 0%.
//! - A window whose `resets_at` has passed is not shown ([`StatusLine::windows`]):
//!   its figure was true of a window that has since rolled over.
//! - A file written more than [`MAX_AGE_SECS`] ago is not used at all, and
//!   neither is one dated more than [`FUTURE_SKEW_SECS`] ahead of `now`.
//! - Only the two windows, no model-scoped week and no spend.
//!
//! No wall clock: `now` is an argument.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use chrono::DateTime;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};

use crate::{open_capped, PlanUsage, PlanWindow, WindowSpan, SESSION_MINUTES, WEEK_MINUTES};

/// The file's name, in the directory `store.json` lives in.
pub const FILE_NAME: &str = "claude-statusline.json";

/// The oldest a file may be and still be used: seven days (the length of the
/// weekly window). Individual windows are still dropped as soon as their
/// `resets_at` passes (or their own span elapses when unstated), so a 5-hour
/// window never lingers past 5 hours, while a still-open weekly limit remains
/// visible across a weekend or multi-day break — stamped with its write age.
/// Past a week the whole file is ignored and the card returns to the dash. The
/// edge is inclusive: a file exactly this old is used.
pub const MAX_AGE_SECS: u64 = 7 * 24 * 60 * 60;

/// How far ahead of `now` a write time may be before the file is distrusted. A
/// status line run a moment after the caller took `now` is not in the future.
///
/// The crate's one tolerance for a time ahead of the clock: the read schedule
/// ([`crate::poller::Poller::gate`]) and a reading's age ([`crate::report`]) use
/// it too, so a clock nudged by a few seconds disturbs none of them.
pub const FUTURE_SKEW_SECS: u64 = 60;

/// The largest file [`read`] will read. The documented snippet writes one line:
/// the time, and `rate_limits` as Claude Code handed it over, which is under 200
/// bytes for the two windows and about 100 more for each other limit in it. 64 KiB
/// is hundreds of those, and still holds the whole status-line input (a few KB)
/// from a script that saves all of it.
pub const MAX_BYTES: u64 = 64 * 1024;

/// The data directory's name. `crates/store` owns the same string
/// (`store::APP_DIR_NAME`), which this crate cannot depend on; a test in the app,
/// which has both, holds them equal.
pub const APP_DIR_NAME: &str = "app.solador.desktop";

/// One window as the status line reported it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    /// 0 to 100 as stated; finite and non-negative.
    pub used_percent: f64,
    /// Unix seconds, or `None` when the status line did not state one.
    pub resets_at: Option<i64>,
}

/// Which window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    FiveHour,
    SevenDay,
}

impl Kind {
    /// The window's length in seconds.
    #[must_use]
    pub const fn span_secs(self) -> u64 {
        match self {
            Kind::FiveHour => 5 * 60 * 60,
            Kind::SevenDay => 7 * 24 * 60 * 60,
        }
    }
}

/// What the file holds, and when it was written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StatusLine {
    /// When the snippet wrote the file, Unix seconds.
    pub written_at: u64,
    pub five_hour: Option<Window>,
    pub seven_day: Option<Window>,
}

impl StatusLine {
    /// How old the file is at `now`, in seconds. Never negative: a write a moment
    /// ahead of `now` (see [`FUTURE_SKEW_SECS`]) is zero seconds old.
    #[must_use]
    pub const fn age_secs(&self, now: u64) -> u64 {
        now.saturating_sub(self.written_at)
    }

    /// The windows still open at `now`: the 5-hour one, then the week, each only
    /// when present and not yet reset. A window that states no reset is kept only
    /// while the file is younger than the window's own length ([`Kind::span_secs`]):
    /// nothing else says it has not rolled over.
    #[must_use]
    pub fn windows(&self, now: u64) -> Vec<(Kind, Window)> {
        let age = self.age_secs(now);
        let open = |kind: Kind, window: &Window| match window.resets_at {
            Some(at) => i64::try_from(now).is_ok_and(|now| at > now),
            None => age < kind.span_secs(),
        };
        [
            (Kind::FiveHour, self.five_hour),
            (Kind::SevenDay, self.seven_day),
        ]
        .into_iter()
        .filter_map(|(kind, window)| window.filter(|w| open(kind, w)).map(|w| (kind, w)))
        .collect()
    }

    /// The windows still open at `now` ([`Self::windows`]) as a plan reading,
    /// with `plan` as its name (the status line never carries one). `None`
    /// when no window is open: a name alone is not a reading. A reset that is
    /// not a representable instant is an unknown reset.
    #[must_use]
    pub fn usage(&self, now: u64, plan: Option<String>) -> Option<PlanUsage> {
        let windows: Vec<PlanWindow> = self
            .windows(now)
            .into_iter()
            .map(|(kind, window)| PlanWindow {
                span: WindowSpan::Minutes(match kind {
                    Kind::FiveHour => SESSION_MINUTES,
                    Kind::SevenDay => WEEK_MINUTES,
                }),
                scope: None,
                used_percent: window.used_percent,
                resets_at: window
                    .resets_at
                    .and_then(|secs| DateTime::from_timestamp(secs, 0)),
            })
            .collect();
        (!windows.is_empty()).then_some(PlanUsage {
            plan,
            windows,
            spend: None,
        })
    }
}

/// A field whose value is the wrong type is as good as absent, and does not
/// fail the file it sits in.
fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let raw = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(raw.and_then(|value| serde_json::from_value(value).ok()))
}

#[derive(Deserialize)]
struct RawWindow {
    #[serde(default, deserialize_with = "lenient")]
    used_percentage: Option<f64>,
    #[serde(default, deserialize_with = "lenient")]
    resets_at: Option<i64>,
}

fn lenient_window<'de, D>(deserializer: D) -> Result<Option<Window>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw: Option<RawWindow> = lenient(deserializer)?;
    Ok(raw.and_then(|raw| {
        let used_percent = raw
            .used_percentage
            .filter(|percent| percent.is_finite() && *percent >= 0.0)?;
        Some(Window {
            used_percent,
            resets_at: raw.resets_at,
        })
    }))
}

#[derive(Deserialize)]
struct RawLimits {
    #[serde(default, deserialize_with = "lenient_window")]
    five_hour: Option<Window>,
    #[serde(default, deserialize_with = "lenient_window")]
    seven_day: Option<Window>,
}

#[derive(Deserialize)]
struct RawFile {
    #[serde(default, deserialize_with = "lenient")]
    written_at: Option<u64>,
    #[serde(default)]
    rate_limits: Option<RawLimits>,
}

/// Parses the file's text. `None` for text that is not the file, a file with no
/// write time, one too old or dated ahead of `now` (see the module docs), and one
/// that states neither window.
///
/// The typed parse names `written_at`, `rate_limits.five_hour` and
/// `rate_limits.seven_day` with their two fields each, and skips every other key
/// unread.
#[must_use]
pub fn parse(text: &str, now: u64) -> Option<StatusLine> {
    let file: RawFile = serde_json::from_str(text).ok()?;
    let written_at = file.written_at?;
    let too_new = written_at > now.saturating_add(FUTURE_SKEW_SECS);
    let too_old = now.saturating_sub(written_at) > MAX_AGE_SECS;
    if too_new || too_old {
        return None;
    }
    let limits = file.rate_limits?;
    let status_line = StatusLine {
        written_at,
        five_hour: limits.five_hour,
        seven_day: limits.seven_day,
    };
    (status_line.five_hour.is_some() || status_line.seven_day.is_some()).then_some(status_line)
}

/// The directory `store.json` lives in, and so where the documented snippet
/// writes [`FILE_NAME`]: `app.solador.desktop` under the platform's config
/// directory. `None` when the platform has none.
#[must_use]
pub fn default_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join(APP_DIR_NAME))
}

/// Reads [`FILE_NAME`] in `dir`. `None` when it is absent, unreadable, over
/// [`MAX_BYTES`], not a regular file or not usable ([`parse`]).
#[must_use]
pub fn read(dir: &Path, now: u64) -> Option<StatusLine> {
    let mut text = String::new();
    open_capped(&dir.join(FILE_NAME), MAX_BYTES)?
        .read_to_string(&mut text)
        .ok()?;
    parse(&text, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_792_843_200;

    fn file(written_at: u64, limits: &str) -> String {
        format!("{{\"written_at\":{written_at},\"rate_limits\":{limits}}}")
    }

    const BOTH: &str = r#"{"five_hour":{"used_percentage":23.5,"resets_at":1792850000},
        "seven_day":{"used_percentage":41.2,"resets_at":1793100000}}"#;

    fn kinds(line: &StatusLine, now: u64) -> Vec<Kind> {
        line.windows(now)
            .into_iter()
            .map(|(kind, _)| kind)
            .collect()
    }

    #[test]
    fn both_windows_are_read_with_their_figures_and_the_write_time() {
        let line = parse(&file(NOW - 120, BOTH), NOW).unwrap();
        assert_eq!(line.written_at, NOW - 120);
        assert_eq!(line.age_secs(NOW), 120);
        assert_eq!(
            line.five_hour,
            Some(Window {
                used_percent: 23.5,
                resets_at: Some(1_792_850_000)
            })
        );
        assert_eq!(line.seven_day.map(|w| w.used_percent), Some(41.2));
        assert_eq!(kinds(&line, NOW), [Kind::FiveHour, Kind::SevenDay]);
    }

    /// `StatusLine` has no field to put a session id or a path in, and the
    /// parse names none; this proves a file full of them still reads, and that
    /// a model-scoped week or a spend limit is not mistaken for a window.
    #[test]
    fn every_other_key_is_ignored_wherever_it_sits() {
        let text = r#"{
            "written_at": 1792843100,
            "session_id": "abc",
            "cwd": "/somewhere/private",
            "model": {"id": "x"},
            "rate_limits": {
                "five_hour": {"used_percentage": 10, "resets_at": 1792850000, "note": "x"},
                "seven_day": {"used_percentage": 20, "resets_at": 1793100000},
                "spend_limit": {"used": 5},
                "opus_week": {"used_percentage": 99, "resets_at": 1793100000}
            }
        }"#;
        let line = parse(text, NOW).unwrap();
        assert_eq!(line.five_hour.unwrap().used_percent, 10.0);
        assert_eq!(line.seven_day.unwrap().used_percent, 20.0);
        assert_eq!(line.windows(NOW).len(), 2, "no model-scoped week, no spend");
    }

    /// The exact line the documented status-line snippet wrote for a sample
    /// input carrying a session id, a working directory and a cost.
    #[test]
    fn what_the_documented_snippet_writes_is_read() {
        let written = r#"{"written_at":1792843150,"rate_limits":{"five_hour":{"used_percentage":23.5,"resets_at":1792850000},"seven_day":{"used_percentage":41.2,"resets_at":1793100000}}}"#;
        let line = parse(written, NOW).unwrap();
        assert_eq!(line.written_at, 1_792_843_150);
        assert_eq!(kinds(&line, NOW), [Kind::FiveHour, Kind::SevenDay]);
    }

    #[test]
    fn an_absent_window_is_no_window_never_zero_percent() {
        let only_week = file(
            NOW - 5,
            r#"{"seven_day":{"used_percentage":41.2,"resets_at":1793100000}}"#,
        );
        let line = parse(&only_week, NOW).unwrap();
        assert_eq!(line.five_hour, None);
        assert_eq!(kinds(&line, NOW), [Kind::SevenDay]);

        for limits in [
            "{}",
            "null",
            r#"{"five_hour":null}"#,
            r#"{"five_hour":{}}"#,
            r#"{"five_hour":{"resets_at":1792850000}}"#,
            r#"{"five_hour":{"used_percentage":"lots","resets_at":1792850000}}"#,
            r#"{"five_hour":{"used_percentage":-4,"resets_at":1792850000}}"#,
            r#"{"five_hour":"23.5"}"#,
        ] {
            assert_eq!(parse(&file(NOW - 5, limits), NOW), None, "{limits}");
        }
        // The whole field appears only after a session's first API response.
        assert_eq!(parse(&format!("{{\"written_at\":{}}}", NOW - 5), NOW), None);
    }

    #[test]
    fn a_window_that_has_reset_is_not_shown() {
        let line = parse(&file(NOW - 5, BOTH), NOW).unwrap();
        let five_hour_reset = 1_792_850_000;
        assert_eq!(
            kinds(&line, five_hour_reset - 1),
            [Kind::FiveHour, Kind::SevenDay]
        );
        assert_eq!(
            kinds(&line, five_hour_reset),
            [Kind::SevenDay],
            "a reset at `now` is a reset"
        );
        assert_eq!(kinds(&line, 1_793_100_000), Vec::<Kind>::new());
    }

    #[test]
    fn a_window_that_states_no_reset_is_kept_only_while_the_file_is_younger_than_it() {
        let both = r#"{"five_hour":{"used_percentage":12},"seven_day":{"used_percentage":30}}"#;
        let young = parse(&file(NOW - 5, both), NOW).unwrap();
        assert_eq!(young.windows(NOW)[0].1.resets_at, None);
        assert_eq!(kinds(&young, NOW), [Kind::FiveHour, Kind::SevenDay]);

        let five_hours = Kind::FiveHour.span_secs();
        let old = parse(&file(NOW - five_hours + 1, both), NOW).unwrap();
        assert_eq!(kinds(&old, NOW), [Kind::FiveHour, Kind::SevenDay]);
        let older = parse(&file(NOW - five_hours, both), NOW).unwrap();
        assert_eq!(
            kinds(&older, NOW),
            [Kind::SevenDay],
            "a 5h window that states no reset is gone once the file is 5h old"
        );
        // A stated reset in the future is its own evidence, at any age.
        let stated = file(
            NOW - 20 * 3_600,
            r#"{"five_hour":{"used_percentage":12,"resets_at":1792850000}}"#,
        );
        assert_eq!(kinds(&parse(&stated, NOW).unwrap(), NOW), [Kind::FiveHour]);
    }

    #[test]
    fn a_file_older_than_a_week_is_not_used_and_exactly_a_week_is() {
        assert_eq!(MAX_AGE_SECS, 7 * 24 * 60 * 60);
        assert!(parse(&file(NOW - MAX_AGE_SECS, BOTH), NOW).is_some());
        assert_eq!(parse(&file(NOW - MAX_AGE_SECS - 1, BOTH), NOW), None);
        // A 2-day-old file keeps an open weekly window while dropping an
        // expired 5-hour window.
        let two_days = 2 * 24 * 60 * 60;
        let line = parse(
            &file(
                NOW - two_days,
                r#"{"five_hour":{"used_percentage":20,"resets_at":1792700000},"seven_day":{"used_percentage":51,"resets_at":1793008400}}"#,
            ),
            NOW,
        )
        .unwrap();
        assert_eq!(kinds(&line, NOW), [Kind::SevenDay]);
    }

    #[test]
    fn a_write_time_from_the_future_is_distrusted_beyond_a_minutes_skew() {
        assert!(parse(&file(NOW + FUTURE_SKEW_SECS, BOTH), NOW).is_some());
        assert_eq!(parse(&file(NOW + FUTURE_SKEW_SECS + 1, BOTH), NOW), None);
        let line = parse(&file(NOW + 30, BOTH), NOW).unwrap();
        assert_eq!(line.age_secs(NOW), 0);
    }

    #[test]
    fn a_file_with_no_write_time_or_that_is_not_json_is_not_used() {
        assert_eq!(parse(&format!("{{\"rate_limits\":{BOTH}}}"), NOW), None);
        assert_eq!(
            parse("{\"written_at\":\"now\",\"rate_limits\":{}}", NOW),
            None
        );
        for junk in ["", "nope", "[]", "42"] {
            assert_eq!(parse(junk, NOW), None, "{junk:?}");
        }
    }

    #[test]
    fn read_finds_the_file_in_the_directory_and_none_when_it_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path(), NOW), None);
        std::fs::write(dir.path().join(FILE_NAME), file(NOW - 60, BOTH)).unwrap();
        assert_eq!(read(dir.path(), NOW).unwrap().written_at, NOW - 60);
    }

    /// Padded with spaces, so the only thing wrong with the longer one is its size.
    #[test]
    fn a_file_past_the_size_cap_is_not_read_and_one_at_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let mut text = file(NOW - 60, BOTH);
        text.push_str(&" ".repeat(usize::try_from(MAX_BYTES).unwrap() - text.len()));
        std::fs::write(&path, &text).unwrap();
        assert!(read(dir.path(), NOW).is_some());
        text.push(' ');
        std::fs::write(&path, &text).unwrap();
        assert_eq!(read(dir.path(), NOW), None);
    }

    #[test]
    fn a_directory_in_the_files_place_is_no_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(FILE_NAME)).unwrap();
        assert_eq!(read(dir.path(), NOW), None);
    }

    /// Opening a FIFO nobody writes to never returns, and would hold up every
    /// later look. Read on a thread of its own, so that a regression is a failure
    /// here and not a suite that hangs.
    #[cfg(unix)]
    #[test]
    fn a_fifo_in_the_files_place_is_answered_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(dir.path().join(FILE_NAME))
            .status()
            .unwrap();
        assert!(made.success());
        let (send, answer) = std::sync::mpsc::channel();
        let at = dir.path().to_path_buf();
        std::thread::spawn(move || send.send(read(&at, NOW)));
        let answer = answer.recv_timeout(std::time::Duration::from_secs(10));
        assert_eq!(answer, Ok(None), "it waited for a writer");
    }

    #[test]
    fn usage_is_the_open_windows_with_their_spans_and_the_given_name() {
        let line = parse(&file(NOW - 120, BOTH), NOW).unwrap();
        let usage = line.usage(NOW, Some("Ultra".into())).unwrap();
        assert_eq!(usage.plan.as_deref(), Some("Ultra"));
        assert_eq!(usage.spend, None);
        let got: Vec<(WindowSpan, f64, Option<i64>)> = usage
            .windows
            .iter()
            .map(|w| (w.span, w.used_percent, w.resets_at.map(|t| t.timestamp())))
            .collect();
        assert_eq!(
            got,
            [
                (WindowSpan::Minutes(300), 23.5, Some(1_792_850_000)),
                (WindowSpan::Minutes(10_080), 41.2, Some(1_793_100_000)),
            ]
        );
    }

    #[test]
    fn usage_is_none_once_every_window_has_reset_and_a_name_alone_is_not_one() {
        let line = parse(&file(NOW - 120, BOTH), NOW).unwrap();
        assert_eq!(line.usage(1_793_100_001, Some("Ultra".into())), None);
    }

    #[test]
    fn usage_keeps_an_unrepresentable_reset_as_an_unknown_one() {
        let line = StatusLine {
            written_at: NOW,
            five_hour: Some(Window {
                used_percent: 5.0,
                resets_at: None,
            }),
            seven_day: None,
        };
        let usage = line.usage(NOW, None).unwrap();
        assert_eq!(usage.windows[0].resets_at, None);
    }

    /// The path's shape only: the test never reads a file there.
    #[test]
    fn default_dir_is_the_data_directory_under_the_config_dir() {
        if let Some(dir) = default_dir() {
            assert_eq!(dir.file_name().unwrap(), "app.solador.desktop");
            assert_eq!(dir.parent(), dirs::config_dir().as_deref());
        }
    }
}
