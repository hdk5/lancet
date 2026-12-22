//! The commit: moving downloaded files into place and deleting what's gone,
//! with the read-only handling and the retries both need.

use std::fs::{self, Metadata};
use std::io::{self, ErrorKind};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::download::tmp_path;
use crate::plan::GameFile;
use crate::report::{Report, bytes};

/// How long to keep retrying a rename or a delete that another program blocks.
const RETRY_FOR: Duration = Duration::from_secs(10);

/// Once every file is downloaded and checked, moves each `.tmp` over its file. Files without a
/// `.tmp` were found already in place by the skip rule.
pub fn replace_files(dir: &Path, files: &[&GameFile]) -> Result<()> {
    for file in files {
        let target = dir.join(&file.path);
        let tmp = tmp_path(&target);
        if !tmp.exists() && target.exists() {
            continue;
        }
        replace(&tmp, &target).with_context(|| format!("can't replace {}", target.display()))?;
    }
    Ok(())
}

/// Renames `from` over `to`, clearing `to`'s read-only attribute first, and retrying for a
/// while if another program, such as antivirus software, holds either open.
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(to) {
        clear_readonly(to, &meta);
    }
    with_retries(|| fs::rename(from, to))
}

/// Deletes the files in `delete`, then any `<path>.tmp` still there whose `<path>` is in
/// `known`, the old and new file lists, then the folders those deletions left empty.
/// Reports how many files and bytes were deleted, and with `-v` each path.
pub fn delete_files(
    dir: &Path,
    delete: &[String],
    known: &[String],
    report: &dyn Report,
) -> Result<()> {
    let mut deleted = Vec::new();
    for path in delete {
        if let Some(size) = remove_file(&dir.join(path))? {
            deleted.push((path.clone(), size));
        }
    }
    for path in known {
        let tmp = tmp_path(&dir.join(path));
        if let Some(size) = remove_file(&tmp)? {
            deleted.push((format!("{path}.tmp"), size));
        }
    }
    for (path, _) in &deleted {
        remove_empty_folders(dir, &dir.join(path));
    }
    if !deleted.is_empty() {
        for (path, _) in &deleted {
            report.detail(&format!("Deleted {path}"));
        }
        let total = deleted.iter().map(|(_, size)| size).sum();
        report.info(&format!(
            "Deleted files: {} ({})",
            deleted.len(),
            bytes(total)
        ));
    }
    Ok(())
}

/// Deletes the file at `path`, if there is one, and returns its size. A folder there is left
/// alone.
fn remove_file(path: &Path) -> Result<Option<u64>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => return Ok(None),
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("can't delete {}", path.display())),
    };
    clear_readonly(path, &meta);
    match with_retries(|| fs::remove_file(path)) {
        Ok(()) => Ok(Some(meta.len())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("can't delete {}", path.display())),
    }
}

/// Deletes the folders between `file` and the install folder `dir` that are empty, going up
/// from `file` and stopping at the first one that isn't. A link or junction stops it too: it's
/// never followed or deleted.
fn remove_empty_folders(dir: &Path, file: &Path) {
    let mut parent = file.parent();
    while let Some(folder) = parent.filter(|p| *p != dir && p.starts_with(dir)) {
        let is_link = fs::symlink_metadata(folder).map_or(true, |m| m.file_type().is_symlink());
        if is_link || fs::remove_dir(folder).is_err() {
            break;
        }
        parent = folder.parent();
    }
}

/// Runs `op` until it succeeds, fails for another reason than a file held open or locked by
/// another program, or `RETRY_FOR` has passed, waiting longer each time.
fn with_retries<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let started = Instant::now();
    let mut wait = Duration::from_millis(50);
    loop {
        match op() {
            Err(e) if blocked(&e) && started.elapsed() + wait < RETRY_FOR => {
                thread::sleep(wait);
                wait = (wait * 2).min(Duration::from_secs(1));
            }
            result => return result,
        }
    }
}

/// Whether `e` means another program holds the file: on Windows, access denied, busy, or a
/// sharing or lock violation. Elsewhere an open file doesn't stop a rename or delete, and these
/// errors don't go away by waiting, so nothing counts.
fn blocked(e: &io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    cfg!(windows)
        && (matches!(
            e.kind(),
            ErrorKind::PermissionDenied | ErrorKind::ResourceBusy
        ) || matches!(
            e.raw_os_error(),
            Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
        ))
}

/// Clears the read-only attribute, which makes Windows refuse to delete or replace a file.
/// Elsewhere it doesn't matter, so nothing is changed.
fn clear_readonly(path: &Path, meta: &Metadata) {
    let mut permissions = meta.permissions();
    if cfg!(windows) && permissions.readonly() {
        // On Windows this only clears the attribute (the lint is about Unix modes).
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        let _ = fs::set_permissions(path, permissions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_util::{Recorder, test_target};

    /// `path` with the system's separator.
    fn sep(path: &str) -> String {
        path.replace('/', std::path::MAIN_SEPARATOR_STR)
    }

    #[test]
    fn deleting() {
        let dir = test_target("delete").parent().unwrap().to_path_buf();
        fs::create_dir_all(dir.join("a/b")).unwrap();
        fs::create_dir_all(dir.join("c")).unwrap();
        fs::write(dir.join("a/b/x"), "12").unwrap();
        fs::write(dir.join("c/x"), "3").unwrap();
        fs::write(dir.join("c/keep"), "").unwrap();
        // Leftover .tmp files: of a known path, and of an unknown one.
        fs::write(dir.join("c/new.tmp"), "4567").unwrap();
        fs::write(dir.join("c/other.tmp"), "").unwrap();
        // A read-only file.
        let mut permissions = fs::metadata(dir.join("c/x")).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(dir.join("c/x"), permissions).unwrap();

        let delete = [sep("a/b/x"), sep("c/x"), sep("not/there")];
        let known = [sep("c/new"), sep("c/keep")];
        delete_files(&dir, &delete, &known, &Recorder::default()).unwrap();
        assert!(!dir.join("a").exists(), "emptied folders deleted");
        assert!(!dir.join("c/x").exists(), "read-only file deleted");
        assert!(!dir.join("c/new.tmp").exists());
        assert!(dir.join("c/keep").exists());
        assert!(dir.join("c/other.tmp").exists(), "unknown .tmp kept");
        assert!(dir.exists(), "the install folder itself stays");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn replacing_a_read_only_file() {
        let dir = test_target("replace").parent().unwrap().to_path_buf();
        let file = GameFile {
            path: "x.dll".into(),
            hash: 0,
            size: 3,
        };
        fs::write(dir.join("x.dll"), "old").unwrap();
        let mut permissions = fs::metadata(dir.join("x.dll")).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(dir.join("x.dll"), permissions).unwrap();
        fs::write(dir.join("x.dll.tmp"), "new").unwrap();
        replace_files(&dir, &[&file]).unwrap();
        assert_eq!(fs::read(dir.join("x.dll")).unwrap(), b"new");
        fs::remove_dir_all(&dir).unwrap();
    }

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
