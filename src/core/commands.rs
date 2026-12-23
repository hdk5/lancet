//! What lancet does: installing, updating, verifying and starting the game, and its status.

use std::cmp::Ordering as CmpOrdering;
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::api::{Api, GameConfig, Release};
use crate::core::commit::{delete_files, replace_files};
use crate::core::download::{download_all, tmp_path};
use crate::core::error::{Error, FileAction, FileList, Result, file_error};
use crate::core::launch::{Launch, check_commandline, game_running, launch_installed};
use crate::core::location::{Folder, check_folder, install_folder};
use crate::core::lock;
use crate::core::metadata::{self, State};
use crate::core::plan::{
    Damage, GameFile, Plan, damaged, download_size, game_files, plan, size_ok, version_cmp,
};
use crate::core::report::{DownloadSize, Event, Report};
use crate::core::server::{Server, ServerSource, choose_server};
use crate::platform;

/// What to do.
pub enum Command {
    /// Install or update as needed, then start the game.
    Default,
    /// Install, update, or finish or repair an incomplete install; don't start the game.
    Install,
    /// Update an install if needed; don't start the game.
    Update,
    /// Update if needed, then start the game; never installs.
    Launch {
        /// Never contact the API: only run the pre-launch check, then start the game.
        offline: bool,
    },
    /// Check every file's checksum and download damaged ones again.
    Verify,
}

/// The global options.
#[derive(Default)]
pub struct Options {
    pub server: Option<Server>,
    pub path: Option<PathBuf>,
    /// How to start the game, like Steam's launch options.
    pub commandline: Option<String>,
    /// Start the game in lancet's terminal and wait for it to exit, instead of detaching it.
    pub foreground: bool,
}

/// The install to work on, or where a new one goes.
pub struct Target {
    pub server: Server,
    /// Why the server was chosen.
    pub source: ServerSource,
    pub folder: Folder,
}

/// Chooses the server and the folder, and checks that `options` can be used with them.
fn choose(options: &Options, report: &dyn Report) -> Result<Target> {
    let locale = platform::user_locale();
    let cwd = std::env::current_dir().map_err(Error::CurrentDir)?;
    // Resolved against the current directory; on Windows this also removes `.` and `..`.
    let path = match &options.path {
        Some(path) => {
            Some(std::path::absolute(path).map_err(file_error(FileAction::Resolve, path))?)
        }
        None => None,
    };
    let path = path.as_deref();
    let (server, source) = choose_server(options.server, path, &cwd, locale.as_deref());
    let folder = install_folder(path, &cwd, server, report);
    check_folder(&folder, server, &source)?;
    if let Some(commandline) = &options.commandline {
        check_commandline(&folder.dir, commandline)?;
    }
    Ok(Target {
        server,
        source,
        folder,
    })
}

/// Runs a command: chooses the server and the folder, then does what the command says.
pub fn run(command: Command, options: &Options, report: &dyn Report) -> Result<()> {
    let target = choose(options, report)?;
    let server = target.server;
    let (dir, state) = (&target.folder.dir, target.folder.state);
    let how = Launch {
        commandline: options.commandline.as_deref(),
        foreground: options.foreground,
    };
    let found = state.is_some();

    report.event(Event::Chosen {
        target: &target,
        new_folder: !dir.exists(),
    });
    // Commands that may write lock the install first. A new install's
    // folder is locked once it's created.
    let writes = !matches!(command, Command::Launch { offline: true });
    if writes && found {
        lock::hold(dir)?;
    }
    // Makes the first request, so only after the event above: a slow one doesn't leave the window
    // empty. An offline launch never gets here.
    let connect = || Api::connect(server, report);
    match command {
        Command::Default => {
            install_or_update(&connect(), dir, state, true, report)?;
            launch_installed(dir, server, how, report)
        }
        Command::Install => install_or_update(&connect(), dir, state, false, report),
        Command::Update if found => install_or_update(&connect(), dir, state, false, report),
        Command::Launch { offline: true } if found => {
            let damage = match state {
                Some(State::Complete) => damaged(dir),
                _ => Some(Damage::Incomplete),
            };
            if let Some(damage) = damage {
                return Err(Error::DamagedOffline(damage));
            }
            launch_installed(dir, server, how, report)
        }
        Command::Launch { offline: false } if found => {
            install_or_update(&connect(), dir, state, true, report)?;
            launch_installed(dir, server, how, report)
        }
        Command::Verify if found => verify(&connect(), dir, report),
        Command::Update | Command::Launch { .. } | Command::Verify => Err(Error::NotInstalled {
            server,
            dir: dir.clone(),
        }),
    }
}

/// Installs, updates, or finishes or repairs an incomplete install, as needed,
/// without asking; `state` is the install's. With `launching`, the game is
/// started next: an install that's up to date gets the pre-launch check, and if the server
/// can't be reached, the install is started as it is.
fn install_or_update(
    api: &Api,
    dir: &Path,
    state: Option<State>,
    launching: bool,
    report: &dyn Report,
) -> Result<()> {
    let installed = metadata::installed(dir, api.server.tag()).map(|i| i.version);
    let game = match api.game_config() {
        Ok(game) => game,
        Err(e) if launching && installed.is_some() => {
            report.event(Event::NoUpdateCheck(&e));
            return match damaged(dir) {
                Some(damage) => Err(Error::DamagedNoServer(damage)),
                None => Ok(()),
            };
        }
        Err(e) => return Err(e),
    };
    let server = api.server;
    let latest = &game.game_latest_version;
    let mut full = false;
    match (state, &installed) {
        (Some(State::Complete), Some(v)) if version_cmp(v, latest) != CmpOrdering::Less => {
            report.event(Event::UpToDate { server, version: v });
            if !launching {
                return Ok(());
            }
            match damaged(dir) {
                None => return Ok(()),
                Some(damage) => report.event(Event::Repairing(damage)),
            }
        }
        // An interrupted update resumes here too: its config still has the old version.
        (Some(State::Complete), Some(v)) => report.event(Event::Updating {
            server,
            from: v,
            to: latest,
        }),
        // An interrupted new install, or a damaged install.
        (Some(_), _) => {
            report.event(Event::Resuming { server });
            full = true;
        }
        (None, _) => report.event(Event::Installing {
            server,
            version: latest,
        }),
    }
    update(api, &game, dir, full, report)
}

/// Installs the latest version into `dir`, or updates the install there.
/// With `full`, for an incomplete install, every file is planned for download as `verify` does;
/// the skip rule keeps the ones already correct.
fn update(api: &Api, game: &GameConfig, dir: &Path, full: bool, report: &dyn Report) -> Result<()> {
    let release = api.release(game)?;
    let files = latest_files(&release)?;
    let old = old_list(api, game, &files, dir, report)?;
    let mut plan = plan(&files, &old, dir);
    let likely = likely_downloads(&plan, &old, dir);
    if full {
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

/// The old file list, chosen as the official launcher does: if the local
/// `manifest.json` header is valid, that version's file list from the server; otherwise the
/// local entries with a valid `vc`. Empty if neither gives anything: then nothing is deleted.
/// `latest` is the file list of the version in `game`. A list with a bad path is an error.
fn old_list(
    api: &Api,
    game: &GameConfig,
    latest: &[GameFile],
    dir: &Path,
    report: &dyn Report,
) -> Result<Vec<GameFile>> {
    let Some((version, basis)) = metadata::manifest_header(dir) else {
        return game_files(&metadata::old_files(dir)).map_err(|error| Error::FileList {
            list: FileList::Local(dir.to_path_buf()),
            error,
        });
    };
    if version == game.game_latest_version && basis == game.game_latest_file_path {
        return Ok(latest.to_vec());
    }
    report.event(Event::GettingFileList { version: &version });
    match api.file_list(&version, &basis) {
        Ok(manifest) => game_files(&manifest.file).map_err(|error| Error::FileList {
            list: FileList::Version(version),
            error,
        }),
        Err(e) => {
            report.event(Event::NoOldFileList {
                version: &version,
                error: &e,
            });
            Ok(Vec::new())
        }
    }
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
fn verify(api: &Api, dir: &Path, report: &dyn Report) -> Result<()> {
    let server = api.server;
    let game = api.game_config()?;
    let latest = &game.game_latest_version;
    let outdated = metadata::installed(dir, server.tag())
        .map(|i| i.version)
        .filter(|v| version_cmp(v, latest) == CmpOrdering::Less);
    let release = api.release(&game)?;
    let files = latest_files(&release)?;
    report.event(Event::Verifying {
        server,
        from: outdated.as_deref(),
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

/// What there is to know about an install without the server.
pub struct Status {
    pub target: Target,
    /// The version of a complete install.
    pub installed: Option<String>,
}

/// Chooses the server and the folder like [`run`], and looks at the install there. Makes no
/// request: [`Status::latest`] does.
pub fn status(options: &Options, report: &dyn Report) -> Result<Status> {
    let target = choose(options, report)?;
    let installed = metadata::installed(&target.folder.dir, target.server.tag());
    Ok(Status {
        target,
        installed: installed.map(|i| i.version),
    })
}

impl Status {
    /// Asks the server for the latest version.
    pub fn latest<'a>(&'a self, report: &'a dyn Report) -> Result<Latest<'a>> {
        let folder = &self.target.folder;
        let api = Api::connect(self.target.server, report);
        let game = api.game_config()?;
        let has_latest =
            |v: &String| version_cmp(v, &game.game_latest_version) != CmpOrdering::Less;
        Ok(Latest {
            up_to_date: folder.state == Some(State::Complete)
                && self.installed.as_ref().is_some_and(has_latest),
            api,
            game,
            dir: &folder.dir,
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

/// Carries out a plan: downloads, then replaces and deletes files and writes the metadata files.
/// Returns how many files were downloaded rather than found in place.
fn apply(
    api: &Api,
    game: &GameConfig,
    release: &Release,
    plan: &Plan,
    dir: &Path,
    report: &dyn Report,
) -> Result<usize> {
    let tag = api.server.tag();
    fs::create_dir_all(dir).map_err(file_error(FileAction::Create, dir))?;
    lock::hold(dir)?;
    if game_running(dir) {
        return Err(Error::GameRunning);
    }
    let (cdn, manifest) = (&release.cdn, &release.manifest);
    // A new install writes manifest.json first, so an interrupted one is found and resumed as
    // an incomplete install. An update keeps the old metadata until the
    // end: its old version is what makes the next run resume it.
    if metadata::state(dir, tag).is_none() {
        metadata::write_manifest(dir, tag, game, &manifest.file)?;
    }
    download_all(
        &api.client,
        cdn,
        &manifest.source,
        &plan.download,
        dir,
        report,
    )?;
    // Files the skip rule found in place have no .tmp.
    let downloaded = plan
        .download
        .iter()
        .filter(|f| tmp_path(&dir.join(&f.path)).exists())
        .count();
    replace_files(dir, &plan.download)?;
    delete_files(dir, &plan.delete, &plan.known, report)?;
    metadata::write_manifest(dir, tag, game, &manifest.file)?;
    metadata::write_config(dir, tag, game)?;
    Ok(downloaded)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::core::api::{Cdn, FileEntry, Manifest};
    use crate::core::launch::CommandlineError;
    use crate::core::test_util::{Recorder, crc, serve_names, test_game, test_target};

    #[test]
    fn mismatches_stop_before_any_request() {
        let dir = test_target("mismatch").parent().unwrap().to_path_buf();
        metadata::write_config(&dir, "Arknights_EN", &test_game()).unwrap();
        let run_with = |server, path: &Path| {
            let options = Options {
                server,
                path: Some(path.to_path_buf()),
                ..Default::default()
            };
            choose(&options, &Recorder::default()).err().unwrap()
        };
        let err = run_with(Some(Server::JP), &dir);
        assert!(
            matches!(&err, Error::WrongServer { tag, server: Server::JP, .. }
                if tag == "Arknights_EN"),
            "{err:?}"
        );
        // Mixed metadata: whichever server is chosen, the other one's metadata disagrees.
        metadata::write_manifest(&dir, "Arknights_KR", &test_game(), &[]).unwrap();
        let err = run_with(None, &dir);
        assert!(matches!(err, Error::WrongServer { .. }), "{err:?}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_bad_commandline_stops_before_any_request() {
        let dir = test_target("bad-commandline")
            .parent()
            .unwrap()
            .to_path_buf();
        let options = Options {
            path: Some(dir.clone()),
            commandline: Some("\"umu-run %command%".into()),
            ..Default::default()
        };
        let err = choose(&options, &Recorder::default()).err().unwrap();
        assert!(
            matches!(err, Error::Commandline(CommandlineError::UnclosedQuote)),
            "{err:?}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn status_of_an_install() {
        let dir = test_target("status").parent().unwrap().to_path_buf();
        let options = Options {
            server: Some(Server::EN),
            path: Some(dir.clone()),
            ..Default::default()
        };
        let read = || status(&options, &Recorder::default()).unwrap();
        let empty = read();
        assert_eq!((empty.target.folder.state, empty.installed), (None, None));
        metadata::write_config(&dir, "Arknights_EN", &test_game()).unwrap();
        let complete = read();
        assert_eq!(complete.target.folder.state, Some(State::Complete));
        assert_eq!(complete.installed.as_deref(), Some("043.0.0"));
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
        let api = Api::for_tests(Server::EN, &report);
        let downloaded = apply(&api, &game, &release, &plan, &dir, &report).unwrap();
        assert_eq!(downloaded, 2);
        assert_eq!(fs::read(dir.join("sub/a.bin")).unwrap(), b"a.bin");
        assert_eq!(fs::read(dir.join("b.bin")).unwrap(), b"b.bin");
        assert!(
            !dir.join("gone").exists(),
            "old file, its .tmp and its folder deleted"
        );
        // The metadata is the official launcher's.
        assert_eq!(metadata::state(&dir, "Arknights_EN"), Some(State::Complete));
        assert_eq!(
            metadata::manifest_header(&dir),
            Some((
                game.game_latest_version.clone(),
                game.game_latest_file_path.clone()
            ))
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
        metadata::write_config(&dir, "Arknights_EN", &old_game).unwrap();
        let old = game_files(&metadata::old_files(&dir)).unwrap();
        let plan = super::plan(&files, &old, &dir);
        assert!(plan.download.is_empty() && plan.delete.is_empty());
        apply(&api, &game, &release, &plan, &dir, &report).unwrap();
        let installed = metadata::installed(&dir, "Arknights_EN").unwrap();
        assert_eq!(installed.version, "043.0.0");
        lock::release(&dir);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn new_install_writes_manifest_first() {
        let dir = test_target("manifest-first")
            .parent()
            .unwrap()
            .to_path_buf();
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
        let api = Api::for_tests(Server::EN, &report);
        let game = test_game();
        apply(&api, &game, &release, &plan, &dir, &report).unwrap_err();
        // The next run finds an incomplete install, and resumes it.
        assert_eq!(
            metadata::state(&dir, "Arknights_EN"),
            Some(State::Incomplete)
        );
        assert_eq!(metadata::old_files(&dir).len(), 1);
        lock::release(&dir);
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
