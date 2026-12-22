//! The console window or terminal lancet runs in.

/// Whether lancet is the only process using its console: then the window closes when lancet exits,
/// as when lancet.exe is started by double-clicking it.
#[cfg(windows)]
pub fn is_own() -> bool {
    use windows_sys::Win32::System::Console::GetConsoleProcessList;

    let mut pids = [0u32; 2];
    // SAFETY: the buffer and its length match; returns how many processes share the console.
    unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) == 1 }
}

/// Whether lancet runs in a terminal of its own, which closes when lancet exits: as when a file
/// manager or a desktop entry opens a terminal window just for lancet. lancet then leads the
/// terminal's session; started from a shell, the shell does.
#[cfg(unix)]
pub fn is_own() -> bool {
    use std::io::{self, IsTerminal};

    use rustix::process::{getpid, getsid};

    io::stdin().is_terminal() && getsid(None).is_ok_and(|sid| sid == getpid())
}
