//! The game's file list, and what an install or update downloads and deletes.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fs;
use std::num::ParseIntError;
use std::path::{Path, PathBuf};

use crate::core::api::FileEntry;
use crate::core::files::tmp_path;
use crate::core::game_path::{GamePath, PathProblem};
use crate::core::metadata;
use crate::platform::join_name;

/// What's wrong with a list of the game's files: an entry of it, by its path in the list.
#[derive(Debug)]
pub struct FileListError {
    pub path: String,
    pub problem: EntryProblem,
}

/// What's wrong with an entry of a file list.
#[derive(Debug)]
pub enum EntryProblem {
    /// The checksum isn't a number.
    Hash(ParseIntError),
    /// The size isn't a number.
    Size(ParseIntError),
    /// The path isn't safe to write to.
    Path(PathProblem),
    /// The same file was listed before, as `first`, with another checksum or size.
    Conflict { first: String },
}

/// What's wrong with an install, as far as can be told without hashing its files.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Damage {
    /// It was never finished, or its config is damaged.
    Incomplete,
    /// Its `manifest.json` is missing or damaged.
    Manifest,
    /// This many files are missing or have the wrong size.
    Files(usize),
}

/// A file of the game.
#[derive(Clone, Debug)]
pub struct GameFile {
    pub path: GamePath,
    /// The expected CRC-64/XZ.
    pub hash: u64,
    pub size: u64,
}

/// Where the game's file or folder `path` is on disk, in the install folder `dir`, or where it
/// would be created. The game ignores case in names, as Windows and Wine do, so whatever is there
/// under a name that differs only in case is used, rather than having both.
pub fn disk_path(dir: &Path, path: &GamePath) -> PathBuf {
    path.as_str().split('/').fold(dir.to_path_buf(), join_name)
}

/// What two paths of the same file have in common, since the game ignores case in names.
fn file_key(path: &GamePath) -> String {
    path.as_str().to_lowercase()
}

/// Converts manifest entries to files, checking every path. Paths start
/// with `/` or `//`, and the EN manifest lists many files both ways. Paths that are the same
/// once normalized, compared case-insensitively, are one file: kept once if hash and size
/// agree, an error otherwise.
pub fn game_files(entries: &[FileEntry]) -> Result<Vec<GameFile>, FileListError> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut files: Vec<GameFile> = Vec::new();
    for e in entries {
        let bad = |problem| FileListError {
            path: e.path.clone(),
            problem,
        };
        let path = e.path.parse().map_err(|p| bad(EntryProblem::Path(p)))?;
        let hash = e.hash.parse().map_err(|e| bad(EntryProblem::Hash(e)))?;
        let size = e.size.parse().map_err(|e| bad(EntryProblem::Size(e)))?;
        match seen.entry(file_key(&path)) {
            Entry::Occupied(same) => {
                let first = &files[*same.get()];
                if (first.hash, first.size) != (hash, size) {
                    return Err(bad(EntryProblem::Conflict {
                        first: first.path.as_str().into(),
                    }));
                }
            }
            Entry::Vacant(new) => {
                new.insert(files.len());
                files.push(GameFile { path, hash, size });
            }
        }
    }
    Ok(files)
}

/// What an install or update does.
pub struct Plan<'a> {
    pub download: Vec<&'a GameFile>,
    pub delete: Vec<&'a GamePath>,
    /// Every path in the old and new file lists, whose leftover `.tmp` files are deleted.
    pub known: Vec<&'a GamePath>,
}

/// Compares the new file list with the old one: download files that are new,
/// changed, missing or the wrong size; delete files that are gone. A file whose name only changed
/// case is the same file, and keeps the name it has on disk.
pub fn plan<'a>(files: &'a [GameFile], old: &'a [GameFile], dir: &Path) -> Plan<'a> {
    let mut old: HashMap<String, &GameFile> = old.iter().map(|f| (file_key(&f.path), f)).collect();
    let mut download = Vec::new();
    for file in files {
        let unchanged = old
            .remove(&file_key(&file.path))
            .is_some_and(|old| old.hash == file.hash);
        if !(unchanged && size_ok(dir, file)) {
            download.push(file);
        }
    }
    // The files of the new list were taken out above.
    let mut delete: Vec<&GamePath> = old.into_values().map(|f| &f.path).collect();
    delete.sort();
    let known = files
        .iter()
        .map(|f| &f.path)
        .chain(delete.iter().copied())
        .collect();
    Plan {
        download,
        delete,
        known,
    }
}

/// Whether `file` exists in `dir` with the right size.
pub fn size_ok(dir: &Path, file: &GameFile) -> bool {
    fs::metadata(disk_path(dir, &file.path)).is_ok_and(|m| m.len() == file.size)
}

/// Bytes left to download: partial `.tmp` files from an earlier run count as downloaded.
pub fn download_size(dir: &Path, files: &[&GameFile]) -> u64 {
    files
        .iter()
        .map(|f| {
            let partial = fs::metadata(tmp_path(&disk_path(dir, &f.path))).map_or(0, |m| m.len());
            f.size - partial.min(f.size)
        })
        .sum()
}

/// The pre-launch check, like the official launcher's start check: whether
/// every file in the local `manifest.json` exists with the right size. No hashing, so it's quick.
/// Returns what's wrong, if anything. Without a usable `manifest.json`, a repair checks every file.
pub fn damaged(dir: &Path) -> Option<Damage> {
    let files = match game_files(&metadata::old_files(dir)) {
        Ok(files) if !files.is_empty() => files,
        _ => return Some(Damage::Manifest),
    };
    let bad = files.iter().filter(|f| !size_ok(dir, f)).count();
    (bad > 0).then_some(Damage::Files(bad))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::core::server::Server;
    use crate::core::test_util::{test_game, test_target};

    #[test]
    fn pre_launch_check() {
        let dir = test_target("pre-launch").parent().unwrap().to_path_buf();
        assert_eq!(damaged(&dir), Some(Damage::Manifest));
        let entries = [
            FileEntry {
                path: "//a/x.dll".into(),
                hash: "1".into(),
                size: "3".into(),
            },
            FileEntry {
                path: "/a/x.dll".into(),
                hash: "1".into(),
                size: "3".into(),
            },
        ];
        metadata::write_manifest(&dir, Server::EN, &test_game(), &entries).unwrap();
        assert_eq!(damaged(&dir), Some(Damage::Files(1)));
        fs::create_dir(dir.join("a")).unwrap();
        fs::write(dir.join("a/x.dll"), "ab").unwrap();
        assert_eq!(damaged(&dir), Some(Damage::Files(1)), "wrong size");
        fs::write(dir.join("a/x.dll"), "abc").unwrap();
        assert_eq!(damaged(&dir), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn download_size_counts_partial_files() {
        let dir = test_target("size").parent().unwrap().to_path_buf();
        let file = |path: &str, size| GameFile {
            path: path.parse().unwrap(),
            hash: 0,
            size,
        };
        let files = [file("a", 10), file("b", 10), file("c", 10)];
        fs::write(dir.join("a.tmp"), [0; 4]).unwrap();
        fs::write(dir.join("b.tmp"), [0; 12]).unwrap();
        assert_eq!(
            download_size(&dir, &files.iter().collect::<Vec<_>>()),
            6 + 10
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn update_plan() {
        let dir = test_target("plan").parent().unwrap().to_path_buf();
        let file = |path: &str, hash: u64, size: u64| GameFile {
            path: path.parse().unwrap(),
            hash,
            size,
        };
        let entry = |path: &str, hash: u64| GameFile {
            path: path.parse().unwrap(),
            hash,
            size: 0,
        };
        for (path, size) in [("same", 3), ("wrong_size", 2), ("changed", 3), ("Case", 3)] {
            fs::write(dir.join(path), vec![0; size]).unwrap();
        }
        let files = [
            file("same", 1, 3),
            file("wrong_size", 1, 3),
            file("missing", 1, 3),
            file("changed", 2, 3),
            file("new", 1, 3),
            file("case", 1, 3),
        ];
        let old = [
            entry("same", 1),
            entry("wrong_size", 1),
            entry("missing", 1),
            entry("changed", 1),
            entry("Case", 1),
            entry("gone/a.dll", 1),
        ];
        let plan = plan(&files, &old, &dir);
        let download: Vec<&str> = plan.download.iter().map(|f| f.path.as_str()).collect();
        // "Case" is "case": neither downloaded again nor deleted.
        assert_eq!(download, ["wrong_size", "missing", "changed", "new"]);
        assert_eq!(plan.delete, [&"gone/a.dll".parse().unwrap()]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn paths_on_disk() {
        // Compared as text: as paths, Windows takes `/` and `\` for the same.
        let text = |path: &str| {
            let path = disk_path(Path::new("game"), &path.parse().unwrap());
            path.into_os_string().into_string().unwrap()
        };
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(text("a/b c/x.dll"), format!("game{sep}a{sep}b c{sep}x.dll"));
        assert_eq!(text("x.dll"), format!("game{sep}x.dll"));
    }

    #[test]
    fn duplicate_paths() {
        let entry = |path: &str, hash: &str| FileEntry {
            path: path.into(),
            hash: hash.into(),
            size: "2".into(),
        };
        // The same hash and size: kept once.
        let entries = [
            entry("//a/x.dll", "1"),
            entry("/a/x.dll", "1"),
            entry("/A/X.dll", "1"),
            entry("/b", "1"),
        ];
        let files = game_files(&entries).unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a/x.dll", "b"]);
        // A different hash: the list is invalid.
        let err = game_files(&[entry("//a/x.dll", "1"), entry("/A/x.dll", "2")]).unwrap_err();
        assert_eq!(err.path, "/A/x.dll");
        assert!(
            matches!(&err.problem, EntryProblem::Conflict { first } if *first == "a/x.dll"),
            "{err:?}"
        );
    }
}
