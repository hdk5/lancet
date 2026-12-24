//! What can go wrong, as facts. None of these types has a text of its own: wording them is up
//! to the interface.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use crate::core::api::{Address, RequestError};
use crate::core::download::FailedDownload;
use crate::core::launch::CommandlineError;
use crate::core::location::{FolderSource, ServerSource};
use crate::core::plan::{Damage, FileListError};
use crate::core::server::Server;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Why a command stopped.
#[derive(Debug)]
pub enum Error {
    /// The current directory can't be read.
    CurrentDir(io::Error),
    /// Something on the local disk failed.
    File(FileError),
    /// A request to the server failed.
    Request(RequestError),
    /// The server gave an address that isn't HTTPS.
    NotHttps { address: Address, url: String },
    /// The server doesn't know this version.
    NoFileList { version: String },
    /// A list of the game's files is invalid.
    FileList {
        list: FileList,
        error: FileListError,
    },
    /// The command needs an install, and there's none in `dir`.
    NotInstalled {
        server: &'static Server,
        dir: PathBuf,
    },
    /// The metadata in `dir` names the game tag `tag`, not that of `server`.
    WrongServer {
        dir: PathBuf,
        tag: String,
        server: &'static Server,
        server_source: ServerSource,
        folder_source: FolderSource,
    },
    /// `dir` holds other files and no install, so nothing is installed there.
    FolderInUse {
        server: &'static Server,
        dir: PathBuf,
    },
    /// Another lancet works on the install in `dir`.
    Locked { dir: PathBuf },
    /// The download, with a margin to spare, doesn't fit in the free space. All in bytes.
    DiskSpace {
        download: u64,
        margin: u64,
        free: u64,
    },
    /// The game runs, so it isn't started again.
    AlreadyRunning,
    /// The game runs, so its files can't be replaced.
    GameRunning,
    /// The install needs a repair, but lancet was told to stay offline.
    DamagedOffline(Damage),
    /// The install needs a repair, but the server can't be reached.
    DamagedNoServer(Damage),
    /// These files couldn't be downloaded.
    Downloads(Vec<FailedDownload>),
    /// The command line to start the game with is no good.
    Commandline(CommandlineError),
    /// The game, or the program in the command line for it, can't be started. `needs_wine`: it was
    /// the game itself, on a system that doesn't run Windows programs without Wine or Proton.
    Start {
        program: OsString,
        needs_wine: bool,
        error: io::Error,
    },
    /// The game was started, but it can't be told whether it still runs.
    Watch { name: String, error: io::Error },
    /// The game exited with an error; `at_once` if that was right after its start.
    GameExited {
        name: String,
        status: ExitStatus,
        at_once: bool,
    },
}

/// Which list of the game's files.
#[derive(Debug)]
pub enum FileList {
    /// The server's, of the latest version.
    Latest,
    /// The server's, of this older version.
    Version(String),
    /// The one in this install folder's `manifest.json`.
    Local(PathBuf),
}

/// A failure on the local disk, such as a full disk or a file that can't be written.
#[derive(Debug)]
pub struct FileError {
    pub action: FileAction,
    pub path: PathBuf,
    pub error: io::Error,
}

/// What was being done to a file or folder.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileAction {
    /// Making its path absolute.
    Resolve,
    Create,
    Read,
    Write,
    Delete,
    /// Replacing it with a new version.
    Replace,
}

/// For `map_err`: an I/O error of `action` on `path`.
pub fn file_error(action: FileAction, path: &Path) -> impl FnOnce(io::Error) -> FileError {
    move |error| FileError {
        action,
        path: path.to_path_buf(),
        error,
    }
}

impl From<FileError> for Error {
    fn from(e: FileError) -> Self {
        Error::File(e)
    }
}

impl From<RequestError> for Error {
    fn from(e: RequestError) -> Self {
        Error::Request(e)
    }
}

impl From<CommandlineError> for Error {
    fn from(e: CommandlineError) -> Self {
        Error::Commandline(e)
    }
}
