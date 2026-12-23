//! Everything that depends on the operating system, behind one interface: `windows` and `unix`
//! have the same functions, so the rest of lancet never checks which system it runs on.
//!
//! What's here answers a question or does a job. It knows nothing of `core` or `cli`.

use std::fs;
use std::path::Path;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as os;
#[cfg(windows)]
use windows as os;

pub use os::{
    Process, RUNS_WINDOWS_PROGRAMS, clear_readonly, console_is_own, detach, find_name, free_space,
    held_open, open_exclusive, requires_elevation, start_elevated, user_locale,
};

/// Whether the program at `exe` is running. Both paths are compared with links resolved, since a
/// system may list a program by another path than the one it was started by. Case in the program's
/// name doesn't count, as for Windows and Wine.
pub fn is_running(exe: &Path) -> bool {
    let resolve = |path: &Path| {
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase());
        (path.parent().map(Path::to_path_buf), name)
    };
    let exe = resolve(exe);
    os::running_exes()
        .iter()
        .any(|(_, running)| resolve(running) == exe)
}
