use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tessera_utils::{
    channels::SenderWithContext,
    data::{CopyDestination, Event},
};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    process::Command,
    sync::{mpsc, oneshot},
};

use crate::global_async_runtime::get_tokio_runtime;
use crate::plugins::PluginInstruction;

const COPY_NOTICE_WINDOW: Duration = Duration::from_secs(2);
const COPY_DELIVERY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PENDING_CLIPBOARD_COMMANDS: usize = 50;

#[derive(Debug)]
pub(crate) struct PendingClipboardCopy {
    pub deadline: Instant,
    pub completion: oneshot::Receiver<()>,
}

/// All tabs in a session share the same command delivery order.
#[derive(Debug, Clone, Default)]
pub(crate) struct ClipboardCommandQueue(Arc<OnceLock<mpsc::Sender<ClipboardJob>>>);

impl ClipboardCommandQueue {
    fn send(&self, job: ClipboardJob) -> Result<()> {
        let sender = self.0.get_or_init(|| {
            let (sender, mut receiver) =
                mpsc::channel::<ClipboardJob>(MAX_PENDING_CLIPBOARD_COMMANDS);
            get_tokio_runtime().spawn(async move {
                while let Some(job) = receiver.recv().await {
                    job.deliver().await;
                }
            });
            sender
        });
        sender
            .try_send(job)
            .map_err(|error| anyhow::anyhow!("could not queue clipboard command: {error}"))
    }
}

pub struct CopyCommand {
    command: String,
    args: Vec<String>,
    queue: ClipboardCommandQueue,
}

impl CopyCommand {
    pub fn new(command: String, queue: ClipboardCommandQueue) -> Self {
        let mut command_with_args = command.split(' ').map(String::from);

        Self {
            command: command_with_args.next().expect("missing command"),
            args: command_with_args.collect(),
            queue,
        }
    }
    pub fn set(
        &self,
        value: String,
        to_plugin: Option<SenderWithContext<PluginInstruction>>,
    ) -> Result<PendingClipboardCopy> {
        let deadline = Instant::now() + COPY_NOTICE_WINDOW;
        let mut command = Command::new(&self.command);
        command.args(&self.args).stdin(Stdio::piped());
        #[cfg(unix)]
        command.process_group(0);
        let (completed, completion) = oneshot::channel();
        self.queue.send(ClipboardJob {
            command,
            value,
            to_plugin,
            completed,
        })?;
        Ok(PendingClipboardCopy {
            deadline,
            completion,
        })
    }
}

struct ClipboardJob {
    command: Command,
    value: String,
    to_plugin: Option<SenderWithContext<PluginInstruction>>,
    completed: oneshot::Sender<()>,
}

impl ClipboardJob {
    async fn deliver(mut self) {
        // A managed server uses stdout for its startup reply. The client
        // closes that pipe, so helpers must not inherit it.
        self.command.stdout(Stdio::null());
        #[cfg(windows)]
        let job =
            match tessera_utils::windows_job::WindowsJob::prepare(self.command.as_std_mut(), false)
            {
                Ok(job) => job,
                Err(error) => {
                    self.report_write(
                        Err(error).context("could not prepare clipboard command job"),
                    );
                    return;
                },
            };
        let mut child = match self.command.spawn() {
            Ok(child) => child,
            Err(error) => {
                self.report_write(Err(error).context("could not start clipboard command"));
                return;
            },
        };
        #[cfg(windows)]
        {
            let startup = child
                .raw_handle()
                .ok_or_else(|| std::io::Error::other("clipboard command process was unavailable"))
                .and_then(|handle| {
                    // SAFETY: The child owns the process handle throughout job startup.
                    let process =
                        unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(handle) };
                    job.start(process)
                });
            if let Err(error) = startup {
                let _ = child.kill().await;
                self.report_write(Err(error).context("could not start clipboard command job"));
                return;
            }
        }
        let written = match child.stdin.take() {
            Some(mut stdin) => match tokio::time::timeout(
                COPY_DELIVERY_TIMEOUT,
                write_selection(&mut stdin, self.value.as_bytes()),
            )
            .await
            {
                Ok(result) => result.context("could not write to clipboard command stdin"),
                Err(_) => {
                    // Cancel the helper before closing stdin so it cannot commit an
                    // incomplete selection on EOF.
                    #[cfg(unix)]
                    if let Some(pid) = child.id() {
                        use nix::sys::signal::{killpg, Signal};
                        use nix::unistd::Pid;
                        // The unreaped child still reserves its process group ID.
                        if let Err(error) = killpg(Pid::from_raw(pid as i32), Signal::SIGKILL) {
                            if error != nix::errno::Errno::ESRCH {
                                log::error!(
                                    "Could not stop timed-out clipboard command group: {error}"
                                );
                            }
                        }
                    }
                    #[cfg(windows)]
                    if let Err(error) = job.terminate() {
                        log::error!("Could not stop timed-out clipboard command job: {error}");
                    }
                    if let Err(error) = child.start_kill() {
                        log::error!("Could not stop timed-out clipboard command: {error}");
                    }
                    Err(anyhow::anyhow!(
                        "timed out writing to clipboard command stdin"
                    ))
                },
            },
            None => Err(anyhow::anyhow!("clipboard command stdin was unavailable")),
        };
        let delivered = written.is_ok();
        self.report_write(written);
        let completed = self.completed;
        // Delivery is ordered, but waiting for a clipboard owner to exit must
        // not hold up later writes. Reap even after a failed write, and keep
        // the helper alive when the Screen drops its completion receiver.
        tokio::spawn(async move {
            match child.wait().await {
                Ok(status) if delivered && status.success() => {
                    let _ = completed.send(());
                },
                Ok(_) => {},
                Err(error) => log::error!("Clipboard failure: {error}"),
            }
        });
    }

    fn report_write(&self, result: Result<()>) {
        let event = match result {
            Ok(()) => Event::CopyToClipboard(CopyDestination::Command),
            Err(error) => {
                log::error!("Clipboard failure: {error:#}");
                Event::SystemClipboardFailure
            },
        };
        if let Some(to_plugin) = &self.to_plugin {
            let _ = to_plugin.send(PluginInstruction::Update(vec![(None, None, event)]));
        }
    }
}

async fn write_selection(mut stdin: impl AsyncWrite + Unpin, value: &[u8]) -> std::io::Result<()> {
    stdin.write_all(value).await?;
    // Windows child pipes may have an OS write in progress after write_all.
    stdin.flush().await
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use nix::errno::Errno;
    use nix::sys::signal::kill;
    use nix::sys::stat::Mode;
    use nix::sys::wait::{waitpid, WaitPidFlag};
    use nix::unistd::{mkfifo, Pid};
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;
    use std::time::{Duration, Instant};

    const WAIT_FOR_GATE: &str = r#"
wait_for_gate() {
    step=0
    while ! test -e "$1"; do
        step=$((step + 1))
        test "$step" -lt 300 || exit 1
        sleep 0.05
    done
}
"#;

    fn helper(path: &Path, name: &str, script: &str, queue: ClipboardCommandQueue) -> CopyCommand {
        let file = path.join(name);
        std::fs::write(
            &file,
            format!("cd \"$1\" || exit 1\n{WAIT_FOR_GATE}\n{script}"),
        )
        .unwrap();
        // Running through sh avoids concurrent fork/exec on the test script.
        CopyCommand::new(format!("sh {} {}", file.display(), path.display()), queue)
    }

    fn wait_for(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(
                Instant::now() < deadline,
                "clipboard helper did not advance"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn helper_pid(path: &Path) -> Pid {
        let mut pid = None;
        wait_for(|| {
            pid = std::fs::read_to_string(path)
                .ok()
                .and_then(|value| value.trim().parse().ok());
            pid.is_some()
        });
        Pid::from_raw(pid.unwrap())
    }

    fn wait_for_completion(pending: PendingClipboardCopy) -> bool {
        get_tokio_runtime().block_on(async {
            tokio::time::timeout(Duration::from_secs(5), pending.completion)
                .await
                .expect("clipboard child was not reaped")
                .is_ok()
        })
    }

    #[test]
    fn clipboard_delivery_reports_an_error_from_flushing_buffered_stdin() {
        get_tokio_runtime().block_on(async {
            let (writer, reader) = tokio::io::duplex(64);
            drop(reader);
            // Windows child pipes can likewise accept bytes before the
            // underlying write has completed.
            let writer = tokio::io::BufWriter::new(writer);
            let error = write_selection(writer, b"copied text").await.unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
        });
    }

    #[test]
    fn a_clipboard_helper_can_write_stdout_after_server_readiness_is_consumed() {
        let dir = tempfile::tempdir().unwrap();
        let received = dir.path().join("received");
        let (reader, writer) = nix::unistd::pipe().unwrap();
        drop(reader);
        let mut command = Command::new("tee");
        command
            .arg(&received)
            .stdin(Stdio::piped())
            .stdout(Stdio::from(writer));
        let (completed, completion) = oneshot::channel();
        get_tokio_runtime().block_on(
            ClipboardJob {
                command,
                value: "clipboard text".into(),
                to_plugin: None,
                completed,
            }
            .deliver(),
        );
        assert!(wait_for_completion(PendingClipboardCopy {
            deadline: Instant::now() + COPY_NOTICE_WINDOW,
            completion,
        }));
        assert_eq!(std::fs::read_to_string(received).unwrap(), "clipboard text");
    }

    #[test]
    fn a_blocked_clipboard_command_does_not_allow_unbounded_queue_admission() {
        let dir = tempfile::tempdir().unwrap();
        let queue = ClipboardCommandQueue::default();
        let blocked = helper(
            dir.path(),
            "waiting-helper",
            r#"
printf '%s\n' "$$" > pid
wait_for_gate read-gate
cat >/dev/null
"#,
            queue.clone(),
        );
        let blocked = blocked.set("x".repeat(100_000), None).unwrap();
        helper_pid(&dir.path().join("pid"));

        let queued = CopyCommand::new("true".to_owned(), queue);
        let accepted: Vec<_> = (0..MAX_PENDING_CLIPBOARD_COMMANDS)
            .map(|_| queued.set(String::new(), None).unwrap())
            .collect();
        let overflow = queued.set(String::new(), None);
        let last_deadline = accepted.last().unwrap().deadline;
        std::thread::sleep(last_deadline.saturating_duration_since(Instant::now()));
        std::fs::write(dir.path().join("read-gate"), []).unwrap();
        assert!(wait_for_completion(blocked));
        assert!(accepted.into_iter().all(wait_for_completion));
        assert!(overflow.is_err(), "queued a job beyond the admission limit");
    }

    #[test]
    fn a_clipboard_command_that_never_reads_does_not_block_later_copies() {
        let dir = tempfile::tempdir().unwrap();
        let queue = ClipboardCommandQueue::default();
        let reader_lifetime = dir.path().join("reader-lifetime");
        mkfifo(&reader_lifetime, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        let mut reader_lifetime = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(reader_lifetime)
            .unwrap();
        std::fs::write(
            dir.path().join("blocked-reader"),
            format!(
                r#"{WAIT_FOR_GATE}
exec 3> reader-lifetime
touch reader-ready
wait_for_gate read-gate
cat >/dev/null
"#
            ),
        )
        .unwrap();
        let blocked = helper(
            dir.path(),
            "blocked-helper",
            r#"
printf '%s\n' "$$" > pid
sh blocked-reader
:
"#,
            queue.clone(),
        )
        .set("x".repeat(1_000_000), None)
        .unwrap();
        let pid = helper_pid(&dir.path().join("pid"));
        wait_for(|| dir.path().join("reader-ready").exists());
        let next = helper(dir.path(), "working-helper", "cat > received", queue)
            .set("next selection".to_owned(), None)
            .unwrap();

        let (blocked_result, next_result) = get_tokio_runtime().block_on(async {
            let timeout = Duration::from_secs(8);
            let blocked = tokio::time::timeout(timeout, blocked.completion);
            let next = tokio::time::timeout(timeout, next.completion);
            tokio::join!(blocked, next)
        });
        let until = Instant::now() + Duration::from_secs(1);
        let reader_stopped = loop {
            if matches!(reader_lifetime.read(&mut [0; 1]), Ok(0)) {
                break true;
            }
            if Instant::now() >= until {
                break false;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        // Release any surviving helper so a failing run cleans up its fixture.
        std::fs::write(dir.path().join("read-gate"), []).unwrap();
        assert!(matches!(blocked_result, Ok(Err(_))));
        assert!(matches!(next_result, Ok(Ok(()))));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("received")).unwrap(),
            "next selection"
        );
        assert_eq!(kill(pid, None), Err(Errno::ESRCH));
        assert!(
            reader_stopped,
            "timed-out clipboard subprocess kept running"
        );
    }

    #[test]
    fn clipboard_writes_keep_order_without_waiting_for_the_previous_owner_to_exit() {
        let dir = tempfile::tempdir().unwrap();
        let queue = ClipboardCommandQueue::default();
        let first = helper(
            dir.path(),
            "first-helper",
            r#"
printf '%s\n' "$$" > first-pid
wait_for_gate read-gate
cat > first-data || exit 1
wait_for_gate owner-gate
"#,
            queue.clone(),
        );
        let second = helper(dir.path(), "second-helper", "cat > second-data", queue);
        let selection = "x".repeat(100_000);
        let (plugin_sender, plugin_events) = tessera_utils::channels::unbounded();
        let first_completion = first
            .set(
                selection.clone(),
                Some(SenderWithContext::new(plugin_sender)),
            )
            .unwrap();
        let first_pid = helper_pid(&dir.path().join("first-pid"));
        let second_completion = second.set("second copy".to_owned(), None).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(!dir.path().join("second-data").exists());

        // Losing the notice receiver leaves the helper's ownership intact.
        drop(first_completion);
        std::fs::write(dir.path().join("read-gate"), []).unwrap();
        let (instruction, _) = plugin_events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(
            instruction,
            PluginInstruction::Update(events)
                if matches!(events.as_slice(), [(None, None, Event::CopyToClipboard(CopyDestination::Command))])
        ));
        assert!(wait_for_completion(second_completion));
        assert_eq!(
            std::fs::read(dir.path().join("first-data")).unwrap(),
            selection.as_bytes()
        );
        assert_eq!(
            std::fs::read(dir.path().join("second-data")).unwrap(),
            b"second copy"
        );
        assert!(kill(first_pid, None).is_ok(), "clipboard owner was killed");
        std::fs::write(dir.path().join("owner-gate"), []).unwrap();
        wait_for(|| kill(first_pid, None) == Err(Errno::ESRCH));
    }

    #[test]
    fn a_clipboard_command_is_reaped_even_if_its_stdin_write_fails() {
        let dir = tempfile::tempdir().unwrap();
        let command = helper(
            dir.path(),
            "broken-pipe-helper",
            r#"
exec 0<&-
printf '%s\n' "$$" > pid
wait_for_gate exit-gate
"#,
            ClipboardCommandQueue::default(),
        );
        let (plugin_sender, plugin_events) = tessera_utils::channels::unbounded();
        let pending = command
            .set(
                "x".repeat(100_000),
                Some(SenderWithContext::new(plugin_sender)),
            )
            .unwrap();
        let pid = helper_pid(&dir.path().join("pid"));
        let (instruction, _) = plugin_events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(
            instruction,
            PluginInstruction::Update(events)
                if matches!(events.as_slice(), [(None, None, Event::SystemClipboardFailure)])
        ));
        assert!(kill(pid, None).is_ok(), "helper exited before release");
        std::fs::write(dir.path().join("exit-gate"), []).unwrap();

        assert!(!wait_for_completion(pending));
        assert_eq!(
            waitpid(pid, Some(WaitPidFlag::WNOHANG)).err(),
            Some(Errno::ECHILD),
            "the copy command's process should have been reaped"
        );
    }
}
