//! Everything that depends on the operating system, behind one interface: `windows` and `linux`
//! have the same functions, so the rest of lancet never checks which system it runs on.
//!
//! What's here answers a question or does a job. It knows nothing of `core` or `cli`.

use std::path::Path;

#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("lancet supports only Windows and Linux");

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as os;
#[cfg(windows)]
use windows as os;

pub use os::{
    Process, RUNS_WINDOWS_PROGRAMS, clear_readonly, console_is_own, detach, file_key, free_space,
    held_open, open_exclusive, requires_elevation, start_elevated, user_locale,
};

/// Whether a running program other than this one has its executable inside `dir`.
pub fn running_in(dir: &Path) -> bool {
    let Ok(dir) = std::path::absolute(dir) else {
        return false;
    };
    let dirs = os::exe_dirs(dir);
    let me = std::process::id();
    os::running_exes()
        .iter()
        .any(|(pid, exe)| *pid != me && dirs.iter().any(|dir| os::is_inside(exe, dir)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_a_folder() {
        let base = std::env::temp_dir();
        let dir = base.join("Games").join("Arknights_EN");
        assert!(os::is_inside(&dir.join("Arknights.exe"), &dir));
        assert!(os::is_inside(&dir.join("a").join("b.exe"), &dir));
        assert!(!os::is_inside(
            &base.join("Games").join("Arknights_ENx").join("a.exe"),
            &dir
        ));
        let other_case = base.join("games").join("ARKNIGHTS_EN").join("a.exe");
        assert_eq!(os::is_inside(&other_case, &dir), cfg!(windows));
    }
}
