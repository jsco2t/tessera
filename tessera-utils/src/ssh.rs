use crate::attention::SessionAttention;
use crate::data::PaneId;
use crate::remote::{
    clean_remote_text, RemoteAttentionAction, RemoteServerStatus, RemoteSessionSummary,
    MAX_REMOTE_ITEMS_PER_SESSION, MAX_REMOTE_SESSIONS,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt};

const MAX_ALIAS_BYTES: usize = 253;
const MAX_SESSION_BYTES: usize = 512;
const MAX_REQUEST_BYTES: usize = 8192;
const MAX_REPLY_BYTES: usize = 4 * 1024 * 1024;
const MAX_DIAGNOSTIC_BYTES: usize = 16 * 1024;
const QUERY_TIMEOUT: Duration = Duration::from_secs(12);
const FOREGROUND_OPTIONS: [&str; 6] = [
    "-o",
    "SessionType=default",
    "-o",
    "StdinNull=no",
    "-o",
    "ForkAfterAuthentication=no",
];

pub const PEER_MISSING_SESSION: i32 = 41;
pub const PEER_START_FAILED: i32 = 42;
pub const PEER_REQUEST_FAILED: i32 = 43;
pub const PEER_COMMAND: &str = "ssh-peer";

#[derive(Debug)]
pub enum SshError {
    Invalid(String),
    Registry(String),
    Command(io::Error),
    HostKey(String),
    Authentication(String),
    Connection(String),
    MissingSession(String),
    Startup(String),
    Peer(String),
    Timeout,
}

impl SshError {
    pub fn status(&self) -> RemoteServerStatus {
        match self {
            Self::HostKey(_) => RemoteServerStatus::HostKeyRejected,
            Self::Authentication(_) => RemoteServerStatus::LoginNeeded,
            _ => RemoteServerStatus::Offline,
        }
    }
}

impl fmt::Display for SshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => write!(f, "{message}"),
            Self::Registry(message) => write!(f, "Could not update the SSH remote registry: {message}"),
            Self::Command(error) => write!(f, "Could not run OpenSSH: {error}. Check that ssh is installed."),
            Self::HostKey(message) => write!(f, "SSH host verification failed. Verify the host key with its administrator and update known_hosts. {message}"),
            Self::Authentication(message) => write!(f, "SSH authentication failed. Check the SSH user and identity or load the key into your agent. {message}"),
            Self::Connection(message) => write!(f, "SSH connection failed or was lost. Check the connection and retry the same session name. {message}"),
            Self::MissingSession(message) => write!(f, "Remote session was not found. Check its exact name or use --create to start it. {message}"),
            Self::Startup(message) => write!(f, "Remote session startup failed. Check the remote Tessera config and retry the same session name. {message}"),
            Self::Peer(message) => write!(f, "Remote Tessera request failed. Check that Tessera is installed and available on the SSH host. {message}"),
            Self::Timeout => write!(f, "SSH request timed out. Check that the host and remote Tessera respond."),
        }
    }
}

impl std::error::Error for SshError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTarget {
    pub alias: String,
    pub session: String,
}

impl RemoteTarget {
    pub fn parse(url: &str) -> Result<Self, SshError> {
        let (base, encoded_session) = url.rsplit_once('/').ok_or_else(target_syntax)?;
        let alias = alias_from_url(base)?.to_owned();
        if encoded_session.is_empty() || encoded_session.contains(['?', '#']) {
            return Err(target_syntax());
        }
        let session = decode_session(encoded_session)?;
        validate_session(&session)?;
        Ok(Self { alias, session })
    }
}

fn target_syntax() -> SshError {
    SshError::Invalid("Use a registered SSH target in the form ssh://alias/session.".to_owned())
}

pub fn alias_from_url(url: &str) -> Result<&str, SshError> {
    let alias = url.strip_prefix("ssh://").ok_or_else(target_syntax)?;
    validate_alias(alias)?;
    Ok(alias)
}

fn validate_alias(alias: &str) -> Result<(), SshError> {
    if alias.len() <= MAX_ALIAS_BYTES
        && alias
            .bytes()
            .next()
            .is_some_and(|char| char.is_ascii_alphanumeric())
        && alias
            .bytes()
            .all(|char| char.is_ascii_alphanumeric() || matches!(char, b'-' | b'_' | b'.'))
    {
        Ok(())
    } else {
        Err(SshError::Invalid(
            "Invalid SSH alias. Use an OpenSSH host name starting with a letter or number."
                .to_owned(),
        ))
    }
}

pub fn validate_session(session: &str) -> Result<(), SshError> {
    if session.trim().is_empty()
        || session.len() > MAX_SESSION_BYTES
        || session.starts_with('.')
        || session.contains('/')
        || session.chars().any(char::is_control)
    {
        return Err(SshError::Invalid("Invalid SSH session name.".to_owned()));
    }
    Ok(())
}

fn decode_session(text: &str) -> Result<String, SshError> {
    if text.len() > MAX_SESSION_BYTES * 3 {
        return Err(target_syntax());
    }
    let mut bytes = text.as_bytes().iter().copied();
    let mut decoded = Vec::with_capacity(text.len());
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            decoded.push(byte);
            continue;
        }
        let mut nibble = || bytes.next().and_then(|byte| (byte as char).to_digit(16));
        let high = nibble().ok_or_else(target_syntax)?;
        let low = nibble().ok_or_else(target_syntax)?;
        decoded.push(((high << 4) | low) as u8);
    }
    String::from_utf8(decoded).map_err(|_| target_syntax())
}

pub fn registry_path() -> PathBuf {
    crate::consts::TESSERA_PROJ_DIR
        .data_dir()
        .join("ssh-remotes.db")
}

fn open_registry() -> Result<Connection, SshError> {
    let dir = crate::consts::TESSERA_PROJ_DIR.data_dir();
    std::fs::create_dir_all(dir).map_err(registry_error)?;
    let path = registry_path();
    let connection = Connection::open(&path).map_err(registry_error)?;
    connection
        .busy_timeout(Duration::from_secs(3))
        .map_err(registry_error)?;
    connection
        .execute(
            "CREATE TABLE IF NOT EXISTS remotes (alias TEXT PRIMARY KEY NOT NULL)",
            [],
        )
        .map_err(registry_error)?;
    crate::shared::set_permissions(&path, 0o600).map_err(registry_error)?;
    Ok(connection)
}

fn registry_error(error: impl fmt::Display) -> SshError {
    SshError::Registry(error.to_string())
}

pub fn list_remotes() -> Result<Vec<String>, SshError> {
    let connection = open_registry()?;
    let mut statement = connection
        .prepare("SELECT alias FROM remotes ORDER BY alias")
        .map_err(registry_error)?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(registry_error)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(registry_error)
}

pub fn add_remote(alias: &str) -> Result<(), SshError> {
    validate_alias(alias)?;
    open_registry()?
        .execute("INSERT OR IGNORE INTO remotes (alias) VALUES (?1)", [alias])
        .map_err(registry_error)?;
    Ok(())
}

pub fn remove_remote(alias: &str) -> Result<bool, SshError> {
    validate_alias(alias)?;
    open_registry()?
        .execute("DELETE FROM remotes WHERE alias = ?1", [alias])
        .map(|changed| changed > 0)
        .map_err(registry_error)
}

pub fn require_remote(alias: &str) -> Result<(), SshError> {
    require_remote_in(alias, None)
}

fn require_remote_in(alias: &str, registry: Option<&Path>) -> Result<(), SshError> {
    validate_alias(alias)?;
    let connection = match registry {
        Some(path) if path.is_absolute() => {
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(registry_error)?
        },
        Some(_) => {
            return Err(SshError::Invalid(
                "SSH registry path must be absolute.".to_owned(),
            ))
        },
        None => open_registry()?,
    };
    let registered = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM remotes WHERE alias = ?1)",
            [alias],
            |row| row.get(0),
        )
        .map_err(registry_error)?;
    if registered {
        Ok(())
    } else {
        Err(SshError::Invalid(format!(
            "Unknown SSH remote '{alias}'. Register it with tessera remote add {alias}."
        )))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PeerRequest {
    Inventory,
    Attention(RemoteAttentionAction),
    Attach {
        session: String,
        create: bool,
        pane: Option<PaneId>,
    },
    Mirror {
        session: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum PeerResponse {
    Inventory {
        sessions: Vec<RemoteSessionSummary>,
        attention: Vec<(String, SessionAttention)>,
    },
    Applied,
}

impl PeerResponse {
    pub fn write(self, output: impl Write) -> serde_json::Result<()> {
        let response = match self {
            Self::Inventory {
                sessions,
                attention,
            } => bounded_inventory(sessions, attention)?,
            Self::Applied => Self::Applied,
        };
        serde_json::to_writer(output, &response)
    }
}

fn bounded_inventory(
    candidates: Vec<RemoteSessionSummary>,
    attention_candidates: Vec<(String, SessionAttention)>,
) -> serde_json::Result<PeerResponse> {
    let empty = PeerResponse::Inventory {
        sessions: Vec::new(),
        attention: Vec::new(),
    };
    let mut room = MAX_REPLY_BYTES - serde_json::to_vec(&empty)?.len();
    let mut sessions = Vec::new();
    let mut tab_details = Vec::new();
    // Reserve every attachable session's summary before taking optional details.
    for mut session in candidates.into_iter().take(MAX_REMOTE_SESSIONS) {
        let tabs = std::mem::take(&mut session.tabs);
        if take_inventory_space(&session, &mut room)? {
            sessions.push(session);
            tab_details.push(tabs);
        }
    }

    let mut attention = Vec::new();
    for mut entry in attention_candidates.into_iter().take(MAX_REMOTE_SESSIONS) {
        entry.1.items.truncate(MAX_REMOTE_ITEMS_PER_SESSION);
        if take_inventory_space(&entry, &mut room)? {
            attention.push(entry);
        } else {
            entry.1.items.clear();
            if take_inventory_space(&entry, &mut room)? {
                attention.push(entry);
            }
        }
    }

    for (session, tabs) in sessions.iter_mut().zip(tab_details) {
        for tab in tabs {
            if take_inventory_space(&tab, &mut room)? {
                session.tabs.push(tab);
            }
        }
    }
    Ok(PeerResponse::Inventory {
        sessions,
        attention,
    })
}

fn take_inventory_space(value: &impl Serialize, room: &mut usize) -> serde_json::Result<bool> {
    // Each insertion adds its encoded value and at most one comma.
    let size = serde_json::to_vec(value)?.len() + 1;
    if let Some(remaining) = room.checked_sub(size) {
        *room = remaining;
        Ok(true)
    } else {
        Ok(false)
    }
}

pub fn encode_request(request: &PeerRequest) -> Result<String, SshError> {
    let encoded = serde_json::to_vec(request).map_err(peer_error)?;
    if encoded.len() > MAX_REQUEST_BYTES {
        return Err(SshError::Invalid("SSH request is too large.".to_owned()));
    }
    // The encoded argument stays data when OpenSSH reconstructs the remote shell command.
    Ok(URL_SAFE_NO_PAD.encode(encoded))
}

pub fn decode_request(encoded: &str) -> Result<PeerRequest, SshError> {
    if encoded.len() > MAX_REQUEST_BYTES.div_ceil(3) * 4 {
        return Err(SshError::Invalid("SSH request is too large.".to_owned()));
    }
    let request = URL_SAFE_NO_PAD.decode(encoded).map_err(peer_error)?;
    if request.len() > MAX_REQUEST_BYTES {
        return Err(SshError::Invalid("SSH request is too large.".to_owned()));
    }
    serde_json::from_slice(&request).map_err(peer_error)
}

fn peer_error(error: impl fmt::Display) -> SshError {
    SshError::Peer(error.to_string())
}

pub fn ssh_command(
    alias: &str,
    request: &PeerRequest,
    interactive: bool,
) -> Result<Command, SshError> {
    build_ssh_command(alias, request, interactive, ssh_supports_foreground_options)
}

fn ssh_supports_foreground_options() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        // These options were added together in OpenSSH 8.7. Evaluate them with
        // configuration disabled so the probe neither connects nor runs user hooks.
        let Ok(mut probe) = Command::new("ssh")
            .args(["-G", "-F", "none"])
            .args(FOREGROUND_OPTIONS)
            .arg("localhost")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match probe.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                },
                _ => {
                    let _ = probe.kill();
                    let _ = probe.wait();
                    return false;
                },
            }
        }
    })
}

fn build_ssh_command(
    alias: &str,
    request: &PeerRequest,
    interactive: bool,
    foreground_options: impl FnOnce() -> bool,
) -> Result<Command, SshError> {
    validate_alias(alias)?;
    let request = encode_request(request)?;
    let mut command = Command::new("ssh");
    if foreground_options() {
        command.args(FOREGROUND_OPTIONS);
    }
    command.args([
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "NoHostAuthenticationForLocalhost=no",
        "-o",
        "VerifyHostKeyDNS=no",
        "-o",
        "UpdateHostKeys=no",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "Tunnel=no",
        "-o",
        "RemoteCommand=none",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ForwardX11=no",
        "-o",
        "ControlPath=none",
        "-o",
        "ConnectTimeout=5",
        "-o",
        "ServerAliveInterval=5",
        "-o",
        "ServerAliveCountMax=2",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "EscapeChar=none",
    ]);
    if interactive {
        command.arg("-tt");
    } else {
        command.args(["-T", "-o", "BatchMode=yes"]);
    }
    command.args(["--", alias, "tessera", PEER_COMMAND, &request]);
    command.env("LC_ALL", "C");
    Ok(command)
}

pub fn attach(
    target: &RemoteTarget,
    create: bool,
    pane: Option<PaneId>,
    registry: Option<&Path>,
) -> Result<(), SshError> {
    require_remote_in(&target.alias, registry)?;
    let request = PeerRequest::Attach {
        session: target.session.clone(),
        create,
        pane,
    };
    let mut process = ssh_command(&target.alias, &request, true)?
        .stderr(Stdio::piped())
        .spawn()
        .map_err(SshError::Command)?;
    let mut stderr = process.stderr.take().expect("piped SSH diagnostics");
    let diagnostics = std::thread::spawn(move || {
        let mut diagnostics = Vec::new();
        let mut buffer = [0; 4096];
        while let Ok(count) = stderr.read(&mut buffer) {
            if count == 0 {
                break;
            }
            let remaining = MAX_DIAGNOSTIC_BYTES - diagnostics.len();
            diagnostics.extend_from_slice(&buffer[..count.min(remaining)]);
        }
        diagnostics
    });
    let status = process.wait().map_err(SshError::Command)?;
    let diagnostics = diagnostics.join().unwrap_or_default();
    interpret_status(status, &diagnostics)
}

pub fn query(alias: &str, request: &PeerRequest) -> Result<PeerResponse, SshError> {
    require_remote(alias)?;
    let command = ssh_command(alias, request, false)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(SshError::Command)?;
    runtime.block_on(query_with_deadline(command))
}

async fn query_with_deadline(command: Command) -> Result<PeerResponse, SshError> {
    let mut child = tokio::process::Command::from(command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(SshError::Command)?;
    let stdout = child.stdout.take().expect("piped SSH output");
    let stderr = child.stderr.take().expect("piped SSH diagnostics");
    let result = tokio::time::timeout(QUERY_TIMEOUT, async {
        let (status, output, diagnostics) = tokio::try_join!(
            async { child.wait().await.map_err(SshError::Command) },
            read_bounded(stdout, MAX_REPLY_BYTES),
            read_diagnostics(stderr),
        )?;
        interpret_status(status, &diagnostics)?;
        serde_json::from_slice(&output).map_err(peer_error)
    })
    .await;
    match result {
        Ok(Ok(reply)) => Ok(reply),
        failure => {
            let _ = child.kill().await;
            failure.unwrap_or(Err(SshError::Timeout))
        },
    }
}

async fn read_bounded(reader: impl AsyncRead + Unpin, limit: usize) -> Result<Vec<u8>, SshError> {
    let mut output = Vec::new();
    reader
        .take((limit + 1) as u64)
        .read_to_end(&mut output)
        .await
        .map_err(SshError::Command)?;
    if output.len() > limit {
        Err(SshError::Peer(
            "SSH peer exceeded the response size limit.".to_owned(),
        ))
    } else {
        Ok(output)
    }
}

async fn read_diagnostics(mut reader: impl AsyncRead + Unpin) -> Result<Vec<u8>, SshError> {
    let mut diagnostics = Vec::new();
    (&mut reader)
        .take(MAX_DIAGNOSTIC_BYTES as u64)
        .read_to_end(&mut diagnostics)
        .await
        .map_err(SshError::Command)?;
    tokio::io::copy(&mut reader, &mut tokio::io::sink())
        .await
        .map_err(SshError::Command)?;
    Ok(diagnostics)
}

fn interpret_status(status: ExitStatus, diagnostics: &[u8]) -> Result<(), SshError> {
    if status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(diagnostics);
    // OpenSSH reserves 255 for several causes. Classify only recognized diagnostics.
    let diagnostic = clean_remote_text(text.trim());
    let error = match status.code() {
        Some(PEER_MISSING_SESSION) => SshError::MissingSession(diagnostic),
        Some(PEER_START_FAILED) => SshError::Startup(diagnostic),
        Some(255)
            if text.contains("Host key verification failed")
                || text.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") =>
        {
            SshError::HostKey(diagnostic)
        },
        Some(255)
            if text.contains("Permission denied")
                || text.contains("Too many authentication failures") =>
        {
            SshError::Authentication(diagnostic)
        },
        Some(255) | None => SshError::Connection(diagnostic),
        _ => SshError::Peer(diagnostic),
    };
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn excess_diagnostics_do_not_discard_a_valid_inventory() {
        let mut command = Command::new("sh");
        let reply = serde_json::to_string(&PeerResponse::Inventory {
            sessions: vec![],
            attention: vec![],
        })
        .unwrap();
        command.args([
            "-c",
            "head -c 32768 /dev/zero >&2; printf '%s' \"$1\"",
            "ssh-fixture",
            &reply,
        ]);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        assert!(matches!(
            runtime.block_on(query_with_deadline(command)).unwrap(),
            PeerResponse::Inventory { .. }
        ));
    }

    #[test]
    fn a_large_inventory_keeps_every_session_within_the_wire_limit() {
        use crate::remote::{RemotePaneSummary, RemoteTabSummary, MAX_REMOTE_TEXT_CHARS};

        let title = "界".repeat(MAX_REMOTE_TEXT_CHARS);
        let sessions: Vec<_> = (0..32)
            .map(|index| RemoteSessionSummary {
                name: format!("work-{index}"),
                tab_count: 2,
                pane_count: 128,
                tabs: (0..2)
                    .map(|position| RemoteTabSummary {
                        position,
                        name: format!("tab-{position}"),
                        panes: (0..64)
                            .map(|id| RemotePaneSummary {
                                id,
                                title: title.clone(),
                                ..Default::default()
                            })
                            .collect(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            })
            .collect();
        let names: Vec<_> = sessions
            .iter()
            .map(|session| session.name.clone())
            .collect();
        let attention = vec![(names[0].clone(), SessionAttention::default())];
        let inventory = PeerResponse::Inventory {
            sessions,
            attention,
        };
        assert!(serde_json::to_vec(&inventory).unwrap().len() > MAX_REPLY_BYTES);

        let mut wire = Vec::new();
        inventory.write(&mut wire).unwrap();
        assert!(
            wire.len() <= MAX_REPLY_BYTES,
            "inventory bytes: {}",
            wire.len()
        );
        let PeerResponse::Inventory {
            sessions,
            attention,
        } = serde_json::from_slice(&wire).unwrap()
        else {
            panic!("expected an inventory");
        };
        assert_eq!(
            sessions
                .iter()
                .map(|session| &session.name)
                .collect::<Vec<_>>(),
            names.iter().collect::<Vec<_>>()
        );
        assert!(sessions
            .iter()
            .all(|session| session.pane_count == 128 && session.tab_count == 2));
        assert!(sessions
            .iter()
            .flat_map(|session| &session.tabs)
            .any(|tab| !tab.panes.is_empty()));
        assert_eq!(attention[0].0, names[0]);
    }

    #[test]
    fn peer_commands_override_tunnel_or_background_ssh_aliases() {
        for interactive in [false, true] {
            for supported in [false, true] {
                let command =
                    build_ssh_command("dev-server", &PeerRequest::Inventory, interactive, || {
                        supported
                    })
                    .unwrap();
                let args: Vec<_> = command
                    .get_args()
                    .map(|arg| arg.to_str().unwrap())
                    .collect();
                for policy in [
                    "SessionType=default",
                    "StdinNull=no",
                    "ForkAfterAuthentication=no",
                ] {
                    assert_eq!(
                        args.windows(2).any(|arg| arg == ["-o", policy]),
                        supported,
                        "{policy}"
                    );
                }
                assert!(!args.iter().any(|arg| arg.starts_with("IgnoreUnknown=")));
            }
        }
    }

    #[test]
    fn a_target_has_an_alias_and_one_exact_session_name() {
        let target = RemoteTarget::parse("ssh://dev-server/build%20%27%24%E2%98%83").unwrap();
        assert_eq!(target.alias, "dev-server");
        assert_eq!(target.session, "build '$☃");
        let target = RemoteTarget::parse("ssh://dev-server/release%3Anightly").unwrap();
        assert_eq!(target.session, "release:nightly");
        for invalid in [
            "http://dev-server/work",
            "ssh://user@dev-server/work",
            "ssh://dev-server:22/work",
            "ssh://-oProxyCommand=bad/work",
            "ssh://dev-server/work/other",
            "ssh://dev-server/work%2Fother",
            "ssh://dev-server/%2Ehidden",
            "ssh://dev-server/work%0A",
            "ssh://dev-server/work?create",
            "ssh://dev-server/%XY",
        ] {
            assert!(RemoteTarget::parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn remote_command_arguments_are_shell_safe_and_host_checks_are_explicit() {
        let name = "release ';$(printf unexpected)";
        let request = PeerRequest::Attach {
            session: name.to_owned(),
            create: true,
            pane: None,
        };
        let command = build_ssh_command("dev-server", &request, true, || true).unwrap();
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect();
        assert!(args
            .windows(2)
            .any(|arg| arg == ["-o", "StrictHostKeyChecking=yes"]));
        assert!(args.windows(2).any(|arg| arg == ["-o", "ControlPath=none"]));
        assert!(args.contains(&"-tt"));
        assert_eq!(
            &args[args.len() - 5..args.len() - 1],
            ["--", "dev-server", "tessera", PEER_COMMAND]
        );
        let payload = args.last().unwrap();
        assert!(payload
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')));
        match decode_request(payload).unwrap() {
            PeerRequest::Attach {
                session,
                create: true,
                pane: None,
            } => assert_eq!(session, name),
            _ => panic!("wrong SSH request"),
        }
    }
}
