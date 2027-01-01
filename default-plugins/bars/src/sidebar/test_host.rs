//! Explicit host inputs for tests of the normal sidebar callback paths.
use std::{
    any::Any,
    sync::{Arc, Mutex},
};
use tessera_tile::{
    native::{ComponentPaths, Host, HostResponse, HostScope, WorktreeCreationTicket},
    prelude::*,
};

struct Script {
    commands: Vec<PluginCommand>,
    inventory: Result<SessionListSnapshot, String>,
    focused: Result<(usize, PaneId), String>,
    worktrees: Vec<WorktreeSession>,
    checkout: Option<Result<WorktreeCreationTicket, String>>,
}

#[derive(Clone)]
pub(super) struct ScriptedHost(Arc<Mutex<Script>>);

pub(super) fn scripted() -> (HostScope, ScriptedHost) {
    let host = ScriptedHost(Arc::new(Mutex::new(Script {
        commands: vec![],
        inventory: Err("No inventory response was scripted".into()),
        focused: Ok((0, PaneId::Terminal(0))),
        worktrees: vec![],
        checkout: None,
    })));
    (HostScope::new(Box::new(host.clone())), host)
}

#[allow(dead_code)]
impl ScriptedHost {
    pub(super) fn inventory(&self, sessions: &[SessionInfo]) {
        self.0.lock().unwrap().inventory = Ok(SessionListSnapshot {
            live_sessions: sessions.to_vec(),
            resurrectable_sessions: vec![],
        });
    }
    pub(super) fn fail_inventory(&self, error: &str) {
        self.0.lock().unwrap().inventory = Err(error.into());
    }
    pub(super) fn focused(&self, pane: PaneId) {
        self.0.lock().unwrap().focused = Ok((0, pane));
    }
    pub(super) fn checkout(&self, ticket: WorktreeCreationTicket) {
        self.0.lock().unwrap().checkout = Some(Ok(ticket));
    }
    pub(super) fn worktrees(&self, records: &[WorktreeSession]) {
        self.0.lock().unwrap().worktrees = records.to_vec();
    }
    pub(super) fn commands(&self) -> Vec<PluginCommand> {
        self.0.lock().unwrap().commands.clone()
    }
    pub(super) fn clear_commands(&self) {
        self.0.lock().unwrap().commands.clear();
    }
    pub(super) fn management(&self) -> Vec<PluginCommand> {
        self.commands()
            .into_iter()
            .filter(|command| {
                matches!(
                    command,
                    PluginCommand::ManageSession { .. }
                        | PluginCommand::ManageSessionInRuntime { .. }
                )
            })
            .collect()
    }
    pub(super) fn management_targets(&self) -> Vec<(String, String, SessionManagementCommand)> {
        self.management()
            .into_iter()
            .map(|command| match command {
                PluginCommand::ManageSession {
                    session_name,
                    session_id,
                    command,
                    ..
                }
                | PluginCommand::ManageSessionInRuntime {
                    session_name,
                    session_id,
                    command,
                    ..
                } => (session_name, session_id, command),
                _ => unreachable!(),
            })
            .collect()
    }
}

impl Host for ScriptedHost {
    fn command(&mut self, command: PluginCommand) -> HostResponse {
        let mut script = self.0.lock().unwrap();
        script.commands.push(command.clone());
        match command {
            PluginCommand::GetSessionList => HostResponse::SessionList(script.inventory.clone()),
            PluginCommand::GetFocusedPaneInfo => HostResponse::FocusedPane(script.focused.clone()),
            PluginCommand::ListWorktreeSessions => {
                HostResponse::Worktrees(Ok(script.worktrees.clone()))
            },
            PluginCommand::CreateWorktreeSessionInBackground { .. } => {
                HostResponse::WorktreeCreation(
                    script
                        .checkout
                        .take()
                        .unwrap_or_else(|| Err("No checkout response was scripted".into())),
                )
            },
            _ => HostResponse::None,
        }
    }
    fn paths(&self) -> ComponentPaths {
        ComponentPaths::default()
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}
