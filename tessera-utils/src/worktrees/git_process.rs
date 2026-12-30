#[cfg(windows)]
use crate::windows_job::WindowsJob;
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
    pub operation: &'static str,
}

impl GitControl<'_> {
    pub fn stop_reason(self) -> Option<String> {
        if self.cancelled.load(Ordering::Acquire) {
            Some(format!("Worktree {} was cancelled.", self.operation))
        } else if Instant::now() >= self.deadline {
            Some(format!("Worktree {} timed out.", self.operation))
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
    if control.is_some() {
        // The child changes directory after spawn, so checkout access cannot
        // stall the parent before it gains control of the Git process.
        command.arg("-C").arg(cwd);
    } else {
        command.current_dir(cwd);
    }
    run_command(command, args, control, true)
}

pub(super) fn query_until(
    cwd: &Path,
    args: &[&str],
    deadline: Instant,
) -> Result<String, GitFailure> {
    query(cwd, args, deadline, true)
}

pub(super) fn server_query_until(
    cwd: &Path,
    args: &[&str],
    deadline: Instant,
) -> Result<String, GitFailure> {
    // The Unix client owns the server's new process group. Keep Git in that
    // group so cancellation also reaches Git if the server cannot poll.
    query(cwd, args, deadline, false)
}

fn query(
    cwd: &Path,
    args: &[&str],
    deadline: Instant,
    separate_group: bool,
) -> Result<String, GitFailure> {
    let mut command = Command::new("git");
    // Let Git enter the checkout after spawn returns. A pre-exec chdir
    // could block the parent before it can control the Git process.
    command.arg("-C").arg(cwd);
    let result = run_command(
        command,
        args,
        Some(GitControl {
            cancelled: &AtomicBool::new(false),
            deadline,
            operation: "validation",
        }),
        separate_group,
    );
    if Instant::now() >= deadline {
        return Err(GitFailure::known("Worktree validation timed out."));
    }
    result
}

fn run_command(
    mut command: Command,
    args: &[&str],
    control: Option<GitControl<'_>>,
    separate_group: bool,
) -> Result<String, GitFailure> {
    command
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .args(args);
    let output = if let Some(control) = control {
        controlled_output_in_group(command, control, separate_group)?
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
        let command = args.first().unwrap_or(&"");
        let stderr = String::from_utf8_lossy(&output.stderr);
        if output.status.code().is_none() {
            return Err(GitFailure::effects_uncertain(format!(
                "Git {command} was interrupted: {}",
                stderr.trim(),
            )));
        }
        return Err(GitFailure::known(format!(
            "Git {command} failed: {}",
            stderr.trim()
        )));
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

#[cfg(all(test, unix))]
fn controlled_output(command: Command, control: GitControl<'_>) -> Result<Output, GitFailure> {
    controlled_output_in_group(command, control, true)
}

fn controlled_output_in_group(
    mut command: Command,
    control: GitControl<'_>,
    separate_group: bool,
) -> Result<Output, GitFailure> {
    // Captured files let the worker poll for cancellation without blocked pipe
    // readers, even if a hook inherited a stream from Git.
    let stdout = tempfile::tempfile().map_err(GitFailure::known)?;
    let stderr = tempfile::tempfile().map_err(GitFailure::known)?;
    command.stdout(stdout.try_clone().map_err(GitFailure::known)?);
    command.stderr(stderr.try_clone().map_err(GitFailure::known)?);

    let tree = ProcessTree::prepare(&mut command, separate_group).map_err(GitFailure::known)?;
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
    #[cfg(unix)]
    separate_group: bool,
    #[cfg(windows)]
    job: WindowsJob,
}

impl ProcessTree {
    fn prepare(_command: &mut Command, _separate_group: bool) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            if _separate_group {
                _command.process_group(0);
            }
        }
        #[cfg(windows)]
        {
            WindowsJob::prepare(_command, true).map(|job| Self { job })
        }
        #[cfg(not(windows))]
        Ok(Self {
            #[cfg(unix)]
            separate_group: _separate_group,
        })
    }

    #[cfg(windows)]
    fn start(&self, child: &Child) -> io::Result<()> {
        use std::os::windows::io::AsHandle;
        self.job.start(child.as_handle())
    }

    fn try_wait(&self, child: &mut Child) -> io::Result<Option<std::process::ExitStatus>> {
        #[cfg(unix)]
        {
            if !self.separate_group {
                return child.try_wait();
            }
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
        if self.separate_group {
            let _ = Self::stop_unix_group(child);
        }
        #[cfg(windows)]
        let _ = self.job.terminate();
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn signal_terminated_git_leaves_effects_uncertain() {
        let mut command = Command::new("sh");
        command.args(["-c", "kill -KILL $$"]);
        let failure = run_command(command, &[], None, true).unwrap_err();
        assert!(!failure.effects_known, "{}", failure.message);
    }

    #[test]
    fn controlled_git_capture_rejects_output_over_its_limit() {
        let mut command = Command::new("sh");
        command.args(["-c", "head -c 4194305 /dev/zero; sleep 1"]);
        let failure = controlled_output(
            command,
            GitControl {
                cancelled: &AtomicBool::new(false),
                deadline: Instant::now() + Duration::from_secs(5),
                operation: "creation",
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
                operation: "creation",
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
