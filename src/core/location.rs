//! Finding the install and its server, or choosing where a new one goes.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::core::error::{Error, FileAction, Result, file_error};
use crate::core::lock::LOCK_FILE;
use crate::core::metadata::{self, Installed, State};
use crate::core::report::{Event, Report};
use crate::core::server::Server;

/// Files that don't count when deciding whether a folder is empty, in
/// lowercase.
const IGNORED_FILES: [&str; 4] = ["desktop.ini", "thumbs.db", ".ds_store", LOCK_FILE];

/// Why a server was chosen.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ServerSource {
    /// It was given as an option.
    Given,
    /// Its install was found, and no other server's.
    Install,
    /// Installs of these servers were found, its own among them.
    SeveralInstalls(Vec<&'static Server>),
    /// It's the one for this locale of the user's.
    Locale(String),
    /// Nothing says which one.
    Default,
}

/// Picks the server: the one `given` as an option, else the server of an install found in any
/// state, else the one for the user's `locale`. If several servers have an install,
/// prefer the one for the locale, else EN, then JP. Returns the server and why it was chosen.
pub fn choose_server(
    given: Option<&'static Server>,
    path: Option<&Path>,
    cwd: &Path,
    locale: Option<&str>,
) -> (&'static Server, ServerSource) {
    if let Some(server) = given {
        return (server, ServerSource::Given);
    }
    let found: Vec<&'static Server> = Server::ALL
        .into_iter()
        .filter(|&server| !find_installs(path, cwd, server).is_empty())
        .collect();
    let for_locale = locale.map(Server::for_locale);
    match (&found[..], locale) {
        ([], Some(locale)) => (
            Server::for_locale(locale),
            ServerSource::Locale(locale.into()),
        ),
        ([], None) => (Server::EN, ServerSource::Default),
        ([server], _) => (*server, ServerSource::Install),
        ([first, ..], _) => {
            let server = found
                .iter()
                .copied()
                .find(|s| Some(*s) == for_locale)
                .unwrap_or(*first);
            (server, ServerSource::SeveralInstalls(found))
        }
    }
}

/// The folder a command works on.
pub struct Folder {
    pub dir: PathBuf,
    pub source: FolderSource,
    /// The state of the install in it, if there's one.
    pub state: Option<State>,
}

impl Folder {
    /// What's installed in it, if the install is complete.
    pub fn installed(&self) -> Option<&Installed> {
        match &self.state {
            Some(State::Complete(installed)) => Some(installed),
            Some(State::Incomplete) | None => None,
        }
    }
}

/// Why a folder was chosen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FolderSource {
    /// It was given as an option.
    Given,
    /// An install was found there.
    Found,
    /// It's where a new install goes.
    Default,
}

/// An install found, and its state.
pub struct Install {
    pub dir: PathBuf,
    pub state: State,
}

impl Install {
    fn is_complete(&self) -> bool {
        matches!(self.state, State::Complete(_))
    }
}

/// Where an install of `server` may be: only `path` if given, else the
/// current directory `cwd` and its `Arknights_XX`. Nothing else is searched.
fn candidates(path: Option<&Path>, cwd: &Path, server: &Server) -> Vec<PathBuf> {
    match path {
        Some(path) => vec![cwd.join(path)],
        None => vec![cwd.to_path_buf(), cwd.join(server.tag)],
    }
}

/// Every install of `server` among the candidates, in candidate order.
pub fn find_installs(path: Option<&Path>, cwd: &Path, server: &Server) -> Vec<Install> {
    candidates(path, cwd, server)
        .into_iter()
        .filter_map(|dir| {
            let state = metadata::state(&dir, server)?;
            Some(Install { dir, state })
        })
        .collect()
}

/// The folder where the install of `server` is or goes. Of the installs found, a complete one is
/// preferred over an incomplete one; then the first in candidate order. A new install goes into
/// `path`, the folder given as an option, or else `Arknights_XX` in the current directory.
/// [`check_folder`] says whether it may be used.
pub fn install_folder(
    path: Option<&Path>,
    cwd: &Path,
    server: &Server,
    report: &dyn Report,
) -> Folder {
    let installs = find_installs(path, cwd, server);
    let complete: Vec<&Path> = installs
        .iter()
        .filter(|i| i.is_complete())
        .map(|i| i.dir.as_path())
        .collect();
    if complete.len() > 1 {
        report.event(Event::SeveralInstalls {
            server,
            dirs: &complete,
        });
    }
    let install = installs.into_iter().min_by_key(|i| !i.is_complete());
    let source = match (path, &install) {
        (Some(_), _) => FolderSource::Given,
        (None, Some(_)) => FolderSource::Found,
        (None, None) => FolderSource::Default,
    };
    let (dir, state) = match (install, path) {
        (Some(install), _) => (install.dir, Some(install.state)),
        (None, Some(path)) => (cwd.join(path), None),
        (None, None) => (cwd.join(server.tag), None),
    };
    Folder { dir, source, state }
}

/// Checks that the folder from [`install_folder`] may be used for `server`, chosen for
/// `server_source`: none of its metadata may name another server, and a folder without an
/// install must be empty apart from the ignored files and lancet's own executable, so lancet can
/// install next to itself.
pub fn check_folder(
    folder: &Folder,
    server: &'static Server,
    server_source: &ServerSource,
) -> Result<()> {
    let dir = &folder.dir;
    let tags = metadata::tags_named(dir);
    if let Some(tag) = tags.into_iter().find(|t| t != server.tag) {
        return Err(Error::WrongServer {
            dir: dir.clone(),
            tag,
            server,
            server_source: server_source.clone(),
            folder_source: folder.source,
        });
    }
    let exe = std::env::current_exe().ok();
    if folder.state.is_none() && !is_empty_dir(dir, exe.as_deref())? {
        return Err(Error::FolderInUse {
            server,
            dir: dir.clone(),
        });
    }
    Ok(())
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
    fn server_from_installs() {
        let cwd = test_target("choose").parent().unwrap().to_path_buf();
        let choose = |given| choose_server(given, None, &cwd, None);
        let choose_in = |locale| choose_server(None, None, &cwd, Some(locale));
        assert_eq!(choose(None), (Server::EN, ServerSource::Default));
        assert_eq!(choose(Some(Server::KR)), (Server::KR, ServerSource::Given));
        assert_eq!(
            choose_in("ja-JP"),
            (Server::JP, ServerSource::Locale("ja-JP".into()))
        );
        assert_eq!(choose_in("ko").0, Server::KR);

        // An incomplete KR install in Arknights_KR is found.
        let game = test_game();
        let kr = cwd.join("Arknights_KR");
        fs::create_dir(&kr).unwrap();
        metadata::write_manifest(&kr, Server::KR, &game, &[]).unwrap();
        assert_eq!(choose(None), (Server::KR, ServerSource::Install));
        assert_eq!(choose_in("ja").0, Server::KR, "an install beats the locale");

        // The current directory itself holds a JP install: both found, JP preferred.
        metadata::write_config(&cwd, Server::JP, &game).unwrap();
        let both = ServerSource::SeveralInstalls(vec![Server::JP, Server::KR]);
        assert_eq!(choose(None), (Server::JP, both));
        assert_eq!(choose(Some(Server::KR)).0, Server::KR);
        // ... unless the locale picks the other one.
        assert_eq!(choose_in("ko-KR").0, Server::KR);
        assert_eq!(choose_in("en-US").0, Server::JP);

        // With a path given, only that folder counts: its metadata decides.
        assert_eq!(choose_server(None, Some(&kr), &cwd, None).0, Server::KR);
        let empty = cwd.join("empty");
        assert_eq!(
            choose_server(None, Some(&empty), &cwd, Some("ja")).0,
            Server::JP
        );
        // A damaged install still names its server.
        let damaged = cwd.join("damaged");
        fs::create_dir(&damaged).unwrap();
        metadata::write_manifest(&damaged, Server::KR, &game, &[]).unwrap();
        assert_eq!(
            choose_server(None, Some(&damaged), &cwd, None).0,
            Server::KR
        );
        fs::remove_dir_all(&cwd).unwrap();
    }

    #[test]
    fn discovery_and_new_location() {
        let cwd = test_target("location").parent().unwrap().to_path_buf();
        let quiet = Recorder::default();
        let en = Server::EN;
        let dir = |path: Option<&Path>, server| {
            let folder = install_folder(path, &cwd, server, &quiet);
            (folder.dir, folder.state)
        };
        let source = |path| install_folder(path, &cwd, en, &quiet).source;
        let check = |dir: &Path| {
            let folder = install_folder(Some(dir), &cwd, en, &quiet);
            check_folder(&folder, en, &ServerSource::Default)
        };

        // Without a path: the current directory, then Arknights_XX in it.
        assert_eq!(
            candidates(None, &cwd, en),
            [cwd.clone(), cwd.join("Arknights_EN")]
        );
        assert_eq!(candidates(Some(Path::new("x")), &cwd, en), [cwd.join("x")]);

        // Nothing found: a new Arknights_EN, even when the current directory holds other files.
        fs::write(cwd.join("lancet.exe"), "").unwrap();
        assert_eq!(dir(None, en), (cwd.join("Arknights_EN"), None));
        assert_eq!(source(None), FolderSource::Default);
        // With a path: that folder, if it's empty apart from the ignored files.
        let target = cwd.join("target");
        fs::create_dir(&target).unwrap();
        for name in ["desktop.ini", "Thumbs.db", ".DS_Store", ".lancet-lock"] {
            fs::write(target.join(name), "").unwrap();
        }
        assert_eq!(dir(Some(&target), en), (target.clone(), None));
        assert_eq!(source(Some(&target)), FolderSource::Given);
        check(&target).unwrap();
        // ... and apart from lancet itself, so it can install next to itself.
        let exe = target.join("lancet.exe");
        fs::write(&exe, "").unwrap();
        assert!(is_empty_dir(&target, Some(&exe)).unwrap());
        assert!(is_empty_dir(&target, Some(&target.join(".").join("lancet.exe"))).unwrap());
        assert!(!is_empty_dir(&target, Some(&cwd.join("lancet.exe"))).unwrap());
        assert!(!is_empty_dir(&target, None).unwrap());
        fs::remove_file(&exe).unwrap();
        fs::write(target.join("other.txt"), "").unwrap();
        let err = check(&target).unwrap_err();
        assert!(
            matches!(&err, Error::FolderInUse { dir, .. } if *dir == target),
            "{err:?}"
        );
        // A relative path is resolved against the current directory.
        assert_eq!(dir(Some(Path::new("new")), en), (cwd.join("new"), None));

        // An incomplete install in Arknights_EN is found, even with other files in it.
        let game = test_game();
        let sub = cwd.join("Arknights_EN");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("other.txt"), "").unwrap();
        metadata::write_manifest(&sub, Server::EN, &game, &[]).unwrap();
        assert_eq!(dir(None, en), (sub.clone(), Some(State::Incomplete)));
        assert_eq!(source(None), FolderSource::Found);
        // ... but not for another server.
        assert_eq!(dir(None, Server::JP), (cwd.join("Arknights_JP"), None));

        // A complete install wins over an incomplete one, wherever it is.
        let complete = || Some(State::Complete(Installed::from(test_game())));
        metadata::write_config(&cwd, Server::EN, &game).unwrap();
        assert_eq!(dir(None, en), (cwd.clone(), complete()));
        // With two complete ones, the first in candidate order, with a warning.
        metadata::write_config(&sub, Server::EN, &game).unwrap();
        assert_eq!(dir(None, en), (cwd.clone(), complete()));
        // A path given: only that folder is checked.
        assert_eq!(dir(Some(&sub), en), (sub.clone(), complete()));
        assert_eq!(source(Some(&sub)), FolderSource::Given);
        fs::remove_dir_all(&cwd).unwrap();
    }

    #[test]
    fn server_and_folder_agree() {
        let dir = test_target("agree").parent().unwrap().to_path_buf();
        let game = test_game();
        metadata::write_manifest(&dir, Server::JP, &game, &[]).unwrap();
        let check = |state| {
            let folder = Folder {
                dir: dir.clone(),
                source: FolderSource::Found,
                state,
            };
            check_folder(&folder, Server::EN, &ServerSource::Given)
        };
        // The tag found, if that's the problem.
        let wrong_tag = |state| match check(state) {
            Err(Error::WrongServer {
                tag,
                server: Server::EN,
                server_source: ServerSource::Given,
                folder_source: FolderSource::Found,
                ..
            }) => Some(tag),
            _ => None,
        };

        assert_eq!(wrong_tag(None).as_deref(), Some("Arknights_JP"));
        // Metadata of another server counts even next to an install of this one.
        metadata::write_config(&dir, Server::EN, &game).unwrap();
        let complete = || Some(State::Complete(Installed::from(test_game())));
        assert_eq!(wrong_tag(complete()).as_deref(), Some("Arknights_JP"));
        metadata::write_manifest(&dir, Server::EN, &game, &[]).unwrap();
        check(complete()).unwrap();
        // So does a tag lancet doesn't know.
        fs::write(
            dir.join(metadata::MANIFEST_FILE),
            r#"{"name": "Arknights_CN"}"#,
        )
        .unwrap();
        assert_eq!(wrong_tag(complete()).as_deref(), Some("Arknights_CN"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
