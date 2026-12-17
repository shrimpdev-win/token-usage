//! Keep the smoke app and its descendants inside a job owned by this supervisor.
#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use std::io::{self, Error};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::{self, Command, Stdio};
    use windows_sys::Win32::System::JobObjects::*;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut args = std::env::args_os().skip(1);
    let app = args
        .next()
        .ok_or_else(|| Error::other("missing smoke executable"))?;
    // The job handle is private to this process. Children inherit job membership.
    let _job = unsafe {
        let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if handle.is_null() {
            return Err(Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(handle);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(job.as_raw_handle(), GetCurrentProcess()) == 0
        {
            return Err(Error::last_os_error());
        }
        // Keep the only handle until process exit, even when the app terminates first.
        job
    };
    // Node owns the sole writer. Forced runner termination also closes this pipe.
    std::thread::spawn(|| {
        let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
        process::exit(0);
    });
    let status = Command::new(app).args(args).stdin(Stdio::null()).status()?;
    process::exit(status.code().unwrap_or(1));
}

#[cfg(not(windows))]
fn main() {
    panic!("desktop smoke requires Windows");
}
