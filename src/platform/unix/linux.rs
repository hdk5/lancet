//! What only Linux does this way.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// Where the file or folder `name` is in `folder`, found as Wine finds it: by its exact name, or
/// else by one that differs only in case. If there's neither, where it would be created.
pub fn join_name(folder: PathBuf, name: &str) -> PathBuf {
    let exact = folder.join(name);
    if fs::symlink_metadata(&exact).is_ok() {
        return exact;
    }
    let key = name.to_lowercase();
    let same = |found: &OsString| found.to_str().is_some_and(|n| n.to_lowercase() == key);
    fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name())
        .find(same)
        .map_or(exact, |found| folder.join(found))
}

/// The IDs of running processes.
pub fn pids() -> Vec<u32> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect()
}

/// A process's executable, with links resolved, if the current user may see it.
pub fn exe(pid: u32) -> Option<PathBuf> {
    fs::read_link(proc_file(pid, "exe")).ok()
}

/// A process's first argument: what it was started as.
pub fn first_arg(pid: u32) -> Option<OsString> {
    let cmdline = fs::read(proc_file(pid, "cmdline")).ok()?;
    let first = cmdline.split(|&b| b == 0).next()?;
    Some(OsString::from_vec(first.to_vec()))
}

/// An environment variable a process was started with, if the current user may see it.
pub fn env_var(pid: u32, name: &str) -> Option<OsString> {
    let environ = fs::read(proc_file(pid, "environ")).ok()?;
    let key = [name.as_bytes(), b"="].concat();
    environ
        .split(|&b| b == 0)
        .find_map(|entry| entry.strip_prefix(key.as_slice()))
        .map(|value| OsStr::from_bytes(value).to_owned())
}

fn proc_file(pid: u32, name: &str) -> PathBuf {
    Path::new("/proc").join(pid.to_string()).join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::process::Command;

    use crate::platform::detach;

    #[test]
    fn sees_this_process() {
        let me = std::process::id();
        assert!(pids().contains(&me));
        assert_eq!(exe(me), std::env::current_exe().ok());
        assert_eq!(first_arg(me), std::env::args_os().next());
        let (name, value) = std::env::vars_os().next().unwrap();
        assert_eq!(env_var(me, name.to_str().unwrap()), Some(value));
        assert_eq!(env_var(me, "LANCET_NO_SUCH_VARIABLE"), None);
    }

    #[test]
    fn detached_programs_lead_their_own_session() {
        // Field 6 of /proc/self/stat is the session ID; the shell's own PID if it leads one.
        let check = r#"read -r _ _ _ _ _ sid _ < /proc/self/stat; [ "$sid" = "$$" ]"#;
        let status = detach(Command::new("sh").args(["-c", check]))
            .status()
            .unwrap();
        assert!(status.success());
    }
}
