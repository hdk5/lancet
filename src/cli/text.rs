//! The wording of `core`'s events, progress and errors.
//!
//! No message is put together by the rules of English grammar. A count goes after a label
//! ("files: 1"), so it reads right for any number, and what's filled in is a value or a
//! label of its own, never a verb or an article: a message that varies more is written out whole.

use std::ffi::OsString;
use std::path::{MAIN_SEPARATOR_STR, Path};
use std::time::Duration;

use indicatif::BinaryBytes;

use super::ServerSource;
use super::file_lines::FileState;
use crate::core::{
    CommandlineError, Damage, DownloadError, DownloadSize, EntryProblem, Error, Event, FeedError,
    FileAction, FileError, FileList, FileListError, Install, MANIFEST_FILE, PathProblem,
    ReplyProblem, RequestError, Server,
};

/// How many of the files that couldn't be downloaded an error names.
const FAILED_SHOWN: usize = 10;

/// A line of normal output: a label, its value, and sometimes a note.
#[derive(PartialEq, Eq, Debug)]
pub struct Line {
    pub kind: Kind,
    /// Up to 12 characters.
    pub label: &'static str,
    pub value: String,
    /// What explains the value, without being part of it: shown in parentheses.
    pub note: Option<String>,
    pub note_kind: Kind,
}

/// What a line or its note tells, for the color of the label, the value or the note.
#[derive(PartialEq, Eq, Debug)]
pub enum Kind {
    /// What is so, or is planned.
    Fact,
    /// What lancet does next.
    Step,
    /// What has been done, or didn't need to be.
    Done,
    /// What isn't as it should be.
    Problem,
}

fn line(label: &'static str, value: impl Into<String>) -> Line {
    Line {
        kind: Kind::Fact,
        label,
        value: value.into(),
        note: None,
        note_kind: Kind::Fact,
    }
}

fn step(label: &'static str, value: impl Into<String>) -> Line {
    Line {
        kind: Kind::Step,
        ..line(label, value)
    }
}

fn done(label: &'static str, value: impl Into<String>) -> Line {
    Line {
        kind: Kind::Done,
        ..line(label, value)
    }
}

fn problem(label: &'static str, value: impl Into<String>) -> Line {
    Line {
        kind: Kind::Problem,
        ..line(label, value)
    }
}

impl Line {
    fn with_note(self, note: impl Into<String>) -> Self {
        Line {
            note: Some(note.into()),
            ..self
        }
    }

    fn with_note_kind(self, note_kind: Kind) -> Self {
        Line { note_kind, ..self }
    }
}

/// What to show for an event.
#[derive(PartialEq, Eq, Debug)]
pub enum Message {
    /// Normal output. No lines if there's nothing to say.
    Status(Vec<Line>),
    /// Something to know about what happens next.
    Note(String),
    /// Something went wrong, but the work goes on: shown on stderr.
    Warning(String),
    /// Shown only with `-v`.
    Detail(Line),
    /// About a file being worked on. Shown only with `-v`, and not where the file has a line of its
    /// own.
    FileDetail(Line),
    /// As above, on stderr.
    FileWarning(String),
}

/// The label of the progress line while there's something to download.
pub const DOWNLOADING: &str = "Downloading";

/// The label of the progress line while files are only checked.
pub const CHECKING: &str = "Checking";

/// The label of a file's own line. There's none for the first attempt at a download.
pub fn file_label(state: &FileState) -> String {
    match state {
        FileState::Checking => "checking".into(),
        FileState::Downloading(1) => String::new(),
        FileState::Downloading(attempt) => format!("attempt {attempt}"),
    }
}

/// The message for an event.
pub fn event(event: &Event) -> Message {
    use Message::*;
    let status = |line| Status(vec![line]);
    match event {
        Event::CheckingForUpdates => status(step("Checking", "for updates")),
        Event::LauncherVersion { version, url } => Detail(line(
            "Launcher",
            format!("official version {version}, from {url}"),
        )),
        Event::NoLauncherVersion {
            url,
            fallback,
            error,
        } => {
            let error = match error {
                FeedError::Request(e) => with_sources(e),
                FeedError::NoVersion => "no version found".into(),
            };
            Detail(line(
                "Launcher",
                format!("couldn't read {url}, so sending launcher version {fallback}: {error}"),
            ))
        }
        Event::RequestRetry {
            error,
            attempt,
            attempts,
        } => Warning(format!(
            "request failed: {}; retrying (attempt {attempt} of {attempts})",
            request_error(error)
        )),
        Event::GettingFileList { version } => Detail(line("File list", *version)),
        Event::NoOldFileList { version, error: e } => Warning(format!(
            "couldn't get the file list of {version}, using the one in manifest.json: {}",
            error(e)
        )),

        Event::NoUpdateCheck(e) => Warning(format!("couldn't check for updates: {}", error(e))),
        Event::UpToDate { server, version } => {
            status(done("Up to date", format!("{} {version}", server.tag)))
        }
        Event::Repairing(damage) => status(step(
            "Repairing",
            format!("the install ({})", damage_text(*damage)),
        )),
        Event::Updating { server, from, to } => {
            status(step("Updating", format!("{} {from} -> {to}", server.tag)))
        }
        Event::Installing { server, version } => {
            status(step("Installing", format!("{} {version}", server.tag)))
        }
        Event::Verifying {
            server,
            from,
            to,
            files,
        } => {
            let tag = server.tag;
            let mut lines = Vec::new();
            if let Some(from) = from {
                lines.push(step("Updating", format!("{tag} {from} -> {to}")));
            }
            lines.push(step("Checking", format!("{tag} {to} (files: {files})")));
            Status(lines)
        }
        Event::Planned {
            download,
            free,
            delete,
        } => Status(planned(download, *free, *delete)),
        Event::Done => status(done("Done", "")),
        Event::Verified {
            files,
            downloaded,
            updated,
        } => {
            let text = match updated {
                true => format!("files: {files}, downloaded: {downloaded}"),
                false => format!("files: {files}, repaired: {downloaded}"),
            };
            status(done("Checked", text))
        }

        Event::AlreadyInPlace { path } => FileDetail(done("In place", shown(path))),
        Event::Downloading { path, url } => {
            FileDetail(step("Downloading", format!("{} from {url}", shown(path))))
        }
        Event::PartialTooBig { path } => FileDetail(step(
            "Restarting",
            format!("{}: the .tmp is too big", shown(path)),
        )),
        Event::CantResume { path } => {
            FileDetail(step("Restarting", format!("{}: can't resume", shown(path))))
        }
        Event::DownloadFailed {
            path,
            attempt,
            error,
        } => FileWarning(format!(
            "{} (attempt {attempt}): {}",
            shown(path),
            download_error(error)
        )),
        Event::RetryingDownloads {
            files,
            round,
            rounds,
        } => Warning(format!(
            "retrying failed downloads: {files} (round {round} of {rounds})"
        )),
        Event::Downloaded { bytes, time } => status(done(
            "Downloaded",
            format!("{} in {}", BinaryBytes(*bytes), duration(*time)),
        )),

        Event::DeletedFile { path } => Detail(done("Deleted", shown(path))),
        Event::Deleted { files, bytes } => status(done(
            "Deleted",
            format!("files: {files} ({})", BinaryBytes(*bytes)),
        )),

        Event::Starting(command) => status(step("Starting", command_line(command))),
        Event::NeedsElevation => {
            Note("the game needs administrator rights: Windows will ask for them".into())
        }
        Event::StartedUnwatched { name } => Note(format!(
            "started {name}, but Windows gave no way to watch it"
        )),
    }
}

fn server_line(server: &Server) -> Line {
    line("Server", server.name)
}

fn location(dir: &Path) -> Line {
    line("Location", dir.display().to_string())
}

/// The first lines of every command that works on an install that's already there. What a command
/// shows after them is its own.
pub fn found(install: &Install) -> Vec<Line> {
    let mut location = location(&install.dir);
    if install.installed.is_none() {
        location = location
            .with_note("incomplete")
            .with_note_kind(Kind::Problem);
    }
    vec![server_line(install.server), location]
}

/// A new install was started, and what to do next.
pub fn initialized(install: &Install, source: &ServerSource, new_folder: bool) -> Vec<Line> {
    let location = location(&install.dir);
    let location = match new_folder {
        true => location.with_note("new folder"),
        false => location,
    };
    vec![
        server_line(install.server).with_note(server_source(source)),
        location,
        done("Initialized", install.server.tag),
        line(
            "Next",
            "`lancet launch` to download and start the game, `lancet update` to only download it",
        ),
    ]
}

/// There was an install already, so no new one was started.
pub fn already_initialized(install: &Install) -> Vec<Line> {
    let mut lines = found(install);
    lines.push(done("Unchanged", install.server.tag).with_note("already initialized"));
    lines
}

/// How many files of a download are done, for the progress line.
pub fn files_done(done: u64, total: u64) -> String {
    format!("{done}/{total}")
}

/// The progress of a download as a plain line: the bytes done of `total`, the bytes per second,
/// and [`files_done`].
pub fn progress(done: u64, total: u64, per_second: u64, files_done: &str) -> String {
    format!(
        "{}% {} / {}, {}/s, {files_done}",
        (done * 100).checked_div(total).unwrap_or(100),
        BinaryBytes(done),
        BinaryBytes(total),
        BinaryBytes(per_second)
    )
}

/// A duration as "1h 2m 3s", rounded up to a whole second.
fn duration(time: Duration) -> String {
    let seconds = time.as_millis().div_ceil(1000);
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match (h, m) {
        (0, 0) => format!("{s}s"),
        (0, _) => format!("{m}m {s}s"),
        _ => format!("{h}h {m}m {s}s"),
    }
}

/// An error, after "error: " or as the reason in another message.
pub fn error(e: &Error) -> String {
    match e {
        Error::File(e) => file_error(e),
        Error::Request(e) => request_error(e),
        Error::NoFileList { version } => format!("the server has no file list for {version}"),
        Error::FileList { list, error } => {
            let error = file_list_error(error);
            match list {
                FileList::Latest => error,
                FileList::Version(version) => {
                    format!("the file list of {version} is invalid: {error}")
                }
                FileList::Local(dir) => {
                    format!("{MANIFEST_FILE} in {} is invalid: {error}", dir.display())
                }
            }
        }
        Error::NotInstalled { dir } => format!(
            "no Arknights install in {}; run `lancet init` to start one there, or give the \
             folder of an install with --path",
            dir.display()
        ),
        Error::WrongServer {
            dir,
            installed,
            wanted,
        } => format!(
            "{} holds another server's install ({}), but --server is {}; choose another folder \
             with --path, or empty this one first",
            dir.display(),
            installed.name,
            wanted.name
        ),
        Error::UnclearServer { dir, tags } => format!(
            "can't tell which server's install is in {}: its metadata says {}",
            dir.display(),
            tags.join(", ")
        ),
        Error::FolderInUse { dir } => format!(
            "{} holds other files and no Arknights install; choose an empty or new folder with \
             --path",
            dir.display()
        ),
        Error::Locked { dir } => {
            format!("Another lancet is already working on {}.", dir.display())
        }
        Error::DiskSpace {
            download,
            margin,
            free,
        } => format!(
            "not enough disk space: {} to download and {} to spare, {} free",
            BinaryBytes(*download),
            BinaryBytes(*margin),
            BinaryBytes(*free)
        ),
        Error::AlreadyRunning => "The game is already running.".into(),
        Error::GameRunning => "The game is running; close it first.".into(),
        Error::DamagedOffline(damage) => format!(
            "{}; run `lancet launch` without --offline to complete or repair the install",
            damage_text(*damage)
        ),
        Error::DamagedNoServer(damage) => format!(
            "{}; can't repair the install without the server",
            damage_text(*damage)
        ),
        Error::Downloads(failed) => {
            let list: Vec<String> = failed
                .iter()
                .take(FAILED_SHOWN)
                .map(|f| format!("  {}: {}", shown(&f.path), download_error(&f.error)))
                .collect();
            format!(
                "failed downloads: {}; run lancet again to retry:\n{}",
                failed.len(),
                list.join("\n")
            )
        }
        Error::Commandline(CommandlineError::NeedsWine) => {
            "the game needs Wine or Proton: start it through one, \
             as in `lancet launch -- umu-run %command%`"
                .into()
        }
        Error::Commandline(CommandlineError::NoCommand) => {
            "there's no %command% after `--`: as a word of its own, it stands for the game, \
             as in `lancet launch -- umu-run %command%`"
                .into()
        }
        Error::Start { program, error } => format!(
            "can't start {}: {}",
            program.to_string_lossy(),
            with_sources(error)
        ),
        Error::Watch { name, error } => {
            format!("can't tell whether {name} runs: {}", with_sources(error))
        }
        Error::GameExited {
            name,
            status,
            at_once,
        } => match at_once {
            true => format!("{name} exited right away with {status}"),
            false => format!("{name} exited with {status}"),
        },
    }
}

/// Why the server of a new install was chosen, for the parentheses after its name.
fn server_source(source: &ServerSource) -> String {
    match source {
        ServerSource::Given => "from --server".into(),
        ServerSource::Locale(locale) => format!("from locale {locale}"),
        ServerSource::Default => "default".into(),
    }
}

/// The status, after [`found`]: the installed version.
pub fn status_installed(install: &Install) -> Line {
    let installed = install.installed.as_ref();
    line("Installed", installed.map_or("-", |i| &i.version))
}

/// The latest version, for the status.
pub fn status_latest(version: &str, up_to_date: bool) -> Line {
    let latest = line("Latest", version);
    if up_to_date {
        latest.with_note("up to date").with_note_kind(Kind::Done)
    } else {
        latest
    }
}

/// Why the status has no latest version.
pub fn status_no_latest(e: &Error) -> Line {
    problem("Latest", format!("couldn't check: {}", error(e)))
}

/// What an update would download, for the status.
pub fn status_download(size: &DownloadSize) -> Line {
    line("Download", download_size(size))
}

/// What will be downloaded and deleted, a line each. Nothing to download or delete has no line.
fn planned(download: &DownloadSize, free: Option<u64>, delete: usize) -> Vec<Line> {
    let mut lines = Vec::new();
    if download.files > 0 {
        let free = free.map_or(String::new(), |n| {
            format!(", free space: {}", BinaryBytes(n))
        });
        lines.push(line(
            "Download",
            format!("{}{free}", download_size(download)),
        ));
    }
    if delete > 0 {
        lines.push(line("Delete", format!("files: {delete}")));
    }
    lines
}

fn download_size(size: &DownloadSize) -> String {
    format!("{} (files: {})", BinaryBytes(size.bytes), size.files)
}

fn damage_text(damage: Damage) -> String {
    match damage {
        Damage::Incomplete => "the install is incomplete".into(),
        Damage::Manifest => format!("{MANIFEST_FILE} is missing or damaged"),
        Damage::Files(n) => format!("missing or wrong-size files: {n}"),
    }
}

/// The path of one of the game's files, with the system's separator.
fn shown(path: &str) -> String {
    path.replace('/', MAIN_SEPARATOR_STR)
}

/// The path of a file with only the last of its folders. Files that are worked on together often
/// have the same name, but not in folders of the same name.
pub fn short_path(path: &str) -> String {
    match path.rmatch_indices('/').nth(1) {
        Some((i, _)) => format!("...{}", &path[i..]),
        None => path.into(),
    }
}

fn file_error(e: &FileError) -> String {
    let (path, error) = (e.path.display(), with_sources(&e.error));
    match e.action {
        FileAction::Resolve => format!("can't resolve {path}: {error}"),
        FileAction::Create => format!("can't create {path}: {error}"),
        FileAction::Read => format!("can't read {path}: {error}"),
        FileAction::Write => format!("can't write {path}: {error}"),
        FileAction::Delete => format!("can't delete {path}: {error}"),
        FileAction::Replace => format!("can't replace {path}: {error}"),
    }
}

fn request_error(e: &RequestError) -> String {
    let (url, status, problem) = match e {
        RequestError::Http(ureq::Error::RequireHttpsOnly(url)) => {
            return format!(
                "the server gave an address that isn't HTTPS: {url}; lancet only downloads over HTTPS"
            );
        }
        RequestError::Http(e) => return with_sources(e),
        RequestError::Reply {
            url,
            status,
            problem,
        } => (url, status, problem),
    };
    let text = match problem {
        // An error page: the status below says enough.
        ReplyProblem::Unreadable(_) if !status.is_success() => url.clone(),
        ReplyProblem::Unreadable(e) => {
            format!("unexpected response from {url}: {}", with_sources(e))
        }
        ReplyProblem::Refused { code, msg } => format!("{url}: server error {code}: {msg}"),
        ReplyProblem::NoData => format!("{url}: response has no data"),
        ReplyProblem::Unexpected(e) => {
            format!("unexpected response from {url}: {}", with_sources(e))
        }
    };
    match status.is_success() {
        true => text,
        false => format!("{text}: http status: {}", status.as_u16()),
    }
}

fn download_error(e: &DownloadError) -> String {
    match e {
        DownloadError::Disk(e) => file_error(e),
        DownloadError::Stopped => "stopped".into(),
        DownloadError::Request { url, error } => {
            format!("download of {url} failed: {}", with_sources(error))
        }
        DownloadError::Interrupted { url, error } => {
            format!("download of {url} failed: {}", with_sources(error))
        }
        DownloadError::ContentRange { url, range } => {
            format!("unexpected Content-Range {range:?} from {url}")
        }
        DownloadError::Size { url, expected, got } => {
            format!("size mismatch for {url}: expected {expected}, got {got}")
        }
        DownloadError::Checksum { url, expected, got } => {
            format!("checksum mismatch for {url}: expected {expected}, got {got}")
        }
    }
}

fn file_list_error(e: &FileListError) -> String {
    let path = &e.path;
    let problem = match &e.problem {
        EntryProblem::Hash(e) => return format!("bad hash for {path:?}: {e}"),
        EntryProblem::Size(e) => return format!("bad size for {path:?}: {e}"),
        EntryProblem::Conflict { first } => {
            return format!("{path:?} is listed twice with different contents ({first:?})");
        }
        EntryProblem::Path(problem) => problem,
    };
    let problem = match problem {
        PathProblem::Empty => "empty path",
        PathProblem::DotSegment => ". or .. segment",
        PathProblem::ForbiddenCharacter => "character Windows doesn't allow in names",
        PathProblem::LongSegment => "segment longer than 255 characters",
        PathProblem::TrailingDotOrSpace => "segment ending in a dot or a space",
        PathProblem::DeviceName => "reserved device name",
    };
    format!("bad path in the file list: {path:?} ({problem})")
}

/// An error from the system or a library, in its own words, with those of the errors behind it.
fn with_sources(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(e) = source {
        text = format!("{text}: {e}");
        source = e.source();
    }
    text
}

/// A command to read, with quotes around the words that need them to be told apart.
fn command_line(command: &[OsString]) -> String {
    let words: Vec<String> = command
        .iter()
        .map(|word| {
            let word = word.to_string_lossy();
            match word.is_empty() || word.contains(char::is_whitespace) {
                true => format!("\"{word}\""),
                false => word.into_owned(),
            }
        })
        .collect();
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io;

    use ureq::http::StatusCode;

    use crate::core::{FailedDownload, Installed};

    #[test]
    fn plain_progress() {
        let line = |done, total| progress(done, total, 2048, &files_done(1, 3));
        assert_eq!(
            line(1 << 20, 4 << 20),
            "25% 1.00 MiB / 4.00 MiB, 2.00 KiB/s, 1/3"
        );
        assert_eq!(line(0, 0), "100% 0 B / 0 B, 2.00 KiB/s, 1/3");
    }

    #[test]
    fn durations() {
        let text = |ms| duration(Duration::from_millis(ms));
        assert_eq!(text(300), "1s");
        assert_eq!(text(78_000), "1m 18s");
        assert_eq!(text(3_600_000), "1h 0m 0s");
    }

    #[test]
    fn command_lines() {
        let words = ["umu-run", "/my games/x.exe", "", "-a=b"];
        let shown = command_line(&words.map(OsString::from));
        assert_eq!(shown, r#"umu-run "/my games/x.exe" "" -a=b"#);
    }

    #[test]
    fn short_paths() {
        assert_eq!(short_path("a/b/effects/x.ab"), ".../effects/x.ab");
        assert_eq!(short_path("effects/x.ab"), "effects/x.ab");
        assert_eq!(short_path("x.exe"), "x.exe");
    }

    #[test]
    fn new_installs() {
        let install = Install {
            dir: "games".into(),
            server: Server::JP,
            installed: None,
        };
        let started = |source, new_folder| {
            let mut lines = initialized(&install, &source, new_folder);
            lines.truncate(3);
            lines
        };
        assert_eq!(
            started(ServerSource::Locale("ja-JP".into()), true),
            [
                line("Server", "JP").with_note("from locale ja-JP"),
                line("Location", "games").with_note("new folder"),
                done("Initialized", "Arknights_JP")
            ]
        );
        assert_eq!(
            started(ServerSource::Given, false)[..2],
            [
                line("Server", "JP").with_note("from --server"),
                line("Location", "games")
            ]
        );
        assert_eq!(
            already_initialized(&install),
            [
                line("Server", "JP"),
                line("Location", "games")
                    .with_note("incomplete")
                    .with_note_kind(Kind::Problem),
                done("Unchanged", "Arknights_JP").with_note("already initialized")
            ]
        );
    }

    #[test]
    fn status_lines() {
        let shown = |installed| {
            let install = Install {
                dir: "games".into(),
                server: Server::KR,
                installed,
            };
            let [server, location] = found(&install).try_into().unwrap();
            assert_eq!(server, line("Server", "KR"));
            (location, status_installed(&install))
        };
        let location = || line("Location", "games");
        let installed = Installed {
            version: "43.0.0".into(),
            exe: "Arknights".into(),
            params: vec![],
        };
        assert_eq!(
            shown(Some(installed)),
            (location(), line("Installed", "43.0.0"))
        );
        assert_eq!(
            shown(None),
            (
                location()
                    .with_note("incomplete")
                    .with_note_kind(Kind::Problem),
                line("Installed", "-")
            )
        );
        assert_eq!(
            status_latest("43.0.0", true),
            line("Latest", "43.0.0")
                .with_note("up to date")
                .with_note_kind(Kind::Done)
        );
        assert_eq!(status_latest("43.0.0", false), line("Latest", "43.0.0"));
    }

    #[test]
    fn planned_lines() {
        let size = |files| DownloadSize { files, bytes: 2048 };
        assert_eq!(
            planned(&size(1), Some(1024), 2),
            [
                line("Download", "2.00 KiB (files: 1), free space: 1.00 KiB"),
                line("Delete", "files: 2")
            ]
        );
        assert_eq!(
            planned(&size(1), None, 0),
            [line("Download", "2.00 KiB (files: 1)")]
        );
        assert_eq!(planned(&size(0), Some(1024), 0), []);
    }

    #[test]
    fn folders_that_cant_be_used() {
        assert_eq!(
            error(&Error::WrongServer {
                dir: "x".into(),
                installed: Server::JP,
                wanted: Server::KR,
            }),
            "x holds another server's install (JP), but --server is KR; \
             choose another folder with --path, or empty this one first"
        );
        assert_eq!(
            error(&Error::UnclearServer {
                dir: "x".into(),
                tags: vec!["Arknights_EN".into(), "Arknights_JP".into()],
            }),
            "can't tell which server's install is in x: its metadata says Arknights_EN, Arknights_JP"
        );
    }

    #[test]
    fn api_replies() {
        let text = |status: u16, problem| {
            request_error(&RequestError::Reply {
                url: "https://a/x".into(),
                status: StatusCode::from_u16(status).unwrap(),
                problem,
            })
        };
        let refused = || ReplyProblem::Refused {
            code: 500,
            msg: "try later".into(),
        };
        assert_eq!(
            text(200, refused()),
            "https://a/x: server error 500: try later"
        );
        assert_eq!(
            text(503, refused()),
            "https://a/x: server error 500: try later: http status: 503"
        );
        assert_eq!(
            text(200, ReplyProblem::NoData),
            "https://a/x: response has no data"
        );
        // An error page isn't worth more than its status.
        let unreadable = || ReplyProblem::Unreadable(ureq::Error::HostNotFound);
        assert_eq!(text(502, unreadable()), "https://a/x: http status: 502");
        assert!(text(200, unreadable()).starts_with("unexpected response from https://a/x: "));
    }

    #[test]
    fn failures_on_disk_and_in_file_lists() {
        let file = FileError {
            action: FileAction::Write,
            path: "x.tmp".into(),
            error: io::Error::other("disk full"),
        };
        assert_eq!(error(&file.into()), "can't write x.tmp: disk full");

        let list = |list, problem| {
            let path = "/a/CON".into();
            let error = FileListError { path, problem };
            super::error(&Error::FileList { list, error })
        };
        let device = || EntryProblem::Path(PathProblem::DeviceName);
        assert_eq!(
            list(FileList::Latest, device()),
            "bad path in the file list: \"/a/CON\" (reserved device name)"
        );
        assert_eq!(
            list(FileList::Local("x".into()), device()),
            "manifest.json in x is invalid: \
             bad path in the file list: \"/a/CON\" (reserved device name)"
        );
        let hash = EntryProblem::Hash("z".parse::<u64>().unwrap_err());
        assert_eq!(
            list(FileList::Version("1".into()), hash),
            "the file list of 1 is invalid: bad hash for \"/a/CON\": invalid digit found in string"
        );
    }

    #[test]
    fn addresses_without_https() {
        let e = ureq::Error::RequireHttpsOnly("http://c/f".into());
        assert_eq!(
            error(&Error::Request(e.into())),
            "the server gave an address that isn't HTTPS: http://c/f; \
             lancet only downloads over HTTPS"
        );
    }

    #[test]
    fn failed_downloads() {
        let failed = (0..FAILED_SHOWN + 2).map(|i| FailedDownload {
            path: format!("a/f{i}"),
            error: DownloadError::Size {
                url: "https://c/f".into(),
                expected: 2,
                got: 1,
            },
        });
        let text = error(&Error::Downloads(failed.collect()));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "failed downloads: 12; run lancet again to retry:");
        assert_eq!(
            lines[1],
            format!("  a{MAIN_SEPARATOR_STR}f0: size mismatch for https://c/f: expected 2, got 1")
        );
        assert_eq!(lines.len(), 1 + FAILED_SHOWN);
    }
}
