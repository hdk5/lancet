//! What lancet does: starting a new install, updating, verifying and starting the game, and its
//! status.

use std::fs;
use std::path::{Path, PathBuf};

use crate::core::api::{Api, GameConfig, Release};
use crate::core::commit::{delete_files, replace_files};
use crate::core::download::download_all;
use crate::core::error::{Error, FileAction, FileList, Result, file_error};
use crate::core::launch::{Launch, check_commandline, game_running, launch};
use crate::core::location::{Target, check_new_folder, choose_server, find_install};
use crate::core::lock::InstallLock;
use crate::core::metadata::{self, Installed, ManifestHeader};
use crate::core::plan::{
    Damage, GameFile, Plan, damaged, download_size, game_files, plan, size_ok,
};
use crate::core::report::{DownloadSize, Event, Report};
use crate::core::server::Server;
use crate::platform;

/// What to do with an install.
pub enum Command<'a> {
    /// Download the game if it's not there yet, update it, or finish or repair an incomplete
    /// install, as needed; don't start the game.
    Update,
    /// Do what `Update` does, then start the game.
    Launch {
        /// Never contact the API: only run the pre-launch check, then start the game.
        offline: bool,
        how: Launch<'a>,
    },
    /// Check every file's checksum and download damaged ones again.
    Verify,
}

/// The install folder: `path`, resolved against the current directory, or else the current
/// directory itself.
fn install_dir(path: Option<&Path>) -> Result<PathBuf> {
    match path {
        // On Windows this also removes `.` and `..`.
        Some(path) => Ok(std::path::absolute(path).map_err(file_error(FileAction::Resolve, path))?),
        None => std::env::current_dir().map_err(Error::CurrentDir),
    }
}

/// The install in the folder `path`, or in the current directory. Makes no request.
pub fn find_target(path: Option<&Path>) -> Result<Target> {
    let dir = install_dir(path)?;
    find_install(&dir)?.ok_or(Error::NotInstalled { dir })
}

/// Starts a new install in the folder `path`, or in the current directory, without downloading
/// anything or making any request: writes which server it's for, the one `given` as an option or
/// the one for the user's locale. An install that's already there is left alone, but it must be
/// of the server given.
pub fn init(
    path: Option<&Path>,
    given: Option<&'static Server>,
    report: &dyn Report,
) -> Result<()> {
    let dir = install_dir(path)?;
    if let Some(target) = find_install(&dir)? {
        if let Some(given) = given
            && given != target.server
        {
            return Err(Error::WrongServer {
                dir,
                installed: target.server,
                given,
            });
        }
        report.event(Event::AlreadyInitialized { target: &target });
        return Ok(());
    }
    check_new_folder(&dir)?;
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

/// Runs a command on the install in the folder `path`, or in the current directory.
pub fn run(command: Command, path: Option<&Path>, report: &dyn Report) -> Result<()> {
    let target = find_target(path)?;
    let (server, dir) = (target.server, &target.dir);
    if let Command::Launch { how, .. } = &command {
        check_commandline(dir, how.commandline.unwrap_or_default())?;
    }

    report.event(Event::Found { target: &target });
    let running = target
        .installed
        .as_ref()
        .is_some_and(|installed| game_running(dir, &installed.exe));
    if running {
        return Err(match command {
            Command::Launch { .. } => Error::AlreadyRunning,
            // They may replace the game's files.
            Command::Update | Command::Verify => Error::GameRunning,
        });
    }
    // Commands that may write lock the install first. The lock is held until this returns, so also
    // while a game in the foreground runs.
    let writes = !matches!(command, Command::Launch { offline: true, .. });
    let _lock = match writes {
        true => Some(InstallLock::hold(dir)?),
        false => None,
    };
    // Makes the first request, so only after the event above: a slow one doesn't leave the window
    // empty. An offline launch never gets here.
    let connect = || Api::connect(server, report);
    let update = |launching| update_if_needed(&connect(), &target, launching, report);
    match command {
        Command::Update => update(false).map(drop),
        Command::Launch { offline, how } => {
            let game = match offline {
                true => installed_offline(&target)?,
                false => update(true)?,
            };
            launch(dir, &game.exe, &game.params, how, report)
        }
        Command::Verify => verify(&connect(), &target, report),
    }
}

/// What's installed, if it passes the pre-launch check: without the server, nothing can be
/// repaired.
fn installed_offline(target: &Target) -> Result<Installed> {
    let damage = match &target.installed {
        Some(installed) => match damaged(&target.dir) {
            None => return Ok(installed.clone()),
            Some(damage) => damage,
        },
        None => Damage::Incomplete,
    };
    Err(Error::DamagedOffline(damage))
}

/// Updates the install, or finishes or repairs an incomplete one, as needed,
/// without asking, and returns what's installed then. With `launching`, the game is
/// started next: an install that's up to date gets the pre-launch check, and if the server
/// can't be reached, the install is started as it is.
fn update_if_needed(
    api: &Api,
    target: &Target,
    launching: bool,
    report: &dyn Report,
) -> Result<Installed> {
    let (server, dir) = (api.server, &target.dir);
    let game = match (api.game_config(), &target.installed) {
        (Ok(game), _) => game,
        (Err(e), Some(installed)) if launching => {
            report.event(Event::NoUpdateCheck(&e));
            return match damaged(dir) {
                Some(damage) => Err(Error::DamagedNoServer(damage)),
                None => Ok(installed.clone()),
            };
        }
        (Err(e), _) => return Err(e),
    };
    let latest = &game.game_latest_version;
    match &target.installed {
        Some(installed) if installed.is_at_least(latest) => {
            report.event(Event::UpToDate {
                server,
                version: &installed.version,
            });
            if !launching {
                return Ok(installed.clone());
            }
            match damaged(dir) {
                None => return Ok(installed.clone()),
                Some(damage) => report.event(Event::Repairing(damage)),
            }
        }
        // An interrupted update resumes here too: its config still has the old version.
        Some(installed) => report.event(Event::Updating {
            server,
            from: &installed.version,
            to: latest,
        }),
        // Nothing downloaded yet, not finished, or damaged.
        None => report.event(Event::Installing {
            server,
            version: latest,
        }),
    }
    update(api, &game, target, report)?;
    Ok(Installed::from(game))
}

/// Updates the install to the latest version. For an incomplete one, every file is planned for
/// download as `verify` does; the skip rule keeps the ones already correct.
fn update(api: &Api, game: &GameConfig, target: &Target, report: &dyn Report) -> Result<()> {
    let dir = &target.dir;
    let release = api.release(game)?;
    let files = latest_files(&release)?;
    let old = old_list(api, game, &files, dir, report)?;
    let mut plan = plan(&files, &old, dir);
    let likely = likely_downloads(&plan, &old, dir);
    if target.installed.is_none() {
        plan.download = files.iter().collect();
    }
    check_download(&likely, files.len(), plan.delete.len(), dir, report)?;
    apply(api, game, &release, &plan, dir, report)?;
    report.event(Event::Done);
    Ok(())
}

/// The files of the latest version.
fn latest_files(release: &Release) -> Result<Vec<GameFile>> {
    game_files(&release.manifest.file).map_err(|error| Error::FileList {
        list: FileList::Latest,
        error,
    })
}

/// The files of an update `plan` that will likely be downloaded, for the download size status
/// and update show and the disk-space check; the plan's download list may be widened to every file afterwards, for the
/// skip rule to hash. Without an old file list, every file is planned, but those already the
/// right size are likely kept by the skip rule, so they don't count. With one, every planned
/// file counts: a changed file can keep its size.
fn likely_downloads<'a>(plan: &Plan<'a>, old: &[GameFile], dir: &Path) -> Vec<&'a GameFile> {
    match old.is_empty() {
        true => plan
            .download
            .iter()
            .copied()
            .filter(|f| !size_ok(dir, f))
            .collect(),
        false => plan.download.clone(),
    }
}

/// Reports what will likely be downloaded, of `total` files, and how many files will be deleted,
/// and stops if the download doesn't fit on the drive.
fn check_download(
    likely: &[&GameFile],
    total: usize,
    delete: usize,
    dir: &Path,
    report: &dyn Report,
) -> Result<()> {
    let download = size_of(likely, total, dir);
    let free = free_space(dir);
    report.event(Event::Planned {
        download,
        free,
        delete,
    });
    check_space(download.bytes, free)
}

/// How much there is to download for `files`, of the game's `total` files.
fn size_of(files: &[&GameFile], total: usize, dir: &Path) -> DownloadSize {
    DownloadSize {
        files: files.len(),
        total,
        bytes: download_size(dir, files),
    }
}

/// The old file list: if the local `manifest.json` header is valid, that version's file list from
/// the server, as the official launcher does. Without a valid header, or if the server doesn't
/// give the list, the local entries with a valid `vc`: the update overwrites them, so files not
/// deleted now would stay for good. Empty if there are none: then nothing is deleted.
/// `latest` is the file list of the version in `game`. A list with a bad path is an error.
fn old_list(
    api: &Api,
    game: &GameConfig,
    latest: &[GameFile],
    dir: &Path,
    report: &dyn Report,
) -> Result<Vec<GameFile>> {
    if let Some(ManifestHeader { version, basis }) = metadata::manifest_header(dir) {
        if version == game.game_latest_version && basis == game.game_latest_file_path {
            return Ok(latest.to_vec());
        }
        report.event(Event::GettingFileList { version: &version });
        match api.file_list(&version, &basis) {
            Ok(manifest) => {
                return game_files(&manifest.file).map_err(|error| Error::FileList {
                    list: FileList::Version(version),
                    error,
                });
            }
            Err(e) => report.event(Event::NoOldFileList {
                version: &version,
                error: &e,
            }),
        }
    }
    game_files(&metadata::old_files(dir)).map_err(|error| Error::FileList {
        list: FileList::Local(dir.to_path_buf()),
        error,
    })
}

/// Free space on the drive `dir` is or will be on, from its closest existing folder.
fn free_space(dir: &Path) -> Option<u64> {
    let dir = std::path::absolute(dir).ok()?;
    platform::free_space(dir.ancestors().find(|d| d.is_dir())?)
}

/// Stops if the download doesn't fit with room to spare: 5% of its size or 256 MiB, whichever
/// is bigger. When free space is unknown, or there's nothing to download,
/// goes ahead.
fn check_space(size: u64, free: Option<u64>) -> Result<()> {
    let margin = (size / 20).max(256 << 20);
    match free {
        Some(free) if size > 0 && free < size.saturating_add(margin) => Err(Error::DiskSpace {
            download: size,
            margin,
            free,
        }),
        _ => Ok(()),
    }
}

/// `lancet verify`: plans every file of the latest version for download. The skip
/// rule hashes each one and only downloads those that are missing or damaged. An outdated
/// install is updated on the way, as `update` would, and says so.
fn verify(api: &Api, target: &Target, report: &dyn Report) -> Result<()> {
    let (server, dir) = (api.server, &target.dir);
    let game = api.game_config()?;
    let latest = &game.game_latest_version;
    let outdated = target
        .installed
        .as_ref()
        .filter(|installed| !installed.is_at_least(latest));
    let release = api.release(&game)?;
    let files = latest_files(&release)?;
    report.event(Event::Verifying {
        server,
        from: outdated.map(|installed| installed.version.as_str()),
        to: latest,
        files: files.len(),
    });
    let old = old_list(api, &game, &files, dir, report)?;
    let mut plan = plan(&files, &old, dir);
    let likely = likely_downloads(&plan, &old, dir);
    plan.download = files.iter().collect();
    check_download(&likely, files.len(), plan.delete.len(), dir, report)?;
    let downloaded = apply(api, &game, &release, &plan, dir, report)?;
    report.event(Event::Verified {
        files: files.len(),
        downloaded,
        updated: outdated.is_some(),
    });
    Ok(())
}

impl Target {
    /// Asks the server for the latest version.
    pub fn latest<'a>(&'a self, report: &'a dyn Report) -> Result<Latest<'a>> {
        let api = Api::connect(self.server, report);
        let game = api.game_config()?;
        let installed = self.installed.as_ref();
        Ok(Latest {
            up_to_date: installed.is_some_and(|i| i.is_at_least(&game.game_latest_version)),
            api,
            game,
            dir: &self.dir,
            report,
        })
    }
}

/// The latest version, compared with an install.
pub struct Latest<'a> {
    /// Whether the install is complete and has this version.
    pub up_to_date: bool,
    api: Api<'a>,
    game: GameConfig,
    dir: &'a Path,
    report: &'a dyn Report,
}

impl Latest<'_> {
    pub fn version(&self) -> &str {
        &self.game.game_latest_version
    }

    /// Asks the server what an install or update would download.
    pub fn download_size(&self) -> Result<DownloadSize> {
        let release = self.api.release(&self.game)?;
        let files = latest_files(&release)?;
        let old = old_list(&self.api, &self.game, &files, self.dir, self.report)?;
        let plan = plan(&files, &old, self.dir);
        let likely = likely_downloads(&plan, &old, self.dir);
        Ok(size_of(&likely, files.len(), self.dir))
    }
}

/// Carries out a plan in the install folder `dir`, whose lock must be held: downloads, then
/// replaces and deletes files and writes the metadata files. Returns how many files were downloaded
/// rather than found in place.
fn apply(
    api: &Api,
    game: &GameConfig,
    release: &Release,
    plan: &Plan,
    dir: &Path,
    report: &dyn Report,
) -> Result<usize> {
    let server = api.server;
    // Checked again: an incomplete install doesn't say what its executable is, the server does.
    if game_running(dir, &game.game_start_exe_name) {
        return Err(Error::GameRunning);
    }
    // The manifest.json of an install with nothing downloaded yet has no files. It gets them first:
    // if this is interrupted and a newer version comes out, the next run knows what to delete. Any
    // other install keeps its old metadata until the end, where it makes the next run resume.
    let no_files = metadata::manifest_header(dir).is_none() && metadata::old_files(dir).is_empty();
    if no_files && metadata::installed(dir, server).is_none() {
        metadata::write_manifest(dir, server, game, &release.manifest.file)?;
    }
    let downloaded = download_all(&api.client, release, &plan.download, dir, report)?;
    replace_files(dir, &plan.download)?;
    delete_files(dir, &plan.delete, &plan.known, report)?;
    metadata::write_manifest(dir, server, game, &release.manifest.file)?;
    metadata::write_config(dir, server, game)?;
    Ok(downloaded)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::core::api::{Cdn, FileEntry, Manifest};
    use crate::core::launch::CommandlineError;
    use crate::core::test_util::{
        Recorder, crc, serve, serve_game, serve_names, serve_refusals, start_stand_in, test_game,
        test_server, test_target,
    };

    fn launch_with(offline: bool, commandline: Option<&str>) -> Command<'_> {
        let how = Launch {
            commandline,
            foreground: false,
        };
        Command::Launch { offline, how }
    }

    /// Starts the game by itself, and is accepted everywhere: without `%command%`, it's refused
    /// where the game needs Wine.
    const ALONE: Option<&str> = Some("%command%");

    #[test]
    fn only_init_makes_a_new_install() {
        let parent = test_target("init").parent().unwrap().to_path_buf();
        let dir = parent.join("new");
        let init = |given| init(Some(&dir), given, &Recorder::default());
        for command in [
            Command::Update,
            launch_with(false, ALONE),
            launch_with(true, ALONE),
            Command::Verify,
        ] {
            let err = run(command, Some(&dir), &Recorder::default()).unwrap_err();
            assert!(
                matches!(&err, Error::NotInstalled { dir: d } if *d == dir),
                "{err:?}"
            );
        }
        let err = find_target(Some(&dir)).unwrap_err();
        assert!(matches!(err, Error::NotInstalled { .. }), "{err:?}");
        assert!(!dir.exists());

        init(Some(Server::KR)).unwrap();
        let target = find_target(Some(&dir)).unwrap();
        assert_eq!((target.server, target.installed), (Server::KR, None));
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
    fn a_locked_install_is_left_alone() {
        let dir = test_target("locked").parent().unwrap().to_path_buf();
        metadata::write_new_manifest(&dir, Server::EN).unwrap();
        let lock = InstallLock::hold(&dir).unwrap();
        let error = |command| run(command, Some(&dir), &Recorder::default()).unwrap_err();
        for command in [Command::Update, launch_with(false, ALONE), Command::Verify] {
            let err = error(command);
            assert!(matches!(err, Error::Locked { .. }), "{err:?}");
        }
        // It only reads, so it gets further.
        let err = error(launch_with(true, ALONE));
        assert!(
            matches!(err, Error::DamagedOffline(Damage::Incomplete)),
            "{err:?}"
        );
        drop(lock);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_bad_commandline_stops_before_any_request() {
        let dir = test_target("bad-commandline")
            .parent()
            .unwrap()
            .to_path_buf();
        metadata::write_config(&dir, Server::EN, &test_game()).unwrap();
        let command = launch_with(false, Some("\"umu-run %command%"));
        let err = run(command, Some(&dir), &Recorder::default()).unwrap_err();
        assert!(
            matches!(err, Error::Commandline(CommandlineError::UnclosedQuote)),
            "{err:?}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn install_folders() {
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(install_dir(None).unwrap(), cwd);
        assert_eq!(
            install_dir(Some(Path::new("games"))).unwrap(),
            cwd.join("games")
        );
    }

    #[test]
    fn commands_while_the_game_runs() {
        let dir = test_target("game-running").parent().unwrap().to_path_buf();
        metadata::write_config(&dir, Server::EN, &test_game()).unwrap();
        let error = |command| run(command, Some(&dir), &Recorder::default()).unwrap_err();

        let mut game = start_stand_in(&dir.join("Arknights.exe"));
        let starting = [launch_with(false, ALONE), launch_with(true, ALONE)].map(error);
        let writing = [Command::Update, Command::Verify].map(error);
        let status = find_target(Some(&dir));
        game.kill().unwrap();
        game.wait().unwrap();
        for err in starting {
            assert!(matches!(err, Error::AlreadyRunning), "{err:?}");
        }
        for err in writing {
            assert!(matches!(err, Error::GameRunning), "{err:?}");
        }
        assert!(status.is_ok(), "the status only reads");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn install_and_update_commit() {
        let dir = test_target("commit").parent().unwrap().to_path_buf();
        let host = serve_names();
        let cdn = Cdn {
            primary_cdn: host.clone(),
            back_up_cdn: host,
        };
        // Each file's content is its name, as the test server sends it.
        let entry = |path: &str| {
            let name = path.rsplit('/').next().unwrap();
            FileEntry {
                path: path.into(),
                hash: crc(name.as_bytes()).to_string(),
                size: name.len().to_string(),
            }
        };
        let game = test_game();
        let release = Release {
            cdn,
            manifest: Manifest {
                source: "/src".into(),
                file: vec![entry("//sub/a.bin"), entry("/sub/a.bin"), entry("/b.bin")],
            },
        };
        let files = game_files(&release.manifest.file).unwrap();
        // The old version had gone/old.bin, and left a .tmp of it behind.
        fs::create_dir_all(dir.join("gone")).unwrap();
        fs::write(dir.join("gone/old.bin"), "old").unwrap();
        fs::write(dir.join("gone/old.bin.tmp"), "o").unwrap();
        let old = game_files(&[entry("/gone/old.bin"), entry("/b.bin")]).unwrap();
        let plan = plan(&files, &old, &dir);
        assert_eq!(plan.download.len(), 2);

        let report = Recorder::default();
        let api = Api::connect(test_server(""), &report);
        let downloaded = apply(&api, &game, &release, &plan, &dir, &report).unwrap();
        assert_eq!(downloaded, 2);
        assert_eq!(fs::read(dir.join("sub/a.bin")).unwrap(), b"a.bin");
        assert_eq!(fs::read(dir.join("b.bin")).unwrap(), b"b.bin");
        assert!(
            !dir.join("gone").exists(),
            "old file, its .tmp and its folder deleted"
        );
        // The metadata is the official launcher's.
        let complete = || Some(Installed::from(test_game()));
        assert_eq!(metadata::installed(&dir, Server::EN), complete());
        assert_eq!(
            metadata::manifest_header(&dir),
            Some(ManifestHeader {
                version: game.game_latest_version.clone(),
                basis: game.game_latest_file_path.clone(),
            })
        );
        assert_eq!(
            metadata::old_files(&dir).len(),
            3,
            "the server's list, duplicates included"
        );

        // A commit interrupted between manifest.json and the config: the config still has the
        // old version, so the next run updates again, and an empty plan finishes it.
        let old_game = GameConfig {
            game_latest_version: "042.0.0".into(),
            ..test_game()
        };
        metadata::write_config(&dir, Server::EN, &old_game).unwrap();
        let old = game_files(&metadata::old_files(&dir)).unwrap();
        let plan = super::plan(&files, &old, &dir);
        assert!(plan.download.is_empty() && plan.delete.is_empty());
        apply(&api, &game, &release, &plan, &dir, &report).unwrap();
        assert_eq!(metadata::installed(&dir, Server::EN), complete());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn old_files_are_known_without_the_server() {
        let dir = test_target("old-list").parent().unwrap().to_path_buf();
        let entry = |path: &str| FileEntry {
            path: path.into(),
            hash: "1".into(),
            size: "1".into(),
        };
        let old_game = GameConfig {
            game_latest_version: "042.0.0".into(),
            ..test_game()
        };
        let entries = [entry("/kept"), entry("/gone")];
        metadata::write_manifest(&dir, Server::EN, &old_game, &entries).unwrap();
        let (url, requests) = serve(vec![("200 OK", "", br#"{"code":100400,"msg":"no"}"#)]);
        let report = Recorder::default();
        let api = Api::connect(test_server(&url), &report);

        let latest = game_files(&[entry("/kept")]).unwrap();
        let old = old_list(&api, &test_game(), &latest, &dir, &report).unwrap();
        assert_eq!(plan(&latest, &old, &dir).delete, ["gone"]);
        assert_eq!(requests.join().unwrap().len(), 1, "the server comes first");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Records what was decided.
    #[derive(Default)]
    struct Decisions(std::sync::Mutex<Vec<&'static str>>);

    impl Report for Decisions {
        fn event(&self, event: Event<'_>) {
            let decision = match event {
                Event::NoUpdateCheck(_) => "no update check",
                Event::UpToDate { .. } => "up to date",
                Event::Repairing(_) => "repair",
                Event::Updating { .. } => "update",
                Event::Installing { .. } => "install",
                Event::Done => "done",
                _ => return,
            };
            self.0.lock().unwrap().push(decision);
        }

        fn progress(&self, _: crate::core::report::Progress) {}
    }

    /// Runs `update_if_needed` for the folder `dir` with the server at `url`. Returns the version
    /// installed then, and what was decided.
    fn decide(url: &str, dir: &Path, launching: bool) -> (Result<String>, Vec<&'static str>) {
        let report = Decisions::default();
        let target = Target {
            dir: dir.to_path_buf(),
            server: Server::EN,
            installed: metadata::installed(dir, Server::EN),
        };
        let api = Api::connect(test_server(url), &report);
        let result = update_if_needed(&api, &target, launching, &report);
        let decisions = report.0.into_inner().unwrap();
        (result.map(|installed| installed.version), decisions)
    }

    #[test]
    fn installs_updates_and_repairs() {
        const OLD: (&str, &[&str]) = ("042.0.0", &["/kept", "/gone"]);
        const NEW: (&str, &[&str]) = ("043.0.0", &["/kept", "/new"]);
        let old = serve_game(&[OLD]);
        let new = serve_game(&[OLD, NEW]);
        let dir = test_target("decisions").parent().unwrap().to_path_buf();
        let read = |name: &str| fs::read_to_string(dir.join(name)).ok();
        let check = |url: &str, launching, version: &str, decisions: &[&str]| {
            let (result, decided) = decide(url, &dir, launching);
            assert_eq!((result.unwrap().as_str(), &*decided), (version, decisions));
        };

        check(&old, false, "042.0.0", &["install", "done"]);
        assert!(read("kept").is_some() && read("gone").is_some());
        check(&old, false, "042.0.0", &["up to date"]);
        check(&old, true, "042.0.0", &["up to date"]);

        check(&new, true, "043.0.0", &["update", "done"]);
        assert!(read("new").is_some() && read("gone").is_none());
        // Never back to an older version.
        check(&old, true, "043.0.0", &["up to date"]);

        // Only before a launch are the files checked, and damage repaired.
        fs::remove_file(dir.join("new")).unwrap();
        check(&new, false, "043.0.0", &["up to date"]);
        assert_eq!(read("new"), None);
        check(&new, true, "043.0.0", &["up to date", "repair", "done"]);
        assert_eq!(read("new").as_deref(), Some("new"));

        // An incomplete install: every file's checksum is checked, not only its size.
        fs::remove_file(dir.join(metadata::CONFIG_FILE)).unwrap();
        fs::write(dir.join("kept"), "tpek").unwrap();
        check(&new, false, "043.0.0", &["install", "done"]);
        assert_eq!(read("kept").as_deref(), Some("kept"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn without_the_server_only_a_good_install_starts() {
        let url = serve_refusals();
        let dir = test_target("no-server").parent().unwrap().to_path_buf();
        // Nothing installed.
        for launching in [false, true] {
            let (result, decisions) = decide(&url, &dir, launching);
            assert!(matches!(result, Err(Error::Request(_))), "{result:?}");
            assert!(decisions.is_empty());
        }
        let (result, _) = decide(&serve_game(&[("043.0.0", &["/file"])]), &dir, false);
        result.unwrap();

        let (result, decisions) = decide(&url, &dir, true);
        assert_eq!(result.unwrap(), "043.0.0");
        assert_eq!(decisions, ["no update check"]);
        // An update was asked for, so it's an error that there's none.
        let (result, _) = decide(&url, &dir, false);
        assert!(matches!(result, Err(Error::Request(_))), "{result:?}");

        fs::remove_file(dir.join("file")).unwrap();
        let (result, decisions) = decide(&url, &dir, true);
        assert!(
            matches!(result, Err(Error::DamagedNoServer(Damage::Files(1)))),
            "{result:?}"
        );
        assert_eq!(decisions, ["no update check"]);
        // An incomplete install.
        fs::remove_file(dir.join(metadata::CONFIG_FILE)).unwrap();
        let (result, _) = decide(&url, &dir, true);
        assert!(matches!(result, Err(Error::Request(_))), "{result:?}");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Every file and folder in `dir`, as paths relative to it, in lowercase and sorted.
    fn tree(dir: &Path) -> Vec<String> {
        let mut paths = Vec::new();
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_str().unwrap().to_lowercase();
            if entry.path().is_dir() {
                paths.extend(tree(&entry.path()).iter().map(|p| format!("{name}/{p}")));
            }
            paths.push(name);
        }
        paths.sort();
        paths
    }

    #[test]
    fn names_never_differ_only_in_case() {
        let dir = test_target("case").parent().unwrap().to_path_buf();
        let host = serve_names();
        let entry = |path: &str, content: &str| FileEntry {
            path: path.into(),
            hash: crc(content.as_bytes()).to_string(),
            size: content.len().to_string(),
        };
        let release = Release {
            cdn: Cdn {
                primary_cdn: host.clone(),
                back_up_cdn: host,
            },
            manifest: Manifest {
                source: "/src".into(),
                // The test server sends each file's name as its content.
                file: ["/data/same", "/data/changed", "/New/a", "/new/b"]
                    .map(|path| entry(path, path.rsplit('/').next().unwrap()))
                    .into(),
            },
        };
        // The old version wrote some names in another case, and the game added a file of its own.
        fs::create_dir(dir.join("Data")).unwrap();
        fs::write(dir.join("Data/Same"), "same").unwrap();
        fs::write(dir.join("Data/Changed"), "old").unwrap();
        fs::write(dir.join("Data/Gone"), "gone").unwrap();
        fs::write(dir.join("Data/own"), "").unwrap();
        let old = [
            entry("/Data/Same", "same"),
            entry("/Data/Changed", "old"),
            entry("/DATA/GONE", "gone"),
        ];
        let old = game_files(&old).unwrap();
        let files = game_files(&release.manifest.file).unwrap();
        let plan = plan(&files, &old, &dir);

        let report = Recorder::default();
        let api = Api::connect(test_server(""), &report);
        apply(&api, &test_game(), &release, &plan, &dir, &report).unwrap();
        let names = tree(&dir);
        assert_eq!(
            names
                .iter()
                .filter(|p| !p.contains('.'))
                .collect::<Vec<_>>(),
            [
                "data",
                "data/changed",
                "data/own",
                "data/same",
                "new",
                "new/a",
                "new/b"
            ]
        );
        let changed = fs::read(crate::core::plan::disk_path(&dir, "data/changed")).unwrap();
        assert_eq!(changed, b"changed");
        assert_eq!(crate::core::plan::damaged(&dir), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_interrupted_first_download_knows_its_files() {
        let dir = test_target("manifest-first")
            .parent()
            .unwrap()
            .to_path_buf();
        metadata::write_new_manifest(&dir, Server::EN).unwrap();
        // A file where a folder should be: the download fails at once with a disk error, as
        // if the install was interrupted.
        fs::write(dir.join("blocker"), "").unwrap();
        let nowhere = Cdn {
            primary_cdn: "http://127.0.0.1:1".into(),
            back_up_cdn: "http://127.0.0.1:1".into(),
        };
        let entry = FileEntry {
            path: "/blocker/x".into(),
            hash: "0".into(),
            size: "1".into(),
        };
        let release = Release {
            cdn: nowhere,
            manifest: Manifest {
                source: "/src".into(),
                file: vec![entry],
            },
        };
        let files = game_files(&release.manifest.file).unwrap();
        let plan = plan(&files, &[], &dir);
        let report = Recorder::default();
        let api = Api::connect(test_server(""), &report);
        let game = test_game();
        apply(&api, &game, &release, &plan, &dir, &report).unwrap_err();
        assert_eq!(metadata::installed(&dir, Server::EN), None);
        assert_eq!(metadata::old_files(&dir).len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn download_estimate() {
        let dir = test_target("likely").parent().unwrap().to_path_buf();
        let entry = |path: &str, hash: u64| FileEntry {
            path: path.into(),
            hash: hash.to_string(),
            size: "5".into(),
        };
        let files = game_files(&[entry("/a.bin", 1), entry("/b.bin", 2)]).unwrap();
        // a.bin is there with the right size, b.bin is missing.
        fs::write(dir.join("a.bin"), "12345").unwrap();
        let likely = |old: &[GameFile]| {
            let plan = plan(&files, old, &dir);
            let likely = likely_downloads(&plan, old, &dir);
            likely.iter().map(|f| f.path.clone()).collect::<Vec<_>>()
        };

        // No old list: every file is planned, but a.bin likely stays.
        assert_eq!(likely(&[]), ["b.bin"]);
        // An old list without changes: only the missing file.
        let unchanged = game_files(&[entry("/a.bin", 1), entry("/b.bin", 2)]).unwrap();
        assert_eq!(likely(&unchanged), ["b.bin"]);
        // With an old list, a changed file counts even with the same size.
        let changed = game_files(&[entry("/a.bin", 9), entry("/b.bin", 2)]).unwrap();
        assert_eq!(likely(&changed), ["a.bin", "b.bin"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn disk_space() {
        const MIB: u64 = 1 << 20;
        // At least 256 MiB to spare.
        assert!(check_space(MIB, Some(257 * MIB)).is_ok());
        let err = check_space(MIB, Some(256 * MIB)).unwrap_err();
        assert!(
            matches!(err, Error::DiskSpace { download, margin, free }
                if (download, margin, free) == (MIB, 256 * MIB, 256 * MIB)),
            "{err:?}"
        );
        // 5% when that's bigger: 400 MiB of 8000 MiB.
        assert!(check_space(8000 * MIB, Some(8400 * MIB)).is_ok());
        assert!(check_space(8000 * MIB, Some(8399 * MIB)).is_err());
        // Unknown free space, or nothing to download.
        assert!(check_space(MIB, None).is_ok());
        assert!(check_space(0, Some(0)).is_ok());
        // A folder that doesn't exist yet: its drive's free space.
        #[cfg(windows)]
        {
            let missing = std::env::temp_dir()
                .join("lancet-no-such-folder")
                .join("sub");
            assert!(free_space(&missing).is_some());
        }
    }
}
