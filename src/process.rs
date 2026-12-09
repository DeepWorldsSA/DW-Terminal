/// Runs a console tool without flashing a console window.
#[cfg(windows)]
pub fn hidden(c: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    c.creation_flags(CREATE_NO_WINDOW)
}

#[cfg(not(windows))]
pub fn hidden(c: &mut std::process::Command) -> &mut std::process::Command {
    c
}

/// curl of the system: System32 on Windows, /usr/bin on macOS.
pub fn curl() -> std::process::Command {
    #[cfg(windows)]
    let exe = std::env::var_os("SystemRoot").map_or(std::path::PathBuf::from("curl.exe"), |r| std::path::PathBuf::from(r).join("System32").join("curl.exe"));
    #[cfg(not(windows))]
    let exe = "/usr/bin/curl";
    let mut c = std::process::Command::new(exe);
    hidden(&mut c);
    c
}

/// Where curl -o writes what must be thrown away.
pub const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// Suspends or resumes every thread of a process. Returns false if no thread was found.
#[cfg(windows)]
pub fn set_suspended(pid: u32, suspend: bool) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, SuspendThread, THREAD_SUSPEND_RESUME};
    let mut touched = false;
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut ok = Thread32First(snapshot, &mut entry) != 0;
        while ok {
            if entry.th32OwnerProcessID == pid {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if !thread.is_null() {
                    if suspend {
                        SuspendThread(thread);
                    } else {
                        ResumeThread(thread);
                    }
                    CloseHandle(thread);
                    touched = true;
                }
            }
            ok = Thread32Next(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    touched
}

/// Stops or continues the process group of a session: the PTY child leads its own group, so its
/// tool subprocesses stop with it. Returns false if the group does not exist.
#[cfg(unix)]
pub fn set_suspended(pid: u32, suspend: bool) -> bool {
    let signal = if suspend { libc::SIGSTOP } else { libc::SIGCONT };
    // SAFETY: plain signal send; a stale pid only makes it fail.
    unsafe { libc::killpg(pid as libc::pid_t, signal) == 0 }
}
