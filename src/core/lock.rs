//! The lock that keeps two lancet processes off the same install.

use std::fs::File;
use std::path::Path;

use crate::core::error::{Error, FileAction, Result, file_error};
use crate::platform::open_exclusive;

/// The lock file, in the install folder. Its existence alone means nothing: only an open handle
/// to it holds the lock.
pub const LOCK_FILE: &str = ".lancet-lock";

/// The lock on the install in a folder, held until this is dropped.
#[derive(Debug)]
pub struct InstallLock {
    _file: File,
}

impl InstallLock {
    /// Takes the lock on the install in `dir`, which must exist. Fails if another lancet holds it.
    pub fn hold(dir: &Path) -> Result<Self> {
        let path = dir.join(LOCK_FILE);
        match open_exclusive(&path).map_err(file_error(FileAction::Create, &path))? {
            Some(file) => Ok(Self { _file: file }),
            None => Err(Error::Locked {
                dir: dir.to_path_buf(),
            }),
        }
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
        let lock = InstallLock::hold(&dir).unwrap();
        // Another holder is refused, in this process as in another one.
        assert!(matches!(InstallLock::hold(&dir), Err(Error::Locked { dir: d }) if d == dir));
        let other = test_target("lock-other").parent().unwrap().to_path_buf();
        InstallLock::hold(&other).unwrap();
        std::fs::remove_dir_all(&other).unwrap();
        // Once given up, another holder may take it.
        drop(lock);
        assert!(
            eventually(|| InstallLock::hold(&dir).is_ok()),
            "still locked"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
