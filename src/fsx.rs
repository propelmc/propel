//! File primitives with one shape on every platform: the single `fsync` ([`fsync`]), atomic
//! replacement ([`write_atomic`]: temp file in the same directory, fsync, rename, then the
//! directory's fsync on Unix), unique names for staging, exec bits, the ownership check for a
//! file root may run ([`trusted_root_owned`]), and the root lock that serializes every command
//! that changes `<root>` ([`RootLock`]).

use crate::error::{Error, Result};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Flushes `f` to disk: the one place that may (`clippy.toml` bans `sync_all` elsewhere).
pub fn fsync(f: &File) -> std::io::Result<()> {
    #[allow(clippy::disallowed_methods, reason = "the one fsync primitive")]
    f.sync_all()
}

/// Flushes the directory `dir` itself (the rename in it) on Unix; a no-op on Windows, where a
/// directory can't be opened as a file.
pub fn fsync_dir(dir: &Path) -> std::io::Result<()> {
    if cfg!(unix) {
        fsync(&File::open(dir)?)?;
    }
    Ok(())
}

/// A name no other call in this or another process returns: pid, time and a counter.
pub fn unique_name() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "{:x}-{:x}-{:x}",
        std::process::id(),
        nanos,
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// Replaces `path` with `bytes` atomically: readers see the old content or the new, never a part.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| Error::internal(format!("{} has no parent directory", path.display())))?;
    fs::create_dir_all(dir).map_err(|e| Error::io(dir.display(), &e))?;
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let tmp = dir.join(format!(".{name}.tmp-{}", unique_name()));
    let written = (|| {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        fsync(&f)?;
        drop(f);
        fs::rename(&tmp, path)?;
        fsync_dir(dir)
    })();
    written.map_err(|e| {
        let _ = fs::remove_file(&tmp);
        Error::io(path.display(), &e)
    })
}

/// Removes `path` (a file, a symlink or a whole directory tree); one that doesn't exist is fine.
pub fn remove_all(path: &Path) -> Result<()> {
    let r = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => Err(e),
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
    };
    r.map_err(|e| Error::io(format!("removing {}", path.display()), &e))
}

/// Whether `p` is `target` however spelled: the same path, or the same file once symlinks are
/// resolved (`target_real`: `target` resolved, computed once by the caller).
pub fn same_path(p: &Path, target: &Path, target_real: Option<&Path>) -> bool {
    p == target || target_real.is_some_and(|r| fs::canonicalize(p).is_ok_and(|c| c == r))
}

/// Whether `path` is a file this user can run (on Windows: any file).
pub fn is_executable(path: &Path) -> bool {
    let Ok(m) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    let runnable = {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o111 != 0
    };
    #[cfg(not(unix))]
    let runnable = true;
    m.is_file() && runnable
}

/// Whether `path` is a regular file (not a link) that only `uid` (root: 0) can change: it and
/// its directory are owned by `uid` and writable by neither group nor others. On Windows, where
/// `propel` never runs anything as an administrator, any file.
pub fn trusted_root_owned(path: &Path, uid: u32) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let locked = |m: &fs::Metadata| m.uid() == uid && m.mode() & 0o022 == 0;
        let Some(dir) = path.parent() else {
            return false;
        };
        match (fs::symlink_metadata(path), fs::metadata(dir)) {
            (Ok(f), Ok(d)) => f.is_file() && locked(&f) && d.is_dir() && locked(&d),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = uid;
        path.is_file()
    }
}

/// Sets `rwxr-xr-x` on `path` (Unix; nothing to do on Windows).
pub fn make_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .map_err(|e| Error::io(path.display(), &e))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// An exclusive lock on `<root>/.lock`, held while a command changes `<root>`: two installs
/// never interleave, and staging is only cleaned by the holder. Released on drop.
///
/// A lock still held after [`LOCK_PATIENCE`] is `in_use`. The short wait covers a holder that
/// just finished: a process another thread is spawning shares the lock's open file from its fork
/// until its `exec` closes it (`O_CLOEXEC`).
#[derive(Debug)]
pub struct RootLock {
    _file: File,
    pub path: PathBuf,
}

/// How long [`RootLock::acquire`] waits for a held lock.
pub const LOCK_PATIENCE: std::time::Duration = std::time::Duration::from_secs(1);

impl RootLock {
    pub fn acquire(path: &Path) -> Result<RootLock> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| Error::io(dir.display(), &e))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .map_err(|e| Error::io(path.display(), &e))?;
        let deadline = std::time::Instant::now() + LOCK_PATIENCE;
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(fs::TryLockError::WouldBlock) => {
                    return Err(Error::new(
                        crate::error::code::IN_USE,
                        "another propel command is changing this installation",
                    )
                    .with_hint("Wait for it to finish, then run this again"));
                }
                Err(fs::TryLockError::Error(e)) => return Err(Error::io(path.display(), &e)),
            }
        }
        Ok(RootLock {
            _file: file,
            path: path.to_path_buf(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_atomic_replaces_and_leaves_no_temp() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub/state.json");
        write_atomic(&p, b"one").unwrap();
        write_atomic(&p, b"two").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"two");
        let names: Vec<_> = fs::read_dir(p.parent().unwrap()).unwrap().collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn write_atomic_fails_cleanly() {
        let d = tempfile::tempdir().unwrap();
        // The target is a directory: the rename fails and the temp file is removed.
        let p = d.path().join("dir");
        fs::create_dir_all(p.join("inner")).unwrap();
        let e = write_atomic(&p, b"x").unwrap_err();
        assert_eq!(e.code, "internal");
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
        assert!(write_atomic(Path::new(""), b"x").is_err());
    }

    #[test]
    fn unique_names_differ() {
        assert_ne!(unique_name(), unique_name());
    }

    #[test]
    fn remove_all_handles_every_kind() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("f");
        fs::write(&f, b"x").unwrap();
        remove_all(&f).unwrap();
        assert!(!f.exists());
        let t = d.path().join("t/a/b");
        fs::create_dir_all(&t).unwrap();
        remove_all(&d.path().join("t")).unwrap();
        assert!(!d.path().join("t").exists());
        remove_all(&d.path().join("missing")).unwrap();
    }

    #[test]
    fn executables() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("tool");
        fs::write(&f, b"#!/bin/sh\n").unwrap();
        assert_eq!(is_executable(&f), cfg!(windows));
        make_executable(&f).unwrap();
        assert!(is_executable(&f));
        assert!(!is_executable(d.path()));
        assert!(!is_executable(&d.path().join("missing")));
        assert!(make_executable(&d.path().join("missing")).is_err() || cfg!(windows));
        fsync_dir(d.path()).unwrap();
    }

    #[test]
    fn only_owned_and_locked_files_are_trusted() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("lib");
        fs::create_dir(&dir).unwrap();
        let f = dir.join("propel-engine");
        fs::write(&f, b"x").unwrap();
        assert!(!trusted_root_owned(&dir.join("missing"), 0));
        assert!(!trusted_root_owned(Path::new("/"), 0));
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
            let me = fs::metadata(&f).unwrap().uid();
            let mode = |p: &Path, m| fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
            mode(&dir, 0o755);
            mode(&f, 0o755);
            assert!(trusted_root_owned(&f, me));
            if me != 0 {
                assert!(!trusted_root_owned(&f, 0), "not root's");
            }
            mode(&f, 0o775);
            assert!(!trusted_root_owned(&f, me), "group-writable file");
            mode(&f, 0o757);
            assert!(!trusted_root_owned(&f, me), "world-writable file");
            mode(&f, 0o755);
            mode(&dir, 0o777);
            assert!(!trusted_root_owned(&f, me), "world-writable directory");
            mode(&dir, 0o755);
            let link = dir.join("link");
            symlink(&f, &link).unwrap();
            assert!(!trusted_root_owned(&link, me), "a link");
            assert!(!trusted_root_owned(&dir, me), "a directory");
        }
        #[cfg(not(unix))]
        assert!(trusted_root_owned(&f, 0));
    }

    #[test]
    fn the_root_lock_is_exclusive() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("root/.lock");
        let held = RootLock::acquire(&p).unwrap();
        assert_eq!(held.path, p);
        let e = RootLock::acquire(&p).unwrap_err();
        assert_eq!(e.code, "in_use");
        drop(held);
        // A lock released while it waits is taken.
        let held = RootLock::acquire(&p).unwrap();
        let t0 = std::time::Instant::now();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            drop(held);
        });
        RootLock::acquire(&p).unwrap();
        assert!(t0.elapsed() < LOCK_PATIENCE);
        release.join().unwrap();
        // A lock file that can't be opened.
        assert!(RootLock::acquire(d.path()).is_err());
    }
}
