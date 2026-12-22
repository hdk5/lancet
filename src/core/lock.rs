//! The lock that keeps two lancet processes off the same install.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::core::error::{Error, FileAction, Result, file_error};
use crate::platform::open_exclusive;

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
            return Err(Error::Locked {
                dir: dir.to_path_buf(),
            });
        }
        Err(e) => return Err(file_error(FileAction::Create, &path)(e).into()),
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

#[cfg(test)]
mod tests {
    use super::*;

    use std::thread;
    use std::time::{Duration, Instant};

    use crate::core::test_util::test_target;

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
        // Once given up, another holder may take it. On Linux not always at once: a program that
        // another test is just starting has a copy of every open file until it runs.
        release(&dir);
        let given_up = Instant::now();
        while open_exclusive(&dir.join(LOCK_FILE)).unwrap().is_none() {
            assert!(given_up.elapsed().as_secs() < 5, "still locked");
            thread::sleep(Duration::from_millis(10));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
