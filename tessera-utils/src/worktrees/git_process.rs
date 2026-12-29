use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const CAPTURE_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) struct GitControl<'a> {
    pub cancelled: &'a AtomicBool,
    pub deadline: Instant,
}

impl GitControl<'_> {
    pub fn stop_reason(self) -> Option<&'static str> {
        if self.cancelled.load(Ordering::Acquire) {
            Some("Worktree creation was cancelled.")
        } else if Instant::now() >= self.deadline {
            Some("Worktree creation timed out.")
        } else {
            None
        }
    }
}

pub(super) struct GitFailure {
    pub message: String,
    pub effects_known: bool,
}

impl GitFailure {
    fn known(message: impl ToString) -> Self {
        Self {
            message: message.to_string(),
            effects_known: true,
        }
    }

    fn effects_uncertain(message: impl std::fmt::Display) -> Self {
        Self {
            message: format!("{message} Inspect the Git worktree before recovering custody."),
            effects_known: false,
        }
    }
}

pub(super) fn run(
    cwd: &Path,
    args: &[&str],
    control: Option<GitControl<'_>>,
) -> Result<String, GitFailure> {
    let mut command = Command::new("git");
    command
        .current_dir(cwd)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .args(args);
    let output = if let Some(control) = control {
        controlled_output(command, control)?
    } else {
        let child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                GitFailure::known(format!("Cannot run Git: {e}. Install Git and try again."))
            })?;
        child
            .wait_with_output()
            .map_err(GitFailure::effects_uncertain)?
    };
    if !output.status.success() {
        return Err(GitFailure {
            message: format!(
                "Git {} failed: {}",
                args.first().unwrap_or(&""),
                String::from_utf8_lossy(&output.stderr).trim()
            ),
            effects_known: true,
        });
    }
    String::from_utf8(output.stdout)
        .map(|mut stdout| {
            // Whitespace other than Git's trailing newline can be part of a path.
            if stdout.ends_with('\n') {
                stdout.pop();
                #[cfg(windows)]
                if stdout.ends_with('\r') {
                    stdout.pop();
                }
            }
            stdout
        })
        .map_err(GitFailure::known)
}

fn controlled_output(mut command: Command, control: GitControl<'_>) -> Result<Output, GitFailure> {
    // Captured files let the worker poll for cancellation without blocked pipe
    // readers, even if a hook inherited a stream from Git.
    let stdout = tempfile::tempfile().map_err(GitFailure::known)?;
    let stderr = tempfile::tempfile().map_err(GitFailure::known)?;
    command.stdout(stdout.try_clone().map_err(GitFailure::known)?);
    command.stderr(stderr.try_clone().map_err(GitFailure::known)?);

    let tree = ProcessTree::prepare(&mut command).map_err(GitFailure::known)?;
    if let Some(reason) = control.stop_reason() {
        return Err(GitFailure::known(reason));
    }
    let mut child = command.spawn().map_err(|e| {
        GitFailure::known(format!("Cannot run Git: {e}. Install Git and try again."))
    })?;
    #[cfg(windows)]
    if let Err(error) = tree.start(&child) {
        tree.stop(&mut child);
        return Err(GitFailure::effects_uncertain(error));
    }

    let status = loop {
        match tree.try_wait(&mut child) {
            Ok(Some(status)) => break status,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                tree.stop(&mut child);
                return Err(GitFailure::effects_uncertain(error));
            },
            Ok(None) => {},
        }
        if let Some(reason) = control.stop_reason() {
            tree.stop(&mut child);
            // Stopping Git does not tell us how far a checkout or its hook got.
            return Err(GitFailure::effects_uncertain(reason));
        }
        let capture_status = stdout
            .metadata()
            .and_then(|out| stderr.metadata().map(|err| out.len().max(err.len())));
        match capture_status {
            Ok(length) if length <= CAPTURE_LIMIT => {},
            Ok(_) => {
                tree.stop(&mut child);
                return Err(GitFailure::effects_uncertain(capture_limit_error()));
            },
            Err(error) => {
                tree.stop(&mut child);
                return Err(GitFailure::effects_uncertain(error));
            },
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // On Windows, dropping the job also stops any lingering descendants.
    #[cfg(windows)]
    drop(tree);

    let (stdout, stdout_truncated) =
        read_captured_output(stdout).map_err(GitFailure::effects_uncertain)?;
    if stdout_truncated {
        // Git queries use stdout as data, including file paths.
        return Err(GitFailure::effects_uncertain(capture_limit_error()));
    }
    let (mut stderr, stderr_truncated) =
        read_captured_output(stderr).map_err(GitFailure::effects_uncertain)?;
    if stderr_truncated {
        stderr.extend_from_slice(b"\n[Git diagnostics truncated]");
    }
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn capture_limit_error() -> io::Error {
    io::Error::other("Git output exceeded the worktree checkout capture limit.")
}

fn read_captured_output(mut file: std::fs::File) -> io::Result<(Vec<u8>, bool)> {
    // Read a snapshot of the output. A detached hook that inherited the file
    // must not make the reader chase new output after Git exits.
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(0))?;
    let mut output = Vec::new();
    file.take(length.min(CAPTURE_LIMIT))
        .read_to_end(&mut output)?;
    Ok((output, length > CAPTURE_LIMIT))
}

struct ProcessTree {
    #[cfg(windows)]
    job: std::os::windows::io::OwnedHandle,
}

impl ProcessTree {
    fn prepare(_command: &mut Command) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            _command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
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
            _command.creation_flags(CREATE_SUSPENDED);
            Ok(Self { job })
        }
        #[cfg(not(windows))]
        Ok(Self {})
    }

    #[cfg(windows)]
    fn start(&self, child: &Child) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        // SAFETY: Both handles are owned and alive throughout this call.
        if unsafe { AssignProcessToJobObject(self.job.as_raw_handle(), child.as_raw_handle()) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        resume_initial_thread(child.id())
    }

    fn try_wait(&self, child: &mut Child) -> io::Result<Option<std::process::ExitStatus>> {
        #[cfg(unix)]
        {
            // Observe exit without reaping so the leader still reserves the
            // group ID while we stop lingering children of the Git hook.
            // SAFETY: siginfo is a writable output buffer for waitid. A zero
            // signal also represents no event on systems that leave it untouched.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let result = unsafe {
                libc::waitid(
                    libc::P_PID,
                    child.id() as libc::id_t,
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if result == -1 {
                return Err(io::Error::last_os_error());
            }
            if info.si_signo == 0 {
                return Ok(None);
            }
            Self::stop_unix_group(child)?;
            child.wait().map(Some)
        }
        #[cfg(not(unix))]
        child.try_wait()
    }

    #[cfg(unix)]
    fn stop_unix_group(child: &Child) -> io::Result<()> {
        // SAFETY: The unreaped child still owns the newly created group ID.
        if unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) } == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        Ok(())
    }

    fn stop(&self, child: &mut Child) {
        #[cfg(unix)]
        let _ = Self::stop_unix_group(child);
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::JobObjects::TerminateJobObject;
            // SAFETY: The owned job handle remains valid until this call returns.
            unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) };
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(windows)]
fn resume_initial_thread(pid: u32) -> io::Result<()> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessIdOfThread, OpenThread, ResumeThread, THREAD_QUERY_LIMITED_INFORMATION,
        THREAD_SUSPEND_RESUME,
    };

    // The standard process API keeps the process handle but closes the thread
    // handle. CREATE_SUSPENDED prevents Git from executing while we recover it.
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
            return Err(io::Error::other("Suspended Git has multiple threads"));
        }
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        // SAFETY: As above, the snapshot and output buffer stay valid.
        found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
        return Err(error);
    }
    let tid = initial_thread.ok_or_else(|| io::Error::other("Suspended Git has no thread"))?;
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
        return Err(io::Error::other("Suspended Git thread changed"));
    }
    // SAFETY: Git is already in its job and the handle permits resuming this thread.
    match unsafe { ResumeThread(thread.as_raw_handle()) } {
        1 => Ok(()),
        u32::MAX => Err(io::Error::last_os_error()),
        _ => Err(io::Error::other("Unexpected Git thread suspend count")),
    }
}

#[cfg(all(test, windows))]
#[test]
fn suspended_process_is_resumed_inside_its_job() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;

    let mut command = Command::new("cmd.exe");
    command
        .args(["/d", "/c", "pause"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null());
    let tree = ProcessTree::prepare(&mut command).unwrap();
    let mut child = command.spawn().unwrap();
    let started = tree.start(&child);
    let mut in_job = 0;
    // SAFETY: The process and job handles are live and in_job is a writable BOOL.
    let queried =
        unsafe { IsProcessInJob(child.as_raw_handle(), tree.job.as_raw_handle(), &mut in_job) };
    tree.stop(&mut child);
    started.unwrap();
    assert_ne!(queried, 0);
    assert_ne!(in_job, 0);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn controlled_git_capture_rejects_output_over_its_limit() {
        let mut command = Command::new("sh");
        command.args(["-c", "head -c 4194305 /dev/zero; sleep 1"]);
        let failure = controlled_output(
            command,
            GitControl {
                cancelled: &AtomicBool::new(false),
                deadline: Instant::now() + Duration::from_secs(5),
            },
        )
        .unwrap_err();
        assert!(failure.message.contains("Git output exceeded"));
        assert!(!failure.effects_known);
    }

    #[test]
    fn checkout_does_not_leave_background_hook_in_process_group() {
        let repo = tempfile::tempdir().unwrap();
        let cwd = repo.path();
        run(cwd, &["init", "-q"], None).unwrap_or_else(|e| panic!("{}", e.message));
        run(
            cwd,
            &[
                "-c",
                "user.name=Tessera test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgSign=false",
                "commit",
                "--allow-empty",
                "-qm",
                "initial",
            ],
            None,
        )
        .unwrap_or_else(|e| panic!("{}", e.message));
        let post_checkout = cwd.join(".git/hooks/post-checkout");
        // The child stays in Git's process group and only writes after the caller
        // returns. Its own deadline keeps the test fixture bounded on failure.
        fs::write(
            &post_checkout,
            "#!/bin/sh\n(i=0; while [ \"$i\" -lt 40 ]; do\n  if [ -f ../release ]; then touch ../late-write; exit; fi\n  i=$((i+1)); sleep 0.05\ndone) &\n",
        )
        .unwrap();
        fs::set_permissions(&post_checkout, fs::Permissions::from_mode(0o700)).unwrap();

        run(
            cwd,
            &["worktree", "add", "-qb", "task", "checkout"],
            Some(GitControl {
                cancelled: &AtomicBool::new(false),
                deadline: Instant::now() + Duration::from_secs(5),
            }),
        )
        .unwrap_or_else(|e| panic!("{}", e.message));

        fs::write(cwd.join("release"), "").unwrap();
        let observe_until = Instant::now() + Duration::from_millis(250);
        while Instant::now() < observe_until {
            assert!(!cwd.join("late-write").exists(), "hook survived checkout");
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}
