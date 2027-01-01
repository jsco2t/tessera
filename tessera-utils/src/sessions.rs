use crate::{
    consts::{is_ipc_socket, TESSERA_SESSION_INFO_CACHE_DIR, TESSERA_SOCK_DIR},
    data::SessionInfo,
    envs,
    input::layout::Layout,
    ipc::{ClientToServerMsg, IpcReceiverWithContext, IpcSenderWithContext, ServerToClientMsg},
    session_index::{self, SessionIndex},
};
use anyhow;
use humantime::format_duration;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
#[cfg(unix)]
use std::time::Instant;
use std::time::{Duration, SystemTime};
use std::{fs, io, process};
use suggest::Suggest;
use uuid::Uuid;

/// Proof that this server owns the session socket. Only the owner may delete the socket file.
#[cfg(unix)]
pub struct SessionSocketOwnership {
    _lock: nix::fcntl::Flock<std::fs::File>,
    lock_path: PathBuf,
}

#[cfg(unix)]
impl SessionSocketOwnership {
    // Binding a Unix socket requires deleting any leftover socket file first, so without a lock a
    // second server could delete the socket of a live one. The OS releases the lock if we crash.
    pub fn acquire(socket_path: &Path) -> std::io::Result<Self> {
        use nix::fcntl::{Flock, FlockArg};
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let lock_path = Self::lock_path(socket_path)?;
        loop {
            let file = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&lock_path)?;
            if !file.metadata()?.is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Expected a regular session socket lock",
                ));
            }
            let lock = Flock::lock(file, FlockArg::LockExclusiveNonblock).map_err(
                |(_, errno)| match errno {
                    nix::errno::Errno::EWOULDBLOCK => std::io::Error::new(
                        std::io::ErrorKind::AddrInUse,
                        format!(
                            "another server is already running on {}",
                            socket_path.display()
                        ),
                    ),
                    errno => std::io::Error::from(errno),
                },
            )?;
            // An exiting owner may have deleted the lock file between our open and lock. Retry,
            // otherwise two servers could each hold a lock on a different file.
            let held = lock.metadata()?;
            match std::fs::symlink_metadata(&lock_path) {
                Ok(current) if current.dev() == held.dev() && current.ino() == held.ino() => {
                    return Ok(SessionSocketOwnership {
                        _lock: lock,
                        lock_path,
                    });
                },
                _ => continue,
            }
        }
    }

    pub fn release(self) {}

    pub fn lock_path(socket_path: &Path) -> std::io::Result<PathBuf> {
        let file_name = socket_path.file_name().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "session socket path {} has no file name",
                    socket_path.display()
                ),
            )
        })?;
        let mut lock_name = std::ffi::OsString::from(".");
        lock_name.push(file_name);
        lock_name.push(".lock");
        Ok(socket_path.with_file_name(lock_name))
    }
}

#[cfg(unix)]
impl Drop for SessionSocketOwnership {
    fn drop(&mut self) {
        // Unlink while the lock is held. Waiting contenders verify the inode.
        let _ = std::fs::remove_file(&self.lock_path);
    }
}

// A session's socket/named pipe and its session-info cache folder are named by a short, stable
// session id rather than by the session's name, so renaming a session renames nothing on disk
// (Windows named pipes cannot be renamed). The session index maps names to ids. Sessions it
// doesn't know (started by versions from before ids) use their name as their id.

/// Generate a new session id: a short random hex string (48 bits of a UUID v4). It is kept to
/// SESSION_ID_LENGTH bytes so that the socket path stays within the platform limit (104 bytes on
/// macOS) even under a long temp dir, which a full 36-char UUID would overflow.
/// `SessionIndex::register` guards against the (astronomically unlikely) collision.
pub fn generate_session_id() -> String {
    let bytes = Uuid::new_v4().into_bytes();
    let mut id = String::with_capacity(crate::consts::SESSION_ID_LENGTH);
    for byte in &bytes[..crate::consts::SESSION_ID_LENGTH / 2] {
        id.push_str(&format!("{:02x}", byte));
    }
    id
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Register a session that is about to start and return the id to name its socket by. A session
/// being resurrected keeps its id, and so its cache folder. Without a usable session index the
/// session is named by its name, as before ids existed.
pub fn register_session(name: &str) -> String {
    match SessionIndex::open_default().and_then(|index| index.register(name, now_secs())) {
        Ok(id) => id,
        Err(e) => {
            log::error!(
                "Failed to register session {:?} in the session index, naming its socket after it: {}",
                name,
                e
            );
            name.to_owned()
        },
    }
}

/// Record a session's new name. Its socket and cache folder keep their id-based names.
pub fn rename_session(session_id: &str, new_name: &str) {
    if let Err(error) = try_rename_session(session_id, new_name) {
        log::error!(
            "Failed to record the new name of session {:?} in the session index: {}",
            session_id,
            error
        );
    }
}

/// Record a session's new name and report failures to the caller.
pub fn try_rename_session(session_id: &str, new_name: &str) -> session_index::Result<()> {
    SessionIndex::open_default()?.rename_by_id(session_id, new_name, now_secs())
}

/// The id of the session with this name, if the session index knows it. Callers fall back to the
/// name itself, which is the id of sessions from before ids.
pub fn resolve_session_id(name: &str) -> Option<String> {
    session_index::session_id_for_name(name)
}

/// The socket path of the session with this name, if the session index knows it.
pub fn resolve_session_socket_path(name: &str) -> Option<PathBuf> {
    resolve_session_id(name).map(|id| TESSERA_SOCK_DIR.join(id))
}

/// The name of the session with this id (a socket or cache folder name), or the id itself for
/// sessions from before ids.
pub fn display_name_for_session_id(id: &str) -> String {
    session_index::session_name_for_id(id).unwrap_or_else(|| id.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneSession {
    Running(String),
    Ended(String),
    Unknown,
}

impl PaneSession {
    pub fn ended_message(name: &str) -> String {
        format!("The session this pane belonged to ('{}') has ended.", name)
    }
}

pub fn this_panes_session() -> PaneSession {
    let Some(id) = envs::get_session_id() else {
        return PaneSession::Unknown;
    };
    let running: Vec<String> = get_sessions()
        .unwrap_or_default()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    pane_session_from(
        Some(id),
        envs::get_session_name().ok(),
        session_index::session_name_for_id,
        session_index::session_id_for_name,
        &running,
    )
}

pub fn pane_session_from(
    id: Option<String>,
    name: Option<String>,
    name_for_id: impl Fn(&str) -> Option<String>,
    id_for_name: impl Fn(&str) -> Option<String>,
    running: &[String],
) -> PaneSession {
    let Some(id) = id.filter(|id| !id.is_empty()) else {
        return PaneSession::Unknown;
    };
    let current = name_for_id(&id).unwrap_or_else(|| id.clone());
    let same_session = id_for_name(&current).unwrap_or_else(|| current.clone()) == id;
    if same_session && running.contains(&current) {
        PaneSession::Running(current)
    } else {
        PaneSession::Ended(name.unwrap_or(current))
    }
}

fn session_name(names_by_id: &HashMap<String, String>, id: String) -> String {
    names_by_id.get(&id).cloned().unwrap_or(id)
}

pub fn get_sessions() -> Result<Vec<(String, Duration)>, io::ErrorKind> {
    Ok(session_socket_candidates()?
        .into_iter()
        .filter(|session| assert_socket(&session.id))
        .map(|session| (session.name, session.age))
        .collect())
}

pub struct SessionSocketCandidate {
    pub id: String,
    pub name: String,
    pub age: Duration,
}

/// Enumerate local endpoints and their display names without waiting for IPC replies.
pub fn session_socket_candidates() -> Result<Vec<SessionSocketCandidate>, io::ErrorKind> {
    let files = match fs::read_dir(&*TESSERA_SOCK_DIR) {
        Ok(files) => files,
        Err(err) if io::ErrorKind::NotFound != err.kind() => return Err(err.kind()),
        Err(_) => return Ok(vec![]),
    };
    let names_by_id = session_index::session_names_by_id();
    Ok(files
        .flatten()
        .filter_map(|file| {
            let id = file.file_name().into_string().ok()?;
            if crate::consts::is_internal_session_name(&id)
                || !file.file_type().is_ok_and(|kind| is_ipc_socket(&kind))
            {
                return None;
            }
            // Modification time is the fallback on platforms without creation times.
            let age = file
                .metadata()
                .ok()
                .and_then(|metadata| metadata.created().ok().or_else(|| metadata.modified().ok()))
                .and_then(|created| created.elapsed().ok())
                .unwrap_or_default();
            let name = names_by_id.get(&id).cloned().unwrap_or_else(|| id.clone());
            Some(SessionSocketCandidate { id, name, age })
        })
        .collect())
}

pub fn get_resurrectable_sessions() -> Vec<(String, Duration)> {
    saved_session_entries()
        .into_iter()
        .map(|session| (session.name, session.age))
        .collect()
}

pub struct SavedSessionCandidate {
    pub id: String,
    pub name: String,
    age: Duration,
}

/// Capture the exact identities covered by a bulk deletion before prompting.
pub fn saved_sessions_for_deletion(force: bool) -> Vec<SavedSessionCandidate> {
    let mut saved = saved_session_entries();
    if !force {
        let live_ids: HashSet<_> = session_socket_candidates()
            .unwrap_or_default()
            .into_iter()
            .filter(|session| assert_socket(&session.id))
            .map(|session| session.id)
            .collect();
        saved.retain(|session| !live_ids.contains(&session.id));
    }
    saved.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.id.cmp(&right.id))
    });
    saved
}

fn saved_session_entries() -> Vec<SavedSessionCandidate> {
    let saved = crate::saved_sessions::SavedSessions::default();
    let can_discover = saved.discovery_filter();
    match fs::read_dir(&*TESSERA_SESSION_INFO_CACHE_DIR) {
        Ok(files_in_session_info_folder) => {
            let names_by_id = session_index::session_names_by_id();
            let files_that_are_folders = files_in_session_info_folder
                .filter_map(|f| f.ok().map(|f| f.path()))
                .filter(|f| f.is_dir());
            files_that_are_folders
                .filter_map(|folder| {
                    let layout_file = folder.join(session_index::SESSION_LAYOUT_FILE_NAME);
                    let metadata = fs::symlink_metadata(layout_file).ok()?;
                    let id = folder.file_name()?.to_str()?;
                    if !metadata.is_file() || !can_discover(id) {
                        return None;
                    }
                    let age = metadata
                        .created()
                        .or_else(|_| metadata.modified())
                        .and_then(|time| time.elapsed().map_err(io::Error::other))
                        .unwrap_or_default();
                    Some(SavedSessionCandidate {
                        name: session_name(&names_by_id, id.to_owned()),
                        id: id.to_owned(),
                        age: Duration::from_secs(age.as_secs()),
                    })
                })
                .collect()
        },
        Err(e) => {
            log::error!(
                "Failed to read session_info cache folder: \"{:?}\": {:?}",
                &*TESSERA_SESSION_INFO_CACHE_DIR,
                e
            );
            vec![]
        },
    }
}

pub fn get_resurrectable_session_names() -> Vec<String> {
    saved_session_entries()
        .into_iter()
        .map(|session| session.name)
        .collect()
}

pub fn get_sessions_sorted_by_mtime() -> anyhow::Result<Vec<String>> {
    match fs::read_dir(&*TESSERA_SOCK_DIR) {
        Ok(files) => {
            let names_by_id = session_index::session_names_by_id();
            let mut sessions_with_mtime: Vec<(String, SystemTime)> = Vec::new();
            for file in files {
                let file = file?;
                let file_name = file.file_name().into_string().unwrap();
                let file_modified_at = file.metadata()?.modified()?;
                if !crate::consts::is_internal_session_name(&file_name)
                    && is_ipc_socket(&file.file_type()?)
                    && assert_socket(&file_name)
                {
                    sessions_with_mtime
                        .push((session_name(&names_by_id, file_name), file_modified_at));
                }
            }
            sessions_with_mtime.sort_by_key(|x| x.1); // the oldest one will be the first

            let sessions = sessions_with_mtime.iter().map(|x| x.0.clone()).collect();
            Ok(sessions)
        },
        Err(err) if io::ErrorKind::NotFound != err.kind() => Err(err.into()),
        Err(_) => Ok(Vec::with_capacity(0)),
    }
}

/// Probe a session socket to check if a server is alive.
///
/// On Unix, connects and sends a `ConnStatus` message to verify the server responds.
/// On Windows, reads the server PID from the marker file and checks process liveness.
#[cfg(unix)]
fn assert_socket(name: &str) -> bool {
    use crate::consts::ipc_connect;
    let path = &*TESSERA_SOCK_DIR.join(name);
    match ipc_connect(path) {
        Ok(stream) => {
            // a wedged server accepts connections but never replies; without a
            // read timeout `tessera ls` would block forever on recv below
            {
                use interprocess::local_socket::prelude::*;
                let _ = stream.set_recv_timeout(Some(std::time::Duration::from_secs(5)));
            }
            let mut sender: IpcSenderWithContext<ClientToServerMsg> =
                IpcSenderWithContext::new(stream);
            let _ = sender.send_client_msg(ClientToServerMsg::ConnStatus);
            let mut receiver: IpcReceiverWithContext<ServerToClientMsg> = sender.get_receiver();
            match receiver.recv_server_msg() {
                Some((ServerToClientMsg::Connected, _)) => true,
                None | Some((_, _)) => false,
            }
        },
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
            drop(fs::remove_file(path));
            false
        },
        Err(_) => false,
    }
}

/// On Windows, checks the server process and pipe and cleans up stale markers.
#[cfg(windows)]
fn assert_socket(name: &str) -> bool {
    assert_windows_socket(&TESSERA_SOCK_DIR.join(name))
}

#[cfg(windows)]
fn assert_windows_socket(path: &Path) -> bool {
    if session_endpoint_is_stale(path, false) {
        let _ = fs::remove_file(path);
        return false;
    }
    true
}

#[cfg(windows)]
fn windows_session_process_alive(path: &Path) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    let pid_str = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(_) => return false,
    };
    let pid: u32 = match pid_str.trim().parse() {
        Ok(p) => p,
        Err(_) => return false,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            false
        } else {
            CloseHandle(handle);
            true
        }
    }
}

#[cfg(not(any(unix, windows)))]
fn assert_socket(_name: &str) -> bool {
    true
}

pub fn print_sessions(
    mut sessions: Vec<(String, Duration, bool)>,
    no_formatting: bool,
    short: bool,
    reverse: bool,
) {
    // (session_name, timestamp, is_dead)
    let curr_session = envs::get_session_name().unwrap_or_else(|_| "".into());
    sessions.sort_by(|a, b| {
        if reverse {
            // sort by `Duration` ascending (newest would be first)
            a.1.cmp(&b.1)
        } else {
            b.1.cmp(&a.1)
        }
    });
    sessions
        .iter()
        .for_each(|(session_name, timestamp, is_dead)| {
            if short {
                println!("{}", session_name);
                return;
            }
            if no_formatting {
                let suffix = if curr_session == *session_name {
                    "(current)".to_string()
                } else if *is_dead {
                    "(EXITED - attach to resurrect)".to_string()
                } else {
                    String::new()
                };
                let timestamp = format!("[Created {} ago]", format_duration(*timestamp));
                println!("{} {} {}", session_name, timestamp, suffix);
            } else {
                let formatted_session_name = format!("\u{1b}[32;1m{}\u{1b}[m", session_name);
                let suffix = if curr_session == *session_name {
                    "(current)".to_string()
                } else if *is_dead {
                    "(\u{1b}[31;1mEXITED\u{1b}[m - attach to resurrect)".to_string()
                } else {
                    String::new()
                };
                let timestamp = format!(
                    "[Created \u{1b}[35;1m{}\u{1b}[m ago]",
                    format_duration(*timestamp)
                );
                println!("{} {} {}", formatted_session_name, timestamp, suffix);
            }
        })
}

pub fn print_sessions_with_index(sessions: Vec<String>) {
    let curr_session = envs::get_session_name().unwrap_or_else(|_| "".into());
    for (i, session) in sessions.iter().enumerate() {
        let suffix = if curr_session == *session {
            " (current)"
        } else {
            ""
        };
        println!("{}: {}{}", i, session, suffix);
    }
}

pub enum ActiveSession {
    None,
    One(String),
    Many,
}

pub fn get_active_session() -> ActiveSession {
    match get_sessions() {
        Ok(sessions) if sessions.is_empty() => ActiveSession::None,
        Ok(mut sessions) if sessions.len() == 1 => ActiveSession::One(sessions.pop().unwrap().0),
        Ok(_) => ActiveSession::Many,
        Err(e) => {
            eprintln!("Error occurred: {:?}", e);
            process::exit(1);
        },
    }
}

pub fn kill_session(name: &str) {
    let path = &*resolve_session_socket_path(name).unwrap_or_else(|| TESSERA_SOCK_DIR.join(name));
    if let Err(e) = send_kill_session(path) {
        eprintln!("Error occurred: {:?}", e);
        process::exit(1);
    }
}

/// On Windows the server answers on the connection's reply pipe, and waiting for that answer
/// keeps the request from being dropped before the server has read it.
#[cfg(windows)]
pub fn send_kill_session(path: &std::path::Path) -> std::io::Result<()> {
    let (stream, reply_stream) = crate::pipe_pairs::connect_pair(path)?;
    let _ = IpcSenderWithContext::<ClientToServerMsg>::new(stream)
        .send_client_msg(ClientToServerMsg::KillSession);
    let mut receiver: IpcReceiverWithContext<ServerToClientMsg> =
        IpcReceiverWithContext::new(reply_stream);
    let _ = receiver.recv_server_msg();
    Ok(())
}

#[cfg(not(windows))]
pub fn send_kill_session(path: &std::path::Path) -> std::io::Result<()> {
    let stream = crate::consts::ipc_connect(path)?;
    let _ = IpcSenderWithContext::<ClientToServerMsg>::new(stream)
        .send_client_msg(ClientToServerMsg::KillSession);
    Ok(())
}

pub fn delete_session(name: &str, force: bool) {
    // The socket and the cache folder are named by the session id; the index row by the name.
    let session_id = match resolve_session_id(name) {
        Some(id) => id,
        None => {
            if display_name_for_session_id(name) != name {
                eprintln!("Session: {:?} not found.", name);
                process::exit(2);
            }
            name.to_owned()
        },
    };
    remove_session(&session_id, name, force, false);
}

pub fn delete_session_if_present(session: &SavedSessionCandidate, force: bool) {
    remove_session(&session.id, &session.name, force, true);
}

fn remove_session(session_id: &str, name: &str, force: bool, ignore_missing: bool) {
    if let Err(e) = validate_session_folder_name(session_id) {
        eprintln!("{}", e);
        process::exit(1);
    }
    let store = crate::saved_sessions::SavedSessions::default();
    if force && store.can_stop_for_removal(session_id) {
        let _ = send_kill_session(&TESSERA_SOCK_DIR.join(session_id));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let removed = loop {
        match store.remove_saved(session_id) {
            Err(error)
                if (error.kind() == io::ErrorKind::ResourceBusy
                    || (force
                        && matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::AddrInUse
                        )))
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(25));
            },
            result => break result,
        }
    };
    match removed {
        Ok(true) => println!("Session: {:?} successfully deleted.", name),
        Ok(false) if ignore_missing => {},
        Ok(false) => {
            eprintln!("Session: {:?} not found.", name);
            process::exit(2);
        },
        Err(error)
            if ignore_missing
                && !force
                && matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::AddrInUse
                ) => {},
        Err(error) => {
            eprintln!("Failed to remove session {:?}: {error}", name);
            process::exit(1);
        },
    }
}

pub fn list_sessions(no_formatting: bool, short: bool, reverse: bool) {
    let exit_code = match get_sessions() {
        Ok(running_sessions) => {
            let resurrectable_sessions = get_resurrectable_sessions();
            let mut all_sessions: HashMap<String, (Duration, bool)> = resurrectable_sessions
                .iter()
                .map(|(name, timestamp)| (name.clone(), (*timestamp, true)))
                .collect();
            for (session_name, duration) in running_sessions {
                all_sessions.insert(session_name.clone(), (duration, false));
            }
            if all_sessions.is_empty() {
                eprintln!("No active tessera sessions found.");
                1
            } else {
                print_sessions(
                    all_sessions
                        .iter()
                        .map(|(name, (timestamp, is_dead))| (name.clone(), *timestamp, *is_dead))
                        .collect(),
                    no_formatting,
                    short,
                    reverse,
                );
                0
            }
        },
        Err(e) => {
            eprintln!("Error occurred: {:?}", e);
            1
        },
    };
    process::exit(exit_code);
}

#[derive(Debug, Clone)]
pub enum SessionNameMatch {
    AmbiguousPrefix(Vec<String>),
    UniquePrefix(String),
    Exact(String),
    None,
}

pub fn match_session_name(prefix: &str) -> Result<SessionNameMatch, io::ErrorKind> {
    let sessions = get_sessions()?;

    let filtered_sessions: Vec<_> = sessions
        .iter()
        .filter(|s| s.0.starts_with(prefix))
        .collect();

    if filtered_sessions.iter().any(|s| s.0 == prefix) {
        return Ok(SessionNameMatch::Exact(prefix.to_string()));
    }

    Ok({
        match &filtered_sessions[..] {
            [] => SessionNameMatch::None,
            [s] => SessionNameMatch::UniquePrefix(s.0.to_string()),
            _ => SessionNameMatch::AmbiguousPrefix(
                filtered_sessions.into_iter().map(|s| s.0.clone()).collect(),
            ),
        }
    })
}

pub fn session_exists(name: &str) -> Result<bool, io::ErrorKind> {
    match match_session_name(name) {
        Ok(SessionNameMatch::Exact(_)) => Ok(true),
        Ok(_) => Ok(false),
        Err(e) => Err(e),
    }
}

// if the session is resurrecable, the returned layout is the one to be used to resurrect it
pub fn resurrection_layout(session_name_to_resurrect: &str) -> Result<Option<Layout>, String> {
    let session_id = resolve_session_id(session_name_to_resurrect)
        .unwrap_or_else(|| session_name_to_resurrect.to_owned());
    resurrection_layout_by_id(&session_id)
}

pub fn resurrection_layout_by_id(session_id: &str) -> Result<Option<Layout>, String> {
    let Some(layout_file_name) =
        crate::saved_sessions::SavedSessions::default().discover_layout(session_id)
    else {
        return Ok(None);
    };
    let raw_layout = match std::fs::read_to_string(&layout_file_name) {
        Ok(raw_layout) => raw_layout,
        Err(_e) => {
            return Ok(None);
        },
    };
    match Layout::from_kdl(
        &raw_layout,
        Some(layout_file_name.display().to_string()),
        None,
        None,
    ) {
        Ok(layout) => Ok(Some(layout)),
        Err(e) => {
            let error_text = crate::input::keybind_presets::config_error_text(&e);
            log::error!(
                "Failed to parse resurrection layout file {}: {}",
                layout_file_name.display(),
                error_text
            );
            Err(format!(
                "Failed to parse resurrection layout file {}: {}.",
                layout_file_name.display(),
                error_text
            ))
        },
    }
}

pub fn assert_session(name: &str) {
    match session_exists(name) {
        Ok(result) => {
            if result {
                return;
            } else {
                println!("No session named {:?} found.", name);
                if let Some(sugg) = get_sessions()
                    .unwrap()
                    .iter()
                    .map(|s| s.0.clone())
                    .collect::<Vec<_>>()
                    .suggest(name)
                {
                    println!("  help: Did you mean `{}`?", sugg);
                }
            }
        },
        Err(e) => {
            eprintln!("Error occurred: {:?}", e);
        },
    };
    process::exit(1);
}

pub fn assert_dead_session(name: &str, force: bool) {
    match session_exists(name) {
        Ok(exists) => {
            if exists && !force {
                println!(
                    "A session by the name {:?} exists and is active, use --force to delete it.",
                    name
                )
            } else if exists && force {
                println!("A session by the name {:?} exists and is active, but will be force killed and deleted.", name);
                return;
            } else {
                return;
            }
        },
        Err(e) => {
            eprintln!("Error occurred: {:?}", e);
        },
    };
    process::exit(1);
}

pub fn validate_session_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err(
            "Session name cannot be empty. Please provide a specific session name.".to_string(),
        );
    }
    if name == "." || name == ".." {
        return Err(format!("Invalid session name: \"{}\".", name));
    }
    if name.contains('/') {
        return Err("Session name cannot contain '/'.".to_string());
    }
    #[cfg(windows)]
    if name.contains('\\') {
        return Err("Session name cannot contain '\\'.".to_string());
    }
    #[cfg(windows)]
    if let Some(problem) = windows_file_name_problem(name) {
        return Err(problem);
    }
    Ok(())
}

/// Why Windows can't use `name` as a file name, which a session's socket falls back to when the
/// session index can't be written.
#[cfg(windows)]
fn windows_file_name_problem(name: &str) -> Option<String> {
    if let Some(c) = name
        .chars()
        .find(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Some(format!("Session name cannot contain {:?}.", c));
    }
    if name.ends_with(['.', ' ']) {
        return Some("Session name cannot end with a dot or a space.".to_string());
    }
    // Device names are reserved even with an extension, as in "nul.txt".
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_uppercase();
    let letters: Vec<char> = stem.chars().collect();
    let numbered_device = letters.len() == 4
        && matches!(letters[..3], ['C', 'O', 'M'] | ['L', 'P', 'T'])
        && matches!(letters[3], '0'..='9' | '¹' | '²' | '³');
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered_device {
        return Some(format!(
            "Session name cannot be {:?}: Windows reserves that name.",
            name
        ));
    }
    None
}

pub fn validate_session_folder_name(name: &str) -> Result<(), String> {
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(std::path::Component::Normal(component)), None)
            if component == std::ffi::OsStr::new(name) =>
        {
            Ok(())
        },
        _ => Err(format!("Invalid session name or id: {:?}.", name)),
    }
}

pub fn assert_session_ne(name: &str) {
    if let Err(e) = validate_session_name(name) {
        eprintln!("{}", e);
        process::exit(1);
    }

    match session_exists(name) {
        Ok(result) if !result => {
            let resurrectable_sessions = get_resurrectable_session_names();
            if resurrectable_sessions.iter().find(|s| s == &name).is_some() {
                println!("Session with name {:?} already exists, but is dead. Use the attach command to resurrect it or, the delete-session command to kill it or specify a different name.", name);
            } else {
                return
            }
        }
        Ok(_) => println!("Session with name {:?} already exists. Use attach command to connect to it or specify a different name.", name),
        Err(e) => eprintln!("Error occurred: {:?}", e),
    };
    process::exit(1);
}

pub fn session_listing_error_message(kind: io::ErrorKind) -> String {
    format!(
        "Failed to list existing Tessera sessions in the socket directory:\n  {}\n\n\
         Reason: {}\n\n\
         This usually means the directory (or one of its parents) is not readable \
         by the current user - for example if $TESSERA_SOCKET_DIR or $XDG_RUNTIME_DIR \
         points to a directory you do not own.\n\
         To fix this, set a readable and writable socket directory, eg.:\n  \
         TESSERA_SOCKET_DIR=/tmp/{}-$USER {}",
        TESSERA_SOCK_DIR.display(),
        io::Error::from(kind),
        crate::distribution::name(),
        crate::distribution::name()
    )
}

#[derive(PartialEq, Eq)]
pub(crate) struct PeerEndpointStamp {
    modified: SystemTime,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

impl PeerEndpointStamp {
    pub(crate) fn read(path: &Path) -> Option<Self> {
        Self::from_metadata(&fs::metadata(path).ok()?)
    }

    fn from_metadata(metadata: &fs::Metadata) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        Some(Self {
            modified: metadata.modified().ok()?,
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
        })
    }

    fn identity(&self) -> String {
        let modified = format!("{:?}", self.modified);
        #[cfg(unix)]
        let modified = format!("{}:{}:{modified}", self.device, self.inode);
        modified
    }
}

/// Read the same live endpoint identity that appears in the session inventory.
pub fn session_endpoint_stamp(path: &Path) -> Option<String> {
    PeerEndpointStamp::read(path).map(|stamp| stamp.identity())
}

// A protocol reply establishes that an unregistered socket belongs to a
// Tessera peer. The endpoint stamp ties the evidence to that socket.
static CONFIRMED_PEER_ENDPOINTS: Mutex<BTreeMap<PathBuf, PeerEndpointStamp>> =
    Mutex::new(BTreeMap::new());

pub(crate) fn confirm_peer_endpoint(path: PathBuf, stamp: PeerEndpointStamp) {
    CONFIRMED_PEER_ENDPOINTS.lock().unwrap().insert(path, stamp);
}

fn peer_endpoint_is_confirmed(path: &Path, stamp: Option<&PeerEndpointStamp>) -> bool {
    let Some(stamp) = stamp else {
        return false;
    };
    CONFIRMED_PEER_ENDPOINTS.lock().unwrap().get(path) == Some(stamp)
}

#[cfg(unix)]
static LIVE_SOCKETS: Mutex<BTreeMap<PathBuf, (u64, u64, Instant)>> = Mutex::new(BTreeMap::new());

#[cfg(unix)]
pub(crate) fn session_endpoint_is_stale(path: &Path, use_cached_probe: bool) -> bool {
    use socket2::{Domain, SockAddr, Socket, Type};
    use std::os::unix::fs::MetadataExt;

    // Polling readers share positive probes for one peer discovery interval.
    // A replacement socket at the same path still gets its own probe.
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => return error.kind() == io::ErrorKind::NotFound,
    };
    let mut live_sockets = LIVE_SOCKETS.lock().unwrap();
    if use_cached_probe
        && live_sockets
            .get(path)
            .is_some_and(|&(device, inode, _)| device == metadata.dev() && inode == metadata.ino())
    {
        return false;
    }
    // This scan runs while a sidebar is visible. Never wait for a peer's
    // accept queue or a protocol reply just to rule out an abandoned socket.
    let result = (|| {
        let socket = Socket::new(Domain::UNIX, Type::STREAM, None)?;
        socket.set_nonblocking(true)?;
        socket.connect(&SockAddr::unix(path)?)
    })();
    if result.is_ok() {
        live_sockets.insert(
            path.to_path_buf(),
            (metadata.dev(), metadata.ino(), Instant::now()),
        );
    }
    let stale = result.is_err_and(|error| {
        matches!(
            error.kind(),
            io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
        )
    });
    if stale {
        live_sockets.remove(path);
    }
    stale
}

#[cfg(windows)]
pub(crate) fn session_endpoint_is_stale(path: &Path, _use_cached_probe: bool) -> bool {
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
    };
    use windows_sys::Win32::System::Pipes::{WaitNamedPipeW, NMPWAIT_NOWAIT};

    if !windows_session_process_alive(path) {
        return true;
    }
    // Match the GenericNamespaced address used by ipc_bind. A busy pipe
    // still belongs to a live process, so only a missing pipe is stale.
    let pipe: Vec<u16> = format!(r"\\.\pipe\{}", path.to_string_lossy())
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        WaitNamedPipeW(pipe.as_ptr(), NMPWAIT_NOWAIT) == 0
            && matches!(GetLastError(), ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND)
    }
}

#[cfg(all(test, windows))]
#[test]
fn a_windows_marker_outliving_its_pipe_is_stale_even_if_its_pid_is_alive() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("peer");
    let listener = crate::consts::ipc_bind(&path).unwrap();
    assert!(!session_endpoint_is_stale(&path, false));
    assert!(assert_windows_socket(&path));
    drop(listener);

    assert!(windows_session_process_alive(&path));
    assert!(session_endpoint_is_stale(&path, false));
    assert!(!assert_windows_socket(&path));
    assert!(!path.exists());
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn session_endpoint_is_stale(_path: &Path, _use_cached_probe: bool) -> bool {
    false
}

pub fn read_live_session_states(
    current_session_name: &str,
    sock_dir: &Path,
    session_info_cache_dir: &Path,
) -> BTreeMap<String, SessionInfo> {
    read_live_session_states_with_probes(
        current_session_name,
        sock_dir,
        session_info_cache_dir,
        false,
    )
}

fn read_live_session_states_with_probes(
    current_session_name: &str,
    sock_dir: &Path,
    session_info_cache_dir: &Path,
    use_cached_probes: bool,
) -> BTreeMap<String, SessionInfo> {
    #[cfg(unix)]
    LIVE_SOCKETS
        .lock()
        .unwrap()
        .retain(|_, (_, _, seen)| seen.elapsed() < Duration::from_secs(5));
    let mut other_session_names = vec![];
    let mut session_infos_on_machine = BTreeMap::new();
    if let Ok(files) = fs::read_dir(sock_dir) {
        files.for_each(|file| {
            if let Ok(file) = file {
                if let Ok(file_name) = file.file_name().into_string() {
                    if !crate::consts::is_internal_session_name(&file_name)
                        && file
                            .file_type()
                            .map(|file_type| is_ipc_socket(&file_type))
                            .unwrap_or(false)
                    {
                        let metadata = file.metadata().ok();
                        let creation_time = metadata
                            .as_ref()
                            .and_then(|f| f.created().ok().or_else(|| f.modified().ok()))
                            .and_then(|d| d.elapsed().ok())
                            .unwrap_or_default();
                        let stamp = metadata.as_ref().and_then(PeerEndpointStamp::from_metadata);
                        other_session_names.push((file_name, creation_time, stamp));
                    }
                }
            }
        });
        CONFIRMED_PEER_ENDPOINTS
            .lock()
            .unwrap()
            .retain(|path, _| path.parent() != Some(sock_dir) || path.try_exists().unwrap_or(true));
    }

    let names_by_id = session_index::session_names_by_id();
    for (session_id, creation_time, stamp) in other_session_names {
        let registered_name = names_by_id.get(&session_id);
        let known_local =
            registered_name.map_or(session_id.as_str(), String::as_str) == current_session_name;
        let socket = sock_dir.join(&session_id);
        let session_cache_file_name = session_info_cache_dir
            .join(&session_id)
            .join("session-metadata.kdl");
        let info = fs::metadata(&session_cache_file_name)
            .is_ok_and(|metadata| metadata.is_file())
            .then(|| fs::read_to_string(&session_cache_file_name).ok())
            .flatten()
            .and_then(|raw| SessionInfo::from_string(&raw, current_session_name).ok());
        if !known_local
            && registered_name.is_none()
            && info.is_none()
            && !peer_endpoint_is_confirmed(&socket, stamp.as_ref())
        {
            continue;
        }
        if !known_local && session_endpoint_is_stale(&socket, use_cached_probes) {
            continue;
        }
        let mut info = info.unwrap_or_else(|| SessionInfo::new(session_id.clone()));
        // The stored label may differ from the name clients can attach to.
        info.name.clone_from(registered_name.unwrap_or(&session_id));
        info.session_id = Some(session_id);
        info.endpoint_stamp = stamp.map(|stamp| stamp.identity());
        info.is_current_session = info.name == current_session_name;
        info.creation_time = creation_time;
        session_infos_on_machine.insert(info.name.clone(), info);
    }
    session_infos_on_machine
}

pub fn read_live_session_states_default_dirs(
    current_session_name: &str,
) -> BTreeMap<String, SessionInfo> {
    // Background polling can reuse successful probes for one discovery interval.
    read_live_session_states_with_probes(
        current_session_name,
        &TESSERA_SOCK_DIR,
        &TESSERA_SESSION_INFO_CACHE_DIR,
        true,
    )
}

pub fn generate_unique_session_name() -> Option<String> {
    let sessions = get_sessions().map(|sessions| {
        sessions
            .iter()
            .map(|s| s.0.clone())
            .collect::<Vec<String>>()
    });
    let dead_sessions = get_resurrectable_session_names();
    let sessions = match sessions {
        Ok(sessions) => sessions,
        Err(kind) => {
            eprintln!("{}", session_listing_error_message(kind));
            return None;
        },
    };

    get_name_generator()
        .take(1000)
        .find(|name| !sessions.contains(name) && !dead_sessions.contains(name))
}

/// Create a new random name generator
///
/// Used to provide a memorable handle for a session when users don't specify a session name when the session is
/// created.
///
/// Uses the list of adjectives and nouns defined below, with the intention of avoiding unfortunate
/// and offensive combinations. Care should be taken when adding or removing to either list due to the birthday paradox/
/// hash collisions, e.g. with 4096 unique names, the likelihood of a collision in 10 session names is 1%.
pub fn get_name_generator() -> impl Iterator<Item = String> {
    names::Generator::new(ADJECTIVES, NOUNS, names::Name::Plain)
}

/// Generates a random human-readable name using curated adjectives and nouns.
/// Returns a single name in the format: AdjectiveNoun (e.g., "BraveRustacean")
pub fn generate_random_name() -> String {
    get_name_generator().next().unwrap()
}

const ADJECTIVES: &[&str] = &[
    "adamant",
    "adept",
    "adventurous",
    "arcadian",
    "auspicious",
    "awesome",
    "blossoming",
    "brave",
    "charming",
    "chatty",
    "circular",
    "considerate",
    "cubic",
    "curious",
    "delighted",
    "didactic",
    "diligent",
    "effulgent",
    "erudite",
    "excellent",
    "exquisite",
    "fabulous",
    "fascinating",
    "friendly",
    "glowing",
    "gracious",
    "gregarious",
    "hopeful",
    "implacable",
    "inventive",
    "joyous",
    "judicious",
    "jumping",
    "kind",
    "likable",
    "loyal",
    "lucky",
    "marvellous",
    "mellifluous",
    "nautical",
    "oblong",
    "outstanding",
    "polished",
    "polite",
    "profound",
    "quadratic",
    "quiet",
    "rectangular",
    "remarkable",
    "rusty",
    "sensible",
    "sincere",
    "sparkling",
    "splendid",
    "stellar",
    "tenacious",
    "tremendous",
    "triangular",
    "undulating",
    "unflappable",
    "unique",
    "verdant",
    "vitreous",
    "wise",
    "zippy",
];

const NOUNS: &[&str] = &[
    "aardvark",
    "accordion",
    "apple",
    "apricot",
    "bee",
    "brachiosaur",
    "cactus",
    "capsicum",
    "clarinet",
    "cowbell",
    "crab",
    "cuckoo",
    "cymbal",
    "diplodocus",
    "donkey",
    "drum",
    "duck",
    "echidna",
    "elephant",
    "foxglove",
    "galaxy",
    "glockenspiel",
    "goose",
    "hill",
    "horse",
    "iguanodon",
    "jellyfish",
    "kangaroo",
    "lake",
    "lemon",
    "lemur",
    "magpie",
    "megalodon",
    "mountain",
    "mouse",
    "muskrat",
    "newt",
    "oboe",
    "ocelot",
    "orange",
    "panda",
    "peach",
    "pepper",
    "petunia",
    "pheasant",
    "piano",
    "pigeon",
    "platypus",
    "quasar",
    "rhinoceros",
    "river",
    "rustacean",
    "salamander",
    "sitar",
    "stegosaurus",
    "tambourine",
    "tiger",
    "tomato",
    "triceratops",
    "ukulele",
    "viola",
    "weasel",
    "xylophone",
    "yak",
    "zebra",
];

#[cfg(test)]
mod session_id_tests {
    use super::*;

    #[test]
    fn generated_id_is_short_hex() {
        let id = generate_session_id();
        assert_eq!(id.len(), crate::consts::SESSION_ID_LENGTH);
        assert!(
            id.bytes().all(|b| b.is_ascii_hexdigit()),
            "id should be hex: {}",
            id
        );
        assert_ne!(id, generate_session_id());
    }

    fn index(entries: &[(&str, &str)]) -> HashMap<String, String> {
        entries
            .iter()
            .map(|(id, name)| (id.to_string(), name.to_string()))
            .collect()
    }

    fn resolve(
        id: Option<&str>,
        name: &str,
        names_by_id: &HashMap<String, String>,
        running: &[&str],
    ) -> PaneSession {
        let running: Vec<String> = running.iter().map(|name| name.to_string()).collect();
        pane_session_from(
            id.map(str::to_owned),
            Some(name.to_owned()),
            |id| names_by_id.get(id).cloned(),
            |name| {
                names_by_id
                    .iter()
                    .find(|(_, known)| known.as_str() == name)
                    .map(|(id, _)| id.clone())
            },
            &running,
        )
    }

    #[test]
    fn a_pane_of_a_running_session_reaches_it_by_its_name() {
        let names = index(&[("a1", "work")]);
        assert_eq!(
            resolve(Some("a1"), "work", &names, &["work"]),
            PaneSession::Running("work".to_owned())
        );
    }

    #[test]
    fn a_pane_of_a_renamed_session_reaches_it_by_its_new_name() {
        let names = index(&[("a1", "renamed")]);
        assert_eq!(
            resolve(Some("a1"), "work", &names, &["renamed"]),
            PaneSession::Running("renamed".to_owned())
        );
    }

    #[test]
    fn a_session_that_took_the_old_name_is_never_reached_from_a_renamed_sessions_pane() {
        let names = index(&[("a1", "renamed"), ("b2", "work")]);
        assert_eq!(
            resolve(Some("a1"), "work", &names, &["renamed", "work"]),
            PaneSession::Running("renamed".to_owned())
        );
    }

    #[test]
    fn a_pane_of_an_ended_session_is_not_sent_to_whichever_session_runs() {
        let names = index(&[("b2", "work")]);
        assert_eq!(
            resolve(Some("a1"), "work", &names, &["work"]),
            PaneSession::Ended("work".to_owned())
        );
        let names = index(&[("a1", "work")]);
        assert_eq!(
            resolve(Some("a1"), "work", &names, &["other"]),
            PaneSession::Ended("work".to_owned())
        );
    }

    #[test]
    fn a_session_from_before_ids_is_its_own_id() {
        assert_eq!(
            resolve(Some("work"), "work", &HashMap::new(), &["work"]),
            PaneSession::Running("work".to_owned())
        );
    }

    #[test]
    fn a_pane_without_an_id_is_left_to_the_name_it_carries() {
        assert_eq!(
            resolve(None, "work", &HashMap::new(), &["work"]),
            PaneSession::Unknown
        );
        assert_eq!(
            resolve(Some(""), "work", &HashMap::new(), &["work"]),
            PaneSession::Unknown
        );
    }
}

#[cfg(test)]
mod session_folder_name_tests {
    use super::*;

    #[test]
    fn session_folder_name_accepts_plain_names() {
        assert!(validate_session_folder_name(&generate_session_id()).is_ok());
        assert!(validate_session_folder_name("my-session").is_ok());
        assert!(validate_session_folder_name("my session.v2").is_ok());
    }

    #[test]
    fn session_folder_name_rejects_paths() {
        for name in [
            "",
            ".",
            "..",
            "../x",
            "../../../../poc",
            "a/b",
            "/abs",
            "a/",
            "./a",
        ] {
            assert!(
                validate_session_folder_name(name).is_err(),
                "should reject {:?}",
                name
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn session_folder_name_rejects_windows_paths() {
        for name in ["..\\x", "a\\b", "C:\\x", "C:x", "\\\\server\\share"] {
            assert!(
                validate_session_folder_name(name).is_err(),
                "should reject {:?}",
                name
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn validate_session_name_rejects_backslash_on_windows() {
        assert!(validate_session_name("a\\b").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn validate_session_name_rejects_what_windows_cannot_name_a_file() {
        for name in [
            "a:b",
            "a*",
            "a?",
            "a\"b",
            "a<b",
            "a>b",
            "a|b",
            "a\tb",
            "trailing.",
            "trailing ",
            "CON",
            "nul",
            "Aux.txt",
            "com1",
            "LPT9.log",
            "COM¹",
            "prn ",
        ] {
            assert!(
                validate_session_name(name).is_err(),
                "should reject {:?}",
                name
            );
        }
        for name in [
            "my-session",
            "con-artist",
            "com10",
            "lpt",
            "nullable",
            ".zj-panel",
            "v1.2",
            "café",
        ] {
            assert!(
                validate_session_name(name).is_ok(),
                "should accept {:?}",
                name
            );
        }
    }
}
