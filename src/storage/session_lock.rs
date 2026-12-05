//! The advisory lock one session directory is worked under, ported from `Agent._session_lock`.
//!
//! Two Freehand processes (the CLI, the web server, a benchmark run) must not append turns to
//! one transcript at the same time. [`acquire`] takes a nonblocking exclusive `flock` on the
//! session's exact `.state/session.lock` inode; the returned guard releases it when dropped.
//! [`held_by_another`] is the read-only probe an interface uses to show that a session is busy
//! elsewhere without taking ownership; a process that holds a guard must not call it, because a
//! second descriptor in the same process conflicts just as another process would.
//!
//! Opening the lock file never truncates or replaces it, and creating a missing `.state`
//! directory does not change the mode of an existing profile directory.

use std::fmt;
use std::fs::{DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// An exclusive session lock, held until this value is dropped.
pub struct SessionLock {
    file: File,
}

impl Drop for SessionLock {
    fn drop(&mut self) {
        // A subprocess between fork and exec can still own a duplicate of this descriptor.
        let _ = self.file.unlock();
    }
}

impl fmt::Debug for SessionLock {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SessionLock")
    }
}

#[derive(Debug)]
pub enum Error {
    /// Another process holds the session's lock.
    Busy,
    Io {
        path: PathBuf,
        source: io::Error,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => {
                formatter.write_str("session is already running in another Freehand process")
            }
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Busy => None,
            Self::Io { source, .. } => Some(source),
        }
    }
}

/// The lock file inside a session's `.state` directory.
pub fn lock_path(state_dir: &Path) -> PathBuf {
    state_dir.join("session.lock")
}

/// Take the nonblocking exclusive lock for `state_dir` (`<session>/.state`). A missing state
/// directory is created as `0700`; an existing one keeps its mode.
pub fn acquire(state_dir: &Path) -> Result<SessionLock, Error> {
    let path = lock_path(state_dir);
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(state_dir)
        .map_err(|source| Error::Io {
            path: state_dir.to_path_buf(),
            source,
        })?;
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(&path)
        .map_err(|source| Error::Io {
            path: path.clone(),
            source,
        })?;
    match file.try_lock() {
        Ok(()) => Ok(SessionLock { file }),
        Err(TryLockError::WouldBlock) => Err(Error::Busy),
        Err(TryLockError::Error(source)) if source.kind() == ErrorKind::Interrupted => {
            // The lock request was interrupted before it was granted; try once more.
            match file.try_lock() {
                Ok(()) => Ok(SessionLock { file }),
                Err(TryLockError::WouldBlock) => Err(Error::Busy),
                Err(TryLockError::Error(source)) => Err(Error::Io { path, source }),
            }
        }
        Err(TryLockError::Error(source)) => Err(Error::Io { path, source }),
    }
}

/// Whether a session's lock is held by another process. A missing lock file is free. Only call
/// this when the caller does not hold [`SessionLock`] for the same session.
pub fn held_by_another(state_dir: &Path) -> io::Result<bool> {
    let path = lock_path(state_dir);
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    match file.try_lock_shared() {
        Ok(()) => {
            let _ = file.unlock();
            Ok(false)
        }
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::{Error, acquire, held_by_another, lock_path};
    use std::fs::{self, OpenOptions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    fn mode(path: &std::path::Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn independent_descriptors_exclude_until_the_guard_is_dropped() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join(".state");
        let held = acquire(&state).unwrap();
        assert!(matches!(acquire(&state), Err(Error::Busy)));
        let other = OpenOptions::new()
            .append(true)
            .open(lock_path(&state))
            .unwrap();
        assert!(other.try_lock().is_err());
        assert!(held_by_another(&state).unwrap());
        let inherited = held.file.try_clone().unwrap();
        drop(held);
        let free = acquire(&state).expect("free after release");
        drop(inherited);
        assert!(other.try_lock().is_err());
        drop(free);
        other.try_lock().expect("free after release");
        other.unlock().expect("release the probe");
        assert!(!held_by_another(&state).unwrap());
    }

    #[test]
    fn locking_keeps_the_directory_mode_file_mode_and_inode() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join(".state");
        fs::create_dir(&state).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o750)).unwrap();
        let path = lock_path(&state);
        fs::write(&path, b"kept bytes").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let inode = fs::metadata(&path).unwrap().ino();
        {
            let _held = acquire(&state).unwrap();
        }
        assert_eq!(mode(&state), 0o750);
        assert_eq!(mode(&path), 0o640);
        assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
        assert_eq!(fs::read(&path).unwrap(), b"kept bytes");
    }

    #[test]
    fn a_new_state_directory_and_lock_file_are_private() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("session").join(".state");
        let _held = acquire(&state).unwrap();
        assert_eq!(mode(&state), 0o700);
        assert_eq!(mode(&lock_path(&state)), 0o600);
    }
}
