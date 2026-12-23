//! The file the sign-in helper (`solador-agent plans-helper`) leaves for the
//! agent that serves `/v1/plans`, on a Mac installed with
//! `install.sh --login-user`.
//!
//! The two run as one user in two launchd domains: the agent in the system
//! domain, from boot, and the helper in that user's login session, the only
//! place the login keychain answers. This file is the whole hand-off. There is
//! no socket and no network surface.
//!
//! # What it holds
//!
//! When it was written, and exactly the entries `/v1/plans` serves
//! ([`wire::PlanReport`]): figures, the failure's fixed word and the one-way
//! fingerprint. The type has no field a token, an account ID or an email could
//! travel in.
//!
//! # It is not trusted
//!
//! [`load`] reads it only as a regular file, owned by this user and writable by
//! nobody else, without following a link, up to [`MAX_BYTES`], and then each
//! entry goes through the checks a cockpit puts another machine's reply through
//! ([`subscription::report::from_wire`]). Anything else is no figures.
//!
//! Ages in the file are as of when it was written, so each reading's own moment
//! is recovered exactly and stays right across a sign-out or a reboot.

use std::io::{self, Read as _, Write as _};
use std::path::Path;

use serde::{Deserialize, Serialize};
use subscription::report::{from_wire, Report};

/// The file's name in the agent's config directory.
pub const HANDOFF_FILE: &str = "solador-agent.plan-handoff.json";

/// The largest file [`load`] reads. Two providers with every window a reading
/// may hold are a few kilobytes.
pub const MAX_BYTES: u64 = 64 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Handoff {
    written_at: u64,
    plans: Vec<wire::PlanReport>,
}

/// What [`load`] found.
#[derive(Debug, PartialEq)]
pub enum Found {
    /// The entries, each reading dated on this host's clock.
    Reports(Vec<Report>),
    /// No file: nobody has signed in since the install.
    Absent,
    /// Something is there and is not used.
    Unusable,
}

/// Writes `plans`, as answered at `written_at`, to `path`: a new mode 0600 file
/// beside it, renamed over it.
///
/// # Errors
/// Whatever creating, writing or renaming the temporary file returns.
pub fn save(path: &Path, plans: wire::Plans, written_at: u64) -> io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    std::fs::create_dir_all(dir)?;
    let json = serde_json::to_vec(&Handoff {
        written_at,
        plans: plans.plans,
    })?;
    let temp = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    // One writer per process, so a leftover of this name is a dead run's.
    let _ = std::fs::remove_file(&temp);
    let written = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&temp)?.write_all(&json)?;
        std::fs::rename(&temp, path)
    })();
    if written.is_err() {
        // Best effort: the write already failed.
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// Reads the hand-off at `path` (see the module docs).
#[must_use]
pub fn load(path: &Path) -> Found {
    let text = match read_own_file(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Found::Absent,
        Err(_) => return Found::Unusable,
    };
    let Ok(handoff) = serde_json::from_slice::<Handoff>(&text) else {
        return Found::Unusable;
    };
    Found::Reports(
        handoff
            .plans
            .iter()
            .filter_map(|report| from_wire(report, handoff.written_at))
            .collect(),
    )
}

/// The bytes of `path`, only if it is this user's own regular file.
fn read_own_file(path: &Path) -> io::Result<Vec<u8>> {
    let refused = || io::Error::from(io::ErrorKind::PermissionDenied);
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    // A link is not followed, and opening a pipe does not wait for a writer.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return Err(refused());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if meta.uid() != crate::update::current_euid() || meta.mode() & 0o022 != 0 {
            return Err(refused());
        }
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(refused());
    }
    Ok(bytes)
}
