//! Which account a provider's figures belong to, and what happens to them and
//! to the read schedule when another one signs in. The app and the agent share
//! these rules, as they share the schedule ([`crate::poller`]).
//!
//! An [`Account`] holds no figures: the caller does, and is told when to drop
//! them. No I/O and no clock: the caller asks the machine who is signed in and
//! makes the read ([`crate::machine`]), and `now` is an argument.

use crate::identity::{Fingerprint, Identity};
use crate::machine::Identified;
use crate::poller::Poller;
use crate::schedule::Schedule;
use crate::statusline::StatusLine;
use crate::{PlanErrorKind, PlanUsage, PlanUsageError, Provider};

/// One provider's read schedule and the account its figures belong to.
#[derive(Debug, Default)]
pub struct Account {
    /// When it may next be read, its backoff and its park.
    poller: Poller,
    /// The account the figures belong to, and since when. Unknown while the
    /// provider is off, and always for one that names no account.
    identity: Identity,
    /// Whether the latest look named an account. `identity` outlives a look that
    /// named nobody, which is no proof the same account is still signed in.
    named: bool,
    /// When the account was last found to be `identity`'s, by a look or a read.
    /// Not restored at launch: nobody has looked yet.
    named_at: Option<u64>,
    /// The last account that was switched away from inside a 429's wait, and the
    /// schedule that wait is in. In memory only, and one account at most.
    departed: Option<(Fingerprint, Schedule)>,
}

/// What a finished read came to, and the log lines it earns.
#[derive(Debug)]
pub struct Settled {
    pub result: Result<PlanUsage, PlanUsageError>,
    pub lines: Vec<String>,
}

impl Account {
    /// When the provider may next be read, its backoff and its park.
    #[must_use]
    pub fn poller(&self) -> &Poller {
        &self.poller
    }

    /// For starting a read and for an operator's Check. A reset goes through
    /// [`reset`](Self::reset), which forgets whose it was too.
    pub fn poller_mut(&mut self) -> &mut Poller {
        &mut self.poller
    }

    /// The account the figures belong to, and since when.
    #[must_use]
    pub fn identity(&self) -> Identity {
        self.identity
    }

    /// The account the latest look found signed in, unknown when it named nobody.
    /// What to ask by before leaving a read to another machine: held to an
    /// account that is no longer named, the sign-in here might never be read.
    #[must_use]
    pub fn signed_in(&self) -> Identity {
        if self.named {
            self.identity
        } else {
            Identity::default()
        }
    }

    /// Takes one look at who is signed in. `holds_reading` is whether the caller
    /// holds figures. True: they are not this account's, and the caller must
    /// drop them and any status line it holds.
    ///
    /// That is when a known account was replaced, and when the first account is
    /// seen after figures read for nobody. The wait was not this account's
    /// either, so the provider is due, with two exceptions:
    ///
    /// - one parked by a refused keychain stays parked, since only the operator
    ///   asks that prompt again;
    /// - an account that comes back inside the 429 wait it left is held to what
    ///   is left of it, with its count, rather than asked again inside its own
    ///   `Retry-After`. One account is remembered, until [`reset`](Self::reset)
    ///   or a relaunch.
    ///
    /// With no figures held, the first account seen changes no wait: one restored
    /// from a file that names no account may well be its own. Seeing nobody
    /// changes nothing.
    ///
    /// `now` is also the time of the look ([`accepts_status_line`]), so it must be
    /// taken before the machine is asked: a status line from before it was then
    /// written under the account the machine goes on to name.
    ///
    /// [`accepts_status_line`]: Self::accepts_status_line
    pub fn note(&mut self, seen: Option<Fingerprint>, holds_reading: bool, now: u64) -> bool {
        self.named = seen.is_some();
        if self.named {
            self.named_at = Some(now);
        }
        let before = self.identity.fingerprint;
        let replaced = self.identity.note(seen, now);
        let unattributed = before.is_none() && holds_reading;
        if !(replaced || (unattributed && seen.is_some())) {
            return false;
        }
        let waiting = |schedule: &Schedule| schedule.not_before.is_some_and(|at| at > now);
        // Taken even when it is not put back: once the account is here again, its
        // own reads say when it may be asked.
        let returning = self
            .departed
            .take_if(|(whose, _)| Some(*whose) == seen)
            .map(|(_, schedule)| schedule)
            .filter(waiting);
        if !self.poller.is_parked() {
            let left = self.poller.schedule();
            if let Some(before) = before.filter(|_| waiting(&left)) {
                self.departed = Some((before, left));
            }
            self.poller.restart();
            if let Some(schedule) = returning {
                self.poller.resume(schedule);
            }
        }
        true
    }

    /// Records a finished read ([`Poller::settle`]) and says what it means. A
    /// reading for another account than the known one is
    /// [`PlanErrorKind::AccountChanged`]. One that names nobody is kept and
    /// forgets the known account, and one that names the first account adopts it.
    ///
    /// `None` when `generation` is stale: the provider was reset while the read
    /// was in flight, so nothing is recorded and the result must be dropped.
    /// `id` names the provider in the log lines.
    pub fn settle(
        &mut self,
        generation: u64,
        provider: Provider,
        id: &str,
        outcome: Result<Identified, PlanUsageError>,
        now: u64,
        cadence_secs: u64,
    ) -> Option<Settled> {
        let outcome = outcome.and_then(|read| {
            if self.identity.accepts(read.fingerprint) {
                Ok(read)
            } else {
                Err(PlanUsageError::new(provider, PlanErrorKind::AccountChanged))
            }
        });
        let lines =
            self.poller
                .settle(generation, id, outcome.as_ref().err(), now, cadence_secs)?;
        let result = outcome.map(|read| {
            // Accepted, so this is the account already known, the first one
            // seen, or nobody: the next switch is judged against it.
            self.identity.attribute(read.fingerprint, now);
            self.named_at = read.fingerprint.map(|_| now);
            read.usage
        });
        Some(Settled { result, lines })
    }

    /// Whether a status line may stand for the account now signed in. The file
    /// does not say whose figures it holds, so it is taken only when it was
    /// written while that account is known to have been signed in: no earlier than
    /// it was first seen, or it may be the previous account's, and no later than
    /// the last look that named it, or it may be the next one's. With no account
    /// known, any is.
    #[must_use]
    pub fn accepts_status_line(&self, line: &StatusLine) -> bool {
        self.identity
            .since
            .is_none_or(|since| line.written_at >= since && !self.written_since_the_look(line))
    }

    fn written_since_the_look(&self, line: &StatusLine) -> bool {
        self.named_at.is_none_or(|look| line.written_at > look)
    }

    /// The status line to hold once the file has been read as `read`: that one
    /// when it is accepted ([`accepts_status_line`](Self::accepts_status_line)).
    /// One written since the last look has to wait for the next, and `held` stays
    /// meanwhile. Claude Code can rewrite the file every few seconds, so without
    /// that there would hardly ever be one to show. Otherwise none.
    #[must_use]
    pub fn status_line_to_hold(
        &self,
        held: Option<StatusLine>,
        read: Option<StatusLine>,
    ) -> Option<StatusLine> {
        let read = read?;
        if self.accepts_status_line(&read) {
            Some(read)
        } else if self.written_since_the_look(&read) {
            held.filter(|held| self.accepts_status_line(held))
        } else {
            None
        }
    }

    /// Back to "off": no schedule, not parked, and nobody's, the departed
    /// account's wait included. A read in flight is dropped when it lands
    /// ([`Poller::reset`]).
    pub fn reset(&mut self) {
        self.poller.reset();
        self.identity = Identity::default();
        self.named = false;
        self.named_at = None;
        self.departed = None;
    }

    /// The part of this that outlives a relaunch: the schedule, and whose it is.
    /// Not the departed account's wait.
    #[must_use]
    pub fn schedule(&self) -> Schedule {
        Schedule {
            identity: self.identity.fingerprint,
            identity_since: self.identity.since,
            ..self.poller.schedule()
        }
    }

    /// Puts a persisted schedule back, at launch, and whose it was whatever
    /// became of its wait. Returns whether a time the file cannot honestly hold
    /// was dropped ([`Poller::restore`]).
    ///
    /// For a provider whose reader names no account, clear `identity` first: one
    /// in a hand-edited file is nobody's.
    pub fn restore(&mut self, schedule: Schedule, now: u64, cadence_secs: u64) -> bool {
        self.identity = Identity {
            fingerprint: schedule.identity,
            // An account is never without a time, which is what keeps an older
            // status line off its card, and never one in the future, which would
            // keep every status line off it.
            since: schedule
                .identity
                .map(|_| schedule.identity_since.map_or(now, |since| since.min(now))),
        };
        self.named_at = None;
        self.poller.restore(schedule, now, cadence_secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::fingerprint;
    use crate::poller::Gate;

    const NOW: u64 = 1_792_843_200; // 2026-10-24T12:00:00Z
    const CADENCE: u64 = 15 * 60;
    const ID: &str = "claude-plan";

    fn print(account: &str) -> Option<Fingerprint> {
        fingerprint(Provider::Claude, [account, "org-1"])
    }

    fn failure(kind: PlanErrorKind) -> PlanUsageError {
        PlanUsageError::new(Provider::Claude, kind)
    }

    fn reading_for(whose: Option<Fingerprint>) -> Result<Identified, PlanUsageError> {
        Ok(Identified {
            usage: PlanUsage::default(),
            fingerprint: whose,
        })
    }

    /// One whole read: begun and settled at `now`.
    fn read(
        account: &mut Account,
        outcome: Result<Identified, PlanUsageError>,
        now: u64,
    ) -> Settled {
        let generation = account.poller_mut().begin(now);
        account
            .settle(generation, Provider::Claude, ID, outcome, now, CADENCE)
            .expect("the generation is current")
    }

    fn throttled(retry_after_secs: u64) -> Result<Identified, PlanUsageError> {
        Err(failure(PlanErrorKind::RateLimited {
            retry_after_secs: Some(retry_after_secs),
        }))
    }

    fn gate(account: &Account, now: u64) -> Gate {
        account.poller().gate(true, now, CADENCE)
    }

    /// `acct-1` signed in at `NOW` and told at once to wait four hours, twice in
    /// a row.
    fn told_to_wait() -> Account {
        let mut account = Account::default();
        assert!(!account.note(print("acct-1"), false, NOW));
        for _ in 0..2 {
            read(&mut account, throttled(4 * 3_600), NOW);
        }
        assert_eq!(gate(&account, NOW), Gate::Wait(4 * 3_600));
        account
    }

    /// Negative controls: remember nothing in `note` and the return is `Due`;
    /// remember only the wait and the next 429's backoff is the first rung.
    #[test]
    fn a_switch_away_and_back_keeps_the_first_accounts_wait() {
        let mut account = told_to_wait();
        assert!(account.note(print("acct-2"), false, NOW + 60));
        assert_eq!(
            gate(&account, NOW + 60),
            Gate::Due,
            "the wait was not acct-2's"
        );
        assert!(!account.poller().is_rate_limited());
        // A third account with no wait of its own does not push the first out.
        read(&mut account, reading_for(print("acct-2")), NOW + 60);
        assert!(account.note(print("acct-3"), true, NOW + 120));
        assert_eq!(gate(&account, NOW + 120), Gate::Due);

        assert!(account.note(print("acct-1"), false, NOW + 180));
        assert_eq!(gate(&account, NOW + 180), Gate::Wait(4 * 3_600 - 180));
        assert!(account.poller().is_rate_limited(), "its latest read was");
        assert_eq!(account.schedule().rate_limited, 2);
        assert_eq!(account.identity().since, Some(NOW + 180));

        // Put back once: a read since then is what the next switch goes by.
        read(
            &mut account,
            reading_for(print("acct-1")),
            NOW + 4 * 3_600 - 60,
        );
        assert!(account.note(print("acct-2"), true, NOW + 4 * 3_600 - 50));
        assert!(account.note(print("acct-1"), false, NOW + 4 * 3_600 - 40));
        assert_eq!(gate(&account, NOW + 4 * 3_600 - 40), Gate::Due);
    }

    /// Two accounts both told to wait: each is held to its own.
    #[test]
    fn two_waiting_accounts_each_keep_their_own_wait() {
        let mut account = told_to_wait();
        account.note(print("acct-2"), false, NOW + 60);
        read(&mut account, throttled(7_200), NOW + 60);
        account.note(print("acct-1"), false, NOW + 120);
        assert_eq!(gate(&account, NOW + 120), Gate::Wait(4 * 3_600 - 120));
        account.note(print("acct-2"), false, NOW + 180);
        assert_eq!(gate(&account, NOW + 180), Gate::Wait(7_200 - 120));
        assert_eq!(account.schedule().rate_limited, 1);
    }

    /// Negative control: put a wait back without looking at `now` and the
    /// account comes back as rate-limited, with a count of 2.
    #[test]
    fn a_returning_account_whose_wait_ran_out_is_read_at_once() {
        let over = NOW + 4 * 3_600;
        let mut account = told_to_wait();
        account.note(print("acct-2"), false, NOW + 60);
        assert!(account.note(print("acct-1"), false, over));
        assert_eq!(gate(&account, over), Gate::Due);
        assert!(!account.poller().is_rate_limited());
        assert_eq!(account.schedule().rate_limited, 0);
    }

    /// Negative control: leave the departed account out of `reset` and the last
    /// gate waits.
    #[test]
    fn turning_off_forgets_the_departed_account_too() {
        let mut account = told_to_wait();
        account.note(print("acct-2"), false, NOW + 60);
        account.reset();
        assert_eq!(account.identity(), Identity::default());
        assert_eq!(account.schedule(), Schedule::default());

        account.note(print("acct-2"), false, NOW + 120);
        assert!(account.note(print("acct-1"), false, NOW + 180));
        assert_eq!(gate(&account, NOW + 180), Gate::Due);
    }

    /// A refused keychain is not asked again because someone else signed in, and
    /// a remembered wait does not replace the refusal. Negative control: reset the
    /// poller on every switch and the second gate is `Due`.
    #[test]
    fn a_parked_provider_stays_parked_through_a_switch() {
        let mut account = told_to_wait();
        account.note(print("acct-2"), false, NOW + 60);
        let refused = failure(PlanErrorKind::KeychainRefused);
        read(&mut account, Err(refused), NOW + 60);
        assert_eq!(gate(&account, NOW + 60), Gate::Parked);
        for (case, id, held) in [
            ("a third", "acct-3", true),
            ("the first again", "acct-1", false),
        ] {
            assert!(account.note(print(id), held, NOW + 120));
            assert_eq!(gate(&account, NOW + 120), Gate::Parked, "{case}");
            assert!(!account.poller().is_rate_limited(), "{case}");
            assert_eq!(account.identity().fingerprint, print(id));
        }
    }

    /// Negative control: count only a replaced account as a switch and the first
    /// account seen inherits nobody's figures.
    #[test]
    fn figures_read_for_nobody_are_dropped_when_an_account_appears() {
        let mut account = Account::default();
        assert!(read(&mut account, reading_for(None), NOW).result.is_ok());
        assert!(!account.note(None, true, NOW + 60), "nobody is no account");
        assert_eq!(gate(&account, NOW + 60), Gate::Wait(CADENCE - 60));
        assert!(account.note(print("acct-1"), true, NOW + 60));
        assert_eq!(gate(&account, NOW + 60), Gate::Due);
        assert!(!account.note(print("acct-1"), true, NOW + 61), "once");
    }

    /// A file from before accounts were kept: the wait may well be this one's.
    /// Negative control: treat every first account as a switch and it is gone.
    #[test]
    fn a_restored_wait_survives_the_first_account_seen() {
        let saved = Schedule {
            rate_limited: 2,
            not_before: Some(NOW + 3_600),
            last_was_rate_limited: true,
            ..Schedule::default()
        };
        let mut account = Account::default();
        assert!(!account.restore(saved, NOW, CADENCE));
        assert!(!account.note(print("acct-1"), false, NOW));
        assert_eq!(gate(&account, NOW), Gate::Wait(3_600));
        assert_eq!(
            account.schedule(),
            Schedule {
                identity: print("acct-1"),
                identity_since: Some(NOW),
                ..saved
            }
        );
    }

    /// Negative controls: skip `accepts` and the second account's figures are
    /// `Ok`; leave `None` unattributed and the last identity is still acct-1.
    #[test]
    fn a_reading_for_another_account_is_refused_and_one_for_nobody_is_kept() {
        let mut account = Account::default();
        assert!(read(&mut account, reading_for(print("acct-1")), NOW)
            .result
            .is_ok());
        let first = Identity {
            fingerprint: print("acct-1"),
            since: Some(NOW),
        };
        assert_eq!(account.identity(), first, "the first one is adopted");

        let other = read(&mut account, reading_for(print("acct-2")), NOW + CADENCE);
        assert_eq!(
            other.result.unwrap_err().kind,
            PlanErrorKind::AccountChanged
        );
        assert_eq!(
            other.lines,
            ["plan usage: claude-plan read failed (account-changed)"]
        );
        assert_eq!(account.identity(), first);
        assert_eq!(gate(&account, NOW + CADENCE), Gate::Due, "tried again");

        let nobodys = read(&mut account, reading_for(None), NOW + CADENCE);
        assert!(nobodys.result.is_ok());
        assert_eq!(account.identity(), Identity::default());
    }

    /// Negative control: attribute before asking the poller and the reset
    /// account has an identity again.
    #[test]
    fn a_result_from_before_a_reset_is_dropped_and_attributes_nothing() {
        let mut account = Account::default();
        let generation = account.poller_mut().begin(NOW);
        account.reset();
        let late = account.settle(
            generation,
            Provider::Claude,
            ID,
            reading_for(print("acct-1")),
            NOW,
            CADENCE,
        );
        assert!(late.is_none());
        assert_eq!(account.identity(), Identity::default());
    }

    fn written(written_at: u64) -> StatusLine {
        StatusLine {
            written_at,
            five_hour: None,
            seven_day: None,
        }
    }

    #[test]
    fn a_status_line_older_than_the_account_is_not_accepted() {
        let mut account = Account::default();
        assert!(account.accepts_status_line(&written(0)), "nobody is known");
        account.note(print("acct-1"), false, NOW);
        assert!(!account.accepts_status_line(&written(NOW - 1)));
        assert!(account.accepts_status_line(&written(NOW)));
    }

    /// The account is looked at once a minute and the file is read far more
    /// often, so a line written since the last look may be the next account's.
    /// Negative control: ask only whether it is older than the account and the
    /// first assertion fails.
    #[test]
    fn a_status_line_written_since_the_last_look_waits_for_the_next_one() {
        let mut account = Account::default();
        account.note(print("acct-1"), false, NOW);
        assert!(!account.accepts_status_line(&written(NOW + 1)));
        account.note(print("acct-1"), false, NOW + 60);
        assert!(account.accepts_status_line(&written(NOW + 1)));
        assert!(account.accepts_status_line(&written(NOW + 60)));

        // A look that names nobody vouches for nothing newer, and takes nothing
        // back.
        account.note(None, false, NOW + 120);
        assert!(account.accepts_status_line(&written(NOW + 60)));
        assert!(!account.accepts_status_line(&written(NOW + 61)));

        // Written under acct-2 before anyone looked: nobody's, then and later.
        account.note(print("acct-2"), false, NOW + 180);
        assert!(!account.accepts_status_line(&written(NOW + 150)));
        account.note(print("acct-2"), false, NOW + 240);
        assert!(!account.accepts_status_line(&written(NOW + 150)));
        assert!(account.accepts_status_line(&written(NOW + 200)));
    }

    /// Claude Code rewrites the file every few seconds, so at any moment it is
    /// newer than the last look. Negative control: hold nothing while the file is
    /// too new and the card loses its figures between looks.
    #[test]
    fn a_line_too_new_to_take_leaves_the_one_held() {
        let line = |at| Some(written(at));
        let mut account = Account::default();
        assert_eq!(account.status_line_to_hold(None, line(5)), line(5));
        account.note(print("acct-1"), false, NOW);
        assert_eq!(account.status_line_to_hold(None, line(NOW)), line(NOW));
        assert_eq!(
            account.status_line_to_hold(line(NOW), line(NOW + 3)),
            line(NOW)
        );
        assert_eq!(account.status_line_to_hold(None, line(NOW + 3)), None);
        // A file that is gone, or is older than the account, is not stood in for.
        assert_eq!(account.status_line_to_hold(line(NOW), None), None);
        assert_eq!(account.status_line_to_hold(line(NOW), line(NOW - 1)), None);
        // Nor does one from before a switch outlive it.
        account.note(print("acct-2"), false, NOW + 60);
        assert_eq!(account.status_line_to_hold(line(NOW), line(NOW + 63)), None);
    }

    /// A read names the account too, at the time it was begun.
    #[test]
    fn a_read_that_names_the_account_counts_as_a_look() {
        let mut account = Account::default();
        assert!(account.accepts_status_line(&written(NOW + 30)), "nobody");
        read(&mut account, reading_for(print("acct-1")), NOW);
        assert!(account.accepts_status_line(&written(NOW)));
        assert!(!account.accepts_status_line(&written(NOW + 30)));
        // Kept as nobody's, so any file is taken again.
        read(&mut account, reading_for(None), NOW + CADENCE);
        assert!(account.accepts_status_line(&written(NOW + 2 * CADENCE)));
    }

    /// A file that names an account and no honest time for it: it has been seen
    /// since this launch, so an older status line may be someone else's and a
    /// newer one is not. Negative controls: restore the time as it stands and a
    /// missing one takes the older file, one in the future refuses the newer.
    #[test]
    fn an_account_restored_without_an_honest_time_counts_from_the_launch() {
        for identity_since in [None, Some(NOW + 365 * 86_400)] {
            let mut account = Account::default();
            account.restore(
                Schedule {
                    identity: print("acct-1"),
                    identity_since,
                    ..Schedule::default()
                },
                NOW,
                CADENCE,
            );
            assert_eq!(account.identity().fingerprint, print("acct-1"));
            assert!(
                !account.accepts_status_line(&written(NOW + 30)),
                "nobody has looked since the launch"
            );
            account.note(print("acct-1"), false, NOW + 60);
            assert!(!account.accepts_status_line(&written(NOW - 1)));
            assert!(account.accepts_status_line(&written(NOW + 30)));
        }
    }

    /// Signing in to another account and pressing Check is one thing to do, so
    /// the switch may not lose the check.
    #[test]
    fn a_switch_keeps_the_check_the_operator_asked_for() {
        let mut account = Account::default();
        account.note(print("acct-1"), false, NOW);
        account.poller_mut().force_due();
        assert!(account.note(print("acct-2"), false, NOW + 60));
        assert!(account.poller().forced());
        assert_eq!(gate(&account, NOW + 60), Gate::Due);
        account.reset();
        assert!(!account.poller().forced());
    }
}
