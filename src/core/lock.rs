//! The lock that keeps two lancet processes off the same install.

use std::fs::File;
use std::path::Path;

use crate::core::error::{Error, FileAction, Result, file_error};
use crate::platform::open_exclusive;

/// The lock file, in the install folder. Its existence alone means nothing: only an open handle
/// to it holds the lock.
pub const LOCK_FILE: &str = ".lancet-lock";

/// The lock on the install in a folder. Not held until [`hold`](Self::hold), since a new install's
/// folder has to be created first; then held until this is dropped.
pub struct InstallLock<'a> {
    dir: &'a Path,
    file: Option<File>,
}

impl<'a> InstallLock<'a> {
    /// The lock on the install in `dir`, not held yet.
    pub fn new(dir: &'a Path) -> Self {
        Self { dir, file: None }
    }

    /// The install folder.
    pub fn dir(&self) -> &'a Path {
        self.dir
    }

    /// Takes the lock, unless this holds it already. The folder must exist. Fails if another
    /// lancet holds the lock.
    pub fn hold(&mut self) -> Result<()> {
        if self.file.is_some() {
            return Ok(());
        }
        let path = self.dir.join(LOCK_FILE);
        match open_exclusive(&path).map_err(file_error(FileAction::Create, &path))? {
            Some(file) => self.file = Some(file),
            None => {
                return Err(Error::Locked {
                    dir: self.dir.to_path_buf(),
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::core::test_util::{eventually, test_target};

    #[test]
    fn one_holder() {
        let dir = test_target("lock").parent().unwrap().to_path_buf();
        // A leftover lock file doesn't count.
        std::fs::write(dir.join(LOCK_FILE), "").unwrap();
        let mut lock = InstallLock::new(&dir);
        lock.hold().unwrap();
        // Taking it again is fine.
        lock.hold().unwrap();
        // Another holder is refused, in this process as in another one.
        let mut second = InstallLock::new(&dir);
        assert!(matches!(second.hold(), Err(Error::Locked { dir: d }) if d == dir));
        let other = test_target("lock-other").parent().unwrap().to_path_buf();
        InstallLock::new(&other).hold().unwrap();
        std::fs::remove_dir_all(&other).unwrap();
        // Once given up, another holder may take it.
        drop(lock);
        assert!(eventually(|| second.hold().is_ok()), "still locked");
        drop(second);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
