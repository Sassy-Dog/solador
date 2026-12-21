//! Which reading a plan card shows, when several machines report the same
//! subscription: the rule of the spec's "Choosing the reading for a card".
//!
//! Pure on purpose: it takes `now` and never reads a clock, and it does no I/O.
//! Like [`crate::plan_usage`] it mirrors the app's types rather than depending
//! on `crates/subscription`.
//!
//! # The rule
//!
//! Sources are grouped by the subscription's fingerprint, this machine's
//! included. Within a group:
//!
//! 1. A current full reading wins; of several, the newest.
//! 2. Otherwise the newest of everything: an older full reading or a status
//!    line.
//! 3. The winner is used whole. Figures from two readings are never mixed; only
//!    the plan's **name**, a label and not a figure, may come from another
//!    reading of the group, one that held no figures included
//!    ([`Source::plan_name`]).
//!
//! A tie goes to the earlier source, so the result never depends on anything
//! but the sources' order and their readings.
//!
//! A reading dated ahead of the clock ([`dated_ahead`]) is left out of all of
//! this: the clock was set back since it was taken, so its age is not known.
//! With nothing else its card is one with no figures.
//!
//! A source with no fingerprint is never merged with a keyed one. It is its own
//! group per machine, and a source with neither a fingerprint nor figures makes
//! a card only when no other source supplies one.
//!
//! # Warnings
//!
//! A card warns only when **no** source of its group has current figures, full
//! or status line. A failure beside a current reading is silent.
//!
//! # Identity
//!
//! A card's [`Card::id`] depends on the base ID and the fingerprint (or the
//! host) alone, never on order, ages or names: the frontend keeps a card's
//! expanded state by it.

use crate::plan_usage::{countdown, provider_label, status_line_note, Plan};

/// How long a status line's figures count as current, whichever machine wrote
/// them.
pub const STATUS_LINE_CURRENT_SECS: u64 = 1_800;

/// How far ahead of the clock a reading may be dated and still count, as zero
/// seconds old. `subscription::statusline::FUTURE_SKEW_SECS` is the same
/// tolerance for the read schedule and the wire; a test in the app, which has
/// both, holds them equal.
pub const FUTURE_SKEW_SECS: u64 = 60;

/// How many hex characters of the fingerprint a card's ID carries.
const ID_KEY_CHARS: usize = 12;

/// The machine a reading came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MachineRef {
    /// The machine the cockpit runs on.
    This,
    /// A host reached through its agent.
    Host { id: String, name: String },
}

/// One reading's figures and when they were read, in Unix seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Figures {
    pub plan: Plan,
    pub read_at: u64,
}

/// What one machine reports for one provider.
///
/// `key` is the fingerprint's 64 hex. Sources arrive in display order: this
/// machine, then Settings' host order.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub machine: MachineRef,
    pub key: Option<String>,
    /// The plan's name from the latest read, figures or none. The last resort
    /// for the card's title: a reading with figures names it first.
    pub plan_name: Option<String>,
    /// The cadence this source reads at; a full reading is current for twice it.
    pub interval_secs: u64,
    pub full: Option<Figures>,
    pub status_line: Option<Figures>,
    pub error: Option<String>,
    /// Something to say about how this source is read, while its read works:
    /// no failure, so it never warns and hides nothing.
    pub note: Option<String>,
}

/// Which kind of reading a card shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Full,
    StatusLine,
}

/// Why a card's figures cannot be trusted as current, and whose read failed.
#[derive(Debug, Clone, PartialEq)]
pub struct Warning {
    pub machine: MachineRef,
    /// The failure's words, or `None` for figures that are merely old.
    pub error: Option<String>,
}

/// One subscription.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub id: String,
    /// The card's title: `title`, and the machine whose reading it shows when
    /// another card has the same one.
    pub label: String,
    /// The provider and plan alone (`Claude · Ultra`).
    pub title: String,
    /// The machine whose reading the card shows.
    pub machine: MachineRef,
    /// This machine's reading names no account and stands beside other cards,
    /// so its note says whose it is, as a host's always does.
    pub unidentified_here: bool,
    pub figures: Option<(Kind, Figures)>,
    /// How long after `figures`' `read_at` they still count as current.
    pub current_for_secs: u64,
    pub warning: Option<Warning>,
    /// The first of its sources' [`Source::note`]s, whichever source's figures
    /// it shows.
    pub note: Option<String>,
}

/// Whether a reading taken at `read_at` is dated so far after `now` that its age
/// cannot be told. At age zero it would beat every true reading until the clock
/// caught up.
#[must_use]
pub fn dated_ahead(read_at: u64, now: u64) -> bool {
    read_at > now.saturating_add(FUTURE_SKEW_SECS)
}

/// `true` when `source`'s full reading is no older than twice its interval, and
/// not [`dated_ahead`]. The arithmetic saturates.
#[must_use]
pub fn is_current(source: &Source, now: u64) -> bool {
    source.full.as_ref().is_some_and(|f| {
        !dated_ahead(f.read_at, now) && age(f, now) <= source.interval_secs.saturating_mul(2)
    })
}

/// How old a reading is. One dated a moment after `now` is zero seconds old.
fn age(figures: &Figures, now: u64) -> u64 {
    now.saturating_sub(figures.read_at)
}

/// What a source's subscription is grouped by.
#[derive(PartialEq, Eq)]
enum GroupKey<'a> {
    Fingerprint(&'a str),
    /// No fingerprint: one group per machine, never merged with a keyed one.
    Machine(&'a MachineRef),
}

/// One reading a group could show.
struct Candidate<'a> {
    source: &'a Source,
    kind: Kind,
    figures: &'a Figures,
    current: bool,
}

/// The group's readings, but for any [`dated_ahead`].
fn candidates<'a>(group: &[&'a Source], now: u64) -> Vec<Candidate<'a>> {
    let mut out = Vec::new();
    for &source in group {
        if let Some(figures) = &source.full {
            out.push(Candidate {
                source,
                kind: Kind::Full,
                figures,
                current: is_current(source, now),
            });
        }
        if let Some(figures) = &source.status_line {
            out.push(Candidate {
                source,
                kind: Kind::StatusLine,
                figures,
                current: age(figures, now) <= STATUS_LINE_CURRENT_SECS,
            });
        }
    }
    out.retain(|c| !dated_ahead(c.figures.read_at, now));
    out
}

/// The newest of `candidates`, the earliest of equals.
fn newest<'a, 'b>(candidates: impl Iterator<Item = &'b Candidate<'a>>) -> Option<&'b Candidate<'a>>
where
    'a: 'b,
{
    candidates.fold(None, |best: Option<&Candidate>, c| match best {
        Some(b) if b.figures.read_at >= c.figures.read_at => Some(b),
        _ => Some(c),
    })
}

fn card_id(base_id: &str, group: &[&Source]) -> String {
    let first = group[0];
    match &first.key {
        Some(key) => {
            let short: String = key.chars().take(ID_KEY_CHARS).collect();
            format!("{base_id}:{short}")
        }
        None => match &first.machine {
            MachineRef::This => base_id.to_owned(),
            MachineRef::Host { id, .. } => format!("{base_id}:host-{id}"),
        },
    }
}

fn card(base_id: &str, provider: &str, group: &[&Source], now: u64) -> Card {
    let all = candidates(group, now);
    let winner = newest(all.iter().filter(|c| c.current && c.kind == Kind::Full))
        .or_else(|| newest(all.iter()));
    let failed = group.iter().find(|s| s.error.is_some());

    let name = winner
        .and_then(|w| w.figures.plan.name.as_deref())
        .or_else(|| {
            newest(all.iter().filter(|c| c.figures.plan.name.is_some()))
                .and_then(|c| c.figures.plan.name.as_deref())
        })
        .or_else(|| group.iter().find_map(|s| s.plan_name.as_deref()));
    let machine = winner
        .map(|w| &w.source.machine)
        .or_else(|| failed.map(|s| &s.machine))
        .unwrap_or(&group[0].machine)
        .clone();

    let warning = if all.iter().any(|c| c.current) {
        None
    } else if let Some(s) = failed {
        Some(Warning {
            machine: s.machine.clone(),
            error: s.error.clone(),
        })
    } else {
        winner.map(|w| Warning {
            machine: w.source.machine.clone(),
            error: None,
        })
    };

    let title = provider_label(provider, name);
    Card {
        id: card_id(base_id, group),
        label: title.clone(),
        title,
        machine,
        unidentified_here: false,
        current_for_secs: winner.map_or(0, |w| match w.kind {
            Kind::Full => w.source.interval_secs.saturating_mul(2),
            Kind::StatusLine => STATUS_LINE_CURRENT_SECS,
        }),
        figures: winner.map(|w| (w.kind, w.figures.clone())),
        warning,
        note: group.iter().find_map(|s| s.note.clone()),
    }
}

/// One card per subscription, in the order the sources first name it.
///
/// `base_id` is the provider's card ID (`claude-plan`) and `provider` its title
/// word (`Claude`). Two cards with the same title each add their machine, so
/// `Claude · Ultra` becomes `Claude · Ultra · studio-mac`.
#[must_use]
pub fn cards(base_id: &str, provider: &str, sources: &[Source], now: u64) -> Vec<Card> {
    // A source with neither a fingerprint nor figures speaks only in Settings,
    // unless it is all there is.
    let has_say = |s: &Source| s.key.is_some() || s.full.is_some() || s.status_line.is_some();
    let heard = sources.iter().any(has_say);

    let mut groups: Vec<(GroupKey, Vec<&Source>)> = Vec::new();
    for source in sources.iter().filter(|s| !heard || has_say(s)) {
        let key = match &source.key {
            Some(key) => GroupKey::Fingerprint(key),
            None => GroupKey::Machine(&source.machine),
        };
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, members)) => members.push(source),
            None => groups.push((key, vec![source])),
        }
    }

    let mut out: Vec<Card> = groups
        .iter()
        .map(|(_, members)| card(base_id, provider, members, now))
        .collect();

    let titles: Vec<String> = out.iter().map(|c| c.title.clone()).collect();
    for (card, (key, _)) in out.iter_mut().zip(&groups) {
        if titles.iter().filter(|t| **t == card.title).count() > 1 {
            card.label = format!("{} · {}", card.title, machine_name(&card.machine));
        }
        card.unidentified_here = titles.len() > 1 && *key == GroupKey::Machine(&MachineRef::This);
    }
    out
}

fn machine_name(machine: &MachineRef) -> &str {
    match machine {
        MachineRef::This => "This machine",
        MachineRef::Host { name, .. } => name,
    }
}

/// Where a card's figures come from and how old they are, or `None` when the
/// card has none, or they are this machine's own full reading, which needs no
/// note. A reading of this machine's that names no account is labelled as a
/// host's is while it stands beside another card ([`Card::unidentified_here`]).
#[must_use]
pub fn figures_note(card: &Card, now: u64) -> Option<String> {
    let (kind, figures) = card.figures.as_ref()?;
    let age = age(figures, now);
    let from = match &card.machine {
        MachineRef::Host { name, .. } => Some(name.as_str()),
        MachineRef::This => card.unidentified_here.then_some("this machine"),
    };
    match (from, kind) {
        (None, Kind::Full) => None,
        (None, Kind::StatusLine) => Some(status_line_note(age)),
        (Some(name), Kind::Full) => Some(format!("from {name} · {} ago", countdown(age))),
        (Some(name), Kind::StatusLine) => Some(format!(
            "from {name} · Claude Code's status line, {} ago",
            countdown(age)
        )),
    }
}

/// What a card says under its title: where its figures come from
/// ([`figures_note`]), then its sources' [`Source::note`], which is said with or
/// without figures.
#[must_use]
pub fn card_note(card: &Card, now: u64) -> Option<String> {
    match (figures_note(card, now), card.note.clone()) {
        (Some(from), Some(note)) => Some(format!("{from} · {note}")),
        (from, note) => from.or(note),
    }
}

/// How a card is named in a warning: `Claude · Ultra`, or `Claude · Ultra
/// (studio-mac)` when the failing read was a host's.
///
/// Only the machine that failed is ever named. A label that carries a machine
/// carries the one whose figures are shown: it is used as it is when that one
/// failed, and otherwise the failing one is named in its place, this machine
/// included (`Claude · Ultra (This machine)`).
#[must_use]
pub fn warning_name(card: &Card) -> String {
    let Some(warning) = &card.warning else {
        return card.label.clone();
    };
    let collided = card.label != card.title;
    match &warning.machine {
        failed if collided && *failed == card.machine => card.label.clone(),
        MachineRef::This if !collided => card.title.clone(),
        failed => format!("{} ({})", card.title, machine_name(failed)),
    }
}

/// Which plans a host's agent reports, for its row in Settings: each provider by
/// name, with the reason in brackets after one it could not read. `None` for a host
/// that reports none.
///
/// This is where a host's failure is said while the tile keeps quiet about it,
/// because another machine's figures are current.
#[must_use]
pub fn host_line(reports: &[(String, Option<String>)]) -> Option<String> {
    let plans: Vec<String> = reports
        .iter()
        .map(|(name, error)| match error {
            Some(error) => format!("{name} ({error})"),
            None => name.clone(),
        })
        .collect();
    (!plans.is_empty()).then(|| format!("Plan limits: {}", plans.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 100_000;
    const A: &str = "aaaaaaaaaaaa00000000000000000000000000000000000000000000000000aa";
    const B: &str = "bbbbbbbbbbbb00000000000000000000000000000000000000000000000000bb";

    fn this() -> MachineRef {
        MachineRef::This
    }

    fn host() -> MachineRef {
        host_named("h1", "studio-mac")
    }

    fn host_named(id: &str, name: &str) -> MachineRef {
        MachineRef::Host {
            id: id.into(),
            name: name.into(),
        }
    }

    fn figures(read_at: u64) -> Figures {
        Figures {
            plan: Plan {
                name: Some("Ultra".into()),
                ..Plan::default()
            },
            read_at,
        }
    }

    /// A source with a full reading and a 900 s interval.
    fn src(machine: MachineRef, key: Option<&str>, read_at: u64) -> Source {
        Source {
            machine,
            key: key.map(str::to_owned),
            plan_name: None,
            interval_secs: 900,
            full: Some(figures(read_at)),
            status_line: None,
            error: None,
            note: None,
        }
    }

    /// A source with nothing read and a failure.
    fn failing(machine: MachineRef, key: Option<&str>, error: &str) -> Source {
        Source {
            full: None,
            error: Some(error.into()),
            ..src(machine, key, 0)
        }
    }

    fn with_status_line(mut s: Source, read_at: u64) -> Source {
        s.status_line = Some(figures(read_at));
        s
    }

    fn run(sources: &[Source]) -> Vec<Card> {
        cards("claude-plan", "Claude", sources, NOW)
    }

    /// A host's reports as [`host_line`] takes them.
    fn reports(of: &[(&str, Option<&str>)]) -> Vec<(String, Option<String>)> {
        of.iter()
            .map(|(name, error)| ((*name).to_owned(), error.map(str::to_owned)))
            .collect()
    }

    #[test]
    fn a_hosts_line_names_each_plan_it_reports() {
        assert_eq!(
            host_line(&reports(&[("Claude", None), ("Codex", None)])).as_deref(),
            Some("Plan limits: Claude, Codex")
        );
    }

    /// Fails if a plan whose read fails is left out, or its reason is.
    #[test]
    fn a_hosts_line_says_why_a_plan_could_not_be_read_beside_its_name() {
        let expired = "Claude Code's sign-in has expired \u{2014} run it to refresh";
        assert_eq!(
            host_line(&reports(&[("Claude", Some(expired)), ("Codex", None)])).as_deref(),
            Some("Plan limits: Claude (Claude Code's sign-in has expired — run it to refresh), Codex")
        );
    }

    #[test]
    fn a_host_that_reports_no_plan_has_no_line() {
        assert_eq!(host_line(&[]), None);
    }

    #[test]
    fn one_subscription_on_two_machines_is_one_card_with_the_newest_reading() {
        let cards = run(&[
            src(this(), Some(A), NOW - 1_700),
            src(host(), Some(A), NOW - 240),
        ]);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].id, format!("claude-plan:{}", &A[..12]));
        assert_eq!(cards[0].machine, host());
        assert!(cards[0].warning.is_none());
        assert_eq!(
            figures_note(&cards[0], NOW).as_deref(),
            Some("from studio-mac · 4m ago")
        );
    }

    /// Fails if two subscriptions are merged, or a collision is not told apart.
    #[test]
    fn different_subscriptions_never_share_a_card() {
        let cards = run(&[
            src(this(), Some(A), NOW - 10),
            src(host(), Some(B), NOW - 10),
        ]);
        assert_eq!(cards.len(), 2);
        assert_ne!(cards[0].id, cards[1].id);
        assert_eq!(cards[0].label, "Claude · Ultra · This machine");
        assert_eq!(cards[1].label, "Claude · Ultra · studio-mac");
    }

    /// Fails if a machine is added to a title that is already unique.
    #[test]
    fn a_title_gains_its_machine_only_when_it_collides() {
        let mut other = src(host(), Some(B), NOW - 10);
        other.full.as_mut().unwrap().plan.name = Some("Max".into());
        let cards = run(&[src(this(), Some(A), NOW - 10), other]);
        assert_eq!(cards[0].label, "Claude · Ultra");
        assert_eq!(cards[1].label, "Claude · Max");
    }

    /// Fails if titles that collide even after the machine are made unique by
    /// touching the ID, or if the ID stops being unique.
    #[test]
    fn two_cards_alike_in_title_and_machine_keep_distinct_ids() {
        let cards = run(&[
            src(host_named("h1", "studio-mac"), Some(A), NOW - 10),
            src(host_named("h2", "studio-mac"), Some(B), NOW - 10),
        ]);
        assert_eq!(cards[0].label, cards[1].label);
        assert_ne!(cards[0].id, cards[1].id);
    }

    #[test]
    fn a_current_full_reading_beats_a_newer_status_line() {
        let cards = run(&[with_status_line(src(this(), Some(A), NOW - 600), NOW - 5)]);
        assert_eq!(cards[0].figures.as_ref().unwrap().0, Kind::Full);
        assert_eq!(cards[0].current_for_secs, 1_800);
    }

    #[test]
    fn past_the_edge_the_newest_of_either_kind_wins() {
        let newer_line = run(&[with_status_line(
            src(this(), Some(A), NOW - 1_801),
            NOW - 60,
        )]);
        let (kind, f) = newer_line[0].figures.as_ref().unwrap();
        assert_eq!((*kind, f.read_at), (Kind::StatusLine, NOW - 60));
        assert_eq!(newer_line[0].current_for_secs, STATUS_LINE_CURRENT_SECS);
        assert!(newer_line[0].warning.is_none());

        let older_line = run(&[with_status_line(
            src(this(), Some(A), NOW - 1_801),
            NOW - 4_000,
        )]);
        assert_eq!(older_line[0].figures.as_ref().unwrap().0, Kind::Full);
    }

    #[test]
    fn current_follows_each_sources_own_interval() {
        let at = |interval, age| {
            let mut s = src(this(), Some(A), NOW - age);
            s.interval_secs = interval;
            is_current(&s, NOW)
        };
        assert!(at(3_600, 7_200));
        assert!(!at(3_600, 7_201));
        assert!(at(900, 1_800));
        assert!(!at(900, 1_801));
    }

    /// Fails if arithmetic overflows, or if a reading dated well ahead of the
    /// clock is current however long its interval is.
    #[test]
    fn current_is_total_over_extreme_values() {
        let mut s = src(this(), Some(A), NOW + 500);
        s.interval_secs = u64::MAX;
        assert!(!is_current(&s, NOW));
        assert!(is_current(&s, u64::MAX));
        s.full = Some(figures(0));
        assert!(is_current(&s, u64::MAX));
        let cards = run(&[s]);
        assert_eq!(cards[0].current_for_secs, u64::MAX);
        let mut future = src(this(), Some(A), NOW + 500);
        future.interval_secs = 0;
        assert!(!is_current(&future, NOW));
        assert!(is_current(&future, NOW + 500));
        assert!(!is_current(&future, NOW + 501));
    }

    /// This machine's clock was an hour fast at its last read and has been set
    /// back. Fails if that reading hides the host's true one, as its plan read
    /// or as its status line.
    #[test]
    fn a_reading_dated_ahead_of_the_clock_never_beats_a_true_one() {
        let ahead = src(this(), Some(A), NOW + 3_600);
        let mut line_ahead = with_status_line(ahead.clone(), NOW + 3_600);
        line_ahead.full = None;
        for local in [ahead, line_ahead] {
            let cards = run(&[local, src(host(), Some(A), NOW - 240)]);
            assert_eq!(cards.len(), 1);
            assert_eq!(cards[0].machine, host());
            assert!(cards[0].warning.is_none());
            assert_eq!(
                figures_note(&cards[0], NOW).as_deref(),
                Some("from studio-mac · 4m ago")
            );
        }
    }

    /// It is no current reading either, so it silences nothing: a local read
    /// that keeps failing says so, beside older true figures as alone.
    #[test]
    fn a_reading_dated_ahead_of_the_clock_hides_no_failure() {
        let mut local = with_status_line(src(this(), Some(A), NOW + 3_600), NOW + 3_600);
        local.error = Some("sign in again".into());
        let alone = run(&[local.clone()]);
        assert_eq!(alone[0].figures, None);
        let w = alone[0].warning.as_ref().unwrap();
        assert_eq!(w.machine, this());
        assert_eq!(w.error.as_deref(), Some("sign in again"));
        assert_eq!(figures_note(&alone[0], NOW), None);

        let beside = run(&[local, src(host(), Some(A), NOW - 5_000)]);
        assert_eq!(
            beside[0].figures.as_ref().unwrap().1.read_at,
            NOW - 5_000,
            "the newest reading whose age is known"
        );
        let w = beside[0].warning.as_ref().unwrap();
        assert_eq!(w.error.as_deref(), Some("sign in again"));
    }

    /// A host that went quiet before the clock was set back keeps its last
    /// reading here. With nothing else, its card has no figures and nothing
    /// failed: it is waiting for an answer.
    #[test]
    fn a_quiet_hosts_reading_dated_ahead_of_the_clock_is_no_figures() {
        let held = with_status_line(src(host(), Some(A), NOW + 3_600), NOW + 3_600);
        let cards = run(&[held]);
        assert_eq!(cards.len(), 1);
        assert!(cards[0].figures.is_none() && cards[0].warning.is_none());
        assert_eq!(cards[0].current_for_secs, 0);
        // Once the clock is past it, it is a reading like any other.
        let late = src(host(), Some(A), NOW + 3_600);
        let cards = super::cards("claude-plan", "Claude", &[late], NOW + 3_600 + 240);
        assert_eq!(cards[0].figures.as_ref().unwrap().1.read_at, NOW + 3_600);
    }

    /// A clock nudged by up to a minute disturbs nothing: such a reading is as
    /// old as can be said, which is no time at all.
    #[test]
    fn a_reading_up_to_a_minute_ahead_of_the_clock_is_zero_seconds_old() {
        let full = |ahead| src(host(), Some(A), NOW + ahead);
        let line = |ahead| {
            let mut s = with_status_line(full(0), NOW + ahead);
            s.full = None;
            s
        };
        assert!(is_current(&full(60), NOW));
        assert!(!is_current(&full(61), NOW));
        for (near, far, note) in [
            (full(60), full(61), "from studio-mac · 0s ago"),
            (
                line(60),
                line(61),
                "from studio-mac · Claude Code's status line, 0s ago",
            ),
        ] {
            let shown = run(&[near]);
            assert!(shown[0].warning.is_none());
            assert_eq!(figures_note(&shown[0], NOW).as_deref(), Some(note));
            assert_eq!(run(&[far])[0].figures, None);
        }
    }

    #[test]
    fn a_failure_is_silent_while_another_source_is_current() {
        let cards = run(&[
            failing(this(), Some(A), "sign in again"),
            src(host(), Some(A), NOW - 100),
        ]);
        assert_eq!(cards.len(), 1);
        assert!(cards[0].warning.is_none());
    }

    #[test]
    fn it_warns_and_names_the_machine_once_nothing_is() {
        let mut old = src(host(), Some(A), NOW - 5_000);
        old.error = Some("refused".into());
        let cards = run(&[old]);
        let w = cards[0].warning.as_ref().unwrap();
        assert_eq!(w.machine, host());
        assert_eq!(w.error.as_deref(), Some("refused"));
        assert_eq!(warning_name(&cards[0]), "Claude · Ultra (studio-mac)");
        // The old figures are still what the card shows.
        assert_eq!(cards[0].figures.as_ref().unwrap().1.read_at, NOW - 5_000);
    }

    /// Fails if the first failure in source order is not the one named.
    #[test]
    fn with_several_failures_the_first_in_source_order_is_named() {
        let cards = run(&[
            failing(host_named("h2", "other"), Some(A), "second"),
            failing(this(), Some(A), "first"),
        ]);
        let w = cards[0].warning.as_ref().unwrap();
        assert_eq!(w.machine, host_named("h2", "other"));
        assert_eq!(w.error.as_deref(), Some("second"));
    }

    /// Old figures with no failure still warn, with no error to quote.
    #[test]
    fn stale_figures_without_a_failure_warn_with_no_error() {
        let cards = run(&[src(this(), Some(A), NOW - 5_000)]);
        let w = cards[0].warning.as_ref().unwrap();
        assert_eq!((w.machine.clone(), w.error.clone()), (this(), None));
        assert_eq!(warning_name(&cards[0]), "Claude · Ultra");
    }

    /// A source that has read nothing and failed nothing has nothing to warn of.
    #[test]
    fn a_source_still_waiting_on_its_first_read_does_not_warn() {
        let mut s = failing(this(), Some(A), "");
        s.error = None;
        let cards = run(&[s]);
        assert_eq!(cards.len(), 1);
        assert!(cards[0].figures.is_none() && cards[0].warning.is_none());
        assert_eq!(cards[0].current_for_secs, 0);
    }

    #[test]
    fn a_current_status_line_silences_a_429() {
        let mut s = with_status_line(failing(this(), Some(A), "429"), NOW - 120);
        s.full = None;
        let cards = run(&[s]);
        assert!(cards[0].warning.is_none());
        assert_eq!(cards[0].figures.as_ref().unwrap().0, Kind::StatusLine);
        assert_eq!(
            figures_note(&cards[0], NOW).as_deref(),
            Some("Figures from Claude Code's status line, written 2m ago.")
        );
    }

    #[test]
    fn a_hosts_status_line_says_whose_it_is() {
        let mut s = with_status_line(src(host(), Some(A), 0), NOW - 240);
        s.full = None;
        assert_eq!(
            figures_note(&run(&[s])[0], NOW).as_deref(),
            Some("from studio-mac · Claude Code's status line, 4m ago")
        );
    }

    #[test]
    fn this_machines_full_reading_has_no_note() {
        assert_eq!(
            figures_note(&run(&[src(this(), Some(A), NOW)])[0], NOW),
            None
        );
    }

    #[test]
    fn a_status_line_winner_takes_the_plans_name_from_the_newest_reading_that_has_one() {
        let mut line = with_status_line(src(this(), Some(A), NOW - 4_000), NOW - 30);
        line.status_line.as_mut().unwrap().plan.name = None;
        line.full.as_mut().unwrap().plan.name = Some("Max".into());
        let cards = run(&[line]);
        assert_eq!(cards[0].figures.as_ref().unwrap().0, Kind::StatusLine);
        assert_eq!(cards[0].label, "Claude · Max");
    }

    #[test]
    fn a_source_with_no_figures_and_no_key_makes_no_card_beside_another() {
        let cards = run(&[
            failing(this(), None, "no sign-in"),
            src(host(), Some(A), NOW - 10),
        ]);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].machine, host());

        let alone = run(&[failing(this(), None, "no sign-in")]);
        assert_eq!(alone.len(), 1);
        assert_eq!(alone[0].id, "claude-plan");
        assert!(alone[0].figures.is_none());
        assert_eq!(
            alone[0].warning.as_ref().unwrap().error.as_deref(),
            Some("no sign-in")
        );
    }

    #[test]
    fn an_unidentified_reading_is_its_own_card() {
        let cards = run(&[
            src(this(), None, NOW - 10),
            src(host(), None, NOW - 10),
            src(this(), Some(A), NOW - 10),
        ]);
        let ids: Vec<_> = cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "claude-plan",
                "claude-plan:host-h1",
                "claude-plan:aaaaaaaaaaaa"
            ]
        );
        // Not merged with the keyed reading, though it is on the same machine.
        assert_eq!(cards[0].figures.as_ref().unwrap().1.read_at, NOW - 10);
    }

    #[test]
    fn a_tie_goes_to_the_first_source_in_order() {
        let cards = run(&[
            src(host_named("h2", "other"), Some(A), NOW - 100),
            src(host(), Some(A), NOW - 100),
        ]);
        assert_eq!(cards[0].machine, host_named("h2", "other"));

        let twice = run(&[
            src(host(), Some(A), NOW - 100),
            src(host(), Some(A), NOW - 100),
        ]);
        assert_eq!(twice.len(), 1);
        assert_eq!(twice[0].machine, host());
    }

    #[test]
    fn card_order_follows_the_sources_not_their_ages() {
        let order = |a, b| -> Vec<String> {
            run(&[src(this(), Some(A), a), src(host(), Some(B), b)])
                .into_iter()
                .map(|c| c.id)
                .collect()
        };
        assert_eq!(order(NOW - 10, NOW - 500), order(NOW - 500, NOW - 10));
        assert_eq!(order(NOW - 10, NOW - 500)[0], "claude-plan:aaaaaaaaaaaa");
    }

    /// The ID is the base and the key, so the frontend's expanded state survives
    /// a different winner, a different age and a different name.
    #[test]
    fn an_id_does_not_depend_on_who_won_or_what_it_is_called() {
        let one = run(&[src(this(), Some(A), NOW - 10)]);
        let mut renamed = src(host(), Some(A), NOW - 3_000);
        renamed.full.as_mut().unwrap().plan.name = Some("Max".into());
        let other = run(&[renamed]);
        assert_eq!(one[0].id, other[0].id);
    }

    #[test]
    fn a_short_or_non_ascii_key_does_not_panic() {
        let cards = run(&[
            src(this(), Some("ab"), NOW),
            src(host(), Some("ééééééééééééééééé"), NOW),
        ]);
        assert_eq!(cards[0].id, "claude-plan:ab");
        assert_eq!(cards[1].id, "claude-plan:éééééééééééé");
    }

    /// A plan name with no limits is not a reading, but it is still the plan.
    #[test]
    fn a_reading_with_no_figures_still_names_the_plan() {
        let mut empty = failing(this(), Some(A), "no plan windows reported");
        empty.plan_name = Some("Ultra".into());
        let cards = run(&[empty.clone()]);
        assert_eq!(cards[0].label, "Claude · Ultra");
        assert_eq!(cards[0].figures, None);
        // A reading with figures names it first.
        let mut named = src(host(), Some(A), NOW - 60);
        named.full.as_mut().unwrap().plan.name = Some("Pro".into());
        assert_eq!(run(&[empty, named])[0].label, "Claude · Pro");
    }

    /// A warning names the machine that failed and no other: a title may carry
    /// the machine whose figures are shown, which is not the same question.
    /// Negative control: build the name from `label` and the collided pair names
    /// the wrong machine or two of them.
    #[test]
    fn a_warning_names_only_the_machine_that_failed() {
        let stale = |machine| src(machine, Some(A), NOW - 5_000);
        let failed = |machine| failing(machine, Some(A), "refused");
        let itself = |machine| Source {
            error: Some("refused".into()),
            ..stale(machine)
        };
        let build = || host_named("h3", "build-mac");
        let cases: [(&str, Vec<Source>, &str, &str); 6] = [
            (
                "this machine, its own figures",
                vec![itself(this())],
                "Claude · Ultra",
                "Claude · Ultra · This machine",
            ),
            (
                "a host, its own figures",
                vec![itself(host())],
                "Claude · Ultra (studio-mac)",
                "Claude · Ultra · studio-mac",
            ),
            (
                "this machine, a host's figures",
                vec![failed(this()), stale(host())],
                "Claude · Ultra",
                "Claude · Ultra (This machine)",
            ),
            (
                "a host, this machine's figures",
                vec![stale(this()), failed(host())],
                "Claude · Ultra (studio-mac)",
                "Claude · Ultra (studio-mac)",
            ),
            (
                "a host, another host's figures",
                vec![failed(build()), stale(host())],
                "Claude · Ultra (build-mac)",
                "Claude · Ultra (build-mac)",
            ),
            (
                "nothing failed, only old",
                vec![stale(host())],
                "Claude · Ultra (studio-mac)",
                "Claude · Ultra · studio-mac",
            ),
        ];
        for (what, mut sources, alone, collided) in cases {
            assert_eq!(warning_name(&run(&sources)[0]), alone, "{what}");
            sources.push(src(host_named("h4", "attic-mac"), Some(B), NOW - 10));
            let cards = run(&sources);
            assert_eq!(cards.len(), 2, "{what}");
            assert_eq!(warning_name(&cards[0]), collided, "{what}, collided");
        }
    }

    /// A reading that names no account is labelled with its machine, as a host's
    /// always is, so it is not taken for the account beside it. Alone there is
    /// nothing to tell it from.
    #[test]
    fn this_machines_unidentified_reading_says_so_beside_another() {
        let mut line = with_status_line(src(this(), None, 0), NOW - 120);
        line.full = None;
        line.status_line.as_mut().unwrap().plan.name = None;
        let note = |sources: &[Source]| figures_note(&run(sources)[0], NOW);
        let other = src(host(), Some(A), NOW - 10);
        assert_eq!(
            note(&[line.clone(), other.clone()]).as_deref(),
            Some("from this machine · Claude Code's status line, 2m ago")
        );
        assert_eq!(
            note(&[line]).as_deref(),
            Some("Figures from Claude Code's status line, written 2m ago.")
        );
        let full = src(this(), None, NOW - 240);
        assert_eq!(
            note(&[full.clone(), other.clone()]).as_deref(),
            Some("from this machine · 4m ago")
        );
        assert_eq!(note(&[full]), None);
        // A known account needs no such label.
        assert_eq!(note(&[src(this(), Some(B), NOW - 240), other]), None);
    }

    /// The warning does not repeat a host a collision has already put in the
    /// title.
    #[test]
    fn a_warning_does_not_name_the_host_twice() {
        let mut one = src(host(), Some(A), NOW - 5_000);
        one.error = Some("refused".into());
        let cards = run(&[one, src(this(), Some(B), NOW - 10)]);
        assert_eq!(cards[0].label, "Claude · Ultra · studio-mac");
        assert_eq!(warning_name(&cards[0]), "Claude · Ultra · studio-mac");
    }

    /// A note is not a failure: the card keeps its figures and warns of nothing,
    /// and says it after where the figures come from.
    #[test]
    fn a_sources_note_is_said_on_its_card_and_warns_of_nothing() {
        let noted = |mut s: Source| {
            s.note = Some("reading the file".into());
            s
        };
        let alone = run(&[noted(src(this(), Some(A), NOW))]);
        assert_eq!(
            card_note(&alone[0], NOW).as_deref(),
            Some("reading the file")
        );
        assert_eq!(alone[0].warning, None);
        assert!(alone[0].figures.is_some());

        // Still said when another machine's figures are the ones shown.
        let beside = run(&[
            noted(src(this(), Some(A), NOW - 240)),
            src(host(), Some(A), NOW - 60),
        ]);
        assert_eq!(
            card_note(&beside[0], NOW).as_deref(),
            Some("from studio-mac · 1m ago · reading the file")
        );

        // And with nothing to show.
        let unread = run(&[noted(failing(this(), Some(A), "expired"))]);
        assert_eq!(
            card_note(&unread[0], NOW).as_deref(),
            Some("reading the file")
        );

        let plain = run(&[src(this(), Some(A), NOW)]);
        assert_eq!(card_note(&plain[0], NOW), None);
    }
}
