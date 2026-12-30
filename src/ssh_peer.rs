use std::fs::OpenOptions;
use std::io::{self, IsTerminal, Write};
use std::process::{self, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tessera_client::{os_input_output::get_client_os_input, ClientInfo};
use tessera_utils::cli::{AttachArgs, CliArgs};
use tessera_utils::consts::{
    session_id_socket_path, session_info_cache_file_name, session_layout_cache_file_name,
    TESSERA_SOCK_DIR,
};
use tessera_utils::data::{PaneId, SessionInfo};
use tessera_utils::input::actions::Action;
use tessera_utils::ipc::{ClientToServerMsg, ServerToClientMsg};
use tessera_utils::remote::{
    clean_remote_text, RemotePaneSummary, RemoteSessionSummary, RemoteTabSummary,
    MAX_REMOTE_ITEMS_PER_SESSION, MAX_REMOTE_SESSIONS,
};
use tessera_utils::session_index::{
    registered_session_name_for_id, registered_session_names_by_id, SessionIndex,
};
use tessera_utils::session_link::{self, SessionLink};
use tessera_utils::sessions::{self, SessionSocketCandidate};
use tessera_utils::setup::Setup;
use tessera_utils::ssh::{
    self, PeerRequest, PeerResponse, RemoteTarget, PEER_MISSING_SESSION, PEER_REQUEST_FAILED,
    PEER_STALE_SELECTION, PEER_START_FAILED,
};

const START_TIMEOUT: Duration = Duration::from_secs(12);
const START_RESULT_TIMEOUT: Duration = Duration::from_secs(15);
const START_POLL_INTERVAL: Duration = Duration::from_millis(60);
const PREVIEW_TIMEOUT: Duration = Duration::from_millis(700);
const INVENTORY_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const INVENTORY_PROBE_WORKERS: usize = 8;

pub fn attach(args: &AttachArgs, background: bool) -> ! {
    if !io::stdin().is_terminal() {
        fail(2, "SSH attach requires a terminal.");
    }
    if background
        || args.options.is_some()
        || args.index.is_some()
        || args.force_run_commands
        || !args.initial_command.is_empty()
    {
        fail(
            2,
            "SSH attach supports an exact remote session name and optional --create.",
        );
    }
    let target = RemoteTarget::parse(args.remote_url().expect("SSH URL"))
        .unwrap_or_else(|error| fail(2, error));
    let pane = args
        .remote_pane
        .as_deref()
        .map(str::parse::<PaneId>)
        .transpose()
        .unwrap_or_else(|error| fail(2, error));
    let terminal = get_client_os_input().unwrap_or_else(|error| fail(2, error));
    let registry = args.remote_registry.as_deref();
    let result = match args.remote_session_id.as_deref() {
        Some(id) => ssh::attach_discovered(&target.alias, id, pane, registry),
        None => ssh::attach(&target, args.create, pane, registry),
    };
    let status = match result {
        Ok(()) => 0,
        Err(error) => {
            if matches!(error, ssh::SshError::Connection(_)) {
                tessera_client::restore_terminal_after_ssh_loss(&terminal);
            }
            eprintln!("{error}");
            if args.remote_session_id.is_some() && matches!(error, ssh::SshError::Peer(_)) {
                eprintln!("Could not attach to the selected workspace. Refresh and select it again. If the SSH peer was downgraded, update Tessera on the host.");
            }
            2
        },
    };
    if args.remote_registry.is_some() {
        println!("Press Enter to retry the SSH connection, or close this tab.");
    }
    process::exit(status);
}

pub fn run_peer(opts: &CliArgs, request: &str) -> ! {
    let decoded =
        ssh::decode_request(request).unwrap_or_else(|error| fail(PEER_REQUEST_FAILED, error));
    let reply = match decoded {
        PeerRequest::Inventory | PeerRequest::InventoryWithSessionIds => {
            inventory(matches!(decoded, PeerRequest::InventoryWithSessionIds))
                .unwrap_or_else(|error| fail(PEER_REQUEST_FAILED, error))
        },
        PeerRequest::Attention(action) => {
            send_attention_actions(
                session_link::remote_attention_actions(&action),
                |name, actions| {
                    let endpoint = session_id_socket_path(&exact_live_id(name)?);
                    session_link::send_actions_to_session_path(&endpoint, actions)
                },
            )
            .unwrap_or_else(|error| fail(PEER_REQUEST_FAILED, error));
            PeerResponse::Applied
        },
        PeerRequest::Attach {
            session,
            create,
            pane,
        } => {
            require_attach_terminal();
            ssh::validate_session(&session)
                .unwrap_or_else(|error| fail(PEER_REQUEST_FAILED, error));
            sessions::validate_session_name(&session)
                .unwrap_or_else(|error| fail(PEER_REQUEST_FAILED, error));
            if create {
                start_initializer(request).unwrap_or_else(|error| fail(PEER_START_FAILED, error));
            }
            let id =
                exact_live_id(&session).unwrap_or_else(|error| fail(PEER_MISSING_SESSION, error));
            crate::commands::start_ssh_client(opts.clone(), session, id, pane);
            process::exit(0);
        },
        PeerRequest::AttachById { session_id, pane } => {
            require_attach_terminal();
            ssh::validate_session_id(&session_id)
                .unwrap_or_else(|error| fail(PEER_REQUEST_FAILED, error));
            if !session_is_ready(&session_id_socket_path(&session_id)) {
                process::exit(PEER_STALE_SELECTION);
            }
            let session = registered_session_name_for_id(&session_id)
                .unwrap_or_else(|| process::exit(PEER_STALE_SELECTION));
            crate::commands::start_ssh_client(opts.clone(), session, session_id, pane);
            process::exit(0);
        },
        PeerRequest::Mirror { session } => {
            let id =
                exact_live_id(&session).unwrap_or_else(|error| fail(PEER_MISSING_SESSION, error));
            tessera_utils::remote_mirror::serve_ssh_mirror(&session_id_socket_path(&id))
                .unwrap_or_else(|error| fail(PEER_REQUEST_FAILED, error));
            process::exit(0);
        },
    };
    let mut output = io::stdout().lock();
    reply
        .write(&mut output)
        .unwrap_or_else(|error| fail(PEER_REQUEST_FAILED, error));
    output
        .flush()
        .unwrap_or_else(|error| fail(PEER_REQUEST_FAILED, error));
    process::exit(0);
}

fn require_attach_terminal() {
    if !io::stdin().is_terminal() {
        fail(
            PEER_REQUEST_FAILED,
            "The remote attach command requires a PTY.",
        );
    }
}

fn start_initializer(request: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut command = Command::new(exe);
    command
        .args(["ssh-initialize", request])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x00000008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    // Ending this SSH request must leave the worker that owns initialization running.
    let mut worker = command.spawn().map_err(|error| error.to_string())?;
    let deadline = Instant::now() + START_RESULT_TIMEOUT;
    loop {
        if let Some(status) = worker.try_wait().map_err(|error| error.to_string())? {
            return if status.success() {
                Ok(())
            } else {
                Err(
                    "Could not initialize the named session. Check the remote Tessera log."
                        .to_owned(),
                )
            };
        }
        if Instant::now() >= deadline {
            return Err("SSH startup is still unfinished on the host. Retry the same session name to connect when it is ready.".to_owned());
        }
        std::thread::sleep(START_POLL_INTERVAL);
    }
}

pub fn run_initializer(opts: &CliArgs, request: &str) -> ! {
    let request =
        ssh::decode_request(request).unwrap_or_else(|error| fail(PEER_REQUEST_FAILED, error));
    let PeerRequest::Attach {
        session,
        create: true,
        ..
    } = request
    else {
        fail(PEER_REQUEST_FAILED, "Expected an SSH create request.");
    };
    if let Err(error) = initialize(opts, &session) {
        log::error!("Could not initialize SSH session {session:?}: {error}");
        fail(PEER_START_FAILED, error);
    }
    process::exit(0);
}

fn initialize(opts: &CliArgs, session: &str) -> Result<(), String> {
    ssh::validate_session(session).map_err(|error| error.to_string())?;
    sessions::validate_session_name(session)?;
    let index = SessionIndex::open_default().map_err(|error| error.to_string())?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let id = index
        .register(session, now)
        .map_err(|error| error.to_string())?;
    tessera_utils::sessions::validate_session_folder_name(&id)?;

    let lock_dir = TESSERA_SOCK_DIR.join(".ssh-start");
    tessera_utils::consts::prepare_private_dir(&lock_dir).map_err(|error| error.to_string())?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_dir.join(&id))
        .map_err(|error| error.to_string())?;
    let lock_deadline = Instant::now() + START_RESULT_TIMEOUT;
    while let Err(error) = lock.try_lock() {
        match error {
            std::fs::TryLockError::WouldBlock if Instant::now() < lock_deadline => {
                std::thread::sleep(START_POLL_INTERVAL);
            },
            std::fs::TryLockError::WouldBlock => {
                return Err("Another initializer still owns this session name.".to_owned());
            },
            std::fs::TryLockError::Error(error) => return Err(error.to_string()),
        }
    }

    if index
        .session_id(session)
        .map_err(|error| error.to_string())?
        .as_deref()
        != Some(&id)
    {
        return Err(
            "The name changed during SSH startup. Recheck the remote session name.".to_owned(),
        );
    }
    let endpoint = session_id_socket_path(&id);
    if session_is_ready(&endpoint) {
        return Ok(());
    }
    if tessera_utils::consts::ipc_connect(&endpoint).is_err() {
        let mut opts = opts.clone();
        opts.command = None;
        opts.ssh_session_id = Some(id.clone());
        let (config, layout, options, _, _) =
            Setup::from_cli_args(&opts).map_err(|error| error.to_string())?;
        let saved_layout = session_layout_cache_file_name(&id);
        let client = if saved_layout.exists() {
            tessera_utils::sessions::resurrection_layout_by_id(&id)?;
            ClientInfo::Resurrect(session.to_owned(), saved_layout, false, None)
        } else {
            ClientInfo::New(session.to_owned(), layout, None, None)
        };
        let terminal = get_client_os_input().map_err(|error| error.to_string())?;
        tessera_client::start_server_detached(Box::new(terminal), opts, config, options, client);
    }
    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        if session_is_ready(&endpoint) {
            return Ok(());
        }
        std::thread::sleep(START_POLL_INTERVAL);
    }
    Err("The named session did not initialize before the startup deadline.".to_owned())
}

fn exact_live_id(session: &str) -> Result<String, String> {
    ssh::validate_session(session).map_err(|error| error.to_string())?;
    sessions::validate_session_name(session)?;
    let index = SessionIndex::open_default().map_err(|error| error.to_string())?;
    let id = match index
        .session_id(session)
        .map_err(|error| error.to_string())?
    {
        Some(id) => id,
        None if index
            .session_name(session)
            .map_err(|error| error.to_string())?
            .is_none() =>
        {
            session.to_owned()
        },
        None => {
            return Err(format!(
                "No session with the exact name '{session}' is active."
            ))
        },
    };
    tessera_utils::sessions::validate_session_folder_name(&id)?;
    if session_is_ready(&session_id_socket_path(&id)) {
        Ok(id)
    } else {
        Err(format!(
            "No session with the exact name '{session}' is active."
        ))
    }
}

fn session_is_ready(endpoint: &std::path::Path) -> bool {
    let Ok(mut link) = SessionLink::open_path(endpoint) else {
        return false;
    };
    if link
        .send(ClientToServerMsg::RequestSessionPreview {
            tab_index: None,
            pane_id: None,
            anchor: None,
        })
        .is_err()
    {
        return false;
    }
    matches!(
        link.recv(PREVIEW_TIMEOUT),
        Ok(ServerToClientMsg::SessionPreview { preview: Some(preview) }) if preview.pane_count > 0
    )
}

fn send_attention_actions(
    requests: Vec<(String, Vec<Action>)>,
    mut send: impl FnMut(&str, Vec<Action>) -> Result<(), String>,
) -> Result<(), String> {
    let mut first_error = None;
    for (name, actions) in requests {
        if let Err(error) = send(&name, actions) {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn collect_inventory_replies<T: Send + 'static, R: Send + 'static>(
    candidates: Vec<T>,
    budget: Duration,
    request: impl Fn(T, Duration) -> Option<R> + Send + Sync + 'static,
) -> Vec<R> {
    let deadline = Instant::now() + budget;
    let workers = candidates.len().min(INVENTORY_PROBE_WORKERS);
    let candidates = Arc::new(Mutex::new(candidates.into_iter()));
    let request = Arc::new(request);
    let (sender, receiver) = mpsc::channel();
    for _ in 0..workers {
        let candidates = Arc::clone(&candidates);
        let request = Arc::clone(&request);
        let sender = sender.clone();
        std::thread::spawn(move || {
            while let Some(candidate) = candidates.lock().ok().and_then(|mut list| list.next()) {
                let timeout = deadline
                    .saturating_duration_since(Instant::now())
                    .min(PREVIEW_TIMEOUT);
                if timeout.is_zero() {
                    break;
                }
                if let Some(reply) = request(candidate, timeout) {
                    if sender.send(reply).is_err() {
                        break;
                    }
                }
            }
        });
    }
    drop(sender);
    // A stalled endpoint must not keep an SSH peer process alive past the
    // inventory deadline. This one-shot process exits after writing its reply.
    let mut replies = vec![];
    while let Ok(reply) = receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    {
        replies.push(reply);
    }
    replies
}

fn inventory(with_session_ids: bool) -> Result<PeerResponse, String> {
    let candidates = sessions::session_socket_candidates()
        .map_err(sessions::session_listing_error_message)?
        .into_iter()
        .filter(|candidate| ssh::validate_session(&candidate.name).is_ok())
        .collect();
    let mut live = collect_inventory_replies(
        candidates,
        INVENTORY_PROBE_TIMEOUT,
        |candidate: SessionSocketCandidate, timeout| {
            let mut link = SessionLink::open_path(&session_id_socket_path(&candidate.id)).ok()?;
            link.send(ClientToServerMsg::ConnStatus).ok()?;
            matches!(link.recv(timeout), Ok(ServerToClientMsg::Connected)).then_some(candidate)
        },
    );
    live.sort_by(|a, b| a.name.cmp(&b.name));
    live.truncate(MAX_REMOTE_SESSIONS);
    let attention_targets = live
        .iter()
        .map(|session| (session.id.clone(), session.name.clone()))
        .collect();
    let attention = collect_inventory_replies(
        attention_targets,
        INVENTORY_PROBE_TIMEOUT,
        |(id, name): (String, String), timeout| {
            let mut link = SessionLink::open_path(&session_id_socket_path(&id)).ok()?;
            link.request_attention(true, timeout)
                .ok()
                .map(|attention| (name, attention))
        },
    );
    if !with_session_ids {
        // Clients using the old request can consume Status but cannot safely open Sessions rows.
        return Ok(PeerResponse::Inventory {
            sessions: vec![],
            attention,
        });
    }
    let registered = registered_session_names_by_id();
    let sessions = live
        .into_iter()
        .map(|SessionSocketCandidate { id, name, age }| {
            let mut summary = RemoteSessionSummary {
                session_id: (ssh::validate_session_id(&id).is_ok() && registered.contains_key(&id))
                    .then(|| id.clone()),
                creation_secs_ago: age.as_secs(),
                ..Default::default()
            };
            let state = std::fs::read_to_string(session_info_cache_file_name(&id))
                .ok()
                .and_then(|raw| SessionInfo::from_string(&raw, "").ok());
            if let Some(state) = state {
                summary.connected_clients = state.connected_clients;
                summary.tab_count = state.tabs.len();
                summary.pane_count = state.panes.panes.values().map(Vec::len).sum();
                let mut remaining_panes = MAX_REMOTE_ITEMS_PER_SESSION;
                summary.tabs = state
                    .tabs
                    .into_iter()
                    .take(MAX_REMOTE_ITEMS_PER_SESSION)
                    .map(|tab| {
                        let panes = state
                            .panes
                            .panes
                            .get(&tab.position)
                            .into_iter()
                            .flatten()
                            .filter(|pane| !pane.is_suppressed)
                            .take(remaining_panes)
                            .map(|pane| RemotePaneSummary {
                                id: pane.id,
                                title: clean_remote_text(&pane.title),
                                is_plugin: pane.is_plugin,
                                is_focused: pane.is_focused,
                                is_floating: pane.is_floating,
                            })
                            .collect::<Vec<_>>();
                        remaining_panes -= panes.len();
                        RemoteTabSummary {
                            position: tab.position,
                            name: clean_remote_text(&tab.name),
                            panes,
                            active: tab.active,
                        }
                    })
                    .collect();
            }
            summary.name = name;
            summary
        })
        .collect();
    Ok(PeerResponse::Inventory {
        sessions,
        attention,
    })
}

fn fail(status: i32, message: impl std::fmt::Display) -> ! {
    eprintln!("{message}");
    process::exit(status);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_keeps_responsive_sessions_when_a_probe_stalls() {
        let replies = collect_inventory_replies(
            vec!["stalled", "responsive"],
            Duration::from_millis(200),
            |name, _| {
                if name == "stalled" {
                    std::thread::sleep(Duration::from_secs(1));
                }
                Some(name)
            },
        );
        assert_eq!(replies, ["responsive"]);
    }

    #[test]
    fn a_stale_attention_target_does_not_stop_other_updates() {
        let mut updated = vec![];
        let result = send_attention_actions(
            vec![("stale".to_owned(), vec![]), ("running".to_owned(), vec![])],
            |name, _| {
                if name == "stale" {
                    Err("Session has exited".to_owned())
                } else {
                    updated.push(name.to_owned());
                    Ok(())
                }
            },
        );
        assert_eq!(result, Err("Session has exited".to_owned()));
        assert_eq!(updated, ["running"]);
    }
}
