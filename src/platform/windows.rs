//! The Windows APIs lancet uses.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, HandleOrInvalid, HandleOrNull, OwnedHandle};
use std::os::windows::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{
    ERROR_ELEVATION_REQUIRED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION, HANDLE_FLAG_INHERIT,
    SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
};

use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
};
use windows_sys::Win32::System::Console::{
    GetConsoleProcessList, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS, GetExitCodeProcess, OpenProcess,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Whether the system runs Windows programs by itself, without Wine or Proton.
pub const RUNS_WINDOWS_PROGRAMS: bool = true;

/// The user's display language, such as `en-US` or `ja-JP`: the language of Windows' menus and
/// messages, not the region format used for dates and numbers.
pub fn user_locale() -> Option<String> {
    let (mut count, mut len) = (0u32, 0u32);
    // SAFETY: a null buffer with a length of 0 asks only for the length needed.
    let ok =
        unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, null_mut(), &mut len) };
    if ok == 0 || len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: the buffer holds the `len` characters the first call asked for.
    let ok = unsafe {
        GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, buf.as_mut_ptr(), &mut len)
    };
    if ok == 0 {
        return None;
    }
    // Null-terminated names, the display language first, then its fallbacks.
    let first = buf.split(|&c| c == 0).next()?;
    (!first.is_empty()).then(|| String::from_utf16_lossy(first))
}

/// Bytes the current user may still write on the drive holding `dir`, an existing folder.
pub fn free_space(dir: &Path) -> Option<u64> {
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: `wide` is null-terminated and outlives the call; the totals we don't need are null,
    // which the API allows.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, null_mut(), null_mut()) };
    (ok != 0).then_some(free)
}

/// Where the file or folder `name` is in `folder`, or would be created. Windows ignores case itself.
pub fn join_name(mut folder: PathBuf, name: &str) -> PathBuf {
    folder.push(name);
    folder
}

/// Opens `path` with no sharing allowed, so no other process can open it while it's open.
/// `None` if another process has it open.
pub fn open_exclusive(path: &Path) -> io::Result<Option<File>> {
    match OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(path)
    {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether opening, renaming or deleting a file failed because another program holds it open, so
/// it can work later: access denied, busy, or a sharing or lock violation.
pub fn held_open(e: &io::Error) -> bool {
    const SHARING: i32 = ERROR_SHARING_VIOLATION as i32;
    const LOCK: i32 = ERROR_LOCK_VIOLATION as i32;
    matches!(
        e.kind(),
        ErrorKind::PermissionDenied | ErrorKind::ResourceBusy
    ) || matches!(e.raw_os_error(), Some(SHARING | LOCK))
}

/// Clears the read-only attribute of the file at `path`, which makes Windows refuse to delete or
/// replace it.
pub fn clear_readonly(path: &Path, meta: &Metadata) {
    let mut permissions = meta.permissions();
    if permissions.readonly() {
        // On Windows this only clears the attribute (the lint is about Unix modes).
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        let _ = fs::set_permissions(path, permissions);
    }
}

/// Makes `command` start without lancet's console or its input and output, so that closing the
/// console window or pressing Ctrl+C there doesn't affect the program.
pub fn detach(command: &mut Command) -> &mut Command {
    // The child inherits every inheritable handle, so it would also keep a pipe lancet writes to
    // open until it exits. lancet's own input and output aren't needed by anything it starts.
    for std_handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: no pointers are passed.
        let handle = unsafe { GetStdHandle(std_handle) };
        // SAFETY: changing a flag of one of our own handles; failures (no such handle) are harmless.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
    command
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
}

/// Whether starting a program failed because its manifest asks for administrator rights, which
/// starting it directly can't give it. The game does: [`start_elevated`] starts such a program.
pub fn requires_elevation(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_ELEVATION_REQUIRED as i32)
}

/// Starts a program that asks for administrator rights as Explorer would: Windows shows its
/// consent prompt, then starts it elevated, in `dir`. The official launcher runs elevated itself
/// and starts the game through the shell. Declining the prompt is an error. The program doesn't
/// share lancet's console, and inherits none of its handles. `None` if it started but Windows
/// gave no handle to watch it by, as when the shell passes the program on.
pub fn start_elevated(
    program: &OsStr,
    args: &[OsString],
    dir: &Path,
) -> io::Result<Option<Process>> {
    let wide = |s: &OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    let file = wide(program);
    let params = wide(&command_line(args));
    let dir = wide(dir.as_os_str());
    // The shell may hand the work to extensions that use COM, so COM must be set up on this
    // thread first. A second call, or one with another mode, is harmless and changes nothing.
    // SAFETY: no reserved pointer; the result needs no matching call before lancet exits.
    unsafe {
        CoInitializeEx(
            null_mut(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpFile: file.as_ptr(),
        lpParameters: params.as_ptr(),
        lpDirectory: dir.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    // SAFETY: `info` is set up as documented, and its strings outlive the call.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: null, or an open handle that is ours to close.
    let process = unsafe { HandleOrNull::from_raw_handle(info.hProcess) };
    Ok(OwnedHandle::try_from(process).ok().map(Process))
}

/// A program started by [`start_elevated`], by its process handle.
#[derive(Debug)]
pub struct Process(OwnedHandle);

impl Process {
    /// How it exited, if it has.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        // SAFETY: a process handle of ours, open until drop; a timeout of 0 doesn't block.
        match unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => {}
            WAIT_TIMEOUT => return Ok(None),
            _ => return Err(io::Error::last_os_error()),
        }
        let mut code = 0;
        // SAFETY: as above; the call writes one u32.
        if unsafe { GetExitCodeProcess(self.0.as_raw_handle(), &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(ExitStatus::from_raw(code)))
    }
}

/// Joins arguments into one command line, quoted so that the program splits them back the way
/// they were, by the rules of the C runtime and `CommandLineToArgvW`.
fn command_line(args: &[OsString]) -> OsString {
    let mut line: Vec<u16> = Vec::new();
    for arg in args {
        if !line.is_empty() {
            line.push(u16::from(b' '));
        }
        let arg: Vec<u16> = arg.encode_wide().collect();
        let special = |c: &u16| b" \t\"".map(u16::from).contains(c);
        if !arg.is_empty() && !arg.iter().any(special) {
            line.extend(arg);
            continue;
        }
        line.push(u16::from(b'"'));
        let backslash = u16::from(b'\\');
        let mut backslashes = 0;
        for c in arg {
            if c == backslash {
                backslashes += 1;
                continue;
            }
            // Backslashes before a quote are doubled, and the quote escaped; others stay.
            let n = if c == u16::from(b'"') {
                backslashes * 2 + 1
            } else {
                backslashes
            };
            line.extend(std::iter::repeat_n(backslash, n));
            line.push(c);
            backslashes = 0;
        }
        // Backslashes before the closing quote are doubled too.
        line.extend(std::iter::repeat_n(backslash, backslashes * 2));
        line.push(u16::from(b'"'));
    }
    OsString::from_wide(&line)
}

/// Whether lancet is the only process using its console: then the window closes when lancet exits,
/// as when lancet.exe is started by double-clicking it.
pub fn console_is_own() -> bool {
    let mut pids = [0u32; 2];
    // SAFETY: the buffer and its length match; returns how many processes share the console.
    unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) == 1 }
}

/// The process IDs and executables of running processes, as far as the current user may see
/// them.
pub(super) fn running_exes() -> Vec<(u32, PathBuf)> {
    let mut exes = Vec::new();
    // SAFETY: no pointers are passed.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    // SAFETY: invalid, or an open handle that is ours to close.
    let snapshot = unsafe { HandleOrInvalid::from_raw_handle(snapshot) };
    let Ok(snapshot) = OwnedHandle::try_from(snapshot) else {
        return exes;
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: the handle is open, and the entry's dwSize is set as the API requires.
    let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) } != 0;
    while more {
        if let Some(exe) = process_exe(entry.th32ProcessID) {
            exes.push((entry.th32ProcessID, exe));
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } != 0;
    }
    exes
}

/// The full path of a process's executable, if the process may be queried.
fn process_exe(pid: u32) -> Option<PathBuf> {
    // SAFETY: no pointers are passed.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    // SAFETY: null, or an open handle that is ours to close.
    let process = unsafe { HandleOrNull::from_raw_handle(process) };
    let process = OwnedHandle::try_from(process).ok()?;
    let mut buf = [0u16; 32768];
    let mut len = buf.len() as u32;
    // SAFETY: the handle is open, and the buffer and its length match.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle(),
            PROCESS_NAME_WIN32,
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    (ok != 0).then(|| OsString::from_wide(&buf[..len as usize]).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines() {
        let line = |args: &[&str]| {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            command_line(&args).into_string().unwrap()
        };
        assert_eq!(line(&[]), "");
        assert_eq!(line(&["-a", "b"]), "-a b");
        assert_eq!(line(&["", "a b", "tab\tx"]), "\"\" \"a b\" \"tab\tx\"");
        assert_eq!(line(&[r"C:\a\b"]), r"C:\a\b");
        assert_eq!(line(&[r"C:\a b\"]), r#""C:\a b\\""#);
        assert_eq!(line(&[r#"say "hi""#]), r#""say \"hi\"""#);
        assert_eq!(line(&[r#"a\"b"#]), r#""a\\\"b""#);
    }

    #[test]
    fn started_through_the_shell() {
        // wscript.exe needs no administrator rights, so the shell starts it without a prompt. A
        // console program would open a window here.
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let wscript = system.join(r"System32\wscript.exe");
        let dir = std::env::temp_dir().join(format!("lancet-test-{}-shell", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("exit.js"), "WScript.Quit(3)").unwrap();
        let args = ["//B", "exit.js"].map(OsString::from);
        let mut process = start_elevated(wscript.as_os_str(), &args, &dir)
            .unwrap()
            .expect("a handle for wscript.exe");
        let started = std::time::Instant::now();
        let status = loop {
            if let Some(status) = process.try_wait().unwrap() {
                break status;
            }
            assert!(started.elapsed().as_secs() < 30, "wscript.exe didn't exit");
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        assert_eq!(status.code(), Some(3));
        fs::remove_dir_all(&dir).unwrap();
        assert!(requires_elevation(&io::Error::from_raw_os_error(740)));
        assert!(!requires_elevation(&io::Error::from_raw_os_error(2)));
    }

    #[test]
    fn a_failed_wait_is_an_error() {
        // A handle that doesn't allow waiting for the process, here this one.
        // SAFETY: no pointers are passed.
        let handle =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, std::process::id()) };
        // SAFETY: null, or an open handle that is ours to close.
        let handle = unsafe { HandleOrNull::from_raw_handle(handle) };
        let handle = OwnedHandle::try_from(handle).unwrap();
        let err = Process(handle).try_wait().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn locale_looks_like_one() {
        let locale = user_locale().unwrap();
        assert!(locale.len() >= 2 && !locale.contains('\0'), "{locale:?}");
    }

    #[test]
    fn free_space_of_temp() {
        assert!(free_space(&std::env::temp_dir()).is_some_and(|n| n > 0));
        assert_eq!(free_space(Path::new("Q:\\no\\such\\folder")), None);
    }

    #[test]
    fn finds_this_process() {
        let me = std::env::current_exe().unwrap();
        let exes = running_exes();
        assert!(
            exes.iter().any(|(pid, e)| *pid == std::process::id()
                && e.as_os_str().eq_ignore_ascii_case(me.as_os_str())),
            "{me:?} not among {} processes",
            exes.len()
        );
    }
}
