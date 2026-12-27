//! What lancet does, without a user interface: finding, installing, updating, checking and
//! starting the game.
//!
//! [`init`] starts a new install, and [`run`] runs a [`Command`] on one. They tell a [`Report`] what
//! happens, as [`Event`]s and [`Progress`], and return an [`Error`] if they fail. [`find_target`] answers what's installed
//! where, and [`Target::latest`] what the server has. All of these carry facts rather than text:
//! wording them is up to the interface. The modules are private, so what's listed here is all an
//! interface can use.

mod api;
mod commands;
mod commit;
mod download;
mod error;
mod files;
mod launch;
mod location;
mod lock;
mod metadata;
mod plan;
mod report;
mod server;
#[cfg(test)]
mod test_util;

pub use api::{FeedError, ReplyProblem, RequestError};
pub use commands::{Command, find_target, init, run};
pub use download::DownloadError;
pub use error::{Error, FileAction, FileError, FileList};
pub use launch::{CommandlineError, Launch, quote_word};
pub use location::{ServerSource, Target};
pub use metadata::MANIFEST_FILE;
pub use plan::{Damage, EntryProblem, FileListError, PathProblem};
pub use report::{DownloadSize, Event, Progress, Report};
pub use server::Server;

// Needed by name only in the interface's tests so far.
#[cfg(test)]
pub use {download::FailedDownload, launch::split_words, metadata::Installed};
