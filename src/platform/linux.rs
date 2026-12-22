//! The Linux APIs lancet uses. The same functions as windows.rs.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, IsTerminal};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use rustix::process::{getpid, getsid, setsid};

/// Whether the system runs Windows programs by itself, without Wine or Proton.
pub const RUNS_WINDOWS_PROGRAMS: bool = false;

/// The user's locale from the environment, such as `ja_JP.UTF-8`.
pub fn user_locale() -> Option<String> {
    posix_locale(|name| std::env::var(name).ok())
}

/// The locale as POSIX systems set it: the first non-empty one of `LC_ALL`,
/// `LC_MESSAGES` and `LANG`, read through `var`.
fn posix_locale(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(var)
        .find(|value| !value.is_empty())
}

/// Bytes the current user may still write on the filesystem holding `dir`, an existing folder.
pub fn free_space(dir: &Path) -> Option<u64> {
    let stat = rustix::fs::statvfs(dir).ok()?;
    // f_bavail leaves out the blocks reserved for root; blocks are f_frsize bytes.
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

/// What makes two paths of files the same file: the exact name, case included.
pub fn file_key(path: &str) -> String {
    path.to_owned()
}

/// Opens `path` and locks it with an advisory lock, which other lancet processes respect.
/// `None` if another process holds the lock.
pub fn open_exclusive(path: &Path) -> io::Result<Option<File>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Whether renaming or deleting a file failed because another program holds it open. An open file
/// doesn't stop either here, and no error of theirs goes away by waiting.
pub fn held_open(_: &io::Error) -> bool {
    false
}

/// Does nothing: a read-only file can be deleted and replaced here.
pub fn clear_readonly(_: &Path, _: &Metadata) {}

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

/// Whether starting a program failed because it asks for administrator rights. Only Windows
/// programs do, and only on Windows.
pub fn requires_elevation(_: &io::Error) -> bool {
    false
}

/// Not possible here, and never needed: see [`requires_elevation`].
pub fn start_elevated(_: &OsStr, _: &[OsString], _: &Path) -> io::Result<Option<Process>> {
    Err(ErrorKind::Unsupported.into())
}

/// A program started by [`start_elevated`], so there's never one.
pub enum Process {}

impl Process {
    /// How it exited, if it has.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        match *self {}
    }
}

/// Whether lancet runs in a terminal of its own, which closes when lancet exits: as when a file
/// manager or a desktop entry opens a terminal window just for lancet. lancet then leads the
/// terminal's session; started from a shell, the shell does.
pub fn console_is_own() -> bool {
    io::stdin().is_terminal() && getsid(None).is_ok_and(|sid| sid == getpid())
}

/// The paths by which [`running_exes`] may list what's in the folder `dir`: executables are
/// listed with links resolved, so the folder counts by its resolved path too.
pub(super) fn exe_dirs(dir: PathBuf) -> Vec<PathBuf> {
    let resolved = fs::canonicalize(&dir).ok();
    std::iter::once(dir).chain(resolved).collect()
}

/// Whether `path` is inside `dir`, compared by whole path segments.
pub(super) fn is_inside(path: &Path, dir: &Path) -> bool {
    path.starts_with(dir)
}

/// The process IDs and executables of running processes, as far as the current user may see
/// them. A program run through Wine or Proton shows up as Wine's own executable, so the Linux path
/// of the Windows program it runs is listed for it too.
pub(super) fn running_exes() -> Vec<(u32, PathBuf)> {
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

    #[test]
    fn posix_locale_order() {
        let env = |pairs: &'static [(&str, &str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert_eq!(posix_locale(env(&[])), None);
        assert_eq!(
            posix_locale(env(&[("LANG", "ja_JP.UTF-8")])).as_deref(),
            Some("ja_JP.UTF-8")
        );
        let all = &[
            ("LANG", "en_US.UTF-8"),
            ("LC_MESSAGES", "ko_KR"),
            ("LC_ALL", ""),
        ];
        assert_eq!(posix_locale(env(all)).as_deref(), Some("ko_KR"));
        let all = &[("LANG", "en_US"), ("LC_MESSAGES", "ko_KR"), ("LC_ALL", "C")];
        assert_eq!(posix_locale(env(all)).as_deref(), Some("C"));
    }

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
        let dir = std::env::temp_dir().join(format!("lancet-test-{}-wine", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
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
