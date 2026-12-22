//! How the work reports what it's doing: as events that carry facts. The caller decides which of
//! them to show, and how; `console` does it for the command line.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::api::{FeedError, RequestError};
use crate::download::DownloadError;
use crate::error::Error;
use crate::location::Folder;
use crate::plan::Damage;
use crate::server::{Server, ServerSource};

/// Something that happened, or is about to.
pub enum Event<'a> {
    /// The server and the folder a command works on. `new_folder`: it doesn't exist yet.
    Chosen {
        server: Server,
        source: &'a ServerSource,
        folder: &'a Folder,
        new_folder: bool,
    },
    /// Several complete installs of `server` were found; the first one is used.
    SeveralInstalls {
        server: Server,
        dirs: &'a [PathBuf],
    },

    /// For status: the server, the folder, and the version of a complete install.
    StatusInstall {
        server: Server,
        source: &'a ServerSource,
        folder: &'a Folder,
        installed: Option<&'a str>,
    },
    /// For status: the server's latest version, and whether the install has it.
    StatusLatest {
        version: &'a str,
        up_to_date: bool,
    },
    /// For status: the latest version couldn't be read.
    StatusNoLatest(&'a Error),
    /// For status: what an install or update would download.
    StatusDownload(DownloadSize),

    /// The official launcher's version, sent in requests, was read from its feed at `url`.
    LauncherVersion {
        version: &'a str,
        url: &'a str,
    },
    /// It couldn't be read, so requests carry `fallback`.
    NoLauncherVersion {
        url: &'a str,
        fallback: &'a str,
        error: &'a FeedError,
    },
    /// A request failed and is tried again, as attempt number `attempt` of `attempts`.
    RequestRetry {
        error: &'a RequestError,
        attempt: usize,
        attempts: usize,
    },
    /// The file list of an older version is requested.
    GettingFileList {
        version: &'a str,
    },
    /// It couldn't be read, so none of that version's files are deleted.
    NoOldFileList {
        version: &'a str,
        error: &'a Error,
    },

    /// The server couldn't be asked for the latest version; the install is started as it is.
    NoUpdateCheck(&'a Error),
    UpToDate {
        server: Server,
        version: &'a str,
    },
    /// An install that's up to date has damage, which is repaired.
    Repairing(Damage),
    Updating {
        server: Server,
        from: &'a str,
        to: &'a str,
    },
    /// An interrupted new install is finished, or a damaged install repaired.
    Resuming {
        server: Server,
    },
    Installing {
        server: Server,
        version: &'a str,
    },
    /// All `files` files are checked, and with `from`, an outdated version, updated to `to`.
    Verifying {
        server: Server,
        from: Option<&'a str>,
        to: &'a str,
        files: usize,
    },
    /// What an install, update or repair will likely download, and how many files it deletes.
    Planned {
        download: DownloadSize,
        free: Option<u64>,
        delete: usize,
    },
    /// An install or update is finished.
    Done,
    /// A check of all `files` files is finished. `downloaded` of them were damaged, or with
    /// `updated`, damaged or outdated.
    Verified {
        files: usize,
        downloaded: usize,
        updated: bool,
    },

    /// A file already has the right content, so it isn't downloaded.
    AlreadyInPlace {
        path: &'a str,
    },
    Downloading {
        path: &'a str,
        url: &'a str,
    },
    /// What an earlier run downloaded is bigger than the file, so the file starts over.
    PartialTooBig {
        path: &'a str,
    },
    /// The server can't go on where an earlier download stopped, so the file starts over.
    CantResume {
        path: &'a str,
    },
    /// Attempt number `attempt` at a download failed.
    DownloadFailed {
        path: &'a str,
        attempt: usize,
        error: &'a DownloadError,
    },
    /// The `files` files that failed are tried again, in round `round` of `rounds`.
    RetryingDownloads {
        files: usize,
        round: usize,
        rounds: usize,
    },

    DeletedFile {
        path: &'a str,
    },
    /// All deletions are done.
    Deleted {
        files: usize,
        bytes: u64,
    },

    /// The game is started with this program and these arguments.
    Starting(&'a [OsString]),
    /// The game needs administrator rights, so Windows is about to ask for them.
    #[cfg(windows)]
    NeedsElevation,
    /// The game was started, but there's no way to tell how it goes on.
    #[cfg(windows)]
    StartedUnwatched {
        name: &'a str,
    },
}

/// How much there is to download: `files` of the game's `total` files.
#[derive(Clone, Copy)]
pub struct DownloadSize {
    pub files: usize,
    pub total: usize,
    pub bytes: u64,
}

/// How a download goes on.
pub enum Progress {
    /// A download of this many files and bytes starts.
    Started { files: usize, bytes: u64 },
    /// Bytes downloaded, or found already downloaded.
    Bytes(u64),
    /// Bytes counted by a failed attempt, taken back: the next attempt counts its own.
    BytesUndone(u64),
    /// A file is downloaded and checked, or found already in place.
    FileDone,
    /// The download is over, whether it succeeded or not.
    Finished,
}

/// Receives events and progress, possibly from several download threads at once.
pub trait Report: Sync {
    fn event(&self, event: Event<'_>);
    fn progress(&self, progress: Progress);
}
