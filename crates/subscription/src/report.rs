//! The JSON a host reports plan limits in, and the conversion to and from this
//! crate's own types. The contract's shapes live in `crates/wire`
//! ([`wire::Plans`]); nothing here serves or reads it over a network.
//!
//! # What crosses
//!
//! A [`Report`] is one provider's view on a host: the last plan read, Claude
//! Code's status-line figures, and why the last read failed. Identity is the
//! [`Fingerprint`] and nothing else: no token, account ID, organization ID or
//! email is on the wire, and none can be in a log, an error or a `Debug`
//! because none is ever held here. A failure is [`PlanErrorKind::code`], never
//! its detail string, and a throttled read's wait is not sent.
//!
//! # Ages, not instants
//!
//! A reading's moment is sent as an **age** ([`wire::PlanReading::age_seconds`]),
//! and [`from_wire`] subtracts it from the receiver's own clock, so a host whose
//! clock is an hour out still has its figures dated right. A reset instant is
//! left as the host stated it. A reading whose age the host no longer knows,
//! because its own clock was set back since, is not sent ([`to_wire`]).
//!
//! # A host is not trusted
//!
//! [`from_wire`] reads another machine's JSON, so each part is checked on its
//! own and what fails is dropped, never painted and never replaced by a guess:
//!
//! - A fingerprint that is not 64 lowercase hex characters is none; a plan name
//!   goes through the crate's own rule (`crate::plan_name`), which refuses
//!   control, bidirectional and zero-width characters.
//! - A window with a negative, non-finite or over-[`MAX_PERCENT`] figure, or a scope that is blank,
//!   over [`SCOPE_MAX_CHARS`] or carries such a character, is dropped whole.
//!   A percentage over 100 is a true figure and is kept.
//! - Of two windows with the same span and scope, the first is kept.
//! - A window must state its length or a known slot. A reset that is not a
//!   representable instant makes that window's reset unknown, as it does
//!   everywhere in this crate, and keeps the window.
//! - At most [`MAX_WINDOWS`] windows are accepted from one reading.
//! - Money is absent when negative, over [`MAX_MINOR`], or at an exponent past
//!   6 (the viewmodel multiplies by `10^exponent`); a currency that is not
//!   three ASCII letters is none; a percentage that is negative, not finite or
//!   over [`MAX_PERCENT`] is absent.
//! - A status line carries windows only, so a plan name or spend arriving in
//!   one is dropped.
//! - Only Claude and Codex are ever reported by a host.
//! - The interval is clamped to [`MIN_INTERVAL_SECS`]..=[`MAX_INTERVAL_SECS`],
//!   because a reading counts as current for twice it.
//!
//! All arithmetic on a number a host sent saturates. No wall clock: `now` and
//! `received_at` are arguments.

use chrono::DateTime;

use crate::identity::Fingerprint;
use crate::statusline::FUTURE_SKEW_SECS;
use crate::{
    bounded_name, plan_name, Money, PlanErrorKind, PlanSpend, PlanUsage, PlanWindow, Provider,
    Slot, WindowSpan,
};

/// The most windows accepted from one reading.
pub const MAX_WINDOWS: usize = 32;
/// The longest scope name kept, the limit `antigravity` uses for its groups.
pub const SCOPE_MAX_CHARS: usize = 64;
/// The shortest interval accepted from a host, in seconds.
pub const MIN_INTERVAL_SECS: u64 = 60;
/// The longest interval accepted from a host, in seconds: a day.
pub const MAX_INTERVAL_SECS: u64 = 86_400;
/// The largest amount accepted, in minor units. Far above any real cap, and
/// low enough that rounding an amount for display cannot overflow.
pub const MAX_MINOR: i64 = 1 << 60;
/// The largest percentage accepted from a host. Over 100 is a true figure (a
/// service reporting 104% says something real), but the tile prints it in full,
/// so an absurd one such as `1e308` would paint a 309-digit string. Above this
/// the figure is bad: its window is dropped and a spend's percentage is absent.
pub const MAX_PERCENT: f64 = 1_000_000.0;
/// The largest exponent accepted: [`Money::exponent`] is 0 to 6.
const MAX_EXPONENT: u8 = 6;

/// A reading and when it was taken, on the clock of whoever holds the report.
#[derive(Debug, Clone, PartialEq)]
pub struct Timed {
    pub usage: PlanUsage,
    /// Unix seconds.
    pub read_at: u64,
}

/// One provider's plan limits as a host knows them.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub provider: Provider,
    /// Whose subscription the figures are, when known.
    pub fingerprint: Option<Fingerprint>,
    /// How often the host reads, in seconds.
    pub interval_secs: u64,
    /// The latest plan read from the service.
    pub reading: Option<Timed>,
    /// Claude Code's status-line windows.
    pub status_line: Option<Timed>,
    /// Why the last read failed. Only its kind: no detail, no retry wait.
    pub error: Option<PlanErrorKind>,
}

/// The wire form of `report`, with each reading's age taken at `now`. Writes
/// only what the report holds: an unknown is an omitted key.
///
/// One dated further ahead of `now` than [`FUTURE_SKEW_SECS`] is omitted too: the
/// clock was set back since, so its age is unknown. Sent as 0 it would look new
/// to every reader at every request until the clock caught up.
#[must_use]
pub fn to_wire(report: &Report, now: u64) -> wire::PlanReport {
    let timed = |t: &Timed| {
        let dated = t.read_at <= now.saturating_add(FUTURE_SKEW_SECS);
        dated.then(|| wire::PlanReading {
            age_seconds: now.saturating_sub(t.read_at),
            plan: t.usage.plan.clone(),
            windows: t.usage.windows.iter().map(window_to_wire).collect(),
            spend: t.usage.spend.as_ref().map(spend_to_wire),
        })
    };
    wire::PlanReport {
        provider: report.provider.id().to_owned(),
        fingerprint: report.fingerprint.map(Fingerprint::to_hex),
        interval_seconds: report.interval_secs,
        reading: report.reading.as_ref().and_then(timed),
        status_line: report.status_line.as_ref().and_then(timed),
        error: report.error.as_ref().map(PlanErrorKind::code),
    }
}

fn window_to_wire(window: &PlanWindow) -> wire::PlanWindow {
    let (span_minutes, slot) = match window.span {
        WindowSpan::Minutes(minutes) => (Some(minutes), None),
        WindowSpan::Unstated(Slot::Primary) => (None, Some("primary")),
        WindowSpan::Unstated(Slot::Secondary) => (None, Some("secondary")),
    };
    wire::PlanWindow {
        span_minutes,
        slot: slot.map(str::to_owned),
        scope: window.scope.clone(),
        used_percent: window.used_percent,
        resets_at: window.resets_at.map(|at| at.timestamp()),
    }
}

fn spend_to_wire(spend: &PlanSpend) -> wire::PlanSpend {
    let money = |m: &Money| wire::PlanMoney {
        minor: m.minor,
        exponent: m.exponent,
        currency: m.currency.clone(),
    };
    wire::PlanSpend {
        used: spend.used.as_ref().map(money),
        limit: spend.limit.as_ref().map(money),
        stated_percent: spend.stated_percent,
        enabled: spend.enabled,
    }
}

/// The report a host sent, checked, with each reading dated from
/// `received_at`. `None` for a provider a host does not report: anything but
/// Claude and Codex, Antigravity included.
#[must_use]
pub fn from_wire(report: &wire::PlanReport, received_at: u64) -> Option<Report> {
    let provider = match Provider::from_id(&report.provider)? {
        Provider::Antigravity => return None,
        provider => provider,
    };
    Some(Report {
        provider,
        fingerprint: report.fingerprint.as_deref().and_then(Fingerprint::parse),
        interval_secs: report
            .interval_seconds
            .clamp(MIN_INTERVAL_SECS, MAX_INTERVAL_SECS),
        reading: report
            .reading
            .as_ref()
            .map(|r| timed_from_wire(r, received_at, true)),
        status_line: report
            .status_line
            .as_ref()
            .map(|r| timed_from_wire(r, received_at, false)),
        // A word this build does not know is still a failure, and the one with
        // the stock sentence.
        error: report.error.as_deref().map(|code| {
            PlanErrorKind::from_code(code)
                .unwrap_or_else(|| PlanErrorKind::CliFailed(String::new()))
        }),
    })
}

fn timed_from_wire(reading: &wire::PlanReading, received_at: u64, full: bool) -> Timed {
    Timed {
        usage: PlanUsage {
            plan: reading.plan.as_deref().filter(|_| full).and_then(plan_name),
            windows: windows_from_wire(&reading.windows),
            spend: reading
                .spend
                .as_ref()
                .filter(|_| full)
                .and_then(spend_from_wire),
        },
        read_at: received_at.saturating_sub(reading.age_seconds),
    }
}

/// The windows fit to show, at most [`MAX_WINDOWS`], the first of any two with
/// one span and scope.
fn windows_from_wire(windows: &[wire::PlanWindow]) -> Vec<PlanWindow> {
    let mut kept: Vec<PlanWindow> = Vec::new();
    for window in windows.iter().filter_map(window_from_wire) {
        if kept.len() == MAX_WINDOWS {
            break;
        }
        if !kept
            .iter()
            .any(|k| k.span == window.span && k.scope == window.scope)
        {
            kept.push(window);
        }
    }
    kept
}

fn window_from_wire(window: &wire::PlanWindow) -> Option<PlanWindow> {
    let span = match (window.span_minutes, window.slot.as_deref()) {
        (Some(minutes), _) if minutes > 0 => WindowSpan::Minutes(minutes),
        (_, Some("primary")) => WindowSpan::Unstated(Slot::Primary),
        (_, Some("secondary")) => WindowSpan::Unstated(Slot::Secondary),
        _ => return None,
    };
    let scope = match window.scope.as_deref() {
        None => None,
        Some(raw) => Some(bounded_name(raw, SCOPE_MAX_CHARS)?),
    };
    Some(PlanWindow {
        span,
        scope,
        used_percent: figure(window.used_percent)?,
        resets_at: window
            .resets_at
            .and_then(|secs| DateTime::from_timestamp(secs, 0)),
    })
}

/// A percentage a host sent: finite, non-negative and at most [`MAX_PERCENT`].
/// Not clamped to 100.
fn figure(value: f64) -> Option<f64> {
    (value.is_finite() && (0.0..=MAX_PERCENT).contains(&value)).then_some(value)
}

fn spend_from_wire(spend: &wire::PlanSpend) -> Option<PlanSpend> {
    let spend = PlanSpend {
        used: spend.used.as_ref().and_then(money_from_wire),
        limit: spend.limit.as_ref().and_then(money_from_wire),
        stated_percent: spend.stated_percent.and_then(figure),
        enabled: spend.enabled,
    };
    let says_something = spend.used.is_some()
        || spend.limit.is_some()
        || spend.stated_percent.is_some()
        || spend.enabled.is_some();
    says_something.then_some(spend)
}

fn money_from_wire(money: &wire::PlanMoney) -> Option<Money> {
    if !(0..=MAX_MINOR).contains(&money.minor) || money.exponent > MAX_EXPONENT {
        return None;
    }
    let currency = money
        .currency
        .as_deref()
        .filter(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_alphabetic()))
        .map(str::to_owned);
    Some(Money {
        minor: money.minor,
        exponent: money.exponent,
        currency,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Fingerprint;
    use crate::{
        Money, PlanErrorKind, PlanSpend, PlanUsage, PlanWindow, Provider, Slot, WindowSpan,
    };
    use chrono::{DateTime, Utc};

    const HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn at(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(secs, 0).unwrap()
    }

    fn window(span: WindowSpan, scope: Option<&str>, used: f64, reset: Option<i64>) -> PlanWindow {
        PlanWindow {
            span,
            scope: scope.map(str::to_owned),
            used_percent: used,
            resets_at: reset.map(at),
        }
    }

    fn usd(minor: i64) -> Money {
        Money {
            minor,
            exponent: 2,
            currency: Some("USD".into()),
        }
    }

    fn usage() -> PlanUsage {
        PlanUsage {
            plan: Some("Ultra".into()),
            windows: vec![
                window(WindowSpan::Minutes(300), None, 23.5, Some(1_792_850_000)),
                window(WindowSpan::Minutes(10_080), Some("Fable"), 104.0, None),
                window(WindowSpan::Unstated(Slot::Secondary), None, 0.0, Some(5)),
            ],
            spend: Some(PlanSpend {
                used: Some(usd(1_250)),
                limit: Some(usd(50_000)),
                stated_percent: Some(2.5),
                enabled: Some(true),
            }),
        }
    }

    fn report_read_at(read_at: u64) -> Report {
        Report {
            provider: Provider::Claude,
            fingerprint: Fingerprint::parse(HEX),
            interval_secs: 300,
            reading: Some(Timed {
                usage: usage(),
                read_at,
            }),
            status_line: None,
            error: None,
        }
    }

    fn good_wire() -> wire::PlanReport {
        to_wire(&report_read_at(1_000), 1_010)
    }

    fn w(span: Option<u32>, slot: Option<&str>, used: f64) -> wire::PlanWindow {
        wire::PlanWindow {
            span_minutes: span,
            slot: slot.map(str::to_owned),
            scope: None,
            used_percent: used,
            resets_at: None,
        }
    }

    fn reading_of(windows: Vec<wire::PlanWindow>) -> wire::PlanReport {
        let mut report = good_wire();
        report.reading = Some(wire::PlanReading {
            age_seconds: 0,
            plan: None,
            windows,
            spend: None,
        });
        report
    }

    fn windows_of(report: &wire::PlanReport) -> Vec<PlanWindow> {
        from_wire(report, 10)
            .unwrap()
            .reading
            .unwrap()
            .usage
            .windows
    }

    #[test]
    fn a_report_survives_the_wire_with_its_age_taken_from_receipt() {
        let wire = to_wire(&report_read_at(1_000), 1_240);
        assert_eq!(wire.reading.as_ref().unwrap().age_seconds, 240);
        // The receiving clock is an hour ahead. The age still holds.
        let back = from_wire(&wire, 4_840).unwrap();
        assert_eq!(back.reading.unwrap().read_at, 4_600);
    }

    #[test]
    fn everything_a_report_holds_comes_back_unchanged() {
        let back = from_wire(&to_wire(&report_read_at(1_000), 1_000), 1_000).unwrap();
        assert_eq!(back, report_read_at(1_000));
    }

    #[test]
    fn nonsense_from_a_host_is_dropped_not_painted() {
        let mut w = good_wire();
        w.fingerprint = Some("../x".into());
        let r = w.reading.as_mut().unwrap();
        r.plan = Some("x".repeat(41));
        r.windows[0].used_percent = -5.0;
        r.windows[1].scope = Some("a\u{7}b".into());
        let back = from_wire(&w, 10).unwrap();
        assert_eq!(back.fingerprint, None);
        let usage = back.reading.unwrap().usage;
        assert_eq!(usage.plan, None);
        // The third window is the only one that was fine.
        assert_eq!(usage.windows.len(), 1);
        assert_eq!(usage.windows[0].span, WindowSpan::Unstated(Slot::Secondary));
    }

    #[test]
    fn an_unknown_provider_is_skipped() {
        let mut w = good_wire();
        w.provider = "gemini".into();
        assert!(from_wire(&w, 10).is_none());
    }

    #[test]
    fn antigravity_is_never_reported_by_a_host() {
        let mut w = good_wire();
        w.provider = "antigravity".into();
        assert!(from_wire(&w, 10).is_none());
        let mut codex = good_wire();
        codex.provider = "codex".into();
        assert_eq!(from_wire(&codex, 10).unwrap().provider, Provider::Codex);
    }

    #[test]
    fn an_unknown_error_word_is_still_an_error() {
        let mut w = good_wire();
        w.error = Some("brand-new-failure".into());
        let back = from_wire(&w, 10).unwrap();
        assert_eq!(back.error, Some(PlanErrorKind::CliFailed(String::new())));
        w.error = Some("rate-limited".into());
        assert_eq!(
            from_wire(&w, 10).unwrap().error,
            Some(PlanErrorKind::RateLimited {
                retry_after_secs: None
            })
        );
    }

    #[test]
    fn an_error_travels_as_its_code_and_never_its_detail() {
        for kind in [
            PlanErrorKind::Unreachable("MARKER-detail".into()),
            PlanErrorKind::Undecodable("MARKER-detail".into()),
            PlanErrorKind::CliFailed("MARKER-detail".into()),
        ] {
            let mut r = report_read_at(1);
            r.error = Some(kind.clone());
            let wire = to_wire(&r, 1);
            assert_eq!(wire.error, Some(kind.code()));
            let text = serde_json::to_string(&wire).unwrap();
            assert!(!text.contains("MARKER"), "detail reached the wire");
        }
        let mut r = report_read_at(1);
        r.error = Some(PlanErrorKind::RateLimited {
            retry_after_secs: Some(777),
        });
        let text = serde_json::to_string(&to_wire(&r, 1)).unwrap();
        assert!(!text.contains("777"), "retry seconds reached the wire");
        assert_eq!(to_wire(&r, 1).error.as_deref(), Some("rate-limited"));
    }

    #[test]
    fn the_wire_carries_the_fingerprint_and_only_the_documented_keys() {
        fn keys(value: &serde_json::Value, out: &mut Vec<String>) {
            match value {
                serde_json::Value::Object(map) => {
                    for (key, inner) in map {
                        out.push(key.clone());
                        keys(inner, out);
                    }
                }
                serde_json::Value::Array(items) => items.iter().for_each(|v| keys(v, out)),
                _ => {}
            }
        }
        let mut wire = good_wire();
        wire.status_line = wire.reading.clone();
        wire.error = Some("rate-limited".into());
        let value = serde_json::to_value(&wire).unwrap();
        assert_eq!(value["fingerprint"], HEX);
        let mut found = Vec::new();
        keys(&value, &mut found);
        let documented = [
            "provider",
            "fingerprint",
            "intervalSeconds",
            "reading",
            "statusLine",
            "error",
            "ageSeconds",
            "plan",
            "windows",
            "spend",
            "spanMinutes",
            "slot",
            "scope",
            "usedPercent",
            "resetsAt",
            "used",
            "limit",
            "statedPercent",
            "enabled",
            "minor",
            "exponent",
            "currency",
        ];
        for key in found {
            assert!(
                documented.contains(&key.as_str()),
                "an undocumented key is on the wire"
            );
        }
    }

    #[test]
    fn unknown_is_an_omitted_key_never_null_or_zero() {
        let report = Report {
            provider: Provider::Codex,
            fingerprint: None,
            interval_secs: 60,
            reading: Some(Timed {
                usage: PlanUsage {
                    plan: None,
                    windows: vec![window(WindowSpan::Unstated(Slot::Primary), None, 1.0, None)],
                    spend: None,
                },
                read_at: 5,
            }),
            status_line: None,
            error: None,
        };
        let text = serde_json::to_string(&to_wire(&report, 5)).unwrap();
        assert!(!text.contains("null"), "{text}");
        for key in [
            "fingerprint",
            "statusLine",
            "error",
            "plan",
            "spend",
            "spanMinutes",
            "scope",
            "resetsAt",
        ] {
            assert!(!text.contains(key), "{key} must be omitted: {text}");
        }
        assert!(text.contains("\"slot\":\"primary\""));
    }

    #[test]
    fn a_future_read_time_is_zero_seconds_old() {
        let now = 1_000;
        let mut report = report_read_at(now + FUTURE_SKEW_SECS);
        report.status_line = report.reading.clone();
        let wire = to_wire(&report, now);
        assert_eq!(wire.reading.unwrap().age_seconds, 0);
        assert_eq!(wire.status_line.unwrap().age_seconds, 0);
        // Further ahead, the clock was set back since and nobody knows its age.
        // Sent as 0, it would look new to the reader at every request.
        let wire = to_wire(&report, now - 1);
        assert_eq!((wire.reading, wire.status_line), (None, None));
        assert!(wire.fingerprint.is_some(), "whose it is is still known");
    }

    #[test]
    fn an_absurd_age_saturates_to_the_epoch() {
        let mut w = good_wire();
        w.reading.as_mut().unwrap().age_seconds = u64::MAX;
        w.status_line = w.reading.clone();
        let back = from_wire(&w, 1_000).unwrap();
        assert_eq!(back.reading.unwrap().read_at, 0);
        assert_eq!(back.status_line.unwrap().read_at, 0);
    }

    #[test]
    fn the_interval_is_clamped_at_both_ends() {
        let mut w = good_wire();
        w.interval_seconds = 0;
        assert_eq!(from_wire(&w, 10).unwrap().interval_secs, 60);
        w.interval_seconds = 59;
        assert_eq!(from_wire(&w, 10).unwrap().interval_secs, 60);
        w.interval_seconds = 300;
        assert_eq!(from_wire(&w, 10).unwrap().interval_secs, 300);
        w.interval_seconds = 86_400;
        assert_eq!(from_wire(&w, 10).unwrap().interval_secs, 86_400);
        w.interval_seconds = u64::MAX;
        assert_eq!(from_wire(&w, 10).unwrap().interval_secs, 86_400);
    }

    #[test]
    fn a_status_line_carries_windows_only() {
        let mut w = good_wire();
        w.status_line = w.reading.clone();
        let line = from_wire(&w, 10).unwrap().status_line.unwrap().usage;
        assert_eq!(line.plan, None);
        assert_eq!(line.spend, None);
        assert_eq!(line.windows.len(), 3);
        // The same figures in `reading` keep their plan and spend.
        let reading = from_wire(&w, 10).unwrap().reading.unwrap().usage;
        assert!(reading.plan.is_some() && reading.spend.is_some());
    }

    #[test]
    fn bad_figures_drop_the_window_and_a_percentage_over_100_is_kept() {
        let windows = windows_of(&reading_of(vec![
            w(Some(300), None, f64::NAN),
            w(Some(300), None, f64::INFINITY),
            w(Some(300), None, -0.5),
            w(Some(300), None, 104.0),
            w(Some(10_080), None, 0.0),
        ]));
        let used: Vec<f64> = windows.iter().map(|x| x.used_percent).collect();
        assert_eq!(used, [104.0, 0.0]);
    }

    #[test]
    fn a_percentage_past_the_ceiling_is_bad_and_one_at_it_is_kept() {
        let windows = windows_of(&reading_of(vec![
            w(Some(300), None, 1e308),
            w(Some(300), None, MAX_PERCENT),
            w(Some(300), None, MAX_PERCENT + 1.0),
        ]));
        let used: Vec<f64> = windows.iter().map(|x| x.used_percent).collect();
        assert_eq!(used, [MAX_PERCENT]);

        let stated = |percent: f64| {
            spend_of(wire::PlanSpend {
                stated_percent: Some(percent),
                enabled: Some(true),
                ..wire::PlanSpend::default()
            })
            .unwrap()
            .stated_percent
        };
        assert_eq!(stated(1e308), None);
        assert_eq!(stated(MAX_PERCENT), Some(MAX_PERCENT));
    }

    #[test]
    fn an_unreadable_reset_makes_the_reset_unknown_and_keeps_the_window() {
        let mut win = w(Some(300), None, 10.0);
        win.resets_at = Some(i64::MAX);
        let windows = windows_of(&reading_of(vec![win]));
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].resets_at, None);
    }

    #[test]
    fn a_window_needs_a_span_or_a_known_slot() {
        let windows = windows_of(&reading_of(vec![
            w(None, None, 1.0),
            w(None, Some("tertiary"), 2.0),
            w(None, Some("secondary"), 3.0),
            w(Some(0), Some("primary"), 4.0),
            w(Some(0), None, 5.0),
            w(Some(60), Some("tertiary"), 6.0),
        ]));
        let got: Vec<(WindowSpan, f64)> =
            windows.iter().map(|x| (x.span, x.used_percent)).collect();
        assert_eq!(
            got,
            [
                (WindowSpan::Unstated(Slot::Secondary), 3.0),
                (WindowSpan::Unstated(Slot::Primary), 4.0),
                (WindowSpan::Minutes(60), 6.0),
            ]
        );
    }

    #[test]
    fn at_most_32_windows_are_accepted_from_one_reading() {
        let many: Vec<_> = (0..40)
            .map(|i| w(Some(300 + i), None, f64::from(i)))
            .collect();
        let windows = windows_of(&reading_of(many));
        assert_eq!(windows.len(), 32);
        assert_eq!(windows[31].used_percent, 31.0);
    }

    #[test]
    fn a_scope_is_bounded_and_free_of_control_characters() {
        let scoped = |scope: &str| {
            let mut win = w(Some(300), None, 1.0);
            win.scope = Some(scope.to_owned());
            windows_of(&reading_of(vec![win])).len()
        };
        assert_eq!(scoped(&"s".repeat(64)), 1);
        assert_eq!(scoped(&"s".repeat(65)), 0);
        assert_eq!(scoped("a\nb"), 0);
        assert_eq!(scoped("  "), 0);
    }

    /// Two windows with one span and scope would be two meters with one label.
    #[test]
    fn a_window_stated_twice_keeps_the_first() {
        let scoped = |scope: &str, used: f64| wire::PlanWindow {
            scope: Some(scope.to_owned()),
            ..w(Some(10_080), None, used)
        };
        let windows = windows_of(&reading_of(vec![
            w(Some(10_080), None, -1.0),
            w(Some(10_080), None, 1.0),
            scoped("Fable", 2.0),
            w(Some(10_080), None, 3.0),
            scoped(" Fable ", 4.0),
            w(Some(300), None, 5.0),
            w(None, Some("primary"), 6.0),
            w(None, Some("primary"), 7.0),
        ]));
        let used: Vec<f64> = windows.iter().map(|x| x.used_percent).collect();
        // The first one that is fit to show: a bad figure is not a window.
        assert_eq!(used, [1.0, 2.0, 5.0, 6.0]);
    }

    /// A name that reorders or hides the text around it could make one machine's
    /// card read as another's.
    #[test]
    fn a_name_with_bidi_or_zero_width_characters_is_dropped() {
        for hidden in ['\u{202e}', '\u{2066}', '\u{200f}', '\u{200b}', '\u{feff}'] {
            let mut report = reading_of(vec![wire::PlanWindow {
                scope: Some(format!("Fa{hidden}ble")),
                ..w(Some(300), None, 1.0)
            }]);
            report.reading.as_mut().unwrap().plan = Some(format!("Ul{hidden}tra"));
            let usage = from_wire(&report, 10).unwrap().reading.unwrap().usage;
            assert_eq!(usage.plan, None, "{hidden:?}");
            assert!(usage.windows.is_empty(), "{hidden:?}");
        }
    }

    fn spend_of(spend: wire::PlanSpend) -> Option<PlanSpend> {
        let mut report = good_wire();
        report.reading.as_mut().unwrap().spend = Some(spend);
        from_wire(&report, 10).unwrap().reading.unwrap().usage.spend
    }

    fn money(minor: i64, exponent: u8, currency: Option<&str>) -> wire::PlanMoney {
        wire::PlanMoney {
            minor,
            exponent,
            currency: currency.map(str::to_owned),
        }
    }

    #[test]
    fn spend_figures_that_cannot_be_rendered_are_absent() {
        let spend = spend_of(wire::PlanSpend {
            used: Some(money(-1, 2, Some("USD"))),
            limit: Some(money(i64::MAX, 2, Some("USD"))),
            stated_percent: Some(f64::NAN),
            enabled: Some(false),
        })
        .unwrap();
        assert_eq!(
            (spend.used, spend.limit, spend.stated_percent),
            (None, None, None)
        );
        assert_eq!(spend.enabled, Some(false));

        let spend = spend_of(wire::PlanSpend {
            used: Some(money(5, 7, None)),
            limit: Some(money(5, 6, Some("usd1"))),
            stated_percent: Some(-1.0),
            enabled: None,
        })
        .unwrap();
        assert_eq!(spend.used, None, "exponent past 6");
        assert_eq!(
            spend.limit,
            Some(Money {
                minor: 5,
                exponent: 6,
                currency: None
            }),
            "a currency that is not three letters is none"
        );
        assert_eq!(spend.stated_percent, None);
    }

    #[test]
    fn a_stated_percent_over_100_is_kept_and_an_empty_spend_is_none() {
        let spend = spend_of(wire::PlanSpend {
            stated_percent: Some(130.0),
            ..wire::PlanSpend::default()
        })
        .unwrap();
        assert_eq!(spend.stated_percent, Some(130.0));
        assert_eq!(spend_of(wire::PlanSpend::default()), None);
        assert_eq!(
            spend_of(wire::PlanSpend {
                used: Some(money(-3, 2, None)),
                ..wire::PlanSpend::default()
            }),
            None
        );
    }

    #[test]
    fn no_log_or_debug_carries_more_than_the_short_fingerprint() {
        let text = format!("{:?}", report_read_at(1));
        assert!(!text.contains(HEX));
    }
}
