// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: Apache-2.0 OR MIT
//! # bezent-health
//!
//! What a service's `health` subcommand reads (issue #61). The images are distroless: there is no
//! shell and no `curl`, so an ECS container health check runs the service binary itself,
//! `bezent-<service> health`, which exits 0 only when the running instance in the same container is
//! healthy.
//!
//! The running instance decides that, because only it knows. After each pass of its main loop that
//! met the service's health condition (the store reached and the login checked; for an endpoint, also
//! caught up with the network it observes), it calls [`Heartbeat::beat`], which rewrites a small file.
//! The `health` command opens no connection, loads no key and reads no secret: it only looks at the
//! file's age ([`Heartbeat::check`]). A service that stopped, hung, lost its store or fell behind its
//! network stops beating, and the file grows stale.
//!
//! The file holds the time of the beat in seconds since the Unix epoch, and nothing else, and the age
//! is read from that content, not from the file's modification time (which a copy, a restore or a
//! volume can change). A beat is written to a temporary file beside it (a name of its own, so beats
//! from two threads do not meet) and renamed over it, so the
//! check sees the old beat or the new one, never half of one. A beat dated more than [`SKEW`] ahead of
//! the clock that reads it (a clock that stepped, a file from elsewhere) counts as stale, as does a file
//! that does not hold a time. The service removes the file at start ([`Heartbeat::reset`]), so a file
//! left on a volume by an earlier run never passes.
//!
//! The file lives in a private directory by default (`/tmp/bezent-<uid>`, created 0700 and refused unless
//! it is a real directory owned by the running user with no group or other access), never directly in
//! a shared one. Files are created with `O_NOFOLLOW` (the temporary file also `create_new`, with mode
//! 0600) and read with `O_NOFOLLOW`, so a planted link is never followed. A path named in the
//! configuration is used as given.
//!
//! Every message this crate produces is fixed text: a path, a URL or a configuration value never
//! reaches the line `health` prints.

use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The longest a `health` command may take (the ECS container health check's own bound is set in the
/// task definition; this is the one the commands keep to).
pub const BUDGET: Duration = Duration::from_secs(5);

/// Makes the temporary names of concurrent beats (two warm-up watchers beat at once) differ.
static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// How far ahead of the reading clock a beat may be dated and still count: clocks differ a little
/// between a writer and a reader. Beyond it, the beat is stale.
pub const SKEW: Duration = Duration::from_secs(5);

/// Why an instance is not healthy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unhealthy {
    /// The service has not beaten yet, or has stopped and removed the file, or the file cannot be read.
    NoHeartbeat,
    /// The last beat is older than the service's own cadence allows.
    Stale {
        /// The beat's age, in whole seconds.
        age_seconds: u64,
        /// The most the service allows, in whole seconds.
        limit_seconds: u64,
    },
    /// The last beat is dated further ahead of the clock than [`SKEW`] allows.
    FromTheFuture,
}

impl std::fmt::Display for Unhealthy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoHeartbeat => f.write_str("no heartbeat"),
            Self::Stale {
                age_seconds,
                limit_seconds,
            } => write!(
                f,
                "last heartbeat {age_seconds} s ago, more than the {limit_seconds} s allowed"
            ),
            Self::FromTheFuture => f.write_str("last heartbeat is dated in the future"),
        }
    }
}

/// What one attempt to beat came to: log on [`Beat::Failed`] with `first` and on [`Beat::Recovered`],
/// and on nothing else, so a file that stays unwritable is one line and not one per pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Beat {
    /// Written (and the earlier one was, too).
    Written,
    /// Written, after attempts that failed.
    Recovered,
    /// Not written.
    Failed {
        /// Why.
        kind: io::ErrorKind,
        /// The first failure since the last write.
        first: bool,
    },
}

/// A liveness file.
#[derive(Debug)]
pub struct Heartbeat {
    path: PathBuf,
    /// Whether the directory is the default private one, which this crate creates and checks.
    private_dir: bool,
    failing: AtomicBool,
}

impl Heartbeat {
    /// A heartbeat at `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            private_dir: false,
            failing: AtomicBool::new(false),
        }
    }

    /// The directory a service uses when its configuration names no path: `/tmp/bezent-<uid>`, of
    /// the running user, so another user's files never share it.
    pub fn default_dir() -> PathBuf {
        PathBuf::from(format!("/tmp/bezent-{}", effective_uid()))
    }

    /// The path a service uses when its configuration names none:
    /// `/tmp/bezent-<uid>/<service>.health`, in a private directory ([`Heartbeat::default_dir`]).
    /// A task that mounts its root file system read-only names a writable path in the configuration.
    pub fn default_path(service: &str) -> PathBuf {
        Self::default_dir().join(format!("{service}.health"))
    }

    /// The heartbeat at the configured path, or at [`Heartbeat::default_path`] in its private
    /// directory.
    pub fn configured(path: Option<&Path>, service: &str) -> Self {
        match path {
            Some(path) => Self::new(path),
            None => Self {
                private_dir: true,
                ..Self::new(Self::default_path(service))
            },
        }
    }

    /// Creates the default private directory (0700) if it is missing, and refuses one that is not a
    /// directory (a link included) of the running user without group or other access. Nothing to do
    /// for a configured path.
    fn ensure_dir(&self) -> io::Result<()> {
        if !self.private_dir {
            return Ok(());
        }
        ensure_private_dir(&Self::default_dir(), effective_uid())
    }

    /// Removes an earlier run's file, and any temporary file a beat of it left. Call it at start,
    /// before the first beat. A file that is not there is not an error.
    pub fn reset(&self) -> io::Result<()> {
        self.ensure_dir()?;
        if let (Some(dir), Some(name)) = (self.path.parent(), self.path.file_name()) {
            let prefix = format!("{}.", name.to_string_lossy());
            let dir = if dir.as_os_str().is_empty() {
                Path::new(".")
            } else {
                dir
            };
            // A directory that cannot be listed is the removal's to report, below.
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let file = entry.file_name().to_string_lossy().into_owned();
                if file.starts_with(&prefix) && file.ends_with(".tmp") {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        match std::fs::remove_file(&self.path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Records that the instance is healthy now. A failure is the caller's to log: a service that
    /// cannot write its heartbeat will be reported unhealthy, which is true of it.
    pub fn beat(&self) -> io::Result<()> {
        self.beat_at(SystemTime::now())
    }

    /// [`Heartbeat::beat`], dated `when`. Written to a temporary file in the same directory and
    /// renamed over the beat, so a reader never sees half of one.
    pub fn beat_at(&self, when: SystemTime) -> io::Result<()> {
        self.ensure_dir()?;
        let secs = when.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut name = self.path.file_name().unwrap_or_default().to_owned();
        name.push(format!(
            ".{}.{}.tmp",
            std::process::id(),
            TEMPORARY.fetch_add(1, Ordering::Relaxed)
        ));
        let temp = self.path.with_file_name(name);
        // A new file only (`O_EXCL`), never through a link (`O_NOFOLLOW`), readable by its owner.
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(&temp)
            .and_then(|mut file| {
                use std::io::Write;
                file.write_all(format!("{secs}\n").as_bytes())
            })
            .and_then(|()| std::fs::rename(&temp, &self.path));
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        written
    }

    /// [`Heartbeat::beat`] that tells the caller what to log: the first failure, and the recovery.
    pub fn try_beat(&self) -> Beat {
        match self.beat() {
            Ok(()) if self.failing.swap(false, Ordering::Relaxed) => Beat::Recovered,
            Ok(()) => Beat::Written,
            Err(e) => Beat::Failed {
                kind: e.kind(),
                first: !self.failing.swap(true, Ordering::Relaxed),
            },
        }
    }

    /// Whether the last beat is no older than `max_age`.
    pub fn check(&self, max_age: Duration) -> Result<(), Unhealthy> {
        self.check_at(max_age, SystemTime::now())
    }

    /// [`Heartbeat::check`] at a given time.
    pub fn check_at(&self, max_age: Duration, now: SystemTime) -> Result<(), Unhealthy> {
        let text = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(&self.path)
            .and_then(|mut file| {
                let mut text = String::new();
                std::io::Read::read_to_string(&mut file, &mut text).map(|_| text)
            })
            .map_err(|_| Unhealthy::NoHeartbeat)?;
        let secs: u64 = text.trim().parse().map_err(|_| Unhealthy::NoHeartbeat)?;
        let beat = UNIX_EPOCH + Duration::from_secs(secs);
        let age = match now.duration_since(beat) {
            Ok(age) => age,
            Err(ahead) if ahead.duration() <= SKEW => Duration::ZERO,
            Err(_) => return Err(Unhealthy::FromTheFuture),
        };
        if age > max_age {
            return Err(Unhealthy::Stale {
                age_seconds: age.as_secs(),
                limit_seconds: max_age.as_secs(),
            });
        }
        Ok(())
    }
}

/// Creates `dir` (0700) if it is missing, and refuses one that is not a directory (a link included)
/// owned by `uid` without group or other access.
fn ensure_private_dir(dir: &Path, uid: u32) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the heartbeat directory is not private to this user",
        ));
    }
    Ok(())
}

/// The user the process runs as.
fn effective_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// How long a pass of a polling service may take between beats, from its poll interval: three
/// intervals, and `pass` for one pass's own work (a catch-up, a statement, a slow provider).
pub fn max_age(interval: Duration, pass: Duration) -> Duration {
    interval.saturating_mul(3).saturating_add(pass)
}

/// Prints the one line of a `health` command and picks its exit status: 0 when healthy, 1 when not.
/// The line is `<name>: healthy` or `<name>: unhealthy: <reason>`. `reason` must be fixed text.
pub fn report(name: &str, result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => {
            println!("{name}: healthy");
            ExitCode::SUCCESS
        }
        Err(reason) => {
            println!("{name}: unhealthy: {reason}");
            ExitCode::FAILURE
        }
    }
}

/// The line printed when the configuration cannot be read. Fixed: a parse error can quote the line
/// that failed, and a line of a configuration may be a secret.
pub const CONFIGURATION_UNREADABLE: &str = "configuration unreadable";

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bezent-health-unit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn denied(result: io::Result<()>) -> bool {
        matches!(result, Err(e) if e.kind() == io::ErrorKind::PermissionDenied)
    }

    #[test]
    fn issue_166_a_missing_private_directory_is_created_0700_and_accepted_again() {
        let dir = scratch("create").join("private");
        ensure_private_dir(&dir, effective_uid()).unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        ensure_private_dir(&dir, effective_uid()).unwrap();
    }

    #[test]
    fn issue_166_a_directory_of_another_owner_is_refused() {
        // The test cannot chown to a user it is not; it asks for another uid instead, which a
        // directory of this user's is, to the check, a directory of someone else.
        let dir = scratch("owner").join("private");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(denied(ensure_private_dir(&dir, effective_uid() + 1)));
        ensure_private_dir(&dir, effective_uid()).unwrap();
    }

    #[test]
    fn issue_166_a_directory_open_to_group_or_other_is_refused() {
        for mode in [0o750, 0o705, 0o755, 0o770] {
            let dir = scratch(&format!("mode{mode:o}")).join("private");
            std::fs::create_dir(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
            assert!(
                denied(ensure_private_dir(&dir, effective_uid())),
                "{mode:o}"
            );
        }
    }

    #[test]
    fn issue_166_a_link_to_a_private_directory_is_refused() {
        let base = scratch("link");
        let real = base.join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
        let link = base.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        // The target is private and ours: only the link itself is what is refused.
        ensure_private_dir(&real, effective_uid()).unwrap();
        assert!(denied(ensure_private_dir(&link, effective_uid())));
    }

    /// The temporary file of the next beat of `path`, as `beat_at` will name it.
    fn next_temporary(path: &Path) -> PathBuf {
        let mut name = path.file_name().unwrap().to_owned();
        name.push(format!(
            ".{}.{}.tmp",
            std::process::id(),
            TEMPORARY.load(Ordering::Relaxed)
        ));
        path.with_file_name(name)
    }

    /// The temporary name comes from a counter shared by every beat of the process: two tests
    /// beating at once could take the name the other has planted.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn issue_166_a_beat_never_writes_into_a_file_already_at_its_temporary_path() {
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let path = scratch("temporary-file").join("beat");
        let hb = Heartbeat::new(&path);
        let temp = next_temporary(&path);
        std::fs::write(&temp, "planted\n").unwrap();
        let err = hb.beat().expect_err("a beat wrote over an existing file");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert!(!path.exists(), "no beat was published");
        hb.beat().unwrap();
        assert_eq!(hb.check(Duration::from_secs(30)), Ok(()));
    }

    #[test]
    fn issue_166_a_beat_never_follows_a_link_at_its_temporary_path() {
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let base = scratch("temporary-link");
        let path = base.join("beat");
        let hb = Heartbeat::new(&path);
        let target = base.join("target");
        std::fs::write(&target, "keep\n").unwrap();
        std::os::unix::fs::symlink(&target, next_temporary(&path)).unwrap();
        assert!(hb.beat().is_err(), "a beat followed a link");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep\n");
        assert!(!path.exists());
        hb.beat().unwrap();
        assert_eq!(hb.check(Duration::from_secs(30)), Ok(()));
    }
}
