//! Everything that depends on the operating system, behind one interface: `windows` and `unix`
//! have the same functions, so the rest of lancet never checks which system it runs on.
//!
//! What's here answers a question or does a job. It knows nothing of `core` or `cli`.

use std::path::{Path, PathBuf};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as os;
#[cfg(windows)]
use windows as os;

pub use os::{
    Process, RUNS_WINDOWS_PROGRAMS, clear_readonly, console_is_own, detach, file_key, free_space,
    held_open, open_exclusive, requires_elevation, start_elevated, user_locale,
};

/// Whether the program at `exe` is running.
pub fn is_running(exe: &Path) -> bool {
    let Ok(exe) = std::path::absolute(exe) else {
        return false;
    };
    let key = |path: &Path| PathBuf::from(file_key(&path.to_string_lossy()));
    let wanted: Vec<_> = os::exe_paths(exe).iter().map(|path| key(path)).collect();
    os::running_exes()
        .iter()
        .any(|(_, running)| wanted.contains(&key(running)))
}
