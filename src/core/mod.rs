//! What lancet does, without a user interface: finding, installing, updating, checking and
//! starting the game.
//!
//! [`init`] starts a new install, and [`Install::open`] opens one that's there, which can then be
//! updated, verified or launched. That tells a [`Report`] what happens, as [`Event`]s and
//! [`Progress`], and returns an [`Error`] if it fails. [`Install::latest`] answers what the server
//! has. All of these carry facts rather than text: wording them is up to the interface. So is
//! choosing the folder and the server. The modules are private, so what's listed here is all an
//! interface can use.

mod api;
mod commands;
mod commit;
mod download;
mod error;
mod files;
mod game_path;
mod install;
mod launch;
mod lock;
mod metadata;
mod plan;
mod report;
mod server;
#[cfg(test)]
mod test_util;

pub use api::{FeedError, ReplyProblem, RequestError};
pub use download::DownloadError;
pub use error::{Error, FileAction, FileError, FileList};
pub use game_path::PathProblem;
pub use install::{Install, init};
pub use launch::CommandlineError;
pub use metadata::MANIFEST_FILE;
pub use plan::{Damage, EntryProblem, FileListError};
pub use report::{DownloadSize, Event, FileStep, Progress, Report};
pub use server::Server;

// Needed by name only in the interface's tests so far.
#[cfg(test)]
pub use {download::FailedDownload, metadata::Installed};
