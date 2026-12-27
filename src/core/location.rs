//! Finding the install in a folder and its server, or choosing the server of a new one.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::core::error::{Error, FileAction, Result, file_error};
use crate::core::lock::LOCK_FILE;
use crate::core::metadata::{self, Installed};
use crate::core::server::Server;

/// Files that don't count when deciding whether a folder is empty, in
/// lowercase.
const IGNORED_FILES: [&str; 4] = ["desktop.ini", "thumbs.db", ".ds_store", LOCK_FILE];

/// Why a server was chosen for a new install.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ServerSource {
    /// It was given as an option.
    Given,
    /// It's the one for this locale of the user's.
    Locale(String),
    /// Nothing says which one.
    Default,
}

/// The install a command works on.
#[derive(Debug)]
pub struct Target {
    /// Its folder.
    pub dir: PathBuf,
    pub server: &'static Server,
    /// What's installed in it. None if the install is incomplete: nothing downloaded yet, not
    /// finished, or damaged.
    pub installed: Option<Installed>,
}

/// The install in `dir` itself, if there's one, complete or not. Its metadata must agree on a server
/// lancet knows.
pub fn find_install(dir: &Path) -> Result<Option<Target>> {
    let tags = metadata::tags_named(dir);
    let server = match &tags[..] {
        [] => return Ok(None),
        [tag] => Server::from_tag(tag),
        _ => None,
    };
    let dir = dir.to_path_buf();
    match server {
        Some(server) => Ok(Some(Target {
            installed: metadata::installed(&dir, server),
            dir,
            server,
        })),
        None => Err(Error::UnclearServer { dir, tags }),
    }
}

/// Checks that a new install can go into `dir`: it must be missing, or empty apart from the ignored
/// files and lancet's own executable, which may sit in the folder it installs into.
pub fn check_new_folder(dir: &Path) -> Result<()> {
    let exe = std::env::current_exe().ok();
    match is_empty_dir(dir, exe.as_deref())? {
        true => Ok(()),
        false => Err(Error::FolderInUse {
            dir: dir.to_path_buf(),
        }),
    }
}

/// The server for a new install, and why: the one `given` as an option, or else the one for the
/// user's `locale`.
pub fn choose_server(
    given: Option<&'static Server>,
    locale: Option<String>,
) -> (&'static Server, ServerSource) {
    match (given, locale) {
        (Some(server), _) => (server, ServerSource::Given),
        (None, Some(locale)) => (Server::for_locale(&locale), ServerSource::Locale(locale)),
        (None, None) => (Server::EN, ServerSource::Default),
    }
}

/// Whether `dir` is missing or holds nothing but the ignored files and the executable `exe`.
fn is_empty_dir(dir: &Path, exe: Option<&Path>) -> Result<bool> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(file_error(FileAction::Read, dir)(e).into()),
    };
    let exe = exe.and_then(|exe| fs::canonicalize(exe).ok());
    for entry in entries {
        let entry = entry.map_err(file_error(FileAction::Read, dir))?;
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

    use crate::core::test_util::{test_game, test_target};

    #[test]
    fn servers_for_new_installs() {
        let choose = |given, locale: Option<&str>| choose_server(given, locale.map(Into::into));
        assert_eq!(choose(None, None), (Server::EN, ServerSource::Default));
        assert_eq!(
            choose(None, Some("ja-JP")),
            (Server::JP, ServerSource::Locale("ja-JP".into()))
        );
        assert_eq!(
            choose(Some(Server::KR), Some("ja-JP")),
            (Server::KR, ServerSource::Given)
        );
    }

    #[test]
    fn folders_for_new_installs() {
        let dir = test_target("new").parent().unwrap().to_path_buf();
        // Only one that's empty apart from the ignored files.
        for name in ["desktop.ini", "Thumbs.db", ".DS_Store", ".lancet-lock"] {
            fs::write(dir.join(name), "").unwrap();
        }
        check_new_folder(&dir).unwrap();
        // ... and apart from lancet itself, so it can install next to itself.
        let exe = dir.join("lancet.exe");
        fs::write(&exe, "").unwrap();
        assert!(is_empty_dir(&dir, Some(&exe)).unwrap());
        assert!(is_empty_dir(&dir, Some(&dir.join(".").join("lancet.exe"))).unwrap());
        assert!(!is_empty_dir(&dir, Some(&dir.join("desktop.ini"))).unwrap());
        assert!(!is_empty_dir(&dir, None).unwrap());
        fs::remove_file(&exe).unwrap();
        // An install in a subfolder isn't looked for: it's just another file.
        let sub = dir.join("Arknights_EN");
        fs::create_dir(&sub).unwrap();
        metadata::write_config(&sub, Server::EN, &test_game()).unwrap();
        assert!(find_install(&dir).unwrap().is_none());
        let err = check_new_folder(&dir).unwrap_err();
        assert!(
            matches!(&err, Error::FolderInUse { dir: used } if *used == dir),
            "{err:?}"
        );
        // A folder that doesn't exist yet.
        check_new_folder(&dir.join("missing")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn installs_found() {
        let dir = test_target("found").parent().unwrap().to_path_buf();
        let game = test_game();
        fs::write(dir.join("other.txt"), "").unwrap();
        assert!(find_install(&dir).unwrap().is_none());

        // An unfinished or damaged install still names its server.
        let found = || {
            let target = find_install(&dir).unwrap().unwrap();
            assert_eq!(target.server, Server::KR);
            target.installed
        };
        metadata::write_new_manifest(&dir, Server::KR).unwrap();
        assert_eq!(found(), None);
        metadata::write_manifest(&dir, Server::KR, &game, &[]).unwrap();
        assert_eq!(found(), None);
        metadata::write_config(&dir, Server::KR, &game).unwrap();
        assert_eq!(found(), Some(Installed::from(game)));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unclear_servers() {
        let dir = test_target("unclear").parent().unwrap().to_path_buf();
        let check = |expected: &[&str]| {
            let err = find_install(&dir).unwrap_err();
            assert!(
                matches!(&err, Error::UnclearServer { tags, .. } if tags == expected),
                "{err:?}"
            );
        };
        metadata::write_config(&dir, Server::EN, &test_game()).unwrap();
        metadata::write_manifest(&dir, Server::JP, &test_game(), &[]).unwrap();
        check(&["Arknights_EN", "Arknights_JP"]);
        // A tag lancet doesn't know.
        fs::remove_file(dir.join(metadata::CONFIG_FILE)).unwrap();
        let manifest = dir.join(metadata::MANIFEST_FILE);
        fs::write(manifest, r#"{"name": "Arknights_CN"}"#).unwrap();
        check(&["Arknights_CN"]);
        fs::remove_dir_all(&dir).unwrap();
    }
}
