//! A selectable, left-hand navigation surface. Geometry is shared by its pane slots;
//! cursor, mode and the current-session overlays belong to the viewing client.
use crate::{session_indicator::SessionIndicator, ClientSeed};
use session_manager::attention::{AnimationGate, AttentionIndex, FrameCache, Mark, TimerRequest};
use session_manager::browser::{
    pane_id, resolve_activation, same_preview_structure, BrowserModel, BrowserSession, TabIdentity,
};
use session_manager::session_tree::{SessionTree, TreeNode, TreePane, TreeTab};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};
use tessera_tile::graphemes::display_width;
use tessera_tile::native::{WorktreeConnectTarget, WorktreeCreationTicket};
use tessera_tile::prelude::*;

pub const TOGGLE_PIPE: &str = "sidebar_toggle";
const CHECKOUT_RESULT_POLL: Duration = Duration::from_millis(125);

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SidebarActions {
    pub rename_or_close: bool,
    pub new_tab: bool,
    pub new_pane: bool,
    pub collapse: Option<KeyWithModifier>,
}

#[derive(Debug)]
struct PendingCheckout {
    ticket: WorktreeCreationTicket,
    next_poll: Instant,
}

impl PendingCheckout {
    fn new(ticket: WorktreeCreationTicket) -> Self {
        Self {
            ticket,
            next_poll: Instant::now() + CHECKOUT_RESULT_POLL,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    Inbox,
    Session(String),
    Tab(String, TabIdentity),
    Pane(String, TabIdentity, PaneId),
}
#[derive(Debug, Clone)]
struct Row {
    node: Option<Node>,
    text: String,
    active: bool,
    attention: bool,
    mark: Mark,
    marker_offset: Option<usize>,
}
#[derive(Debug, Default)]
struct Client {
    mode: ModeInfo,
    tabs: Option<Vec<TabInfo>>,
    panes: Option<PaneManifest>,
    cursor: Option<Node>,
    offset: usize,
    last_content: BTreeMap<usize, PaneId>,
}
#[derive(Debug, Clone, Copy)]
enum ItemOperation {
    Rename,
    Close,
}
struct ManagementTarget {
    node: Node,
    session_id: String,
    runtime_id: Option<String>,
    title: String,
    has_stable_item_id: bool,
}
#[derive(Debug)]
enum PromptOperation {
    Item {
        node: Node,
        session_id: String,
        runtime_id: String,
        operation: ItemOperation,
        initial_title: String,
    },
    NewWorktree,
}
#[derive(Debug)]
struct PendingPrompt {
    client: ClientId,
    operation: PromptOperation,
}
#[derive(Debug)]
enum ManagementReply {
    Waiting,
    Accepted {
        tab_id: Option<usize>,
        pane_id: Option<PaneId>,
    },
    Unconfirmed(String),
}
#[derive(Debug)]
struct PendingManagement {
    client: ClientId,
    session_id: String,
    runtime_id: Option<String>,
    command: SessionManagementCommand,
    previous_tabs: BTreeSet<usize>,
    previous_panes: BTreeSet<PaneId>,
    sequence: u64,
    reply: ManagementReply,
    superseded: bool,
    attempts: usize,
    deadline: Instant,
    next_check: Instant,
}
#[derive(Debug)]
struct SlotConfig {
    width: usize,
    collapsed_width: usize,
    auto_collapse_below: Option<usize>,
    toggle: KeyWithModifier,
}
impl SlotConfig {
    fn new(config: &BTreeMap<String, String>) -> Self {
        Self {
            width: config
                .get("width")
                .and_then(|s| s.parse().ok())
                .filter(|w| *w >= 5)
                .unwrap_or(22),
            collapsed_width: config
                .get("collapsed_width")
                .and_then(|s| s.parse().ok())
                .filter(|w| matches!(*w, 3 | 4))
                .unwrap_or(4),
            auto_collapse_below: config
                .get("auto_collapse_below")
                .and_then(|value| value.parse().ok())
                .filter(|columns| *columns > 0),
            toggle: sidebar_keys::width_toggle_key(config.get("toggle_key").map(String::as_str)),
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
enum Intent {
    Notice(String),
    NewSession,
    SwitchToWorktree(WorktreeConnectTarget),
    Width(SlotId, usize),
    Focus(PaneId),
    Switch {
        name: String,
        session_id: Option<String>,
        endpoint_stamp: Option<String>,
        tab: Option<usize>,
        pane: Option<PaneId>,
    },
    SwitchManaged(String, String, Option<usize>, Option<PaneId>),
    OpenSessionManager {
        cols: usize,
        rows: usize,
        initial_view: Option<&'static str>,
    },
    Exit,
    Preview(String, String, Option<String>),
}

#[derive(Debug)]
struct PreviewPeer {
    session_id: String,
    runtime_id: Option<String>,
    endpoint_stamp: Option<String>,
}

#[derive(Debug, Default)]
pub struct Sidebar {
    worktrees: Vec<WorktreeSession>,
    pending_management: BTreeMap<String, PendingManagement>,
    management_sequence: u64,
    management_timers: Vec<f64>,
    pending_prompts: BTreeMap<u64, PendingPrompt>,
    pending_worktree_creations: BTreeMap<ClientId, PendingCheckout>,
    #[cfg(test)]
    management_reads: usize,
    slots: BTreeMap<SlotId, SlotConfig>,
    browser: BrowserModel,
    attention_index: AttentionIndex,
    animation_gate: AnimationGate,
    animation_requests: Vec<TimerRequest>,
    animation_time_ms: u64,
    animation_views: BTreeSet<(SlotId, ClientId)>,
    animation_frames: BTreeMap<(SlotId, ClientId), FrameCache>,
    animation_pending_views: BTreeSet<(SlotId, ClientId)>,
    invisible_views: BTreeSet<(Option<SlotId>, Option<ClientId>)>,
    pending_previews: BTreeMap<String, PreviewPeer>,
    timer_requests: Vec<f64>,
    clients: BTreeMap<ClientId, Client>,
    compact: bool,
    broadcast_panes: Option<PaneManifest>,
    broadcast_mode: Option<ModeInfo>,
    broadcast_tabs: Option<Vec<TabInfo>>,
    dimensions: BTreeMap<(SlotId, ClientId), (usize, usize)>,
    opening_decisions: BTreeSet<(SlotId, ClientId)>,
    indicator: SessionIndicator,
    focused_panes: std::cell::RefCell<BTreeMap<ClientId, (usize, PaneId)>>,
    preview_requests: BTreeSet<String>,
    frame_pending: bool,
    frame_dirty: bool,
    frame_timers: Vec<f64>,
    row_cache: std::cell::RefCell<RowCache>,
    session_inventory: std::cell::RefCell<BTreeMap<ClientId, Rc<Vec<BrowserSession>>>>,
    #[cfg(test)]
    intents: Vec<Intent>,
    #[cfg(test)]
    focus_queries: std::cell::Cell<usize>,
    #[cfg(test)]
    row_builds: std::cell::Cell<usize>,
    #[cfg(test)]
    inventory_builds: std::cell::Cell<usize>,
    #[cfg(test)]
    full_paints: usize,
}
impl Sidebar {
    pub fn take_management_timers(&mut self) -> Vec<f64> {
        std::mem::take(&mut self.management_timers)
    }
    fn send_management(
        &mut self,
        client: ClientId,
        session: String,
        session_id: String,
        runtime_id: Option<String>,
        command: SessionManagementCommand,
    ) {
        let previous_session = self
            .browser
            .sessions
            .iter()
            .find(|s| s.session_id.as_deref() == Some(&session_id));
        let previous_tabs = previous_session
            .map(|s| s.tabs.iter().map(|t| t.tab_id).collect())
            .unwrap_or_default();
        let previous_panes = match (&command, previous_session) {
            (SessionManagementCommand::NewPane { tab_id }, Some(session)) => {
                Self::tab_panes(session, *tab_id).map(pane_id).collect()
            },
            _ => BTreeSet::new(),
        };
        self.management_sequence += 1;
        let request = match runtime_id.as_deref() {
            Some(runtime_id) => {
                manage_session_in_runtime(&session, &session_id, runtime_id, command.clone())
            },
            None => manage_session(&session, &session_id, command.clone()),
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        self.pending_management.insert(
            request,
            PendingManagement {
                client,
                session_id,
                runtime_id,
                command,
                previous_tabs,
                previous_panes,
                sequence: self.management_sequence,
                reply: ManagementReply::Waiting,
                superseded: false,
                attempts: 0,
                deadline,
                next_check: deadline,
            },
        );
        self.management_timers.push(5.0);
    }
    fn management_ack(&mut self, client: Option<ClientId>, context: &BTreeMap<String, String>) {
        let Some(request) = context.get("session_management_request") else {
            return;
        };
        let Some(pending) = self.pending_management.get_mut(request) else {
            return;
        };
        if client != Some(pending.client)
            || context.get("session_management_id") != Some(&pending.session_id)
            || !matches!(pending.reply, ManagementReply::Waiting)
        {
            return;
        }
        // Closing a session or its last pane can drop the connection before the
        // action replies. Check the inventory for a removal if the outcome is uncertain.
        let failed = context.get("session_management_status").map(String::as_str) != Some("ok");
        if failed {
            let message = context
                .get("session_management_error")
                .filter(|message| !message.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| {
                    "Could not confirm the requested change. Refresh and try again.".into()
                });
            let reply_missing = context
                .get("session_management_error_kind")
                .map(String::as_str)
                == Some("unconfirmed");
            if !reply_missing || !pending.command.removes_target() {
                self.pending_management.remove(request);
                self.dispatch(Intent::Notice(message));
                return;
            }
            pending.reply = ManagementReply::Unconfirmed(message);
        } else if pending.superseded {
            self.pending_management.remove(request);
            return;
        } else {
            pending.reply = ManagementReply::Accepted {
                tab_id: context
                    .get("session_management_tab_id")
                    .and_then(|id| id.parse().ok()),
                pane_id: context
                    .get("session_management_pane_id")
                    .and_then(|id| id.parse().ok()),
            };
        }
        let now = Instant::now();
        pending.next_check = now;
        let client = pending.client;
        self.management_tick(client, now, is_session_endpoint_missing);
    }
    fn tab_panes(session: &SessionInfo, id: usize) -> impl Iterator<Item = &PaneInfo> {
        session
            .tabs
            .iter()
            .find(|tab| tab.tab_id == id)
            .and_then(|tab| session.panes.panes.get(&tab.position))
            .into_iter()
            .flatten()
    }
    fn management_matches(session: &SessionInfo, pending: &PendingManagement) -> bool {
        let (created_tab, created_pane) = match pending.reply {
            ManagementReply::Accepted { tab_id, pane_id } => (tab_id, pane_id),
            _ => (None, None),
        };
        match &pending.command {
            SessionManagementCommand::RenameSession { name } => session.name == *name,
            SessionManagementCommand::RenameTab { tab_id, name } => session
                .tabs
                .iter()
                .any(|t| t.tab_id as u64 == *tab_id && t.name == *name),
            SessionManagementCommand::RenamePane { pane_id: id, name } => session
                .panes
                .panes
                .values()
                .flatten()
                .any(|p| pane_id(p) == *id && p.title == *name),
            SessionManagementCommand::NewTab => session.tabs.iter().any(|tab| match created_tab {
                Some(id) => tab.tab_id == id,
                None => !pending.previous_tabs.contains(&tab.tab_id),
            }),
            SessionManagementCommand::NewPane { tab_id } => Self::tab_panes(session, *tab_id)
                .filter(|p| !p.is_plugin)
                .any(|pane| match created_pane {
                    Some(id) => pane_id(pane) == id,
                    None => !pending.previous_panes.contains(&pane_id(pane)),
                }),
            SessionManagementCommand::CloseSession => false,
            SessionManagementCommand::CloseTab { tab_id } => {
                session.tabs.iter().all(|t| t.tab_id as u64 != *tab_id)
            },
            SessionManagementCommand::ClosePane { pane_id: id } => session
                .panes
                .panes
                .values()
                .flatten()
                .all(|p| pane_id(p) != *id),
        }
    }
    fn management_confirmed(
        pending: &PendingManagement,
        sessions: &[SessionInfo],
        endpoint_missing: &impl Fn(&str) -> bool,
    ) -> bool {
        let session = sessions
            .iter()
            .find(|s| s.session_id.as_deref() == Some(&pending.session_id));
        match session {
            Some(session) => {
                session.runtime_id == pending.runtime_id
                    && Self::management_matches(session, pending)
            },
            None => pending.command.removes_target() && endpoint_missing(&pending.session_id),
        }
    }
    fn complete_management(&mut self, request: &str) {
        let Some(completed) = self.pending_management.remove(request) else {
            return;
        };
        use SessionManagementCommand::{RenamePane, RenameSession, RenameTab};
        if !matches!(
            completed.command,
            RenameSession { .. } | RenameTab { .. } | RenamePane { .. }
        ) {
            return;
        }
        self.pending_management.retain(|_, earlier| {
            if earlier.sequence >= completed.sequence
                || earlier.client != completed.client
                || earlier.session_id != completed.session_id
                || earlier.runtime_id != completed.runtime_id
            {
                return true;
            }
            let same_item = match (&earlier.command, &completed.command) {
                (RenameSession { .. }, RenameSession { .. }) => true,
                (RenameTab { tab_id: first, .. }, RenameTab { tab_id: last, .. }) => first == last,
                (RenamePane { pane_id: first, .. }, RenamePane { pane_id: last, .. }) => {
                    first == last
                },
                _ => false,
            };
            if same_item {
                // The endpoint applies writes in order, but inventory can skip an intermediate
                // name. The earlier write still needs its own successful acknowledgement.
                earlier.superseded = true;
                return !matches!(earlier.reply, ManagementReply::Accepted { .. });
            }
            true
        });
    }
    fn report_unconfirmed_management(&mut self, request: &str) {
        if let Some(pending) = self.pending_management.remove(request) {
            let message = match pending.reply {
                ManagementReply::Accepted { .. } => "The session acknowledged the change, but the sidebar could not confirm its current state. Refresh the session information.".into(),
                ManagementReply::Unconfirmed(detail) => format!("Could not confirm the requested change. {detail}\nRefresh before trying again."),
                ManagementReply::Waiting => "Could not confirm the requested change. It may have completed; refresh before trying again.".into(),
            };
            self.dispatch(Intent::Notice(message));
        }
    }
    fn management_tick(
        &mut self,
        client: ClientId,
        now: Instant,
        endpoint_missing: impl Fn(&str) -> bool,
    ) -> RenderResponse {
        let due: Vec<_> = self
            .pending_management
            .iter()
            .filter(|(_, pending)| {
                pending.client == client
                    && (now >= pending.deadline
                        || !matches!(pending.reply, ManagementReply::Waiting)
                            && now >= pending.next_check)
            })
            .map(|(request, _)| request.clone())
            .collect();
        if due.is_empty() {
            return RenderResponse::Nothing;
        }
        // At the final deadline, only removals can be confirmed from inventory without a reply.
        let can_confirm = |pending: &PendingManagement| {
            now < pending.deadline
                || matches!(pending.reply, ManagementReply::Accepted { .. })
                || pending.command.removes_target()
        };
        let mut refreshed = false;
        if due
            .iter()
            .any(|request| can_confirm(&self.pending_management[request]))
        {
            if let Some(sessions) = self.read_management_snapshot() {
                let confirmed: Vec<_> = due
                    .iter()
                    .filter(|request| {
                        let pending = &self.pending_management[*request];
                        can_confirm(pending)
                            && Self::management_confirmed(pending, &sessions, &endpoint_missing)
                    })
                    .collect();
                refreshed = !confirmed.is_empty();
                for request in confirmed {
                    self.complete_management(request);
                }
                self.apply_session_snapshot(sessions);
            }
        }
        const RETRIES_MS: [u64; 5] = [100, 200, 400, 800, 1600];
        let retry_start = Instant::now().max(now);
        let mut retry_times = BTreeSet::new();
        for request in due {
            let Some(pending) = self.pending_management.get_mut(&request) else {
                continue;
            };
            if now < pending.deadline {
                pending.next_check = match RETRIES_MS.get(pending.attempts) {
                    Some(delay) => {
                        pending.attempts += 1;
                        (retry_start + Duration::from_millis(*delay)).min(pending.deadline)
                    },
                    None => pending.deadline,
                };
                retry_times.insert(pending.next_check);
            } else {
                self.report_unconfirmed_management(&request);
            }
        }
        for next in retry_times {
            self.management_timers.push(
                next.saturating_duration_since(retry_start)
                    .as_secs_f64()
                    .max(0.001),
            );
        }
        if refreshed {
            RenderResponse::Slots(self.slots.keys().copied().collect())
        } else {
            RenderResponse::Client(client)
        }
    }
    fn read_management_snapshot(&mut self) -> Option<Vec<SessionInfo>> {
        #[cfg(test)]
        {
            self.management_reads += 1;
        }
        get_session_list()
            .ok()
            .map(|snapshot| snapshot.live_sessions)
    }
    /// Resolve advisory inventories only at explicit user action boundaries.
    pub fn refresh_management_snapshot(&mut self, client: ClientId) -> bool {
        match get_session_list() {
            Ok(snapshot) => self.accept_management_snapshot(client, snapshot.live_sessions),
            Err(_) => {
                self.dispatch(Intent::Notice(
                    "Could not refresh the selected session. Try again.".into(),
                ));
                false
            },
        }
    }
    fn accept_management_snapshot(&mut self, client: ClientId, sessions: Vec<SessionInfo>) -> bool {
        let selection = self.clients.get(&client).and_then(|c| c.cursor.clone());
        let previous = self
            .selected_management_target(client)
            .map(|target| (target.session_id, target.runtime_id));
        self.apply_session_snapshot(sessions);
        let fresh = self
            .selected_management_target(client)
            .map(|target| (target.session_id, target.runtime_id));
        if self.clients.get(&client).and_then(|c| c.cursor.as_ref()) != selection.as_ref()
            || previous.is_some_and(|(id, runtime)| {
                !fresh.is_some_and(|(fresh_id, fresh_runtime)| {
                    fresh_id == id && runtime.is_none_or(|runtime| Some(runtime) == fresh_runtime)
                })
            })
        {
            self.dispatch(Intent::Notice(
                "The selected item changed. Select it again.".into(),
            ));
            return false;
        }
        true
    }
    pub fn shortcut_availability(&self, client: ClientId) -> SidebarActions {
        let mut actions = SidebarActions {
            collapse: self.collapse_shortcut(client),
            ..Default::default()
        };
        if let Some(target) = self
            .supports_management_shortcuts(client)
            .then(|| self.selected_management_target(client))
            .flatten()
        {
            actions.rename_or_close = target.runtime_id.is_some() && target.has_stable_item_id;
            actions.new_tab = true;
            actions.new_pane =
                actions.rename_or_close && matches!(target.node, Node::Tab(..) | Node::Pane(..));
        }
        actions
    }
    pub fn supports_management_shortcuts(&self, client: ClientId) -> bool {
        self.clients
            .get(&client)
            .is_some_and(|c| matches!(c.mode.mode, InputMode::Normal | InputMode::Tmux))
    }
    pub fn is_width_toggle(&self, client: ClientId, slot: SlotId, key: &KeyWithModifier) -> bool {
        self.clients
            .get(&client)
            .zip(self.slots.get(&slot))
            .is_some_and(|(client, config)| {
                sidebar_keys::is_width_toggle(client.mode.mode, &config.toggle, key)
            })
    }
    fn selected_management_target(&self, client: ClientId) -> Option<ManagementTarget> {
        let view = self.clients.get(&client)?;
        let node = view.cursor.clone()?;
        let name = match &node {
            Node::Session(name) | Node::Tab(name, _) | Node::Pane(name, _, _) => name,
            Node::Inbox => return None,
        };
        let sessions = self.sessions_for(client);
        let session = sessions.iter().find(|s| &s.name == name)?;
        let session_id = session.session_id.clone().filter(|id| !id.is_empty())?;
        let inventory_title = match node {
            Node::Tab(..) => self
                .browser
                .sessions
                .iter()
                .find(|session| session.name == *name)
                .and_then(|session| self.management_title(session, &node)),
            _ => None,
        };
        let title = inventory_title.or_else(|| match &node {
            Node::Session(_) => Some(session.name.clone()),
            Node::Tab(_, identity) => session.tab(*identity).map(|tab| tab.name.clone()),
            Node::Pane(_, identity, id) => session.tab(*identity).and_then(|tab| {
                session
                    .panes
                    .panes
                    .get(&tab.position)?
                    .iter()
                    .find(|pane| pane_id(pane) == *id && self.content_pane(session, pane))
                    .map(|pane| pane.title.clone())
            }),
            Node::Inbox => None,
        })?;
        let has_stable_item_id = match &node {
            Node::Session(_) => true,
            Node::Tab(_, tab) => session.live_item_target(*tab, None).is_some(),
            Node::Pane(_, tab, pane) => session.live_item_target(*tab, Some(*pane)).is_some(),
            Node::Inbox => false,
        };
        Some(ManagementTarget {
            node,
            session_id,
            runtime_id: session.runtime_id.clone(),
            title,
            has_stable_item_id,
        })
    }
    fn management_title(&self, session: &SessionInfo, node: &Node) -> Option<String> {
        match node {
            Node::Session(_) => Some(session.name.clone()),
            Node::Tab(_, TabIdentity::Live(id)) => session
                .tabs
                .iter()
                .find(|tab| tab.tab_id == *id)
                .map(|tab| tab.name.clone()),
            Node::Pane(_, TabIdentity::Live(tab_id), id) => Self::tab_panes(session, *tab_id)
                .find(|p| pane_id(p) == *id && self.content_pane(session, p))
                .map(|pane| pane.title.clone()),
            Node::Inbox
            | Node::Tab(_, TabIdentity::Preview(_))
            | Node::Pane(_, TabIdentity::Preview(_), _) => None,
        }
    }
    fn ask_about_selected_item(&mut self, client: ClientId, operation: ItemOperation) {
        if !self.refresh_management_snapshot(client) {
            return;
        }
        let Some(ManagementTarget {
            node,
            session_id,
            runtime_id,
            title,
            has_stable_item_id: true,
        }) = self.selected_management_target(client)
        else {
            self.dispatch(Intent::Notice(
                "Select an available live session, tab or pane.".into(),
            ));
            return;
        };
        let Some(runtime_id) = runtime_id else {
            self.dispatch(Intent::Notice(
                "The session has not published its current runtime. Try again after it updates."
                    .into(),
            ));
            return;
        };
        let kind = match node {
            Node::Session(_) => "session",
            Node::Tab(..) => "tab",
            Node::Pane(..) => "pane",
            Node::Inbox => return,
        };
        let title = match (&operation, &node) {
            (ItemOperation::Close, Node::Tab(session, tab_id)) => self
                .sessions_for(client)
                .iter()
                .find(|info| &info.name == session)
                .and_then(|info| info.tab(*tab_id))
                .map(|tab| tab.display_name().to_owned())
                .unwrap_or(title),
            _ => title,
        };
        let request = match operation {
            ItemOperation::Rename => {
                let request = PromptRequest::rename_item(kind, &title).required();
                match node {
                    Node::Tab(..) | Node::Pane(..) => {
                        request.placement(PromptPlacement::Corner(PopupCorner::BottomRight))
                    },
                    _ => request,
                }
            },
            ItemOperation::Close => {
                PromptRequest::confirm(format!("Close {kind} {title}?")).capture_all_keys(true)
            },
        };
        self.start_prompt(
            client,
            PromptOperation::Item {
                node,
                session_id,
                runtime_id,
                operation,
                initial_title: title,
            },
            request,
        );
    }
    fn start_prompt(
        &mut self,
        client: ClientId,
        operation: PromptOperation,
        request: PromptRequest,
    ) {
        if self
            .pending_prompts
            .values()
            .any(|pending| pending.client == client)
        {
            return;
        }
        let request_id = prompt(request);
        self.pending_prompts
            .insert(request_id, PendingPrompt { client, operation });
    }
    fn prompt_result(&mut self, request_id: u64, result: &PromptResult) {
        let Some(PendingPrompt { client, operation }) = self.pending_prompts.remove(&request_id)
        else {
            return;
        };
        if !self.clients.contains_key(&client) {
            return;
        }
        match (operation, result) {
            (
                PromptOperation::Item {
                    node,
                    session_id,
                    runtime_id,
                    operation: ItemOperation::Rename,
                    initial_title,
                },
                PromptResult::Answered(PromptValue::Text(name)),
            ) if !name.trim().is_empty() && name != &initial_title => {
                let command = match &node {
                    Node::Session(_) => {
                        SessionManagementCommand::RenameSession { name: name.clone() }
                    },
                    Node::Tab(_, TabIdentity::Live(tab_id)) => {
                        SessionManagementCommand::RenameTab {
                            tab_id: *tab_id as u64,
                            name: name.clone(),
                        }
                    },
                    Node::Pane(_, _, pane_id) => SessionManagementCommand::RenamePane {
                        pane_id: *pane_id,
                        name: name.clone(),
                    },
                    Node::Inbox | Node::Tab(_, TabIdentity::Preview(_)) => return,
                };
                self.manage_confirmed_item(client, &node, session_id, runtime_id, command);
            },
            (
                PromptOperation::Item {
                    node,
                    session_id,
                    runtime_id,
                    operation: ItemOperation::Close,
                    ..
                },
                PromptResult::Confirmed(true),
            ) => {
                let command = match &node {
                    Node::Session(_) => SessionManagementCommand::CloseSession,
                    Node::Tab(_, TabIdentity::Live(tab_id)) => SessionManagementCommand::CloseTab {
                        tab_id: *tab_id as u64,
                    },
                    Node::Pane(_, _, pane_id) => {
                        SessionManagementCommand::ClosePane { pane_id: *pane_id }
                    },
                    Node::Inbox | Node::Tab(_, TabIdentity::Preview(_)) => return,
                };
                self.manage_confirmed_item(client, &node, session_id, runtime_id, command);
            },
            (PromptOperation::NewWorktree, PromptResult::Answered(PromptValue::Text(branch)))
                if !branch.trim().is_empty() =>
            {
                if let std::collections::btree_map::Entry::Vacant(pending) =
                    self.pending_worktree_creations.entry(client)
                {
                    let result = create_worktree_session_in_background(branch);
                    match result {
                        Ok(ticket) => {
                            pending.insert(PendingCheckout::new(ticket));
                            set_timeout_for_client(CHECKOUT_RESULT_POLL.as_secs_f64());
                        },
                        Err(error) => self.dispatch(Intent::Notice(error)),
                    }
                }
            },
            _ => {},
        }
    }

    fn poll_worktree_creation(&mut self, client: Option<ClientId>) {
        let Some(client) = client else {
            return;
        };
        let Some(pending) = self.pending_worktree_creations.get_mut(&client) else {
            return;
        };
        let Some(result) = pending.ticket.try_result() else {
            pending.next_poll = Instant::now() + CHECKOUT_RESULT_POLL;
            set_timeout_for_client(CHECKOUT_RESULT_POLL.as_secs_f64());
            return;
        };
        self.pending_worktree_creations.remove(&client);
        match result {
            Ok(target) => self.dispatch(Intent::SwitchToWorktree(target)),
            Err(error) => self.dispatch(Intent::Notice(error)),
        }
    }
    fn manage_confirmed_item(
        &mut self,
        client: ClientId,
        node: &Node,
        session_id: String,
        runtime_id: String,
        command: SessionManagementCommand,
    ) {
        // The receiving server checks the frozen runtime and the exact tab or
        // pane ID again. The live inventory can reject a known stale selection
        // without rescanning every session on rename submission.
        let fresh = if matches!(
            command,
            SessionManagementCommand::RenameTab { .. }
                | SessionManagementCommand::RenamePane { .. }
        ) {
            None
        } else {
            #[cfg(test)]
            {
                self.management_reads += 1;
            }
            let sessions = match get_session_list() {
                Ok(snapshot) => snapshot.live_sessions,
                Err(_) => {
                    self.dispatch(Intent::Notice(
                        "Could not refresh the selected session. Try again.".into(),
                    ));
                    return;
                },
            };
            Some(sessions)
        };
        let sessions = fresh.as_deref().unwrap_or(&self.browser.sessions);
        let name = sessions
            .iter()
            .find(|session| session.session_id.as_deref() == Some(&session_id))
            .filter(|session| session.runtime_id.as_deref() == Some(runtime_id.as_str()))
            .filter(|session| self.management_title(session, node).is_some())
            .map(|session| session.name.clone());
        if let Some(sessions) = fresh {
            self.apply_session_snapshot(sessions);
        }
        if let Some(name) = name {
            self.send_management(client, name, session_id, Some(runtime_id), command);
        } else {
            self.dispatch(Intent::Notice(
                "The selected item is no longer available.".into(),
            ));
        }
    }
    fn create_selected_tab(&mut self, client: ClientId) {
        if !self.refresh_management_snapshot(client) {
            return;
        }
        let Some(ManagementTarget {
            node,
            session_id,
            runtime_id,
            ..
        }) = self.selected_management_target(client)
        else {
            self.dispatch(Intent::Notice(
                "Select an available live session to create a tab.".into(),
            ));
            return;
        };
        let session = match node {
            Node::Session(s) | Node::Tab(s, _) | Node::Pane(s, _, _) => s,
            Node::Inbox => return,
        };
        self.send_management(
            client,
            session,
            session_id,
            runtime_id,
            SessionManagementCommand::NewTab,
        );
    }
    fn create_selected_pane(&mut self, client: ClientId) {
        if !self.refresh_management_snapshot(client) {
            return;
        }
        match self.selected_management_target(client) {
            Some(ManagementTarget {
                node:
                    Node::Tab(session, TabIdentity::Live(tab_id))
                    | Node::Pane(session, TabIdentity::Live(tab_id), _),
                session_id,
                runtime_id: Some(runtime_id),
                has_stable_item_id: true,
                ..
            }) => {
                self.send_management(
                    client,
                    session,
                    session_id,
                    Some(runtime_id),
                    SessionManagementCommand::NewPane { tab_id },
                );
            },
            _ => self.dispatch(Intent::Notice(
                "Select an available live tab or pane to create a pane.".into(),
            )),
        }
    }
    fn handle_management_key(&mut self, client: ClientId, key: &KeyWithModifier) -> bool {
        use sidebar_keys::LocalShortcut;
        if !self.supports_management_shortcuts(client) {
            return false;
        }
        match sidebar_keys::local_shortcut(key) {
            Some(LocalShortcut::Rename) => {
                self.ask_about_selected_item(client, ItemOperation::Rename)
            },
            Some(LocalShortcut::NewTab) => self.create_selected_tab(client),
            Some(LocalShortcut::NewPane) => self.create_selected_pane(client),
            Some(LocalShortcut::Close) => {
                self.ask_about_selected_item(client, ItemOperation::Close)
            },
            Some(LocalShortcut::NewSession) => self.dispatch(Intent::NewSession),
            Some(LocalShortcut::OpenSessionManager) => self.open_session_manager(client, None),
            Some(LocalShortcut::NewWorktree) => {
                if let Some(pending) = self.pending_worktree_creations.get(&client) {
                    let status = if pending.ticket.is_accepted() {
                        "A Git worktree checkout is in progress."
                    } else {
                        "Waiting for the session to accept the worktree checkout."
                    };
                    self.dispatch(Intent::Notice(status.into()));
                } else {
                    self.start_prompt(
                        client,
                        PromptOperation::NewWorktree,
                        PromptRequest::input("Git branch suffix")
                            .title("Create Git worktree session")
                            .required()
                            .capture_all_keys(true),
                    );
                }
            },
            _ => return false,
        }
        true
    }
    pub fn invalidate_focus(&self, event: &Event) {
        // These snapshots are reported when pane/tab focus or visibility changes.
        // Keys and renders themselves must not issue a synchronous screen query.
        if matches!(
            event,
            Event::PaneUpdate(_) | Event::TabUpdate(_) | Event::ModeUpdate(_) | Event::Visible(_)
        ) {
            self.focused_panes.borrow_mut().clear();
        }
    }
    fn focused_pane(&self, client: ClientId) -> Option<(usize, PaneId)> {
        if let Some(focused) = self.focused_panes.borrow().get(&client).copied() {
            return Some(focused);
        }
        let active_tab = self
            .clients
            .get(&client)
            .and_then(|c| c.tabs.as_ref())
            .and_then(|tabs| tabs.iter().find(|t| t.active));
        if let Some((position, pane)) =
            active_tab.and_then(|tab| tab.focused_pane.map(|pane| (tab.position, pane)))
        {
            self.focused_panes
                .borrow_mut()
                .insert(client, (position, pane));
            return Some((position, pane));
        }
        // Before the first tab snapshot there is no usable focus to query.
        active_tab?;
        #[cfg(test)]
        self.focus_queries.set(self.focus_queries.get() + 1);
        let focused = get_focused_pane_info().ok();
        if let Some(focused) = focused {
            self.focused_panes.borrow_mut().insert(client, focused);
        }
        focused
    }
    // Focus consumers run before the regular tab-update handler in State.
    pub fn prime_tab_focus(&mut self, client: ClientId, tabs: &[TabInfo]) {
        if !self.has_slots() {
            return;
        }
        if let Some((position, pane)) = tabs
            .iter()
            .find(|t| t.active)
            .and_then(|t| t.focused_pane.map(|pane| (t.position, pane)))
        {
            self.client_connected(client);
            self.focused_panes
                .borrow_mut()
                .insert(client, (position, pane));
        }
    }
    pub fn focused_for_client(&self, client: ClientId) -> Option<bool> {
        if !self.has_slots() {
            return Some(false);
        }
        if !self.clients.contains_key(&client) {
            return None;
        }
        self.focused_pane(client)
            .map(|(_, pane)| matches!(pane, PaneId::Plugin(slot) if self.slots.contains_key(&slot)))
    }
    fn collapse_shortcut(&self, client: ClientId) -> Option<KeyWithModifier> {
        let (_, PaneId::Plugin(slot)) = self.focused_pane(client)? else {
            return None;
        };
        self.slots.get(&slot).map(|config| config.toggle.clone())
    }
    pub fn take_animation_timer_requests(&mut self) -> Vec<TimerRequest> {
        std::mem::take(&mut self.animation_requests)
    }
    fn animation_visible(&self, slot: SlotId, client: ClientId) -> bool {
        ![
            (None, None),
            (Some(slot), None),
            (None, Some(client)),
            (Some(slot), Some(client)),
        ]
        .iter()
        .any(|key| self.invisible_views.contains(key))
    }
    fn arm_animation(&mut self) {
        if let Some(request) = self
            .animation_gate
            .arm(self.animation_time_ms, !self.animation_views.is_empty())
        {
            self.animation_requests.push(request);
        }
    }
    fn invalidate_animation_frames(&mut self, client: Option<ClientId>) {
        self.animation_frames
            .retain(|(_, id), _| client.is_some_and(|client| client != *id));
        self.animation_pending_views
            .retain(|(_, id)| client.is_some_and(|client| client != *id));
    }
    pub fn animation_tick(&mut self, ticket: u64, now_ms: u64) -> RenderResponse {
        if !self.animation_gate.fired(ticket, now_ms) {
            return RenderResponse::Nothing;
        }
        self.animation_time_ms = now_ms;
        let slots: BTreeSet<_> = self.animation_views.iter().map(|(slot, _)| *slot).collect();
        // A slot response renders every visible client, including idle viewports.
        self.animation_pending_views = self
            .animation_frames
            .keys()
            .filter(|(slot, client)| slots.contains(slot) && self.animation_visible(*slot, *client))
            .copied()
            .collect();
        self.arm_animation();
        if slots.is_empty() {
            RenderResponse::Nothing
        } else {
            RenderResponse::Slots(slots.into_iter().collect())
        }
    }
    pub fn take_frame_timer_requests(&mut self) -> Vec<f64> {
        std::mem::take(&mut self.frame_timers)
    }
    pub fn flush_pending_frame(&mut self) -> RenderResponse {
        if !std::mem::take(&mut self.frame_pending) {
            return RenderResponse::Nothing;
        }
        if !std::mem::take(&mut self.frame_dirty) {
            return RenderResponse::Nothing;
        }
        self.frame_pending = true;
        self.frame_timers.push(0.016);
        RenderResponse::Slots(self.slots.keys().copied().collect())
    }
    pub fn take_timer_requests(&mut self) -> Vec<f64> {
        std::mem::take(&mut self.timer_requests)
    }
    pub fn has_slots(&self) -> bool {
        !self.slots.is_empty()
    }
    pub fn client_ids(&self) -> Vec<ClientId> {
        self.clients.keys().copied().collect()
    }
    pub fn seed(&mut self, seeds: &BTreeMap<ClientId, ClientSeed>) {
        for (id, seed) in seeds {
            self.clients.entry(*id).or_insert_with(|| Client {
                mode: seed.mode_info.clone(),
                tabs: if seed.tabs.is_empty() {
                    None
                } else {
                    Some(seed.tabs.clone())
                },
                ..Default::default()
            });
        }
    }
    pub fn snapshot(&self) -> BTreeMap<ClientId, ClientSeed> {
        self.clients
            .iter()
            .map(|(id, c)| {
                (
                    *id,
                    ClientSeed {
                        mode_info: c.mode.clone(),
                        tabs: c.tabs.clone().unwrap_or_default(),
                    },
                )
            })
            .collect()
    }
    pub fn reset(&mut self) {
        let mut gate = std::mem::take(&mut self.animation_gate);
        gate.reset();
        *self = Self::default();
        self.animation_gate = gate;
    }
    pub fn client_connected(&mut self, id: ClientId) {
        let client = self.clients.entry(id).or_insert_with(|| Client {
            mode: self.broadcast_mode.clone().unwrap_or_default(),
            ..Default::default()
        });
        if client.cursor.is_none() {
            client.cursor = Some(Node::Inbox);
        }
        if client.panes.is_none() {
            client.panes = self.broadcast_panes.clone();
        }
        if client.tabs.is_none() {
            client.tabs = self.broadcast_tabs.clone();
        }
    }
    pub fn client_disconnected(&mut self, id: ClientId) {
        self.pending_management.retain(|_, p| p.client != id);
        self.pending_prompts.retain(|_, p| p.client != id);
        self.pending_worktree_creations.remove(&id);
        self.clients.remove(&id);
        self.animation_views.retain(|(_, client)| *client != id);
        self.invalidate_animation_frames(Some(id));
        self.invisible_views
            .retain(|(_, client)| *client != Some(id));
        self.arm_animation();
        self.row_cache
            .borrow_mut()
            .retain(|(client, _), _| *client != id);
        self.session_inventory.borrow_mut().remove(&id);
        self.focused_panes.borrow_mut().remove(&id);
        self.dimensions.retain(|(_, client), _| *client != id);
        self.opening_decisions.retain(|(_, client)| *client != id);
    }
    pub fn slot_added(&mut self, slot: &Slot) {
        self.animation_views.retain(|(id, _)| *id != slot.id);
        self.animation_frames.retain(|(id, _), _| *id != slot.id);
        self.animation_pending_views
            .retain(|(id, _)| *id != slot.id);
        self.invisible_views.retain(|(id, _)| *id != Some(slot.id));
        self.arm_animation();
        self.opening_decisions.retain(|(id, _)| *id != slot.id);
        self.row_cache.borrow_mut().clear();
        if self.slots.is_empty() {
            self.timer_requests.push(1.0);
        }
        self.focused_panes.borrow_mut().clear();
        self.slots
            .insert(slot.id, SlotConfig::new(&slot.configuration));
        set_selectable(true);
        subscribe(&[
            EventType::ActionComplete,
            EventType::PromptResult,
            EventType::ModeUpdate,
            EventType::TabUpdate,
            EventType::PaneUpdate,
            EventType::SessionUpdate,
            EventType::SessionPreview,
            EventType::Timer,
            EventType::GlobalAttentionUpdate,
            EventType::SessionCountsUpdate,
            EventType::Key,
            EventType::Mouse,
            EventType::Visible,
        ]);
        request_permission(&[
            PermissionType::OpenTerminalsOrPlugins,
            PermissionType::ReadApplicationState,
            PermissionType::ChangeApplicationState,
        ]);
    }
    pub fn slot_removed(&mut self, id: SlotId) {
        self.animation_views.retain(|(slot, _)| *slot != id);
        self.animation_frames.retain(|(slot, _), _| *slot != id);
        self.animation_pending_views.retain(|(slot, _)| *slot != id);
        self.invisible_views.retain(|(slot, _)| *slot != Some(id));
        self.arm_animation();
        self.row_cache.borrow_mut().clear();
        self.focused_panes.borrow_mut().clear();
        self.slots.remove(&id);
        self.dimensions.retain(|(slot, _), _| *slot != id);
        self.opening_decisions.retain(|(slot, _)| *slot != id);
    }
    fn dispatch(&mut self, intent: Intent) {
        #[cfg(test)]
        self.intents.push(intent.clone());
        match intent {
            Intent::Notice(message) => {
                prompt(PromptRequest::notify(message).title("Sidebar"));
            },
            Intent::NewSession => start_session_in_host_directory(),
            Intent::SwitchToWorktree(target) => {
                switch_session_with_options(ConnectToSession {
                    name: Some(target.name),
                    managed_worktree_id: Some(target.session_id),
                    cwd: Some(target.path),
                    ..Default::default()
                });
            },
            Intent::Width(slot, width) => set_pane_width(PaneId::Plugin(slot), width),
            Intent::Focus(pane) => focus_pane_with_id(pane, false, false),
            Intent::SwitchManaged(name, id, tab, pane) => {
                switch_session_with_options(ConnectToSession {
                    name: Some(name),
                    managed_worktree_id: Some(id),
                    tab_position: tab,
                    pane_id: pane.map(|pane| match pane {
                        PaneId::Plugin(id) => (id, true),
                        PaneId::Terminal(id) => (id, false),
                    }),
                    ..Default::default()
                })
            },
            Intent::Switch {
                name,
                session_id,
                endpoint_stamp,
                tab,
                pane,
            } => switch_session_with_options(ConnectToSession {
                name: Some(name),
                session_id,
                endpoint_stamp,
                tab_position: tab,
                pane_id: pane.map(|pane| match pane {
                    PaneId::Plugin(id) => (id, true),
                    PaneId::Terminal(id) => (id, false),
                }),
                ..Default::default()
            }),
            Intent::OpenSessionManager {
                cols,
                rows,
                initial_view,
            } => {
                let mut configuration = BTreeMap::from([("role".into(), "manager_focused".into())]);
                if let Some(view) = initial_view {
                    configuration.insert("initial_view".into(), view.into());
                }
                open_plugin_popup_with_options(
                    "tessera:session-manager",
                    configuration,
                    1,
                    1,
                    cols.saturating_sub(2).max(1),
                    rows.saturating_sub(2).max(1),
                    PopupOptions::default().capture_all_keys(true),
                );
            },
            Intent::Exit => move_focus(Direction::Right),
            Intent::Preview(name, session_id, endpoint_stamp) => {
                get_session_preview_by_id(&name, &session_id, endpoint_stamp)
            },
        }
    }
    fn toggle(&mut self) {
        // A manual choice applies to the current session's openings. A delayed
        // initial tab snapshot must not reverse it after the user has acted.
        for slot in self.slots.keys() {
            for client in self.clients.keys() {
                self.opening_decisions.insert((*slot, *client));
            }
        }
        self.set_compact(!self.compact);
    }
    fn set_compact(&mut self, compact: bool) {
        self.invalidate_animation_frames(None);
        self.compact = compact;
        let widths: Vec<_> = self
            .slots
            .iter()
            .map(|(id, c)| {
                Intent::Width(
                    *id,
                    if self.compact {
                        c.collapsed_width
                    } else {
                        c.width
                    },
                )
            })
            .collect();
        for intent in widths {
            self.dispatch(intent);
        }
    }
    fn auto_collapse_on_open(&mut self, slot: SlotId, client: ClientId) -> bool {
        if self.opening_decisions.contains(&(slot, client)) {
            return false;
        }
        let Some(threshold) = self.slots.get(&slot).and_then(|c| c.auto_collapse_below) else {
            self.opening_decisions.insert((slot, client));
            return false;
        };
        let Some(columns) = self
            .clients
            .get(&client)
            .and_then(|c| c.tabs.as_ref())
            .and_then(|tabs| tabs.iter().find(|tab| tab.active))
            .map(|tab| tab.display_area_columns)
            .filter(|columns| *columns > 0)
        else {
            return false;
        };
        self.opening_decisions.insert((slot, client));
        if columns < threshold {
            self.set_compact(true);
            true
        } else {
            false
        }
    }
    pub fn pipe(&mut self, message: &PipeMessage) -> RenderResponse {
        self.invalidate_animation_frames(None);
        if message.name == TOGGLE_PIPE {
            self.toggle();
            RenderResponse::All
        } else if self.indicator.handle_pipe(message) {
            self.invalidate_inventory();
            RenderResponse::All
        } else {
            RenderResponse::Nothing
        }
    }
    fn request_missing_previews(&mut self) {
        let peers: Vec<_> = self
            .browser
            .sessions
            .iter()
            .filter(|session| !session.is_current_session && session.tabs.is_empty())
            .filter(|session| {
                !self.pending_previews.contains_key(&session.name)
                    && !self.preview_requests.contains(&session.name)
            })
            .filter_map(|session| {
                let peer = PreviewPeer {
                    session_id: session.session_id.clone()?,
                    runtime_id: session.runtime_id.clone(),
                    endpoint_stamp: session.endpoint_stamp.clone(),
                };
                Some((session.name.clone(), peer))
            })
            .collect();
        for (name, peer) in peers {
            let session_id = peer.session_id.clone();
            let endpoint_stamp = peer.endpoint_stamp.clone();
            self.pending_previews.insert(name.clone(), peer);
            self.preview_requests.insert(name.clone());
            self.dispatch(Intent::Preview(name, session_id, endpoint_stamp));
        }
    }
    fn inventory_session_name<'a>(&'a self, client: &'a Client) -> Option<&'a str> {
        self.browser
            .sessions
            .iter()
            .find(|session| session.is_current_session)
            .map(|session| session.name.as_str())
            .or_else(|| {
                (client.mode.mode != InputMode::RenameSession)
                    .then_some(client.mode.session_name.as_deref())
                    .flatten()
            })
    }

    fn sessions_for(&self, id: ClientId) -> Rc<Vec<BrowserSession>> {
        if let Some(sessions) = self.session_inventory.borrow().get(&id) {
            return sessions.clone();
        }
        let sessions = Rc::new(self.build_session_inventory(id));
        self.session_inventory
            .borrow_mut()
            .insert(id, sessions.clone());
        sessions
    }

    fn build_session_inventory(&self, id: ClientId) -> Vec<BrowserSession> {
        #[cfg(test)]
        self.inventory_builds.set(self.inventory_builds.get() + 1);
        let client = self.clients.get(&id);
        // The registry-backed inventory owns the row names. Attention can
        // lag it during a rename.
        self.browser.sessions_for(
            client.and_then(|c| self.inventory_session_name(c)),
            client.and_then(|c| c.tabs.as_deref()),
            client.and_then(|c| c.panes.as_ref()),
            false,
        )
    }

    fn invalidate_inventory(&self) {
        self.session_inventory.borrow_mut().clear();
        self.row_cache.borrow_mut().clear();
    }
    fn matches_worktree_identity(
        session: &SessionInfo,
        id: &str,
        registered_name: Option<&str>,
    ) -> bool {
        match session.session_id.as_deref() {
            Some(actual) => actual == id,
            None => registered_name == Some(session.name.as_str()),
        }
    }
    fn refresh_worktrees(&mut self) {
        match list_worktree_sessions() {
            Ok(records) => self.worktrees = records,
            Err(error) => {
                tessera_tile::component_eprintln!("Cannot read worktree relationships: {}", error)
            },
        }
    }
    fn content_pane(&self, session: &SessionInfo, pane: &PaneInfo) -> bool {
        if pane.is_plugin {
            if session.is_current_session && self.slots.contains_key(&pane.id) {
                return false;
            }
            let plugin = session.plugins.get(&pane.id);
            let location = plugin
                .map(|p| p.location.as_str())
                .or(pane.plugin_url.as_deref());
            if location.is_some_and(is_builtin_bar_url)
                || plugin.is_none()
                    && matches!(
                        location,
                        Some("tab-bar" | "status-bar" | "compact-bar" | "sidebar")
                    )
            {
                return false;
            }
        }
        true
    }
    fn rows(&self, id: ClientId, compact: bool) -> std::rc::Rc<Vec<Row>> {
        if let Some(rows) = self.row_cache.borrow().get(&(id, compact)) {
            return rows.clone();
        }
        let rows = std::rc::Rc::new(self.build_rows(id, compact));
        self.row_cache
            .borrow_mut()
            .insert((id, compact), rows.clone());
        rows
    }
    fn pane_mark(&self, session: &SessionInfo, pane: &PaneInfo) -> Mark {
        if self.indicator.global.is_some() {
            self.attention_index
                .pane(None, &session.name, &pane_id(pane))
        } else {
            Mark {
                status: pane.attention.effective_status(),
                muted: pane.attention.is_muted(),
            }
        }
    }
    fn tab_mark(&self, session: &SessionInfo, tab: &TabInfo) -> Mark {
        if self.indicator.global.is_some() {
            self.attention_index.tab(
                None,
                &session.name,
                session
                    .panes
                    .panes
                    .get(&tab.position)
                    .into_iter()
                    .flatten()
                    .filter(|pane| self.content_pane(session, pane))
                    .map(pane_id),
            )
        } else {
            session
                .panes
                .panes
                .get(&tab.position)
                .into_iter()
                .flatten()
                .filter(|pane| self.content_pane(session, pane))
                .map(|pane| self.pane_mark(session, pane))
                .max_by_key(|mark| mark.status)
                .unwrap_or_default()
        }
    }
    fn session_mark(&self, session: &SessionInfo) -> Mark {
        if self.indicator.global.is_some() {
            self.attention_index.session(None, &session.name)
        } else {
            session
                .tabs
                .iter()
                .map(|tab| self.tab_mark(session, tab))
                .max_by_key(|mark| mark.status)
                .unwrap_or_default()
        }
    }
    fn build_rows(&self, id: ClientId, compact: bool) -> Vec<Row> {
        #[cfg(test)]
        self.row_builds.set(self.row_builds.get() + 1);
        let sessions = self.sessions_for(id);
        let mut tree = SessionTree::default();
        for record in &self.worktrees {
            let child = sessions.iter().find(|s| {
                Self::matches_worktree_identity(
                    s,
                    &record.session_id,
                    record.registered_name.as_deref(),
                )
            });
            let parent = sessions.iter().find(|s| {
                Self::matches_worktree_identity(
                    s,
                    &record.parent_id,
                    record.registered_parent_name.as_deref(),
                )
            });
            if let (Some(child), Some(parent)) = (child, parent) {
                if child.name != parent.name {
                    tree.related_parents
                        .insert(child.name.clone(), parent.name.clone());
                }
            }
        }
        let mut listed = Vec::with_capacity(sessions.len());
        for (index, session) in sessions.iter().enumerate() {
            listed.push((index, session.name.clone(), false));
            tree.expanded.insert(session.name.clone());
            let tabs = session
                .tabs
                .iter()
                .enumerate()
                .map(|(tab_index, tab)| {
                    if !compact {
                        tree.expanded_tabs.insert((session.name.clone(), tab_index));
                    }
                    TreeTab {
                        name: tab.display_name().to_owned(),
                        active: tab.active,
                        panes: session
                            .panes
                            .panes
                            .get(&tab.position)
                            .into_iter()
                            .flatten()
                            .filter(|pane| self.content_pane(session, pane))
                            .map(|pane| TreePane {
                                id: pane.id,
                                is_plugin: pane.is_plugin,
                                title: pane.title.clone(),
                                focused: pane.is_focused,
                            })
                            .collect(),
                    }
                })
                .collect();
            tree.set_children(&session.name, tabs);
        }
        let mut rows = vec![Row {
            node: Some(Node::Inbox),
            text: if compact {
                "s:".into()
            } else {
                "Status".into()
            },
            active: false,
            attention: false,
            mark: Mark::default(),
            marker_offset: None,
        }];
        for row in tree.flatten_grouped(&listed, false, 0) {
            let session = &sessions[row.original_index];
            match row.node {
                TreeNode::Session => {
                    let mark = self.session_mark(session);
                    if row.original_index > 0 {
                        rows.push(Row {
                            node: None,
                            text: String::new(),
                            active: false,
                            attention: false,
                            mark: Mark::default(),
                            marker_offset: None,
                        });
                    }
                    let session_label = if session.is_current_session
                        && self
                            .clients
                            .get(&id)
                            .is_some_and(|c| c.mode.mode == InputMode::RenameSession)
                    {
                        self.clients[&id]
                            .mode
                            .session_name
                            .as_deref()
                            .filter(|name| !name.is_empty())
                            .unwrap_or("Enter name...")
                    } else {
                        &session.name
                    };
                    let worktree = self.worktrees.iter().find(|r| {
                        Self::matches_worktree_identity(
                            session,
                            &r.session_id,
                            r.registered_name.as_deref(),
                        )
                    });
                    let expanded_label = if let Some(record) = worktree {
                        let orphan = if sessions.iter().any(|s| {
                            Self::matches_worktree_identity(
                                s,
                                &record.parent_id,
                                record.registered_parent_name.as_deref(),
                            )
                        }) {
                            String::new()
                        } else {
                            format!(" ← {} (unavailable)", record.parent_name)
                        };
                        format!("[wt] {session_label}{orphan}")
                    } else {
                        session_label.to_owned()
                    };
                    let row_start = rows.len();
                    rows.push(Row {
                        node: Some(Node::Session(session.name.clone())),
                        text: if compact {
                            compact_label(session_label, row.original_index + 1)
                        } else {
                            if mark.working() {
                                format!(
                                    "{}  {}",
                                    if session.is_current_session { "*" } else { " " },
                                    expanded_label
                                )
                            } else {
                                format!(
                                    "{} {}",
                                    if session.is_current_session { "*" } else { " " },
                                    expanded_label
                                )
                            }
                        },
                        active: session.is_current_session,
                        attention: false,
                        mark,
                        marker_offset: Some(1),
                    });
                    if !compact && row.depth > 0 {
                        rows[row_start].text =
                            format!("{}{}", " ".repeat(row.depth * 4), rows[row_start].text);
                        rows[row_start].marker_offset = Some(1 + row.depth * 4);
                    }
                },
                TreeNode::Tab(index) => {
                    let tab = &session.tabs[index];
                    let mark = self.tab_mark(session, tab);
                    let tab_label = if session.is_current_session
                        && tab.name.is_empty()
                        && self
                            .clients
                            .get(&id)
                            .is_some_and(|c| c.mode.mode == InputMode::RenameTab)
                    {
                        "Enter name..."
                    } else {
                        tab.display_name()
                    };
                    rows.push(Row {
                        node: Some(Node::Tab(session.name.clone(), session.tab_identity(tab))),
                        text: if compact {
                            compact_label(tab_label, index + 1)
                        } else {
                            if mark.working() {
                                format!("  {}  {}", if tab.active { "*" } else { " " }, tab_label)
                            } else {
                                format!("  {} {}", if tab.active { "*" } else { " " }, tab_label)
                            }
                        },
                        active: tab.active,
                        attention: false,
                        mark,
                        marker_offset: Some(3),
                    });
                },
                TreeNode::Pane(tab_index, pane_index) => {
                    let tab = &session.tabs[tab_index];
                    let pane = &tree.children[&session.name][tab_index].panes[pane_index];
                    let id = if pane.is_plugin {
                        PaneId::Plugin(pane.id)
                    } else {
                        PaneId::Terminal(pane.id)
                    };
                    let mark = session
                        .panes
                        .panes
                        .get(&tab.position)
                        .into_iter()
                        .flatten()
                        .find(|p| pane_id(p) == id)
                        .map(|p| self.pane_mark(session, p))
                        .unwrap_or_default();
                    let attention = mark.status == AttentionStatus::NeedsYou;
                    let active = tab.active && pane.focused;
                    rows.push(Row {
                        node: Some(Node::Pane(
                            session.name.clone(),
                            session.tab_identity(tab),
                            id,
                        )),
                        text: format!(
                            "    {}{} {}",
                            if active { "*" } else { " " },
                            if attention { "!" } else { " " },
                            pane.title
                        ),
                        active,
                        attention,
                        mark,
                        marker_offset: Some(5),
                    });
                },
                TreeNode::Exited | TreeNode::Recent => {},
            }
            let normal_depth = match row.node {
                TreeNode::Tab(_) => 1,
                TreeNode::Pane(_, _) => 2,
                _ => row.depth,
            };
            if !compact && row.depth > normal_depth {
                if let Some(last) = rows.last_mut() {
                    let extra = (row.depth - normal_depth) * 4;
                    last.text = format!("{}{}", " ".repeat(extra), last.text);
                    last.marker_offset = last.marker_offset.map(|offset| offset + extra);
                }
            }
        }
        rows
    }
    fn compact_for(&self, context: EventContext) -> bool {
        context
            .slot_id
            .zip(context.client_id)
            .and_then(|key| self.dimensions.get(&key))
            .map(|(_, cols)| *cols <= 4)
            .unwrap_or(self.compact)
    }
    fn reconcile(&mut self, id: ClientId, compact: bool) -> std::rc::Rc<Vec<Row>> {
        let rows = self.rows(id, compact);
        let c = self.clients.entry(id).or_default();
        if !rows.iter().any(|r| r.node.is_some() && r.node == c.cursor) {
            let parent = match &c.cursor {
                Some(Node::Pane(s, tab, _)) => Some(Node::Tab(s.clone(), *tab)),
                Some(Node::Tab(s, _)) => Some(Node::Session(s.clone())),
                _ => None,
            };
            c.cursor = parent
                .filter(|p| rows.iter().any(|r| r.node.as_ref() == Some(p)))
                .or(Some(Node::Inbox));
        }
        rows
    }
    fn navigate(&mut self, id: ClientId, compact: bool, delta: isize) {
        let rows = self.reconcile(id, compact);
        let selectable: Vec<_> = rows.iter().filter_map(|r| r.node.as_ref()).collect();
        let c = self.clients.get_mut(&id).unwrap();
        let index = selectable
            .iter()
            .position(|n| Some(*n) == c.cursor.as_ref())
            .unwrap_or(0);
        c.cursor = selectable
            .get(
                index
                    .saturating_add_signed(delta)
                    .min(selectable.len().saturating_sub(1)),
            )
            .map(|node| (*node).clone());
    }
    fn next_session(&mut self, id: ClientId, compact: bool) {
        let rows = self.reconcile(id, compact);
        // The row model includes worktree grouping and the client's overlays.
        // Use its order rather than independently sorting the session inventory.
        let sessions: Vec<_> = rows
            .iter()
            .filter_map(|row| match &row.node {
                Some(Node::Session(name)) => Some(name),
                _ => None,
            })
            .collect();
        let client = self.clients.get_mut(&id).unwrap();
        let owning_session = match &client.cursor {
            Some(Node::Session(name) | Node::Tab(name, _) | Node::Pane(name, _, _)) => Some(name),
            _ => None,
        };
        let next = owning_session
            .and_then(|name| sessions.iter().position(|candidate| *candidate == name))
            .map(|index| (index + 1) % sessions.len())
            .unwrap_or(0);
        client.cursor = Some(
            sessions
                .get(next)
                .map(|name| Node::Session((*name).clone()))
                .unwrap_or(Node::Inbox),
        );
    }
    fn session_identity_changed(previous: &SessionInfo, next: &SessionInfo) -> bool {
        previous
            .session_id
            .as_ref()
            .is_some_and(|id| next.session_id.as_ref() != Some(id))
            || previous
                .runtime_id
                .as_ref()
                .is_some_and(|id| next.runtime_id.as_ref() != Some(id))
            || previous
                .endpoint_stamp
                .as_ref()
                .is_some_and(|stamp| next.endpoint_stamp.as_ref() != Some(stamp))
    }
    fn reconcile_peer_previews(&mut self, sessions: &[SessionInfo]) {
        let mut renamed = Vec::new();
        for previous in self
            .browser
            .sessions
            .iter()
            .filter(|s| !s.is_current_session)
        {
            let next = sessions.iter().find(|next| {
                let same_identity = match (previous.session_id.as_ref(), next.session_id.as_ref()) {
                    (Some(previous), Some(next)) => previous == next,
                    _ => previous.name == next.name,
                };
                same_identity && !Self::session_identity_changed(previous, next)
            });
            if next.is_some_and(|next| next.name == previous.name) {
                continue;
            }
            let preview = self.browser.previews.remove(&previous.name);
            if let (Some(next), Some(tabs)) = (next.filter(|next| next.tabs.is_empty()), preview) {
                renamed.push((next.name.clone(), tabs));
            }
            self.preview_requests.remove(&previous.name);
        }
        self.browser.previews.extend(renamed);
    }
    fn apply_session_snapshot(&mut self, sessions: Vec<SessionInfo>) {
        let updated_selections: Vec<_> = self
            .clients
            .iter()
            .filter_map(|(&id, client)| {
                let mut cursor = client.cursor.clone()?;
                let (name, tab_id) = match &mut cursor {
                    Node::Tab(name, tab_id) | Node::Pane(name, tab_id, _) => (name, Some(*tab_id)),
                    Node::Session(name) => (name, None),
                    Node::Inbox => return None,
                };
                let previous = self
                    .browser
                    .sessions
                    .iter()
                    .find(|session| session.name == *name);
                let next = previous
                    .and_then(|session| session.session_id.as_deref())
                    .and_then(|id| {
                        sessions
                            .iter()
                            .find(|session| session.session_id.as_deref() == Some(id))
                    })
                    .or_else(|| sessions.iter().find(|session| session.name == *name));
                let replaced_or_gone = previous.is_some_and(|previous| match next {
                    Some(next) => Self::session_identity_changed(previous, next),
                    None => {
                        !previous.is_current_session
                            && (previous.session_id.is_some() || previous.runtime_id.is_some())
                    },
                });
                // A preview's numeric tab position can coincide with a different live tab ID.
                let promoted_preview = matches!(tab_id, Some(TabIdentity::Preview(_)))
                    && next.is_some_and(|session| !session.tabs.is_empty());
                if replaced_or_gone || promoted_preview {
                    Some((id, Node::Inbox))
                } else if let Some(next) = next.filter(|session| session.name != *name) {
                    name.clone_from(&next.name);
                    Some((id, cursor))
                } else {
                    None
                }
            })
            .collect();
        for (id, cursor) in updated_selections {
            self.clients.get_mut(&id).unwrap().cursor = Some(cursor);
        }
        self.reconcile_peer_previews(&sessions);
        self.invalidate_animation_frames(None);
        self.invalidate_inventory();
        self.browser.replace_sessions(sessions);
    }
    fn activate(&mut self, id: ClientId) {
        self.activate_with_refresh(id, |sidebar| {
            if let Ok(snapshot) = get_session_list() {
                sidebar.apply_session_snapshot(snapshot.live_sessions);
            }
        });
    }
    fn open_session_manager(&mut self, client: ClientId, initial_view: Option<&'static str>) {
        let tab = self
            .clients
            .get(&client)
            .and_then(|c| c.tabs.as_ref())
            .and_then(|tabs| tabs.iter().find(|t| t.active));
        self.dispatch(Intent::OpenSessionManager {
            cols: tab
                .map(|t| t.display_area_columns)
                .filter(|v| *v > 0)
                .unwrap_or(80),
            rows: tab
                .map(|t| t.display_area_rows)
                .filter(|v| *v > 0)
                .unwrap_or(24),
            initial_view,
        });
    }

    fn activate_with_refresh(&mut self, id: ClientId, refresh: impl FnOnce(&mut Self)) {
        let node = self
            .clients
            .get(&id)
            .and_then(|c| c.cursor.clone())
            .unwrap_or(Node::Inbox);
        if node == Node::Inbox {
            self.open_session_manager(id, Some("inbox"));
            return;
        }
        let (name, tab_id, selected_pane) = match node {
            Node::Session(name) => (name, None, None),
            Node::Tab(name, tab) => (name, Some(tab), None),
            Node::Pane(name, tab, pane) => (name, Some(tab), Some(pane)),
            Node::Inbox => unreachable!(),
        };
        let previous_sessions = self.sessions_for(id);
        let previous_session = previous_sessions
            .iter()
            .find(|session| session.name == name);
        let selected_managed = previous_session
            .and_then(|session| {
                self.worktrees.iter().find(|record| {
                    Self::matches_worktree_identity(
                        session,
                        &record.session_id,
                        record.registered_name.as_deref(),
                    )
                })
            })
            .map(|record| record.session_id.clone());
        // Refresh the host snapshot before selecting a destination: the session tree's
        // periodic snapshots can precede the client's latest focus movement.
        refresh(self);
        let sessions = self.sessions_for(id);
        let by_id = |id: &str| {
            sessions
                .iter()
                .find(|session| session.session_id.as_deref() == Some(id))
        };
        let session = match selected_managed.as_deref() {
            Some(id) => by_id(id),
            None => previous_session
                .and_then(|session| session.session_id.as_deref())
                .and_then(by_id)
                .or_else(|| sessions.iter().find(|session| session.name == name)),
        };
        let Some(session) = session else {
            if let Some(managed) = selected_managed {
                self.dispatch(Intent::SwitchManaged(name, managed, Some(0), selected_pane));
            }
            return;
        };
        if tab_id.is_some_and(|identity| session.tab(identity).is_none())
            || previous_session
                .is_some_and(|previous| Self::session_identity_changed(previous, session))
        {
            self.dispatch(Intent::Notice(
                "The selected item changed. Select it again.".into(),
            ));
            return;
        }
        let tab = tab_id
            .and_then(|id| session.tab(id))
            .or_else(|| session.tabs.iter().find(|t| t.active))
            .or_else(|| session.tabs.first());
        let Some(tab) = tab else {
            if tab_id.is_none() && !session.is_current_session {
                if let Some(managed) = selected_managed {
                    self.dispatch(Intent::SwitchManaged(
                        session.name.clone(),
                        managed,
                        None,
                        None,
                    ));
                } else if session.session_id.is_some() {
                    self.dispatch(Intent::Switch {
                        name: session.name.clone(),
                        session_id: session.session_id.clone(),
                        endpoint_stamp: session.endpoint_stamp.clone(),
                        tab: None,
                        pane: None,
                    });
                }
            }
            return;
        };
        let panes: Vec<_> = session
            .panes
            .panes
            .get(&tab.position)
            .into_iter()
            .flatten()
            .filter(|p| self.content_pane(session, p))
            .collect();
        let remembered = self
            .clients
            .get(&id)
            .and_then(|c| c.last_content.get(&tab.tab_id))
            .copied()
            .filter(|p| session.is_current_session && panes.iter().any(|pane| pane_id(pane) == *p));
        let historical = session
            .pane_history
            .get(&id)
            .filter(|_| session.is_current_session)
            .and_then(|history| {
                history
                    .iter()
                    .rev()
                    .find(|id| panes.iter().any(|pane| pane_id(pane) == **id))
            })
            .copied();
        let Some(target) = resolve_activation(
            session,
            tab_id,
            selected_pane.or(historical).or(remembered),
            |pane| self.content_pane(session, pane),
        ) else {
            return;
        };
        let pane = target.pane_id;
        if session.is_current_session {
            if let Some(pane) = pane {
                self.dispatch(Intent::Focus(pane));
            }
        } else {
            if let Some(managed) = selected_managed {
                self.dispatch(Intent::SwitchManaged(
                    session.name.clone(),
                    managed,
                    Some(target.tab_position),
                    pane,
                ));
            } else {
                self.dispatch(Intent::Switch {
                    name: session.name.clone(),
                    session_id: session.session_id.clone(),
                    endpoint_stamp: session.endpoint_stamp.clone(),
                    tab: Some(target.tab_position),
                    pane,
                });
            }
        }
    }
    pub fn update(&mut self, event: &Event, context: EventContext) -> RenderResponse {
        if let Event::ClientTimer(_) = event {
            let now = Instant::now();
            if let Some(client) = context.client_id {
                if self
                    .pending_worktree_creations
                    .get(&client)
                    .is_some_and(|pending| now >= pending.next_poll)
                {
                    self.poll_worktree_creation(Some(client));
                }
            }
            return context
                .client_id
                .map(|client| self.management_tick(client, now, is_session_endpoint_missing))
                .unwrap_or_default();
        }
        if matches!(event, Event::Visible(_))
            && context
                .slot_id
                .is_some_and(|slot| !self.slots.contains_key(&slot))
        {
            return RenderResponse::Nothing;
        }
        if !matches!(event, Event::Timer(_)) {
            self.invalidate_animation_frames(context.client_id);
        }
        if let Event::Visible(visible) = event {
            let key = (context.slot_id, context.client_id);
            if *visible {
                self.invisible_views.remove(&key);
            } else {
                self.invisible_views.insert(key);
                self.animation_views.retain(|(slot, id)| {
                    !(context.slot_id.is_none_or(|s| s == *slot)
                        && context.client_id.is_none_or(|c| c == *id))
                });
            }
            self.arm_animation();
            return if *visible {
                RenderResponse::Slots(self.slots.keys().copied().collect())
            } else {
                RenderResponse::Nothing
            };
        }
        if let Event::TabUpdate(_) = event {
            self.animation_views
                .retain(|(_, id)| context.client_id.is_some_and(|client| client != *id));
            self.arm_animation();
        }
        if let Event::GlobalAttentionUpdate(global) = event {
            self.attention_index.update(global);
        }

        let cursor_input = context.client_id.is_some()
            && match event {
                Event::Key(key) => {
                    key.key_modifiers.is_empty()
                        && matches!(
                            key.bare_key,
                            BareKey::Up
                                | BareKey::Down
                                | BareKey::Tab
                                | BareKey::Char('j')
                                | BareKey::Char('k')
                                | BareKey::Home
                                | BareKey::End
                                | BareKey::PageUp
                                | BareKey::PageDown
                        )
                        && !context
                            .slot_id
                            .and_then(|slot| self.slots.get(&slot))
                            .map(|config| config.toggle == *key)
                            .unwrap_or(false)
                },
                Event::Mouse(Mouse::ScrollUp(_) | Mouse::ScrollDown(_)) => true,
                _ => false,
            };
        if matches!(
            event,
            Event::SessionUpdate(..)
                | Event::GlobalAttentionUpdate(_)
                | Event::SessionPreview(_)
                | Event::ModeUpdate(_)
                | Event::TabUpdate(_)
                | Event::PaneUpdate(_)
        ) {
            self.invalidate_inventory();
        }
        if matches!(
            event,
            Event::SessionUpdate(..) | Event::GlobalAttentionUpdate(_)
        ) {
            self.refresh_worktrees();
        }
        self.indicator.update(event);
        match event {
            Event::ActionComplete(_, _, completion) => {
                self.management_ack(context.client_id, completion);
            },
            Event::PromptResult(request_id, result) => self.prompt_result(*request_id, result),
            Event::SessionUpdate(sessions, _) => {
                self.apply_session_snapshot(sessions.clone());
                self.request_missing_previews();
            },
            Event::SessionPreview(preview) => {
                let requested = self.pending_previews.remove(&preview.session_name);
                let current = self
                    .browser
                    .sessions
                    .iter()
                    .find(|session| session.name == preview.session_name);
                if preview.error.is_none()
                    && requested.zip(current).is_some_and(|(peer, session)| {
                        session.session_id.as_ref() == Some(&peer.session_id)
                            && session.runtime_id == peer.runtime_id
                            && session.endpoint_stamp == peer.endpoint_stamp
                    })
                {
                    let changed = self
                        .browser
                        .previews
                        .get(&preview.session_name)
                        .map(|old| !same_preview_structure(old, &preview.tabs))
                        .unwrap_or(false);
                    if changed
                        && !self
                            .browser
                            .sessions
                            .iter()
                            .any(|s| s.name == preview.session_name && !s.tabs.is_empty())
                    {
                        for client in self.clients.values_mut() {
                            if matches!(&client.cursor,Some(Node::Tab(s,..)|Node::Pane(s,..)) if s==&preview.session_name)
                            {
                                client.cursor = Some(Node::Session(preview.session_name.clone()));
                            }
                        }
                    }
                    self.browser.set_preview(preview);
                }
            },
            Event::Timer(_) if self.has_slots() => {
                // Live previews fill metadata gaps. Refresh periodically, not on
                // every attention update or completed preview response.
                self.preview_requests.clear();
                self.request_missing_previews();
                self.timer_requests.push(1.0);
                // SessionUpdate supplies live tab/pane changes. Re-querying all
                // historical suggestions each second only blocks navigation.
                return RenderResponse::Nothing;
            },
            Event::SessionCountsUpdate(_) => {
                self.request_missing_previews();
                return RenderResponse::Nothing;
            },
            Event::ModeUpdate(mode) => {
                if let Some(id) = context.client_id {
                    self.clients.entry(id).or_default().mode = mode.clone();
                } else {
                    self.broadcast_mode = Some(mode.clone());
                    for client in self.clients.values_mut() {
                        client.mode = mode.clone();
                    }
                }
            },
            Event::TabUpdate(tabs) => {
                if let Some(id) = context.client_id {
                    self.clients.entry(id).or_default().tabs = Some(tabs.clone());
                } else {
                    self.broadcast_tabs = Some(tabs.clone());
                    for client in self.clients.values_mut() {
                        client.tabs = Some(tabs.clone());
                    }
                }
            },
            Event::PaneUpdate(panes) => {
                self.broadcast_panes = Some(panes.clone());
                // PaneInfo::is_focused is the union of every client's focus. Never
                // use that union to overwrite another client's return destination.
                let focused = context.client_id.and_then(|id| self.focused_pane(id));
                let ids = context
                    .client_id
                    .map(|id| vec![id])
                    .unwrap_or_else(|| self.client_ids());
                let single_client = self.clients.len() <= 1;
                for id in ids {
                    let sessions = self.build_session_inventory(id);
                    let current = sessions.iter().find(|s| s.is_current_session);
                    let remembered: Vec<_> = current
                        .into_iter()
                        .flat_map(|session| {
                            session.tabs.iter().filter_map(|tab| {
                                let content: Vec<_> = panes
                                    .panes
                                    .get(&tab.position)
                                    .into_iter()
                                    .flatten()
                                    .filter(|p| self.content_pane(session, p))
                                    .collect();
                                let queried = focused
                                    .filter(|(position, pane)| {
                                        *position == tab.position
                                            && content.iter().any(|p| pane_id(p) == *pane)
                                    })
                                    .map(|(_, pane)| pane);
                                let historical = session
                                    .pane_history
                                    .get(&id)
                                    .and_then(|history| {
                                        history.iter().rev().find(|pane| {
                                            content.iter().any(|p| pane_id(p) == **pane)
                                        })
                                    })
                                    .copied();
                                let only_client_focus =
                                    if single_client && session.connected_clients <= 1 {
                                        content.iter().find(|p| p.is_focused).map(|p| pane_id(p))
                                    } else {
                                        None
                                    };
                                queried
                                    .or(historical)
                                    .or(only_client_focus)
                                    .map(|pane| (tab.tab_id, pane))
                            })
                        })
                        .collect();
                    let client = self.clients.entry(id).or_default();
                    client.last_content.extend(remembered);
                    client.panes = Some(panes.clone());
                }
            },
            Event::Key(key) => {
                use sidebar_keys::SidebarNavigation;

                if let Some(id) = context.client_id {
                    let compact = self.compact_for(context);
                    self.client_connected(id);
                    let navigation_mode = matches!(
                        self.clients[&id].mode.mode,
                        InputMode::Normal | InputMode::Locked
                    );
                    if context
                        .slot_id
                        .is_some_and(|slot| self.is_width_toggle(id, slot, key))
                    {
                        self.toggle();
                    } else if self.handle_management_key(id, key) {
                        return RenderResponse::Client(id);
                    } else if let Some(command) = SidebarNavigation::for_key(key) {
                        match command {
                            SidebarNavigation::NextSession if navigation_mode => {
                                self.next_session(id, compact)
                            },
                            SidebarNavigation::NextSession => {},
                            SidebarNavigation::Next => self.navigate(id, compact, 1),
                            SidebarNavigation::Previous => self.navigate(id, compact, -1),
                            SidebarNavigation::Status => {
                                self.clients.get_mut(&id).unwrap().cursor = Some(Node::Inbox)
                            },
                            SidebarNavigation::Last => self.navigate(id, compact, isize::MAX),
                            SidebarNavigation::PageDown => self.navigate(id, compact, 10),
                            SidebarNavigation::PageUp => self.navigate(id, compact, -10),
                            SidebarNavigation::Activate => {
                                self.reconcile(id, compact);
                                self.activate(id);
                            },
                            SidebarNavigation::FocusContent => self.dispatch(Intent::Exit),
                        }
                    }
                }
            },
            Event::Mouse(Mouse::LeftClick(line, column)) => {
                if let Some((slot, id)) = context.slot_id.zip(context.client_id) {
                    if let Some(&(height, width)) = self.dimensions.get(&(slot, id)) {
                        let g = Geometry::new(height, width);
                        if *line >= 0 && *column < width && (*line as usize) < height {
                            let y = *line as usize;
                            if y == g.mode
                                && (width <= 4 || *column >= g.x + g.width.saturating_sub(3))
                                && *column >= g.x
                                && *column < g.x + g.width
                            {
                                self.toggle();
                            } else if *column >= g.x && *column < g.x + g.width {
                                let compact = width <= 4;
                                let node = if g.inbox_contains(y) {
                                    Some(Node::Inbox)
                                } else if y >= g.tree && y < g.end {
                                    self.rows(id, compact)
                                        .get(
                                            1 + y - g.tree
                                                + self
                                                    .clients
                                                    .get(&id)
                                                    .map(|c| c.offset)
                                                    .unwrap_or(0),
                                        )
                                        .and_then(|r| r.node.clone())
                                } else {
                                    None
                                };
                                if let Some(node) = node {
                                    self.clients.entry(id).or_default().cursor = Some(node);
                                    self.activate(id);
                                }
                            }
                        }
                    }
                }
            },
            Event::Mouse(Mouse::ScrollDown(_)) => {
                if let Some(id) = context.client_id {
                    self.navigate(id, self.compact_for(context), 1);
                }
            },
            Event::Mouse(Mouse::ScrollUp(_)) => {
                if let Some(id) = context.client_id {
                    self.navigate(id, self.compact_for(context), -1);
                }
            },
            _ => {},
        }
        if cursor_input {
            // Show the first input immediately. Only repeated keys within the
            // next frame interval wait, and every input still updates selection.
            if !self.frame_pending {
                self.frame_pending = true;
                self.frame_timers.push(0.016);
                return RenderResponse::Slots(self.slots.keys().copied().collect());
            }
            self.frame_dirty = true;
            return RenderResponse::Nothing;
        }
        RenderResponse::Slots(self.slots.keys().copied().collect())
    }
    #[cfg(test)]
    pub fn render(&mut self, rows: usize, cols: usize, slot: SlotId, id: ClientId) {
        let output = self.render_output_at(rows, cols, slot, id, self.animation_time_ms);
        crate::output::emit(&output);
    }
    // Apply host effects before producing frame bytes.
    pub fn render_output(
        &mut self,
        rows: usize,
        cols: usize,
        slot: SlotId,
        id: ClientId,
    ) -> String {
        self.render_output_at(rows, cols, slot, id, crate::timers::now_ms())
    }
    fn render_output_at(
        &mut self,
        rows: usize,
        cols: usize,
        slot: SlotId,
        id: ClientId,
        now_ms: u64,
    ) -> String {
        self.client_connected(id);
        let key = (slot, id);
        self.animation_time_ms = now_ms;
        if !self.animation_visible(slot, id) {
            self.animation_views.remove(&key);
            self.animation_frames.remove(&key);
            self.arm_animation();
            return String::new();
        }
        if self.dimensions.get(&key) == Some(&(rows, cols))
            && self.animation_pending_views.remove(&key)
        {
            if let Some(cache) = self.animation_frames.get(&key) {
                let output = cache.render(self.animation_time_ms);
                self.arm_animation();
                return output;
            }
        }
        #[cfg(test)]
        {
            self.full_paints += 1;
        }
        let first_render = !self
            .dimensions
            .get(&(slot, id))
            .map(|(r, c)| *r > 0 && *c > 0)
            .unwrap_or(false);
        self.dimensions.insert((slot, id), (rows, cols));
        if rows == 0 || cols == 0 {
            return String::new();
        }
        let automatic = self.auto_collapse_on_open(slot, id);
        if first_render && !automatic {
            if let Some(config) = self.slots.get(&slot) {
                let target = if self.compact {
                    config.collapsed_width
                } else {
                    config.width
                };
                if target != cols {
                    self.dispatch(Intent::Width(slot, target));
                }
            }
        }
        let geometry = Geometry::new(rows, cols);
        let compact = cols <= 4;
        self.compact = compact;
        let entries = self.reconcile(id, compact);
        let mode = self.clients[&id].mode.mode;
        let style = self.clients[&id].mode.style.colors;
        let focused = self.focused_for_client(id).unwrap_or(false);
        let frame_color = if focused {
            style.frame_selected.base
        } else {
            style.frame_unselected.unwrap_or(style.text_unselected).base
        };
        let mut output = String::with_capacity(rows.saturating_mul(cols).saturating_mul(8));
        let simplified = !self.clients[&id].mode.capabilities.arrow_fonts;
        let mut marker_ranges = Vec::new();
        let mut emphasis_ranges = Vec::new();
        // Clear the full panel so disappeared sessions and short last pages leave no remnants.
        for y in 0..rows {
            ansi_line(
                &mut output,
                &" ".repeat(cols),
                0,
                y,
                style.text_unselected.base,
                style.text_unselected.background,
            );
        }
        if geometry.framed {
            ansi_line(
                &mut output,
                &format!("┌{}┐", "─".repeat(cols - 2)),
                0,
                0,
                frame_color,
                style.text_unselected.background,
            );
            ansi_line(
                &mut output,
                &format!("└{}┘", "─".repeat(cols - 2)),
                0,
                rows - 1,
                frame_color,
                style.text_unselected.background,
            );
            for y in 1..rows - 1 {
                ansi_line(
                    &mut output,
                    "│",
                    0,
                    y,
                    frame_color,
                    style.text_unselected.background,
                );
                ansi_line(
                    &mut output,
                    "│",
                    cols - 1,
                    y,
                    frame_color,
                    style.text_unselected.background,
                );
            }
        } else if cols == 4 {
            for y in 0..rows {
                ansi_line(
                    &mut output,
                    "│",
                    3,
                    y,
                    frame_color,
                    style.text_unselected.background,
                );
            }
        }
        let mode_label = match mode {
            InputMode::Normal => "NORMAL",
            InputMode::Locked => "LOCKED",
            InputMode::Resize => "RESIZE",
            InputMode::Pane => "PANE",
            InputMode::Tab => "TAB",
            InputMode::Scroll => "SCROLL",
            InputMode::EnterSearch => "ENTER SEARCH",
            InputMode::Search => "SEARCH",
            InputMode::RenameTab => "RENAME TAB",
            InputMode::RenamePane => "RENAME PANE",
            InputMode::Session => "SESSION",
            InputMode::Move => "MOVE",
            InputMode::Prompt => "PROMPT",
            InputMode::Tmux => "TMUX",
            InputMode::RenameSession => "RENAME SESSION",
        };
        let mode_character = match mode {
            InputMode::EnterSearch => '/',
            InputMode::Search => '?',
            InputMode::RenameTab => 't',
            InputMode::RenamePane => 'p',
            InputMode::Session => 's',
            InputMode::Prompt => '!',
            InputMode::Tmux => 'C',
            InputMode::RenameSession => 'r',
            _ => mode_label.chars().next().unwrap(),
        };
        let label = if compact {
            format!("[{mode_character}]")
        } else {
            aligned(&format!(" {mode_label}"), " ‹", geometry.width)
        };
        let mode_color = match mode {
            InputMode::Normal => style.text_unselected.emphasis_2,
            InputMode::Locked => style.text_unselected.emphasis_3,
            _ => style.text_unselected.emphasis_0,
        };
        ansi_line(
            &mut output,
            &padded(&label, geometry.width),
            geometry.x,
            geometry.mode,
            mode_color,
            style.ribbon_unselected.background,
        );
        if geometry.framed && rows >= 9 {
            ansi_line(
                &mut output,
                &format!("├{}┤", "─".repeat(cols - 2)),
                0,
                2,
                frame_color,
                style.text_unselected.background,
            );
        }
        let global = self.indicator.global.as_ref();
        let counted = global.map(|g| g.counted_items()).unwrap_or_default();
        let needs = counted
            .iter()
            .filter(|i| i.item.attention.effective_status() == AttentionStatus::NeedsYou)
            .count();
        let working = global
            .filter(|g| !g.attention_disabled)
            .map(|g| g.counts.working);
        let running = global.map(|g| g.running()).unwrap_or_else(|| {
            entries
                .iter()
                .filter(|row| matches!(row.node, Some(Node::Session(..))))
                .count()
        });
        let inbox_colors = if self.clients[&id].cursor == Some(Node::Inbox) {
            style.text_selected
        } else {
            style.text_unselected
        };
        if let Some(y) = geometry.inbox {
            let label = if compact {
                "s:".into()
            } else {
                aligned(" Status:", " › ", geometry.width)
            };
            ansi_line(
                &mut output,
                &padded(&label, geometry.width),
                geometry.x,
                y,
                inbox_colors.emphasis_1,
                inbox_colors.background,
            );
        }
        for (y, count, suffix, label, foreground) in [
            (
                geometry.working,
                working,
                'w',
                "working",
                inbox_colors.emphasis_2,
            ),
            (
                geometry.running,
                Some(running),
                'r',
                "running",
                inbox_colors.base,
            ),
        ] {
            if let Some(y) = y {
                let label = if compact {
                    compact_count(count, suffix)
                } else {
                    format!(
                        "  {} {label}",
                        count.map(|n| n.to_string()).unwrap_or_else(|| "-".into())
                    )
                };
                ansi_styled_line(
                    &mut output,
                    &padded(&label, geometry.width),
                    geometry.x,
                    y,
                    foreground,
                    inbox_colors.background,
                    false,
                );
            }
        }
        if let Some(y) = geometry.urgency {
            let summary = if needs > 0 {
                format!(" ! {needs} need input")
            } else if global.map(|g| g.attention_disabled).unwrap_or(false) {
                " Attention disabled".into()
            } else {
                String::new()
            };
            ansi_styled_line(
                &mut output,
                &padded(&summary, geometry.width),
                geometry.x,
                y,
                style.text_unselected.emphasis_0,
                style.text_unselected.background,
                false,
            );
        }
        if let Some(y) = geometry.heading {
            let count = entries
                .iter()
                .filter(|r| matches!(r.node, Some(Node::Session(..))))
                .count();
            let label = format!("─ Sessions ({count}) ");
            let line = format!(
                "├{}{}┤",
                fit(&label, geometry.width),
                "─".repeat(geometry.width.saturating_sub(display_width(&label)))
            );
            ansi_line(
                &mut output,
                &line,
                0,
                y,
                frame_color,
                style.text_unselected.background,
            );
        }
        let c = self.clients.get_mut(&id).unwrap();
        let tree = &entries[1..];
        let capacity = geometry.end.saturating_sub(geometry.tree);
        if let Some(cursor) = tree
            .iter()
            .position(|r| r.node.is_some() && r.node == c.cursor)
        {
            if cursor < c.offset {
                c.offset = cursor;
            } else if cursor >= c.offset + capacity {
                c.offset = cursor.saturating_add(1).saturating_sub(capacity);
            }
        }
        c.offset = c.offset.min(tree.len().saturating_sub(capacity));
        for (y, row) in tree.iter().skip(c.offset).take(capacity).enumerate() {
            let mut label = row.text.clone();
            let mut glyph_offset = None;
            let style_animation = row.mark.working() && compact && display_width(&label) >= 3;
            if row.mark.working() {
                let glyph = row.mark.text(self.animation_time_ms, simplified);
                if compact {
                    if display_width(&label) < 3 {
                        glyph_offset = Some(label.len());
                        label.push_str(glyph);
                    }
                } else if let Some(offset) = row.marker_offset {
                    label.replace_range(offset..offset + 1, glyph);
                    glyph_offset = Some(offset);
                }
            } else if compact && row.active && display_width(&label) < 3 {
                label.push('*');
            }
            let mut label = padded(&label, geometry.width);
            if style_animation {
                label.insert_str(0, "\u{1b}[24m");
            }
            let colors = if row.node.is_some() && row.node == c.cursor {
                style.text_selected
            } else {
                style.text_unselected
            };
            let foreground = if row.attention {
                colors.emphasis_0
            } else if row.active {
                colors.emphasis_2
            } else if row.mark.working() {
                colors.emphasis_1
            } else {
                colors.base
            };
            ansi_styled_line(
                &mut output,
                &label,
                geometry.x,
                geometry.tree + y,
                foreground,
                colors.background,
                matches!(row.node, Some(Node::Session(..))),
            );
            let label_start = output.len() - "\u{1b}[0m".len() - label.len();
            if let Some(offset) = glyph_offset {
                let glyph = row.mark.text(self.animation_time_ms, simplified);
                if offset + glyph.len() <= label.len() {
                    marker_ranges.push(label_start + offset..label_start + offset + glyph.len());
                }
            }
            if style_animation {
                emphasis_ranges.push(label_start..label_start + "\u{1b}[24m".len());
            }
        }
        let cache = FrameCache {
            bytes: output,
            markers: marker_ranges,
            emphasis: emphasis_ranges,
            simplified,
            encoding: session_manager::attention::MarkerEncoding::Ansi,
        };
        if cache.has_working() {
            self.animation_views.insert(key);
        } else {
            self.animation_views.remove(&key);
        }
        let output = cache.render(self.animation_time_ms);
        self.animation_frames.insert(key, cache);
        self.arm_animation();
        output
    }
}
// Shared screen regions keep pinned controls and mouse targets in agreement.
struct Geometry {
    framed: bool,
    x: usize,
    width: usize,
    mode: usize,
    inbox: Option<usize>,
    working: Option<usize>,
    running: Option<usize>,
    urgency: Option<usize>,
    heading: Option<usize>,
    tree: usize,
    end: usize,
}
impl Geometry {
    fn new(rows: usize, cols: usize) -> Self {
        let framed = cols > 4 && rows >= 5;
        let x = usize::from(framed);
        let width = cols.saturating_sub(if framed {
            2
        } else if cols == 4 {
            1
        } else {
            0
        });
        let mode = usize::from(framed);
        let inbox_y = if framed && rows >= 9 { 3 } else { mode + 1 };
        let end = rows.saturating_sub(usize::from(framed));
        // Keep at least one tree row when making room for the three-line action.
        let counters = end.saturating_sub(inbox_y) >= 4;
        let inbox_end = inbox_y + if counters { 3 } else { 1 };
        let urgency = framed && rows >= 9;
        let heading = framed && rows >= 11;
        Self {
            framed,
            x,
            width,
            mode,
            inbox: (inbox_y < end).then_some(inbox_y),
            working: counters.then_some(inbox_y + 1),
            running: counters.then_some(inbox_y + 2),
            urgency: urgency.then_some(inbox_end),
            heading: heading.then_some(inbox_end + usize::from(urgency)),
            tree: (inbox_end + usize::from(urgency) + usize::from(heading)).min(end),
            end,
        }
    }
    fn inbox_contains(&self, y: usize) -> bool {
        [self.inbox, self.working, self.running].contains(&Some(y))
    }
}
fn compact_count(count: Option<usize>, suffix: char) -> String {
    let number = match count {
        Some(n) if n > 99 => "+".into(),
        Some(n) => n.to_string(),
        None => "-".into(),
    };
    format!("{number}{suffix}")
}
fn padded(value: &str, width: usize) -> String {
    let text = fit(value, width);
    format!(
        "{}{}",
        text,
        " ".repeat(width.saturating_sub(display_width(&text)))
    )
}
fn aligned(left: &str, right: &str, width: usize) -> String {
    let right = fit(right, width);
    let left = padded(left, width.saturating_sub(display_width(&right)));
    format!("{left}{right}")
}
fn ansi_line(
    output: &mut String,
    label: &str,
    x: usize,
    y: usize,
    foreground: PaletteColor,
    background: PaletteColor,
) {
    ansi_styled_line(output, label, x, y, foreground, background, true);
}
// Each row has one uniform style. Applying it once avoids the Text component's
// per-grapheme style expansion and reparsing on every navigation frame.
fn ansi_styled_line(
    output: &mut String,
    label: &str,
    x: usize,
    y: usize,
    foreground: PaletteColor,
    background: PaletteColor,
    bold: bool,
) {
    fn color(value: PaletteColor, background: bool) -> String {
        let prefix = if background { 48 } else { 38 };
        match value {
            PaletteColor::Rgb((r, g, b)) => format!("\u{1b}[{prefix};2;{r};{g};{b}m"),
            PaletteColor::EightBit(c) => format!("\u{1b}[{prefix};5;{c}m"),
        }
    }
    output.push_str(&format!(
        "\u{1b}[{};{}H\u{1b}[0;{}m{}{}{}\u{1b}[0m",
        y + 1,
        x + 1,
        if bold { 1 } else { 22 },
        color(foreground, false),
        color(background, true),
        label
    ));
}
// Preview tabs have positional identifiers. Names alone cannot distinguish a
// reorder of duplicate-named tabs; their pane identities distinguish the branches.
fn fit(value: &str, columns: usize) -> String {
    let mut result = String::new();
    for ch in value.chars().filter(|c| !c.is_control()) {
        let mut next = result.clone();
        next.push(ch);
        if display_width(&next) > columns {
            break;
        }
        result = next;
    }
    result
}
fn compact_label(name: &str, index: usize) -> String {
    let initial = name
        .chars()
        .find(|c| !c.is_control() && !c.is_whitespace() && display_width(&c.to_string()) > 0)
        .unwrap_or('?')
        .to_string();
    let digits = index.to_string();
    let available = 3usize.saturating_sub(display_width(&initial));
    let digits = if digits.len() > available {
        digits[digits.len() - available..].to_owned()
    } else {
        digits
    };
    format!("{}{}", fit(&initial, 2), digits)
}

type RowCache = BTreeMap<(ClientId, bool), std::rc::Rc<Vec<Row>>>;
#[cfg(test)]
mod test_host;
#[cfg(test)]
mod tests {
    use super::test_host::scripted;
    use super::*;

    #[test]
    fn native_host_refresh_rejects_query_failure() {
        let (_scope, host) = scripted();
        let mut bar = manageable();
        host.fail_inventory("Inventory unavailable");
        assert!(!bar.refresh_management_snapshot(1));
        assert!(host
            .commands()
            .iter()
            .any(|command| matches!(command, PluginCommand::GetSessionList)));
        assert!(matches!(bar.intents.last(), Some(Intent::Notice(_))));
    }

    #[test]
    fn native_host_refresh_rejects_replaced_runtime() {
        let (_scope, host) = scripted();
        let mut bar = manageable();
        bar.clients.get_mut(&1).unwrap().cursor =
            Some(Node::Tab("alpha".into(), TabIdentity::Live(42)));
        let mut replacement = bar.browser.sessions.clone();
        replacement[0].runtime_id = Some("replacement-runtime".into());
        host.inventory(&replacement);
        assert!(!bar.refresh_management_snapshot(1));
        assert!(host
            .commands()
            .iter()
            .any(|command| matches!(command, PluginCommand::GetSessionList)));
        assert!(bar.pending_management.is_empty());
    }

    #[test]
    fn native_host_management_records_actual_frozen_targets_and_request_ids() {
        let (_scope, host) = scripted();
        let mut bar = manageable();
        let request = queue_management(
            &mut bar,
            1,
            SessionManagementCommand::NewPane { tab_id: 42 },
        );
        assert!(
            matches!(host.management().as_slice(), [PluginCommand::ManageSessionInRuntime {
            request_id, session_name, session_id, runtime_id, command: SessionManagementCommand::NewPane { tab_id: 42 }
        }] if request_id == &request && session_name == "alpha" && session_id == "aaaaaaaaaaaa" && runtime_id == "initial-runtime")
        );
        bar.send_management(
            1,
            "alpha".into(),
            "aaaaaaaaaaaa".into(),
            None,
            SessionManagementCommand::NewTab,
        );
        assert!(
            matches!(host.management().last(), Some(PluginCommand::ManageSession {
            request_id, session_name, session_id, command: SessionManagementCommand::NewTab
        }) if bar.pending_management.contains_key(request_id) && session_name == "alpha" && session_id == "aaaaaaaaaaaa")
        );
    }

    #[test]
    fn native_host_prompt_and_checkout_use_real_ids_tickets_and_completion() {
        let (_scope, host) = scripted();
        let mut bar = manageable();
        press(&mut bar, 1, "Ctrl g");
        let request = host
            .commands()
            .iter()
            .find_map(|command| match command {
                PluginCommand::Prompt { request_id, .. } => Some(*request_id),
                _ => None,
            })
            .unwrap();
        assert!(bar.pending_prompts.contains_key(&request));
        let (reply, ticket) = WorktreeCreationTicket::channel();
        host.checkout(ticket);
        bar.update(
            &Event::PromptResult(
                request,
                PromptResult::Answered(PromptValue::Text("feature".into())),
            ),
            EventContext {
                client_id: Some(1),
                slot_id: None,
            },
        );
        assert!(bar.pending_worktree_creations.contains_key(&1));
        assert!(host.commands().iter().any(|command| matches!(command, PluginCommand::CreateWorktreeSessionInBackground { branch } if branch == "feature")));
        assert!(host.commands().iter().any(|command| matches!(command, PluginCommand::SetClientTimeout(seconds) if *seconds == CHECKOUT_RESULT_POLL.as_secs_f64())));
        bar.poll_worktree_creation(Some(2));
        assert!(bar.pending_worktree_creations.contains_key(&1));
        assert!(reply.accept());
        bar.poll_worktree_creation(Some(1));
        let target = WorktreeConnectTarget {
            name: "checkout".into(),
            session_id: "exact-worktree".into(),
            path: "/checkout".into(),
        };
        assert!(reply.finish(Ok(target.clone())));
        bar.poll_worktree_creation(Some(1));
        assert!(bar.pending_worktree_creations.is_empty());
        assert!(
            matches!(host.commands().last(), Some(PluginCommand::SwitchSession(connect)) if connect.name.as_deref() == Some("checkout") && connect.managed_worktree_id.as_deref() == Some("exact-worktree") && connect.cwd.as_ref() == Some(&target.path))
        );
    }
    fn manageable() -> Sidebar {
        let mut bar = ready();
        bar.browser.sessions[0].session_id = Some("aaaaaaaaaaaa".into());
        bar
    }
    fn queue_management(
        bar: &mut Sidebar,
        client: ClientId,
        command: SessionManagementCommand,
    ) -> String {
        bar.send_management(
            client,
            "alpha".into(),
            "aaaaaaaaaaaa".into(),
            bar.browser.sessions[0].runtime_id.clone(),
            command,
        );
        bar.pending_management
            .iter()
            .max_by_key(|(_, pending)| pending.sequence)
            .map(|(request, _)| request.clone())
            .unwrap()
    }
    fn queue_rename(bar: &mut Sidebar) -> String {
        queue_management(
            bar,
            1,
            SessionManagementCommand::RenameTab {
                tab_id: 42,
                name: "confirmed".into(),
            },
        )
    }
    fn completion(request: &str) -> BTreeMap<String, String> {
        [
            ("session_management_request".into(), request.into()),
            ("session_management_id".into(), "aaaaaaaaaaaa".into()),
            ("session_management_status".into(), "ok".into()),
        ]
        .into()
    }
    fn failed_completion(request: &str, message: &str) -> BTreeMap<String, String> {
        let mut reply = completion(request);
        reply.insert("session_management_status".into(), "error".into());
        reply.insert("session_management_error".into(), message.into());
        reply
    }
    fn deliver_completion(bar: &mut Sidebar, client: ClientId, reply: BTreeMap<String, String>) {
        bar.update(
            &Event::ActionComplete(actions::Action::NoOp, None, reply),
            EventContext {
                client_id: Some(client),
                slot_id: None,
            },
        );
    }
    fn management_timer(bar: &mut Sidebar, client: ClientId) -> RenderResponse {
        bar.update(
            &Event::ClientTimer(5.0),
            EventContext {
                client_id: Some(client),
                slot_id: None,
            },
        )
    }
    fn add_created_tab(bar: &mut Sidebar) {
        bar.browser.sessions[0].tabs.push(TabInfo {
            tab_id: 43,
            position: 1,
            ..Default::default()
        });
    }
    #[test]
    fn sidebar_reports_an_earlier_failure_while_a_later_command_is_pending() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        let rename = queue_rename(&mut bar);
        bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Session("alpha".into()));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "c");
        let create = bar
            .pending_management
            .iter()
            .find(|(_, pending)| pending.command == SessionManagementCommand::NewTab)
            .map(|(request, _)| request.clone())
            .unwrap();

        let error = failed_completion(&rename, "The selected tab could not be renamed");
        _host.inventory(&bar.browser.sessions);
        deliver_completion(&mut bar, 1, error.clone());
        assert_eq!(
            bar.intents.last(),
            Some(&Intent::Notice(
                "The selected tab could not be renamed".into()
            ))
        );
        assert!(!bar.pending_management.contains_key(&rename));
        assert!(bar.pending_management.contains_key(&create));

        add_created_tab(&mut bar);
        _host.inventory(&bar.browser.sessions);
        deliver_completion(&mut bar, 1, completion(&create));
        _host.inventory(&bar.browser.sessions);
        deliver_completion(&mut bar, 1, error);
        assert!(bar.pending_management.is_empty());
        assert!(matches!(
            _host.management_targets().as_slice(),
            [
                (_, _, SessionManagementCommand::RenameTab { tab_id: 42, .. }),
                (_, _, SessionManagementCommand::NewTab)
            ]
        ));
        assert!(matches!(bar.intents.as_slice(), [Intent::Notice(_),]));
    }
    #[test]
    fn sidebar_confirms_a_closed_pane_when_its_reply_is_lost() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        let close = queue_management(
            &mut bar,
            1,
            SessionManagementCommand::ClosePane {
                pane_id: PaneId::Terminal(7),
            },
        );
        let create = queue_management(&mut bar, 1, SessionManagementCommand::NewTab);
        bar.browser.sessions[0].panes.panes.clear();
        bar.pending_management.get_mut(&close).unwrap().deadline =
            Instant::now() - Duration::from_secs(1);
        _host.inventory(&bar.browser.sessions);
        management_timer(&mut bar, 1);
        assert!(!bar.pending_management.contains_key(&close));
        assert!(bar.pending_management.contains_key(&create));
        assert_eq!(bar.management_reads, 1);

        _host.inventory(&bar.browser.sessions);
        deliver_completion(&mut bar, 1, completion(&close));
        assert!(bar.pending_management.contains_key(&create));
        add_created_tab(&mut bar);
        _host.inventory(&bar.browser.sessions);
        deliver_completion(&mut bar, 1, completion(&create));
        assert!(bar.pending_management.is_empty());
        assert!(matches!(
            _host.management_targets().as_slice(),
            [
                (
                    _,
                    _,
                    SessionManagementCommand::ClosePane {
                        pane_id: PaneId::Terminal(7)
                    }
                ),
                (_, _, SessionManagementCommand::NewTab),
            ]
        ));
    }
    #[test]
    fn sidebar_reports_an_explicit_close_refusal_even_when_the_item_is_gone() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        let request = queue_management(
            &mut bar,
            1,
            SessionManagementCommand::ClosePane {
                pane_id: PaneId::Terminal(7),
            },
        );
        let later = queue_management(
            &mut bar,
            1,
            SessionManagementCommand::ClosePane {
                pane_id: PaneId::Terminal(7),
            },
        );
        bar.browser.sessions[0].panes.panes.clear();

        _host.inventory(&bar.browser.sessions);
        deliver_completion(&mut bar, 1, failed_completion(&request, "Close refused"));

        assert!(!bar.pending_management.contains_key(&request));
        assert!(bar.pending_management.contains_key(&later));
        assert_eq!(
            bar.intents.last(),
            Some(&Intent::Notice("Close refused".into()))
        );
        assert_eq!(bar.management_reads, 0);
        let mut lost_reply = failed_completion(&later, "The connection closed");
        lost_reply.insert("session_management_error_kind".into(), "unconfirmed".into());
        _host.inventory(&bar.browser.sessions);
        deliver_completion(&mut bar, 1, lost_reply);
        assert!(bar.pending_management.is_empty());
        assert!(matches!(
            _host.management_targets().as_slice(),
            [(_, _, _), (_, _, _)]
        ));
        assert!(matches!(bar.intents.as_slice(), [Intent::Notice(_)]));
        assert_eq!(bar.management_reads, 1);
    }
    #[test]
    fn sidebar_management_confirmation_requires_ack_and_actual_metadata() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        let request = queue_rename(&mut bar);
        bar.browser.sessions[0].tabs[0].name = "confirmed".into();
        _host.inventory(&bar.browser.sessions);
        management_timer(&mut bar, 1);
        assert!(bar.pending_management.contains_key(&request));
        assert_eq!(bar.management_reads, 0);
        _host.inventory(&bar.browser.sessions);
        bar.management_ack(Some(2), &completion(&request));
        assert!(bar.pending_management.contains_key(&request));
        let mut wrong_identity = completion(&request);
        wrong_identity.insert("session_management_id".into(), "bbbbbbbbbbbb".into());
        _host.inventory(&bar.browser.sessions);
        bar.management_ack(Some(1), &wrong_identity);
        assert!(bar.pending_management.contains_key(&request));
        _host.inventory(&bar.browser.sessions);
        bar.management_ack(Some(1), &completion(&request));
        assert!(bar.pending_management.is_empty());
        assert_eq!(bar.management_reads, 1);
        _host.inventory(&bar.browser.sessions);
        management_timer(&mut bar, 1);
        assert_eq!(bar.management_reads, 1);
        assert_eq!(_host.management().len(), 1);
    }
    #[test]
    fn sidebar_close_waits_if_the_target_metadata_is_missing_but_the_endpoint_remains() {
        let (_scope, _host) = scripted();
        for endpoint_missing in [false, true] {
            _host.clear_commands();
            let mut bar = manageable();
            let close = queue_management(&mut bar, 1, SessionManagementCommand::CloseSession);
            bar.browser.sessions.clear();
            let now = Instant::now();
            bar.pending_management.get_mut(&close).unwrap().deadline = now;
            _host.inventory(&bar.browser.sessions);
            bar.management_tick(1, now, |session_id| {
                assert_eq!(session_id, "aaaaaaaaaaaa");
                endpoint_missing
            });
            assert!(bar.pending_management.is_empty());
            assert_eq!(bar.management_reads, 1);
            assert_eq!(_host.management().len(), 1);
            assert_eq!(bar.intents.len(), if endpoint_missing { 0 } else { 1 });
            if !endpoint_missing {
                assert!(matches!(bar.intents.last(), Some(Intent::Notice(message))
                    if message.contains("It may have completed")));
            }
        }
    }
    #[test]
    fn sidebar_lost_close_reply_does_not_confirm_a_replacement_runtime() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        let close = queue_management(
            &mut bar,
            1,
            SessionManagementCommand::CloseTab { tab_id: 42 },
        );
        bar.browser.sessions[0].runtime_id = Some("replacement-runtime".into());
        bar.browser.sessions[0].tabs.clear();
        bar.pending_management.get_mut(&close).unwrap().deadline = Instant::now();

        _host.inventory(&bar.browser.sessions);
        management_timer(&mut bar, 1);

        assert!(bar.pending_management.is_empty());
        assert_eq!(bar.management_reads, 1);
        assert!(matches!(_host.management_targets().as_slice(), [(_, _, _)]));
        assert!(matches!(
            bar.intents.as_slice(),
            [ Intent::Notice(message)] if message.contains("It may have completed")
        ));
    }
    #[test]
    fn sidebar_reports_the_reason_a_pane_could_not_be_created() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        bar.clients.get_mut(&1).unwrap().cursor =
            Some(Node::Tab("alpha".into(), TabIdentity::Live(42)));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "p");
        let request = bar.pending_management.keys().next().unwrap().clone();
        let mut reply = completion(&request);
        reply.insert("session_management_status".into(), "error".into());
        reply.insert(
            "session_management_error".into(),
            "No room for a new pane".into(),
        );

        _host.inventory(&bar.browser.sessions);
        bar.management_ack(Some(1), &reply);

        assert!(bar.pending_management.is_empty());
        assert_eq!(
            bar.intents.last(),
            Some(&Intent::Notice("No room for a new pane".into()))
        );
    }
    #[test]
    fn sidebar_management_old_reload_ack_and_lost_ack_cannot_consume_new_request() {
        let (_scope, _host) = scripted();
        let mut previous = manageable();
        let old = queue_rename(&mut previous);
        _host.clear_commands();
        let mut bar = manageable();
        let current = queue_rename(&mut bar);
        assert_ne!(old, current);
        _host.inventory(&bar.browser.sessions);
        bar.management_ack(Some(1), &completion(&old));
        assert!(bar.pending_management.contains_key(&current));
        assert_eq!(bar.management_reads, 0);
        let pending = bar.pending_management.get_mut(&current).unwrap();
        pending.deadline = Instant::now() - Duration::from_secs(1);
        _host.inventory(&bar.browser.sessions);
        management_timer(&mut bar, 1);
        assert!(bar.pending_management.is_empty());
        assert_eq!(bar.management_reads, 0);
        assert!(
            matches!(bar.intents.last(),Some(Intent::Notice(message)) if message.contains("Could not confirm"))
        );
        _host.inventory(&bar.browser.sessions);
        bar.management_ack(Some(1), &completion(&current));
        _host.inventory(&bar.browser.sessions);
        management_timer(&mut bar, 1);
        assert_eq!(bar.management_reads, 0);
    }
    #[test]
    fn sidebar_management_metadata_retries_are_bounded_and_never_replay_writes() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        let request = queue_rename(&mut bar);
        _host.inventory(&bar.browser.sessions);
        bar.management_ack(Some(1), &completion(&request));
        for _ in 0..5 {
            let next_check = bar.pending_management[&request].next_check;
            bar.management_tick(1, next_check, |_| false);
        }
        let pending = &bar.pending_management[&request];
        assert_eq!(pending.next_check, pending.deadline);
        bar.management_tick(1, pending.deadline, |_| false);
        assert!(bar.pending_management.is_empty());
        assert_eq!(bar.management_reads, 7);
        assert_eq!(_host.management().len(), 1);
    }
    #[test]
    fn sidebar_management_confirms_acknowledged_metadata_at_the_deadline() {
        let (_scope, _host) = scripted();
        for acknowledged in [false, true] {
            _host.clear_commands();
            let mut bar = manageable();
            let request = queue_rename(&mut bar);
            if acknowledged {
                _host.inventory(&bar.browser.sessions);
                bar.management_ack(Some(1), &completion(&request));
            }
            bar.browser.sessions[0].tabs[0].name = "confirmed".into();
            let deadline = bar.pending_management[&request].deadline;
            _host.inventory(&bar.browser.sessions);
            bar.management_tick(1, deadline, |_| false);

            assert!(bar.pending_management.is_empty());
            assert_eq!(bar.management_reads, if acknowledged { 2 } else { 0 });
            assert_eq!(
                bar.intents
                    .iter()
                    .any(|intent| matches!(intent, Intent::Notice(_))),
                !acknowledged
            );
        }
    }
    #[test]
    fn sidebar_management_disconnect_discards_pending_refreshes() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        let request = queue_rename(&mut bar);
        let second = queue_management(&mut bar, 2, SessionManagementCommand::NewTab);
        bar.client_connected(2);
        _host.inventory(&bar.browser.sessions);
        deliver_completion(&mut bar, 2, failed_completion(&request, "Wrong client"));
        assert!(bar.pending_management.contains_key(&request));
        assert!(bar.pending_management.contains_key(&second));

        bar.client_disconnected(1);
        bar.client_connected(1);
        let reconnected = queue_rename(&mut bar);
        deliver_completion(
            &mut bar,
            1,
            failed_completion(&request, "Disconnected client"),
        );
        _host.inventory(&bar.browser.sessions);
        management_timer(&mut bar, 1);
        assert!(!bar.pending_management.contains_key(&request));
        assert!(bar.pending_management.contains_key(&reconnected));
        assert!(bar.pending_management.contains_key(&second));
        assert_eq!(bar.management_reads, 0);

        add_created_tab(&mut bar);
        _host.inventory(&bar.browser.sessions);
        deliver_completion(&mut bar, 2, completion(&second));
        assert!(!bar.pending_management.contains_key(&second));
        assert!(bar.pending_management.contains_key(&reconnected));
        bar.browser.sessions[0].tabs[0].name = "confirmed".into();
        _host.inventory(&bar.browser.sessions);
        deliver_completion(&mut bar, 1, completion(&reconnected));
        assert!(bar.pending_management.is_empty());
        assert!(matches!(
            _host.management_targets().as_slice(),
            [(_, _, _), (_, _, _), (_, _, _)]
        ));
    }
    #[test]
    fn sidebar_management_client_timers_only_wake_the_owning_clients_due_work() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        bar.send_management(
            2,
            "alpha".into(),
            "aaaaaaaaaaaa".into(),
            bar.browser.sessions[0].runtime_id.clone(),
            SessionManagementCommand::RenameTab {
                tab_id: 42,
                name: "confirmed".into(),
            },
        );
        let request = bar.pending_management.keys().next().unwrap().clone();
        let context = |client| EventContext {
            client_id: Some(client),
            slot_id: None,
        };
        assert_eq!(
            bar.update(&Event::ClientTimer(0.1), context(2)),
            RenderResponse::Nothing
        );
        assert_eq!(
            bar.management_reads, 0,
            "early timers must not poll metadata"
        );
        bar.pending_management.get_mut(&request).unwrap().deadline =
            Instant::now() - Duration::from_secs(1);
        assert_eq!(
            bar.update(&Event::ClientTimer(5.0), context(1)),
            RenderResponse::Nothing
        );
        assert!(bar.pending_management.contains_key(&request));
        assert_eq!(
            bar.update(&Event::ClientTimer(5.0), context(2)),
            RenderResponse::Client(2)
        );
        assert!(bar.pending_management.is_empty());
        assert_eq!(bar.management_reads, 0);
    }
    #[test]
    fn sidebar_management_coalesces_refreshes_and_checks_each_requested_result() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        let rename = queue_rename(&mut bar);
        let create = queue_management(&mut bar, 1, SessionManagementCommand::NewTab);
        _host.inventory(&bar.browser.sessions);
        deliver_completion(&mut bar, 1, completion(&create));
        _host.inventory(&bar.browser.sessions);
        deliver_completion(&mut bar, 1, completion(&rename));
        let reads_before_timer = bar.management_reads;
        for pending in bar.pending_management.values_mut() {
            pending.next_check = Instant::now();
        }
        bar.take_management_timers();
        bar.browser.sessions[0].tabs[0].name = "confirmed".into();

        _host.inventory(&bar.browser.sessions);
        management_timer(&mut bar, 1);

        assert_eq!(bar.management_reads, reads_before_timer + 1);
        assert!(!bar.pending_management.contains_key(&rename));
        assert!(bar.pending_management.contains_key(&create));
        assert_eq!(bar.take_management_timers().len(), 1);
        _host.inventory(&bar.browser.sessions);
        deliver_completion(&mut bar, 1, completion(&rename));
        assert!(bar.pending_management.contains_key(&create));
        add_created_tab(&mut bar);
        bar.pending_management.get_mut(&create).unwrap().next_check = Instant::now();
        _host.inventory(&bar.browser.sessions);
        management_timer(&mut bar, 1);

        assert_eq!(bar.management_reads, reads_before_timer + 2);
        assert!(bar.pending_management.is_empty());
        assert!(matches!(
            _host.management_targets().as_slice(),
            [
                (_, _, SessionManagementCommand::RenameTab { .. }),
                (_, _, SessionManagementCommand::NewTab),
            ]
        ));
    }
    #[test]
    fn sidebar_later_rename_needs_the_earlier_rename_to_acknowledge_its_own_result() {
        let (_scope, _host) = scripted();
        for earlier_succeeded in [false, true] {
            _host.clear_commands();
            let mut bar = manageable();
            let earlier = queue_rename(&mut bar);
            let later = queue_management(
                &mut bar,
                1,
                SessionManagementCommand::RenameTab {
                    tab_id: 42,
                    name: "final name".into(),
                },
            );
            bar.browser.sessions[0].tabs[0].name = "final name".into();

            _host.inventory(&bar.browser.sessions);
            deliver_completion(&mut bar, 1, completion(&later));
            assert!(!bar.pending_management.contains_key(&later));
            assert!(bar.pending_management.contains_key(&earlier));
            let reply = if earlier_succeeded {
                completion(&earlier)
            } else {
                failed_completion(&earlier, "Earlier rename refused")
            };
            _host.inventory(&bar.browser.sessions);
            deliver_completion(&mut bar, 1, reply);

            assert_eq!(bar.management_reads, 1);
            assert!(bar.pending_management.is_empty());
            assert_eq!(_host.management().len(), 2);
            assert_eq!(bar.intents.len(), if earlier_succeeded { 0 } else { 1 });
            if !earlier_succeeded {
                assert_eq!(
                    bar.intents.last(),
                    Some(&Intent::Notice("Earlier rename refused".into()))
                );
            }
        }
    }
    #[test]
    fn sidebar_overlapping_creates_wait_for_their_own_item_ids() {
        let (_scope, _host) = scripted();
        for (command, result_field) in [
            (
                SessionManagementCommand::NewTab,
                "session_management_tab_id",
            ),
            (
                SessionManagementCommand::NewPane { tab_id: 42 },
                "session_management_pane_id",
            ),
        ] {
            _host.clear_commands();
            let mut bar = manageable();
            let first = queue_management(&mut bar, 1, command.clone());
            let second = queue_management(&mut bar, 1, command.clone());
            let is_tab = command == SessionManagementCommand::NewTab;
            let reply = |request: &str, id: u32| {
                let mut reply = completion(request);
                let item_id = if is_tab {
                    id.to_string()
                } else {
                    PaneId::Terminal(id).to_string()
                };
                reply.insert(result_field.into(), item_id);
                reply
            };
            let publish = |bar: &mut Sidebar, id: u32| {
                let session = &mut bar.browser.sessions[0];
                if is_tab {
                    session.tabs.push(TabInfo {
                        tab_id: id as usize,
                        position: session.tabs.len(),
                        ..Default::default()
                    });
                } else {
                    session.panes.panes.get_mut(&0).unwrap().push(PaneInfo {
                        id,
                        ..Default::default()
                    });
                }
            };
            _host.inventory(&bar.browser.sessions);
            deliver_completion(&mut bar, 1, reply(&second, 44));
            _host.inventory(&bar.browser.sessions);
            deliver_completion(&mut bar, 1, reply(&first, 43));
            for pending in bar.pending_management.values_mut() {
                pending.next_check = Instant::now();
            }

            publish(&mut bar, 43);
            _host.inventory(&bar.browser.sessions);
            management_timer(&mut bar, 1);

            assert!(!bar.pending_management.contains_key(&first));
            assert!(bar.pending_management.contains_key(&second));
            assert_eq!(bar.management_reads, 3);
            publish(&mut bar, 44);
            bar.pending_management.get_mut(&second).unwrap().next_check = Instant::now();
            _host.inventory(&bar.browser.sessions);
            management_timer(&mut bar, 1);
            assert!(bar.pending_management.is_empty());
            assert_eq!(bar.management_reads, 4);
            assert!(matches!(
                _host.management_targets().as_slice(),
                [(_, _, _), (_, _, _)]
            ));
        }
    }
    #[test]
    fn sidebar_worktree_completion_requires_the_original_request_and_client() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        bar.client_connected(2);
        let (first, first_ticket) = WorktreeCreationTicket::channel();
        let (second, second_ticket) = WorktreeCreationTicket::channel();
        bar.pending_worktree_creations
            .insert(1, PendingCheckout::new(first_ticket));
        bar.pending_worktree_creations
            .insert(2, PendingCheckout::new(second_ticket));
        assert!(first.accept());
        assert!(first.finish(Err("checkout failed".into())));
        bar.poll_worktree_creation(Some(2));
        assert!(bar.intents.is_empty());
        assert_eq!(bar.pending_worktree_creations.len(), 2);

        bar.poll_worktree_creation(Some(1));
        assert_eq!(bar.intents, vec![Intent::Notice("checkout failed".into())]);
        assert_eq!(bar.pending_worktree_creations.len(), 1);

        bar.client_disconnected(2);
        assert!(!second.accept());
        bar.poll_worktree_creation(Some(2));
        assert_eq!(bar.intents.len(), 1);
        assert!(bar.pending_worktree_creations.is_empty());

        let (producer, ticket) = WorktreeCreationTicket::channel();
        bar.pending_worktree_creations
            .insert(1, PendingCheckout::new(ticket));
        drop(producer);
        bar.poll_worktree_creation(Some(1));
        assert!(bar.pending_worktree_creations.is_empty());
        assert!(matches!(
            bar.intents.last(),
            Some(Intent::Notice(message)) if message.contains("before acceptance")
        ));
    }

    #[test]
    fn sidebar_shortcuts_resolve_advisory_identity_without_retargeting_replacements() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.clients.get_mut(&1).unwrap().cursor =
            Some(Node::Tab("alpha".into(), TabIdentity::Live(42)));
        let actions = bar.shortcut_availability(1);
        assert_eq!((actions.rename_or_close, actions.new_tab), (false, false));
        let mut fresh = bar.browser.sessions.clone();
        fresh[0].session_id = Some("aaaaaaaaaaaa".into());
        assert!(bar.accept_management_snapshot(1, fresh));
        let actions = bar.shortcut_availability(1);
        assert_eq!((actions.rename_or_close, actions.new_tab), (true, true));
        assert_eq!(
            bar.clients[&1].cursor,
            Some(Node::Tab("alpha".into(), TabIdentity::Live(42)))
        );
        let mut replaced = bar.browser.sessions.clone();
        replaced[0].session_id = Some("bbbbbbbbbbbb".into());
        assert!(!bar.accept_management_snapshot(1, replaced));
        assert!(_host.management().is_empty());
        assert!(matches!(bar.intents.last(), Some(Intent::Notice(_))));
    }
    #[test]
    fn sidebar_session_refresh_requires_reselection_after_peer_replacement() {
        let (_scope, _host) = scripted();
        for same_session_id in [false, true] {
            for (node, key) in [
                (Node::Session("peer".into()), "d"),
                (Node::Tab("peer".into(), TabIdentity::Live(42)), "p"),
                (
                    Node::Pane("peer".into(), TabIdentity::Live(42), PaneId::Terminal(7)),
                    "r",
                ),
            ] {
                _host.clear_commands();
                let mut bar = manageable();
                let mut peer = bar.browser.sessions[0].clone();
                peer.name = "peer".into();
                peer.is_current_session = false;
                peer.session_id = Some("bbbbbbbbbbbb".into());
                peer.runtime_id = Some("old-runtime".into());
                bar.apply_session_snapshot(vec![peer.clone()]);
                bar.clients.get_mut(&1).unwrap().cursor = Some(node.clone());

                if same_session_id {
                    peer.runtime_id = Some("new-runtime".into());
                } else {
                    peer.session_id = Some("cccccccccccc".into());
                }
                bar.update(
                    &Event::SessionUpdate(vec![peer], vec![]),
                    EventContext::default(),
                );
                _host.inventory(&bar.browser.sessions);
                press(&mut bar, 1, key);
                assert!(bar.pending_management.is_empty(), "{node:?} was replaced");
                assert!(bar.pending_prompts.is_empty(), "{node:?} was replaced");

                bar.clients.get_mut(&1).unwrap().cursor = Some(node);
                _host.inventory(&bar.browser.sessions);
                press(&mut bar, 1, key);
                assert_eq!(bar.pending_management.len() + bar.pending_prompts.len(), 1);
            }
        }
    }

    #[test]
    fn sidebar_switches_to_the_same_peer_when_a_refresh_restores_its_registered_name() {
        let (_scope, _host) = scripted();
        for with_tabs in [false, true] {
            let mut bar = ready();
            let local = bar.browser.sessions[0].clone();
            let mut peer = SessionInfo {
                name: "peer-id".into(),
                session_id: Some("peer-id".into()),
                endpoint_stamp: Some("same-endpoint".into()),
                ..Default::default()
            };
            if with_tabs {
                peer.tabs.push(TabInfo {
                    position: 3,
                    ..Default::default()
                });
            }
            bar.apply_session_snapshot(vec![local.clone(), peer.clone()]);
            bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Session(peer.name.clone()));

            peer.name = "registered-peer".into();
            bar.activate_with_refresh(1, |sidebar| {
                sidebar.apply_session_snapshot(vec![local, peer]);
            });

            assert_eq!(
                bar.intents.last(),
                Some(&Intent::Switch {
                    name: "registered-peer".into(),
                    session_id: Some("peer-id".into()),
                    endpoint_stamp: Some("same-endpoint".into()),
                    tab: with_tabs.then_some(3),
                    pane: None,
                }),
            );
        }
    }

    #[test]
    fn sidebar_switches_to_a_live_peer_without_waiting_for_its_preview() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.browser.sessions.push(SessionInfo {
            name: "peer".into(),
            session_id: Some("peer-id".into()),
            ..Default::default()
        });
        bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Session("peer".into()));

        bar.activate_with_refresh(1, |_| {});

        assert_eq!(
            bar.intents.last(),
            Some(&Intent::Switch {
                name: "peer".into(),
                session_id: Some("peer-id".into()),
                endpoint_stamp: None,
                tab: None,
                pane: None,
            })
        );
    }

    #[test]
    fn sidebar_keeps_the_selected_pane_when_a_snapshot_renames_its_peer() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        let local = bar.browser.sessions[0].clone();
        let mut peer = SessionInfo {
            name: "peer-id".into(),
            session_id: Some("peer-id".into()),
            endpoint_stamp: Some("same-endpoint".into()),
            ..local.clone()
        };
        peer.is_current_session = false;
        bar.apply_session_snapshot(vec![local.clone(), peer.clone()]);
        bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Pane(
            peer.name.clone(),
            TabIdentity::Live(42),
            PaneId::Terminal(7),
        ));

        let replacement = SessionInfo {
            name: peer.name.clone(),
            session_id: Some("other-id".into()),
            ..Default::default()
        };
        peer.name = "registered-peer".into();
        bar.update(
            &Event::SessionUpdate(vec![local, peer, replacement], vec![]),
            EventContext::default(),
        );
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Enter");

        assert_eq!(
            bar.intents.last(),
            Some(&Intent::Switch {
                name: "registered-peer".into(),
                session_id: Some("peer-id".into()),
                endpoint_stamp: Some("same-endpoint".into()),
                tab: Some(0),
                pane: Some(PaneId::Terminal(7)),
            }),
        );
    }

    #[test]
    fn sidebar_activation_never_interprets_a_preview_position_as_a_live_tab_id() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        let peer = SessionInfo {
            name: "peer".into(),
            session_id: Some("bbbbbbbbbbbb".into()),
            runtime_id: Some("peer-runtime".into()),
            ..Default::default()
        };
        bar.apply_session_snapshot(vec![peer.clone()]);
        bar.browser.previews.insert(
            "peer".into(),
            vec![SessionPreviewTab {
                name: "wanted".into(),
                ..Default::default()
            }],
        );
        bar.clients.get_mut(&1).unwrap().cursor =
            Some(Node::Tab("peer".into(), TabIdentity::Preview(0)));
        let mut refreshed = peer;
        refreshed.tabs = vec![
            TabInfo {
                tab_id: 42,
                position: 0,
                name: "wanted".into(),
                ..Default::default()
            },
            TabInfo {
                tab_id: 0,
                position: 1,
                name: "different".into(),
                ..Default::default()
            },
        ];
        bar.activate_with_refresh(1, |bar| bar.apply_session_snapshot(vec![refreshed]));
        assert!(!bar
            .intents
            .iter()
            .any(|intent| matches!(intent, Intent::Switch { .. } | Intent::SwitchManaged(..))));

        bar.clients.get_mut(&1).unwrap().cursor =
            Some(Node::Tab("peer".into(), TabIdentity::Live(42)));
        bar.activate_with_refresh(1, |_| {});
        assert!(
            matches!(bar.intents.last(), Some(Intent::Switch { name, tab: Some(0), .. }) if name == "peer")
        );
    }

    #[test]
    fn sidebar_preview_positions_do_not_turn_into_management_ids() {
        let (_scope, _host) = scripted();
        for explicit in [false, true] {
            _host.clear_commands();
            let mut bar = manageable();
            let mut peer = bar.browser.sessions[0].clone();
            peer.name = "peer".into();
            peer.session_id = Some("preview-peer-id".into());
            peer.is_current_session = false;
            peer.tabs.clear();
            peer.panes = Default::default();
            bar.apply_session_snapshot(vec![peer.clone()]);
            bar.request_missing_previews();
            bar.update(
                &Event::SessionPreview(SessionPreview {
                    session_name: "peer".into(),
                    tabs: vec![SessionPreviewTab {
                        name: "first".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                EventContext::default(),
            );
            let preview_row = bar
                .rows(1, false)
                .iter()
                .find(|row| row.node == Some(Node::Tab("peer".into(), TabIdentity::Preview(0))))
                .unwrap()
                .node
                .clone();
            bar.clients.get_mut(&1).unwrap().cursor = preview_row;
            let actions = bar.shortcut_availability(1);
            assert!(actions.new_tab);
            assert!(!actions.rename_or_close && !actions.new_pane);
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, "p");
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, "r");
            assert!(bar.pending_management.is_empty());
            assert!(bar.pending_prompts.is_empty());

            peer.tabs = vec![
                TabInfo {
                    tab_id: 42,
                    position: 0,
                    name: "first".into(),
                    ..Default::default()
                },
                TabInfo {
                    tab_id: 0,
                    position: 1,
                    name: "second".into(),
                    ..Default::default()
                },
            ];

            if explicit {
                assert!(!bar.accept_management_snapshot(1, vec![peer]));
            } else {
                bar.update(
                    &Event::SessionUpdate(vec![peer], vec![]),
                    EventContext::default(),
                );
            }
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, "p");
            assert!(
                bar.pending_management.is_empty(),
                "the selection must be made again"
            );
            bar.clients.get_mut(&1).unwrap().cursor =
                Some(Node::Tab("peer".into(), TabIdentity::Live(42)));
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, "p");
            assert!(matches!(
                _host.management_targets().last(),
                Some((_, _, SessionManagementCommand::NewPane { tab_id: 42 }))
            ));
        }
    }

    #[test]
    fn sidebar_each_preview_position_requires_reselection_after_coincident_live_ids_arrive() {
        let (_scope, _host) = scripted();
        for position in [0, 1] {
            _host.clear_commands();
            let mut bar = manageable();
            let peer = SessionInfo {
                name: "peer".into(),
                session_id: Some("bbbbbbbbbbbb".into()),
                runtime_id: Some("peer-runtime".into()),
                ..Default::default()
            };
            bar.apply_session_snapshot(vec![peer.clone()]);
            bar.browser.previews.insert(
                "peer".into(),
                vec![
                    SessionPreviewTab {
                        name: "duplicate".into(),
                        ..Default::default()
                    },
                    SessionPreviewTab {
                        name: "duplicate".into(),
                        ..Default::default()
                    },
                ],
            );
            bar.clients.get_mut(&1).unwrap().cursor =
                Some(Node::Tab("peer".into(), TabIdentity::Preview(position)));
            let mut refreshed = peer;
            refreshed.tabs = [42, 99, position]
                .into_iter()
                .enumerate()
                .map(|(position, tab_id)| TabInfo {
                    tab_id,
                    position,
                    name: "duplicate".into(),
                    ..Default::default()
                })
                .collect();
            bar.activate_with_refresh(1, |bar| bar.apply_session_snapshot(vec![refreshed]));
            assert_eq!(bar.clients[&1].cursor, Some(Node::Inbox));
            assert!(!bar
                .intents
                .iter()
                .any(|intent| matches!(intent, Intent::Switch { .. } | Intent::SwitchManaged(..))));
            assert!(bar.pending_management.is_empty());
        }
    }

    #[test]
    fn focused_navigation_does_not_rebuild_inventory_for_shortcut_hints() {
        let (_scope, _host) = scripted();
        let mut state = crate::State::default();
        state.slot_added(Slot {
            id: 1,
            kind: SlotKind::Pane,
            configuration: [("role".into(), "sidebar".into())].into(),
        });
        state.sidebar = manageable();
        state.sidebar.clients.get_mut(&1).unwrap().tabs = Some(vec![TabInfo {
            active: true,
            focused_pane: Some(PaneId::Plugin(1)),
            ..Default::default()
        }]);
        state.sidebar.invalidate_focus(&Event::Visible(true));
        let context = EventContext {
            slot_id: Some(1),
            client_id: Some(1),
        };
        let mode = state.sidebar.clients[&1].mode.clone();
        state.update(Event::ModeUpdate(mode), context);
        state.update(Event::Key("Down".parse().unwrap()), context);
        let builds = state.sidebar.inventory_builds.get();
        state.update(Event::Key("Down".parse().unwrap()), context);
        assert!(state.sidebar.shortcut_availability(1).new_pane);
        assert_eq!(state.sidebar.inventory_builds.get(), builds);
    }
    #[test]
    fn sidebar_shortcuts_freeze_targets_and_keep_clients_independent() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        bar.client_connected(2);
        bar.clients.get_mut(&2).unwrap().mode.session_name = Some("alpha".into());
        for (client, node) in [
            (1, Node::Tab("alpha".into(), TabIdentity::Live(42))),
            (
                2,
                Node::Pane("alpha".into(), TabIdentity::Live(42), PaneId::Terminal(7)),
            ),
        ] {
            bar.clients.get_mut(&client).unwrap().cursor = Some(node);
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, client, "r");
        }
        assert_eq!(bar.pending_prompts.len(), 2);
        bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Session("alpha".into()));
        bar.prompt_result(
            *bar.pending_prompts
                .iter()
                .find(|(_, pending)| pending.client == 1)
                .unwrap()
                .0,
            &PromptResult::Answered(PromptValue::Text("編集中".into())),
        );
        assert_eq!(
            bar.management_reads, 0,
            "submitting a tab rename must not rescan the whole workspace inventory"
        );
        assert_eq!(
            _host.management_targets().last(),
            Some(&(
                "alpha".into(),
                "aaaaaaaaaaaa".into(),
                SessionManagementCommand::RenameTab {
                    tab_id: 42,
                    name: "編集中".into()
                }
            ))
        );
        assert_eq!(bar.pending_prompts.len(), 1);
        bar.prompt_result(
            *bar.pending_prompts
                .iter()
                .find(|(_, pending)| pending.client == 2)
                .unwrap()
                .0,
            &PromptResult::Cancelled,
        );
        assert!(bar.pending_prompts.is_empty());
    }
    #[test]
    fn sidebar_shortcuts_reject_stale_and_replaced_targets() {
        let (_scope, _host) = scripted();
        for replaced in ["missing tab", "session replacement", "runtime replacement"] {
            _host.clear_commands();
            let mut bar = manageable();
            bar.clients.get_mut(&1).unwrap().cursor =
                Some(Node::Tab("alpha".into(), TabIdentity::Live(42)));
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, "r");
            match replaced {
                "session replacement" => {
                    bar.browser.sessions[0].session_id = Some("bbbbbbbbbbbb".into())
                },
                "runtime replacement" => {
                    bar.browser.sessions[0].runtime_id = Some("replacement-runtime".into())
                },
                _ => bar.browser.sessions[0].tabs.clear(),
            }
            bar.prompt_result(
                *bar.pending_prompts.keys().next().unwrap(),
                &PromptResult::Answered(PromptValue::Text("must-not-land".into())),
            );
            assert!(_host.management().is_empty());
            assert!(matches!(bar.intents.last(), Some(Intent::Notice(_))));
        }
    }
    #[test]
    fn sidebar_close_revalidates_the_frozen_identity_after_selection_and_name_changes() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        let runtime_id = bar.browser.sessions[0].runtime_id.clone().unwrap();
        bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Session("alpha".into()));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "d");
        let mut replacement = bar.browser.sessions[0].clone();
        replacement.session_id = Some("bbbbbbbbbbbb".into());
        replacement.is_current_session = false;
        bar.browser.sessions[0].name = "renamed".into();
        bar.browser.sessions.push(replacement);
        bar.clients.get_mut(&1).unwrap().cursor =
            Some(Node::Tab("alpha".into(), TabIdentity::Live(42)));
        _host.inventory(&bar.browser.sessions);
        bar.prompt_result(
            *bar.pending_prompts.keys().next().unwrap(),
            &PromptResult::Confirmed(true),
        );
        assert_eq!(
            _host.management_targets().last(),
            Some(&(
                "renamed".into(),
                "aaaaaaaaaaaa".into(),
                SessionManagementCommand::CloseSession,
            ))
        );

        let request = bar.pending_management.keys().next().unwrap().clone();
        assert_eq!(
            bar.pending_management[&request].runtime_id.as_deref(),
            Some(runtime_id.as_str())
        );
        _host.inventory(&bar.browser.sessions);
        bar.management_ack(Some(1), &completion(&request));
        assert!(bar.pending_management.contains_key(&request));
        bar.browser.sessions.remove(0);
        let pending = bar.pending_management.get_mut(&request).unwrap();
        pending.next_check = Instant::now();
        _host.inventory(&bar.browser.sessions);
        management_timer(&mut bar, 1);
        assert!(bar.pending_management.is_empty());
        assert_eq!(
            bar.browser.sessions[0].session_id.as_deref(),
            Some("bbbbbbbbbbbb")
        );
    }
    #[test]
    fn sidebar_new_pane_uses_the_selected_panes_stable_tab_id() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Pane(
            "alpha".into(),
            TabIdentity::Live(42),
            PaneId::Terminal(7),
        ));
        assert!(bar.shortcut_availability(1).new_pane);
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "p");
        assert_eq!(
            _host.management_targets().last(),
            Some(&(
                "alpha".into(),
                "aaaaaaaaaaaa".into(),
                SessionManagementCommand::NewPane { tab_id: 42 },
            ))
        );
        assert_eq!(
            bar.pending_management
                .values()
                .next()
                .unwrap()
                .previous_panes,
            BTreeSet::from([PaneId::Terminal(7)]),
        );

        bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Session("alpha".into()));
        assert!(!bar.shortcut_availability(1).new_pane);
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "p");
        assert!(matches!(bar.intents.last(), Some(Intent::Notice(_))));
    }

    #[test]
    fn sidebar_new_pane_requires_the_runtime_that_owns_the_tab() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        bar.browser.sessions[0].runtime_id = None;
        bar.clients.get_mut(&1).unwrap().cursor =
            Some(Node::Tab("alpha".into(), TabIdentity::Live(42)));
        assert!(!bar.shortcut_availability(1).new_pane);
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "p");
        assert!(bar.pending_management.is_empty());
        assert!(matches!(bar.intents.last(), Some(Intent::Notice(_))));

        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "c");
        assert!(matches!(
            _host.management_targets().last(),
            Some((_, _, SessionManagementCommand::NewTab))
        ));
    }

    #[test]
    fn sidebar_shortcuts_respect_modes_and_require_live_identity() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Session("alpha".into()));
        let actions = bar.shortcut_availability(1);
        assert_eq!((actions.rename_or_close, actions.new_tab), (true, true));
        bar.clients.get_mut(&1).unwrap().mode.mode = InputMode::Locked;
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "r");
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "c");
        assert!(bar.pending_prompts.is_empty());
        assert!(bar.intents.is_empty());
        let actions = bar.shortcut_availability(1);
        assert_eq!((actions.rename_or_close, actions.new_tab), (false, false));
        bar.clients.get_mut(&1).unwrap().mode.mode = InputMode::Tmux;
        let actions = bar.shortcut_availability(1);
        assert_eq!((actions.rename_or_close, actions.new_tab), (true, true));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "c");
        assert!(
            matches!(_host.management_targets().last(),Some((_,id,SessionManagementCommand::NewTab)) if id=="aaaaaaaaaaaa")
        );
        let mut sessions = bar.browser.sessions.clone();
        sessions[0].session_id = None;
        bar.apply_session_snapshot(sessions);
        let actions = bar.shortcut_availability(1);
        assert_eq!((actions.rename_or_close, actions.new_tab), (false, false));
        bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Inbox);
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "r");
        assert!(matches!(bar.intents.last(), Some(Intent::Notice(_))));
    }
    #[test]
    fn sidebar_management_hints_distinguish_session_tab_and_pane_targets() {
        let (_scope, _host) = scripted();
        _host.clear_commands();
        let mut bar = manageable();
        for (node, new_pane) in [
            (Node::Session("alpha".into()), false),
            (Node::Tab("alpha".into(), TabIdentity::Live(42)), true),
            (
                Node::Pane("alpha".into(), TabIdentity::Live(42), PaneId::Terminal(7)),
                true,
            ),
        ] {
            bar.clients.get_mut(&1).unwrap().cursor = Some(node);
            let actions = bar.shortcut_availability(1);
            assert_eq!((actions.rename_or_close, actions.new_tab), (true, true));
            assert_eq!(actions.new_pane, new_pane);
        }
    }
    #[test]
    fn sidebar_rename_shortcut_opens_a_targeted_prompt() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.browser.sessions[0].session_id = Some("aaaaaaaaaaaa".into());
        bar.clients.get_mut(&1).unwrap().cursor =
            Some(Node::Tab("alpha".into(), TabIdentity::Live(42)));
        _host.inventory(&bar.browser.sessions);
        bar.update(
            &Event::Key(KeyWithModifier::new(BareKey::Char('r'))),
            EventContext {
                client_id: Some(1),
                slot_id: Some(1),
            },
        );
        assert_eq!(
            bar.pending_prompts.len(),
            1,
            "r must open a rename prompt for the selected tab"
        );
    }
    fn example() -> Sidebar {
        let mut bar = Sidebar::default();
        let session = SessionInfo {
            name: "alpha".into(),
            runtime_id: Some("initial-runtime".into()),
            is_current_session: true,
            tabs: vec![TabInfo {
                name: "editor".into(),
                tab_id: 42,
                active: true,
                ..Default::default()
            }],
            panes: PaneManifest {
                panes: [(
                    0,
                    vec![PaneInfo {
                        id: 7,
                        title: "shell".into(),
                        is_focused: true,
                        ..Default::default()
                    }],
                )]
                .into_iter()
                .collect(),
            },
            ..Default::default()
        };
        bar.browser.sessions = vec![session];
        bar.clients.entry(1).or_default().mode.session_name = Some("alpha".into());
        bar
    }
    #[test]
    fn global_session_rename_keeps_identity_and_renders_draft() {
        let (_scope, _host) = scripted();
        let mut bar = example();
        bar.clients.get_mut(&1).unwrap().mode.mode = InputMode::RenameSession;
        for draft in ["", "計画"] {
            bar.clients.get_mut(&1).unwrap().mode.session_name = Some(draft.into());
            let rows = bar.build_rows(1, false);
            let sessions: Vec<_> = rows
                .iter()
                .filter(|r| matches!(r.node, Some(Node::Session(_))))
                .collect();
            assert_eq!(sessions.len(), 1, "draft must not create a phantom session");
            assert_eq!(sessions[0].node, Some(Node::Session("alpha".into())));
            assert!(sessions[0].text.contains(if draft.is_empty() {
                "Enter name..."
            } else {
                draft
            }));
            assert_eq!(bar.browser.sessions[0].name, "alpha");
        }
    }

    #[test]
    fn sidebar_keeps_peer_children_when_rename_and_attention_arrive_in_either_order() {
        let (_scope, _host) = scripted();
        for attention_first in [false, true] {
            let mut bar = ready();
            let local = bar.browser.sessions[0].clone();
            let mut peer = local.clone();
            peer.name = "dev".into();
            peer.session_id = Some("peer-session".into());
            peer.is_current_session = false;
            bar.apply_session_snapshot(vec![local.clone(), peer.clone()]);
            let attention = |name: &str| {
                Event::GlobalAttentionUpdate(GlobalAttention::build(
                    "alpha",
                    vec![
                        ("alpha".into(), SessionAttention::default()),
                        (name.into(), SessionAttention::default()),
                    ],
                ))
            };
            let assert_peer_tree = |bar: &Sidebar, name: &str| {
                let rows = bar.rows(1, false);
                let names: Vec<_> = rows
                    .iter()
                    .filter_map(|row| match row.node.as_ref() {
                        Some(Node::Session(name)) => Some(name.as_str()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(names, ["alpha", name]);
                assert!(rows
                    .iter()
                    .any(|row| row.node == Some(Node::Tab(name.into(), TabIdentity::Live(42)))));
                assert!(rows.iter().any(|row| {
                    row.node
                        == Some(Node::Pane(
                            name.into(),
                            TabIdentity::Live(42),
                            PaneId::Terminal(7),
                        ))
                }));
            };
            bar.update(&attention("dev"), EventContext::default());
            assert_peer_tree(&bar, "dev");
            if attention_first {
                bar.update(&attention("renamed"), EventContext::default());
                assert_peer_tree(&bar, "dev");
            }
            peer.name = "renamed".into();
            bar.update(
                &Event::SessionUpdate(vec![local.clone(), peer.clone()], vec![]),
                EventContext::default(),
            );
            assert_peer_tree(&bar, "renamed");
            if !attention_first {
                bar.update(&attention("renamed"), EventContext::default());
                assert_peer_tree(&bar, "renamed");
            }
            let replacement = SessionInfo {
                name: "dev".into(),
                session_id: Some("different-peer".into()),
                ..Default::default()
            };
            bar.apply_session_snapshot(vec![local, peer, replacement]);
            assert!(bar
                .rows(1, false)
                .iter()
                .any(|row| row.node == Some(Node::Session("dev".into()))));
        }
    }

    #[test]
    fn sidebar_local_rename_keeps_the_tree_when_mode_name_is_ahead_or_behind() {
        let (_scope, _host) = scripted();
        for mode_first in [false, true] {
            let mut bar = ready();
            bar.browser.sessions[0].session_id = Some("own-session".into());
            let rename_mode = Event::ModeUpdate(ModeInfo {
                session_name: Some("renamed".into()),
                ..Default::default()
            });
            let assert_current_tree = |bar: &Sidebar, name: &str| {
                let rows = bar.rows(1, false);
                let roots: Vec<_> = rows
                    .iter()
                    .filter(|row| matches!(row.node, Some(Node::Session(_))))
                    .collect();
                assert_eq!(roots.len(), 1, "unexpected root rows: {roots:?}");
                assert_eq!(roots[0].node, Some(Node::Session(name.into())));
                assert!(roots[0].active);
                assert!(rows.iter().any(|row| {
                    row.node
                        == Some(Node::Pane(
                            name.into(),
                            TabIdentity::Live(42),
                            PaneId::Terminal(7),
                        ))
                }));
            };
            if mode_first {
                bar.update(&rename_mode, EventContext::default());
                assert_current_tree(&bar, "alpha");
            }
            let mut local = bar.browser.sessions[0].clone();
            local.name = "renamed".into();
            bar.update(
                &Event::SessionUpdate(vec![local], vec![]),
                EventContext::default(),
            );
            assert_current_tree(&bar, "renamed");
            if !mode_first {
                bar.update(&rename_mode, EventContext::default());
                assert_current_tree(&bar, "renamed");
            }
        }
    }

    #[test]
    fn sidebar_peer_rename_keeps_preview_children_with_the_original_identity() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        let local = bar.browser.sessions[0].clone();
        let mut peer = SessionInfo {
            name: "dev".into(),
            session_id: Some("original".into()),
            ..Default::default()
        };
        bar.apply_session_snapshot(vec![local.clone(), peer.clone()]);
        let response = |tab_name: &str| {
            Event::SessionPreview(SessionPreview {
                session_name: "dev".into(),
                tabs: vec![SessionPreviewTab {
                    name: tab_name.into(),
                    panes: vec![SessionPreviewPane {
                        id: 9,
                        title: "shell".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            })
        };
        bar.request_missing_previews();
        bar.update(&response("editor"), EventContext::default());
        bar.preview_requests.clear();
        bar.request_missing_previews();

        peer.name = "renamed".into();
        let replacement = SessionInfo {
            name: "dev".into(),
            session_id: Some("replacement".into()),
            ..Default::default()
        };
        bar.update(
            &Event::SessionUpdate(vec![local, peer, replacement], vec![]),
            EventContext::default(),
        );
        bar.update(&response("late reply"), EventContext::default());

        let sessions = bar.sessions_for(1);
        let renamed = sessions.iter().find(|s| s.name == "renamed").unwrap();
        assert_eq!(renamed.tabs[0].name, "editor");
        assert_eq!(renamed.panes.panes[&0][0].id, 9);
        let replacement = sessions.iter().find(|s| s.name == "dev").unwrap();
        assert!(replacement.tabs.is_empty());
    }

    #[test]
    fn global_tab_rename_placeholder_is_client_local_and_not_saved() {
        let (_scope, _host) = scripted();
        let mut bar = example();
        bar.clients.get_mut(&1).unwrap().mode.mode = InputMode::RenameTab;
        bar.clients.entry(2).or_default().mode.session_name = Some("alpha".into());
        bar.browser.sessions[0].tabs[0].name.clear();
        assert!(bar
            .build_rows(1, false)
            .iter()
            .any(|r| r.text.contains("Enter name...")));
        assert!(!bar
            .build_rows(2, false)
            .iter()
            .any(|r| r.text.contains("Enter name...")));
        assert!(bar.browser.sessions[0].tabs[0].name.is_empty());
    }
    fn working_bar() -> Sidebar {
        let mut bar = ready();
        bar.browser.sessions[0].panes.panes.get_mut(&0).unwrap()[0]
            .attention
            .status = AttentionStatus::Working;
        bar
    }
    #[test]
    fn animation_advances_visible_markers_without_rebuilding_or_querying() {
        let (_scope, _host) = scripted();
        let mut bar = working_bar();
        crate::output::take_captured();
        bar.render(24, 22, 1, 1);
        let mut output = crate::output::take_captured();
        assert!(
            output.contains(session_manager::attention::frame(
                0,
                !bar.clients[&1].mode.capabilities.arrow_fonts
            )),
            "raw ANSI sidebar must display the working glyph, not protocol byte numbers: {output}"
        );
        let builds = bar.row_builds.get();
        let queries = bar.focus_queries.get();
        bar.intents.clear();
        let mut requests = bar.take_animation_timer_requests();
        assert_eq!(
            requests.len(),
            1,
            "visible work needs exactly one animation timer"
        );
        let mut frames = BTreeSet::new();
        for now in [100, 200, 300] {
            assert!(
                output.contains("shell"),
                "a timer frame must replay the complete sidebar"
            );
            frames.insert(output.clone());
            let ticket = requests.pop().unwrap().ticket;
            assert_eq!(
                bar.animation_tick(ticket, now),
                RenderResponse::Slots(vec![1])
            );
            bar.render(24, 22, 1, 1);
            output = crate::output::take_captured();
            requests = bar.take_animation_timer_requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(
                bar.row_builds.get(),
                builds,
                "animation must reuse the tree cache"
            );
            assert_eq!(
                bar.focus_queries.get(),
                queries,
                "animation must not query focus"
            );
            assert!(
                bar.intents.is_empty(),
                "animation must not request previews or host actions"
            );
            assert!(
                bar.take_timer_requests().is_empty(),
                "animation must not create inventory timers"
            );
        }
        assert_eq!(
            frames.len(),
            3,
            "unchanging status must still produce different visible frames"
        );
    }
    #[test]
    fn animation_replays_idle_sibling_clients_without_formatting() {
        let (_scope, _host) = scripted();
        let mut bar = working_bar();
        for id in 8..40 {
            bar.browser.sessions[0]
                .panes
                .panes
                .get_mut(&0)
                .unwrap()
                .push(PaneInfo {
                    id,
                    title: format!("idle-{id}"),
                    ..Default::default()
                });
        }
        bar.render(24, 22, 1, 1);
        bar.render(12, 22, 1, 2);
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 2, "End");
        bar.render(12, 22, 1, 2);
        assert!(bar.animation_views.contains(&(1, 1)));
        assert!(!bar.animation_views.contains(&(1, 2)));
        let paints = bar.full_paints;
        let timer = bar.take_animation_timer_requests().pop().unwrap();
        bar.animation_tick(timer.ticket, 100);
        bar.render(24, 22, 1, 1);
        bar.render(12, 22, 1, 2);
        assert_eq!(
            bar.full_paints, paints,
            "slot-wide animation must replay idle sibling frames too"
        );
    }
    #[test]
    fn visibility_for_other_bar_roles_keeps_sidebar_state_and_cache() {
        let (_scope, _host) = scripted();
        let mut bar = working_bar();
        bar.render(24, 22, 1, 1);
        let response = bar.update(
            &Event::Visible(false),
            EventContext {
                slot_id: Some(99),
                client_id: Some(1),
            },
        );
        assert_eq!(response, RenderResponse::Nothing);
        assert!(
            bar.invisible_views.is_empty(),
            "sibling bar slots must not accumulate visibility state"
        );
        assert!(
            bar.animation_frames.contains_key(&(1, 1)),
            "sibling visibility must preserve cached sidebar frames"
        );
    }
    #[test]
    fn animation_stops_while_hidden_and_late_tickets_cannot_restart_removed_views() {
        let (_scope, _host) = scripted();
        let mut bar = working_bar();
        bar.render(24, 22, 1, 1);
        let first = bar
            .take_animation_timer_requests()
            .pop()
            .expect("working view arms animation");
        bar.update(
            &Event::Visible(false),
            EventContext {
                slot_id: Some(1),
                client_id: Some(1),
            },
        );
        assert_eq!(
            bar.animation_tick(first.ticket, 100),
            RenderResponse::Nothing
        );
        assert!(bar.take_animation_timer_requests().is_empty());
        bar.update(
            &Event::Visible(true),
            EventContext {
                slot_id: Some(1),
                client_id: Some(1),
            },
        );
        bar.render(24, 22, 1, 1);
        let second = bar
            .take_animation_timer_requests()
            .pop()
            .expect("visible already-working view restarts");
        assert_ne!(first.ticket, second.ticket);
        bar.slot_removed(1);
        assert_eq!(
            bar.animation_tick(second.ticket, 200),
            RenderResponse::Nothing
        );
        assert!(bar.take_animation_timer_requests().is_empty());
        bar.reset();
        bar.slots.insert(1, SlotConfig::new(&BTreeMap::new()));
        bar.client_connected(1);
        assert_eq!(
            bar.animation_tick(first.ticket, 300),
            RenderResponse::Nothing
        );
    }
    #[test]
    fn animation_preserves_full_compact_labels_and_changes_their_style() {
        let (_scope, _host) = scripted();
        for (name, cols) in [("z", 3), ("z", 4), ("界", 3), ("界", 4)] {
            let mut bar = ready();
            bar.clients.get_mut(&1).unwrap().mode.session_name = None;
            bar.browser.sessions = (1..=10)
                .map(|i| SessionInfo {
                    name: if i == 10 {
                        name.into()
                    } else {
                        format!("a{i:02}")
                    },
                    tabs: vec![TabInfo {
                        tab_id: 42,
                        name: "work".into(),
                        ..Default::default()
                    }],
                    panes: PaneManifest {
                        panes: [(
                            0,
                            vec![PaneInfo {
                                id: 7,
                                title: "agent".into(),
                                attention: PaneAttention {
                                    status: if i == 10 {
                                        AttentionStatus::Working
                                    } else {
                                        AttentionStatus::Idle
                                    },
                                    ..Default::default()
                                },
                                ..Default::default()
                            }],
                        )]
                        .into_iter()
                        .collect(),
                    },
                    ..Default::default()
                })
                .collect();
            crate::output::take_captured();
            bar.render(48, cols, 1, 1);
            let before = crate::output::take_captured();
            let ticket = bar
                .take_animation_timer_requests()
                .pop()
                .expect("compact work must animate even with no free glyph cell")
                .ticket;
            bar.animation_tick(ticket, 100);
            bar.render(48, cols, 1, 1);
            let after = crate::output::take_captured();
            let label = compact_label(name, 10);
            let capture = |raw: &str| {
                let grid = tessera_server::styled_snapshot::plugin_grid(
                    raw,
                    48,
                    cols,
                    Style::default(),
                    false,
                );
                let lines = grid.as_character_lines();
                let styled = tessera_server::styled_snapshot::styled_cells(&lines);
                let row = styled
                    .iter()
                    .find(|row| {
                        row.iter()
                            .map(|cell| cell.text.as_str())
                            .collect::<String>()
                            .starts_with(&label)
                    })
                    .expect("compact identity label remains intact");
                (
                    row.iter()
                        .map(|cell| cell.text.as_str())
                        .collect::<String>(),
                    row.iter()
                        .map(|cell| cell.style.clone())
                        .collect::<Vec<_>>(),
                )
            };
            let a = capture(&before);
            let b = capture(&after);
            assert_eq!(a.0, b.0, "animation cannot replace compact identity text");
            assert_ne!(
                a.1, b.1,
                "a full compact label must visibly animate its style"
            );
        }
    }
    #[test]
    fn animation_is_idle_for_muted_disabled_and_finished_work() {
        let (_scope, _host) = scripted();
        for status in [
            AttentionStatus::Idle,
            AttentionStatus::Done,
            AttentionStatus::NeedsYou,
            AttentionStatus::Failed,
        ] {
            let mut bar = working_bar();
            bar.browser.sessions[0].panes.panes.get_mut(&0).unwrap()[0]
                .attention
                .status = status;
            bar.render(24, 22, 1, 1);
            assert!(
                bar.take_animation_timer_requests().is_empty(),
                "{status:?} must not run the working timer"
            );
        }
        let mut muted = working_bar();
        muted.browser.sessions[0].panes.panes.get_mut(&0).unwrap()[0]
            .attention
            .muted = Some(MuteScope::Pane);
        muted.render(24, 22, 1, 1);
        assert!(muted.take_animation_timer_requests().is_empty());
        let mut disabled = working_bar();
        disabled.update(
            &Event::GlobalAttentionUpdate(GlobalAttention {
                attention_disabled: true,
                ..Default::default()
            }),
            EventContext {
                slot_id: None,
                client_id: None,
            },
        );
        disabled.render(24, 22, 1, 1);
        assert!(disabled.take_animation_timer_requests().is_empty());
        let mut stopped = working_bar();
        stopped.render(24, 22, 1, 1);
        let ticket = stopped
            .take_animation_timer_requests()
            .pop()
            .unwrap()
            .ticket;
        let mut sessions = stopped.browser.sessions.clone();
        sessions[0].panes.panes.get_mut(&0).unwrap()[0]
            .attention
            .status = AttentionStatus::Done;
        stopped.update(
            &Event::SessionUpdate(sessions, vec![]),
            EventContext {
                slot_id: None,
                client_id: None,
            },
        );
        stopped.render(24, 22, 1, 1);
        assert_eq!(stopped.animation_tick(ticket, 100), RenderResponse::Nothing);
        assert!(stopped.take_animation_timer_requests().is_empty());
    }
    #[test]
    fn animation_shares_one_timer_across_slots_and_clients_and_survives_role_replacement() {
        let (_scope, _host) = scripted();
        let mut bar = working_bar();
        bar.slots.insert(2, SlotConfig::new(&BTreeMap::new()));
        bar.client_connected(2);
        for (slot, client) in [(1, 1), (2, 1), (2, 2)] {
            bar.render(24, 22, slot, client);
        }
        let requests = bar.take_animation_timer_requests();
        assert_eq!(requests.len(), 1);
        bar.slot_removed(1);
        bar.client_disconnected(1);
        assert_eq!(
            bar.animation_tick(requests[0].ticket, 100),
            RenderResponse::Slots(vec![2])
        );
        let old = bar.take_animation_timer_requests().pop().unwrap();
        bar.slot_removed(2);
        bar.reset();
        let mut replacement = working_bar();
        replacement.animation_gate = std::mem::take(&mut bar.animation_gate);
        replacement.render(24, 22, 1, 1);
        let new = replacement.take_animation_timer_requests().pop().unwrap();
        assert_ne!(old.ticket, new.ticket);
        assert_eq!(
            replacement.animation_tick(old.ticket, 200),
            RenderResponse::Nothing
        );
        assert_eq!(
            replacement.animation_tick(new.ticket, 200),
            RenderResponse::Slots(vec![1])
        );
    }
    #[test]
    fn animation_timer_routing_does_not_poll_inventory_or_rebuild_rows() {
        let (_scope, _host) = scripted();
        let mut state = crate::State::default();
        state.slot_added(Slot {
            id: 1,
            kind: SlotKind::Pane,
            configuration: [("role".into(), "sidebar".into())].into(),
        });
        state.sidebar = working_bar();
        state.sidebar.take_timer_requests();
        state.render(24, 22, 1, 1);
        let builds = state.sidebar.row_builds.get();
        let queries = state.sidebar.focus_queries.get();
        state.sidebar.intents.clear();
        assert_eq!(
            state.dispatch_timer(
                &Event::Timer(0.1),
                EventContext {
                    slot_id: None,
                    client_id: None
                }
            ),
            RenderResponse::Slots(vec![1])
        );
        state.render(24, 22, 1, 1);
        assert_eq!(state.sidebar.row_builds.get(), builds);
        assert_eq!(state.sidebar.focus_queries.get(), queries);
        assert!(state.sidebar.intents.is_empty());
        assert!(state.sidebar.take_timer_requests().is_empty());
    }
    #[test]
    fn missing_live_metadata_requests_a_preview_without_attention_inventory() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.intents.clear();
        bar.update(
            &Event::SessionUpdate(
                vec![SessionInfo {
                    name: "remote".into(),
                    session_id: Some("remote-id".into()),
                    endpoint_stamp: Some("remote-endpoint".into()),
                    ..Default::default()
                }],
                vec![],
            ),
            EventContext {
                slot_id: None,
                client_id: Some(1),
            },
        );
        assert!(bar.intents.contains(&Intent::Preview(
            "remote".into(),
            "remote-id".into(),
            Some("remote-endpoint".into()),
        )));
        assert!(!bar
            .intents
            .iter()
            .any(|intent| matches!(intent, Intent::Preview(name, ..) if name == "alpha")));
    }
    #[test]
    fn frame_timer_does_not_poll_the_session_inventory() {
        let (_scope, _host) = scripted();
        let mut state = crate::State::default();
        state.slot_added(Slot {
            id: 1,
            kind: SlotKind::Pane,
            configuration: [("role".into(), "sidebar".into())].into(),
        });
        state.client_connected(1);
        let first_frame = state.update(
            Event::Key("Down".parse().unwrap()),
            EventContext {
                slot_id: Some(1),
                client_id: Some(1),
            },
        );
        assert_eq!(first_frame, RenderResponse::Slots(vec![1]));
        assert_eq!(
            state.dispatch_timer(
                &Event::Timer(0.016),
                EventContext {
                    slot_id: None,
                    client_id: None
                }
            ),
            RenderResponse::Nothing
        );
        assert!(state.sidebar.take_timer_requests().is_empty());
    }
    #[test]
    fn navigation_bursts_request_one_frame_without_dropping_keys() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        for index in 0..12 {
            let response = bar.update(
                &Event::Key("Down".parse().unwrap()),
                EventContext {
                    slot_id: Some(1),
                    client_id: Some(1),
                },
            );
            assert_eq!(
                response,
                if index == 0 {
                    RenderResponse::Slots(vec![1])
                } else {
                    RenderResponse::Nothing
                }
            );
        }
        assert!(matches!(bar.clients[&1].cursor, Some(Node::Pane(..))));
        assert_eq!(bar.take_frame_timer_requests().len(), 1);
        assert_eq!(bar.flush_pending_frame(), RenderResponse::Slots(vec![1]));
        assert_eq!(bar.flush_pending_frame(), RenderResponse::Nothing);
    }
    #[test]
    fn focus_metadata_updates_shared_suppression_before_render() {
        let (_scope, _host) = scripted();
        let mut state = crate::State::default();
        state.slot_added(Slot {
            id: 1,
            kind: SlotKind::Pane,
            configuration: [("role".into(), "sidebar".into())].into(),
        });
        state.client_connected(1);
        for (pane, expected) in [(PaneId::Plugin(1), true), (PaneId::Terminal(7), false)] {
            state.update(
                Event::TabUpdate(vec![TabInfo {
                    active: true,
                    focused_pane: Some(pane),
                    ..Default::default()
                }]),
                EventContext {
                    slot_id: None,
                    client_id: Some(1),
                },
            );
            assert_eq!(state.contextual_help.sidebar_focused(1), expected);
        }
        assert_eq!(state.sidebar.focus_queries.get(), 0);
    }
    #[test]
    fn host_focus_metadata_requires_no_synchronous_query() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.clients.get_mut(&1).unwrap().tabs = Some(vec![TabInfo {
            active: true,
            focused_pane: Some(PaneId::Plugin(1)),
            ..Default::default()
        }]);
        assert_eq!(bar.focused_for_client(1), Some(true));
        assert_eq!(bar.focus_queries.get(), 0);
    }
    #[test]
    fn inactive_tabs_do_not_mark_their_remembered_pane_active() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        let mut tab = bar.browser.sessions[0].tabs[0].clone();
        tab.active = false;
        tab.position = 1;
        tab.tab_id = 99;
        tab.name = "background".into();
        bar.browser.sessions[0].tabs.push(tab);
        let mut pane = bar.browser.sessions[0].panes.panes[&0][0].clone();
        pane.id = 8;
        bar.browser.sessions[0].panes.panes.insert(1, vec![pane]);
        let rows = bar.rows(1, false);
        let row = rows
            .iter()
            .find(|r| matches!(r.node, Some(Node::Pane(_, TabIdentity::Live(99), _))))
            .unwrap();
        assert!(!row.active);
        assert!(!row.text.contains('*'));
    }
    #[test]
    fn disconnected_clients_do_not_issue_focus_queries() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.client_disconnected(1);
        assert_eq!(bar.focused_for_client(1), None);
        assert_eq!(bar.focus_queries.get(), 0);
    }
    #[test]
    fn asynchronous_inventory_updates_do_not_query_focus() {
        let (_scope, _host) = scripted();
        let mut state = crate::State::default();
        state.slot_added(Slot {
            id: 1,
            kind: SlotKind::Pane,
            configuration: [("role".into(), "sidebar".into())].into(),
        });
        state.client_connected(1);
        state.sidebar.focus_queries.set(0);
        state.sidebar.focused_panes.borrow_mut().clear();
        for _ in 0..20 {
            state.update(
                Event::SessionSuggestions(SessionSuggestions::default()),
                EventContext {
                    slot_id: None,
                    client_id: Some(1),
                },
            );
        }
        assert_eq!(state.sidebar.focus_queries.get(), 0);
    }
    #[test]
    fn cursor_navigation_reuses_inventory_until_metadata_changes() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.render(24, 22, 1, 1);
        bar.row_builds.set(0);
        for index in 0..20 {
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, if index % 2 == 0 { "Down" } else { "Up" });
            bar.render(24, 22, 1, 1);
        }
        assert_eq!(bar.row_builds.get(), 0);
        let mut sessions = bar.browser.sessions.clone();
        sessions[0].tabs[0].name = "renamed".into();
        bar.update(
            &Event::SessionUpdate(sessions, vec![]),
            EventContext {
                slot_id: None,
                client_id: None,
            },
        );
        assert!(bar
            .rows(1, false)
            .iter()
            .any(|r| r.text.contains("renamed")));
        assert_eq!(bar.row_builds.get(), 1);
    }
    #[test]
    fn performance_navigation_builds_the_tree_once_per_snapshot() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Down");
        bar.render(24, 22, 1, 1);
        assert_eq!(bar.row_builds.get(), 1);
    }
    #[test]
    fn performance_startup_does_not_resize_a_correctly_sized_sidebar() {
        let (_scope, _host) = scripted();
        let mut bar = example();
        bar.slot_added(&Slot {
            id: 1,
            kind: SlotKind::Pane,
            configuration: BTreeMap::new(),
        });
        bar.render(24, 22, 1, 1);
        assert!(!bar.intents.iter().any(|i| matches!(i, Intent::Width(..))));
    }
    #[test]
    fn focus_queries_are_not_repeated_for_navigation_and_render() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.clients.get_mut(&1).unwrap().tabs = Some(bar.browser.sessions[0].tabs.clone());
        for index in 0..20 {
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, if index % 2 == 0 { "Down" } else { "Up" });
            bar.render(12, 22, 1, 1);
        }
        assert_eq!(bar.focus_queries.get(), 1);
        bar.client_connected(2);
        bar.clients.get_mut(&2).unwrap().tabs = Some(bar.browser.sessions[0].tabs.clone());
        assert_eq!(bar.focused_for_client(2), Some(false));
        assert_eq!(bar.focus_queries.get(), 2);
        bar.invalidate_focus(&Event::PaneUpdate(PaneManifest::default()));
        assert_eq!(bar.focused_for_client(1), Some(false));
        assert_eq!(bar.focus_queries.get(), 3);
    }
    #[test]
    fn completed_previews_are_not_requested_on_every_attention_update() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.browser.sessions.push(SessionInfo {
            name: "peer".into(),
            session_id: Some("peer-id".into()),
            ..Default::default()
        });
        bar.request_missing_previews();
        bar.update(
            &Event::SessionPreview(SessionPreview {
                session_name: "peer".into(),
                ..Default::default()
            }),
            EventContext {
                slot_id: None,
                client_id: None,
            },
        );
        for _ in 0..10 {
            bar.update(
                &Event::GlobalAttentionUpdate(GlobalAttention::build(
                    "alpha",
                    vec![("peer".into(), Default::default())],
                )),
                EventContext::default(),
            );
        }
        assert_eq!(
            bar.intents
                .iter()
                .filter(|i| matches!(i, Intent::Preview(..)))
                .count(),
            1
        );
    }
    #[test]
    fn sidebar_round2_focus_accents_the_boundary() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        let mut style = Style::default();
        style.colors.frame_selected.base = PaletteColor::EightBit(2);
        style.colors.frame_unselected = Some(StyleDeclaration {
            base: PaletteColor::EightBit(3),
            ..Default::default()
        });
        bar.clients.get_mut(&1).unwrap().mode.style = style;
        crate::output::take_captured();
        bar.render(12, 22, 1, 1);
        let raw = crate::output::take_captured();
        let inactive = tessera_server::styled_snapshot::plugin_grid(&raw, 12, 22, style, false);
        bar.clients.get_mut(&1).unwrap().tabs = Some(vec![TabInfo {
            active: true,
            focused_pane: Some(PaneId::Plugin(1)),
            ..Default::default()
        }]);
        bar.invalidate_focus(&Event::Visible(true));
        bar.invalidate_focus(&Event::PaneUpdate(PaneManifest::default()));
        bar.render(12, 22, 1, 1);
        let raw = crate::output::take_captured();
        let active = tessera_server::styled_snapshot::plugin_grid(&raw, 12, 22, style, false);
        assert_ne!(
            inactive.as_character_lines()[0][0].styles.foreground,
            active.as_character_lines()[0][0].styles.foreground
        );
    }
    #[test]
    fn sidebar_round2_small_dimensions_and_explicit_three_column_rail() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        let config = [("collapsed_width".into(), "3".into())]
            .into_iter()
            .collect();
        assert_eq!(SlotConfig::new(&config).collapsed_width, 3);
        for rows in 0..10 {
            for cols in 0..24 {
                bar.render(rows, cols, 1, 1);
                let g = Geometry::new(rows, cols);
                assert!(g.tree <= g.end);
                if rows > 0 && cols > 0 {
                    assert!(g.mode < rows);
                }
                crate::output::take_captured();
            }
        }
    }
    #[test]
    fn sidebar_round2_pinned_action_and_scrolled_hit_mapping() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        for id in 10..35 {
            bar.browser.sessions[0]
                .panes
                .panes
                .get_mut(&0)
                .unwrap()
                .push(PaneInfo {
                    id,
                    title: format!("pane-{id}"),
                    ..Default::default()
                });
        }
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "End");
        bar.render(10, 22, 1, 1);
        bar.intents.clear();
        bar.update(
            &Event::Mouse(Mouse::LeftClick(3, 3)),
            EventContext {
                slot_id: Some(1),
                client_id: Some(1),
            },
        );
        assert!(matches!(
            bar.intents.last(),
            Some(Intent::OpenSessionManager {
                initial_view: Some("inbox"),
                ..
            })
        ));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "End");
        bar.render(10, 22, 1, 1);
        bar.intents.clear();
        bar.update(
            &Event::Mouse(Mouse::LeftClick(8, 6)),
            EventContext {
                slot_id: Some(1),
                client_id: Some(1),
            },
        );
        assert_eq!(
            bar.intents.last(),
            Some(&Intent::Focus(PaneId::Terminal(34)))
        );
    }
    #[test]
    fn sidebar_round2_no_invisible_folding() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Down");
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Left");
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "h");
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Left");
        assert!(bar.rows(1, false).iter().any(|r| r.text.contains("shell")));
        assert!(!bar
            .rows(1, false)
            .iter()
            .any(|r| r.text.starts_with('v') || r.text.starts_with('>')));
    }
    #[test]
    fn sidebar_round2_four_column_default() {
        let (_scope, _host) = scripted();
        assert_eq!(SlotConfig::new(&BTreeMap::new()).collapsed_width, 4);
    }
    #[test]
    fn sidebar_round2_collapse_click_and_frame_do_not_activate() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.render(12, 22, 1, 1);
        bar.intents.clear();
        let context = EventContext {
            slot_id: Some(1),
            client_id: Some(1),
        };
        bar.update(&Event::Mouse(Mouse::LeftClick(0, 0)), context);
        bar.update(&Event::Mouse(Mouse::LeftClick(3, 21)), context);
        assert!(bar.intents.is_empty());
        bar.update(&Event::Mouse(Mouse::LeftClick(1, 19)), context);
        assert!(bar.intents.contains(&Intent::Width(1, 4)));
    }
    #[test]
    fn sidebar_expanded_contains_hierarchy_and_active_markers() {
        let (_scope, _host) = scripted();
        let bar = example();
        let rows = bar.rows(1, false);
        assert_eq!(rows[0].node, Some(Node::Inbox));
        assert!(rows.iter().any(|r| r.text.contains("alpha") && r.active));
        assert!(rows.iter().any(|r| r.text.contains("editor") && r.active));
        assert!(rows.iter().any(|r| r.text.contains("shell") && r.active));
    }
    #[test]
    fn sidebar_compact_hides_panes_and_labels_names() {
        let (_scope, _host) = scripted();
        let rows = example().rows(1, true);
        assert!(rows.iter().any(|r| r.text == "a1"));
        assert!(rows.iter().any(|r| r.text == "e1"));
        assert!(!rows.iter().any(|r| matches!(r.node, Some(Node::Pane(..)))));
    }
    #[test]
    fn sidebar_current_client_overlay_does_not_replace_other_sessions() {
        let (_scope, _host) = scripted();
        let mut bar = example();
        let mut peer = bar.browser.sessions[0].clone();
        peer.name = "beta".into();
        peer.is_current_session = false;
        bar.browser.sessions.push(peer);
        bar.clients.get_mut(&1).unwrap().tabs = Some(vec![TabInfo {
            name: "renamed".into(),
            tab_id: 42,
            active: true,
            ..Default::default()
        }]);
        let rows = bar.rows(1, false);
        assert!(rows.iter().any(|r| r.text.contains("renamed")));
        assert!(rows.iter().any(|r| r.text.contains("editor")));
        assert_eq!(
            rows.iter()
                .filter(|r| matches!(r.node, Some(Node::Session(..))))
                .count(),
            2
        );
    }
    #[test]
    fn sidebar_attention_and_activity_are_independent() {
        let (_scope, _host) = scripted();
        let mut bar = example();
        bar.browser.sessions[0].panes.panes.get_mut(&0).unwrap()[0]
            .attention
            .status = AttentionStatus::NeedsYou;
        let rows = bar.rows(1, false);
        let row = rows
            .iter()
            .find(|r| matches!(r.node, Some(Node::Pane(..))))
            .unwrap();
        assert!(row.attention);
        assert!(row.active);
        assert!(row.text.contains('!'));
        assert!(row.text.contains('*'));
    }
    fn press(bar: &mut Sidebar, id: ClientId, key: &str) {
        bar.update(
            &Event::Key(key.parse().unwrap()),
            EventContext {
                slot_id: Some(1),
                client_id: Some(id),
            },
        );
    }
    fn ready() -> Sidebar {
        let mut bar = example();
        bar.slots.insert(1, SlotConfig::new(&BTreeMap::new()));
        bar
    }
    fn session_jump_bar() -> Sidebar {
        let mut bar = ready();
        let mut beta = bar.browser.sessions[0].clone();
        beta.name = "beta".into();
        beta.is_current_session = false;
        let mut gamma = beta.clone();
        gamma.name = "gamma".into();
        bar.apply_session_snapshot(vec![gamma, beta, bar.browser.sessions[0].clone()]);
        bar
    }
    #[test]
    fn tab_session_jumps_skip_children_and_wrap_without_activation_or_resize() {
        let (_scope, _host) = scripted();
        for width in [22, 4] {
            let mut bar = session_jump_bar();
            bar.render_output(24, width, 1, 1);
            bar.intents.clear();
            for expected in ["alpha", "beta", "gamma", "alpha", "beta"] {
                _host.inventory(&bar.browser.sessions);
                press(&mut bar, 1, "Tab");
                assert_eq!(bar.clients[&1].cursor, Some(Node::Session(expected.into())));
                assert!(bar.intents.is_empty(), "Tab only selects a session");
            }
            bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Pane(
                "alpha".into(),
                TabIdentity::Live(42),
                PaneId::Terminal(7),
            ));
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, "Tab");
            assert_eq!(bar.clients[&1].cursor, Some(Node::Session("beta".into())));
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, "Enter");
            assert!(
                matches!(bar.intents.last(), Some(Intent::Switch { name, .. }) if name == "beta")
            );
        }
    }
    #[test]
    fn tab_session_jumps_reconcile_empty_single_and_changed_lists_per_client() {
        let (_scope, _host) = scripted();
        let mut bar = session_jump_bar();
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Tab");
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Tab");
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 2, "Tab");
        assert_eq!(bar.clients[&2].cursor, Some(Node::Session("alpha".into())));
        let alpha = bar
            .browser
            .sessions
            .iter()
            .find(|s| s.name == "alpha")
            .unwrap()
            .clone();
        bar.update(
            &Event::SessionUpdate(vec![alpha.clone()], vec![]),
            EventContext::default(),
        );
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Tab");
        assert_eq!(bar.clients[&1].cursor, Some(Node::Session("alpha".into())));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Tab");
        assert_eq!(bar.clients[&1].cursor, Some(Node::Session("alpha".into())));
        assert_eq!(bar.clients[&2].cursor, Some(Node::Session("alpha".into())));
        let mut delta = alpha.clone();
        delta.name = "delta".into();
        delta.is_current_session = false;
        bar.update(
            &Event::SessionUpdate(vec![alpha, delta], vec![]),
            EventContext::default(),
        );
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Tab");
        assert_eq!(bar.clients[&1].cursor, Some(Node::Session("delta".into())));
        assert_eq!(bar.clients[&2].cursor, Some(Node::Session("alpha".into())));
        bar.update(
            &Event::SessionUpdate(vec![], vec![]),
            EventContext::default(),
        );
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Tab");
        // A temporarily empty snapshot must retain the authoritative current
        // session, as the existing inventory contract requires.
        assert_eq!(bar.clients[&1].cursor, Some(Node::Session("alpha".into())));
        let mut empty = Sidebar::default();
        empty.slots.insert(1, SlotConfig::new(&BTreeMap::new()));
        press(&mut empty, 1, "Tab");
        assert_eq!(empty.clients[&1].cursor, Some(Node::Inbox));
    }
    #[test]
    fn tab_session_jumps_only_in_normal_or_locked_modes() {
        let (_scope, _host) = scripted();
        for mode in [
            InputMode::Normal,
            InputMode::Locked,
            InputMode::Tmux,
            InputMode::RenameSession,
            InputMode::RenameTab,
            InputMode::RenamePane,
            InputMode::EnterSearch,
            InputMode::Pane,
        ] {
            let mut bar = session_jump_bar();
            bar.clients.get_mut(&1).unwrap().mode.mode = mode;
            bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Inbox);
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, "Tab");
            let expected = if matches!(mode, InputMode::Normal | InputMode::Locked) {
                Node::Session("alpha".into())
            } else {
                Node::Inbox
            };
            assert_eq!(bar.clients[&1].cursor, Some(expected), "mode={mode:?}");
            assert!(bar.intents.is_empty(), "mode={mode:?}");
            if !matches!(mode, InputMode::Normal | InputMode::Locked) {
                _host.inventory(&bar.browser.sessions);
                press(&mut bar, 1, "Shift Tab");
                assert!(bar.intents.is_empty(), "mode={mode:?}");
            }
        }
    }
    #[test]
    fn tab_session_navigation_reserves_legacy_toggle_tab_and_retains_custom_toggle() {
        let (_scope, _host) = scripted();
        for configured in [None, Some("Tab"), Some("Ctrl x")] {
            let mut bar = ready();
            let config = configured
                .map(|k| BTreeMap::from([("toggle_key".into(), k.into())]))
                .unwrap_or_default();
            bar.slots.insert(1, SlotConfig::new(&config));
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, "Tab");
            assert_eq!(bar.clients[&1].cursor, Some(Node::Session("alpha".into())));
            assert!(bar.intents.is_empty());
            press(
                &mut bar,
                1,
                configured.filter(|k| *k != "Tab").unwrap_or("Shift Tab"),
            );
            assert_eq!(bar.intents.last(), Some(&Intent::Width(1, 4)));
        }
    }
    #[test]
    fn configured_width_keys_take_precedence_over_management_shortcuts() {
        let (_scope, _host) = scripted();
        for key in ["n", "p", "d", "Ctrl g"] {
            let mut bar = ready();
            let config = BTreeMap::from([("toggle_key".into(), key.into())]);
            bar.slots.insert(1, SlotConfig::new(&config));

            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, key);

            assert_eq!(bar.intents, vec![Intent::Width(1, 4)], "key={key}");
            assert!(bar.pending_prompts.is_empty(), "key={key}");
        }
    }
    fn opening_width(bar: &mut Sidebar, client: ClientId, columns: usize) {
        let mut tab = bar.browser.sessions[0].tabs[0].clone();
        tab.display_area_columns = columns;
        tab.viewport_columns = columns.saturating_sub(22);
        bar.update(
            &Event::TabUpdate(vec![tab]),
            EventContext {
                slot_id: None,
                client_id: Some(client),
            },
        );
    }
    fn automatic_sidebar(value: Option<&str>, columns: usize) -> Sidebar {
        let mut bar = ready();
        let config = value
            .map(|v| BTreeMap::from([("auto_collapse_below".into(), v.into())]))
            .unwrap_or_default();
        bar.slots.insert(1, SlotConfig::new(&config));
        opening_width(&mut bar, 1, columns);
        bar.intents.clear();
        bar
    }
    #[test]
    fn automatic_opening_uses_full_width_and_is_opt_in() {
        let (_scope, _host) = scripted();
        for (value, columns, collapse) in [
            (Some("80"), 52, true),
            (Some("80"), 80, false),
            (Some("80"), 120, false),
            (None, 52, false),
            (Some("0"), 52, false),
            (Some("invalid"), 52, false),
        ] {
            let mut bar = automatic_sidebar(value, columns);
            bar.render(24, 22, 1, 1);
            assert_eq!(
                bar.intents.contains(&Intent::Width(1, 4)),
                collapse,
                "setting={value:?}, full width={columns}"
            );
        }
    }
    #[test]
    fn automatic_opening_waits_for_usable_tab_metadata() {
        let (_scope, _host) = scripted();
        let mut bar = automatic_sidebar(Some("80"), 0);
        bar.render(24, 22, 1, 1);
        assert!(!bar.intents.contains(&Intent::Width(1, 4)));
        let tabs = bar.clients.get_mut(&1).unwrap().tabs.as_mut().unwrap();
        tabs[0].active = false;
        tabs[0].display_area_columns = 52;
        bar.render(24, 22, 1, 1);
        assert!(
            !bar.intents.contains(&Intent::Width(1, 4)),
            "inactive metadata is not an opening snapshot"
        );
        opening_width(&mut bar, 1, 52);
        bar.render(24, 22, 1, 1);
        assert!(bar.intents.contains(&Intent::Width(1, 4)));
    }
    #[test]
    fn automatic_opening_does_not_repeat_or_reverse_manual_changes() {
        let (_scope, _host) = scripted();
        let mut bar = automatic_sidebar(Some("80"), 52);
        bar.render(24, 22, 1, 1);
        assert!(bar.intents.contains(&Intent::Width(1, 4)));
        bar.intents.clear();
        bar.render(24, 22, 1, 1); // The host has not applied the requested width yet.
        assert!(bar.intents.is_empty());
        bar.render(24, 4, 1, 1);
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Shift Tab");
        assert_eq!(bar.intents.last(), Some(&Intent::Width(1, 22)));
        bar.render(24, 22, 1, 1);
        bar.intents.clear();
        opening_width(&mut bar, 1, 40);
        bar.render(24, 22, 1, 1);
        assert!(
            bar.intents.is_empty(),
            "later updates must preserve manual expansion"
        );
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Shift Tab");
        assert_eq!(bar.intents.last(), Some(&Intent::Width(1, 4)));
    }
    #[test]
    fn automatic_opening_rechecks_new_clients_but_not_later_resizes() {
        let (_scope, _host) = scripted();
        let mut bar = automatic_sidebar(Some("80"), 120);
        bar.render(24, 22, 1, 1);
        opening_width(&mut bar, 1, 52);
        bar.render(24, 22, 1, 1);
        assert!(bar.intents.is_empty());
        bar.client_connected(2);
        opening_width(&mut bar, 2, 52);
        bar.render(24, 22, 1, 2);
        assert!(bar.intents.contains(&Intent::Width(1, 4)));
        bar.render(24, 4, 1, 1);
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Shift Tab");
        bar.render(24, 22, 1, 1);
        bar.client_disconnected(2);
        bar.client_connected(2);
        opening_width(&mut bar, 2, 52);
        bar.intents.clear();
        bar.render(24, 22, 1, 2);
        assert!(
            bar.intents.contains(&Intent::Width(1, 4)),
            "reconnected view is new"
        );
    }
    #[test]
    fn automatic_opening_respects_manual_controls_before_metadata_arrives() {
        let (_scope, _host) = scripted();
        for control in 0..3 {
            let mut bar = automatic_sidebar(Some("80"), 0);
            bar.render(24, 4, 1, 1);
            match control {
                0 => press(&mut bar, 1, "Shift Tab"),
                1 => {
                    bar.update(
                        &Event::Mouse(Mouse::LeftClick(0, 1)),
                        EventContext {
                            slot_id: Some(1),
                            client_id: Some(1),
                        },
                    );
                },
                _ => {
                    bar.pipe(&PipeMessage {
                        source: PipeSource::Keybind,
                        name: TOGGLE_PIPE.into(),
                        payload: None,
                        args: BTreeMap::new(),
                        is_private: true,
                    });
                },
            }
            assert_eq!(bar.intents.last(), Some(&Intent::Width(1, 22)));
            bar.render(24, 22, 1, 1);
            bar.intents.clear();
            opening_width(&mut bar, 1, 52);
            bar.render(24, 22, 1, 1);
            assert!(
                bar.intents.is_empty(),
                "late metadata undid manual control {control}"
            );
        }
    }
    #[test]
    fn automatic_opening_rechecks_replaced_slots() {
        let (_scope, _host) = scripted();
        let mut bar = automatic_sidebar(Some("80"), 52);
        bar.render(24, 22, 1, 1);
        assert!(bar.intents.contains(&Intent::Width(1, 4)));
        bar.render(24, 4, 1, 1);
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Shift Tab");
        bar.render(24, 22, 1, 1);
        bar.slot_removed(1);
        bar.slot_added(&Slot {
            id: 1,
            kind: SlotKind::Pane,
            configuration: BTreeMap::from([("auto_collapse_below".into(), "80".into())]),
        });
        bar.intents.clear();
        bar.render(24, 22, 1, 1);
        assert!(bar.intents.contains(&Intent::Width(1, 4)));
    }
    #[test]
    fn automatic_opening_preserves_a_collapsed_layout_and_custom_rail_width() {
        let (_scope, _host) = scripted();
        let mut bar = automatic_sidebar(Some("80"), 52);
        bar.slots.insert(
            1,
            SlotConfig::new(&BTreeMap::from([
                ("auto_collapse_below".into(), "80".into()),
                ("collapsed_width".into(), "3".into()),
            ])),
        );
        bar.render(24, 22, 1, 1);
        assert!(bar.intents.contains(&Intent::Width(1, 3)));
        let mut collapsed = automatic_sidebar(Some("80"), 52);
        collapsed.render(24, 4, 1, 1);
        assert!(!collapsed.intents.contains(&Intent::Width(1, 22)));
    }
    #[test]
    fn sidebar_collapse_requests_all_slots_and_keeps_client_cursors_separate() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.slots.insert(2, SlotConfig::new(&BTreeMap::new()));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Down");
        let cursor = bar.clients[&1].cursor.clone();
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 2, "Shift Tab");
        assert_eq!(bar.clients[&1].cursor, cursor);
        assert_eq!(bar.clients[&2].cursor, Some(Node::Inbox));
        assert!(bar.intents.contains(&Intent::Width(1, 4)));
        assert!(bar.intents.contains(&Intent::Width(2, 4)));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Shift Tab");
        assert!(bar.intents.contains(&Intent::Width(1, 22)));
    }
    #[test]
    fn sidebar_tab_activation_remembers_the_content_pane_before_sidebar_focus() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        let mut manifest = bar.browser.sessions[0].panes.clone();
        manifest.panes.get_mut(&0).unwrap()[0].is_focused = false;
        manifest.panes.get_mut(&0).unwrap().push(PaneInfo {
            id: 8,
            title: "second".into(),
            is_focused: true,
            ..Default::default()
        });
        let context = EventContext {
            slot_id: None,
            client_id: Some(1),
        };
        bar.update(&Event::PaneUpdate(manifest.clone()), context);
        manifest.panes.get_mut(&0).unwrap()[1].is_focused = false;
        manifest.panes.get_mut(&0).unwrap().push(PaneInfo {
            id: 1,
            is_plugin: true,
            is_focused: true,
            ..Default::default()
        });
        bar.update(&Event::PaneUpdate(manifest), context);
        bar.clients.get_mut(&1).unwrap().cursor =
            Some(Node::Tab("alpha".into(), TabIdentity::Live(42)));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Enter");
        assert_eq!(
            bar.intents.last(),
            Some(&Intent::Focus(PaneId::Terminal(8)))
        );
    }
    #[test]
    fn sidebar_activation_uses_stable_tab_identity_after_reordering() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        let mut peer = bar.browser.sessions[0].clone();
        peer.name = "beta".into();
        peer.tabs[0].position = 3;
        bar.browser.sessions.push(peer);
        bar.clients.get_mut(&1).unwrap().cursor =
            Some(Node::Tab("beta".into(), TabIdentity::Live(42)));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Enter");
        assert_eq!(
            bar.intents.last(),
            Some(&Intent::Switch {
                name: "beta".into(),
                session_id: None,
                endpoint_stamp: None,
                tab: Some(3),
                pane: None,
            })
        );
    }
    #[test]
    fn sidebar_compact_labels_fit_terminal_cells() {
        let (_scope, _host) = scripted();
        for name in ["alpha", "界面", "e\u{301}", "", "\u{1b}name"] {
            for index in [1, 9, 10, 99, 100, 1000] {
                let label = compact_label(name, index);
                assert!(display_width(&label) <= 3, "{}", label);
                assert!(!label.chars().any(char::is_control));
            }
        }
    }
    #[test]
    fn sidebar_failed_expansion_can_retry_from_the_applied_compact_geometry() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.render(12, 3, 1, 1);
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Shift Tab");
        assert_eq!(bar.intents.last(), Some(&Intent::Width(1, 22)));
        bar.render(12, 3, 1, 1);
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Shift Tab");
        assert_eq!(bar.intents.last(), Some(&Intent::Width(1, 22)));
    }
    #[test]
    fn sidebar_persisted_peer_inventory_excludes_internal_plugins_but_keeps_content_plugins() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        let mut peer = bar.browser.sessions[0].clone();
        peer.name = "beta".into();
        peer.is_current_session = false;
        for (index, url) in [
            "tessera:bars",
            "tessera:tab-bar",
            "tessera:status-bar",
            "tessera:compact-bar",
            "sidebar",
        ]
        .iter()
        .enumerate()
        {
            let id = 10 + index as u32;
            peer.panes.panes.get_mut(&0).unwrap().push(PaneInfo {
                id,
                is_plugin: true,
                is_suppressed: index == 0,
                plugin_url: Some((*url).into()),
                title: format!("(.) - {url}"),
                ..Default::default()
            });
            peer.plugins.insert(
                id,
                PluginInfo {
                    location: (*url).into(),
                    configuration: [("role".into(), "link".into())].into_iter().collect(),
                },
            );
        }
        peer.panes.panes.get_mut(&0).unwrap().push(PaneInfo {
            id: 20,
            is_plugin: true,
            plugin_url: Some("tessera:strider".into()),
            title: "files".into(),
            ..Default::default()
        });
        peer.plugins.insert(
            20,
            PluginInfo {
                location: "tessera:strider".into(),
                configuration: [("role".into(), "sidebar".into())].into_iter().collect(),
            },
        );
        let file_browser = peer.panes.panes[&0]
            .iter()
            .find(|pane| pane.id == 20)
            .unwrap();
        assert!(bar.content_pane(&peer, file_browser));
        // Peer snapshots preserve pane URLs but omit the plugin configuration map.
        let peer = SessionInfo::from_string(&peer.to_string(), "alpha").unwrap();
        assert!(peer.plugins.is_empty());
        bar.browser.sessions.push(peer);
        let rows = bar.rows(1, false);
        assert!(rows.iter().any(|row| row.text.contains("files")));
        assert!(rows.iter().any(|row| row.text.contains("shell")));
        assert!(
            !rows.iter().any(|row| row.text.contains("(.) -")),
            "persisted peer UI panes must not become selectable sidebar entries"
        );
        bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Pane(
            "beta".into(),
            TabIdentity::Live(42),
            PaneId::Plugin(20),
        ));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Enter");
        assert_eq!(
            bar.intents.last(),
            Some(&Intent::Switch {
                name: "beta".into(),
                session_id: None,
                endpoint_stamp: None,
                tab: Some(0),
                pane: Some(PaneId::Plugin(20)),
            })
        );
    }
    #[test]
    fn sidebar_application_plugin_ids_are_scoped_to_their_session() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        let mut peer = bar.browser.sessions[0].clone();
        peer.name = "beta".into();
        peer.panes.panes.get_mut(&0).unwrap().push(PaneInfo {
            id: 1,
            is_plugin: true,
            title: "file picker".into(),
            ..Default::default()
        });
        bar.browser.sessions.push(peer);
        assert!(bar
            .rows(1, false)
            .iter()
            .any(|r| r.text.contains("file picker")));
    }
    #[test]
    fn sidebar_refresh_removes_a_selected_pane_without_a_stale_activation() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Pane(
            "alpha".into(),
            TabIdentity::Live(42),
            PaneId::Terminal(7),
        ));
        bar.browser.sessions[0].panes.panes.clear();
        bar.reconcile(1, false);
        assert_eq!(
            bar.clients[&1].cursor,
            Some(Node::Tab("alpha".into(), TabIdentity::Live(42)))
        );
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Enter");
        assert!(!bar
            .intents
            .iter()
            .any(|intent| matches!(intent, Intent::Focus(PaneId::Terminal(7)))));
        bar.browser.sessions.clear();
        let mut mode = bar.clients[&1].mode.clone();
        mode.session_name = None;
        bar.update(
            &Event::ModeUpdate(mode),
            EventContext {
                slot_id: None,
                client_id: Some(1),
            },
        );
        bar.reconcile(1, false);
        assert_eq!(bar.clients[&1].cursor, Some(Node::Inbox));
    }
    #[test]
    fn sidebar_each_tab_remembers_its_own_content_destination() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.browser.sessions[0].tabs[0].active = false;
        bar.browser.sessions[0].tabs.push(TabInfo {
            name: "logs".into(),
            tab_id: 99,
            position: 1,
            active: true,
            ..Default::default()
        });
        let mut panes = bar.browser.sessions[0].panes.clone();
        panes.panes.insert(
            1,
            vec![PaneInfo {
                id: 8,
                title: "second tab".into(),
                is_focused: true,
                ..Default::default()
            }],
        );
        let context = EventContext {
            slot_id: None,
            client_id: Some(1),
        };
        bar.update(&Event::PaneUpdate(panes.clone()), context);
        panes.panes.get_mut(&1).unwrap()[0].is_focused = false;
        panes.panes.get_mut(&1).unwrap().push(PaneInfo {
            id: 1,
            is_plugin: true,
            is_focused: true,
            ..Default::default()
        });
        bar.update(&Event::PaneUpdate(panes), context);
        bar.clients.get_mut(&1).unwrap().cursor =
            Some(Node::Tab("alpha".into(), TabIdentity::Live(99)));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Enter");
        assert_eq!(
            bar.intents.last(),
            Some(&Intent::Focus(PaneId::Terminal(8)))
        );
        bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Session("alpha".into()));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Enter");
        assert_eq!(
            bar.intents.last(),
            Some(&Intent::Focus(PaneId::Terminal(8)))
        );
        bar.clients.get_mut(&1).unwrap().cursor =
            Some(Node::Tab("alpha".into(), TabIdentity::Live(42)));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Enter");
        assert_eq!(
            bar.intents.last(),
            Some(&Intent::Focus(PaneId::Terminal(7)))
        );
    }
    #[test]
    fn inbox_counter_rows_share_one_action_and_keyboard_stop() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        for width in [22, 4, 3] {
            bar.render(16, width, 1, 1);
            let geometry = Geometry::new(16, width);
            for y in [geometry.inbox, geometry.working, geometry.running]
                .into_iter()
                .flatten()
            {
                bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Session("alpha".into()));
                bar.intents.clear();
                bar.update(
                    &Event::Mouse(Mouse::LeftClick(y as isize, geometry.x + 1)),
                    EventContext {
                        slot_id: Some(1),
                        client_id: Some(1),
                    },
                );
                assert!(matches!(
                    bar.intents.last(),
                    Some(Intent::OpenSessionManager {
                        initial_view: Some("inbox"),
                        ..
                    })
                ));
                assert_eq!(bar.clients[&1].cursor, Some(Node::Inbox));
            }
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, "Down");
            assert!(matches!(bar.clients[&1].cursor, Some(Node::Session(..))));
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, "Up");
            assert_eq!(bar.clients[&1].cursor, Some(Node::Inbox));
        }
    }
    #[test]
    fn sidebar_inbox_opens_the_full_manager_in_both_widths() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        for width in [22, 3] {
            bar.render(12, width, 1, 1);
            bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Inbox);
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, 1, "Enter");
            assert_eq!(
                bar.intents.last(),
                Some(&Intent::OpenSessionManager {
                    cols: 80,
                    rows: 24,
                    initial_view: Some("inbox"),
                })
            );
        }
    }
    #[test]
    fn sidebar_return_destination_belongs_to_the_activating_client() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.clients.insert(
            2,
            Client {
                mode: bar.clients[&1].mode.clone(),
                ..Default::default()
            },
        );
        bar.browser.sessions[0].connected_clients = 2;
        bar.browser.sessions[0]
            .pane_history
            .insert(1, vec![PaneId::Terminal(7), PaneId::Plugin(1)]);
        bar.browser.sessions[0]
            .pane_history
            .insert(2, vec![PaneId::Terminal(8), PaneId::Plugin(1)]);
        let mut panes = bar.browser.sessions[0].panes.clone();
        panes.panes.get_mut(&0).unwrap().push(PaneInfo {
            id: 8,
            title: "client B".into(),
            is_focused: true,
            ..Default::default()
        });
        bar.update(
            &Event::PaneUpdate(panes),
            EventContext {
                slot_id: None,
                client_id: None,
            },
        );
        for (client, pane) in [(1, 7), (2, 8)] {
            bar.clients.get_mut(&client).unwrap().cursor =
                Some(Node::Tab("alpha".into(), TabIdentity::Live(42)));
            _host.inventory(&bar.browser.sessions);
            press(&mut bar, client, "Enter");
            assert_eq!(
                bar.intents.last(),
                Some(&Intent::Focus(PaneId::Terminal(pane)))
            );
        }
    }
    #[test]
    fn sidebar_local_overlays_work_when_session_metadata_name_is_disabled() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.clients.get_mut(&1).unwrap().mode.session_name = None;
        let panes = PaneManifest {
            panes: [(
                0,
                vec![PaneInfo {
                    id: 8,
                    title: "live content".into(),
                    is_focused: true,
                    ..Default::default()
                }],
            )]
            .into_iter()
            .collect(),
        };
        bar.update(&Event::PaneUpdate(panes), EventContext::default());
        let rows = bar.rows(1, false);
        assert!(rows
            .iter()
            .any(|r| r.active && matches!(r.node, Some(Node::Session(..)))));
        assert!(rows.iter().any(|r| r.text.contains("live content")));
    }
    #[test]
    fn sidebar_broadcast_panes_before_client_connection_are_retained() {
        let (_scope, _host) = scripted();
        let mut bar = Sidebar::default();
        let mut session = example().browser.sessions.remove(0);
        session.panes = PaneManifest::default();
        bar.browser.sessions = vec![session];
        bar.update(
            &Event::PaneUpdate(example().browser.sessions[0].panes.clone()),
            EventContext::default(),
        );
        bar.client_connected(1);
        assert!(bar.rows(1, false).iter().any(|r| r.text.contains("shell")));
    }
    #[test]
    fn sidebar_initial_broadcast_mode_and_tabs_seed_future_clients() {
        let (_scope, _host) = scripted();
        let mut bar = Sidebar::default();
        bar.update(
            &Event::ModeUpdate(ModeInfo {
                mode: InputMode::Locked,
                ..Default::default()
            }),
            EventContext::default(),
        );
        bar.update(
            &Event::TabUpdate(vec![TabInfo {
                name: "broadcast work".into(),
                active: true,
                ..Default::default()
            }]),
            EventContext::default(),
        );
        bar.client_connected(1);
        assert_eq!(bar.clients[&1].mode.mode, InputMode::Locked);
        assert_eq!(
            bar.clients[&1].tabs.as_ref().unwrap()[0].name,
            "broadcast work"
        );
        bar.update(
            &Event::ModeUpdate(ModeInfo {
                mode: InputMode::Pane,
                ..Default::default()
            }),
            EventContext::default(),
        );
        assert_eq!(bar.clients[&1].mode.mode, InputMode::Pane);
    }
    #[test]
    fn sidebar_name_only_summaries_cannot_add_children_to_a_peer_row() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.browser.sessions.push(SessionInfo {
            name: "beta".into(),
            session_id: Some("peer-id".into()),
            ..Default::default()
        });
        bar.update(
            &Event::SessionSuggestions(SessionSuggestions {
                suggestions: vec![SessionSuggestion {
                    name: "beta".into(),
                    is_running: true,
                    tabs: vec![SessionPreviewTab {
                        name: "remote-tab".into(),
                        panes: vec![SessionPreviewPane {
                            id: 99,
                            title: "remote-shell".into(),
                            focused: true,
                            ..Default::default()
                        }],
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }),
            EventContext::default(),
        );
        let rows = bar.rows(1, false);
        assert!(rows
            .iter()
            .any(|r| r.node == Some(Node::Session("beta".into()))));
        assert!(!rows
            .iter()
            .any(|r| r.text.contains("remote-tab") || r.text.contains("remote-shell")));
    }
    #[test]
    fn sidebar_unfiltered_inventory_and_live_previews_keep_peers_despite_suggestion_filters() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.browser.sessions.push(SessionInfo {
            name: "beta".into(),
            session_id: Some("peer-id".into()),
            ..Default::default()
        });
        bar.update(
            &Event::GlobalAttentionUpdate(GlobalAttention::build(
                "alpha",
                vec![
                    ("alpha".into(), SessionAttention::default()),
                    ("beta".into(), SessionAttention::default()),
                ],
            )),
            EventContext::default(),
        );
        bar.update(
            &Event::SessionSuggestions(SessionSuggestions::default()),
            EventContext::default(),
        );
        bar.request_missing_previews();
        bar.update(
            &Event::SessionPreview(SessionPreview {
                session_name: "beta".into(),
                tabs: vec![SessionPreviewTab {
                    name: "unfiltered tab".into(),
                    panes: vec![SessionPreviewPane {
                        id: 99,
                        title: "unfiltered shell".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }),
            EventContext::default(),
        );
        let rows = bar.rows(1, false);
        assert!(rows.iter().any(|r| r.text.contains("unfiltered tab")));
        assert!(rows.iter().any(|r| r.text.contains("unfiltered shell")));
    }
    #[test]
    fn sidebar_disk_snapshot_cannot_drop_the_current_sessions_live_identity_and_history() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.browser.sessions[0]
            .pane_history
            .insert(1, vec![PaneId::Terminal(7), PaneId::Plugin(1)]);
        bar.clients.get_mut(&1).unwrap().mode.session_name = None;
        bar.apply_session_snapshot(vec![]);
        assert!(bar
            .browser
            .sessions
            .iter()
            .any(|s| s.name == "alpha" && s.is_current_session));
        bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Session("alpha".into()));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Enter");
        assert_eq!(
            bar.intents.last(),
            Some(&Intent::Focus(PaneId::Terminal(7)))
        );
    }
    #[test]
    fn sidebar_peer_session_history_does_not_belong_to_the_local_numeric_client() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        let mut peer = bar.browser.sessions[0].clone();
        peer.name = "beta".into();
        peer.is_current_session = false;
        peer.pane_history.insert(1, vec![PaneId::Terminal(7)]);
        peer.panes.panes.get_mut(&0).unwrap()[0].is_focused = false;
        peer.panes.panes.get_mut(&0).unwrap().push(PaneInfo {
            id: 8,
            title: "peer active".into(),
            is_focused: true,
            ..Default::default()
        });
        bar.browser.sessions.push(peer);
        bar.clients.get_mut(&1).unwrap().cursor = Some(Node::Session("beta".into()));
        _host.inventory(&bar.browser.sessions);
        press(&mut bar, 1, "Enter");
        assert_eq!(
            bar.intents.last(),
            Some(&Intent::Switch {
                name: "beta".into(),
                session_id: None,
                endpoint_stamp: None,
                tab: Some(0),
                pane: Some(PaneId::Terminal(8)),
            })
        );
    }
    #[test]
    fn sidebar_discards_a_pending_preview_from_the_previous_peer_runtime() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        let local = bar.browser.sessions[0].clone();
        let mut peer = SessionInfo {
            name: "peer".into(),
            session_id: Some("peer-id".into()),
            runtime_id: Some("previous-runtime".into()),
            ..Default::default()
        };
        bar.apply_session_snapshot(vec![local.clone(), peer.clone()]);
        bar.request_missing_previews();

        peer.runtime_id = Some("new-runtime".into());
        bar.apply_session_snapshot(vec![local, peer]);
        bar.update(
            &Event::SessionPreview(SessionPreview {
                session_name: "peer".into(),
                tabs: vec![SessionPreviewTab {
                    name: "old tab".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            EventContext::default(),
        );

        assert!(!bar.browser.previews.contains_key("peer"));
    }

    #[test]
    fn sidebar_drops_cached_and_pending_previews_when_a_peer_endpoint_is_replaced() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        let local = bar.browser.sessions[0].clone();
        let mut peer = SessionInfo {
            name: "peer".into(),
            session_id: Some("peer-id".into()),
            endpoint_stamp: Some("old-endpoint".into()),
            ..Default::default()
        };
        bar.apply_session_snapshot(vec![local.clone(), peer.clone()]);
        let preview = Event::SessionPreview(SessionPreview {
            session_name: "peer".into(),
            tabs: vec![SessionPreviewTab {
                name: "old tab".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        bar.request_missing_previews();
        bar.update(&preview, EventContext::default());
        assert!(bar.browser.previews.contains_key("peer"));
        bar.preview_requests.clear();
        bar.request_missing_previews();
        bar.clients.get_mut(&1).unwrap().cursor =
            Some(Node::Tab("peer".into(), TabIdentity::Preview(0)));

        peer.endpoint_stamp = Some("new-endpoint".into());
        bar.apply_session_snapshot(vec![local, peer]);
        bar.update(&preview, EventContext::default());

        assert!(!bar.browser.previews.contains_key("peer"));
        assert_eq!(bar.clients[&1].cursor, Some(Node::Inbox));
        bar.request_missing_previews();
        assert!(bar.pending_previews.contains_key("peer"));
    }

    #[test]
    fn sidebar_keeps_preview_selection_when_only_application_titles_change() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.browser.sessions.push(SessionInfo {
            name: "peer".into(),
            session_id: Some("peer-id".into()),
            ..Default::default()
        });
        let mut preview = SessionPreview {
            session_name: "peer".into(),
            tabs: vec![SessionPreviewTab {
                name: "first title".into(),
                panes: vec![SessionPreviewPane {
                    id: 11,
                    title: "first title".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        bar.request_missing_previews();
        bar.update(
            &Event::SessionPreview(preview.clone()),
            EventContext::default(),
        );
        let selection = Node::Pane("peer".into(), TabIdentity::Preview(0), PaneId::Terminal(11));
        bar.clients.get_mut(&1).unwrap().cursor = Some(selection.clone());
        preview.tabs[0].name = "second title".into();
        preview.tabs[0].panes[0].title = "second title".into();
        bar.preview_requests.clear();
        bar.request_missing_previews();
        bar.update(&Event::SessionPreview(preview), EventContext::default());

        assert_eq!(bar.browser.previews["peer"][0].name, "second title");
        assert_eq!(bar.clients[&1].cursor, Some(selection));
    }

    #[test]
    fn sidebar_duplicate_named_preview_tabs_reset_cursor_when_pane_identities_reorder() {
        let (_scope, _host) = scripted();
        let mut bar = ready();
        bar.browser.sessions.push(SessionInfo {
            name: "beta".into(),
            session_id: Some("peer-id".into()),
            ..Default::default()
        });
        bar.update(
            &Event::GlobalAttentionUpdate(GlobalAttention::build(
                "alpha",
                vec![
                    ("alpha".into(), SessionAttention::default()),
                    ("beta".into(), SessionAttention::default()),
                ],
            )),
            EventContext::default(),
        );
        let event = |tabs: Vec<SessionPreviewTab>| {
            Event::SessionPreview(SessionPreview {
                session_name: "beta".into(),
                tabs,
                ..Default::default()
            })
        };
        let mut tabs: Vec<_> = [11, 22]
            .into_iter()
            .map(|id| SessionPreviewTab {
                name: "shell".into(),
                panes: vec![SessionPreviewPane {
                    id,
                    title: format!("pane{id}"),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .collect();
        bar.request_missing_previews();
        bar.update(&event(tabs.clone()), EventContext::default());
        bar.clients.get_mut(&1).unwrap().cursor =
            Some(Node::Tab("beta".into(), TabIdentity::Preview(0)));
        tabs.swap(0, 1);
        bar.preview_requests.clear();
        bar.request_missing_previews();
        bar.update(&event(tabs), EventContext::default());
        assert_eq!(bar.clients[&1].cursor, Some(Node::Session("beta".into())));
    }
}

#[cfg(test)]
mod worktree_grouping_tests {
    use super::test_host::scripted;
    use super::*;
    #[test]
    fn tab_session_jumps_follow_displayed_worktree_grouping_in_both_widths() {
        let (_scope, _host) = scripted();
        for width in [22, 4] {
            let mut sidebar = fixture(true);
            sidebar.slots.insert(1, SlotConfig::new(&BTreeMap::new()));
            sidebar.render_output(24, width, 1, 1);
            sidebar.intents.clear();
            for name in ["renamed-parent", "child-wt-feature", "renamed-parent"] {
                sidebar.update(
                    &Event::Key("Tab".parse().unwrap()),
                    EventContext {
                        slot_id: Some(1),
                        client_id: Some(1),
                    },
                );
                assert_eq!(sidebar.clients[&1].cursor, Some(Node::Session(name.into())));
                assert!(sidebar.intents.is_empty());
            }
        }
    }
    fn fixture(parent: bool) -> Sidebar {
        let mut sidebar = Sidebar::default();
        let child = SessionInfo {
            name: "child-wt-feature".into(),
            session_id: Some("child123".into()),
            is_current_session: true,
            ..Default::default()
        };
        let mut sessions = vec![child];
        if parent {
            sessions.push(SessionInfo {
                name: "renamed-parent".into(),
                session_id: Some("parent123".into()),
                ..Default::default()
            });
        }
        sidebar.browser.replace_sessions(sessions);
        sidebar.worktrees = vec![WorktreeSession {
            session_id: "child123".into(),
            parent_id: "parent123".into(),
            parent_name: "old-parent".into(),
            branch: "feature".into(),
            ..Default::default()
        }];
        sidebar
    }
    #[test]
    fn current_worktree_is_grouped_under_renamed_parent_by_immutable_id() {
        let (_scope, _host) = scripted();
        let rows = fixture(true).build_rows(1, false);
        let parent = rows
            .iter()
            .position(|r| r.node == Some(Node::Session("renamed-parent".into())))
            .unwrap();
        let child = rows
            .iter()
            .position(|r| r.node == Some(Node::Session("child-wt-feature".into())))
            .unwrap();
        assert!(parent < child, "parent must precede even a current child");
        let indent = |s: &str| s.chars().take_while(|c| c.is_whitespace()).count();
        assert!(
            indent(&rows[child].text) > indent(&rows[parent].text),
            "child must be visually indented"
        );
        assert!(rows[child].text.contains("[wt]"));
    }
    #[test]
    fn compact_worktree_keeps_its_session_initial() {
        let (_scope, _host) = scripted();
        let rows = fixture(true).build_rows(1, true);
        let child = rows
            .iter()
            .find(|r| r.node == Some(Node::Session("child-wt-feature".into())))
            .unwrap();
        assert!(child.text.starts_with('c'), "{}", child.text);
    }
    #[test]
    fn worktree_with_unavailable_parent_remains_visible_with_relationship() {
        let (_scope, _host) = scripted();
        let rows = fixture(false).build_rows(1, false);
        let child = rows
            .iter()
            .find(|r| r.node == Some(Node::Session("child-wt-feature".into())))
            .unwrap();
        assert!(
            child.text.contains("old-parent") && child.text.contains("unavailable"),
            "{}",
            child.text
        );
    }
    #[test]
    fn suggestion_only_sessions_use_authoritative_registry_names_when_manifest_ids_are_absent() {
        let (_scope, _host) = scripted();
        let mut sidebar = fixture(true);
        for session in &mut sidebar.browser.sessions {
            session.session_id = None;
        }
        sidebar.worktrees[0].name = "child-wt-feature".into();
        sidebar.worktrees[0].parent_name = "renamed-parent".into();
        sidebar.worktrees[0].registered_name = Some("child-wt-feature".into());
        sidebar.worktrees[0].registered_parent_name = Some("renamed-parent".into());
        let rows = sidebar.build_rows(1, false);
        let parent = rows
            .iter()
            .position(|r| r.node == Some(Node::Session("renamed-parent".into())))
            .unwrap();
        let child = rows
            .iter()
            .position(|r| r.node == Some(Node::Session("child-wt-feature".into())))
            .unwrap();
        assert!(
            parent < child && rows[child].text.contains("[wt]"),
            "suggestion-backed sidebar must retain worktree relationships"
        );
    }

    #[test]
    fn explicit_mismatched_identity_and_reused_unregistered_names_never_adopt_custody() {
        let (_scope, _host) = scripted();
        for explicit in [true, false] {
            let mut sidebar = fixture(true);
            for session in &mut sidebar.browser.sessions {
                session.session_id = explicit.then(|| "foreign123".into());
            }
            sidebar.worktrees[0].name = "child-wt-feature".into();
            sidebar.worktrees[0].registered_name = explicit.then(|| "child-wt-feature".into());
            let rows = sidebar.build_rows(1, false);
            assert!(rows.iter().all(|row| !row.text.contains("[wt]")));
        }
    }
    #[test]
    fn known_worktree_sidebar_activation_preserves_exact_id_and_focus() {
        let (_scope, _host) = scripted();
        let mut sidebar = fixture(true);
        for session in &mut sidebar.browser.sessions {
            session.is_current_session = session.name == "renamed-parent";
            session.tabs = vec![TabInfo {
                name: "tab".into(),
                position: 0,
                tab_id: 9,
                active: true,
                ..Default::default()
            }];
            session.panes.panes.insert(
                0,
                vec![PaneInfo {
                    id: 7,
                    is_focused: true,
                    ..Default::default()
                }],
            );
        }
        sidebar.clients.insert(
            1,
            Client {
                mode: ModeInfo {
                    session_name: Some("renamed-parent".into()),
                    ..Default::default()
                },
                cursor: Some(Node::Session("child-wt-feature".into())),
                ..Default::default()
            },
        );
        sidebar.activate_with_refresh(1, |sidebar| {
            let mut sessions = sidebar.browser.sessions.clone();
            let child = sessions
                .iter_mut()
                .find(|s| s.name == "child-wt-feature")
                .unwrap();
            let mut foreign = child.clone();
            child.name = "renamed-owned".into();
            foreign.session_id = Some("foreign123".into());
            sessions.push(foreign);
            sidebar.apply_session_snapshot(sessions);
        });
        assert_eq!(
            sidebar.intents.last(),
            Some(&Intent::SwitchManaged(
                "renamed-owned".into(),
                "child123".into(),
                Some(0),
                Some(PaneId::Terminal(7))
            )),
        );
    }
}
