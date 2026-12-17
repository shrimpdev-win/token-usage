//! Bounded, hidden child processes. Windows jobs own the entire spawned process tree.
use std::{
    io::Read,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq)]
pub enum RunError {
    Unavailable,
    Timeout,
    Failed,
    Output,
}

const MAX_OUTPUT: u64 = 1024 * 1024;

struct OwnedChild {
    child: Child,
    #[cfg(windows)]
    job: windows_sys::Win32::Foundation::HANDLE,
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.job.is_null() {
            unsafe {
                windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job, 1);
                windows_sys::Win32::Foundation::CloseHandle(self.job);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// std::process closes the primary thread handle. A freshly created suspended
/// process has one suspended initial thread; find it by thread enumeration.
#[cfg(windows)]
fn resume_initial_thread(pid: u32) -> Result<(), RunError> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::*,
            Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME},
        },
    };
    unsafe {
        let raw = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if raw == INVALID_HANDLE_VALUE {
            return Err(RunError::Failed);
        }
        let snapshot = OwnedHandle::from_raw_handle(raw);
        const MIN_THREAD_ENTRY_SIZE: u32 =
            (std::mem::offset_of!(THREADENTRY32, th32OwnerProcessID) + std::mem::size_of::<u32>()) as u32;
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut ok = Thread32First(snapshot.as_raw_handle(), &mut entry);
        let mut tids = Vec::new();
        while ok != 0 {
            if entry.dwSize >= MIN_THREAD_ENTRY_SIZE && entry.th32OwnerProcessID == pid {
                tids.push(entry.th32ThreadID);
            }
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            ok = Thread32Next(snapshot.as_raw_handle(), &mut entry);
        }
        if GetLastError() != ERROR_NO_MORE_FILES {
            return Err(RunError::Failed);
        }
        // Security software may add threads or elevate the initial suspend count (>1).
        // Resume suspended threads until they run (capped to avoid infinite loops).
        let mut resumed = false;
        for tid in tids {
            let raw = OpenThread(THREAD_SUSPEND_RESUME, 0, tid);
            if raw.is_null() {
                continue;
            }
            let thread = OwnedHandle::from_raw_handle(raw);
            for _ in 0..16 {
                let prev = ResumeThread(thread.as_raw_handle());
                if prev == u32::MAX || prev == 0 {
                    break;
                }
                resumed = true;
                if prev == 1 {
                    break;
                }
            }
        }
        if !resumed {
            return Err(RunError::Failed);
        }
    }
    Ok(())
}

#[cfg(windows)]
fn wait_until(
    handles: &[windows_sys::Win32::Foundation::HANDLE],
    deadline: Instant,
) -> Result<usize, RunError> {
    use windows_sys::Win32::{
        Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::WaitForMultipleObjects,
    };
    let wait_ms = deadline
        .saturating_duration_since(Instant::now())
        .as_nanos()
        .div_ceil(1_000_000)
        .min(u128::from(u32::MAX - 1)) as u32;
    let result = unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, wait_ms) };
    if result == WAIT_TIMEOUT {
        return Err(RunError::Timeout);
    }
    let index = result.wrapping_sub(WAIT_OBJECT_0) as usize;
    if index < handles.len() {
        Ok(index)
    } else {
        Err(RunError::Failed)
    }
}

pub fn run(
    executable: &Path,
    args: &[&str],
    directory: &Path,
    timeout: Duration,
) -> Result<String, RunError> {
    if timeout.is_zero() {
        return Err(RunError::Timeout);
    }
    let deadline = Instant::now() + timeout;
    let mut command = Command::new(executable);
    command
        .args(args)
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
        // Stable Command cannot pass PROC_THREAD_ATTRIBUTE_JOB_LIST. A forced parent
        // exit between spawn and assignment can leave a suspended, unowned child.
        command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }
    let child = command.spawn().map_err(|_| RunError::Unavailable)?;
    let mut owned = OwnedChild {
        child,
        #[cfg(windows)]
        job: std::ptr::null_mut(),
    };
    #[cfg(windows)]
    unsafe {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        owned.job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if owned.job.is_null() {
            return Err(RunError::Failed);
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            owned.job,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&info) as u32,
        ) == 0
            || AssignProcessToJobObject(owned.job, owned.child.as_raw_handle()) == 0
        {
            return Err(RunError::Failed);
        }
        resume_initial_thread(owned.child.id())?;
    }
    let stdout = owned.child.stdout.take().ok_or(RunError::Output)?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout
            .take(MAX_OUTPUT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| RunError::Output)?;
        if bytes.len() as u64 > MAX_OUTPUT {
            return Err(RunError::Output);
        }
        String::from_utf8(bytes).map_err(|_| RunError::Output)
    });
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        let pipe = reader.as_raw_handle();
        let root = owned.child.as_raw_handle();
        if wait_until(&[pipe, root], deadline)? == 1 {
            if !owned.child.wait().map_err(|_| RunError::Failed)?.success() {
                return Err(RunError::Failed);
            }
            wait_until(&[pipe], deadline)?;
        }
    }
    #[cfg(not(windows))]
    while !reader.is_finished() {
        if owned
            .child
            .try_wait()
            .map_err(|_| RunError::Failed)?
            .is_some_and(|status| !status.success())
        {
            return Err(RunError::Failed);
        }
        if Instant::now() >= deadline {
            return Err(RunError::Timeout);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = reader.join().map_err(|_| RunError::Output)??;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        wait_until(&[owned.child.as_raw_handle()], deadline)?;
    }
    #[cfg(not(windows))]
    while owned.child.try_wait().map_err(|_| RunError::Failed)?.is_none() {
        if Instant::now() >= deadline {
            return Err(RunError::Timeout);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if owned.child.wait().map_err(|_| RunError::Failed)?.success() {
        Ok(output)
    } else {
        Err(RunError::Failed)
    }
}

/// Check if any executable with one of the given names (case-insensitive) is currently running.
#[cfg(windows)]
pub fn is_any_running(names: &[&str]) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
        },
    };
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        let mut ok = Process32FirstW(snap, &mut entry) != 0;
        while ok {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if names.iter().any(|n| exe.eq_ignore_ascii_case(n)) {
                found = true;
                break;
            }
            ok = Process32NextW(snap, &mut entry) != 0;
        }
        CloseHandle(snap);
        found
    }
}

#[cfg(not(windows))]
pub fn is_any_running(_names: &[&str]) -> bool {
    false
}
