//! The commit: moving downloaded files into place and deleting what's gone.

use std::fs;
use std::path::Path;

use crate::core::error::{FileAction, FileError, file_error};
use crate::core::files::{remove_file, replace, tmp_path};
use crate::core::game_path::GamePath;
use crate::core::plan::{GameFile, disk_path};
use crate::core::report::{Event, Report};

/// Once every file is downloaded and checked, moves each `.tmp` over its file. Files without a
/// `.tmp` were found already in place by the skip rule.
pub fn replace_files(dir: &Path, files: &[&GameFile]) -> Result<(), FileError> {
    for file in files {
        let target = disk_path(dir, &file.path);
        let tmp = tmp_path(&target);
        if !tmp.exists() && target.exists() {
            continue;
        }
        replace(&tmp, &target).map_err(file_error(FileAction::Replace, &target))?;
    }
    Ok(())
}

/// Deletes the files in `delete`, then any `<path>.tmp` still there whose `<path>` is in
/// `known`, the old and new file lists, and the folders those deletions leave empty.
/// Reports each path as it's deleted, then how many files and bytes.
pub fn delete_files(
    dir: &Path,
    delete: &[&GamePath],
    known: &[&GamePath],
    report: &dyn Report,
) -> Result<(), FileError> {
    let (mut files, mut bytes) = (0, 0);
    let mut deleted = |path: &str, file: &Path, size: u64| {
        remove_empty_folders(dir, file);
        report.event(Event::DeletedFile { path });
        files += 1;
        bytes += size;
    };
    for path in delete {
        let file = disk_path(dir, path);
        if let Some(size) = remove_file(&file)? {
            deleted(path.as_str(), &file, size);
        }
    }
    for path in known {
        let tmp = tmp_path(&disk_path(dir, path));
        if let Some(size) = remove_file(&tmp)? {
            deleted(&format!("{}.tmp", path.as_str()), &tmp, size);
        }
    }
    if files > 0 {
        report.event(Event::Deleted { files, bytes });
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    use crate::core::test_util::{Recorder, test_target};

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

        let [x, cx, not_there, new, keep] =
            ["a/b/x", "c/x", "not/there", "c/new", "c/keep"].map(|path| path.parse().unwrap());
        delete_files(
            &dir,
            &[&x, &cx, &not_there],
            &[&new, &keep],
            &Recorder::default(),
        )
        .unwrap();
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
            path: "x.dll".parse().unwrap(),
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
}
