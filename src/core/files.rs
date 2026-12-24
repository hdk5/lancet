//! Replacing and deleting files that another program may hold open for a moment.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::core::error::{FileAction, FileError, file_error};
use crate::platform::{clear_readonly, held_open};

/// How long to keep retrying what another program blocks by holding a file open.
const RETRY_FOR: Duration = Duration::from_secs(10);

/// Where the new `target` is written, before it replaces the file there.
pub fn tmp_path(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

/// Renames `from` over `to`, clearing `to`'s read-only attribute first, and retrying for a
/// while if another program, such as antivirus software, holds either open.
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(to) {
        clear_readonly(to, &meta);
    }
    with_retries(|| fs::rename(from, to))
}

/// Deletes the file at `path`, if there is one, and returns its size. A folder there is left
/// alone.
pub fn remove_file(path: &Path) -> Result<Option<u64>, FileError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => return Ok(None),
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(file_error(FileAction::Delete, path)(e)),
    };
    clear_readonly(path, &meta);
    match with_retries(|| fs::remove_file(path)) {
        Ok(()) => Ok(Some(meta.len())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(file_error(FileAction::Delete, path)(e)),
    }
}

/// Runs `op` until it succeeds, fails for another reason than a file held open or locked by
/// another program, or `RETRY_FOR` has passed, waiting longer each time.
pub fn with_retries<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let started = Instant::now();
    let mut wait = Duration::from_millis(50);
    loop {
        match op() {
            Err(e) if held_open(&e) && started.elapsed() + wait < RETRY_FOR => {
                thread::sleep(wait);
                wait = (wait * 2).min(Duration::from_secs(1));
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_only_blocked_files() {
        let mut calls = 0;
        let result: io::Result<()> = with_retries(|| {
            calls += 1;
            Err(io::Error::from(ErrorKind::NotFound))
        });
        assert!(result.is_err());
        assert_eq!(calls, 1);

        // Access denied means a file held open only on Windows; elsewhere it's final.
        let mut calls = 0;
        let result = with_retries(|| {
            calls += 1;
            match calls {
                1 | 2 => Err(io::Error::from(ErrorKind::PermissionDenied)),
                _ => Ok(()),
            }
        });
        if cfg!(windows) {
            result.unwrap();
            assert_eq!(calls, 3);
        } else {
            assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
            assert_eq!(calls, 1);
        }
    }

    #[test]
    #[cfg(windows)]
    fn a_file_held_open_is_retried() {
        use std::os::windows::fs::OpenOptionsExt;

        use crate::core::test_util::test_target;

        let dir = test_target("held").parent().unwrap().to_path_buf();
        let path = dir.join("held.dll");
        fs::write(&path, "x").unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let closer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        assert_eq!(remove_file(&path).unwrap(), Some(1));
        closer.join().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }
}
