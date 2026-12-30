use crate::attention::sanitize_display_text;
use crate::data::PaneId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const MAX_REMOTE_TEXT_CHARS: usize = 512;
pub const MAX_REMOTE_SESSIONS: usize = 256;
pub const MAX_REMOTE_ITEMS_PER_SESSION: usize = 512;
pub const STALE_SSH_SELECTION: &str =
    "SSH selection is stale. Open Remote machines to refresh, then select the workspace again.";
pub const SSH_DISCOVERY_REQUIRES_UPGRADE: &str =
    "Sessions attach requires an updated Tessera on both machines. Use Remote machines to attach by exact name.";

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default)]
pub struct RemoteHost {
    pub url: String,
    pub name: String,
}

impl RemoteHost {
    pub fn new(url: impl Into<String>, name: impl Into<String>) -> Self {
        RemoteHost {
            url: url.into(),
            name: name.into(),
        }
    }
    pub fn label(&self) -> String {
        let name = clean_remote_text(&self.name);
        if !name.is_empty() {
            return name;
        }
        host_part(&self.url)
    }
    pub fn session_url(&self, session: &str) -> String {
        session_url(&self.url, session)
    }
}

pub fn host_part(url: &str) -> String {
    let without_scheme = url.strip_prefix("ssh://").unwrap_or(url);
    clean_remote_text(without_scheme.split('/').next().unwrap_or(without_scheme))
}

pub fn session_url(server_url: &str, session: &str) -> String {
    let base = server_url.trim_end_matches('/');
    if session.is_empty() {
        base.to_owned()
    } else {
        format!("{}/{}", base, percent_encode_path(session))
    }
}

fn percent_encode_path(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            },
            other => encoded.push_str(&format!("%{:02X}", other)),
        }
    }
    encoded
}

pub fn clean_remote_text(text: &str) -> String {
    sanitize_display_text(text)
        .chars()
        .take(MAX_REMOTE_TEXT_CHARS)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum RemoteServerStatus {
    #[default]
    Connecting,
    Online,
    Offline,
    LoginNeeded,
    HostKeyRejected,
}

impl RemoteServerStatus {
    pub fn label(&self) -> &'static str {
        match self {
            RemoteServerStatus::Connecting => "connecting",
            RemoteServerStatus::Online => "online",
            RemoteServerStatus::Offline => "offline",
            RemoteServerStatus::LoginNeeded => "login needed",
            RemoteServerStatus::HostKeyRejected => "host key rejected",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct RemotePaneSummary {
    pub id: u32,
    pub title: String,
    pub is_plugin: bool,
    #[serde(default)]
    pub is_focused: bool,
    #[serde(default)]
    pub is_floating: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct RemoteTabSummary {
    pub position: usize,
    pub name: String,
    pub panes: Vec<RemotePaneSummary>,
    #[serde(default)]
    pub active: bool,
}

impl RemoteTabSummary {
    pub fn live_pane(&self) -> Option<&RemotePaneSummary> {
        let terminals = || self.panes.iter().filter(|pane| !pane.is_plugin);
        terminals()
            .find(|pane| pane.is_focused && !pane.is_floating)
            .or_else(|| terminals().find(|pane| pane.is_focused))
            .or_else(|| terminals().next())
    }
}

impl RemoteSessionSummary {
    pub fn live_tab(&self) -> Option<&RemoteTabSummary> {
        self.tabs
            .iter()
            .find(|tab| tab.active && tab.live_pane().is_some())
            .or_else(|| self.tabs.iter().find(|tab| tab.live_pane().is_some()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct RemoteSessionSummary {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub tab_count: usize,
    pub pane_count: usize,
    pub connected_clients: usize,
    pub creation_secs_ago: u64,
    #[serde(default)]
    pub tabs: Vec<RemoteTabSummary>,
}

impl RemoteSessionSummary {
    pub fn cleaned(mut self) -> Self {
        self.name = clean_remote_text(&self.name);
        for tab in self.tabs.iter_mut() {
            tab.name = clean_remote_text(&tab.name);
            for pane in tab.panes.iter_mut() {
                pane.title = clean_remote_text(&pane.title);
            }
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct RemoteServerInfo {
    pub host: RemoteHost,
    pub status: RemoteServerStatus,
    pub last_error: Option<String>,
    pub sessions: Vec<RemoteSessionSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct RemoteConnections {
    pub servers: Vec<RemoteServerInfo>,
    pub notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RemoteOperationResult {
    pub request_id: Uuid,
    pub ok: bool,
    pub message: String,
}

impl RemoteOperationResult {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn from_json(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }
}

impl RemoteConnections {
    pub fn server(&self, url: &str) -> Option<&RemoteServerInfo> {
        self.servers.iter().find(|s| s.host.url == url)
    }
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
    pub fn from_json(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RemotePaneAction {
    MarkSeen,
    ToggleMute,
    ToggleIgnoreOutput,
    ToggleWatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RemoteAttentionAction {
    Pane {
        session: String,
        pane_id: PaneId,
        action: RemotePaneAction,
    },
    MarkAllSeen {
        session: Option<String>,
    },
}

impl RemoteAttentionAction {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
    pub fn from_json(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RemoteCommand {
    Refresh,
    AddServer {
        alias: String,
        request_id: Uuid,
    },
    TestServer {
        url: String,
        request_id: Uuid,
    },
    ForgetServer {
        url: String,
    },
    Attention {
        url: String,
        action: RemoteAttentionAction,
    },
}

impl RemoteCommand {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
    pub fn from_json(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_form_commands_preserve_request_ids_in_json() {
        for command in [
            RemoteCommand::AddServer {
                alias: "fixture".to_owned(),
                request_id: Uuid::new_v4(),
            },
            RemoteCommand::TestServer {
                url: "ssh://fixture".to_owned(),
                request_id: Uuid::new_v4(),
            },
        ] {
            assert_eq!(RemoteCommand::from_json(&command.to_json()), Some(command));
        }
    }

    #[test]
    fn session_urls_escape_the_session_name() {
        assert_eq!(session_url("ssh://box/", "a b"), "ssh://box/a%20b");
    }

    #[test]
    fn remote_text_is_cleaned_and_bounded() {
        let long = "x".repeat(MAX_REMOTE_TEXT_CHARS * 2);
        assert_eq!(
            clean_remote_text(&long).chars().count(),
            MAX_REMOTE_TEXT_CHARS
        );
        assert_eq!(clean_remote_text("a\u{1b}[31mb\u{202E}c"), "a[31mbc");
    }

    #[test]
    fn the_previewed_pane_is_the_focused_terminal_of_the_active_tab() {
        let pane =
            |id: u32, is_plugin: bool, is_focused: bool, is_floating: bool| RemotePaneSummary {
                id,
                title: String::new(),
                is_plugin,
                is_focused,
                is_floating,
            };
        let session = RemoteSessionSummary {
            tabs: vec![
                RemoteTabSummary {
                    position: 0,
                    panes: vec![pane(1, false, true, false)],
                    ..Default::default()
                },
                RemoteTabSummary {
                    position: 1,
                    active: true,
                    panes: vec![
                        pane(2, true, true, false),
                        pane(3, false, false, false),
                        pane(4, false, true, true),
                        pane(5, false, true, false),
                    ],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let tab = session.live_tab().unwrap();
        assert_eq!(tab.position, 1);
        assert_eq!(tab.live_pane().unwrap().id, 5);
        let plugins_only = RemoteTabSummary {
            active: true,
            panes: vec![pane(9, true, true, false)],
            ..Default::default()
        };
        assert!(plugins_only.live_pane().is_none());
    }
}
