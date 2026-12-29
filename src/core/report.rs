//! How the work reports what it's doing: as events that carry facts. The caller decides which of
//! them to show, and how.

use std::ffi::OsString;
use std::time::Duration;

use crate::core::api::{FeedError, RequestError};
use crate::core::download::DownloadError;
use crate::core::error::Error;
use crate::core::plan::Damage;
use crate::core::server::Server;

/// Something that happened, or is about to.
pub enum Event<'a> {
    /// The first requests are made, which can take a while.
    CheckingForUpdates,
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
    /// The server didn't give it, so the list in the local `manifest.json` is used.
    NoOldFileList {
        version: &'a str,
        error: &'a Error,
    },

    /// The server couldn't be asked for the latest version; the install is started as it is.
    NoUpdateCheck(&'a Error),
    UpToDate {
        server: &'a Server,
        version: &'a str,
    },
    /// An install that's up to date has damage, which is repaired.
    Repairing(Damage),
    Updating {
        server: &'a Server,
        from: &'a str,
        to: &'a str,
    },
    /// The game is downloaded for the first time, or an unfinished or damaged install completed.
    Installing {
        server: &'a Server,
        version: &'a str,
    },
    /// All `files` files are checked, and with `from`, an outdated version, updated to `to`.
    Verifying {
        server: &'a Server,
        from: Option<&'a str>,
        to: &'a str,
        files: usize,
    },
    /// What an update or repair will likely download, and how many files it deletes.
    Planned {
        download: DownloadSize,
        free: Option<u64>,
        delete: usize,
    },
    /// An update is finished.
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
    /// All downloads are done. `bytes` came from the server, leaving out what was found in place;
    /// `time` includes checking that. Not reported if nothing came.
    Downloaded {
        bytes: u64,
        time: Duration,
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
    NeedsElevation,
    /// The game was started, but there's no way to tell how it goes on.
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
pub enum Progress<'a> {
    /// A download of this many files and bytes starts. What's neither to check nor to download is
    /// in `.tmp` files of an earlier run.
    Started {
        files: usize,
        bytes: u64,
        to_check: u64,
        to_download: u64,
    },
    /// A file of this many bytes was checked. If it's damaged, [`Progress::MoreToDownload`] came
    /// before this.
    Checked(u64),
    /// Bytes came from the server.
    Received(u64),
    /// This many more bytes have to be downloaded: a file is damaged, or bytes that were already
    /// downloaded are thrown away.
    MoreToDownload(u64),
    /// A file is downloaded and checked, or found already in place.
    FileDone,
    /// What happens to the file at `path`, of `size` bytes. The totals are in the others.
    File {
        path: &'a str,
        size: u64,
        step: FileStep,
    },
    /// The download is over, whether it succeeded or not.
    Finished,
}

/// How the work on one file goes on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileStep {
    /// Its check starts.
    Checking,
    /// Its download starts, which includes all attempts at it.
    Downloading,
    /// An attempt at its download failed, and the one of this number follows.
    Retrying(usize),
    /// This many of its bytes are checked or downloaded. Fewer than before if it starts over.
    At(u64),
    /// Its check or download is over, whether it succeeded or not.
    Ended,
}

/// Receives events and progress, possibly from several download threads at once.
pub trait Report: Sync {
    fn event(&self, event: Event<'_>);
    fn progress(&self, progress: Progress<'_>);
}
