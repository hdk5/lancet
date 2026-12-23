//! The wording of `core`'s events, progress and errors.
//!
//! No message is put together by the rules of English grammar. A count goes after a label
//! ("Deleted files: 1"), so it reads right for any number, and what's filled in is a value or a
//! label of its own, never a verb or an article: a message that varies more is written out whole.

use std::ffi::OsString;
use std::path::{MAIN_SEPARATOR_STR, Path};

use indicatif::BinaryBytes;

use crate::core::{
    Address, CommandlineError, Damage, DownloadError, DownloadSize, EntryProblem, Error, Event,
    FeedError, FileAction, FileError, FileList, FileListError, MANIFEST_FILE, PathProblem,
    ReplyProblem, RequestError, Server, ServerSource, State, Target, quote_word,
};

/// How many of the files that couldn't be downloaded an error names.
const FAILED_SHOWN: usize = 10;

/// Where and when a line is shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Normal output.
    Info,
    /// Something went wrong, but the work goes on: shown on stderr.
    Warning,
    /// Shown only with `-v`.
    Detail,
    /// Shown only with `-v`, on stderr.
    DetailWarning,
}

/// The line or lines for an event. Empty if there's nothing to say.
pub fn event(event: &Event) -> (Kind, String) {
    use Kind::*;
    match event {
        Event::Chosen { target, new_folder } => {
            let note = if *new_folder { " (new folder)" } else { "" };
            let text = format!(
                "Server:   {} ({})\nLocation: {}{note}",
                target.server.name(),
                server_source(&target.source),
                target.folder.dir.display()
            );
            (Info, text)
        }
        Event::SeveralInstalls { server, dirs } => {
            let dirs: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
            let text = format!(
                "Several complete {} installs found: {}; using the first",
                server.tag(),
                dirs.join(", ")
            );
            (Warning, text)
        }

        Event::LauncherVersion { version, url } => (
            Detail,
            format!("Official launcher version {version}, from {url}"),
        ),
        Event::NoLauncherVersion {
            url,
            fallback,
            error,
        } => {
            let error = match error {
                FeedError::Request(e) => with_sources(e),
                FeedError::NoVersion => "no version found".into(),
            };
            let text =
                format!("Couldn't read {url}, so sending launcher version {fallback}: {error}");
            (Detail, text)
        }
        Event::RequestRetry {
            error,
            attempt,
            attempts,
        } => {
            let error = request_error(error);
            let text =
                format!("Request failed: {error}; retrying (attempt {attempt} of {attempts})");
            (Warning, text)
        }
        Event::GettingFileList { version } => {
            (Detail, format!("Getting the file list of {version}"))
        }
        Event::NoOldFileList { version, error: e } => {
            let text = format!(
                "Couldn't get the file list of {version}, so no old files will be deleted: {}",
                error(e)
            );
            (Warning, text)
        }

        Event::NoUpdateCheck(e) => (Warning, format!("Couldn't check for updates: {}", error(e))),
        Event::UpToDate { server, version } => {
            (Info, format!("{} {version} is up to date", server.tag()))
        }
        Event::Repairing(damage) => (
            Info,
            format!("Repairing the install ({})", damage_text(*damage)),
        ),
        Event::Updating { server, from, to } => {
            (Info, format!("Updating {} {from} to {to}", server.tag()))
        }
        Event::Resuming { server } => (
            Info,
            format!("Finishing or repairing the {} install", server.tag()),
        ),
        Event::Installing { server, version } => {
            (Info, format!("Installing {} {version}", server.tag()))
        }
        Event::Verifying {
            server,
            from,
            to,
            files,
        } => {
            let tag = server.tag();
            let text = match from {
                Some(from) => {
                    format!("Updating {tag} {from} to {to}, checking all files ({files})")
                }
                None => format!("Checking all files of {tag} {to} ({files})"),
            };
            (Info, text)
        }
        Event::Planned {
            download,
            free,
            delete,
        } => (Info, planned(download, *free, *delete)),
        Event::Done => (Info, "Done".into()),
        Event::Verified {
            files,
            downloaded,
            updated,
        } => {
            let text = match updated {
                true => format!("Files checked: {files}, downloaded: {downloaded}"),
                false => format!("Files checked: {files}, repaired: {downloaded}"),
            };
            (Info, text)
        }

        Event::AlreadyInPlace { path } => (Detail, format!("{}: already in place", shown(path))),
        Event::Downloading { path, url } => (Detail, format!("{}: downloading {url}", shown(path))),
        Event::PartialTooBig { path } => (
            Detail,
            format!("{}: the .tmp is too big; starting over", shown(path)),
        ),
        Event::CantResume { path } => (
            Detail,
            format!("{}: can't resume; starting over", shown(path)),
        ),
        Event::DownloadFailed {
            path,
            attempt,
            error,
        } => (
            DetailWarning,
            format!(
                "{} (attempt {attempt}): {}",
                shown(path),
                download_error(error)
            ),
        ),
        Event::RetryingDownloads {
            files,
            round,
            rounds,
        } => (
            Warning,
            format!("Retrying failed downloads: {files} (round {round} of {rounds})"),
        ),

        Event::DeletedFile { path } => (Detail, format!("Deleted {}", shown(path))),
        Event::Deleted { files, bytes } => (
            Info,
            format!("Deleted files: {files} ({})", BinaryBytes(*bytes)),
        ),

        Event::Starting(command) => (Info, format!("Starting {}", command_line(command))),
        Event::NeedsElevation => (
            Info,
            "It needs administrator rights: Windows will ask for them.".into(),
        ),
        Event::StartedUnwatched { name } => (
            Info,
            format!("Started {name}, but Windows gave no way to watch it"),
        ),
    }
}

/// How many files of a download are done, for the progress line.
pub fn files_done(done: usize, total: usize) -> String {
    format!("files {done}/{total}")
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

/// An error, after "Error: " or as the reason in another message.
pub fn error(e: &Error) -> String {
    match e {
        Error::CurrentDir(e) => format!("can't read the current directory: {}", with_sources(e)),
        Error::File(e) => file_error(e),
        Error::Request(e) => request_error(e),
        Error::NotHttps { address, url } => {
            let what = match address {
                Address::Cdn => "CDN",
                Address::BackupCdn => "backup CDN",
                Address::FileList => "file list",
            };
            format!(
                "the server gave an address that isn't HTTPS: {url} ({what}); lancet only downloads over HTTPS"
            )
        }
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
        Error::NotInstalled { server, dir } => format!(
            "no {} install in {}; run `lancet install`, or give its folder with --path",
            server.tag(),
            dir.display()
        ),
        Error::WrongServer {
            dir,
            tag,
            server,
            server_source,
            ..
        } => wrong_server(dir, tag, *server, server_source),
        Error::FolderInUse { server, dir } => format!(
            "{} holds other files and no {} install; choose another folder with --path",
            dir.display(),
            server.tag()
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
            "{}; run `lancet launch` without --offline to repair the install",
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
        Error::Commandline(CommandlineError::UnclosedQuote) => {
            "--commandline has an unclosed quote".into()
        }
        Error::Commandline(CommandlineError::NotUnicode(exe)) => format!(
            "the game's path, {}, isn't valid Unicode, so it can't go into --commandline",
            exe.display()
        ),
        Error::Start {
            program,
            needs_wine,
            error,
        } => {
            let (program, error) = (program.to_string_lossy(), with_sources(error));
            match needs_wine {
                true => format!(
                    "can't start {program}; to start it through Wine or Proton, use --commandline: {error}"
                ),
                false => format!("can't start {program}: {error}"),
            }
        }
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

/// Why the server was chosen, for the parentheses after its name.
fn server_source(source: &ServerSource) -> String {
    match source {
        ServerSource::Given => "from --server".into(),
        ServerSource::Install => "install found".into(),
        ServerSource::SeveralInstalls(servers) => {
            let names: Vec<&str> = servers.iter().map(|s| s.name()).collect();
            format!(
                "installs found for {}; choose another with --server",
                names.join(", ")
            )
        }
        ServerSource::Locale(locale) => format!("from locale {locale}"),
        ServerSource::Default => "default".into(),
    }
}

/// The part of the status that needs no server.
pub fn status(target: &Target) -> String {
    let (note, installed) = match &target.folder.state {
        Some(State::Complete(installed)) => ("", installed.version.as_str()),
        Some(State::Incomplete) => (" (incomplete)", "-"),
        None => (" (new install)", "-"),
    };
    format!(
        "Server:    {} ({})\nLocation:  {}{note}\nInstalled: {installed}",
        target.server.name(),
        server_source(&target.source),
        target.folder.dir.display()
    )
}

/// The latest version, for the status.
pub fn status_latest(version: &str, up_to_date: bool) -> String {
    let note = if up_to_date { " (up to date)" } else { "" };
    format!("Latest:    {version}{note}")
}

/// Why the status has no latest version.
pub fn status_no_latest(e: &Error) -> String {
    format!("Latest:    couldn't check: {}", error(e))
}

/// What an install or update would download, for the status.
pub fn status_download(size: &DownloadSize) -> String {
    format!("Download:  {}", download_size(size))
}

/// What will be downloaded and deleted, a line each. Nothing to download or delete has no line.
fn planned(download: &DownloadSize, free: Option<u64>, delete: usize) -> String {
    let mut lines = Vec::new();
    if download.files > 0 {
        let free = free.map_or(String::new(), |n| {
            format!(", free space: {}", BinaryBytes(n))
        });
        lines.push(format!("Download: {}{free}", download_size(download)));
    }
    if delete > 0 {
        lines.push(format!("Files to delete: {delete}"));
    }
    lines.join("\n")
}

fn download_size(size: &DownloadSize) -> String {
    format!(
        "{} (files: {} of {})",
        BinaryBytes(size.bytes),
        size.files,
        size.total
    )
}

fn damage_text(damage: Damage) -> String {
    match damage {
        Damage::Incomplete => "the install is incomplete".into(),
        Damage::Manifest => format!("{MANIFEST_FILE} is missing or damaged"),
        Damage::Files(n) => format!("missing or wrong-size files: {n}"),
    }
}

/// `tag` is the game tag in the folder's metadata; one lancet doesn't know is named as it is.
fn wrong_server(dir: &Path, tag: &str, server: Server, source: &ServerSource) -> String {
    let found = Server::from_tag(tag).map_or(tag, |s| s.name());
    format!(
        "{} holds another server's install ({found}), but the server is {} ({})",
        dir.display(),
        server.name(),
        server_source(source)
    )
}

/// The path of one of the game's files, with the system's separator.
fn shown(path: &str) -> String {
    path.replace('/', MAIN_SEPARATOR_STR)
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
        DownloadError::Request(e) => with_sources(e),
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

/// A command as it could be typed into `--commandline`: words quoted only when they need to be.
fn command_line(command: &[OsString]) -> String {
    let words: Vec<String> = command
        .iter()
        .map(|word| {
            let word = word.to_string_lossy();
            let special = |c: char| c.is_whitespace() || c == '"' || c == '\'';
            if word.is_empty() || word.contains(special) {
                quote_word(&word)
            } else {
                word.into_owned()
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

    use crate::core::{FailedDownload, Folder, FolderSource, Installed, split_words};

    #[test]
    fn plain_progress() {
        let line = |done, total| progress(done, total, 2048, &files_done(1, 3));
        assert_eq!(
            line(1 << 20, 4 << 20),
            "25% 1.00 MiB / 4.00 MiB, 2.00 KiB/s, files 1/3"
        );
        assert_eq!(line(0, 0), "100% 0 B / 0 B, 2.00 KiB/s, files 1/3");
    }

    #[test]
    fn commands_can_be_typed_back() {
        let words = ["sh", "-c", r#"printf "%s" "/a b/x.exe""#, "", "it's"];
        let shown = command_line(&words.map(OsString::from));
        assert!(shown.starts_with("sh -c "), "quoted only when needed");
        assert_eq!(split_words(&shown).unwrap(), words);
    }

    #[test]
    fn wine_hint() {
        let start = |needs_wine| {
            error(&Error::Start {
                program: "Arknights.exe".into(),
                needs_wine,
                error: io::Error::other("no"),
            })
        };
        assert_eq!(start(false), "can't start Arknights.exe: no");
        assert_eq!(
            start(true),
            "can't start Arknights.exe; to start it through Wine or Proton, use --commandline: no"
        );
    }

    #[test]
    fn chosen_server_and_folder() {
        let chosen = |source: ServerSource, new_folder| {
            let folder = Folder {
                dir: "games".into(),
                source: FolderSource::Default,
                state: None,
            };
            let target = Target {
                server: Server::JP,
                source,
                folder,
            };
            event(&Event::Chosen {
                target: &target,
                new_folder,
            })
        };
        assert_eq!(
            chosen(ServerSource::Locale("ja-JP".into()), true),
            (
                Kind::Info,
                "Server:   JP (from locale ja-JP)\nLocation: games (new folder)".into()
            )
        );
        let several = ServerSource::SeveralInstalls(vec![Server::JP, Server::KR]);
        assert_eq!(
            chosen(several, false).1,
            "Server:   JP (installs found for JP, KR; choose another with --server)\n\
             Location: games"
        );
    }

    #[test]
    fn status_lines() {
        let shown = |state| {
            status(&Target {
                server: Server::KR,
                source: ServerSource::Given,
                folder: Folder {
                    dir: "games".into(),
                    source: FolderSource::Given,
                    state,
                },
            })
        };
        let installed = Installed {
            version: "43.0.0".into(),
            exe: "Arknights".into(),
            params: vec![],
        };
        assert_eq!(
            shown(Some(State::Complete(installed))),
            "Server:    KR (from --server)\nLocation:  games\nInstalled: 43.0.0"
        );
        assert_eq!(
            shown(Some(State::Incomplete)),
            "Server:    KR (from --server)\nLocation:  games (incomplete)\nInstalled: -"
        );
        assert_eq!(
            shown(None),
            "Server:    KR (from --server)\nLocation:  games (new install)\nInstalled: -"
        );
        assert_eq!(
            status_latest("43.0.0", true),
            "Latest:    43.0.0 (up to date)"
        );
        assert_eq!(status_latest("43.0.0", false), "Latest:    43.0.0");
    }

    #[test]
    fn planned_lines() {
        let size = |files| DownloadSize {
            files,
            total: 3172,
            bytes: 2048,
        };
        assert_eq!(
            planned(&size(1), Some(1024), 2),
            "Download: 2.00 KiB (files: 1 of 3172), free space: 1.00 KiB\nFiles to delete: 2"
        );
        assert_eq!(
            planned(&size(1), None, 0),
            "Download: 2.00 KiB (files: 1 of 3172)"
        );
        assert_eq!(planned(&size(0), Some(1024), 0), "");
    }

    #[test]
    fn wrong_servers() {
        let text = |tag: &str| {
            error(&Error::WrongServer {
                dir: "x".into(),
                tag: tag.into(),
                server: Server::KR,
                server_source: ServerSource::Given,
                folder_source: FolderSource::Given,
            })
        };
        assert_eq!(
            text("Arknights_JP"),
            "x holds another server's install (JP), but the server is KR (from --server)"
        );
        // An unknown tag is named as it is.
        assert!(text("Arknights_CN").contains("install (Arknights_CN), but"));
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
        let e = Error::NotHttps {
            address: Address::BackupCdn,
            url: "http://c".into(),
        };
        assert_eq!(
            error(&e),
            "the server gave an address that isn't HTTPS: http://c (backup CDN); \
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
