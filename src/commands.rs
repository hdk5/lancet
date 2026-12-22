//! What lancet's commands do: install, update, verify and status.

use std::cmp::Ordering as CmpOrdering;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use crate::api::{
    GameConfig, Release, api_get, fetch_file_list, fetch_manifest, read_launcher_version,
};
use crate::commit::{delete_files, replace_files};
use crate::download::{download_all, tmp_path};
use crate::launch::{check_commandline, game_running, launch_installed};
use crate::location::{check_folder, install_dir};
use crate::lock;
use crate::metadata::{self, State};
use crate::plan::{GameFile, Plan, damaged, download_size, game_files, plan, size_ok, version_cmp};
use crate::platform;
use crate::report::{Report, bytes};
use crate::server::{Server, choose_server};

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
    /// Show the server, folder, and installed and latest versions.
    Status,
}

/// The global options.
#[derive(Default)]
pub struct Options {
    pub server: Option<Server>,
    pub path: Option<PathBuf>,
    pub commandline: Option<String>,
}

/// Runs a command: chooses the server and the folder, then does what the command says.
pub fn run(command: Command, options: &Options, report: &dyn Report) -> Result<()> {
    let locale = platform::user_locale();
    let cwd = std::env::current_dir().context("can't read the current directory")?;
    // Resolved against the current directory; on Windows this also removes `.` and `..`.
    let path = match &options.path {
        Some(path) => Some(
            std::path::absolute(path)
                .with_context(|| format!("can't resolve {}", path.display()))?,
        ),
        None => None,
    };
    let path = path.as_deref();
    let (server, why) = choose_server(options.server, path, &cwd, locale.as_deref());
    let tag = server.tag();
    let client = crate::api::client();
    let (dir, state) = install_dir(path, &cwd, server, report)?;
    let usage = options.server.is_some() || path.is_some();
    check_folder(&dir, state, server, &why, usage)?;
    let commandline = options.commandline.as_deref();
    if let Some(commandline) = commandline {
        check_commandline(&dir, commandline)?;
    }
    let found = state.is_some();
    let not_found = || {
        anyhow!(
            "no {tag} install in {}; run `lancet install`, or give its folder with --path",
            dir.display()
        )
    };

    if let Command::Status = command {
        return status(&client, server, &why, &dir, state, report);
    }
    report.info(&format!("Server:   {} ({why})", server.name()));
    let new = if dir.exists() { "" } else { " (new folder)" };
    report.info(&format!("Location: {}{new}", dir.display()));
    // Commands that may write lock the install first. A new install's
    // folder is locked once it's created.
    let writes = !matches!(command, Command::Launch { offline: true });
    if writes && found {
        lock::hold(&dir)?;
    }
    // launch --offline never contacts the server, not even the launcher feed. The first request
    // comes only now, so a slow one doesn't leave the window empty.
    if !matches!(command, Command::Launch { offline: true }) {
        read_launcher_version(&client, server, report);
    }
    match command {
        Command::Default => {
            install_or_update(&client, server, &dir, state, true, report)?;
            launch_installed(&dir, tag, commandline, report)
        }
        Command::Install => install_or_update(&client, server, &dir, state, false, report),
        Command::Update if found => install_or_update(&client, server, &dir, state, false, report),
        Command::Launch { offline: true } if found => {
            let problem = match state {
                Some(State::Complete) => damaged(&dir),
                _ => Some("the install is incomplete".into()),
            };
            if let Some(problem) = problem {
                bail!("{problem}; run `lancet launch` without --offline to repair the install");
            }
            launch_installed(&dir, tag, commandline, report)
        }
        Command::Launch { offline: false } if found => {
            install_or_update(&client, server, &dir, state, true, report)?;
            launch_installed(&dir, tag, commandline, report)
        }
        Command::Verify if found => verify(&client, server, &dir, report),
        Command::Update | Command::Launch { .. } | Command::Verify => Err(not_found()),
        Command::Status => unreachable!("handled above"),
    }
}

/// Installs, updates, or finishes or repairs an incomplete install, as needed,
/// without asking; `state` is the install's. With `launching`, the game is
/// started next: an install that's up to date gets the pre-launch check, and if the server
/// can't be reached, the install is started as it is.
fn install_or_update(
    client: &ureq::Agent,
    server: Server,
    dir: &Path,
    state: Option<State>,
    launching: bool,
    report: &dyn Report,
) -> Result<()> {
    let tag = server.tag();
    let installed = metadata::installed(dir, tag).map(|i| i.version);
    let game: GameConfig = match api_get(client, server, "/api/launcher/game/config", report) {
        Ok(game) => game,
        Err(e) if launching && installed.is_some() => {
            report.warning(&format!("Couldn't check for updates: {e:#}"));
            if let Some(problem) = damaged(dir) {
                bail!("{problem}; can't repair the install without the server");
            }
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    let latest = &game.game_latest_version;
    let mut full = false;
    match (state, &installed) {
        (Some(State::Complete), Some(v)) if version_cmp(v, latest) != CmpOrdering::Less => {
            report.info(&format!("{tag} {v} is up to date"));
            if !launching {
                return Ok(());
            }
            match damaged(dir) {
                None => return Ok(()),
                Some(problem) => report.info(&format!("Repairing the install ({problem})")),
            }
        }
        // An interrupted update resumes here too: its config still has the old version.
        (Some(State::Complete), Some(v)) => {
            report.info(&format!("Updating {tag} {v} to {latest}"));
        }
        // An interrupted new install, or a damaged install.
        (Some(_), _) => {
            report.info(&format!("Finishing or repairing the {tag} install"));
            full = true;
        }
        (None, _) => report.info(&format!("Installing {tag} {latest}")),
    }
    update(client, server, &game, dir, full, report)
}

/// Installs the latest version into `dir`, or updates the install there.
/// With `full`, for an incomplete install, every file is planned for download as `verify` does;
/// the skip rule keeps the ones already correct.
fn update(
    client: &ureq::Agent,
    server: Server,
    game: &GameConfig,
    dir: &Path,
    full: bool,
    report: &dyn Report,
) -> Result<()> {
    let release = fetch_manifest(client, server, game, report)?;
    let files = game_files(&release.manifest.file)?;
    let old = old_list(client, server, game, &files, dir, report)?;
    let mut plan = plan(&files, &old, dir);
    let likely = likely_downloads(&plan, &old, dir);
    if full {
        plan.download = files.iter().collect();
    }
    check_download(&likely, files.len(), plan.delete.len(), dir, report)?;
    apply(client, server, game, &release, &plan, dir, report)?;
    report.info("Done");
    Ok(())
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

/// Shows what will likely be downloaded and deleted, of `total` files, and stops if it doesn't
/// fit on the drive. Nothing to download or delete shows nothing.
fn check_download(
    likely: &[&GameFile],
    total: usize,
    delete: usize,
    dir: &Path,
    report: &dyn Report,
) -> Result<()> {
    let size = download_size(dir, likely);
    let free = free_space(dir);
    if !likely.is_empty() {
        let free_text = free.map_or(String::new(), |n| format!(", free space: {}", bytes(n)));
        report.info(&format!(
            "Download: {} (files: {} of {total}){free_text}",
            bytes(size),
            likely.len()
        ));
    }
    if delete > 0 {
        report.info(&format!("Files to delete: {delete}"));
    }
    check_space(size, free)
}

/// The old file list, chosen as the official launcher does: if the local
/// `manifest.json` header is valid, that version's file list from the server; otherwise the
/// local entries with a valid `vc`. Empty if neither gives anything: then nothing is deleted.
/// `latest` is the file list of the version in `game`. A list with a bad path is an error.
fn old_list(
    client: &ureq::Agent,
    server: Server,
    game: &GameConfig,
    latest: &[GameFile],
    dir: &Path,
    report: &dyn Report,
) -> Result<Vec<GameFile>> {
    let Some((version, basis)) = metadata::manifest_header(dir) else {
        return game_files(&metadata::old_files(dir)).with_context(|| {
            format!(
                "{} in {} is invalid",
                metadata::MANIFEST_FILE,
                dir.display()
            )
        });
    };
    if version == game.game_latest_version && basis == game.game_latest_file_path {
        return Ok(latest.to_vec());
    }
    report.detail(&format!("Getting the file list of {version}"));
    match fetch_file_list(client, server, &version, &basis, report) {
        Ok(manifest) => game_files(&manifest.file)
            .with_context(|| format!("the file list of {version} is invalid")),
        Err(e) => {
            report.warning(&format!(
                "Couldn't get the file list of {version}, so no old files will be deleted: {e:#}"
            ));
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
        Some(free) if size > 0 && free < size.saturating_add(margin) => bail!(
            "not enough disk space: {} to download and {} to spare, {} free",
            bytes(size),
            bytes(margin),
            bytes(free)
        ),
        _ => Ok(()),
    }
}

/// `lancet verify`: plans every file of the latest version for download. The skip
/// rule hashes each one and only downloads those that are missing or damaged. An outdated
/// install is updated on the way, as `update` would, and says so.
fn verify(client: &ureq::Agent, server: Server, dir: &Path, report: &dyn Report) -> Result<()> {
    let tag = server.tag();
    let game: GameConfig = api_get(client, server, "/api/launcher/game/config", report)?;
    let latest = &game.game_latest_version;
    let outdated = metadata::installed(dir, tag)
        .map(|i| i.version)
        .filter(|v| version_cmp(v, latest) == CmpOrdering::Less);
    let release = fetch_manifest(client, server, &game, report)?;
    let files = game_files(&release.manifest.file)?;
    match &outdated {
        Some(v) => report.info(&format!(
            "Updating {tag} {v} to {latest}, checking all files ({})",
            files.len()
        )),
        None => report.info(&format!(
            "Checking all files of {tag} {latest} ({})",
            files.len()
        )),
    }
    let old = old_list(client, server, &game, &files, dir, report)?;
    let mut plan = plan(&files, &old, dir);
    let likely = likely_downloads(&plan, &old, dir);
    plan.download = files.iter().collect();
    check_download(&likely, files.len(), plan.delete.len(), dir, report)?;
    let downloaded = apply(client, server, &game, &release, &plan, dir, report)?;
    let done = match outdated {
        Some(_) => "downloaded",
        None => "repaired",
    };
    report.info(&format!(
        "Files checked: {}, {done}: {downloaded}",
        files.len()
    ));
    Ok(())
}

/// `lancet status`.
fn status(
    client: &ureq::Agent,
    server: Server,
    why: &str,
    dir: &Path,
    state: Option<State>,
    report: &dyn Report,
) -> Result<()> {
    let tag = server.tag();
    let installed = metadata::installed(dir, tag).map(|i| i.version);
    let note = match state {
        Some(State::Complete) => "",
        Some(State::Incomplete) => " (incomplete)",
        None => " (new install)",
    };
    report.info(&format!("Server:    {} ({why})", server.name()));
    report.info(&format!("Location:  {}{note}", dir.display()));
    report.info(&format!(
        "Installed: {}",
        installed.as_deref().unwrap_or("-")
    ));

    read_launcher_version(client, server, report);
    let game = match api_get::<GameConfig>(client, server, "/api/launcher/game/config", report) {
        Ok(game) => game,
        Err(e) => {
            report.info(&format!("Latest:    couldn't check: {e:#}"));
            return Ok(());
        }
    };
    let latest = &game.game_latest_version;
    if let (Some(v), Some(State::Complete)) = (&installed, state)
        && version_cmp(v, latest) != CmpOrdering::Less
    {
        report.info(&format!("Latest:    {latest} (up to date)"));
        return Ok(());
    }
    report.info(&format!("Latest:    {latest}"));
    let release = fetch_manifest(client, server, &game, report)?;
    let files = game_files(&release.manifest.file)?;
    let old = old_list(client, server, &game, &files, dir, report)?;
    let plan = plan(&files, &old, dir);
    let likely = likely_downloads(&plan, &old, dir);
    report.info(&format!(
        "Download:  {} (files: {} of {})",
        bytes(download_size(dir, &likely)),
        likely.len(),
        files.len()
    ));
    Ok(())
}

/// Carries out a plan: downloads, then replaces and deletes files and writes the metadata files.
/// Returns how many files were downloaded rather than found in place.
fn apply(
    client: &ureq::Agent,
    server: Server,
    game: &GameConfig,
    release: &Release,
    plan: &Plan,
    dir: &Path,
    report: &dyn Report,
) -> Result<usize> {
    let tag = server.tag();
    fs::create_dir_all(dir).with_context(|| format!("can't create {}", dir.display()))?;
    lock::hold(dir)?;
    if game_running(dir) {
        bail!("The game is running; close it to update.");
    }
    let (cdn, manifest) = (&release.cdn, &release.manifest);
    // A new install writes manifest.json first, so an interrupted one is found and resumed as
    // an incomplete install. An update keeps the old metadata until the
    // end: its old version is what makes the next run resume it.
    if metadata::state(dir, tag).is_none() {
        metadata::write_manifest(dir, tag, game, &manifest.file)?;
    }
    download_all(client, cdn, &manifest.source, &plan.download, dir, report)?;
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

    use crate::api::{Cdn, FileEntry, Manifest};
    use crate::error::UsageError;
    use crate::test_util::{Recorder, crc, serve_names, test_game, test_target};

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
            run(Command::Status, &options, &Recorder::default()).unwrap_err()
        };
        // --server and --path given: a usage error.
        let err = run_with(Some(Server::JP), &dir);
        assert!(err.is::<UsageError>(), "{err:#}");
        assert!(
            err.to_string()
                .contains("holds an EN install, but the server is JP (from --server)")
        );
        // Mixed metadata: whichever server is chosen, the other one's metadata disagrees.
        metadata::write_manifest(&dir, "Arknights_KR", &test_game(), &[]).unwrap();
        let err = run_with(None, &dir);
        assert!(err.is::<UsageError>(), "{err:#}");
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
        // Status, which reports a failed request without failing: only the check gives an error.
        let err = run(Command::Status, &options, &Recorder::default()).unwrap_err();
        assert!(err.is::<UsageError>(), "{err:#}");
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

        let client = crate::api::test_client();
        let downloaded = apply(
            &client,
            Server::EN,
            &game,
            &release,
            &plan,
            &dir,
            &Recorder::default(),
        )
        .unwrap();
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
        apply(
            &client,
            Server::EN,
            &game,
            &release,
            &plan,
            &dir,
            &Recorder::default(),
        )
        .unwrap();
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
        let client = crate::api::test_client();
        let game = test_game();
        apply(
            &client,
            Server::EN,
            &game,
            &release,
            &plan,
            &dir,
            &Recorder::default(),
        )
        .unwrap_err();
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
        let err = check_space(MIB, Some(256 * MIB)).unwrap_err().to_string();
        assert_eq!(
            err,
            "not enough disk space: 1.00 MiB to download and 256.00 MiB to spare, 256.00 MiB free"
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
