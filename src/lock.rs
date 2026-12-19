//! The lock that keeps two lancet processes off the same install.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result, anyhow};

/// The lock file, in the install folder. Its existence alone means nothing: only an open handle
/// to it holds the lock.
pub const LOCK_FILE: &str = ".lancet-lock";

/// The locks this process holds, kept open until it exits.
static HELD: Mutex<Vec<(PathBuf, File)>> = Mutex::new(Vec::new());

/// Takes the lock on the install in `dir`, which must exist, unless this process holds it
/// already. Fails if another process holds it.
pub fn hold(dir: &Path) -> Result<()> {
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if held.iter().any(|(d, _)| d == dir) {
        return Ok(());
    }
    let path = dir.join(LOCK_FILE);
    let file = match open_exclusive(&path) {
        Ok(Some(file)) => file,
        Ok(None) => {
            return Err(anyhow!(
                "Another lancet is already working on {}.",
                dir.display()
            ));
        }
        Err(e) => return Err(e).with_context(|| format!("can't create {}", path.display())),
    };
    held.push((dir.to_path_buf(), file));
    Ok(())
}

/// Gives up the lock on `dir`, so a test can delete the folder.
#[cfg(test)]
pub fn release(dir: &Path) {
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    held.retain(|(d, _)| d != dir);
}

/// Opens `path` with no sharing allowed, so no other process can open it while it's open.
/// `None` if another process has it open.
#[cfg(windows)]
fn open_exclusive(path: &Path) -> io::Result<Option<File>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;

    match OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(path)
    {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Opens `path` and locks it with an advisory lock, which other lancet processes respect.
/// `None` if another process holds the lock.
#[cfg(not(windows))]
fn open_exclusive(path: &Path) -> io::Result<Option<File>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_util::test_target;

    #[test]
    fn one_holder() {
        let dir = test_target("lock").parent().unwrap().to_path_buf();
        // A leftover lock file doesn't count.
        std::fs::write(dir.join(LOCK_FILE), "").unwrap();
        hold(&dir).unwrap();
        // Taking it again in the same process is fine.
        hold(&dir).unwrap();
        // Another holder (here another handle, as another process would have) is refused.
        assert!(open_exclusive(&dir.join(LOCK_FILE)).unwrap().is_none());
        let other = test_target("lock-other").parent().unwrap().to_path_buf();
        assert!(open_exclusive(&other.join(LOCK_FILE)).unwrap().is_some());
        std::fs::remove_dir_all(&other).unwrap();
        // Once given up, another holder may take it.
        release(&dir);
        assert!(open_exclusive(&dir.join(LOCK_FILE)).unwrap().is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
