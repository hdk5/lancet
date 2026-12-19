//! The Linux APIs lancet uses. The same functions as windows.rs.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, IsTerminal};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rustix::process::{getpid, getsid, setsid};

/// The user's locale from the environment, such as `ja_JP.UTF-8`.
pub fn user_locale() -> Option<String> {
    super::posix_locale(|name| std::env::var(name).ok())
}

/// Bytes the current user may still write on the filesystem holding `dir`, an existing folder.
pub fn free_space(dir: &Path) -> Option<u64> {
    let stat = rustix::fs::statvfs(dir).ok()?;
    // f_bavail leaves out the blocks reserved for root; blocks are f_frsize bytes.
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

/// Makes `command` start in a session of its own, without lancet's terminal or its input and
/// output, so that closing the terminal or pressing Ctrl+C there doesn't affect the program.
pub fn detach(command: &mut Command) -> &mut Command {
    // SAFETY: setsid is async-signal-safe, as code run between fork and exec must be.
    unsafe {
        command.pre_exec(|| setsid().map(drop).map_err(io::Error::from));
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
}

/// Whether lancet runs in a terminal of its own, which closes when lancet exits: as when a file
/// manager or a desktop entry opens a terminal window just for lancet. lancet then leads the
/// terminal's session; started from a shell, the shell does.
pub fn console_is_own() -> bool {
    io::stdin().is_terminal() && getsid(None).is_ok_and(|sid| sid == getpid())
}

/// The process IDs and executables of running processes, as far as the current user may see
/// them. A program run through Wine or Proton shows up as Wine's own executable, so the Linux path
/// of the Windows program it runs is listed for it too.
pub fn running_exes() -> Vec<(u32, PathBuf)> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut exes = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse().ok()) else {
            continue;
        };
        let proc = entry.path();
        if let Ok(exe) = fs::read_link(proc.join("exe")) {
            exes.push((pid, exe));
        }
        if let Some(exe) = wine_exe(&proc) {
            exes.push((pid, exe));
        }
    }
    exes
}

/// The Linux path of the Windows program the process in `proc` (a `/proc/<pid>` folder) runs
/// through Wine. Wine shows it as the process's first argument, such as
/// `Z:\home\deck\Games\Arknights_EN\Arknights.exe`; the drive is a link in the process's Wine
/// prefix (`$WINEPREFIX`, or else `~/.wine`): `dosdevices/z:` links to `/`.
fn wine_exe(proc: &Path) -> Option<PathBuf> {
    let cmdline = fs::read(proc.join("cmdline")).ok()?;
    let first = cmdline.split(|&b| b == 0).next()?;
    let (drive, rest) = windows_path(first)?;
    let environ = fs::read(proc.join("environ")).ok()?;
    let var = |name: &str| {
        let key = [name.as_bytes(), b"="].concat();
        environ
            .split(|&b| b == 0)
            .find_map(|entry| entry.strip_prefix(key.as_slice()))
            .map(|value| PathBuf::from(OsStr::from_bytes(value)))
    };
    let prefix = var("WINEPREFIX").or_else(|| var("HOME").map(|home| home.join(".wine")))?;
    let devices = prefix.join("dosdevices");
    // A relative link, such as c: to ../drive_c, is relative to dosdevices.
    let root = devices.join(fs::read_link(devices.join(format!("{drive}:"))).ok()?);
    let segments = rest.split(|&b| b == b'\\').filter(|s| !s.is_empty());
    Some(segments.fold(root, |path, s| path.join(OsStr::from_bytes(s))))
}

/// The drive letter, in lowercase, and the rest of an absolute Windows path such as `Z:\a\b`.
fn windows_path(path: &[u8]) -> Option<(char, &[u8])> {
    match path {
        [drive, b':', b'\\', rest @ ..] if drive.is_ascii_alphabetic() => {
            Some((drive.to_ascii_lowercase() as char, rest))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::os::unix::fs::symlink;

    use crate::test_util::test_target;

    #[test]
    fn free_space_of_temp() {
        assert!(free_space(&std::env::temp_dir()).is_some_and(|n| n > 0));
        assert_eq!(free_space(Path::new("/no/such/folder")), None);
    }

    #[test]
    fn finds_this_process() {
        let me = std::env::current_exe().unwrap();
        let exes = running_exes();
        assert!(
            exes.iter()
                .any(|(pid, e)| *pid == std::process::id() && *e == me),
            "{me:?} not among {} processes",
            exes.len()
        );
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

    #[test]
    fn windows_paths() {
        assert_eq!(windows_path(b"Z:\\a\\b"), Some(('z', &b"a\\b"[..])));
        assert_eq!(windows_path(b"c:\\"), Some(('c', &b""[..])));
        for not in [&b"/usr/bin/wine"[..], b"Z:", b"Z:/a", b"1:\\a", b""] {
            assert_eq!(windows_path(not), None, "{not:?}");
        }
    }

    #[test]
    fn wine_programs_found_through_their_prefix() {
        // A stand-in for /proc/<pid> of a Wine process, and its prefix.
        let dir = test_target("wine").parent().unwrap().to_path_buf();
        let proc = dir.join("proc");
        let prefix = dir.join("pfx");
        fs::create_dir_all(&proc).unwrap();
        fs::create_dir_all(prefix.join("dosdevices")).unwrap();
        fs::create_dir_all(prefix.join("drive_c")).unwrap();
        symlink("/", prefix.join("dosdevices/z:")).unwrap();
        symlink("../drive_c", prefix.join("dosdevices/c:")).unwrap();
        let environ = format!("A=1\0WINEPREFIX={}\0B=2\0", prefix.display());
        fs::write(proc.join("environ"), environ).unwrap();

        let run = |cmdline: &str| {
            fs::write(proc.join("cmdline"), cmdline).unwrap();
            wine_exe(&proc)
        };
        assert_eq!(
            run("Z:\\home\\deck\\Arknights_EN\\Arknights.exe\0-popupwindow\0"),
            Some(PathBuf::from("/home/deck/Arknights_EN/Arknights.exe"))
        );
        assert_eq!(
            run("C:\\windows\\system32\\services.exe\0"),
            Some(prefix.join("dosdevices/../drive_c/windows/system32/services.exe"))
        );
        // Not a Windows path, or a drive the prefix doesn't have.
        assert_eq!(run("/usr/bin/sleep\0"), None);
        assert_eq!(run("Q:\\x.exe\0"), None);
        // Without WINEPREFIX, ~/.wine.
        fs::write(proc.join("environ"), format!("HOME={}\0", dir.display())).unwrap();
        fs::rename(&prefix, dir.join(".wine")).unwrap();
        assert_eq!(
            run("Z:\\opt\\game.exe\0"),
            Some(PathBuf::from("/opt/game.exe"))
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
