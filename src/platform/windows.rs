//! The Windows APIs lancet uses.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
};

use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Console::{
    GetConsoleProcessList, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};

/// The user's locale name, such as `en-US` or `ja-JP`.
pub fn user_locale() -> Option<String> {
    // LOCALE_NAME_MAX_LENGTH
    let mut buf = [0u16; 85];
    // SAFETY: the buffer and its length match; the call writes at most that many characters.
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    // The length includes the terminating null; 0 means failure.
    let len = usize::try_from(len).ok().filter(|&n| n > 1)?;
    Some(String::from_utf16_lossy(&buf[..len - 1]))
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

/// Makes `command` start without lancet's console or its input and output, so that closing the
/// console window or pressing Ctrl+C there doesn't affect the program.
pub fn detach(command: &mut Command) -> &mut Command {
    // The child inherits every inheritable handle, so it would also keep a pipe lancet writes to
    // open until it exits. lancet's own input and output aren't needed by anything it starts.
    for std_handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: changing a flag of one of our own handles; failures (no such handle) are harmless.
        unsafe { SetHandleInformation(GetStdHandle(std_handle), HANDLE_FLAG_INHERIT, 0) };
    }
    command
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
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
pub fn running_exes() -> Vec<(u32, PathBuf)> {
    let mut exes = Vec::new();
    // SAFETY: plain calls with valid arguments; the entry's dwSize is set as the API requires, and
    // every handle opened here is closed here.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return exes;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            if let Some(exe) = process_exe(entry.th32ProcessID) {
                exes.push((entry.th32ProcessID, exe));
            }
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    exes
}

/// The full path of a process's executable, if the process may be queried.
fn process_exe(pid: u32) -> Option<PathBuf> {
    // SAFETY: the handle is checked and closed; the buffer and its length match.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buf = [0u16; 32768];
        let mut len = buf.len() as u32;
        let ok =
            QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
        CloseHandle(process);
        (ok != 0).then(|| OsString::from_wide(&buf[..len as usize]).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
