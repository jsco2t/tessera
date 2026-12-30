use std::io;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::process::Command;
use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, TerminateJobObject};

/// Runs a suspended Windows child in a job before it can spawn descendants.
pub struct WindowsJob(OwnedHandle);

impl WindowsJob {
    pub fn prepare(command: &mut Command, kill_on_close: bool) -> io::Result<Self> {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;
        // SAFETY: Neither optional argument is required for an unnamed job.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: CreateJobObjectW gave this process ownership of the handle.
        let job = unsafe { OwnedHandle::from_raw_handle(handle) };
        if kill_on_close {
            // SAFETY: This structure consists of numeric limits and counters. Zero disables them.
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: The buffer is the initialized structure for this information class.
            if unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&limits).cast(),
                    std::mem::size_of_val(&limits) as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        command.creation_flags(CREATE_SUSPENDED);
        Ok(Self(job))
    }

    pub fn start(&self, process: BorrowedHandle<'_>) -> io::Result<()> {
        use windows_sys::Win32::System::Threading::GetProcessId;

        // SAFETY: The caller's process handle is borrowed for this call.
        let pid = unsafe { GetProcessId(process.as_raw_handle()) };
        if pid == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: Both handles remain valid throughout this call.
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process.as_raw_handle()) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        resume_initial_thread(pid)
    }

    pub fn terminate(&self) -> io::Result<()> {
        // SAFETY: The owned job handle remains valid until this call returns.
        if unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

fn resume_initial_thread(pid: u32) -> io::Result<()> {
    use windows_sys::Win32::Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessIdOfThread, OpenThread, ResumeThread, THREAD_QUERY_LIMITED_INFORMATION,
        THREAD_SUSPEND_RESUME,
    };

    // The standard process API keeps the process handle but closes the thread
    // handle. CREATE_SUSPENDED prevents the child from executing while we recover it.
    // SAFETY: TH32CS_SNAPTHREAD takes a system-wide thread snapshot and ignores the PID.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Take ownership of the successful snapshot handle.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    // SAFETY: All fields in the entry are C integers. Only dwSize is an input.
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    // SAFETY: The snapshot handle is alive and entry points to a sized buffer.
    let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
    let mut initial_thread = None;
    while found != 0 {
        if entry.th32OwnerProcessID == pid && initial_thread.replace(entry.th32ThreadID).is_some() {
            return Err(io::Error::other("Suspended child has multiple threads"));
        }
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        // SAFETY: As above, the snapshot and output buffer stay valid.
        found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
        return Err(error);
    }
    let tid = initial_thread.ok_or_else(|| io::Error::other("Suspended child has no thread"))?;
    // SAFETY: Open the identified thread with only the rights needed to verify and resume it.
    let thread = unsafe {
        OpenThread(
            THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
            0,
            tid,
        )
    };
    if thread.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenThread returned an owned thread handle.
    let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
    // SAFETY: Verify the thread ID was not reused before resuming the owned thread.
    if unsafe { GetProcessIdOfThread(thread.as_raw_handle()) } != pid {
        return Err(io::Error::other("Suspended child thread changed"));
    }
    // SAFETY: The child is already in its job and the handle permits resuming this thread.
    match unsafe { ResumeThread(thread.as_raw_handle()) } {
        1 => Ok(()),
        u32::MAX => Err(io::Error::last_os_error()),
        _ => Err(io::Error::other("Unexpected child thread suspend count")),
    }
}

#[cfg(test)]
#[test]
fn suspended_process_is_resumed_inside_its_job() {
    use std::os::windows::io::AsHandle;
    use std::process::Stdio;
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;

    let mut command = Command::new("cmd.exe");
    command
        .args(["/d", "/c", "pause"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null());
    let job = WindowsJob::prepare(&mut command, true).unwrap();
    let mut child = command.spawn().unwrap();
    let started = job.start(child.as_handle());
    let mut in_job = 0;
    // SAFETY: The process and job handles are live and in_job is a writable BOOL.
    let queried =
        unsafe { IsProcessInJob(child.as_raw_handle(), job.0.as_raw_handle(), &mut in_job) };
    let _ = job.terminate();
    let _ = child.kill();
    let _ = child.wait();
    started.unwrap();
    assert_ne!(queried, 0);
    assert_ne!(in_job, 0);
}
