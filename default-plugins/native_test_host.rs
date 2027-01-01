//! Explicit inert host for unit tests of component state and rendering.
use std::any::Any;
use tessera_tile::native::{ComponentPaths, Host, HostResponse, HostScope};
use tessera_tile::prelude::*;
struct TestHost {
    commands: Option<std::sync::Arc<std::sync::Mutex<Vec<PluginCommand>>>>,
}
impl Host for TestHost {
    fn command(&mut self, command: PluginCommand) -> HostResponse {
        if let Some(commands) = &self.commands {
            commands.lock().unwrap().push(command.clone());
        }
        match command {
            PluginCommand::GetSessionList => {
                HostResponse::SessionList(Err("No inventory response was scripted".into()))
            },
            PluginCommand::GetFocusedPaneInfo => {
                HostResponse::FocusedPane(Err("No focus response was scripted".into()))
            },
            PluginCommand::CreateWorktreeSessionInBackground { .. } => {
                HostResponse::WorktreeCreation(Err("No checkout response was scripted".into()))
            },
            PluginCommand::ListRelatedWorktreeSessions
            | PluginCommand::ListRelatedWorktreeRecords
            | PluginCommand::ListWorktreeSessions => HostResponse::Worktrees(Ok(vec![])),
            PluginCommand::PrepareWorktreeSession { .. }
            | PluginCommand::CreateWorktreeSession { .. } => HostResponse::Worktree(Err(
                "Start a session in a Git repository and create a worktree with n.".into(),
            )),
            PluginCommand::RemoveWorktreeSession { .. } => HostResponse::UnitResult(Ok(())),
            PluginCommand::GetPluginIds => HostResponse::PluginIds(PluginIds {
                plugin_id: 0,
                tessera_pid: 0,
                initial_cwd: std::env::current_dir().unwrap(),
                client_id: 1,
            }),
            PluginCommand::GetTesseraVersion => HostResponse::Text(VERSION.into()),
            PluginCommand::GenerateRandomName => HostResponse::Text("TestNative".into()),
            PluginCommand::ReadConfig => HostResponse::Config(Box::default()),
            PluginCommand::GetSessionEnvironmentVariables => {
                HostResponse::Environment(Default::default())
            },
            PluginCommand::GetLayoutDir => HostResponse::Text(String::new()),
            PluginCommand::SetSelectableSlot(..)
            | PluginCommand::HideSlot(..)
            | PluginCommand::ShowSlot(..)
            | PluginCommand::CloseSlot(..)
            | PluginCommand::SetCollapsedSlot(..) => HostResponse::UnitResult(Ok(())),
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
pub fn bind() -> HostScope {
    HostScope::new(Box::new(TestHost { commands: None }))
}

#[allow(dead_code)]
pub fn recording() -> (
    HostScope,
    std::sync::Arc<std::sync::Mutex<Vec<PluginCommand>>>,
) {
    let commands = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    (
        HostScope::new(Box::new(TestHost {
            commands: Some(commands.clone()),
        })),
        commands,
    )
}
