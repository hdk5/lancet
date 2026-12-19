//! Errors that callers tell apart.

use std::fmt;

/// An error caused by the command-line options given, such as a `--server` that doesn't match
/// the install in `--path`. The binary exits with code 2 for it.
#[derive(Debug)]
pub struct UsageError(pub String);

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}
