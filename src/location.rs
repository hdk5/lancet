//! Finding the install, or choosing where a new one goes.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use crate::error::UsageError;
use crate::lock::LOCK_FILE;
use crate::metadata::{self, State};
use crate::report::Report;
use crate::server::Server;

/// Files that don't count when deciding whether a folder is empty, in
/// lowercase.
const IGNORED_FILES: [&str; 4] = ["desktop.ini", "thumbs.db", ".ds_store", LOCK_FILE];

/// An install found, and its state.
pub struct Install {
    pub dir: PathBuf,
    pub state: State,
}

/// Where an install of `server` may be: only `--path` if given, else the
/// current directory `cwd` and its `Arknights_XX`. Nothing else is searched.
fn candidates(path: Option<&Path>, cwd: &Path, server: Server) -> Vec<PathBuf> {
    match path {
        Some(path) => vec![cwd.join(path)],
        None => vec![cwd.to_path_buf(), cwd.join(server.tag())],
    }
}

/// Every install of `server` among the candidates, in candidate order.
pub fn find_installs(path: Option<&Path>, cwd: &Path, server: Server) -> Vec<Install> {
    candidates(path, cwd, server)
        .into_iter()
        .filter_map(|dir| {
            let state = metadata::state(&dir, server.tag())?;
            Some(Install { dir, state })
        })
        .collect()
}

/// Where the install of `server` is or goes, and its state if there's
/// one. Of the installs found, a complete one is preferred over an incomplete one; then the
/// first in candidate order. A new install goes into `--path`, or
/// else `Arknights_XX` in the current directory. [`check_folder`] says whether it may be used.
pub fn install_dir(
    path: Option<&Path>,
    cwd: &Path,
    server: Server,
    report: &dyn Report,
) -> Result<(PathBuf, Option<State>)> {
    let tag = server.tag();
    let installs = find_installs(path, cwd, server);
    let complete: Vec<String> = installs
        .iter()
        .filter(|i| i.state == State::Complete)
        .map(|i| i.dir.display().to_string())
        .collect();
    if complete.len() > 1 {
        report.warning(&format!(
            "Several complete {tag} installs found: {}; using the first",
            complete.join(", ")
        ));
    }
    if let Some(install) = installs.into_iter().min_by_key(|i| i.state) {
        return Ok((install.dir, Some(install.state)));
    }
    let target = match path {
        Some(path) => cwd.join(path),
        None => cwd.join(tag),
    };
    Ok((target, None))
}

/// Checks that the folder from [`install_dir`] may be used for `server`:
/// none of its metadata may name another server, and a folder without an install
/// (`state` is `None`) must be empty apart from the ignored files and lancet's own executable,
/// so lancet can install next to itself (`--path .`). `why` says where the server
/// came from. With `usage`, when `--server` or `--path` was given, a mismatch is a
/// [`UsageError`].
pub fn check_folder(
    dir: &Path,
    state: Option<State>,
    server: Server,
    why: &str,
    usage: bool,
) -> Result<()> {
    let tag = server.tag();
    if let Some(other) = metadata::tags_named(dir).into_iter().find(|t| t != tag) {
        let other = Server::ALL
            .into_iter()
            .find(|s| s.tag() == other)
            .map_or(other, |s| s.name().to_string());
        let article = match other.starts_with(['A', 'E', 'I', 'O', 'U']) {
            true => "an",
            false => "a",
        };
        let message = format!(
            "{} holds {article} {other} install, but the server is {} ({why})",
            dir.display(),
            server.name()
        );
        return Err(match usage {
            true => UsageError(message).into(),
            false => anyhow!(message),
        });
    }
    let exe = std::env::current_exe().ok();
    if state.is_none() && !is_empty_dir(dir, exe.as_deref())? {
        bail!(
            "{} holds other files and no {tag} install; choose another folder with --path",
            dir.display()
        );
    }
    Ok(())
}

/// Whether `dir` is missing or holds nothing but the ignored files and the executable `exe`.
fn is_empty_dir(dir: &Path, exe: Option<&Path>) -> Result<bool> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e).with_context(|| format!("can't read {}", dir.display())),
    };
    let exe = exe.and_then(|exe| fs::canonicalize(exe).ok());
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let is_exe = || exe.is_some() && fs::canonicalize(entry.path()).ok() == exe;
        if !IGNORED_FILES.contains(&name.as_str()) && !is_exe() {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_util::{Recorder, test_game, test_target};

    #[test]
    fn discovery_and_new_location() {
        let cwd = test_target("location").parent().unwrap().to_path_buf();
        let quiet = Recorder::default();
        let en = Server::EN;
        let dir = |path: Option<&Path>, server| install_dir(path, &cwd, server, &quiet).unwrap();

        // Without --path: the current directory, then Arknights_XX in it.
        assert_eq!(
            candidates(None, &cwd, en),
            [cwd.clone(), cwd.join("Arknights_EN")]
        );
        assert_eq!(candidates(Some(Path::new("x")), &cwd, en), [cwd.join("x")]);

        // Nothing found: a new Arknights_EN, even when the current directory holds other files.
        fs::write(cwd.join("lancet.exe"), "").unwrap();
        assert_eq!(dir(None, en), (cwd.join("Arknights_EN"), None));
        // With --path: that folder, if it's empty apart from the ignored files.
        let target = cwd.join("target");
        fs::create_dir(&target).unwrap();
        for name in ["desktop.ini", "Thumbs.db", ".DS_Store", ".lancet-lock"] {
            fs::write(target.join(name), "").unwrap();
        }
        assert_eq!(dir(Some(&target), en), (target.clone(), None));
        check_folder(&target, None, en, "", true).unwrap();
        // ... and apart from lancet itself, so it can install next to itself.
        let exe = target.join("lancet.exe");
        fs::write(&exe, "").unwrap();
        assert!(is_empty_dir(&target, Some(&exe)).unwrap());
        assert!(is_empty_dir(&target, Some(&target.join(".").join("lancet.exe"))).unwrap());
        assert!(!is_empty_dir(&target, Some(&cwd.join("lancet.exe"))).unwrap());
        assert!(!is_empty_dir(&target, None).unwrap());
        fs::remove_file(&exe).unwrap();
        fs::write(target.join("other.txt"), "").unwrap();
        let err = check_folder(&target, None, en, "", true).unwrap_err();
        assert!(err.to_string().contains("holds other files"), "{err:#}");
        assert!(!err.is::<UsageError>());
        // A relative --path is resolved against the current directory.
        assert_eq!(dir(Some(Path::new("new")), en), (cwd.join("new"), None));

        // An incomplete install in Arknights_EN is found, even with other files in it.
        let game = test_game();
        let sub = cwd.join("Arknights_EN");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("other.txt"), "").unwrap();
        metadata::write_manifest(&sub, "Arknights_EN", &game, &[]).unwrap();
        assert_eq!(dir(None, en), (sub.clone(), Some(State::Incomplete)));
        // ... but not for another server.
        assert_eq!(dir(None, Server::JP), (cwd.join("Arknights_JP"), None));

        // A complete install wins over an incomplete one, wherever it is.
        metadata::write_config(&cwd, "Arknights_EN", &game).unwrap();
        assert_eq!(dir(None, en), (cwd.clone(), Some(State::Complete)));
        // With two complete ones, the first in candidate order, with a warning.
        metadata::write_config(&sub, "Arknights_EN", &game).unwrap();
        assert_eq!(dir(None, en), (cwd.clone(), Some(State::Complete)));
        // --path checks only that folder.
        assert_eq!(dir(Some(&sub), en), (sub.clone(), Some(State::Complete)));
        fs::remove_dir_all(&cwd).unwrap();
    }

    #[test]
    fn server_and_folder_agree() {
        let dir = test_target("agree").parent().unwrap().to_path_buf();
        let game = test_game();
        metadata::write_manifest(&dir, "Arknights_JP", &game, &[]).unwrap();
        let check = |state, usage| check_folder(&dir, state, Server::EN, "from --server", usage);

        let err = check(None, true).unwrap_err();
        let expected = format!(
            "{} holds a JP install, but the server is EN (from --server)",
            dir.display()
        );
        assert_eq!(err.to_string(), expected);
        assert!(err.is::<UsageError>());
        // Without --server or --path, the same error, but not a usage error.
        assert!(!check(None, false).unwrap_err().is::<UsageError>());
        // Metadata of another server counts even next to an install of this one.
        metadata::write_config(&dir, "Arknights_EN", &game).unwrap();
        assert!(check(Some(State::Complete), true).is_err());
        metadata::write_manifest(&dir, "Arknights_EN", &game, &[]).unwrap();
        check(Some(State::Complete), true).unwrap();
        // An unknown tag is named as it is.
        metadata::write_manifest(&dir, "Arknights_CN", &game, &[]).unwrap();
        let err = check(Some(State::Complete), true).unwrap_err();
        assert!(
            err.to_string().contains("holds an Arknights_CN install"),
            "{err:#}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
