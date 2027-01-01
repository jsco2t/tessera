use crate::attention::SessionAttention;
use crate::data::PaneId;
use crate::input::actions::Action;
use crate::ipc::{
    ClientToServerMsg, ExitReason, IpcReceiverWithContext, IpcSenderWithContext, ServerToClientMsg,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub const PEER_REPLY_TIMEOUT: Duration = Duration::from_millis(700);
pub const PEER_ACTION_TIMEOUT: Duration = Duration::from_millis(2000);
pub const LOCAL_ANSWER_TIMEOUT: Duration = Duration::from_millis(500);
pub const REMOTE_ACTIONS_IDLE_EXIT: Duration = Duration::from_secs(30);
const DETACH_CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(2);
const DETACH_ATTEMPTS: usize = 3;
pub const CLI_ACTION_TIMEOUT_SUFFIX: &str = ", its outcome is unknown";

pub struct SessionLink {
    sender: IpcSenderWithContext<ClientToServerMsg>,
    receiver: IpcReceiverWithContext<ServerToClientMsg>,
}

impl SessionLink {
    pub fn open(session_name: &str) -> Result<Self, String> {
        Self::open_path(&crate::consts::session_socket_path(session_name))
    }
    pub fn open_path(socket_path: &Path) -> Result<Self, String> {
        Self::connect(socket_path).map_err(|e| e.to_string())
    }
    fn connect(socket_path: &Path) -> std::io::Result<Self> {
        #[cfg(windows)]
        let (stream, reply_stream) = crate::pipe_pairs::connect_pair(socket_path)?;
        #[cfg(not(windows))]
        let stream = crate::consts::ipc_connect(socket_path)?;
        let sender = IpcSenderWithContext::<ClientToServerMsg>::new(stream);
        #[cfg(windows)]
        let receiver: IpcReceiverWithContext<ServerToClientMsg> =
            IpcReceiverWithContext::new(reply_stream);
        #[cfg(not(windows))]
        let receiver: IpcReceiverWithContext<ServerToClientMsg> = sender.get_receiver();
        Ok(SessionLink { sender, receiver })
    }
    pub fn send(&mut self, msg: ClientToServerMsg) -> Result<(), String> {
        self.sender.send_client_msg(msg).map_err(|e| e.to_string())
    }
    pub fn recv_blocking(&mut self) -> Result<ServerToClientMsg, String> {
        let _ = self.receiver.set_read_timeout(None);
        self.receiver
            .try_recv_server_msg()
            .map(|(msg, _)| msg)
            .map_err(|e| e.to_string())
    }
    pub fn recv(&mut self, timeout: Duration) -> Result<ServerToClientMsg, String> {
        let _ = self.receiver.set_read_timeout(Some(timeout));
        self.receiver
            .try_recv_server_msg()
            .map(|(msg, _)| msg)
            .map_err(|e| e.to_string())
    }
    pub fn request_attention(
        &mut self,
        include_command_text: bool,
        timeout: Duration,
    ) -> Result<SessionAttention, String> {
        self.send(ClientToServerMsg::RequestSessionAttention {
            include_command_text,
        })?;
        match self.recv(timeout)? {
            ServerToClientMsg::SessionAttention { attention } => Ok(attention),
            _ => Err("The session did not answer with its attention".to_owned()),
        }
    }
}

pub fn request_session_attention(
    session_name: &str,
    timeout: Duration,
) -> Result<SessionAttention, String> {
    request_session_attention_with(session_name, true, timeout)
}

pub fn request_session_attention_with(
    session_name: &str,
    include_command_text: bool,
    timeout: Duration,
) -> Result<SessionAttention, String> {
    let path = crate::consts::session_socket_path(session_name);
    request_session_attention_at(path, include_command_text, timeout)
}

fn request_session_attention_at(
    path: PathBuf,
    include_command_text: bool,
    timeout: Duration,
) -> Result<SessionAttention, String> {
    let stamp = crate::sessions::PeerEndpointStamp::read(&path);
    let attention =
        SessionLink::open_path(&path)?.request_attention(include_command_text, timeout)?;
    if let Some(stamp) = stamp {
        crate::sessions::confirm_peer_endpoint(path, stamp);
    }
    Ok(attention)
}

pub fn push_session_attention(
    target_session: &str,
    own_session: &str,
    attention: Option<SessionAttention>,
    wait_for_reply: bool,
) -> Result<(), String> {
    let mut link = SessionLink::open(target_session)?;
    link.send(ClientToServerMsg::PeerAttentionChanged {
        session_name: own_session.to_owned(),
        attention,
    })?;
    if wait_for_reply {
        let _ = link.recv(PEER_REPLY_TIMEOUT);
    }
    Ok(())
}

pub fn session_answers(session_name: &str, timeout: Duration) -> bool {
    let Ok(mut link) = SessionLink::open(session_name) else {
        return false;
    };
    if link.send(ClientToServerMsg::ConnStatus).is_err() {
        return false;
    }
    matches!(link.recv(timeout), Ok(ServerToClientMsg::Connected))
}

pub fn stop_session(session_name: &str, timeout: Duration) -> Result<(), String> {
    let mut link = match SessionLink::connect(&crate::consts::session_socket_path(session_name)) {
        Ok(link) => link,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    link.send(ClientToServerMsg::KillSession)?;
    let _ = link.recv(timeout);
    Ok(())
}

pub fn detach_all_clients(session_name: &str) -> Result<(), String> {
    let mut last_error = String::new();
    for _ in 0..DETACH_ATTEMPTS {
        match request_detach_all_clients(session_name) {
            Ok(()) => return Ok(()),
            Err(e) => last_error = e,
        }
    }
    Err(last_error)
}

fn request_detach_all_clients(session_name: &str) -> Result<(), String> {
    let mut link = SessionLink::open(session_name)?;
    link.send(ClientToServerMsg::DetachSession { client_ids: vec![] })?;
    loop {
        match link.recv(DETACH_CONFIRMATION_TIMEOUT)? {
            ServerToClientMsg::Connected => return Ok(()),
            _ => continue,
        }
    }
}

pub fn send_actions_to_session(session_name: &str, actions: Vec<Action>) -> Result<(), String> {
    send_actions_to_session_path(&crate::consts::session_socket_path(session_name), actions)
}

/// Execute against an already captured session endpoint without resolving a display name.
pub fn send_actions_to_session_path(
    socket_path: &Path,
    actions: Vec<Action>,
) -> Result<(), String> {
    let mut link = SessionLink::open_path(socket_path)?;
    for action in actions {
        link.send(ClientToServerMsg::Action {
            action,
            terminal_id: None,
            client_id: None,
            is_cli_client: true,
        })?;
        loop {
            match link.recv(PEER_ACTION_TIMEOUT)? {
                ServerToClientMsg::UnblockInputThread => break,
                ServerToClientMsg::LogError { lines } if !lines.is_empty() => {
                    let _ = link.send(ClientToServerMsg::ClientExited);
                    return Err(lines.join("\n"));
                },
                ServerToClientMsg::Exit { .. } | ServerToClientMsg::LogError { .. } => {
                    let _ = link.send(ClientToServerMsg::ClientExited);
                    return Err("The session refused the request".to_owned());
                },
                _ => {},
            }
        }
    }
    let _ = link.send(ClientToServerMsg::ClientExited);
    Ok(())
}

pub fn running_session_names() -> Vec<String> {
    let names_by_id = crate::session_index::session_names_by_id();
    crate::session_index::running_session_names_in(&crate::consts::TESSERA_SOCK_DIR, &names_by_id)
}

pub fn all_session_attention(timeout: Duration) -> Vec<(String, SessionAttention)> {
    let names = running_session_names();
    let queue = Mutex::new(names.into_iter());
    let answers = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(name) = queue.lock().ok().and_then(|mut q| q.next()) {
                    if let Ok(attention) = request_session_attention(&name, timeout) {
                        if let Ok(mut answers) = answers.lock() {
                            answers.push((name, attention));
                        }
                    }
                }
            });
        }
    });
    let mut answers = answers.into_inner().unwrap_or_default();
    answers.sort_by(|a, b| a.0.cmp(&b.0));
    answers
}

pub fn remote_attention_actions(
    action: &crate::remote::RemoteAttentionAction,
) -> Vec<(String, Vec<Action>)> {
    use crate::remote::{RemoteAttentionAction, RemotePaneAction};
    match action {
        RemoteAttentionAction::Pane {
            session,
            pane_id,
            action,
        } => {
            let pane_id = *pane_id;
            let action = match action {
                RemotePaneAction::MarkSeen => Action::MarkPaneSeen {
                    session: Some(session.clone()),
                    pane_id: Some(pane_id),
                },
                RemotePaneAction::ToggleMute => Action::MutePaneByPaneId { pane_id },
                RemotePaneAction::ToggleIgnoreOutput => {
                    Action::IgnorePaneOutputByPaneId { pane_id }
                },
                RemotePaneAction::ToggleWatch => Action::WatchPaneByPaneId { pane_id },
            };
            vec![(session.clone(), vec![action])]
        },
        RemoteAttentionAction::MarkAllSeen { session } => {
            let sessions = match session {
                Some(session) => vec![session.clone()],
                None => running_session_names(),
            };
            sessions
                .into_iter()
                .map(|session| {
                    let action = Action::MarkAllSeen {
                        session: Some(session.clone()),
                        this_session: false,
                    };
                    (session, vec![action])
                })
                .collect()
        },
    }
}

#[derive(Debug)]
struct RemoteActionQueue {
    sender: Sender<RemoteActionBatch>,
    generation: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionManagementError {
    #[error("{0}")]
    Rejected(String),
    #[error("{0}")]
    Unconfirmed(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum SessionManagementCreatedItem {
    Tab(usize),
    Pane(PaneId),
}

#[derive(Debug)]
enum RemoteActionBatch {
    Actions {
        actions: Vec<Action>,
        completion: Option<Sender<Result<(), String>>>,
    },
    Manage {
        runtime_id: Option<String>,
        action: Option<Box<Action>>,
        deadline: Instant,
        completion: Sender<Result<Option<SessionManagementCreatedItem>, SessionManagementError>>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RemoteActionTarget {
    Name(String),
    SocketPath(PathBuf),
}

#[derive(Debug, Default)]
pub struct RemoteActions {
    queues: Arc<Mutex<HashMap<RemoteActionTarget, RemoteActionQueue>>>,
    next_generation: u64,
}

impl RemoteActions {
    pub fn send(&mut self, session_name: &str, actions: Vec<Action>) {
        self.send_target(
            RemoteActionTarget::Name(session_name.to_owned()),
            RemoteActionBatch::Actions {
                actions,
                completion: None,
            },
        );
    }
    pub fn send_to_path(&mut self, socket_path: PathBuf, actions: Vec<Action>) {
        self.send_target(
            RemoteActionTarget::SocketPath(socket_path),
            RemoteActionBatch::Actions {
                actions,
                completion: None,
            },
        );
    }
    pub fn send_to_path_with_result(
        &mut self,
        socket_path: PathBuf,
        actions: Vec<Action>,
    ) -> Receiver<Result<(), String>> {
        let (sender, receiver) = channel();
        self.send_target(
            RemoteActionTarget::SocketPath(socket_path),
            RemoteActionBatch::Actions {
                actions,
                completion: Some(sender),
            },
        );
        receiver
    }
    pub fn manage_path_with_result(
        &mut self,
        socket_path: PathBuf,
        runtime_id: Option<String>,
        action: Option<Action>,
        timeout: Duration,
    ) -> Receiver<Result<Option<SessionManagementCreatedItem>, SessionManagementError>> {
        let (sender, receiver) = channel();
        self.send_target(
            RemoteActionTarget::SocketPath(socket_path),
            RemoteActionBatch::Manage {
                runtime_id,
                action: action.map(Box::new),
                deadline: Instant::now() + timeout,
                completion: sender,
            },
        );
        receiver
    }
    fn send_target(&mut self, target: RemoteActionTarget, actions: RemoteActionBatch) {
        let Ok(mut queues) = self.queues.lock() else {
            return;
        };
        let actions = match queues.get(&target) {
            Some(queue) => match queue.sender.send(actions) {
                Ok(()) => return,
                Err(returned) => returned.0,
            },
            None => actions,
        };
        self.next_generation += 1;
        let generation = self.next_generation;
        let (sender, receiver) = channel();
        let worker_target = target.clone();
        let worker_queues = self.queues.clone();
        let spawned = thread::Builder::new()
            .name("remote_actions".to_owned())
            .spawn(move || {
                remote_action_worker(
                    worker_target,
                    receiver,
                    worker_queues,
                    generation,
                    REMOTE_ACTIONS_IDLE_EXIT,
                )
            });
        if spawned.is_ok() && sender.send(actions).is_ok() {
            queues.insert(target, RemoteActionQueue { sender, generation });
        } else {
            queues.remove(&target);
        }
    }
    #[cfg(test)]
    fn queue_count(&self) -> usize {
        self.queues.lock().map(|q| q.len()).unwrap_or(0)
    }
}

fn leave_queue(
    queues: &Arc<Mutex<HashMap<RemoteActionTarget, RemoteActionQueue>>>,
    target: &RemoteActionTarget,
    generation: u64,
    receiver: &Receiver<RemoteActionBatch>,
) -> Option<RemoteActionBatch> {
    let mut queues = queues.lock().ok()?;
    if let Ok(late) = receiver.try_recv() {
        return Some(late);
    }
    if queues.get(target).map(|q| q.generation) == Some(generation) {
        queues.remove(target);
    }
    None
}

fn remote_action_worker(
    target: RemoteActionTarget,
    receiver: Receiver<RemoteActionBatch>,
    queues: Arc<Mutex<HashMap<RemoteActionTarget, RemoteActionQueue>>>,
    generation: u64,
    idle_exit: Duration,
) {
    let mut pending = None;
    loop {
        let next = pending
            .take()
            .map(Ok)
            .unwrap_or_else(|| receiver.recv_timeout(idle_exit));
        let batch = match next {
            Ok(batch) => batch,
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {
                match leave_queue(&queues, &target, generation, &receiver) {
                    Some(late) => late,
                    None => return,
                }
            },
        };
        let error = match batch {
            RemoteActionBatch::Actions {
                mut actions,
                completion,
            } => {
                // Untagged actions can share a connection. Acknowledged requests
                // and session shutdown each keep their own dispatch boundary.
                while completion.is_none() {
                    match receiver.try_recv() {
                        Ok(RemoteActionBatch::Actions {
                            actions: more,
                            completion: None,
                        }) => {
                            actions.extend(more);
                        },
                        Ok(next) => {
                            pending = Some(next);
                            break;
                        },
                        Err(_) => break,
                    }
                }
                let result = match &target {
                    RemoteActionTarget::Name(name) => send_actions_to_session(name, actions),
                    RemoteActionTarget::SocketPath(path) => {
                        send_actions_to_session_path(path, actions)
                    },
                };
                let error = result.as_ref().err().cloned();
                if let Some(completion) = completion {
                    let _ = completion.send(result);
                }
                error
            },
            RemoteActionBatch::Manage {
                runtime_id,
                action,
                deadline,
                completion,
            } => {
                let result = match &target {
                    RemoteActionTarget::SocketPath(path) => dispatch_session_management(
                        path,
                        runtime_id,
                        action.map(|action| *action),
                        deadline,
                    ),
                    RemoteActionTarget::Name(_) => Err(SessionManagementError::Rejected(
                        "Managing a session requires its stable socket path".into(),
                    )),
                };
                let error = result.as_ref().err().map(ToString::to_string);
                let _ = completion.send(result);
                error
            },
        };
        if let Some(e) = error {
            log::error!("Failed to reach session {:?}: {}", target, e);
            let exists = match &target {
                RemoteActionTarget::Name(name) => session_socket_exists(name),
                RemoteActionTarget::SocketPath(path) => path.exists(),
            };
            if !exists {
                let _ = leave_queue(&queues, &target, generation, &receiver);
                return;
            }
        }
    }
}

fn session_management_time_left(deadline: Instant) -> Result<Duration, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err("Timed out waiting for the session management request".to_owned())
    } else {
        Ok(remaining)
    }
}

fn connect_for_session_management<T>(
    deadline: Instant,
    connect: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    session_management_time_left(deadline)?;
    let link = connect()?;
    // A Windows pipe pair can wait for the per-endpoint lock. Check again
    // before sending anything so an expired request cannot reach a peer.
    session_management_time_left(deadline)?;
    Ok(link)
}

fn dispatch_session_management(
    path: &Path,
    runtime_id: Option<String>,
    action: Option<Action>,
    deadline: Instant,
) -> Result<Option<SessionManagementCreatedItem>, SessionManagementError> {
    use std::io::ErrorKind;
    use SessionManagementError::{Rejected, Unconfirmed};

    let mut link = connect_for_session_management(deadline, || SessionLink::open_path(path))
        .map_err(Unconfirmed)?;
    let stopping = action.is_none();
    let creates_tab = matches!(action, Some(Action::NewTab { .. }));
    let creates_pane = matches!(action, Some(Action::NewTiledPane { .. }));
    let request = match (runtime_id, action) {
        (Some(runtime_id), action) => {
            ClientToServerMsg::ManageSessionInRuntime { runtime_id, action }
        },
        (None, Some(action)) => ClientToServerMsg::Action {
            action,
            terminal_id: None,
            client_id: None,
            is_cli_client: true,
        },
        (None, None) => ClientToServerMsg::KillSession,
    };
    session_management_time_left(deadline).map_err(Unconfirmed)?;
    link.send(request).map_err(Unconfirmed)?;
    let mut created_item = None;
    loop {
        match link.receiver.read_server_message_before(deadline) {
            Ok(ServerToClientMsg::LogError { lines }) => {
                // The destination has used this same diagnostic with older peers as well.
                let timed_out = matches!(lines.as_slice(), [line]
                    if line.starts_with("Action ")
                        && line.contains(" did not complete within ")
                        && line.ends_with(CLI_ACTION_TIMEOUT_SUFFIX));
                if timed_out {
                    return Err(Unconfirmed(lines.join("\n")));
                }
                return Err(Rejected(if lines.is_empty() {
                    "The session refused the request".into()
                } else {
                    lines.join("\n")
                }));
            },
            Ok(ServerToClientMsg::Log { lines }) => {
                // The CLI sends affected IDs before the acknowledgement. A new tab can include
                // both a tab and a pane ID, so use only the kind this request asked to create.
                if let [line] = lines.as_slice() {
                    let item = if creates_tab {
                        line.parse().ok().map(SessionManagementCreatedItem::Tab)
                    } else if creates_pane {
                        line.strip_prefix("terminal_")
                            .and_then(|id| id.parse().ok())
                            .map(|id| SessionManagementCreatedItem::Pane(PaneId::Terminal(id)))
                    } else {
                        None
                    };
                    created_item = item.or(created_item);
                }
            },
            Ok(ServerToClientMsg::UnblockInputThread) if !stopping => {
                let _ = link.send(ClientToServerMsg::ClientExited);
                return Ok(created_item);
            },
            Ok(ServerToClientMsg::Exit {
                exit_reason: ExitReason::Normal | ExitReason::IntentionalQuit,
            }) if stopping => return Ok(None),
            Ok(ServerToClientMsg::Exit {
                exit_reason: ExitReason::CustomExitStatus(status),
            }) if status != 0 => {
                return Err(Rejected(format!(
                    "The session refused the request (exit status {status})"
                )));
            },
            Ok(ServerToClientMsg::Exit { .. }) => {
                return Err(Unconfirmed(
                    "The session exited before acknowledging the request.".into(),
                ));
            },
            Ok(_) => {},
            Err(error) if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                return Err(Unconfirmed(
                    "Timed out waiting for the session management request.".into(),
                ));
            },
            Err(error) => return Err(Unconfirmed(error.to_string())),
        }
    }
}

fn session_socket_exists(session_name: &str) -> bool {
    crate::consts::session_socket_path(session_name).exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_named_attention_reply_keeps_the_peer_visible_without_registry_or_metadata() {
        use interprocess::local_socket::prelude::*;

        let sockets = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let id = "attention-confirmed-socket-id";
        let path = sockets.path().join(id);
        let listener = crate::consts::ipc_bind(&path).unwrap();
        thread::scope(|scope| {
            scope.spawn(|| {
                let mut reply =
                    IpcSenderWithContext::<ServerToClientMsg>::new(listener.accept().unwrap());
                let mut request: IpcReceiverWithContext<ClientToServerMsg> = reply.get_receiver();
                assert!(matches!(
                    request.try_recv_client_msg().unwrap().0,
                    ClientToServerMsg::RequestSessionAttention { .. }
                ));
                reply
                    .send_server_msg(ServerToClientMsg::SessionAttention {
                        attention: SessionAttention::default(),
                    })
                    .unwrap();
            });
            request_session_attention_at(path, true, Duration::from_secs(2)).unwrap();
        });

        let visible = crate::sessions::read_live_session_states("", sockets.path(), cache.path());
        assert_eq!(
            visible.get(id).and_then(|peer| peer.session_id.as_deref()),
            Some(id)
        );
    }

    #[test]
    fn a_missing_session_does_not_answer() {
        assert!(!session_answers(
            "this-session-does-not-exist-anywhere",
            Duration::from_millis(50)
        ));
        assert!(request_session_attention(
            "this-session-does-not-exist-anywhere",
            Duration::from_millis(50)
        )
        .is_err());
    }

    #[test]
    fn remote_action_workers_leave_when_the_session_is_gone() {
        let mut remote_actions = RemoteActions::default();
        remote_actions.send(
            "this-session-does-not-exist-anywhere",
            vec![Action::GoToPreviousSession],
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while remote_actions.queue_count() > 0 && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(remote_actions.queue_count(), 0);
    }

    #[test]
    fn an_idle_remote_action_worker_leaves_its_queue() {
        let queues: Arc<Mutex<HashMap<RemoteActionTarget, RemoteActionQueue>>> = Default::default();
        let (sender, receiver) = channel();
        queues.lock().unwrap().insert(
            RemoteActionTarget::Name("api".to_owned()),
            RemoteActionQueue {
                sender,
                generation: 1,
            },
        );
        remote_action_worker(
            RemoteActionTarget::Name("api".to_owned()),
            receiver,
            queues.clone(),
            1,
            Duration::from_millis(10),
        );
        assert!(queues.lock().unwrap().is_empty());
    }

    #[test]
    fn a_newer_worker_keeps_its_queue_when_an_old_one_leaves() {
        let queues: Arc<Mutex<HashMap<RemoteActionTarget, RemoteActionQueue>>> = Default::default();
        let (old_sender, old_receiver) = channel::<RemoteActionBatch>();
        drop(old_sender);
        let (sender, _receiver) = channel();
        queues.lock().unwrap().insert(
            RemoteActionTarget::Name("api".to_owned()),
            RemoteActionQueue {
                sender,
                generation: 2,
            },
        );
        assert!(leave_queue(
            &queues,
            &RemoteActionTarget::Name("api".to_owned()),
            1,
            &old_receiver
        )
        .is_none());
        assert_eq!(queues.lock().unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn session_management_delayed_dispatch_keeps_captured_endpoint_after_name_replacement() {
        use interprocess::local_socket::{prelude::*, ListenerNonblockingMode};
        let directory = tempfile::tempdir().unwrap();
        let original_path = directory.path().join("original-id");
        let replacement_path = directory.path().join("replacement-id");
        let display_name = directory.path().join("work");
        let original = crate::consts::ipc_bind(&original_path).unwrap();
        let replacement = crate::consts::ipc_bind(&replacement_path).unwrap();
        original
            .set_nonblocking(ListenerNonblockingMode::Both)
            .unwrap();
        replacement
            .set_nonblocking(ListenerNonblockingMode::Both)
            .unwrap();
        std::os::unix::fs::symlink(&original_path, &display_name).unwrap();
        let target = RemoteActionTarget::SocketPath(std::fs::read_link(&display_name).unwrap());
        let (sender, receiver) = channel();
        let (completion_sender, completion_receiver) = channel();
        sender
            .send(RemoteActionBatch::Actions {
                actions: vec![Action::RenameTabById {
                    id: 42,
                    name: "renamed".into(),
                }],
                completion: Some(completion_sender),
            })
            .unwrap();
        let queues = Arc::new(Mutex::new(HashMap::new()));
        queues.lock().unwrap().insert(
            target.clone(),
            RemoteActionQueue {
                sender,
                generation: 1,
            },
        );
        // Change the display-name binding only after the original request has been queued.
        std::fs::remove_file(&display_name).unwrap();
        std::os::unix::fs::symlink(&replacement_path, &display_name).unwrap();
        let server = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let stream = loop {
                match original.accept() {
                    Ok(stream) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            std::time::Instant::now() < deadline,
                            "captured endpoint did not receive the queued request"
                        );
                        thread::sleep(Duration::from_millis(5));
                    },
                    Err(error) => panic!("captured endpoint failed: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            let mut replies = IpcSenderWithContext::<ServerToClientMsg>::new(stream);
            let mut requests: IpcReceiverWithContext<ClientToServerMsg> = replies.get_receiver();
            requests
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let request = requests.try_recv_client_msg().unwrap().0;
            assert!(matches!(request, ClientToServerMsg::Action {
                action: Action::RenameTabById { id: 42, name }, ..
            } if name == "renamed"));
            assert!(
                matches!(
                    completion_receiver.try_recv(),
                    Err(std::sync::mpsc::TryRecvError::Empty)
                ),
                "queueing and sending must not acknowledge a mutation before the destination does"
            );
            replies
                .send_server_msg(ServerToClientMsg::UnblockInputThread)
                .unwrap();
            assert!(matches!(
                requests.try_recv_client_msg().unwrap().0,
                ClientToServerMsg::ClientExited
            ));
            assert_eq!(
                completion_receiver
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap(),
                Ok(())
            );
        });
        remote_action_worker(target, receiver, queues, 1, Duration::from_millis(10));
        server.join().unwrap();
        assert!(
            matches!(replacement.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
            "replacement session must not receive the queued mutation"
        );
    }

    #[test]
    fn session_management_missing_endpoint_reports_failure_without_retrying_a_display_name() {
        let directory = tempfile::tempdir().unwrap();
        let mut remote = RemoteActions::default();
        let result = remote
            .send_to_path_with_result(directory.path().join("missing-id"), vec![Action::NoOp]);
        assert!(result
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn session_management_close_waits_for_the_previous_action_reply() {
        use interprocess::local_socket::{prelude::*, ListenerNonblockingMode};
        use std::sync::mpsc::TryRecvError;

        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("owner-id");
        let listener = crate::consts::ipc_bind(&socket).unwrap();
        listener
            .set_nonblocking(ListenerNonblockingMode::Both)
            .unwrap();
        let accept = || {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                match listener.accept() {
                    Ok(stream) => {
                        stream.set_nonblocking(false).unwrap();
                        return stream;
                    },
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(std::time::Instant::now() < deadline, "no request arrived");
                        thread::sleep(Duration::from_millis(5));
                    },
                    Err(error) => panic!("accept failed: {error}"),
                }
            }
        };
        let mut remote = RemoteActions::default();
        let rename = remote.send_to_path_with_result(socket.clone(), vec![Action::NoOp]);
        let mut replies = IpcSenderWithContext::<ServerToClientMsg>::new(accept());
        let mut requests: IpcReceiverWithContext<ClientToServerMsg> = replies.get_receiver();
        requests
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        assert!(matches!(
            requests.try_recv_client_msg().unwrap().0,
            ClientToServerMsg::Action {
                action: Action::NoOp,
                ..
            }
        ));
        let shutdown =
            remote.manage_path_with_result(socket.clone(), None, None, Duration::from_secs(2));
        assert!(matches!(shutdown.try_recv(), Err(TryRecvError::Empty)));
        assert!(
            matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
        );
        replies
            .send_server_msg(ServerToClientMsg::UnblockInputThread)
            .unwrap();
        assert_eq!(rename.recv_timeout(Duration::from_secs(2)).unwrap(), Ok(()));

        let mut request = IpcReceiverWithContext::<ClientToServerMsg>::new(accept());
        request
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        assert!(matches!(
            request.try_recv_client_msg().unwrap().0,
            ClientToServerMsg::KillSession
        ));
        drop(request);
        assert!(
            matches!(
                shutdown.recv_timeout(Duration::from_secs(2)).unwrap(),
                Err(SessionManagementError::Unconfirmed(_))
            ),
            "a closed connection does not acknowledge the shutdown"
        );

        for (diagnostic, unconfirmed) in [
            ("Close refused", false),
            (
                "Action CloseFocus did not complete within 1s, its outcome is unknown",
                true,
            ),
        ] {
            let close = remote.manage_path_with_result(
                socket.clone(),
                Some("captured-runtime".into()),
                Some(Action::CloseFocus),
                Duration::from_secs(2),
            );
            let mut replies = IpcSenderWithContext::<ServerToClientMsg>::new(accept());
            let mut requests: IpcReceiverWithContext<ClientToServerMsg> = replies.get_receiver();
            requests
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            assert!(matches!(
                requests.try_recv_client_msg().unwrap().0,
                ClientToServerMsg::ManageSessionInRuntime {
                    runtime_id,
                    action: Some(Action::CloseFocus)
                } if runtime_id == "captured-runtime"
            ));
            replies
                .send_server_msg(ServerToClientMsg::LogError {
                    lines: vec![diagnostic.into()],
                })
                .unwrap();
            let reply = close.recv_timeout(Duration::from_secs(2)).unwrap();
            if unconfirmed {
                assert!(matches!(reply,
                    Err(SessionManagementError::Unconfirmed(message)) if message == diagnostic));
            } else {
                assert!(matches!(reply,
                    Err(SessionManagementError::Rejected(message)) if message == diagnostic));
            }
        }
        assert!(
            matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
            "neither close is sent again"
        );
    }

    #[test]
    fn session_management_drops_a_connection_opened_after_its_deadline() {
        let wait = Duration::from_millis(30);
        let deadline = Instant::now() + wait;
        let result = connect_for_session_management(deadline, || {
            thread::sleep(wait);
            Ok(())
        });
        assert!(matches!(result, Err(error) if error.contains("Timed out")));
    }

    #[cfg(unix)]
    #[test]
    fn session_management_returns_the_created_item_from_the_acknowledged_request() {
        use crate::data::SessionManagementCommand;
        use interprocess::local_socket::prelude::*;

        for (command, logs, created) in [
            (
                SessionManagementCommand::NewTab,
                &["42", "terminal_7"][..],
                SessionManagementCreatedItem::Tab(42),
            ),
            (
                SessionManagementCommand::NewPane { tab_id: 42 },
                &["terminal_8"][..],
                SessionManagementCreatedItem::Pane(PaneId::Terminal(8)),
            ),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let socket = directory.path().join("owner-id");
            let listener = crate::consts::ipc_bind(&socket).unwrap();
            let action = command.into_action();
            let expected_action = action.clone();
            let server = thread::spawn(move || {
                let mut replies =
                    IpcSenderWithContext::<ServerToClientMsg>::new(listener.accept().unwrap());
                let mut requests: IpcReceiverWithContext<ClientToServerMsg> =
                    replies.get_receiver();
                requests
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                assert!(matches!(
                    requests.try_recv_client_msg().unwrap().0,
                    ClientToServerMsg::ManageSessionInRuntime { runtime_id, action }
                        if runtime_id == "frozen-runtime" && action == expected_action
                ));
                for log in logs {
                    replies
                        .send_server_msg(ServerToClientMsg::Log {
                            lines: vec![(*log).into()],
                        })
                        .unwrap();
                }
                replies
                    .send_server_msg(ServerToClientMsg::UnblockInputThread)
                    .unwrap();
                assert!(matches!(
                    requests.try_recv_client_msg().unwrap().0,
                    ClientToServerMsg::ClientExited
                ));
            });
            let result = dispatch_session_management(
                &socket,
                Some("frozen-runtime".into()),
                action,
                Instant::now() + Duration::from_secs(2),
            );
            assert_eq!(result.unwrap(), Some(created));
            server.join().unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn session_management_queued_requests_keep_their_own_success_and_failure_results() {
        use interprocess::local_socket::{prelude::*, ListenerNonblockingMode};
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("owner-id");
        let listener = crate::consts::ipc_bind(&socket).unwrap();
        listener
            .set_nonblocking(ListenerNonblockingMode::Both)
            .unwrap();
        let server = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut saw_second = false;
            while !saw_second {
                let stream = loop {
                    match listener.accept() {
                        Ok(stream) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(
                                std::time::Instant::now() < deadline,
                                "queued request did not arrive"
                            );
                            thread::sleep(Duration::from_millis(5));
                        },
                        Err(error) => panic!("accept failed: {error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                let mut replies = IpcSenderWithContext::<ServerToClientMsg>::new(stream);
                let mut requests: IpcReceiverWithContext<ClientToServerMsg> =
                    replies.get_receiver();
                requests
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                loop {
                    match requests.try_recv_client_msg().unwrap().0 {
                        ClientToServerMsg::Action {
                            action: Action::RenameTabById { id, .. },
                            ..
                        } => {
                            if id == 1 {
                                replies
                                    .send_server_msg(ServerToClientMsg::UnblockInputThread)
                                    .unwrap();
                            } else {
                                assert_eq!(id, 2);
                                saw_second = true;
                                replies
                                    .send_server_msg(ServerToClientMsg::LogError {
                                        lines: vec!["second target disappeared".into()],
                                    })
                                    .unwrap();
                            }
                        },
                        ClientToServerMsg::ClientExited => break,
                        request => panic!("unexpected request: {request:?}"),
                    }
                }
            }
        });
        let (sender, receiver) = channel();
        let (first_sender, first_result) = channel();
        let (second_sender, second_result) = channel();
        for (id, completion) in [(1, first_sender), (2, second_sender)] {
            sender
                .send(RemoteActionBatch::Actions {
                    actions: vec![Action::RenameTabById {
                        id,
                        name: "new".into(),
                    }],
                    completion: Some(completion),
                })
                .unwrap();
        }
        drop(sender);
        remote_action_worker(
            RemoteActionTarget::SocketPath(socket),
            receiver,
            Arc::new(Mutex::new(HashMap::new())),
            1,
            Duration::from_millis(10),
        );
        server.join().unwrap();
        assert_eq!(
            first_result.recv_timeout(Duration::from_secs(2)).unwrap(),
            Ok(()),
            "a later failed request must not change an earlier acknowledged result"
        );
        assert_eq!(
            second_result.recv_timeout(Duration::from_secs(2)).unwrap(),
            Err("second target disappeared".to_owned()),
        );
    }
}
