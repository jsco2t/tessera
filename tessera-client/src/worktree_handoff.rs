use std::{
    io::{self, Read},
    path::Path,
    process::Child,
    sync::{mpsc, Arc, Mutex},
    thread,
    time::Instant,
};
use tessera_utils::{
    data::ConnectToSession,
    input::options::Options,
    ipc::ClientToServerMsg,
    worktrees::{WorktreeHandoffDeadline, WORKTREE_STARTUP_READY},
};

use crate::{
    managed_worktree_connection_with_deadline,
    os_input_output::ClientOsApi,
    previous_session::AttachmentDeadline,
    server_launch::{reap_worktree_server, stop_worktree_server},
    ClientInfo,
};

pub(crate) fn validate(
    target: ConnectToSession,
    options: Options,
    deadline: WorktreeHandoffDeadline,
) -> Result<ClientInfo, String> {
    let git_deadline = deadline.git_deadline().map_err(|error| error.to_string())?;
    run_until(deadline, move || {
        managed_worktree_connection_with_deadline(&target, &options, Some(git_deadline))
    })
    .map_err(|error| error.to_string())?
}

pub(crate) fn connect(
    os_input: Box<dyn ClientOsApi>,
    path: &Path,
    starts_server: bool,
    debug: bool,
    first_message: ClientToServerMsg,
    deadline: WorktreeHandoffDeadline,
    on_timeout: impl FnOnce() + Send + 'static,
) -> io::Result<AttachmentDeadline> {
    let server = if starts_server {
        os_input.spawn_worktree_server(path, debug, deadline)?
    } else {
        None
    };
    let path = path.to_owned();
    connect_after_startup(server, deadline, move || {
        deadline.remaining()?;
        if starts_server {
            os_input.connect_to_managed_server(&path)?;
        } else {
            os_input.connect_to_running_server(&path)?;
        }
        deadline.remaining()?;
        os_input.try_send_to_server(first_message)
    })?;
    let expires_at = Instant::now() + deadline.remaining()?;
    Ok(AttachmentDeadline::start(expires_at, on_timeout))
}

fn connect_after_startup(
    mut server: Option<Child>,
    deadline: WorktreeHandoffDeadline,
    connect: impl FnOnce() -> io::Result<()> + Send + 'static,
) -> io::Result<()> {
    let ready = server.as_mut().and_then(|child| child.stdout.take());
    let server = Arc::new(Mutex::new(server));
    let starting_server = Arc::clone(&server);
    let result = run_until(deadline, move || {
        // Wait for this attempt's server before sending FirstClientConnected.
        if let Some(mut ready) = ready {
            let mut status = [0; WORKTREE_STARTUP_READY.len()];
            ready.read_exact(&mut status).map_err(|error| {
                io::Error::other(format!("The worktree server could not start: {error}"))
            })?;
            if status != WORKTREE_STARTUP_READY {
                return Err(io::Error::other("Unexpected worktree server startup reply"));
            }
            let child = starting_server.lock().unwrap().take().ok_or_else(|| {
                io::Error::new(io::ErrorKind::TimedOut, "Worktree handoff timed out")
            })?;
            // A listening server enforces its own deadline and can serve
            // other clients. The opener only owns its own attachment now.
            reap_worktree_server(child);
        }
        connect()
    })
    .and_then(|result| result);
    let unready_server = server.lock().unwrap().take();
    if let Some(child) = unready_server {
        stop_worktree_server(child, deadline);
    }
    result
}

/// Run a blocking step within the remaining managed handoff budget.
pub fn run_until<T: Send + 'static>(
    deadline: WorktreeHandoffDeadline,
    operation: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
    deadline.remaining()?;
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("worktree_handoff".into())
        .spawn(move || {
            let _ = send.send(operation());
        })?;
    let result = receive
        .recv_timeout(deadline.remaining()?)
        .map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => {
                io::Error::new(io::ErrorKind::TimedOut, "Worktree handoff timed out")
            },
            mpsc::RecvTimeoutError::Disconnected => {
                io::Error::other("Worktree handoff worker stopped")
            },
        })?;
    deadline.remaining()?;
    Ok(result)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    #[test]
    fn a_ready_worktree_server_survives_a_failed_opening_connection() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("still-running");
        let mut child = Command::new("sh")
            .args([
                "-c",
                "printf 'ready\n'; read -r input && touch still-running",
            ])
            .current_dir(dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let deadline = WorktreeHandoffDeadline::start().unwrap();
        let error = connect_after_startup(Some(child), deadline, || {
            Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "opener disconnected",
            ))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
        stdin.write_all(b"another client\n").unwrap();
        assert!(run_until(deadline, move || {
            while !marker.is_file() && deadline.remaining().is_ok() {
                thread::sleep(std::time::Duration::from_millis(10));
            }
            marker.is_file()
        })
        .unwrap());
    }
}
