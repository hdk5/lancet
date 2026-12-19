//! The game's file list, and what an install or update downloads and deletes.

use std::cmp::Ordering as CmpOrdering;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{MAIN_SEPARATOR_STR, Path};

use anyhow::{Context, Result, bail};

use crate::api::FileEntry;
use crate::download::tmp_path;
use crate::metadata;

/// A file to download: path relative to the install folder, expected CRC-64/XZ and size.
#[derive(Clone, Debug)]
pub struct GameFile {
    pub path: String,
    pub hash: u64,
    pub size: u64,
}

/// Converts manifest entries to files, checking every path. Paths start
/// with `/` or `//`, and the EN manifest lists many files both ways. Paths that are the same
/// once normalized, compared case-insensitively, are one file: kept once if hash and size
/// agree, an error otherwise.
pub fn game_files(entries: &[FileEntry]) -> Result<Vec<GameFile>> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut files: Vec<GameFile> = Vec::new();
    for e in entries {
        let path = normalize_path(&e.path)?;
        let hash = e
            .hash
            .parse()
            .with_context(|| format!("bad hash for {:?}", e.path))?;
        let size = e
            .size
            .parse()
            .with_context(|| format!("bad size for {:?}", e.path))?;
        match seen.get(&path.to_lowercase()) {
            Some(&i) if (files[i].hash, files[i].size) == (hash, size) => {}
            Some(&i) => bail!(
                "{:?} is listed twice with different contents ({:?})",
                e.path,
                files[i].path
            ),
            None => {
                seen.insert(path.to_lowercase(), files.len());
                files.push(GameFile { path, hash, size });
            }
        }
    }
    Ok(files)
}

/// The path relative to the install folder: the non-empty `/`-separated
/// segments, joined with the system's separator. Rejects paths that could point outside the
/// install folder or that Windows would read as something else.
fn normalize_path(raw: &str) -> Result<String> {
    let segments: Vec<&str> = raw.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        bail!("bad path in the file list: {raw:?} is empty");
    }
    if let Some(problem) = segments.iter().find_map(|s| bad_segment(s)) {
        bail!("bad path in the file list: {raw:?} {problem}");
    }
    Ok(segments.join(MAIN_SEPARATOR_STR))
}

/// What's wrong with a path segment, if anything.
fn bad_segment(segment: &str) -> Option<&'static str> {
    const RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];
    // What Windows doesn't allow in a name, besides `/`, which separates segments.
    const FORBIDDEN: [char; 8] = ['\\', ':', '<', '>', '"', '|', '?', '*'];
    if segment == "." || segment == ".." {
        return Some("has a . or .. segment");
    }
    if segment.contains(FORBIDDEN) || segment.chars().any(char::is_control) {
        return Some("has a character Windows doesn't allow in names");
    }
    // NTFS counts a name's length in UTF-16 code units.
    if segment.encode_utf16().count() > 255 {
        return Some("has a segment longer than 255 characters");
    }
    if segment.ends_with(['.', ' ']) {
        return Some("has a segment that ends in a dot or a space");
    }
    // Windows reads `NUL`, `nul.txt` or `COM1 .log` as a device.
    let stem = segment
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    let stem = stem.to_ascii_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix)
            .is_some_and(|n| n.len() == 1 && matches!(n.as_bytes()[0], b'1'..=b'9'))
    };
    if RESERVED.contains(&stem.as_str()) || numbered("COM") || numbered("LPT") {
        return Some("uses a reserved device name");
    }
    None
}

/// Compares versions like the official launcher: dot-separated parts as integers, so
/// `043.0.0` equals `43.0.0`. Like JavaScript's `parseInt`, a part counts up to its first non-digit.
pub fn version_cmp(a: &str, b: &str) -> CmpOrdering {
    fn parts(v: &str) -> Vec<u64> {
        v.split('.')
            .map(|p| {
                let digits: String = p.trim().chars().take_while(char::is_ascii_digit).collect();
                digits.parse().unwrap_or(0)
            })
            .collect()
    }
    let (a, b) = (parts(a), parts(b));
    let part = |v: &[u64], i: usize| v.get(i).copied().unwrap_or(0);
    (0..a.len().max(b.len()))
        .map(|i| part(&a, i).cmp(&part(&b, i)))
        .find(|o| o.is_ne())
        .unwrap_or(CmpOrdering::Equal)
}

/// What makes two paths on disk the same file. Windows ignores case,
/// so there a file whose name only changed case is still the same file. Elsewhere the name is
/// the manifest's spelling: such a file is downloaded under its new name and the old one deleted,
/// so Wine never sees two names that differ only in case.
fn file_key(path: &str) -> String {
    if cfg!(windows) {
        path.to_lowercase()
    } else {
        path.to_owned()
    }
}

/// What an install or update does.
pub struct Plan<'a> {
    pub download: Vec<&'a GameFile>,
    /// Paths relative to the install folder.
    pub delete: Vec<String>,
    /// Every path in the old and new file lists, whose leftover `.tmp` files are deleted.
    pub known: Vec<String>,
}

/// Compares the new file list with the old one: download files that are new,
/// changed, missing or the wrong size; delete files that are gone.
pub fn plan<'a>(files: &'a [GameFile], old: &[GameFile], dir: &Path) -> Plan<'a> {
    let old: HashMap<String, (String, u64)> = old
        .iter()
        .map(|f| (file_key(&f.path), (f.path.clone(), f.hash)))
        .collect();
    let mut download = Vec::new();
    for file in files {
        let unchanged = old
            .get(&file_key(&file.path))
            .is_some_and(|(_, hash)| *hash == file.hash);
        if !(unchanged && size_ok(dir, file)) {
            download.push(file);
        }
    }
    let new: HashSet<String> = files.iter().map(|f| file_key(&f.path)).collect();
    let mut delete: Vec<String> = old
        .iter()
        .filter(|(key, _)| !new.contains(*key))
        .map(|(_, (path, _))| path.clone())
        .collect();
    delete.sort();
    let known = files
        .iter()
        .map(|f| f.path.clone())
        .chain(delete.iter().cloned())
        .collect();
    Plan {
        download,
        delete,
        known,
    }
}

/// Whether `file` exists in `dir` with the right size.
pub fn size_ok(dir: &Path, file: &GameFile) -> bool {
    fs::metadata(dir.join(&file.path)).is_ok_and(|m| m.len() == file.size)
}

/// Bytes left to download: partial `.tmp` files from an earlier run count as downloaded.
pub fn download_size(dir: &Path, files: &[&GameFile]) -> u64 {
    files
        .iter()
        .map(|f| {
            let partial = fs::metadata(tmp_path(&dir.join(&f.path))).map_or(0, |m| m.len());
            f.size - partial.min(f.size)
        })
        .sum()
}

/// The pre-launch check, like the official launcher's start check: whether
/// every file in the local `manifest.json` exists with the right size. No hashing, so it's quick.
/// Returns what's wrong, if anything. Without a usable `manifest.json`, a repair checks every file.
pub fn damaged(dir: &Path) -> Option<String> {
    let files = match game_files(&metadata::old_files(dir)) {
        Ok(files) if !files.is_empty() => files,
        _ => return Some(format!("{} is missing or damaged", metadata::MANIFEST_FILE)),
    };
    let bad = files
        .iter()
        .filter(|f| !fs::metadata(dir.join(&f.path)).is_ok_and(|m| m.len() == f.size))
        .count();
    let files_are = if bad == 1 { "file is" } else { "files are" };
    (bad > 0).then(|| format!("{bad} {files_are} missing or the wrong size"))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_util::{test_game, test_target};

    #[test]
    fn pre_launch_check() {
        let dir = test_target("pre-launch").parent().unwrap().to_path_buf();
        assert_eq!(
            damaged(&dir).unwrap(),
            "manifest.json is missing or damaged"
        );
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
        metadata::write_manifest(&dir, "Arknights_EN", &test_game(), &entries).unwrap();
        assert_eq!(
            damaged(&dir).unwrap(),
            "1 file is missing or the wrong size"
        );
        fs::create_dir(dir.join("a")).unwrap();
        fs::write(dir.join("a/x.dll"), "ab").unwrap();
        assert!(damaged(&dir).is_some(), "wrong size");
        fs::write(dir.join("a/x.dll"), "abc").unwrap();
        assert_eq!(damaged(&dir), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn download_size_counts_partial_files() {
        let dir = test_target("size").parent().unwrap().to_path_buf();
        let file = |path: &str, size| GameFile {
            path: path.into(),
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
    fn versions() {
        use CmpOrdering::*;
        assert_eq!(version_cmp("043.0.0", "43.0.0"), Equal);
        assert_eq!(version_cmp("43.0.0", "43.0.1"), Less);
        assert_eq!(version_cmp("43.10.0", "43.9.0"), Greater);
        assert_eq!(version_cmp("43.0", "43.0.0"), Equal);
        assert_eq!(version_cmp("38.7.62", "38.7.6"), Greater);
        assert_eq!(version_cmp("44.0.0b", "44.0.0"), Equal);
    }

    #[test]
    fn update_plan() {
        let dir = test_target("plan").parent().unwrap().to_path_buf();
        let file = |path: &str, hash: u64, size: u64| GameFile {
            path: path.into(),
            hash,
            size,
        };
        let entry = |path: &str, hash: u64| GameFile {
            path: sep(path),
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
        if cfg!(windows) {
            assert_eq!(download, ["wrong_size", "missing", "changed", "new"]);
            assert_eq!(plan.delete, [sep("gone/a.dll")]);
        } else {
            assert_eq!(
                download,
                ["wrong_size", "missing", "changed", "new", "case"]
            );
            assert_eq!(plan.delete, ["Case".to_owned(), sep("gone/a.dll")]);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `path` with the system's separator.
    fn sep(path: &str) -> String {
        path.replace('/', MAIN_SEPARATOR_STR)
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
        let paths: Vec<String> = game_files(&entries)
            .unwrap()
            .into_iter()
            .map(|f| f.path)
            .collect();
        assert_eq!(paths, [sep("a/x.dll"), sep("b")]);
        // A different hash: the list is invalid.
        let err = game_files(&[entry("//a/x.dll", "1"), entry("/A/x.dll", "2")]).unwrap_err();
        assert!(
            err.to_string().contains("\"/A/x.dll\" is listed twice"),
            "{err:#}"
        );
    }

    #[test]
    fn unsafe_paths_rejected() {
        assert_eq!(normalize_path("//a//b.dll").unwrap(), sep("a/b.dll"));
        for ok in [
            "/console",
            "/a/icon.d",
            "/COM0",
            "/COM10",
            "/.hidden",
            "/a b/c",
            "/[x] #1 (copy).png",
        ] {
            assert!(normalize_path(ok).is_ok(), "{ok:?}");
        }
        // Up to 255 UTF-16 code units per segment, as NTFS counts them.
        let longest = format!("/a/{}", "é".repeat(255));
        assert!(normalize_path(&longest).is_ok());
        let err = normalize_path(&format!("{longest}x")).unwrap_err();
        assert!(err.to_string().contains("longer than 255"), "{err:#}");
        for bad in [
            "",
            "/",
            "//",
            "/a/../b",
            "/./a",
            "C:/x",
            "/a\\..\\b",
            "//server\\share",
            "/a<b",
            "/a>b",
            "/a\"b",
            "/a|b",
            "/a?b",
            "/a*b",
            "/a\tb",
            "/a/b.",
            "/a/b ",
            "/a./b",
            "/CON",
            "/a/nul.txt",
            "/Com1",
            "/lpt9.log",
            "/aux .txt",
        ] {
            let err = normalize_path(bad).unwrap_err();
            assert!(err.to_string().contains(&format!("{bad:?}")), "{err:#}");
        }
    }
}
