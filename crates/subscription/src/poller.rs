//! One provider's plan-limits read schedule: when it may next be read, how a
//! run of 429s backs it off, what a refused keychain stops, and which
//! outcomes are worth a log line. No I/O and no clock: `now` is an argument,
//! and the caller does the reading.
//!
//! It lives here, not in the Tauri shell, so the app and the agent share one
//! schedule instead of two that drift. What it does not decide is *whether* to
//! read: the opt-in is the caller's, passed to [`Poller::gate`] as `enabled`.

use crate::keychain::KeychainRefusal;
use crate::schedule::Schedule;
use crate::statusline::FUTURE_SKEW_SECS;
use crate::{PlanErrorKind, PlanUsageError, MAX_RETRY_AFTER_SECS, RATE_LIMITED_CODE};

/// The longest a run of 429s backs a provider off, as a multiple of the cadence.
pub const BACKOFF_CAP_FACTOR: u64 = 8;

/// How long the next read waits after the `consecutive`-th 429 in a row:
/// `cadence × 2^n`, capped at [`BACKOFF_CAP_FACTOR`] × the cadence. At the
/// default 15 minutes that is 30m, 1h, 2h, then 2h.
#[must_use]
pub fn backoff_secs(consecutive: u32, cadence_secs: u64) -> u64 {
    let factor = 1_u64 << consecutive.min(BACKOFF_CAP_FACTOR.trailing_zeros());
    cadence_secs.saturating_mul(factor.min(BACKOFF_CAP_FACTOR))
}

/// The longest a wait can honestly be: the backoff's cap, or the longest
/// `Retry-After` the crate passes on, whichever is more.
#[must_use]
pub fn longest_wait_secs(cadence_secs: u64) -> u64 {
    cadence_secs
        .saturating_mul(BACKOFF_CAP_FACTOR)
        .max(MAX_RETRY_AFTER_SECS)
}

/// What a pass does for one provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// The operator has not turned it on. Nothing is read.
    Off,
    /// The keychain refused and there is no sign-in anywhere else; nothing is
    /// read until the toggle is flipped.
    Parked,
    /// Not due for this many seconds.
    Wait(u64),
    /// Read now.
    Due,
    /// Due, and left alone: another machine already has a current reading of the
    /// subscription. [`Poller::gate`] never answers it. Whether one has is the
    /// caller's to know, like the opt-in, and it is no part of the schedule.
    Covered,
}

/// One provider's schedule. Holds no reading and no token.
#[derive(Debug, Default)]
pub struct Poller {
    /// The keychain refused and the file gave nothing. No read is attempted
    /// until [`reset`](Self::reset).
    parked: bool,
    /// Whether the keychain has refused since the last [`reset`](Self::reset).
    /// Not a park: a sign-in in the file is still read.
    keychain: KeychainRefusal,
    /// When the last read was started, for the cadence.
    last_attempt: Option<u64>,
    /// No read before this instant: the backoff after a 429, or the service's
    /// longer `Retry-After`.
    not_before: Option<u64>,
    /// Consecutive 429s since the last success. Other failures leave it alone.
    rate_limited: u32,
    /// The kind of the last read's failure, or `None` after a success (or a
    /// reset). The memory the failure-transition log line is decided against.
    last_failure: Option<String>,
    /// Bumped by every reset, so a read that was in flight when the operator
    /// turned the provider off cannot land its result afterwards.
    generation: u64,
    /// A poll pass is currently awaiting its read. Kept apart from
    /// `last_attempt` so a restored cadence wait does not masquerade as an
    /// active read, and an active read does not flip to "next read in …".
    in_flight: bool,
    /// The operator asked for a read ([`force_due`](Self::force_due)) and none
    /// has begun since.
    forced: bool,
}

impl Poller {
    /// Whether the provider may be read at `now`. Pure: the whole opt-in and
    /// schedule decision, with no I/O.
    ///
    /// A time no read of this clock could have left is ignored, or a clock that
    /// was ahead and then corrected would hold the provider until it caught up:
    /// a last read dated after `now`, and a 429's wait that ends further ahead
    /// than any wait can ([`longest_wait_secs`]), as [`restore`](Self::restore)
    /// does. Both allow [`FUTURE_SKEW_SECS`]. The read that follows is dated by
    /// the corrected clock, so a step back costs one read, not one a pass.
    #[must_use]
    pub fn gate(&self, enabled: bool, now: u64, cadence_secs: u64) -> Gate {
        if !enabled {
            return Gate::Off;
        }
        if self.parked {
            return Gate::Parked;
        }
        let newest = now.saturating_add(FUTURE_SKEW_SECS);
        let last_attempt = self.last_attempt.filter(|at| *at <= newest);
        let due_at = last_attempt
            .map_or(now, |at| at.saturating_add(cadence_secs))
            .max(self.rate_limited_until(now, cadence_secs).unwrap_or(0));
        if due_at <= now {
            Gate::Due
        } else {
            Gate::Wait(due_at - now)
        }
    }

    /// When the 429's wait that is running at `now` ends, or `None` when none is:
    /// none was asked for, it is over, or it ends further ahead than any wait can
    /// and is ignored ([`gate`](Self::gate)).
    #[must_use]
    pub fn rate_limited_until(&self, now: u64, cadence_secs: u64) -> Option<u64> {
        let latest = now
            .saturating_add(FUTURE_SKEW_SECS)
            .saturating_add(longest_wait_secs(cadence_secs));
        self.not_before.filter(|at| *at > now && *at <= latest)
    }

    /// Starts a read at `now` and returns its generation, which [`settle`]
    /// needs to land the result.
    ///
    /// [`settle`]: Self::settle
    pub fn begin(&mut self, now: u64) -> u64 {
        self.last_attempt = Some(now);
        self.in_flight = true;
        self.forced = false;
        self.generation
    }

    /// Records one read's outcome and returns the log lines it earns, or `None`
    /// when `generation` is stale (the provider was reset while the read was in
    /// flight) and the result must be dropped, logging nothing.
    ///
    /// The lines: one when the failure kind changes (ok to failed, failed to a
    /// different kind, failed to ok), one when this outcome parks the provider,
    /// and one when it backs the provider off after a 429: one line per 429,
    /// naming the wait and whether it is the service's `Retry-After` (when that
    /// is longer than the backoff) or the backoff. Polls the gate skips never
    /// get here, so a parked or waiting provider logs nothing more. The lines
    /// name the provider and fixed words only.
    ///
    /// [`PlanErrorKind::AccountChanged`] leaves the provider due: nothing is
    /// wrong with the sign-in, and the card says it will read it again. Only the
    /// first in a row does. A second waits the cadence like any failure, so an
    /// account that is merely unreadable at one end is not a request on every
    /// pass. (An account that really switches on every request still is: a
    /// switch resets the poller, which forgets the count.)
    pub fn settle(
        &mut self,
        generation: u64,
        id: &str,
        failure: Option<&PlanUsageError>,
        now: u64,
        cadence_secs: u64,
    ) -> Option<Vec<String>> {
        if self.generation != generation {
            // Turned off (or off and on) while this read was in flight.
            return None;
        }
        self.in_flight = false;
        let mut lines = Vec::new();
        let label = failure.map(|error| error.kind.code());
        let repeated = label == self.last_failure;
        if !repeated {
            match (self.last_failure.as_deref(), label.as_deref()) {
                (None, Some(new)) => lines.push(format!("plan usage: {id} read failed ({new})")),
                (Some(old), Some(new)) => {
                    lines.push(format!("plan usage: {id} failure changed ({old} -> {new})"));
                }
                (Some(old), None) => {
                    lines.push(format!("plan usage: {id} read ok again (was {old})"));
                }
                (None, None) => {}
            }
            self.last_failure = label;
        }
        if let Some(error) = failure {
            if error.kind == PlanErrorKind::KeychainRefused {
                self.parked = true;
                lines.push(format!(
                    "plan usage: {id} parked: the keychain refused, and it will not be asked \
                     again on its own"
                ));
            }
            if error.kind == PlanErrorKind::AccountChanged && !repeated {
                self.last_attempt = None;
            }
            if matches!(error.kind, PlanErrorKind::RateLimited { .. }) {
                self.rate_limited = self.rate_limited.saturating_add(1);
                let backoff = backoff_secs(self.rate_limited, cadence_secs);
                let retry_after = error.retry_after_secs();
                // The service's own word wins when it asks for longer.
                let wait = backoff.max(retry_after.unwrap_or(0));
                self.not_before = Some(now.saturating_add(wait));
                lines.push(match retry_after.filter(|secs| *secs > backoff) {
                    Some(secs) => format!("plan usage: {id} retry-after {secs}s"),
                    None => format!(
                        "plan usage: {id} backing off {wait}s after {} rate limit(s) in a row",
                        self.rate_limited
                    ),
                });
            } else {
                // Another failure waits the cadence at most, and leaves the count.
                self.not_before = None;
            }
        } else {
            self.not_before = None;
            self.rate_limited = 0;
        }
        // Said once, and not beside the park's own line.
        if self.keychain.take_unreported() && !self.parked {
            lines.push(format!(
                "plan usage: {id} the keychain refused, reading the saved file; the keychain \
                 will not be asked again on its own"
            ));
        }
        Some(lines)
    }

    /// Back to "off": no schedule, not parked. What a toggle in either
    /// direction does, so turning a provider back on starts clean and a parked
    /// one is asked again. Bumps the generation, so a read already in flight is
    /// dropped when it lands.
    pub fn reset(&mut self) {
        *self = Poller {
            generation: self.generation.wrapping_add(1),
            ..Poller::default()
        };
    }

    /// Clears the cadence and backoff waits, so an explicit operator Check runs
    /// on the next wake.
    pub fn force_due(&mut self) {
        self.last_attempt = None;
        self.not_before = None;
        self.parked = false;
        self.forced = true;
    }

    /// [`reset`](Self::reset) for another account's sign-in: a check the
    /// operator asked for is still owed, whoever is signed in by now, and a
    /// keychain that refused is still not to be asked.
    pub(crate) fn restart(&mut self) {
        let forced = self.forced;
        let keychain = self.keychain.clone();
        self.reset();
        self.forced = forced;
        self.keychain = keychain;
    }

    /// What a read is given, so that it can record a refusal and see an earlier
    /// one. Take it where [`begin`](Self::begin) is called, under the same lock.
    #[must_use]
    pub fn keychain_refusal(&self) -> KeychainRefusal {
        self.keychain.clone()
    }

    /// Which run of this schedule it is: [`reset`](Self::reset) starts another.
    /// For a caller that awaits something beside a read and must drop it if the
    /// provider was reset meanwhile.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether a read the operator asked for ([`force_due`](Self::force_due)) has
    /// yet to begin. Such a read is made whoever else has the figures.
    #[must_use]
    pub fn forced(&self) -> bool {
        self.forced
    }

    /// Whether a refused keychain has parked the provider.
    #[must_use]
    pub fn is_parked(&self) -> bool {
        self.parked
    }

    /// Whether a read has begun and not yet settled.
    #[must_use]
    pub fn in_flight(&self) -> bool {
        self.in_flight
    }

    /// Whether the latest read's outcome was a 429.
    #[must_use]
    pub fn is_rate_limited(&self) -> bool {
        self.last_failure.as_deref() == Some(RATE_LIMITED_CODE)
    }

    /// The part of this schedule that outlives a relaunch.
    #[must_use]
    pub fn schedule(&self) -> Schedule {
        Schedule {
            last_attempt: self.last_attempt,
            rate_limited: self.rate_limited,
            not_before: self.not_before,
            last_was_rate_limited: self.is_rate_limited(),
            // The identity is not the poller's business; it is kept beside it.
            ..Schedule::default()
        }
    }

    /// Puts a persisted schedule back, at launch. A latest outcome of 429 comes
    /// back as the failure it was ([`is_rate_limited`](Self::is_rate_limited)),
    /// so the caller can say so before the first read.
    ///
    /// A time the file cannot honestly hold is dropped, because [`gate`] would
    /// otherwise wait on it forever (a clock set ahead and corrected, a VM
    /// resume, a hand edit): a `last_attempt` after `now`, and a `not_before`
    /// further ahead than any wait can be ([`longest_wait_secs`]). Returns
    /// whether either was dropped.
    ///
    /// [`gate`]: Self::gate
    pub fn restore(&mut self, schedule: Schedule, now: u64, cadence_secs: u64) -> bool {
        // On relaunch, only a rate-limit backoff (`not_before`) defers the
        // first read. Readings are not persisted across restarts, so restoring
        // a normal `last_attempt` would leave a healthy provider blank until
        // the next 15-minute slot.
        let not_before = schedule
            .not_before
            .filter(|at| *at <= now.saturating_add(longest_wait_secs(cadence_secs)));
        self.resume(Schedule {
            not_before,
            ..schedule
        });
        not_before != schedule.not_before
    }

    /// Puts a wait back with its 429 count and the outcome it came from, not
    /// `last_attempt`. Checks no time: the caller vouches for them.
    pub(crate) fn resume(&mut self, schedule: Schedule) {
        self.last_attempt = None;
        self.rate_limited = schedule.rate_limited;
        self.not_before = schedule.not_before;
        if schedule.last_was_rate_limited {
            self.last_failure = Some(RATE_LIMITED_CODE.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PlanErrorKind, PlanUsageError, Provider};

    const NOW: u64 = 1_792_843_200; // 2026-10-24T12:00:00Z
    const CADENCE: u64 = 15 * 60;

    /// One whole read: `begin` then `settle`, as a poll pass does.
    fn record(
        poller: &mut Poller,
        id: &str,
        failure: Option<&PlanUsageError>,
        now: u64,
    ) -> Vec<String> {
        let generation = poller.begin(now);
        poller
            .settle(generation, id, failure, now, CADENCE)
            .expect("the generation is current")
    }

    fn failure(kind: PlanErrorKind) -> PlanUsageError {
        PlanUsageError::new(Provider::Claude, kind)
    }

    #[test]
    fn a_failure_logs_on_each_change_of_kind_and_on_recovery_never_per_poll() {
        let mut poller = Poller::default();
        let id = "claude-plan";
        let expired = failure(PlanErrorKind::SignInExpired);
        let first = record(&mut poller, id, Some(&expired), NOW);
        assert_eq!(
            first,
            ["plan usage: claude-plan read failed (sign-in-expired)"]
        );
        assert!(
            record(&mut poller, id, Some(&expired), NOW + 1).is_empty(),
            "the same kind again is not news"
        );
        let other = failure(PlanErrorKind::Http { status: 503 });
        assert_eq!(
            record(&mut poller, id, Some(&other), NOW + 2),
            ["plan usage: claude-plan failure changed (sign-in-expired -> http-status 503)"]
        );
        assert_eq!(
            record(&mut poller, id, None, NOW + 3),
            ["plan usage: claude-plan read ok again (was http-status 503)"]
        );
        assert!(record(&mut poller, id, None, NOW + 4).is_empty());
    }

    /// Negative control: label `Http` as a bare `http-status` and the
    /// 401-to-503 change below logs nothing, and the first line loses its code.
    #[test]
    fn an_http_failure_carries_its_status_and_a_changed_status_is_a_changed_kind() {
        let mut poller = Poller::default();
        let id = "codex-plan";
        let unauthorized = failure(PlanErrorKind::Http { status: 401 });
        let unavailable = failure(PlanErrorKind::Http { status: 503 });
        assert_eq!(
            record(&mut poller, id, Some(&unauthorized), NOW),
            ["plan usage: codex-plan read failed (http-status 401)"]
        );
        assert!(record(&mut poller, id, Some(&unauthorized), NOW + 1).is_empty());
        assert_eq!(
            record(&mut poller, id, Some(&unavailable), NOW + 2),
            ["plan usage: codex-plan failure changed (http-status 401 -> http-status 503)"]
        );
    }

    #[test]
    fn a_park_logs_once_and_parks() {
        let mut poller = Poller::default();
        let refused = failure(PlanErrorKind::KeychainRefused);
        let lines = record(&mut poller, "codex-plan", Some(&refused), NOW);
        assert_eq!(
            lines,
            [
                "plan usage: codex-plan read failed (keychain-refused)",
                "plan usage: codex-plan parked: the keychain refused, and it will not be asked again on its own"
            ]
        );
        assert!(poller.parked);
    }

    /// Negative control for "once": delete the `label != last_failure` guard
    /// and the second call returns a `read failed` line again.
    #[test]
    fn a_failure_repeated_logs_its_read_failed_line_once_and_carries_no_detail() {
        let id = "codex-plan";
        let mut poller = Poller::default();
        let down = failure(PlanErrorKind::Http { status: 503 });
        let first = record(&mut poller, id, Some(&down), NOW);
        assert!(first.iter().any(|l| l.contains("read failed")), "{first:?}");
        let second = record(&mut poller, id, Some(&down), NOW + 1);
        assert!(
            second.is_empty(),
            "the same failure twice logged twice: {second:?}"
        );

        let leaky = failure(PlanErrorKind::Unreachable(
            "https://example.test/?token=SECRET".into(),
        ));
        let lines = record(&mut Poller::default(), id, Some(&leaky), NOW);
        assert_eq!(lines, ["plan usage: codex-plan read failed (unreachable)"]);
    }

    fn throttled(retry_after_secs: Option<u64>) -> PlanUsageError {
        failure(PlanErrorKind::RateLimited { retry_after_secs })
    }

    /// Records `n` 429s in a row at `NOW` and returns the poller.
    fn after_throttles(n: u32, retry_after_secs: Option<u64>) -> Poller {
        let mut poller = Poller::default();
        for _ in 0..n {
            record(
                &mut poller,
                "claude-plan",
                Some(&throttled(retry_after_secs)),
                NOW,
            );
        }
        poller
    }

    /// Negative control: cap at `4 *` and the fourth rung reads 1h; drop the
    /// cap and the sixth reads 8h.
    #[test]
    fn consecutive_429s_back_off_cadence_times_two_to_the_n_capped_at_eight_cadences() {
        let ladder: Vec<u64> = (1..=6).map(|n| backoff_secs(n, CADENCE)).collect();
        assert_eq!(
            ladder,
            [30 * 60, 60 * 60, 120 * 60, 120 * 60, 120 * 60, 120 * 60],
            "30m, 1h, 2h, then 2h at the default 15 minutes"
        );
        assert_eq!(backoff_secs(1, 5 * 60), 10 * 60, "it follows the cadence");
        assert_eq!(
            backoff_secs(u32::MAX, CADENCE),
            8 * CADENCE,
            "never overflows"
        );

        // The poller walks the same ladder, and the gate enforces it.
        let mut poller = Poller::default();
        for (n, wait) in [(1, 30 * 60), (2, 60 * 60), (3, 120 * 60), (4, 120 * 60)] {
            record(&mut poller, "claude-plan", Some(&throttled(None)), NOW);
            assert_eq!(poller.rate_limited, n);
            assert_eq!(poller.not_before, Some(NOW + wait), "after {n}");
            assert_eq!(poller.last_attempt, Some(NOW));
            assert_eq!(poller.gate(true, NOW + wait - 1, CADENCE), Gate::Wait(1));
            assert_eq!(poller.gate(true, NOW + wait, CADENCE), Gate::Due);
        }
    }

    /// A 429 with no `Retry-After` used to leave the next read at the cadence,
    /// which is what kept spending requests.
    #[test]
    fn the_first_429_without_a_retry_after_already_waits_past_the_cadence() {
        let poller = after_throttles(1, None);
        assert_eq!(poller.not_before, Some(NOW + 2 * CADENCE));
    }

    /// Negative control: use `retry_after` instead of the larger of the two and
    /// the 60s case waits 60s; use `backoff` alone and the 3-cadence case waits 2.
    #[test]
    fn a_longer_retry_after_wins_and_a_shorter_one_shortens_nothing() {
        assert_eq!(
            after_throttles(1, Some(3 * CADENCE)).not_before,
            Some(NOW + 3 * CADENCE)
        );
        assert_eq!(
            after_throttles(1, Some(60)).not_before,
            Some(NOW + 2 * CADENCE),
            "the backoff is a floor"
        );
        assert_eq!(
            after_throttles(3, Some(60)).not_before,
            Some(NOW + 8 * CADENCE)
        );
        assert_eq!(
            after_throttles(3, Some(9 * CADENCE)).not_before,
            Some(NOW + 9 * CADENCE),
            "the service may ask for more than the cap"
        );
    }

    /// The log says which of the two set the wait. Negative control: log the
    /// `retry-after` line whenever one is sent and the 60s half fails.
    #[test]
    fn a_429_logs_its_wait_and_says_retry_after_only_when_that_is_what_set_it() {
        let id = "codex-plan";
        let mut poller = Poller::default();
        let lines = record(&mut poller, id, Some(&throttled(Some(60))), NOW);
        assert_eq!(
            lines,
            [
                "plan usage: codex-plan read failed (rate-limited)",
                "plan usage: codex-plan backing off 1800s after 1 rate limit(s) in a row"
            ]
        );
        let lines = record(&mut poller, id, Some(&throttled(Some(5 * CADENCE))), NOW);
        assert_eq!(
            lines,
            [format!(
                "plan usage: codex-plan retry-after {}s",
                5 * CADENCE
            )],
            "an unchanged failure kind adds no `read failed` line"
        );
    }

    /// Negative control: leave `rate_limited` alone on success and the next 429
    /// waits 2h, not 30m.
    #[test]
    fn a_success_resets_the_count_and_the_wait() {
        let mut poller = after_throttles(2, None);
        assert_eq!(poller.rate_limited, 2);
        record(&mut poller, "claude-plan", None, NOW + 1);
        assert_eq!(poller.rate_limited, 0);
        assert_eq!(poller.not_before, None);
        record(&mut poller, "claude-plan", Some(&throttled(None)), NOW + 2);
        assert_eq!(poller.not_before, Some(NOW + 2 + 2 * CADENCE), "30m again");
    }

    /// Negative control: zero the count in the other-failure arm and the final
    /// 429 waits 1h, not 2h.
    #[test]
    fn other_failures_leave_the_count_and_wait_only_the_cadence() {
        let mut poller = after_throttles(2, None);
        let unavailable = failure(PlanErrorKind::Http { status: 503 });
        record(&mut poller, "claude-plan", Some(&unavailable), NOW + 10);
        assert_eq!(poller.rate_limited, 2, "a 503 is not a success");
        assert_eq!(poller.not_before, None, "and not a 429's backoff either");
        record(&mut poller, "claude-plan", Some(&throttled(None)), NOW + 20);
        assert_eq!(poller.rate_limited, 3);
        assert_eq!(poller.not_before, Some(NOW + 20 + 8 * CADENCE));
    }

    /// Negative controls: treat it like any failure and the first one waits the
    /// cadence; retry every one at once and the second is due too, which is a
    /// request on every pass.
    #[test]
    fn an_account_change_is_read_again_at_once_but_never_twice_in_a_row() {
        let id = "claude-plan";
        let mut poller = Poller::default();
        let changed = failure(PlanErrorKind::AccountChanged);
        record(&mut poller, id, Some(&changed), NOW);
        assert_eq!(poller.gate(true, NOW, CADENCE), Gate::Due);
        for at in [NOW + 1, NOW + 1 + CADENCE] {
            record(&mut poller, id, Some(&changed), at);
            assert_eq!(poller.gate(true, at, CADENCE), Gate::Wait(CADENCE));
        }
        // Any other outcome in between makes the next one a first again.
        let unavailable = failure(PlanErrorKind::Http { status: 503 });
        for between in [None, Some(&unavailable)] {
            record(&mut poller, id, between, NOW);
            assert_eq!(poller.gate(true, NOW, CADENCE), Gate::Wait(CADENCE));
            record(&mut poller, id, Some(&changed), NOW);
            assert_eq!(poller.gate(true, NOW, CADENCE), Gate::Due);
        }
    }

    #[test]
    fn a_reset_forgets_the_last_failure_so_the_next_one_logs_again() {
        let mut poller = Poller::default();
        let expired = failure(PlanErrorKind::SignInExpired);
        record(&mut poller, "claude-plan", Some(&expired), NOW);
        poller.reset();
        assert_eq!(
            record(&mut poller, "claude-plan", Some(&expired), NOW).len(),
            1
        );
    }

    #[test]
    fn a_result_from_before_a_reset_is_dropped_and_logs_nothing() {
        let mut p = Poller::default();
        let generation = p.begin(100);
        p.reset();
        assert_eq!(p.settle(generation, "claude-plan", None, 101, 900), None);
        assert!(!p.in_flight());
    }

    /// A stale failure also leaves the memory the next log line is decided
    /// against alone, and the schedule it would have moved.
    #[test]
    fn a_stale_failure_changes_no_memory_and_no_wait() {
        let mut p = Poller::default();
        let generation = p.begin(NOW);
        p.reset();
        let expired = failure(PlanErrorKind::SignInExpired);
        assert_eq!(
            p.settle(generation, "claude-plan", Some(&expired), NOW, CADENCE),
            None
        );
        assert_eq!(p.last_failure, None);
        assert_eq!(p.schedule(), Schedule::default());
    }

    /// Each field alone, and the edges: a wait up to the longest honest one is
    /// kept, one second past it is not.
    #[test]
    fn a_restored_time_is_kept_up_to_the_longest_honest_wait() {
        let longest = longest_wait_secs(CADENCE);
        assert_eq!(longest, 24 * 3_600, "a day beats 8 cadences at 15 minutes");
        assert_eq!(
            longest_wait_secs(4 * 3_600),
            32 * 3_600,
            "8 cadences beat a day at 4 hours"
        );
        let restored = |last_attempt, not_before| {
            let mut poller = Poller::default();
            let dropped = poller.restore(
                Schedule {
                    last_attempt,
                    not_before,
                    ..Schedule::default()
                },
                NOW,
                CADENCE,
            );
            (poller.last_attempt, poller.not_before, dropped)
        };
        assert_eq!(
            restored(Some(NOW), Some(NOW + longest)),
            (None, Some(NOW + longest), false)
        );
        assert_eq!(restored(Some(NOW + 1), None), (None, None, false));
        assert_eq!(restored(None, Some(NOW + longest + 1)), (None, None, true));
        assert_eq!(restored(None, None), (None, None, false));
    }

    #[test]
    fn the_gate_reads_nothing_while_off_or_parked_and_keeps_the_cadence() {
        let mut poller = Poller::default();
        assert_eq!(poller.gate(false, NOW, CADENCE), Gate::Off);
        assert_eq!(poller.gate(true, NOW, CADENCE), Gate::Due);

        poller.last_attempt = Some(NOW - 60);
        assert_eq!(poller.gate(true, NOW, CADENCE), Gate::Wait(CADENCE - 60));
        assert_eq!(poller.gate(true, NOW - 60 + CADENCE, CADENCE), Gate::Due);
        // Off outranks everything: a due provider that is off is still off.
        assert_eq!(poller.gate(false, NOW + CADENCE, CADENCE), Gate::Off);

        // A Retry-After past the cadence wins.
        poller.not_before = Some(NOW + 3_600);
        assert_eq!(
            poller.gate(true, NOW + CADENCE, CADENCE),
            Gate::Wait(3_600 - CADENCE)
        );

        poller.parked = true;
        assert_eq!(poller.gate(true, NOW + 7_200, CADENCE), Gate::Parked);
        assert_eq!(poller.gate(false, NOW + 7_200, CADENCE), Gate::Off);
    }

    /// The clock was set back further than the skew allowed: how long ago the last
    /// read was is unknown, so one is made, and the cadence runs from there.
    /// Negative control: add the cadence to any `last_attempt` and the wait is
    /// the hour plus the cadence.
    #[test]
    fn a_last_read_dated_ahead_of_the_clock_is_due_once() {
        let mut poller = Poller::default();
        record(&mut poller, "claude-plan", None, NOW + 3_600);
        assert_eq!(poller.gate(true, NOW, CADENCE), Gate::Due);
        // Read by the corrected clock, which every pass now agrees with.
        record(&mut poller, "claude-plan", None, NOW);
        for later in [0, 1, 60, CADENCE - 1] {
            assert_eq!(
                poller.gate(true, NOW + later, CADENCE),
                Gate::Wait(CADENCE - later)
            );
        }
        // A clock nudged by a few seconds keeps its schedule.
        let skew = FUTURE_SKEW_SECS;
        assert_eq!(
            poller.gate(true, NOW - skew, CADENCE),
            Gate::Wait(CADENCE + skew)
        );
        assert_eq!(poller.gate(true, NOW - skew - 1, CADENCE), Gate::Due);
    }

    /// No 429 asks for longer than [`longest_wait_secs`], so a wait that ends
    /// later than that was set by a clock since corrected. One that could be
    /// honest is kept, however the last read is dated.
    #[test]
    fn a_429s_wait_ends_within_the_longest_there_is_whatever_the_clock_did() {
        let longest = longest_wait_secs(CADENCE);
        let day = throttled(Some(MAX_RETRY_AFTER_SECS));
        let mut poller = Poller::default();
        record(&mut poller, "claude-plan", Some(&day), NOW);
        let skew = FUTURE_SKEW_SECS;
        assert_eq!(
            poller.gate(true, NOW - skew, CADENCE),
            Gate::Wait(longest + skew)
        );
        assert_eq!(poller.gate(true, NOW - skew - 1, CADENCE), Gate::Due);
        assert_eq!(
            poller.gate(true, NOW - 365 * 86_400, CADENCE),
            Gate::Due,
            "a year's wait is nobody's"
        );

        // Half an hour's wait, and a clock an hour fast when it was set.
        let mut poller = Poller::default();
        record(
            &mut poller,
            "claude-plan",
            Some(&throttled(None)),
            NOW + 3_600,
        );
        assert_eq!(
            poller.gate(true, NOW, CADENCE),
            Gate::Wait(3_600 + 2 * CADENCE),
            "a 429 is not asked again early"
        );
    }

    /// An operator's check is owed one read, and starting it pays it.
    #[test]
    fn a_check_is_forced_until_its_read_starts() {
        let mut poller = Poller::default();
        assert!(!poller.forced(), "due is not asked for");
        record(&mut poller, "claude-plan", None, NOW);
        poller.force_due();
        assert!(poller.forced());
        poller.begin(NOW);
        assert!(!poller.forced());
        // Asked again while that read is out: it is owed another.
        poller.force_due();
        assert!(poller.forced());
        poller.reset();
        assert!(!poller.forced(), "turned off, nothing is owed");
    }

    /// What the gate waits on and what Settings may call a running 429 are one
    /// answer.
    #[test]
    fn a_429s_wait_is_running_only_while_the_gate_keeps_it() {
        let mut poller = Poller::default();
        assert_eq!(poller.rate_limited_until(NOW, CADENCE), None);
        let limited = failure(PlanErrorKind::RateLimited {
            retry_after_secs: None,
        });
        record(&mut poller, "claude-plan", Some(&limited), NOW);
        let end = NOW + 2 * CADENCE;
        let earliest = end - FUTURE_SKEW_SECS - longest_wait_secs(CADENCE);
        for (now, until) in [
            (NOW, Some(end)),
            (end - 1, Some(end)),
            (end, None),
            // The clock was set back: up to the longest wait it may be honest.
            (earliest, Some(end)),
            (earliest - 1, None),
        ] {
            assert_eq!(poller.rate_limited_until(now, CADENCE), until);
            let waits = matches!(poller.gate(true, now, CADENCE), Gate::Wait(_));
            assert_eq!(waits, until.is_some());
        }
    }
}
