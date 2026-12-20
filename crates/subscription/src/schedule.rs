//! Each provider's read schedule, kept across a relaunch.
//!
//! The app and the agent back a provider off after a 429 (`poller::Poller::settle`),
//! and a relaunch, an app update included, must not be a way round that wait: a
//! launch inside it waits. So the facts the wait is made of are written to one
//! small file beside `store.json`, [`FILE_NAME`] (a host's agent keeps the same
//! file under a name of its own, beside its env file: [`load_file`],
//! [`save_file`]):
//!
//! - when the provider's last read started,
//! - how many 429s in a row it has had,
//! - the instant before which no read is made,
//!
//! plus whether the latest read's outcome was a 429, which is what shows the
//! Claude card Claude Code's status-line figures until a read recovers
//! ([`crate::statusline`]).
//!
//! # Nothing from the service, no token
//!
//! A [`Schedule`] is three numbers and a flag and, once one is known, a one-way
//! subscription fingerprint ([`crate::identity`]) with the instant it was first
//! seen. It holds no token, no account ID, no header and nothing from a
//! response, and a file that names more is read for those fields alone. It is
//! its own file rather than a section of `store.json` because it is rewritten
//! after every read, and `store.json` is the operator's settings: Cancel in
//! Settings discards unsaved edits to those, and nothing here should ride a save
//! of them or race one.
//!
//! # Unknown is not a wait
//!
//! An absent, unreadable or unparseable file is "no schedule known": the
//! default, which reads at once. A wait that cannot be shown to be owed is not
//! invented.
//!
//! No wall clock: every instant in the file was passed in by the caller.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::identity::Fingerprint;
use crate::Provider;

/// The file's name, in the directory `store.json` lives in.
pub const FILE_NAME: &str = "plan-schedule.json";

/// One provider's schedule. Unix seconds throughout.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Schedule {
    /// When the last read was started.
    pub last_attempt: Option<u64>,
    /// Consecutive 429s since the last success. Other failures leave it alone.
    pub rate_limited: u32,
    /// No read before this instant.
    pub not_before: Option<u64>,
    /// Whether the latest read's outcome was a 429.
    pub last_was_rate_limited: bool,
    /// The subscription this provider's card last belonged to. Absent from a
    /// file written before identities, and left out when unknown, so such a
    /// file is byte-for-byte what it was. A value that is not a fingerprint is
    /// read as no identity, never as an unusable file: the wait above must
    /// survive it.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_fingerprint"
    )]
    pub identity: Option<Fingerprint>,
    /// Since when (unix seconds) that identity has been the one seen. A wrongly
    /// typed value is read as absent, for the same reason, and it never
    /// outlives its identity ([`load_checked`]).
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_seconds"
    )]
    pub identity_since: Option<u64>,
}

fn lenient_fingerprint<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Fingerprint>, D::Error> {
    Ok(crate::identity::lenient::string(d)?.and_then(|text| Fingerprint::parse(&text)))
}

/// This file is Solador's own and holds no secret, so the odd value is simply
/// read and dropped.
fn lenient_seconds<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    Ok(serde_json::Value::deserialize(d)?.as_u64())
}

/// Every provider's schedule, as the file holds them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Schedules {
    pub claude: Schedule,
    pub codex: Schedule,
    pub antigravity: Schedule,
}

impl Schedules {
    #[must_use]
    pub const fn get(&self, provider: Provider) -> Schedule {
        match provider {
            Provider::Claude => self.claude,
            Provider::Codex => self.codex,
            Provider::Antigravity => self.antigravity,
        }
    }

    pub fn set(&mut self, provider: Provider, schedule: Schedule) {
        match provider {
            Provider::Claude => self.claude = schedule,
            Provider::Codex => self.codex = schedule,
            Provider::Antigravity => self.antigravity = schedule,
        }
    }
}

/// Reads the schedules in `dir`. An absent, unreadable or malformed file is the
/// default (see the module docs).
#[must_use]
pub fn load(dir: &Path) -> Schedules {
    load_checked(dir).0
}

/// What [`load_checked`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// The file was read and parsed.
    Usable,
    /// There is no file: a first launch, or nothing was ever waited on.
    Absent,
    /// A file is there and could not be read or parsed. The schedules are the
    /// default, so no wait is owed, but the caller can say so.
    Unusable,
}

/// [`load`], and which of the three it was.
#[must_use]
pub fn load_checked(dir: &Path) -> (Schedules, Found) {
    load_file(&dir.join(FILE_NAME))
}

/// [`load_checked`] for a file kept under another name: `path` is the file.
#[must_use]
pub fn load_file(path: &Path) -> (Schedules, Found) {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (Schedules::default(), Found::Absent)
        }
        Err(_) => return (Schedules::default(), Found::Unusable),
    };
    let Ok(mut schedules) = serde_json::from_str::<Schedules>(&text) else {
        return (Schedules::default(), Found::Unusable);
    };
    for provider in Provider::ALL {
        let mut schedule = schedules.get(provider);
        if schedule.identity.is_none() {
            schedule.identity_since = None;
            schedules.set(provider, schedule);
        }
    }
    (schedules, Found::Usable)
}

/// Monotonic per-write suffix, so two writes in one process cannot pick the same
/// temporary file.
static WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Writes `schedules` into `dir` as [`FILE_NAME`] ([`save_file`]).
///
/// # Errors
/// See [`save_file`].
pub fn save(dir: &Path, schedules: &Schedules) -> std::io::Result<()> {
    save_file(&dir.join(FILE_NAME), schedules)
}

/// Writes `schedules` to `path`: a temporary file in the same directory, then a
/// rename over `path`, so a reader never sees a half-written file. Its owner's
/// alone on Unix, whatever the mode of the file it replaces.
///
/// # Errors
/// A `path` that names no file, or whatever creating its directory, writing the
/// temporary file or renaming it returns. The temporary file is removed on
/// failure.
pub fn save_file(path: &Path, schedules: &Schedules) -> std::io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    std::fs::create_dir_all(dir)?;
    let json = serde_json::to_string(schedules)?;
    let seq = WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(
        ".{}.{}.{seq}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let written = (|| {
        let mut file = create_private(&temp)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temp, path)
    })();
    if written.is_err() {
        // Best effort: the write already failed, and a second error would mask it.
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// Creates `path` readable and writable by its owner alone (mode 0600 on Unix):
/// the file names a subscription, if only by a one-way hash. The mode is given at
/// creation, so there is no moment at which the file is open to others.
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waiting() -> Schedule {
        Schedule {
            last_attempt: Some(1_000),
            rate_limited: 2,
            not_before: Some(5_000),
            last_was_rate_limited: true,
            ..Schedule::default()
        }
    }

    #[test]
    fn a_saved_schedule_loads_back_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let mut saved = Schedules::default();
        saved.set(Provider::Claude, waiting());
        save(dir.path(), &saved).unwrap();
        let loaded = load(dir.path());
        assert_eq!(loaded, saved);
        assert_eq!(loaded.get(Provider::Claude), waiting());
        assert_eq!(loaded.get(Provider::Codex), Schedule::default());
    }

    #[test]
    fn a_file_from_before_identities_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(FILE_NAME),
            r#"{"claude":{"last_attempt":1000,"rate_limited":2,"not_before":5000,"last_was_rate_limited":true}}"#,
        )
        .unwrap();
        let (loaded, found) = load_checked(dir.path());
        assert_eq!(found, Found::Usable);
        assert_eq!(loaded.get(Provider::Claude), waiting());
    }

    #[test]
    fn an_identity_is_saved_and_a_bad_one_is_no_identity_not_a_lost_wait() {
        let dir = tempfile::tempdir().unwrap();
        let fp = crate::identity::fingerprint(Provider::Claude, ["a", "b"]).unwrap();
        let mut saved = Schedules::default();
        saved.set(
            Provider::Claude,
            Schedule {
                identity: Some(fp),
                identity_since: Some(77),
                ..waiting()
            },
        );
        save(dir.path(), &saved).unwrap();
        assert_eq!(load(dir.path()), saved);
        for bad in ["\"nope\"", "42", "null", "{}", "[1]", "\"ABCDEF\""] {
            let raw = format!(
                r#"{{"claude":{{"last_attempt":1000,"rate_limited":2,"not_before":5000,"last_was_rate_limited":true,"identity":{bad},"identity_since":77}}}}"#
            );
            std::fs::write(dir.path().join(FILE_NAME), raw).unwrap();
            let (loaded, found) = load_checked(dir.path());
            assert_eq!(found, Found::Usable, "{bad}");
            let got = loaded.get(Provider::Claude);
            assert_eq!(got.identity, None, "{bad}");
            assert_eq!(got.identity_since, None, "since when is nobody's: {bad}");
            assert_eq!(got.not_before, Some(5_000), "the 429 wait survives {bad}");
        }
    }

    #[test]
    fn a_bad_first_seen_time_loses_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let fp = crate::identity::fingerprint(Provider::Claude, ["a", "b"]).unwrap();
        for bad in ["\"soon\"", "-5", "1.5", "true", "null", "{\"a\":1}", "[1]"] {
            let raw = format!(
                r#"{{"claude":{{"last_attempt":1000,"rate_limited":2,"not_before":5000,"last_was_rate_limited":true,"identity":"{}","identity_since":{bad}}}}}"#,
                fp.to_hex()
            );
            std::fs::write(dir.path().join(FILE_NAME), raw).unwrap();
            let (loaded, found) = load_checked(dir.path());
            assert_eq!(found, Found::Usable, "{bad}");
            let expected = Schedule {
                identity: Some(fp),
                ..waiting()
            };
            assert_eq!(loaded.get(Provider::Claude), expected, "{bad}");
        }
    }

    #[test]
    fn an_absent_or_malformed_file_is_no_schedule_rather_than_a_wait() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()), Schedules::default());
        for junk in ["", "not json", "[1,2]", "{\"claude\":\"soon\"}"] {
            std::fs::write(dir.path().join(FILE_NAME), junk).unwrap();
            assert_eq!(load(dir.path()), Schedules::default(), "{junk:?}");
        }
    }

    #[test]
    fn load_checked_tells_an_absent_file_from_one_that_is_there_and_unusable() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            load_checked(dir.path()),
            (Schedules::default(), Found::Absent)
        );
        std::fs::write(dir.path().join(FILE_NAME), "not json").unwrap();
        assert_eq!(
            load_checked(dir.path()),
            (Schedules::default(), Found::Unusable)
        );
        std::fs::remove_file(dir.path().join(FILE_NAME)).unwrap();
        // A directory where the file should be is present and cannot be read.
        std::fs::create_dir(dir.path().join(FILE_NAME)).unwrap();
        assert_eq!(load_checked(dir.path()).1, Found::Unusable);
        std::fs::remove_dir(dir.path().join(FILE_NAME)).unwrap();
        save(dir.path(), &Schedules::default()).unwrap();
        assert_eq!(load_checked(dir.path()).1, Found::Usable);
    }

    #[test]
    fn the_file_holds_the_schedule_facts_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let mut saved = Schedules::default();
        saved.set(Provider::Codex, waiting());
        save(dir.path(), &saved).unwrap();
        let text = std::fs::read_to_string(dir.path().join(FILE_NAME)).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut keys: Vec<_> = value["codex"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "last_attempt",
                "last_was_rate_limited",
                "not_before",
                "rate_limited"
            ]
        );
        assert_eq!(
            value.as_object().unwrap().len(),
            3,
            "one entry per provider"
        );
    }

    #[test]
    fn a_save_replaces_the_file_whole_and_leaves_no_temporary_behind() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = Schedules::default();
        first.set(Provider::Claude, waiting());
        save(dir.path(), &first).unwrap();
        save(dir.path(), &Schedules::default()).unwrap();
        assert_eq!(load(dir.path()), Schedules::default());
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, [FILE_NAME], "no .tmp file is left beside it");
    }

    #[test]
    fn a_save_into_a_missing_directory_creates_it() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a").join("b");
        save(&nested, &Schedules::default()).unwrap();
        assert!(nested.join(FILE_NAME).is_file());
    }

    /// The agent keeps the same file under its own name, beside files that are
    /// not Solador's.
    #[test]
    fn a_file_under_another_name_round_trips_and_touches_nothing_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("other.json");
        let mut saved = Schedules::default();
        saved.set(Provider::Claude, waiting());
        save_file(&path, &saved).unwrap();
        assert_eq!(load_file(&path), (saved, Found::Usable));
        assert_eq!(load_checked(dir.path()).1, Found::Absent);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// Under the usual 022 umask a plain create gives 0644, so this fails without
    /// the mode. A file an earlier version left readable is replaced, not kept.
    #[cfg(unix)]
    #[test]
    fn the_file_is_its_owners_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;

        let temp = dir.path().join("as-created");
        drop(create_private(&temp).unwrap());
        assert_eq!(mode(&temp), 0o600, "before a byte is written");

        save_file(&path, &Schedules::default()).unwrap();
        assert_eq!(mode(&path), 0o600);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        save_file(&path, &Schedules::default()).unwrap();
        assert_eq!(mode(&path), 0o600, "over a wider one");
    }

    #[test]
    fn a_path_that_names_no_file_is_an_error_and_writes_nothing() {
        assert!(save_file(Path::new(""), &Schedules::default()).is_err());
        assert_eq!(load_file(Path::new("")).1, Found::Absent);
    }
}
