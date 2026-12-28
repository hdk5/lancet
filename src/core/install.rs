//! The install in a folder: opening it, or starting a new one.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::core::error::{Error, FileAction, Result, file_error};
use crate::core::lock::{InstallLock, LOCK_FILE};
use crate::core::metadata::{self, Installed};
use crate::core::report::{Event, Report};
use crate::core::server::Server;
use crate::platform;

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

/// The install in a folder, as its metadata described it when it was opened. What changes it or
/// starts the game takes it by value, since it's out of date after that: open it again, and only
/// right before using it.
#[derive(Debug)]
pub struct Install {
    /// Its folder, as an absolute path.
    pub dir: PathBuf,
    pub server: &'static Server,
    /// What's installed in it. None if the install is incomplete: nothing downloaded yet, not
    /// finished, or damaged.
    pub installed: Option<Installed>,
}

impl Install {
    /// Opens the install in `dir` itself, complete or not. Its metadata must agree on a server
    /// lancet knows. A relative path starts from the current directory.
    pub fn open(dir: &Path) -> Result<Self> {
        // On Windows this also removes `.` and `..`.
        let dir = std::path::absolute(dir).map_err(file_error(FileAction::Resolve, dir))?;
        let tags = metadata::tags_named(&dir);
        let server = match &tags[..] {
            [] => return Err(Error::NotInstalled { dir }),
            [tag] => Server::from_tag(tag),
            _ => None,
        };
        match server {
            Some(server) => Ok(Install {
                installed: metadata::installed(&dir, server),
                dir,
                server,
            }),
            None => Err(Error::UnclearServer { dir, tags }),
        }
    }
}

/// Starts a new install in `dir`, without downloading anything or making any request: writes which
/// server it's for, the one `given` as an option or the one for the user's locale. `dir` must be
/// missing, or empty apart from the ignored files and lancet's own executable, which may sit in the
/// folder it installs into. An install that's already there is left alone, but it must be of the
/// server given.
pub fn init(dir: &Path, given: Option<&'static Server>, report: &dyn Report) -> Result<()> {
    let dir = match Install::open(dir) {
        Ok(install) => {
            if let Some(given) = given
                && given != install.server
            {
                return Err(Error::WrongServer {
                    dir: install.dir,
                    installed: install.server,
                    given,
                });
            }
            report.event(Event::AlreadyInitialized { install: &install });
            return Ok(());
        }
        Err(Error::NotInstalled { dir }) => dir,
        Err(e) => return Err(e),
    };
    let exe = std::env::current_exe().ok();
    if !is_empty_dir(&dir, exe.as_deref())? {
        return Err(Error::FolderInUse { dir });
    }
    let (server, source) = choose_server(given, platform::user_locale());
    let new_folder = !dir.exists();
    fs::create_dir_all(&dir).map_err(file_error(FileAction::Create, &dir))?;
    let _lock = InstallLock::hold(&dir)?;
    metadata::write_new_manifest(&dir, server)?;
    report.event(Event::Initialized {
        server,
        source: &source,
        dir: &dir,
        new_folder,
    });
    Ok(())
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

    use crate::core::test_util::{Recorder, test_game, test_target};

    #[test]
    fn relative_folders() {
        let cwd = std::env::current_dir().unwrap();
        for (given, expected) in [(".", cwd.clone()), ("no-such", cwd.join("no-such"))] {
            let err = Install::open(Path::new(given)).unwrap_err();
            assert!(
                matches!(&err, Error::NotInstalled { dir } if *dir == expected),
                "{err:?}"
            );
        }
    }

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
    fn new_installs() {
        let parent = test_target("init").parent().unwrap().to_path_buf();
        let dir = parent.join("new");
        let err = Install::open(&dir).unwrap_err();
        assert!(
            matches!(&err, Error::NotInstalled { dir: d } if *d == dir),
            "{err:?}"
        );
        assert!(!dir.exists());

        let init = |given| init(&dir, given, &Recorder::default());
        init(Some(Server::KR)).unwrap();
        let install = Install::open(&dir).unwrap();
        assert_eq!(install.dir, dir);
        assert_eq!((install.server, install.installed), (Server::KR, None));
        // Again, it changes nothing, whatever else is in the folder by then.
        let manifest = || fs::read(dir.join(metadata::MANIFEST_FILE)).unwrap();
        let before = manifest();
        fs::write(dir.join("arknights.sh"), "").unwrap();
        init(None).unwrap();
        init(Some(Server::KR)).unwrap();
        let err = init(Some(Server::EN)).unwrap_err();
        assert!(
            matches!(
                err,
                Error::WrongServer {
                    installed: Server::KR,
                    given: Server::EN,
                    ..
                }
            ),
            "{err:?}"
        );
        assert_eq!(manifest(), before);
        fs::remove_dir_all(&parent).unwrap();
    }

    #[test]
    fn folders_for_new_installs() {
        let dir = test_target("new").parent().unwrap().to_path_buf();
        // Only one that's empty apart from the ignored files.
        for name in ["desktop.ini", "Thumbs.db", ".DS_Store", ".lancet-lock"] {
            fs::write(dir.join(name), "").unwrap();
        }
        assert!(is_empty_dir(&dir, None).unwrap());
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
        let err = Install::open(&dir).unwrap_err();
        assert!(matches!(err, Error::NotInstalled { .. }), "{err:?}");
        let err = init(&dir, None, &Recorder::default()).unwrap_err();
        assert!(
            matches!(&err, Error::FolderInUse { dir: used } if *used == dir),
            "{err:?}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unfinished_and_complete_installs() {
        let dir = test_target("found").parent().unwrap().to_path_buf();
        let game = test_game();
        fs::write(dir.join("other.txt"), "").unwrap();
        let open = || {
            let install = Install::open(&dir).unwrap();
            assert_eq!(install.server, Server::KR);
            install.installed
        };
        // An unfinished or damaged install still names its server.
        metadata::write_manifest(&dir, Server::KR, &game, &[]).unwrap();
        assert_eq!(open(), None);
        metadata::write_config(&dir, Server::KR, &game).unwrap();
        assert_eq!(open(), Some(Installed::from(game)));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unclear_servers() {
        let dir = test_target("unclear").parent().unwrap().to_path_buf();
        let check = |expected: &[&str]| {
            let err = Install::open(&dir).unwrap_err();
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
