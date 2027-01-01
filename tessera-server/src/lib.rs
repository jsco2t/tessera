#[cfg(test)]
type SessionScreenPluginFixture = (
    Arc<RwLock<Option<SessionMetaData>>>,
    tessera_utils::channels::Receiver<(ScreenInstruction, tessera_utils::errors::ErrorContext)>,
    tessera_utils::channels::Receiver<(PluginInstruction, tessera_utils::errors::ErrorContext)>,
);
#[cfg(test)]
type ShutdownFixture = (
    SessionMetaData,
    channels::Receiver<(ScreenInstruction, tessera_utils::errors::ErrorContext)>,
    channels::Receiver<(PluginInstruction, tessera_utils::errors::ErrorContext)>,
);
#[cfg(not(windows))]
#[path = "os_input_output_unix.rs"]
mod os_input_output_unix;
#[cfg(windows)]
#[path = "os_input_output_windows.rs"]
mod os_input_output_windows;

pub mod host_query;
pub mod os_input_output;
pub mod output;
pub mod panes;
pub mod tab;
pub mod vt_parser;

pub mod attention;
pub mod background_jobs;
mod diagnostics;
mod global_async_runtime;
pub mod nested_guest;
pub mod notifications;
mod pane_groups;
pub mod pane_mirror;
mod plugins;
mod pty;
mod pty_writer;
mod remote_service;
mod route;
mod saved_layout;
mod screen;
mod session_layout_metadata;
pub mod session_link;
mod session_previews;
pub mod session_suggestions;
mod socket_folder_watcher;
pub mod styled_snapshot;
mod terminal_bytes;
mod thread_bus;
mod ui;
mod worktree_jobs;

use background_jobs::{background_jobs_main, BackgroundJob};
use log::info;
use pty_writer::{pty_writer_main, PtyWriteInstruction};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, RwLock,
    },
    thread,
};
use tessera_utils::envs;
use tessera_utils::pane_size::Size;

use tessera_utils::input::cli_assets::CliAssets;
use tessera_utils::input::options::{PaneFrameStyle, DEFAULT_WORD_SEPARATORS};
use tessera_utils::saved_sessions::{SavedSessions, DEFAULT_SAVED_SESSION_LIMIT};

use crate::{
    os_input_output::{env_value, PaneEnv, ServerOsApi},
    panes::PaneId,
    plugins::{plugin_thread_main, PluginInstruction, PromptCaller},
    pty::{get_default_shell, pty_thread_main, Pty, PtyInstruction},
    screen::{screen_thread_main, ScreenInstruction},
    thread_bus::{Bus, ThreadSenders},
};
use route::{route_thread_main, NotificationEnd};
use session_suggestions::SessionSuggestionsJob;
use tessera_utils::{
    channels::{self, ChannelWithContext, SenderWithContext},
    consts::{
        DEFAULT_SCROLL_BUFFER_SIZE, SCROLL_BUFFER_SIZE, TESSERA_SEEN_RELEASE_NOTES_CACHE_FILE,
    },
    data::{
        ConfigSnapshot, ConnectToSession, Direction, InputMode, KeyWithModifier,
        KeybindPresetSource, LayoutInfo, LayoutWithError, MouseTrigger, SettingKey, Style, Styling,
    },
    errors::{prelude::*, ContextType, ErrorInstruction, FatalError, ServerContext},
    home::{default_layout_dir, get_default_data_dir},
    input::{
        actions::Action,
        command::{RunCommand, TerminalAction},
        config::{
            load_config_file, watch_config_file_changes, watch_config_file_changes_from_snapshot,
            watch_keybinds_dir_changes, watch_layout_dir_changes, Config, ConfigFileSnapshot,
        },
        config_blocks,
        config_file_edit::{read_config_file, save_config_in_place, SaveOutcome},
        config_settings,
        keybind_presets::{
            copy_keybind_preset_to_folder, list_keybind_presets, save_keybinds_as_preset,
            KeybindChanges,
        },
        keybinds::Keybinds,
        layout::{FloatingPaneLayout, Layout, PluginAlias, Run, RunPluginOrAlias},
        options::Options,
        plugins::PluginAliases,
        theme::{Theme, Themes},
    },
    ipc::{
        ClientAttributes, ClientToServerMsg, ExitReason, IpcReceiveError, IpcReceiverWithContext,
        ServerToClientMsg,
    },
    worktrees::WorktreeHandoffDeadline,
};

pub use tessera_utils::data::ClientId;

pub(crate) type SharedKeybinds = Arc<tessera_utils::data::KeybindsVec>;

#[cfg(not(windows))]
const ACCEPT_ERROR_BACKOFF: std::time::Duration = std::time::Duration::from_millis(100);

const PRE_HANDSHAKE_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const UNREADABLE_FIRST_MESSAGE_ERROR: &str = "This session could not read the request. It may be running a different version of Tessera that does not support it.";

/// Instructions related to server-side application
#[derive(Debug, Clone)]
pub enum ServerInstruction {
    FirstClientConnected(CliAssets, ClientId),
    Render(Option<HashMap<ClientId, String>>),
    UnblockInputThread,
    ClientExit(ClientId, Option<NotificationEnd>),
    RemoveClient(ClientId),
    Error(String),
    KillSession,
    QuitSession(ClientId),
    DetachSession(Vec<ClientId>, Option<NotificationEnd>),
    AttachClient(
        CliAssets,
        Option<usize>,       // tab position to focus
        Option<(u32, bool)>, // (pane_id, is_plugin) => pane_id to focus
        ClientId,
    ),
    AttachWatcherClient(ClientId, Size),
    ConnStatus(ClientId),
    Log(Vec<String>, ClientId, Option<NotificationEnd>),
    LogError(Vec<String>, ClientId, Option<NotificationEnd>),
    SwitchSession(ConnectToSession, ClientId, Option<NotificationEnd>),
    SwitchSessionAndCloseCurrent(ConnectToSession, ClientId, Option<NotificationEnd>),
    HistoryMove(
        tessera_utils::session_history::HistoryMove,
        ClientId,
        Option<NotificationEnd>,
    ),
    TerminalCommandSubmitted,
    SessionRenamed(String),
    UnblockCliPipeInput(String, Option<i32>),
    CliPipeOutput(String, String), // String -> Pipe name, String -> Output
    AssociatePipeWithClient {
        pipe_id: String,
        client_id: ClientId,
    },
    DisconnectAllClientsExcept(ClientId, ExitReason),
    ChangeMode(ClientId, InputMode, Option<NotificationEnd>),
    ChangeModeForAllClients(InputMode),
    Reconfigure {
        client_id: ClientId,
        config: String,
        write_config_to_disk: bool,
    },
    ConfigWrittenToDisk(Box<Config>),
    AdoptSessionHistory(ClientId, tessera_utils::session_history::SessionHistory),
    FailedToWriteConfigToDisk(ClientId, Option<PathBuf>), // Pathbuf - file we failed to write
    ReadConfig {
        client_id: ClientId,
        response_channel: crossbeam::channel::Sender<ConfigSnapshot>,
    },
    CreateWorktreeInBackground {
        client_id: ClientId,
        startup_cwd: PathBuf,
        plugin_cwd: Option<PathBuf>,
        branch: String,
        updates: tessera_utils::components::WorktreeCreationReply,
    },
    RunWorktreeOperationInBackground {
        client_id: ClientId,
        source_cwd: PathBuf,
        operation: tessera_utils::components::WorktreeOperation,
        updates: tessera_utils::components::WorktreeOperationReply,
    },
    RevertConfig {
        client_id: ClientId,
        key: Option<SettingKey>,
    },
    UnsetConfigSetting {
        client_id: ClientId,
        key: SettingKey,
    },
    SaveConfig {
        client_id: ClientId,
    },
    OverwriteConfigFile {
        client_id: ClientId,
    },
    ReloadConfigFile {
        client_id: ClientId,
    },
    SaveKeybindsAsPreset {
        client_id: ClientId,
        new_name: String,
        response_channel: crossbeam::channel::Sender<Result<String, String>>,
    },
    CopyKeybindPreset {
        client_id: ClientId,
        preset: String,
        new_name: String,
        response_channel: crossbeam::channel::Sender<Result<String, String>>,
    },
    WriteThemeFile {
        client_id: ClientId,
        name: String,
        copy_from: Option<String>,
        colours: Vec<String>,
        response_channel: crossbeam::channel::Sender<Result<String, String>>,
    },
    DeleteThemeFile {
        client_id: ClientId,
        name: String,
        response_channel: crossbeam::channel::Sender<Result<String, String>>,
    },
    RebindKeys {
        client_id: ClientId,
        keys_to_rebind: Vec<(InputMode, KeyWithModifier, Vec<Action>)>,
        keys_to_unbind: Vec<(InputMode, KeyWithModifier)>,
        write_config_to_disk: bool,
    },
    ReplaceConfigBlocks {
        client_id: ClientId,
        config: String,
    },
    ResetKeys {
        client_id: ClientId,
        keys: Vec<(InputMode, KeyWithModifier)>,
        write_config_to_disk: bool,
    },
    ResetMousebinds {
        client_id: ClientId,
        triggers: Vec<(InputMode, MouseTrigger)>,
        write_config_to_disk: bool,
    },
    ClearMouseHelpText(ClientId),
    ClearCommandOutputFlash(PaneId),
    /// Relay a forwarded-query dispatch from Screen to the server main
    /// loop. The main loop writes `ServerToClientMsg::ForwardQueryToHost`
    ForwardQueryToHost(u32, Vec<u8>, bool),
    KeyPassthroughChanged(ClientId, PaneId, PaneId, bool, Option<Direction>, bool),
    EmitNestedSessionFrameToClient(ClientId, Vec<u8>),
    HostProgramStatus(Option<tessera_utils::attention::HostProgramStatus>),
    PopupStateChanged(ClientId, bool, bool, Option<NotificationEnd>),
}

impl From<&ServerInstruction> for ServerContext {
    fn from(server_instruction: &ServerInstruction) -> Self {
        match *server_instruction {
            ServerInstruction::FirstClientConnected(..) => ServerContext::NewClient,
            ServerInstruction::Render(..) => ServerContext::Render,
            ServerInstruction::UnblockInputThread => ServerContext::UnblockInputThread,
            ServerInstruction::ClientExit(..) => ServerContext::ClientExit,
            ServerInstruction::RemoveClient(..) => ServerContext::RemoveClient,
            ServerInstruction::Error(_) => ServerContext::Error,
            ServerInstruction::KillSession | ServerInstruction::QuitSession(_) => {
                ServerContext::KillSession
            },
            ServerInstruction::DetachSession(..) => ServerContext::DetachSession,
            ServerInstruction::AttachClient(..) => ServerContext::AttachClient,
            ServerInstruction::AttachWatcherClient(..) => ServerContext::AttachClient,
            ServerInstruction::ConnStatus(..) => ServerContext::ConnStatus,
            ServerInstruction::Log(..) => ServerContext::Log,
            ServerInstruction::LogError(..) => ServerContext::LogError,
            ServerInstruction::SwitchSession(..) => ServerContext::SwitchSession,
            ServerInstruction::SwitchSessionAndCloseCurrent(..) => {
                ServerContext::SwitchSessionAndCloseCurrent
            },
            ServerInstruction::HistoryMove(..) => ServerContext::HistoryMove,
            ServerInstruction::TerminalCommandSubmitted => ServerContext::TerminalCommandSubmitted,
            ServerInstruction::SessionRenamed(..) => ServerContext::SessionRenamed,
            ServerInstruction::UnblockCliPipeInput(..) => ServerContext::UnblockCliPipeInput,
            ServerInstruction::CliPipeOutput(..) => ServerContext::CliPipeOutput,
            ServerInstruction::AssociatePipeWithClient { .. } => {
                ServerContext::AssociatePipeWithClient
            },
            ServerInstruction::DisconnectAllClientsExcept(..) => {
                ServerContext::DisconnectAllClientsExcept
            },
            ServerInstruction::ChangeMode(..) => ServerContext::ChangeMode,
            ServerInstruction::ChangeModeForAllClients(..) => {
                ServerContext::ChangeModeForAllClients
            },
            ServerInstruction::Reconfigure { .. } => ServerContext::Reconfigure,
            ServerInstruction::FailedToWriteConfigToDisk(..) => {
                ServerContext::FailedToWriteConfigToDisk
            },
            ServerInstruction::RebindKeys { .. } => ServerContext::RebindKeys,
            ServerInstruction::ReplaceConfigBlocks { .. } => ServerContext::ReplaceConfigBlocks,
            ServerInstruction::ResetKeys { .. } => ServerContext::ResetKeys,
            ServerInstruction::ResetMousebinds { .. } => ServerContext::ResetMousebinds,
            ServerInstruction::ReadConfig { .. } => ServerContext::ReadConfig,
            ServerInstruction::CreateWorktreeInBackground { .. } => {
                ServerContext::CreateWorktreeInBackground
            },
            ServerInstruction::RunWorktreeOperationInBackground { .. } => {
                ServerContext::RunWorktreeOperationInBackground
            },
            ServerInstruction::RevertConfig { .. } => ServerContext::RevertConfig,
            ServerInstruction::UnsetConfigSetting { .. } => ServerContext::UnsetConfigSetting,
            ServerInstruction::SaveConfig { .. } => ServerContext::SaveConfig,
            ServerInstruction::OverwriteConfigFile { .. } => ServerContext::OverwriteConfigFile,
            ServerInstruction::ReloadConfigFile { .. } => ServerContext::ReloadConfigFile,
            ServerInstruction::CopyKeybindPreset { .. } => ServerContext::CopyKeybindPreset,
            ServerInstruction::SaveKeybindsAsPreset { .. } => ServerContext::SaveKeybindsAsPreset,
            ServerInstruction::WriteThemeFile { .. } => ServerContext::WriteThemeFile,
            ServerInstruction::DeleteThemeFile { .. } => ServerContext::DeleteThemeFile,
            ServerInstruction::ConfigWrittenToDisk(..) => ServerContext::ConfigWrittenToDisk,
            ServerInstruction::AdoptSessionHistory(..) => ServerContext::AdoptSessionHistory,
            ServerInstruction::ClearMouseHelpText(..) => ServerContext::ClearMouseHelpText,
            ServerInstruction::ClearCommandOutputFlash(..) => {
                ServerContext::ClearCommandOutputFlash
            },
            ServerInstruction::ForwardQueryToHost(..) => ServerContext::ForwardQueryToHost,
            ServerInstruction::KeyPassthroughChanged(..) => ServerContext::KeyPassthroughChanged,
            ServerInstruction::EmitNestedSessionFrameToClient(..) => {
                ServerContext::EmitNestedSessionFrameToClient
            },
            ServerInstruction::PopupStateChanged(..) => ServerContext::PopupStateChanged,
            ServerInstruction::HostProgramStatus(..) => ServerContext::HostProgramStatus,
        }
    }
}

impl ErrorInstruction for ServerInstruction {
    fn error(err: String) -> Self {
        ServerInstruction::Error(err)
    }
}

#[derive(Debug, Clone, Default)]
struct CommandLineSettings {
    values: Config,
    keys: BTreeSet<SettingKey>,
    in_use: BTreeSet<SettingKey>,
}

#[derive(Debug, Clone, Default)]
struct LayoutSettings {
    file_values: Config,
    layout_values: Config,
    in_use: BTreeSet<SettingKey>,
}

fn settings_without_keybinds(first: &Config, second: &Config) -> BTreeSet<SettingKey> {
    config_settings::differing_settings(first, second)
        .into_iter()
        .filter(|key| *key != SettingKey::Keybinds && *key != SettingKey::Mousebinds)
        .collect()
}

/// An attaching client's options: its own over the session's saved ones.
/// But a client whose configuration doesn't say whether to redact
/// diagnostics gets the default, redacted, rather than another
/// configuration's opt-out: turning redaction off is each client's own
/// choice.
fn options_for_attaching_client(saved: &Options, client: Option<Options>) -> Options {
    let says_whether_to_redact = client
        .as_ref()
        .is_some_and(|options| options.redact_diagnostics.is_some());
    let mut options = match client {
        Some(client) => saved.merge(client),
        None => saved.clone(),
    };
    if !says_whether_to_redact && options.redact_diagnostics == Some(false) {
        options.redact_diagnostics = Some(true);
    }
    options
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SessionConfiguration {
    command_line_keybinds: HashMap<ClientId, Options>,
    command_line_settings: HashMap<ClientId, CommandLineSettings>,
    layout_settings: Option<LayoutSettings>,
    base_modes: HashMap<ClientId, InputMode>,
    /// Each attached client's own `redact_diagnostics`. The session's
    /// policy is on while any of them is.
    redact_diagnostics: HashMap<ClientId, bool>,
    /// The policy as the plugin thread last heard it.
    redaction_policy: Option<bool>,
    runtime_config: HashMap<ClientId, Config>, // if present, overrides the saved_config
    saved_config: Config,                      // the config as it is on disk (not guaranteed),
                                               // when changed, this resets the runtime config to
                                               // be identical to it and override any previous
                                               // changes
}

impl SessionConfiguration {
    fn carry_session_keybinds_state(&self, new_saved_config: &mut Config) {
        let old_layers = &self.saved_config.keybinds_layers;
        let new_layers = &mut new_saved_config.keybinds_layers;
        let mut changed = false;
        if new_layers.layout.is_empty() && !old_layers.layout.is_empty() {
            new_layers.layout = old_layers.layout.clone();
            changed = true;
        }
        if new_layers.config_dir.is_none() && old_layers.config_dir.is_some() {
            new_layers.config_dir = old_layers.config_dir.clone();
            changed = true;
        }
        if new_layers.keybinds_dir_override.is_none() && old_layers.keybinds_dir_override.is_some()
        {
            new_layers.keybinds_dir_override = old_layers.keybinds_dir_override.clone();
            changed = true;
        }
        if changed {
            new_saved_config.resolve_keybinds();
        }
    }
    pub fn set_layout_settings(&mut self, config_without_layout: Config) {
        let in_use = settings_without_keybinds(&config_without_layout, &self.saved_config);
        self.layout_settings = if in_use.is_empty() {
            None
        } else {
            Some(LayoutSettings {
                file_values: config_without_layout,
                layout_values: self.saved_config.clone(),
                in_use,
            })
        };
    }
    fn apply_layout_settings(&mut self, new_saved_config: &mut Config) {
        let Some(layout_settings) = self.layout_settings.as_mut() else {
            return;
        };
        let LayoutSettings {
            ref file_values,
            ref layout_values,
            ref mut in_use,
        } = *layout_settings;
        let file_saved_config: &Config = new_saved_config;
        in_use.retain(|key| {
            !config_settings::settings_differ(file_saved_config, file_values, *key)
                || !config_settings::settings_differ(file_saved_config, layout_values, *key)
        });
        for key in in_use.iter() {
            config_settings::copy_setting(new_saved_config, layout_values, *key);
        }
    }
    fn record_command_line_settings(
        &mut self,
        client_id: ClientId,
        client_config: &Config,
        overrides_preset_mode: bool,
    ) {
        let mut keys = settings_without_keybinds(&self.saved_config, client_config);
        if overrides_preset_mode {
            keys.insert(SettingKey::DefaultMode);
        }
        if keys.is_empty() {
            self.command_line_settings.remove(&client_id);
        } else {
            self.command_line_settings.insert(
                client_id,
                CommandLineSettings {
                    values: client_config.clone(),
                    in_use: keys.clone(),
                    keys,
                },
            );
        }
    }
    fn forget_command_line_settings(
        &mut self,
        client_id: &ClientId,
        keys: impl IntoIterator<Item = SettingKey>,
    ) {
        if let Some(command_line_settings) = self.command_line_settings.get_mut(client_id) {
            for key in keys {
                command_line_settings.in_use.remove(&key);
            }
        }
    }
    fn saved_config_for_settings_of(&self, client_id: &ClientId, current: &Config) -> Config {
        let mut saved = self.saved_config.clone();
        if let Some(command_line_settings) = self.command_line_settings.get(client_id) {
            for key in &command_line_settings.in_use {
                config_settings::copy_setting(&mut saved, current, *key);
            }
        }
        saved
    }
    pub fn client_config_to_save(&self, client_id: &ClientId) -> Config {
        let mut config = self.get_client_configuration(client_id);
        if let Some(command_line_settings) = self.command_line_settings.get(client_id) {
            for key in &command_line_settings.in_use {
                config_settings::copy_setting(&mut config, &self.saved_config, *key);
            }
        }
        config
    }
    pub fn take_base_mode_change(&mut self, client_id: ClientId, base_mode: InputMode) -> bool {
        match self.base_modes.insert(client_id, base_mode) {
            Some(previous_base_mode) => previous_base_mode != base_mode,
            None => false,
        }
    }
    pub fn set_client_redact_diagnostics(&mut self, client_id: ClientId, redact: bool) {
        self.redact_diagnostics.insert(client_id, redact);
    }
    /// The session's `redact_diagnostics`, if it changed since it was last
    /// taken: on while any attached client's configuration turns it on, so
    /// a client whose own setting says on always sees redacted reports, and
    /// none can turn it off for another. With no client attached, it stays
    /// as it was.
    pub fn take_redaction_policy_change(&mut self) -> Option<bool> {
        if self.redact_diagnostics.is_empty() {
            return None;
        }
        let policy = self.redact_diagnostics.values().any(|redact| *redact);
        if self.redaction_policy == Some(policy) {
            return None;
        }
        self.redaction_policy = Some(policy);
        Some(policy)
    }
    pub fn client_ids(&self) -> Vec<ClientId> {
        let mut client_ids: Vec<ClientId> = self.runtime_config.keys().copied().collect();
        client_ids.sort();
        client_ids
    }
    pub fn save_keybinds_as_preset(
        &self,
        client_id: &ClientId,
        config_file_path: Option<&PathBuf>,
        new_name: &str,
    ) -> Result<String, String> {
        let config = self.get_client_configuration(client_id);
        let keybinds_dir = config
            .keybinds_dir()
            .ok_or_else(|| "There is no keybinds folder to save the preset to".to_owned())?;
        let file_contents = config_file_path.and_then(|path| std::fs::read_to_string(path).ok());
        let saved = &self.saved_config;
        save_keybinds_as_preset(
            file_contents.as_deref(),
            &saved.keybinds_layers.user,
            &saved.keybinds_layers.user_mouse,
            saved.keybinds_layers.config_default_mode,
            new_name,
            &keybinds_dir,
        )
        .map(|_| new_name.to_owned())
    }
    pub fn copy_keybind_preset(
        &self,
        client_id: &ClientId,
        preset: &str,
        new_name: &str,
    ) -> Result<String, String> {
        let config = self.get_client_configuration(client_id);
        let keybinds_dir = config
            .keybinds_dir()
            .ok_or_else(|| "There is no keybinds folder to copy the preset to".to_owned())?;
        copy_keybind_preset_to_folder(
            preset,
            new_name,
            &keybinds_dir,
            config.keybinds_config_dir().as_deref(),
        )
        .map(|_| new_name.to_owned())
    }
    pub fn write_theme_file(
        &self,
        client_id: &ClientId,
        name: &str,
        copy_from: Option<&str>,
        colours: &[String],
    ) -> Result<(PathBuf, Theme), String> {
        let config = self.get_client_configuration(client_id);
        let theme_dir = config_blocks::theme_dir(&config)
            .ok_or_else(|| "There is no theme folder to write the theme to".to_owned())?;
        match copy_from {
            Some(from) => {
                if config.themes.get_theme(name).is_some() {
                    return Err(format!("A theme called {} already exists", name));
                }
                let source = config
                    .themes
                    .get_theme(from)
                    .ok_or_else(|| format!("There is no theme called {}", from))?;
                let path = config_blocks::create_theme_file(
                    &theme_dir,
                    name,
                    &source.palette,
                    source.terminal_colors.as_ref(),
                )?;
                Ok((
                    path,
                    Theme {
                        sourced_from_external_file: true,
                        palette: source.palette,
                        terminal_colors: source.terminal_colors,
                    },
                ))
            },
            None => {
                let path = config_blocks::theme_files(&theme_dir)
                    .remove(name)
                    .ok_or_else(|| {
                        format!(
                            "No file in {} defines the theme {}",
                            theme_dir.display(),
                            name
                        )
                    })?;
                let palette = config_blocks::styling_from_colours(colours);
                config_blocks::update_theme_file(&path, name, &palette)?;
                Ok((
                    path,
                    Theme {
                        sourced_from_external_file: true,
                        palette,
                        terminal_colors: config
                            .themes
                            .get_theme(name)
                            .and_then(|theme| theme.terminal_colors),
                    },
                ))
            },
        }
    }
    pub fn saved_config_with_theme(&self, name: &str, theme: Option<Theme>) -> Config {
        let mut config = self.saved_config.clone();
        config.themes.remove(name);
        if let Some(theme) = theme {
            config.themes.insert(name.to_owned(), theme);
        }
        config
    }
    pub fn delete_theme_file(
        &self,
        client_id: &ClientId,
        name: &str,
    ) -> Result<(PathBuf, Option<Theme>), String> {
        let config = self.get_client_configuration(client_id);
        let theme_dir = config_blocks::theme_dir(&config)
            .ok_or_else(|| "There is no theme folder to delete the theme from".to_owned())?;
        let path = config_blocks::theme_files(&theme_dir)
            .remove(name)
            .ok_or_else(|| {
                format!(
                    "No file in {} defines the theme {}",
                    theme_dir.display(),
                    name
                )
            })?;
        config_blocks::delete_theme_from_file(&path, name)?;
        let replacement = config_blocks::theme_files(&theme_dir)
            .remove(name)
            .and_then(|other| Themes::from_path(other).ok())
            .and_then(|themes| themes.get_theme(name).cloned())
            .or_else(|| config_blocks::built_in_themes().get_theme(name).cloned());
        Ok((path, replacement))
    }
    pub fn change_saved_config(&mut self, mut new_saved_config: Config) -> ConfigSavedChanges {
        self.carry_session_keybinds_state(&mut new_saved_config);
        self.apply_layout_settings(&mut new_saved_config);
        let only_the_preset_files_changed =
            self.saved_config.keybinds_layers.user == new_saved_config.keybinds_layers.user;
        let old_saved_config = std::mem::replace(&mut self.saved_config, new_saved_config.clone());
        let changed_in_file: HashSet<SettingKey> =
            config_settings::differing_settings(&old_saved_config, &new_saved_config)
                .into_iter()
                .collect();
        let mut config_changes = vec![];
        let mut dropped_changes = vec![];
        let mut client_ids: Vec<ClientId> = self.runtime_config.keys().copied().collect();
        client_ids.sort();
        for client_id in client_ids {
            let Some(current_runtime_config) = self.runtime_config.get(&client_id).cloned() else {
                continue;
            };
            let mut rebased_config = new_saved_config.clone();
            rebased_config.set_command_line_keybinds(&current_runtime_config.options);
            let mut dropped = vec![];
            for key in
                config_settings::differing_settings(&current_runtime_config, &old_saved_config)
            {
                if !changed_in_file.contains(&key)
                    || (key == SettingKey::Keybinds && only_the_preset_files_changed)
                {
                    config_settings::copy_setting(
                        &mut rebased_config,
                        &current_runtime_config,
                        key,
                    );
                } else if config_settings::settings_differ(
                    &current_runtime_config,
                    &new_saved_config,
                    key,
                ) {
                    dropped.push(key);
                }
            }
            let mut command_line_mode = None;
            if let Some(command_line_settings) = self.command_line_settings.get(&client_id) {
                for key in &command_line_settings.in_use {
                    config_settings::copy_setting(
                        &mut rebased_config,
                        &command_line_settings.values,
                        *key,
                    );
                }
                if command_line_settings
                    .in_use
                    .contains(&SettingKey::DefaultMode)
                {
                    command_line_mode = command_line_settings.values.options.default_mode;
                }
                dropped.retain(|key| !command_line_settings.in_use.contains(key));
            }
            if rebased_config.has_command_line_keybinds() {
                rebased_config.resolve_keybinds();
            }
            if let Some(mode) = command_line_mode {
                rebased_config.apply_explicit_initial_input_mode(mode);
            }
            self.share_keybinds(&mut rebased_config);
            if rebased_config != current_runtime_config {
                self.runtime_config
                    .insert(client_id, rebased_config.clone());
                config_changes.push((client_id, rebased_config));
            }
            if !dropped.is_empty() {
                dropped_changes.push((client_id, dropped));
            }
        }
        (config_changes, dropped_changes)
    }
    pub fn config_snapshot(
        &self,
        client_id: &ClientId,
        config_file_path: Option<&PathBuf>,
    ) -> ConfigSnapshot {
        let current = self.get_client_configuration(client_id);
        let saved = &self.saved_config;
        let file_contents = config_file_path.and_then(|path| std::fs::read_to_string(path).ok());
        let set_in_file = file_contents
            .as_deref()
            .map(config_settings::settings_set_in_file)
            .unwrap_or_default();
        let keybinds_vec = current.keybinds.to_keybinds_vec();
        let base_mode = current.options.default_mode.unwrap_or_default();
        let saved_for_settings = self.saved_config_for_settings_of(client_id, &current);
        let settings = config_settings::setting_states(&saved_for_settings, &current, &set_in_file);
        let pending_restart_settings = settings
            .iter()
            .filter(|setting| setting.key.requires_restart() && setting.is_unsaved())
            .map(|setting| setting.key)
            .collect();
        ConfigSnapshot {
            settings,
            config_file_path: config_file_path.map(|path| path.display().to_string()),
            backup_file_path: config_file_path
                .map(|path| Config::backup_file_path(path))
                .map(|path| path.display().to_string()),
            pending_restart_settings,
            theme_names: config_settings::theme_names(&current),
            plugin_aliases: config_settings::plugin_alias_lines(&current),
            load_plugins: config_settings::load_plugin_lines(&current),
            env_vars: config_settings::env_lines(&current),
            context_menu_items: config_settings::context_menu_lines(&current),
            blocks: config_blocks::config_blocks(&current, true, Some((&keybinds_vec, base_mode))),
            saved_blocks: config_blocks::config_blocks(saved, false, None),
            default_blocks: config_blocks::config_blocks(
                config_settings::default_config(),
                false,
                None,
            ),
            keybindings: config_blocks::keybinding_entries(
                saved,
                &current,
                file_contents.as_deref(),
            ),
            keybinds: current.keybinds_selection_snapshot(),
            mousebindings: config_blocks::mousebinding_entries(saved, &current),
        }
    }
    fn replace_runtime_config_if_changed(
        &mut self,
        client_id: &ClientId,
        current: Config,
        mut new_config: Config,
    ) -> Option<Config> {
        self.share_keybinds(&mut new_config);
        if new_config == current {
            return None;
        }
        self.runtime_config.insert(*client_id, new_config.clone());
        Some(new_config)
    }
    pub fn revert_runtime_config(
        &mut self,
        client_id: &ClientId,
        key: Option<SettingKey>,
    ) -> Option<Config> {
        let current = self.get_client_configuration(client_id);
        let mut reverted = current.clone();
        let keys = match key {
            Some(key) => vec![key],
            None => SettingKey::all(),
        };
        let reverts_keybinds = keys.contains(&SettingKey::Keybinds);
        for key in &keys {
            config_settings::copy_setting(&mut reverted, &self.saved_config, *key);
        }
        if let Some(command_line_settings) = self.command_line_settings.get_mut(client_id) {
            for key in &keys {
                if command_line_settings.keys.contains(key) {
                    config_settings::copy_setting(
                        &mut reverted,
                        &command_line_settings.values,
                        *key,
                    );
                    command_line_settings.in_use.insert(*key);
                }
            }
        }
        if reverts_keybinds {
            let command_line_keybinds = self
                .command_line_keybinds
                .get(client_id)
                .cloned()
                .unwrap_or_default();
            reverted.apply_command_line_keybinds(&command_line_keybinds);
        }
        self.replace_runtime_config_if_changed(client_id, current, reverted)
    }
    pub fn unset_runtime_config_setting(
        &mut self,
        client_id: &ClientId,
        key: SettingKey,
    ) -> Option<Config> {
        let current = self.get_client_configuration(client_id);
        let mut unset = current.clone();
        config_settings::unset_setting(&mut unset, key);
        self.forget_command_line_settings(client_id, [key]);
        self.replace_runtime_config_if_changed(client_id, current, unset)
    }
    pub fn set_saved_configuration(&mut self, config: Config) {
        self.saved_config = config;
    }
    pub fn set_client_runtime_configuration(
        &mut self,
        client_id: ClientId,
        mut client_config: Config,
    ) {
        let command_line_keybinds = Options {
            keybinds_preset: client_config.options.keybinds_preset.clone(),
            keybinds_primary: client_config.options.keybinds_primary.clone(),
            keybinds_secondary: client_config.options.keybinds_secondary.clone(),
            keybinds_unlock: client_config.options.keybinds_unlock.clone(),
            ..Options::default()
        };

        self.command_line_keybinds
            .insert(client_id, command_line_keybinds);
        let overrides_preset_mode = client_config.has_command_line_keybinds()
            && client_config.resolve_keybinds_for_startup();
        self.share_keybinds(&mut client_config);
        self.record_command_line_settings(client_id, &client_config, overrides_preset_mode);
        self.base_modes.insert(
            client_id,
            client_config.options.default_mode.unwrap_or_default(),
        );
        self.redact_diagnostics.insert(
            client_id,
            client_config.options.redact_diagnostics.unwrap_or(true),
        );
        self.runtime_config.insert(client_id, client_config);
    }
    fn share_keybinds(&self, config: &mut Config) {
        let known_configs =
            || std::iter::once(&self.saved_config).chain(self.runtime_config.values());
        if known_configs().any(|known| Arc::ptr_eq(&known.keybinds, &config.keybinds)) {
            return;
        }
        if let Some(known) = known_configs().find(|known| known.keybinds == config.keybinds) {
            config.keybinds = known.keybinds.clone();
        }
    }
    pub fn remove_client(&mut self, client_id: &ClientId) {
        self.command_line_keybinds.remove(client_id);
        self.command_line_settings.remove(client_id);
        self.base_modes.remove(client_id);
        self.redact_diagnostics.remove(client_id);
        self.runtime_config.remove(client_id);
    }
    pub fn get_client_keybinds(&self, client_id: &ClientId) -> &Keybinds {
        self.runtime_config
            .get(client_id)
            .map(|c| c.keybinds.as_ref())
            .unwrap_or(self.saved_config.keybinds.as_ref())
    }
    pub fn get_client_default_input_mode(&self, client_id: &ClientId) -> InputMode {
        self.runtime_config
            .get(client_id)
            .or(Some(&self.saved_config))
            .and_then(|c| c.options.default_mode)
            .unwrap_or_default()
    }
    pub fn get_client_configuration(&self, client_id: &ClientId) -> Config {
        self.runtime_config
            .get(client_id)
            .or(Some(&self.saved_config))
            .cloned()
            .unwrap_or_default()
    }
    pub fn reconfigure_runtime_config(
        &mut self,
        client_id: &ClientId,
        stringified_config: String,
    ) -> (Option<Config>, bool) {
        // bool is whether the config changed
        let mut full_reconfigured_config = None;
        let mut config_changed = false;
        let current_client_configuration = self.get_client_configuration(client_id);
        let mut base_config = current_client_configuration.clone();
        if chooses_keybind_preset_or_leaders(&stringified_config) {
            base_config.clear_command_line_keybinds();
        }
        match Config::from_kdl(&stringified_config, Some(base_config)) {
            Ok(mut new_config) => {
                self.share_keybinds(&mut new_config);
                let mut touched_settings =
                    config_settings::settings_set_in_file(&stringified_config);
                touched_settings.extend(config_settings::differing_settings(
                    &current_client_configuration,
                    &new_config,
                ));
                self.forget_command_line_settings(client_id, touched_settings);
                config_changed = current_client_configuration != new_config;
                full_reconfigured_config = Some(new_config.clone());
                self.runtime_config.insert(*client_id, new_config);
            },
            Err(e) => {
                log::error!("Failed to reconfigure runtime config: {}", e);
            },
        }
        (full_reconfigured_config, config_changed)
    }
    pub fn saved_configuration(&self) -> &Config {
        &self.saved_config
    }
    pub fn save_change_to_file(
        &self,
        config_file_path: &Path,
        last_read: Option<&str>,
        base: &Config,
        target: &Config,
        overwrite: bool,
    ) -> SaveOutcome {
        save_config_in_place(
            config_file_path,
            last_read,
            &self.saved_config,
            base,
            target,
            overwrite,
        )
    }
    #[cfg(test)]
    pub fn save_client_config_to_file(
        &self,
        client_id: &ClientId,
        config_file_path: &Path,
        last_read: Option<&str>,
        overwrite: bool,
    ) -> SaveOutcome {
        let runtime = self.client_config_to_save(client_id);
        self.save_change_to_file(
            config_file_path,
            last_read,
            &self.saved_config,
            &runtime,
            overwrite,
        )
    }
    pub fn rebind_keys(
        &mut self,
        client_id: &ClientId,
        keys_to_rebind: Vec<(InputMode, KeyWithModifier, Vec<Action>)>,
        keys_to_unbind: Vec<(InputMode, KeyWithModifier)>,
    ) -> (Option<Config>, bool) {
        let current = self.get_client_configuration(client_id);
        let mut changes = KeybindChanges::default();
        for (input_mode, key_with_modifier) in keys_to_unbind {
            changes.unbind(input_mode, key_with_modifier);
        }
        for (input_mode, key_with_modifier, actions) in keys_to_rebind {
            changes.bind(input_mode, key_with_modifier, actions);
        }
        let mut rebound_config = current.clone();
        rebound_config.keybinds_layers.user.changes.compose(changes);
        rebound_config.resolve_keybinds();
        if rebound_config.keybinds == current.keybinds {
            return (None, false);
        }
        self.share_keybinds(&mut rebound_config);
        self.runtime_config
            .insert(*client_id, rebound_config.clone());
        (Some(rebound_config), true)
    }
}

impl SessionConfiguration {
    pub fn replace_config_blocks(
        &mut self,
        client_id: &ClientId,
        stringified_blocks: &str,
    ) -> (Option<Config>, bool) {
        let current = self.get_client_configuration(client_id);
        let mut replaced = current.clone();
        if let Err(e) = config_blocks::replace_config_blocks(&mut replaced, stringified_blocks) {
            log::error!("Failed to replace config blocks: {}", e);
            return (None, false);
        }
        let touched_settings = config_settings::differing_settings(&current, &replaced);
        self.forget_command_line_settings(client_id, touched_settings);
        match self.replace_runtime_config_if_changed(client_id, current, replaced) {
            Some(new_config) => (Some(new_config), true),
            None => (None, false),
        }
    }
    pub fn reset_keys(
        &mut self,
        client_id: &ClientId,
        keys: Vec<(InputMode, KeyWithModifier)>,
    ) -> (Option<Config>, bool) {
        let current = self.get_client_configuration(client_id);
        let mut reset = current.clone();
        for (mode, key) in keys {
            if let Some(mode_changes) = reset.keybinds_layers.user.changes.modes.get_mut(&mode) {
                mode_changes.bind.remove(&key);
                mode_changes.unbind.remove(&key);
                if mode_changes.is_empty() {
                    reset.keybinds_layers.user.changes.modes.remove(&mode);
                }
            }
        }
        reset.resolve_keybinds();
        match self.replace_runtime_config_if_changed(client_id, current, reset) {
            Some(new_config) => (Some(new_config), true),
            None => (None, false),
        }
    }
    pub fn reset_mousebinds(
        &mut self,
        client_id: &ClientId,
        triggers: Vec<(InputMode, MouseTrigger)>,
    ) -> (Option<Config>, bool) {
        let current = self.get_client_configuration(client_id);
        let mut reset = current.clone();
        for (mode, trigger) in triggers {
            let user_mouse = &mut reset.keybinds_layers.user_mouse;
            if let Some(mode_changes) = user_mouse.modes.get_mut(&mode) {
                mode_changes.bind.remove(&trigger);
                mode_changes.unbind.remove(&trigger);
                if mode_changes.is_empty() {
                    user_mouse.modes.remove(&mode);
                }
            }
        }
        reset.resolve_keybinds();
        match self.replace_runtime_config_if_changed(client_id, current, reset) {
            Some(new_config) => (Some(new_config), true),
            None => (None, false),
        }
    }
}

fn chooses_keybind_preset_or_leaders(stringified_config: &str) -> bool {
    stringified_config
        .parse::<kdl::KdlDocument>()
        .ok()
        .and_then(|document| document.get("keybinds").cloned())
        .map(|keybinds| {
            ["preset", "primary", "secondary", "unlock"]
                .iter()
                .any(|attribute| keybinds.get(*attribute).is_some())
        })
        .unwrap_or(false)
}

#[derive(Debug, Clone, Default)]
pub(crate) struct KeybindsDirWatcher {
    watched_dir: Option<PathBuf>,
    stop: Option<Arc<AtomicBool>>,
}

impl KeybindsDirWatcher {
    pub fn watched_dir(&self) -> Option<&PathBuf> {
        self.watched_dir.as_ref()
    }
    pub fn needs_restart(&self, new_dir: &Option<PathBuf>) -> bool {
        self.watched_dir() != new_dir.as_ref()
    }
    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
    }
    pub fn restart(
        &mut self,
        new_dir: Option<PathBuf>,
        to_plugin: SenderWithContext<PluginInstruction>,
    ) {
        self.stop();
        self.watched_dir = new_dir.clone();
        if let Some(new_dir) = new_dir {
            self.stop = Some(report_changes_in_keybinds_dir(new_dir, to_plugin));
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ConfigFileState {
    pub contents_when_read: Option<String>,
    pub config_dir: Option<PathBuf>,
    pub keybinds_dir_watcher: Option<KeybindsDirWatcher>,
}

pub(crate) struct SessionMetaData {
    runtime_id: String,
    pub senders: ThreadSenders,
    pub default_shell: Option<TerminalAction>,
    pub current_input_modes: HashMap<ClientId, InputMode>,
    pub session_configuration: SessionConfiguration,
    pub key_passthrough_clients: HashMap<ClientId, PaneId>,
    pub popup_clients: HashSet<ClientId>,
    pub modal_popup_clients: HashSet<ClientId>,
    pub sidebar_focus: crate::screen::SharedSidebarFocus,
    pub live_view_captures: crate::pane_mirror::SharedLiveViewCaptures,
    pub terminal_command_submitted: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(test)]
    before_screen_join: Option<Box<dyn FnOnce() + Send + Sync>>,
    screen_thread: Option<thread::JoinHandle<()>>,
    pty_thread: Option<thread::JoinHandle<()>>,
    plugin_thread: Option<thread::JoinHandle<()>>,
    pty_writer_thread: Option<thread::JoinHandle<()>>,
    background_jobs_thread: Option<thread::JoinHandle<()>>,
    worktree_worker: Option<worktree_jobs::WorktreeWorker>,
    config_file_path: Option<PathBuf>,
    config_file: ConfigFileState,
    applied_env: AppliedEnv,
    pub live_sessions: crate::attention::peers::LiveSessions,
}

impl SessionMetaData {
    fn ensure_worktree_worker(&mut self) -> std::io::Result<&worktree_jobs::WorktreeWorker> {
        Ok(match &mut self.worktree_worker {
            Some(worker) => worker,
            empty => empty.insert(worktree_jobs::WorktreeWorker::start()?),
        })
    }

    fn config_snapshot_for(&self, client_id: ClientId) -> ConfigSnapshot {
        self.session_configuration
            .config_snapshot(&client_id, self.config_file_path.as_ref())
    }
    fn sync_pane_env(&mut self, env: &HashMap<String, String>) {
        self.applied_env.sync(env);
    }
    pub fn get_client_keybinds_and_mode(
        &self,
        client_id: &ClientId,
    ) -> Option<(&Keybinds, &InputMode, InputMode)> {
        // (keybinds, current_input_mode,
        // default_input_mode)
        let client_keybinds = self.session_configuration.get_client_keybinds(client_id);
        let default_input_mode = self
            .session_configuration
            .get_client_default_input_mode(client_id);
        match self.current_input_modes.get(client_id) {
            Some(client_input_mode) => {
                Some((client_keybinds, client_input_mode, default_input_mode))
            },
            _ => None,
        }
    }
    pub fn remove_key_passthrough_client(&mut self, client_id: ClientId) {
        self.popup_clients.remove(&client_id);
        self.modal_popup_clients.remove(&client_id);
        if let Ok(mut captures) = self.live_view_captures.lock() {
            captures.forget_client(client_id);
        }
        self.remove_key_passthrough_client_with_notify(client_id, true);
    }
    pub fn remove_key_passthrough_client_with_notify(
        &mut self,
        client_id: ClientId,
        notify_guest: bool,
    ) {
        if let Some(pane_id) = self.key_passthrough_clients.remove(&client_id) {
            let _ = self
                .senders
                .send_to_plugin(PluginInstruction::ClientKeyPassthroughChanged(
                    client_id, false,
                ));
            let pane_still_active = self.key_passthrough_clients.values().any(|p| *p == pane_id);
            if !pane_still_active && notify_guest {
                if let PaneId::Terminal(terminal_id) = pane_id {
                    let frame = tessera_utils::nested_session::encode_frame(
                        &tessera_utils::nested_session::NestedSessionMessage::FocusLost,
                    );
                    let _ = self.senders.send_to_pty_writer(PtyWriteInstruction::Write(
                        frame,
                        terminal_id,
                        None,
                    ));
                }
            }
        }
    }
    pub fn change_mode_for_all_clients(&mut self, input_mode: InputMode) {
        let all_clients: Vec<ClientId> = self.current_input_modes.keys().copied().collect();
        for client_id in all_clients {
            self.current_input_modes.insert(client_id, input_mode);
        }
    }
    pub fn follow_keybinds_dir(&mut self, config: &Config) {
        let Some(watcher) = self.config_file.keybinds_dir_watcher.as_mut() else {
            return;
        };
        let new_dir = config.keybinds_dir();
        if !watcher.needs_restart(&new_dir) {
            return;
        }
        let Some(to_plugin) = self.senders.to_plugin.clone() else {
            return;
        };
        watcher.restart(new_dir.clone(), to_plugin.clone());
        let active_preset_files: Vec<PathBuf> = config
            .active_keybind_preset_file()
            .filter(|_| config.keybinds_layers.active.info.source == KeybindPresetSource::File)
            .into_iter()
            .collect();
        let (presets, preset_errors) =
            list_keybind_presets(new_dir.as_deref(), &active_preset_files);
        let _ = to_plugin.send(PluginInstruction::KeybindPresetListUpdate(
            presets,
            preset_errors,
        ));
    }
    /// Tells the plugin thread the session's `redact_diagnostics` when it
    /// changes: as clients attach, detach and change their own.
    pub fn sync_redaction_policy(&mut self) {
        if let Some(redact) = self.session_configuration.take_redaction_policy_change() {
            let _ = self
                .senders
                .send_to_plugin(PluginInstruction::RedactDiagnostics(redact));
        }
    }
    pub fn propagate_configuration_changes(
        &mut self,
        config_changes: Vec<(ClientId, Config)>,
        config_was_written_to_disk: bool,
    ) {
        if config_was_written_to_disk {
            let saved = &self.session_configuration.saved_config;
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::UpdateDefaultPaneName(
                    None,
                    saved.options.default_pane_name.clone(),
                ));
        }
        let mut new_plugin_config = None;
        let mut converted_keybinds: Vec<(Arc<Keybinds>, SharedKeybinds)> = vec![];
        for (client_id, new_config) in config_changes {
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::UpdateDefaultPaneName(
                    Some(client_id),
                    new_config.options.default_pane_name.clone(),
                ));
            self.follow_keybinds_dir(&new_config);
            self.sync_pane_env(new_config.env.inner());
            let pane_env = self.applied_env.pane_env();
            let base_mode = new_config.options.default_mode.unwrap_or_default();
            let base_mode_changed = self
                .session_configuration
                .take_base_mode_change(client_id, base_mode);
            self.session_configuration.set_client_redact_diagnostics(
                client_id,
                new_config.options.redact_diagnostics.unwrap_or(true),
            );
            if new_plugin_config.is_none() {
                new_plugin_config = Some(new_config.plugins.clone());
            }

            self.default_shell = new_config.options.default_shell.as_ref().map(|shell| {
                TerminalAction::RunCommand(RunCommand {
                    command: shell.clone(),
                    cwd: new_config.options.default_cwd.clone(),
                    use_terminal_title: true,
                    ..Default::default()
                })
            });
            let host_theme_dark = new_config.theme_dark().map(|theme| theme.palette);
            let host_theme_light = new_config.theme_light().map(|theme| theme.palette);
            if new_config.options.theme_dark.is_some() && host_theme_dark.is_none() {
                log::warn!(
                    "theme_dark='{}' not found in themes; auto-theme switch disabled for dark.",
                    new_config.options.theme_dark.as_deref().unwrap_or("?")
                );
            }
            if new_config.options.theme_light.is_some() && host_theme_light.is_none() {
                log::warn!(
                    "theme_light='{}' not found in themes; auto-theme switch disabled for light.",
                    new_config.options.theme_light.as_deref().unwrap_or("?")
                );
            }
            let pane_frame_style = PaneFrameStyle::from_options(&new_config.options);
            let shared_keybinds = match converted_keybinds
                .iter()
                .find(|(keybinds, _)| Arc::ptr_eq(keybinds, &new_config.keybinds))
            {
                Some((_, shared_keybinds)) => shared_keybinds.clone(),
                None => {
                    let shared_keybinds: SharedKeybinds =
                        Arc::new(new_config.keybinds.to_keybinds_vec());
                    converted_keybinds.push((new_config.keybinds.clone(), shared_keybinds.clone()));
                    shared_keybinds
                },
            };
            self.senders
                .send_to_screen(ScreenInstruction::UpdateContextMenuConfig(
                    client_id,
                    new_config.context_menu.clone(),
                ))
                .unwrap();
            self.senders
                .send_to_screen(ScreenInstruction::UpdateMousebinds(
                    client_id,
                    new_config.mousebinds.clone(),
                ))
                .unwrap();
            self.senders
                .send_to_screen(ScreenInstruction::Reconfigure {
                    client_id,
                    settings: Box::new(crate::screen::ScreenSettings {
                        new_keybinds: shared_keybinds.clone(),
                        new_default_mode: new_config
                            .options
                            .default_mode
                            .unwrap_or_else(Default::default),
                        theme: new_config
                            .theme_config(new_config.options.theme.as_ref())
                            .unwrap_or_else(Styling::default),
                        simplified_ui: new_config.options.simplified_ui.unwrap_or(false),
                        default_shell: new_config
                            .options
                            .default_shell
                            .or_else(|| env_value(&pane_env, "SHELL").map(PathBuf::from)),
                        pane_frame_style,
                        window_title_hostname: new_config
                            .options
                            .window_title_hostname
                            .unwrap_or(false),
                        copy_command: new_config.options.copy_command,
                        copy_to_clipboard: new_config.options.copy_clipboard,
                        copy_on_select: new_config.options.copy_on_select.unwrap_or(true),
                        auto_layout: new_config.options.auto_layout.unwrap_or(true),
                        rounded_corners: new_config.ui.pane_frames.rounded_corners,
                        hide_session_name: new_config.ui.pane_frames.hide_session_name,
                        border_style: new_config.ui.pane_frames.resolved_border_style(),
                        floating_border_style: new_config
                            .ui
                            .pane_frames
                            .resolved_floating_border_style(),
                        stacked_resize: new_config.options.stacked_resize.unwrap_or(true),
                        stacked_pane_list: new_config.options.stacked_pane_list.unwrap_or(true),
                        default_editor: new_config.options.scrollback_editor.clone().or_else(
                            || {
                                env_value(&pane_env, "EDITOR")
                                    .or_else(|| env_value(&pane_env, "VISUAL"))
                                    .map(PathBuf::from)
                            },
                        ),
                        advanced_mouse_actions: new_config
                            .options
                            .advanced_mouse_actions
                            .unwrap_or(true),
                        mouse_scroll_resize: new_config.options.mouse_scroll_resize.unwrap_or(true),
                        scroll_mode_sync: new_config.options.scroll_mode_sync.unwrap_or(true),
                        mouse_hover_effects: new_config.options.mouse_hover_effects.unwrap_or(true),
                        mouse_hover_tips: new_config.options.mouse_hover_tips.unwrap_or(true),
                        visual_bell: new_config.options.visual_bell.unwrap_or(true),
                        focus_follows_mouse: new_config
                            .options
                            .focus_follows_mouse
                            .unwrap_or(false),
                        mouse_click_through: new_config
                            .options
                            .mouse_click_through
                            .unwrap_or(false),
                        osc133_command_selection: new_config
                            .options
                            .osc133_command_selection
                            .unwrap_or(true),
                        word_separators: new_config
                            .options
                            .word_separators
                            .clone()
                            .unwrap_or_else(|| DEFAULT_WORD_SEPARATORS.to_owned()),
                        host_notification_protocol: new_config
                            .options
                            .host_notification_protocol
                            .unwrap_or_default(),
                        nested_session_handling: new_config
                            .options
                            .nested_session_handling
                            .unwrap_or_default(),
                        dangerously_enable_paste_buffer_read: new_config
                            .options
                            .dangerously_enable_paste_buffer_read
                            .unwrap_or(false),
                    }),
                    host_theme_dark: (host_theme_dark).map(Box::new),
                    host_theme_light: (host_theme_light).map(Box::new),
                    explicit_theme_hue: new_config.options.explicit_theme_hue,
                    context_menu_enabled: new_config.options.context_menu_enabled.unwrap_or(true),
                })
                .unwrap();
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::SetSwapLayoutNotification(
                    new_config.options.swap_layout_notification.unwrap_or(true),
                ));
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::SetGraphemeClusters(
                    new_config.options.grapheme_clusters.unwrap_or(true),
                ));
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::SetMirrorResizesSourcePane(
                    new_config
                        .options
                        .mirror_resizes_source_pane
                        .unwrap_or(true),
                ));
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::SetLiveViewReleaseKey(
                    new_config.options.live_view_release_key.clone(),
                ));
            let _ = self.senders.send_to_screen(ScreenInstruction::SetOnQuit(
                new_config.options.on_quit.unwrap_or_default(),
            ));
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::SetHiddenBarsNotification(
                    new_config.options.hidden_bars_notification.unwrap_or(true),
                ));
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::SetModeHintsWhenBarsHidden(
                    new_config
                        .options
                        .mode_hints_when_bars_hidden
                        .unwrap_or(true),
                ));
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::SetAttentionConfig(
                    new_config.attention.clone(),
                ));
            let _ = self
                .senders
                .send_to_background_jobs(BackgroundJob::SessionSuggestions(
                    SessionSuggestionsJob::Configure {
                        config: new_config.session_suggestions.clone(),
                        startup_card: new_config.attention.startup_card(),
                        session_indicator: new_config.options.session_indicator.unwrap_or(true),
                    },
                ));
            if base_mode_changed {
                self.current_input_modes.insert(client_id, base_mode);
                self.senders
                    .send_to_screen(ScreenInstruction::ChangeMode(
                        base_mode,
                        Some(base_mode),
                        client_id,
                        None,
                    ))
                    .unwrap();
            }
            self.senders
                .send_to_plugin(PluginInstruction::Reconfigure {
                    client_id,
                    keybinds: Some(shared_keybinds),
                    default_mode: new_config.options.default_mode,
                    default_shell: self.default_shell.clone(),
                    layout_dir: new_config.options.layout_dir,
                    was_written_to_disk: config_was_written_to_disk,
                })
                .unwrap();
            self.senders
                .send_to_pty(PtyInstruction::Reconfigure {
                    client_id,
                    default_editor: new_config.options.scrollback_editor,
                    post_command_discovery_hook: new_config.options.post_command_discovery_hook,
                    pane_env: pane_env.clone(),
                })
                .unwrap();
        }

        self.sync_redaction_policy();

        // Detect and notify plugins of configuration changes
        if config_was_written_to_disk {
            if let Some(new_plugins) = new_plugin_config {
                self.senders
                    .send_to_plugin(PluginInstruction::DetectPluginConfigChanges(new_plugins))
                    .unwrap();
            }
        }
    }
}

impl Drop for SessionMetaData {
    fn drop(&mut self) {
        if let Some(worker) = self.worktree_worker.take() {
            worker.shutdown();
        }
        if let Some(watcher) = self.config_file.keybinds_dir_watcher.as_mut() {
            watcher.stop();
        }
        let _ = self
            .senders
            .send_to_screen(ScreenInstruction::SessionEnding);
        let _ = self.senders.send_to_pty(PtyInstruction::Exit);
        let _ = self.senders.send_to_screen(ScreenInstruction::Exit);
        // Screen and PTY may still publish during shutdown. Their consumers
        // must stay alive until both workers have returned.
        #[cfg(test)]
        if let Some(before_screen_join) = self.before_screen_join.take() {
            before_screen_join();
        }
        // Screen owns the bounded input receivers: dropping them first also
        // releases producers blocked on their final screen messages.
        if let Some(screen_thread) = self.screen_thread.take() {
            let _ = screen_thread.join();
        }
        if let Some(pty_thread) = self.pty_thread.take() {
            let _ = pty_thread.join();
        }
        let _ = self.senders.send_to_plugin(PluginInstruction::Exit);
        if let Some(plugin_thread) = self.plugin_thread.take() {
            let _ = plugin_thread.join();
        }
        // Plugin cleanup can still enqueue writes and background work.
        let _ = self.senders.send_to_pty_writer(PtyWriteInstruction::Exit);
        if let Some(pty_writer_thread) = self.pty_writer_thread.take() {
            let _ = pty_writer_thread.join();
        }
        let _ = self.senders.send_to_background_jobs(BackgroundJob::Exit);
        if let Some(background_jobs_thread) = self.background_jobs_thread.take() {
            let _ = background_jobs_thread.join();
        }
    }
}

/// Remove a client from session state and synthesize empty
/// `ForwardedReplyFromHost` instructions for any host-query forwards
/// that had been dispatched to it. Without this, a client that goes
/// away while holding an in-flight forward leaves `Screen`'s
/// `forward_in_flight` flag stuck — the flag is only released by
/// replies, and no reply will ever come.
fn remove_client_and_flush_forwards(
    client_id: ClientId,
    os_input: &mut Box<dyn ServerOsApi>,
    session_state: &Arc<RwLock<SessionState>>,
    session_data: &Arc<RwLock<Option<SessionMetaData>>>,
) {
    let _ = os_input.remove_client(client_id);
    let stuck_tokens = session_state.write().unwrap().remove_client(client_id);
    if stuck_tokens.is_empty() {
        return;
    }
    if let Some(session) = session_data.read().unwrap().as_ref() {
        for token in stuck_tokens {
            let _ = session
                .senders
                .send_to_screen(ScreenInstruction::ForwardedReplyFromHost {
                    token,
                    reply_bytes: Vec::new(),
                });
        }
    }
}

macro_rules! remove_client {
    ($client_id:expr, $os_input:expr, $session_state:expr, $session_data:expr) => {
        $crate::remove_client_and_flush_forwards(
            $client_id,
            &mut $os_input,
            &$session_state,
            &$session_data,
        );
    };
}

macro_rules! send_to_client {
    ($client_id:expr, $os_input:expr, $msg:expr, $session_state:expr, $session_data:expr) => {
        let send_to_client_res = $os_input.send_to_client($client_id, $msg);
        if let Err(e) = send_to_client_res {
            // Try to recover the message
            let context = match e.downcast_ref::<TesseraError>() {
                Some(TesseraError::ClientTooSlow { .. }) => {
                    format!(
                        "client {} is processing server messages too slow",
                        $client_id
                    )
                },
                _ => {
                    format!("failed to route server message to client {}", $client_id)
                },
            };
            // Log it so it isn't lost
            Err::<(), _>(e).context(context).non_fatal();
            // failed to send to client, remove it
            remove_client!($client_id, $os_input, $session_state, $session_data);
        }
    };
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionState {
    clients: HashMap<ClientId, Option<Size>>,
    exact_session_switch_clients: HashSet<ClientId>,
    pipes: HashMap<String, ClientId>,     // String => pipe_id
    watchers: HashMap<ClientId, ()>,      // read-only observers
    last_active_client: Option<ClientId>, // last client that sent a Key message
    /// Host-query forward tokens that have been dispatched to a
    /// specific client and are waiting for a reply. Used to clean up
    /// when that client disconnects (or when there's no client to
    /// dispatch to in the first place) — each stuck token gets an
    /// empty synthetic reply so `Screen`'s `forward_in_flight` slot
    /// releases and the queued forwards keep moving.
    forwards_in_flight: HashMap<u32, ClientId>,
    next_client_id: ClientId,
}

impl SessionState {
    fn permits_session_switch(&self, target: &ConnectToSession, client_id: ClientId) -> bool {
        (target.session_id.is_none() && target.endpoint_stamp.is_none())
            || self.exact_session_switch_clients.contains(&client_id)
    }

    fn has_interactive_client(&self, client_id: ClientId) -> bool {
        self.clients.get(&client_id).is_some_and(Option::is_some)
            && !self.pipes.values().any(|id| *id == client_id)
    }

    pub fn attached_client_count(&self) -> usize {
        let pipe_ids: HashSet<ClientId> = self.pipes.values().copied().collect();
        self.clients
            .iter()
            .filter(|(client_id, data)| data.is_some() && !pipe_ids.contains(client_id))
            .count()
    }
    pub fn other_clients_are_attached(&self, client_id: ClientId) -> bool {
        let pipe_ids: HashSet<ClientId> = self.pipes.values().copied().collect();
        self.clients
            .iter()
            .any(|(id, data)| *id != client_id && data.is_some() && !pipe_ids.contains(id))
            || !self.watchers.is_empty()
    }
    pub fn new() -> Self {
        SessionState {
            clients: HashMap::new(),
            exact_session_switch_clients: HashSet::new(),
            pipes: HashMap::new(),
            watchers: HashMap::new(),
            last_active_client: None,
            forwards_in_flight: HashMap::new(),
            next_client_id: 1,
        }
    }
    pub fn new_client(&mut self) -> ClientId {
        let client_id = match self.next_client_id.checked_add(1) {
            Some(following_client_id) => {
                let client_id = self.next_client_id;
                self.next_client_id = following_client_id;
                client_id
            },
            None => self.lowest_unused_client_id(),
        };
        self.clients.insert(client_id, None);
        client_id
    }
    fn lowest_unused_client_id(&self) -> ClientId {
        let taken: HashSet<ClientId> = self
            .clients
            .keys()
            .copied()
            .chain(self.watchers.keys().copied())
            .collect();
        let mut client_id = 1;
        while taken.contains(&client_id) {
            client_id += 1;
        }
        client_id
    }
    pub fn associate_pipe_with_client(&mut self, pipe_id: String, client_id: ClientId) {
        self.pipes.insert(pipe_id, client_id);
    }
    /// Remove a client and return any host-query tokens that had
    /// been dispatched to this client and were still awaiting a
    /// reply. Callers must synthesize an empty reply for each token
    /// (via `ScreenInstruction::ForwardedReplyFromHost`) so
    /// `Screen`'s in-flight slot releases and any queued forwards
    /// can proceed.
    pub fn remove_client(&mut self, client_id: ClientId) -> Vec<u32> {
        self.clients.remove(&client_id);
        self.exact_session_switch_clients.remove(&client_id);
        self.pipes.retain(|_p_id, c_id| c_id != &client_id);
        self.clear_last_active_client(client_id);
        let stuck: Vec<u32> = self
            .forwards_in_flight
            .iter()
            .filter_map(|(token, owner)| (*owner == client_id).then_some(*token))
            .collect();
        for token in &stuck {
            self.forwards_in_flight.remove(token);
        }
        stuck
    }
    pub fn set_client_size(&mut self, client_id: ClientId, size: Size) {
        if let Some(s) = self.clients.entry(client_id).or_default().as_mut() {
            *s = size;
        };
    }
    pub fn set_client_data(&mut self, client_id: ClientId, size: Size) {
        self.clients.insert(client_id, Some(size));
    }
    pub fn client_ids(&self) -> Vec<ClientId> {
        self.clients.keys().copied().collect()
    }
    fn input_unblock_clients(&self) -> Vec<ClientId> {
        // One-shot clients receive a reply from their own route thread after
        // the action completes. An unrelated unblock would look like success.
        self.clients
            .iter()
            .filter_map(|(&id, size)| size.is_some().then_some(id))
            .collect()
    }
    pub fn watcher_client_ids(&self) -> Vec<ClientId> {
        self.watchers.keys().copied().collect()
    }
    pub fn get_pipe(&self, pipe_name: &str) -> Option<ClientId> {
        self.pipes.get(pipe_name).copied()
    }
    pub fn active_clients_are_connected(&self) -> bool {
        let ids_of_pipe_clients: HashSet<ClientId> = self.pipes.values().copied().collect();
        let mut active_clients_connected = false;
        for client_id in self.clients.keys() {
            if ids_of_pipe_clients.contains(client_id) {
                continue;
            }
            active_clients_connected = true;
        }
        active_clients_connected
    }
    pub fn convert_client_to_watcher(&mut self, client_id: ClientId) {
        self.clients.remove(&client_id);
        self.exact_session_switch_clients.remove(&client_id);
        self.watchers.insert(client_id, ());
    }
    pub fn is_watcher(&self, client_id: &ClientId) -> bool {
        self.watchers.contains_key(client_id)
    }
    pub fn remove_watcher(&mut self, client_id: ClientId) {
        self.watchers.remove(&client_id);
    }
    pub fn set_last_active_client(&mut self, client_id: ClientId) {
        self.last_active_client = Some(client_id);
    }
    pub fn get_last_active_client(&self) -> Option<ClientId> {
        self.last_active_client
    }
    pub fn clear_last_active_client(&mut self, client_id: ClientId) {
        if self.last_active_client == Some(client_id) {
            self.last_active_client = None;
        }
    }
    pub fn mark_forward_in_flight(&mut self, token: u32, client_id: ClientId) {
        self.forwards_in_flight.insert(token, client_id);
    }
    pub fn clear_forward_in_flight(&mut self, token: u32) {
        self.forwards_in_flight.remove(&token);
    }
    /// Client to route a host-query forward to. Prefers whichever
    /// client most recently interacted with the session; falls back
    /// to any currently-connected non-watcher client. Returns `None`
    /// only when no regular client is connected.
    pub fn pick_forward_target(&self) -> Option<ClientId> {
        if let Some(candidate) = self.last_active_client {
            if self.clients.contains_key(&candidate) {
                return Some(candidate);
            }
        }
        self.clients.keys().copied().next()
    }
}

#[cfg(test)]
#[test]
fn a_legacy_client_may_switch_by_name_but_cannot_receive_an_exact_switch() {
    let mut state = SessionState::new();
    let legacy = state.new_client();
    let by_name = ConnectToSession {
        name: Some("workspace".into()),
        ..Default::default()
    };
    let exact = ConnectToSession {
        session_id: Some("0123456789ab".into()),
        endpoint_stamp: Some("original-endpoint".into()),
        ..by_name.clone()
    };

    assert!(state.permits_session_switch(&by_name, legacy));
    assert!(!state.permits_session_switch(&exact, legacy));

    let modern = state.new_client();
    state.exact_session_switch_clients.insert(modern);
    assert!(state.permits_session_switch(&exact, modern));
    assert!(!state.permits_session_switch(&exact, legacy));
    state.remove_client(modern);
    assert!(!state.permits_session_switch(&exact, modern));
}

#[derive(Debug, Clone, Default)]
pub(crate) struct AppliedEnv {
    config: HashMap<String, String>,
    original_values: HashMap<String, Option<String>>,
}

impl AppliedEnv {
    fn at_startup(env: &HashMap<String, String>) -> Self {
        let values_before_config = tessera_utils::envs::take_env_values_before_config();
        Self::at_startup_with(env, values_before_config)
    }
    fn at_startup_with(
        env: &HashMap<String, String>,
        values_before_config: HashMap<String, Option<String>>,
    ) -> Self {
        let original_values = env
            .iter()
            .map(|(name, value)| {
                let original = match values_before_config.get(name) {
                    Some(before) => before.clone(),
                    None => std::env::var(name).ok().filter(|current| current != value),
                };
                (name.clone(), original)
            })
            .collect();
        AppliedEnv {
            config: env.clone(),
            original_values,
        }
    }
    fn sync(&mut self, wanted: &HashMap<String, String>) {
        self.config = wanted.clone();
    }
    pub(crate) fn pane_env(&self) -> PaneEnv {
        let mut pane_env: PaneEnv = self
            .original_values
            .iter()
            .filter(|(name, _)| !self.config.contains_key(*name))
            .map(|(name, original)| (name.clone(), original.clone()))
            .collect();
        for (name, value) in &self.config {
            pane_env.insert(name.clone(), Some(value.clone()));
        }
        pane_env
    }
}

#[cfg(test)]
#[path = "unit/golden.rs"]
pub(crate) mod golden;

#[cfg(test)]
mod env_sync_tests {
    use super::*;

    fn wanted(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn config_env_changes_reach_new_panes_without_touching_the_server_environment() {
        let name = "TESSERA_SESSION_12_ENV_PANE_TEST";
        let inherited = "TESSERA_SESSION_12_ENV_PANE_INHERITED";
        std::env::remove_var(name);
        std::env::set_var(inherited, "from the shell");
        let mut applied = AppliedEnv::default();
        applied.sync(&wanted(&[(name, "first"), (inherited, "from the config")]));
        assert_eq!(
            applied.pane_env().get(inherited),
            Some(&Some("from the config".to_owned()))
        );
        assert!(std::env::var(name).is_err());
        assert_eq!(std::env::var(inherited).unwrap(), "from the shell");
        assert_eq!(
            applied.pane_env().get(name),
            Some(&Some("first".to_owned()))
        );
        applied.sync(&wanted(&[(name, "second")]));
        assert_eq!(
            applied.pane_env().get(name),
            Some(&Some("second".to_owned()))
        );
        applied.sync(&HashMap::new());
        assert_eq!(applied.pane_env().get(name), None);
        assert_eq!(applied.pane_env().get(inherited), None);
        assert!(std::env::var(name).is_err());
        assert_eq!(std::env::var(inherited).unwrap(), "from the shell");
        std::env::remove_var(inherited);
    }

    #[test]
    fn a_variable_set_at_startup_gets_its_earlier_value_in_new_panes_when_removed() {
        let set_by_the_config = "TESSERA_SESSION_12_ENV_STARTUP_CONFIG";
        let set_before = "TESSERA_SESSION_12_ENV_STARTUP_BEFORE";
        let startup_env = wanted(&[
            (set_by_the_config, "config value"),
            (set_before, "config value"),
        ]);
        let mut values_before_config = HashMap::new();
        values_before_config.insert(set_by_the_config.to_owned(), None);
        values_before_config.insert(set_before.to_owned(), Some("earlier value".to_owned()));
        let mut applied = AppliedEnv::at_startup_with(&startup_env, values_before_config);
        assert_eq!(
            applied.pane_env().get(set_before),
            Some(&Some("config value".to_owned()))
        );
        applied.sync(&HashMap::new());
        let pane_env = applied.pane_env();
        assert_eq!(pane_env.get(set_by_the_config), Some(&None));
        assert_eq!(
            pane_env.get(set_before),
            Some(&Some("earlier value".to_owned()))
        );
        applied.sync(&wanted(&[(set_before, "again")]));
        assert_eq!(
            applied.pane_env().get(set_before),
            Some(&Some("again".to_owned()))
        );
    }

    #[test]
    fn a_startup_variable_without_an_earlier_value_is_unset_in_new_panes_when_removed() {
        let name = "TESSERA_SESSION_12_ENV_STARTUP_NEW";
        let mut applied = AppliedEnv::at_startup_with(&wanted(&[(name, "new")]), HashMap::new());
        applied.sync(&HashMap::new());
        assert_eq!(applied.pane_env().get(name), Some(&None));
    }
}

#[cfg(test)]
mod session_state_tests {
    use super::*;

    fn with_client(id: ClientId) -> SessionState {
        let mut s = SessionState::new();
        s.clients.insert(id, None);
        s
    }

    #[test]
    fn input_unblock_is_broadcast_only_to_attached_terminals() {
        let mut session = SessionState::new();
        let interactive = session.new_client();
        let management = session.new_client();
        session.set_client_data(interactive, Size { rows: 24, cols: 80 });
        assert!(
            session.client_ids().contains(&management),
            "the request is connected"
        );
        assert_eq!(session.input_unblock_clients(), vec![interactive]);
    }

    #[test]
    fn pick_forward_target_prefers_last_active_when_still_connected() {
        let mut s = SessionState::new();
        s.clients.insert(1, None);
        s.clients.insert(2, None);
        s.set_last_active_client(2);
        assert_eq!(s.pick_forward_target(), Some(2));
    }

    #[test]
    fn pick_forward_target_falls_back_when_last_active_disconnected() {
        let mut s = SessionState::new();
        s.clients.insert(1, None);
        s.clients.insert(2, None);
        // Client 3 was last active but has since disconnected — not in
        // `clients` map anymore. Must fall through to any connected
        // client rather than returning None.
        s.last_active_client = Some(3);
        let picked = s
            .pick_forward_target()
            .expect("some client still connected");
        assert!(picked == 1 || picked == 2);
    }

    #[test]
    fn session_configuration_remove_client_drops_runtime_config() {
        let mut session_configuration = SessionConfiguration::default();
        session_configuration.set_client_runtime_configuration(1, Config::default());
        session_configuration.set_client_runtime_configuration(2, Config::default());
        session_configuration.remove_client(&1);
        assert!(!session_configuration.runtime_config.contains_key(&1));
        assert!(session_configuration.runtime_config.contains_key(&2));
    }

    #[test]
    fn session_configuration_shares_keybinds_until_a_client_changes_them() {
        use tessera_utils::data::BareKey;
        let config = Config::from_default_assets().unwrap();
        assert!(Arc::ptr_eq(&config.keybinds, &config.clone().keybinds));
        let mut session_configuration = SessionConfiguration::default();
        session_configuration.set_saved_configuration(config.clone());
        session_configuration.set_client_runtime_configuration(1, config.clone());
        session_configuration.set_client_runtime_configuration(2, config.clone());
        let keybinds_of = |session_configuration: &SessionConfiguration, client_id: ClientId| {
            session_configuration.runtime_config[&client_id]
                .keybinds
                .clone()
        };
        let saved_keybinds = session_configuration.saved_config.keybinds.clone();
        assert!(Arc::ptr_eq(
            &keybinds_of(&session_configuration, 1),
            &saved_keybinds
        ));
        assert!(Arc::ptr_eq(
            &keybinds_of(&session_configuration, 2),
            &saved_keybinds
        ));

        let (_, changed) =
            session_configuration.reconfigure_runtime_config(&1, "simplified_ui true".to_owned());
        assert!(changed);
        assert!(Arc::ptr_eq(
            &keybinds_of(&session_configuration, 1),
            &saved_keybinds
        ));

        let client_2_keybinds_before = (*keybinds_of(&session_configuration, 2)).clone();
        let new_binding = r#"
            keybinds {
                normal {
                    bind "Alt F1" { NewPane; }
                }
            }
        "#;
        let (_, changed) =
            session_configuration.reconfigure_runtime_config(&1, new_binding.to_owned());
        assert!(changed);
        assert!(!Arc::ptr_eq(
            &keybinds_of(&session_configuration, 1),
            &saved_keybinds
        ));
        assert!(Arc::ptr_eq(
            &keybinds_of(&session_configuration, 2),
            &saved_keybinds
        ));
        assert_eq!(
            *keybinds_of(&session_configuration, 2),
            client_2_keybinds_before
        );
        assert_ne!(
            session_configuration.get_client_keybinds(&1),
            session_configuration.get_client_keybinds(&2)
        );
        let alt_f1 = KeyWithModifier::new(BareKey::F(1)).with_alt_modifier();
        assert!(session_configuration
            .get_client_keybinds(&1)
            .get_actions_for_key_in_mode(&InputMode::Normal, &alt_f1)
            .is_some());
        assert_eq!(
            session_configuration
                .get_client_keybinds(&2)
                .get_actions_for_key_in_mode(&InputMode::Normal, &alt_f1),
            config
                .keybinds
                .get_actions_for_key_in_mode(&InputMode::Normal, &alt_f1)
        );

        let (_, changed) =
            session_configuration.reconfigure_runtime_config(&2, new_binding.to_owned());
        assert!(changed);
        assert!(Arc::ptr_eq(
            &keybinds_of(&session_configuration, 1),
            &keybinds_of(&session_configuration, 2)
        ));

        let (_, changed) = session_configuration.rebind_keys(
            &2,
            vec![],
            vec![(InputMode::Normal, alt_f1.clone())],
        );
        assert!(changed);
        assert!(!Arc::ptr_eq(
            &keybinds_of(&session_configuration, 1),
            &keybinds_of(&session_configuration, 2)
        ));
        assert!(session_configuration
            .get_client_keybinds(&1)
            .get_actions_for_key_in_mode(&InputMode::Normal, &alt_f1)
            .is_some());

        let file_binding = r#"
            keybinds {
                normal {
                    bind "Alt F2" { NewTab; }
                }
            }
        "#;
        let new_saved_config = Config::from_kdl(file_binding, Some(config.clone())).unwrap();
        let (config_changes, dropped_changes) =
            session_configuration.change_saved_config(new_saved_config);
        assert!(config_changes.iter().any(|(client_id, _)| *client_id == 1));
        assert!(dropped_changes
            .iter()
            .all(|(_, dropped)| dropped == &vec![SettingKey::Keybinds]));
        let saved_keybinds = session_configuration.saved_config.keybinds.clone();
        assert!(Arc::ptr_eq(
            &keybinds_of(&session_configuration, 1),
            &saved_keybinds
        ));
        assert!(Arc::ptr_eq(
            &keybinds_of(&session_configuration, 2),
            &saved_keybinds
        ));
    }

    fn session_configuration_with_one_client(file_contents: &str) -> SessionConfiguration {
        let saved_config =
            Config::from_kdl(file_contents, Some(Config::from_default_assets().unwrap())).unwrap();
        session_configuration_for_saved_config(saved_config)
    }

    fn session_configuration_for_saved_config(saved_config: Config) -> SessionConfiguration {
        let mut session_configuration = SessionConfiguration::default();
        session_configuration.set_saved_configuration(saved_config.clone());
        session_configuration.set_client_runtime_configuration(1, saved_config);
        session_configuration
    }

    fn session_configuration_with_custom_preset(
        dir: &std::path::Path,
        file_contents: &str,
    ) -> SessionConfiguration {
        let keybinds_dir = dir.join("keybinds");
        std::fs::create_dir(&keybinds_dir).unwrap();
        std::fs::write(
            keybinds_dir.join("custom-locked.kdl"),
            include_str!("../../tessera-utils/src/test-fixtures/keybind-presets/custom-locked.kdl"),
        )
        .unwrap();
        let mut defaults = Config::from_default_assets().unwrap();
        defaults.keybinds_layers.config_dir = Some(dir.to_path_buf());
        let saved_config = Config::from_kdl(file_contents, Some(defaults)).unwrap();
        session_configuration_for_saved_config(saved_config)
    }

    fn current_value(
        session_configuration: &SessionConfiguration,
        key: SettingKey,
    ) -> Option<String> {
        config_settings::setting_value(&session_configuration.get_client_configuration(&1), key)
    }

    #[test]
    fn reading_config_reports_saved_and_current_values_and_what_the_file_sets() {
        let file_contents =
            "mouse_mode false\nui {\n    pane_frames {\n        rounded_corners true\n    }\n}\n";
        let config_dir = tempfile::tempdir().unwrap();
        let config_file_path = config_dir.path().join("config.kdl");
        std::fs::write(&config_file_path, file_contents).unwrap();
        let mut session_configuration = session_configuration_with_one_client(file_contents);
        session_configuration.reconfigure_runtime_config(&1, "simplified_ui true".to_owned());
        session_configuration.reconfigure_runtime_config(&1, "mouse_mode true".to_owned());

        let snapshot = session_configuration.config_snapshot(&1, Some(&config_file_path));

        let simplified_ui = snapshot.setting(SettingKey::SimplifiedUi).unwrap();
        assert_eq!(simplified_ui.saved_value, None);
        assert_eq!(simplified_ui.current_value, Some("true".to_owned()));
        assert!(!simplified_ui.set_in_file);
        assert!(simplified_ui.is_unsaved());
        let mouse_mode = snapshot.setting(SettingKey::MouseMode).unwrap();
        assert_eq!(mouse_mode.saved_value, Some("false".to_owned()));
        assert_eq!(mouse_mode.current_value, Some("true".to_owned()));
        assert!(mouse_mode.set_in_file);
        let rounded_corners = snapshot.setting(SettingKey::FrameRoundedCorners).unwrap();
        assert!(rounded_corners.set_in_file);
        assert!(!rounded_corners.is_unsaved());
        assert!(!snapshot.setting(SettingKey::Keybinds).unwrap().is_unsaved());
        assert_eq!(
            snapshot.pending_restart_settings,
            vec![SettingKey::MouseMode]
        );
        assert_eq!(snapshot.unsaved_count(), 2);
        assert_eq!(
            snapshot.config_file_path,
            Some(config_file_path.display().to_string())
        );
        assert_eq!(
            snapshot.backup_file_path,
            Some(
                config_dir
                    .path()
                    .join("config.kdl.bak")
                    .display()
                    .to_string()
            )
        );
        assert!(snapshot
            .blocks
            .plugin_aliases
            .iter()
            .any(|alias| alias.name == "configuration"));
        assert!(snapshot
            .plugin_aliases
            .iter()
            .any(|alias| alias.starts_with("configuration")));
    }

    #[test]
    fn reverting_one_setting_restores_its_saved_value_and_keeps_other_changes() {
        let mut session_configuration = session_configuration_with_one_client("mouse_mode false");
        session_configuration.reconfigure_runtime_config(&1, "mouse_mode true".to_owned());
        session_configuration.reconfigure_runtime_config(&1, "simplified_ui true".to_owned());

        let reverted = session_configuration.revert_runtime_config(&1, Some(SettingKey::MouseMode));

        assert!(reverted.is_some());
        assert_eq!(
            current_value(&session_configuration, SettingKey::MouseMode),
            Some("false".to_owned())
        );
        assert_eq!(
            current_value(&session_configuration, SettingKey::SimplifiedUi),
            Some("true".to_owned())
        );
        assert!(session_configuration
            .revert_runtime_config(&1, Some(SettingKey::MouseMode))
            .is_none());
    }

    #[test]
    fn reverting_all_settings_restores_the_saved_config_including_unset_values() {
        let mut session_configuration = session_configuration_with_one_client("mouse_mode false");
        session_configuration.reconfigure_runtime_config(&1, "mouse_mode true".to_owned());
        session_configuration.reconfigure_runtime_config(&1, "theme \"dracula\"".to_owned());
        session_configuration.reconfigure_runtime_config(
            &1,
            "keybinds {\n normal {\n bind \"Alt F1\" { NewPane; }\n }\n}".to_owned(),
        );

        let reverted = session_configuration.revert_runtime_config(&1, None);

        assert!(reverted.is_some());
        let snapshot = session_configuration.config_snapshot(&1, None);
        assert_eq!(snapshot.unsaved_count(), 0);
        assert_eq!(
            current_value(&session_configuration, SettingKey::Theme),
            None
        );
        assert_eq!(
            session_configuration.get_client_keybinds(&1),
            session_configuration.saved_config.keybinds.as_ref()
        );
    }

    #[test]
    fn unsetting_a_setting_removes_it_from_the_runtime_config() {
        let mut session_configuration =
            session_configuration_with_one_client("explicit_theme_hue \"dark\"");
        let unset =
            session_configuration.unset_runtime_config_setting(&1, SettingKey::ExplicitThemeHue);
        assert!(unset.is_some());
        assert_eq!(
            current_value(&session_configuration, SettingKey::ExplicitThemeHue),
            None
        );
        let snapshot = session_configuration.config_snapshot(&1, None);
        assert!(snapshot
            .setting(SettingKey::ExplicitThemeHue)
            .unwrap()
            .is_unsaved());
    }

    #[test]
    fn unsaved_changes_are_applied_again_on_top_of_a_changed_file() {
        let mut session_configuration = session_configuration_with_one_client("mouse_mode false");
        session_configuration.reconfigure_runtime_config(&1, "simplified_ui true".to_owned());
        let new_saved_config = Config::from_kdl(
            "mouse_mode false\nscroll_buffer_size 5000",
            Some(Config::from_default_assets().unwrap()),
        )
        .unwrap();

        let (config_changes, dropped_changes) =
            session_configuration.change_saved_config(new_saved_config);

        assert_eq!(config_changes.len(), 1);
        assert!(dropped_changes.is_empty());
        assert_eq!(
            current_value(&session_configuration, SettingKey::SimplifiedUi),
            Some("true".to_owned())
        );
        assert_eq!(
            current_value(&session_configuration, SettingKey::ScrollBufferSize),
            Some("5000".to_owned())
        );
        let snapshot = session_configuration.config_snapshot(&1, None);
        assert_eq!(snapshot.unsaved_count(), 1);
    }

    #[test]
    fn the_file_wins_when_it_changes_a_setting_with_an_unsaved_change_and_the_change_is_reported() {
        let mut session_configuration = session_configuration_with_one_client("mouse_mode false");
        session_configuration
            .set_client_runtime_configuration(2, session_configuration.saved_config.clone());
        session_configuration.reconfigure_runtime_config(&1, "mouse_mode true".to_owned());
        session_configuration.reconfigure_runtime_config(&1, "simplified_ui true".to_owned());
        session_configuration.reconfigure_runtime_config(&2, "pane_frames false".to_owned());
        let new_saved_config = Config::from_kdl(
            "mouse_mode false\nsimplified_ui true\npane_frames true",
            Some(Config::from_default_assets().unwrap()),
        )
        .unwrap();

        let (_config_changes, dropped_changes) =
            session_configuration.change_saved_config(new_saved_config);

        assert_eq!(
            current_value(&session_configuration, SettingKey::MouseMode),
            Some("true".to_owned())
        );
        assert_eq!(
            current_value(&session_configuration, SettingKey::SimplifiedUi),
            Some("true".to_owned())
        );
        assert_eq!(
            config_settings::setting_value(
                &session_configuration.get_client_configuration(&2),
                SettingKey::PaneFrames
            ),
            Some("true".to_owned())
        );
        assert_eq!(dropped_changes, vec![(2, vec![SettingKey::PaneFrames])]);
    }

    fn locked_mode_action(
        session_configuration: &SessionConfiguration,
        key: &str,
    ) -> Option<Vec<Action>> {
        session_configuration
            .get_client_keybinds(&1)
            .get_actions_for_key_in_mode(&InputMode::Locked, &key.parse().unwrap())
            .cloned()
    }

    #[test]
    fn reconfiguring_with_a_new_preset_resolves_the_keybindings_again() {
        let config_dir = tempfile::tempdir().unwrap();
        let mut session_configuration = session_configuration_with_custom_preset(
            config_dir.path(),
            "keybinds {\n normal {\n bind \"Alt F1\" { NewTab; }\n }\n}",
        );
        assert_eq!(locked_mode_action(&session_configuration, "Alt n"), None);

        let (new_config, changed) = session_configuration
            .reconfigure_runtime_config(&1, "keybinds preset=\"custom-locked\"".to_owned());

        assert!(changed);
        let new_config = new_config.unwrap();
        assert_eq!(new_config.options.default_mode, Some(InputMode::Locked));
        assert!(locked_mode_action(&session_configuration, "Alt n").is_some());
        assert_eq!(
            locked_mode_action(&session_configuration, "Ctrl g"),
            Some(vec![Action::SwitchToMode {
                input_mode: InputMode::Normal
            }])
        );
        assert!(session_configuration
            .get_client_keybinds(&1)
            .get_actions_for_key_in_mode(&InputMode::Normal, &"Alt F1".parse().unwrap())
            .is_some());
        let snapshot = session_configuration.config_snapshot(&1, None);
        assert!(snapshot.setting(SettingKey::Keybinds).unwrap().is_unsaved());
        assert_eq!(snapshot.keybinds.preset.as_deref(), Some("custom-locked"));
        assert_eq!(snapshot.keybinds.active.name, "custom-locked");

        session_configuration
            .reconfigure_runtime_config(&1, "keybinds unlock=\"Ctrl u\"".to_owned());
        assert_eq!(locked_mode_action(&session_configuration, "Ctrl g"), None);
        assert!(locked_mode_action(&session_configuration, "Ctrl u").is_some());
    }

    #[test]
    fn a_change_in_the_keybinds_folder_is_picked_up() {
        let config_dir = tempfile::tempdir().unwrap();
        let keybinds_dir = config_dir.path().join("keybinds");
        std::fs::create_dir_all(&keybinds_dir).unwrap();
        let preset_path = keybinds_dir.join("mine.kdl");
        let preset_with_unlock_key = |unlock_key: &str| {
            format!(
                "keybinds {{\n locked {{\n bind \"{}\" {{ SwitchToMode \"Normal\"; }}\n }}\n}}",
                unlock_key
            )
        };
        let load = || {
            let mut base = Config::from_default_assets().unwrap();
            base.keybinds_layers.config_dir = Some(config_dir.path().to_path_buf());
            Config::from_kdl("keybinds preset=\"mine\"", Some(base)).unwrap()
        };
        std::fs::write(&preset_path, preset_with_unlock_key("Ctrl y")).unwrap();
        let mut session_configuration = SessionConfiguration::default();
        session_configuration.set_saved_configuration(load());
        session_configuration.set_client_runtime_configuration(1, load());
        session_configuration.reconfigure_runtime_config(&1, "simplified_ui true".to_owned());
        assert!(locked_mode_action(&session_configuration, "Ctrl y").is_some());

        std::fs::write(&preset_path, preset_with_unlock_key("Ctrl t")).unwrap();
        let (config_changes, dropped_changes) = session_configuration.change_saved_config(load());

        assert_eq!(config_changes.len(), 1);
        assert!(dropped_changes.is_empty());
        assert_eq!(locked_mode_action(&session_configuration, "Ctrl y"), None);
        assert!(locked_mode_action(&session_configuration, "Ctrl t").is_some());
        assert_eq!(
            current_value(&session_configuration, SettingKey::SimplifiedUi),
            Some("true".to_owned())
        );
    }

    fn runtime_config_with_command_line_preset(saved_config: &Config, preset: &str) -> Config {
        let mut runtime_config = saved_config.clone();
        runtime_config.options.keybinds_preset = Some(preset.to_owned());
        runtime_config
    }

    #[test]
    fn a_client_attaching_with_a_command_line_preset_gets_it_alone_and_nothing_is_unsaved() {
        let config_dir = tempfile::tempdir().unwrap();
        let mut session_configuration =
            session_configuration_with_custom_preset(config_dir.path(), "mouse_mode false");
        let saved_config = session_configuration.saved_config.clone();
        session_configuration.set_client_runtime_configuration(
            2,
            runtime_config_with_command_line_preset(&saved_config, "custom-locked"),
        );

        assert!(session_configuration
            .get_client_keybinds(&2)
            .get_actions_for_key_in_mode(&InputMode::Locked, &"Alt n".parse().unwrap())
            .is_some());
        assert_eq!(locked_mode_action(&session_configuration, "Alt n"), None);
        assert_eq!(
            session_configuration.get_client_default_input_mode(&2),
            InputMode::Locked
        );
        assert_eq!(
            session_configuration.get_client_default_input_mode(&1),
            InputMode::Normal
        );
        let snapshot = session_configuration.config_snapshot(&2, None);
        assert_eq!(snapshot.unsaved_count(), 0);
        assert!(snapshot.keybinds.set_on_command_line);
        assert_eq!(snapshot.keybinds.active.name, "custom-locked");
    }

    #[test]
    fn a_command_line_preset_survives_a_config_file_reload() {
        let config_dir = tempfile::tempdir().unwrap();
        let mut session_configuration =
            session_configuration_with_custom_preset(config_dir.path(), "");
        let saved_config = session_configuration.saved_config.clone();
        session_configuration.set_client_runtime_configuration(
            1,
            runtime_config_with_command_line_preset(&saved_config, "custom-locked"),
        );
        let new_saved_config = Config::from_kdl(
            "scroll_buffer_size 5000\nkeybinds {\n normal {\n bind \"Alt F2\" { NewTab; }\n }\n}",
            Some(saved_config.clone()),
        )
        .unwrap();

        let (_, dropped_changes) = session_configuration.change_saved_config(new_saved_config);

        assert!(dropped_changes.is_empty());
        let config = session_configuration.get_client_configuration(&1);
        assert_eq!(config.keybinds_layers.active.info.name, "custom-locked");
        assert!(locked_mode_action(&session_configuration, "Alt n").is_some());
        assert_eq!(
            current_value(&session_configuration, SettingKey::ScrollBufferSize),
            Some("5000".to_owned())
        );
    }

    #[test]
    fn an_explicit_startup_mode_survives_a_command_line_preset_and_config_reload() {
        let config_dir = tempfile::tempdir().unwrap();
        let mut session_configuration =
            session_configuration_with_custom_preset(config_dir.path(), "default_mode \"normal\"");
        let saved_config = session_configuration.saved_config.clone();
        let mut client_config = saved_config.clone();
        client_config.options.keybinds_preset = Some("custom-locked".to_owned());
        client_config.options.default_mode = Some(InputMode::Normal);
        session_configuration.set_client_runtime_configuration(1, client_config);

        let current = session_configuration.get_client_configuration(&1);
        assert_eq!(current.keybinds_layers.active.info.name, "custom-locked");
        assert_eq!(current.options.default_mode, Some(InputMode::Normal));

        let reloaded = Config::from_kdl("default_mode \"locked\"", Some(saved_config)).unwrap();
        session_configuration.change_saved_config(reloaded);
        let current = session_configuration.get_client_configuration(&1);
        assert_eq!(current.options.default_mode, Some(InputMode::Normal));
        assert!(session_configuration
            .client_config_to_save(&1)
            .to_string(false)
            .contains("default_mode \"locked\""));
    }

    #[test]
    fn choosing_a_preset_replaces_the_command_line_preset_and_reverting_brings_it_back() {
        let config_dir = tempfile::tempdir().unwrap();
        let mut session_configuration =
            session_configuration_with_custom_preset(config_dir.path(), "");
        let saved_config = session_configuration.saved_config.clone();
        session_configuration.set_client_runtime_configuration(
            1,
            runtime_config_with_command_line_preset(&saved_config, "custom-locked"),
        );

        session_configuration
            .reconfigure_runtime_config(&1, "keybinds preset=\"default\"".to_owned());

        let config = session_configuration.get_client_configuration(&1);
        assert_eq!(config.options.keybinds_preset, None);
        assert_eq!(config.keybinds_layers.active.info.name, "default");
        assert_eq!(locked_mode_action(&session_configuration, "Alt n"), None);
        let snapshot = session_configuration.config_snapshot(&1, None);
        assert!(!snapshot.keybinds.set_on_command_line);
        assert!(snapshot.setting(SettingKey::Keybinds).unwrap().is_unsaved());

        session_configuration.revert_runtime_config(&1, Some(SettingKey::Keybinds));

        let config = session_configuration.get_client_configuration(&1);
        assert_eq!(
            config.options.keybinds_preset.as_deref(),
            Some("custom-locked")
        );
        assert!(locked_mode_action(&session_configuration, "Alt n").is_some());
        assert_eq!(
            session_configuration
                .config_snapshot(&1, None)
                .unsaved_count(),
            0
        );
    }

    #[test]
    fn a_reconfigure_without_keybinds_attributes_keeps_the_command_line_preset() {
        let config_dir = tempfile::tempdir().unwrap();
        let mut session_configuration =
            session_configuration_with_custom_preset(config_dir.path(), "");
        let saved_config = session_configuration.saved_config.clone();
        session_configuration.set_client_runtime_configuration(
            1,
            runtime_config_with_command_line_preset(&saved_config, "custom-locked"),
        );
        session_configuration.reconfigure_runtime_config(&1, "simplified_ui true".to_owned());
        session_configuration.reconfigure_runtime_config(
            &1,
            "keybinds {\n locked {\n bind \"Alt F1\" { NewTab; }\n }\n}".to_owned(),
        );
        assert!(locked_mode_action(&session_configuration, "Alt n").is_some());
        assert!(locked_mode_action(&session_configuration, "Alt F1").is_some());
    }

    #[test]
    fn unsaved_keybinding_changes_are_kept_when_only_a_preset_file_changes() {
        let config_dir = tempfile::tempdir().unwrap();
        let keybinds_dir = config_dir.path().join("keybinds");
        std::fs::create_dir_all(&keybinds_dir).unwrap();
        let preset_path = keybinds_dir.join("mine.kdl");
        let load = || {
            let mut base = Config::from_default_assets().unwrap();
            base.keybinds_layers.config_dir = Some(config_dir.path().to_path_buf());
            Config::from_kdl("keybinds preset=\"mine\"", Some(base)).unwrap()
        };
        std::fs::write(
            &preset_path,
            "keybinds {\n locked {\n bind \"Ctrl y\" { SwitchToMode \"Normal\"; }\n }\n}",
        )
        .unwrap();
        let mut session_configuration = SessionConfiguration::default();
        session_configuration.set_saved_configuration(load());
        session_configuration.set_client_runtime_configuration(1, load());
        session_configuration.reconfigure_runtime_config(
            &1,
            "keybinds {\n locked {\n bind \"Alt F1\" { NewTab; }\n }\n}".to_owned(),
        );

        std::fs::write(
            &preset_path,
            "keybinds {\n locked {\n bind \"Ctrl t\" { SwitchToMode \"Normal\"; }\n }\n}",
        )
        .unwrap();
        let (_, dropped_changes) = session_configuration.change_saved_config(load());

        assert!(dropped_changes.is_empty());
        assert!(locked_mode_action(&session_configuration, "Ctrl t").is_some());
        assert!(locked_mode_action(&session_configuration, "Alt F1").is_some());
    }

    const FILE_WITH_COMMENTS: &str = "// mine\nmouse_mode false // off\n\ntheme \"nord\"\n";

    fn config_file_with(contents: &str) -> (tempfile::TempDir, PathBuf) {
        let config_dir = tempfile::tempdir().unwrap();
        let path = config_dir.path().join("config.kdl");
        std::fs::write(&path, contents).unwrap();
        (config_dir, path)
    }

    fn written_config(outcome: SaveOutcome) -> (Option<String>, Config) {
        match outcome {
            SaveOutcome::Written {
                file_contents,
                saved_config,
                ..
            } => (file_contents, *saved_config),
            other => panic!("the config was not written: {:?}", other),
        }
    }

    #[test]
    fn saving_a_client_config_edits_only_the_changed_lines_of_the_file() {
        let (config_dir, path) = config_file_with(FILE_WITH_COMMENTS);
        let mut session_configuration =
            session_configuration_with_custom_preset(config_dir.path(), FILE_WITH_COMMENTS);
        session_configuration.reconfigure_runtime_config(&1, "mouse_mode true".to_owned());
        session_configuration
            .reconfigure_runtime_config(&1, "keybinds preset=\"custom-locked\"".to_owned());
        let outcome = session_configuration.save_client_config_to_file(
            &1,
            &path,
            Some(FILE_WITH_COMMENTS),
            false,
        );
        let (file_contents, saved_config) = written_config(outcome);
        let expected =
            "// mine\nmouse_mode true // off\n\ntheme \"nord\"\nkeybinds preset=\"custom-locked\"\n";
        assert_eq!(file_contents.as_deref(), Some(expected));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        assert_eq!(saved_config.options.mouse_mode, Some(true));
        assert_eq!(
            saved_config.keybinds_layers.user.preset.as_deref(),
            Some("custom-locked")
        );
        let (_, dropped) = session_configuration.change_saved_config(saved_config);
        assert!(dropped.is_empty());
        assert_eq!(
            session_configuration
                .config_snapshot(&1, Some(&path))
                .unsaved_count(),
            0
        );
    }

    #[test]
    fn a_reconfigure_that_writes_to_disk_saves_only_what_it_changed() {
        let (_config_dir, path) = config_file_with(FILE_WITH_COMMENTS);
        let mut session_configuration = session_configuration_with_one_client(FILE_WITH_COMMENTS);
        session_configuration.reconfigure_runtime_config(&1, "pane_frames false".to_owned());
        let before = session_configuration.get_client_configuration(&1);
        let (after, _) = session_configuration
            .reconfigure_runtime_config(&1, "show_startup_tips false".to_owned());
        let outcome = session_configuration.save_change_to_file(
            &path,
            Some(FILE_WITH_COMMENTS),
            &before,
            &after.unwrap(),
            true,
        );
        let (file_contents, saved_config) = written_config(outcome);
        assert_eq!(
            file_contents.as_deref(),
            Some("// mine\nmouse_mode false // off\n\ntheme \"nord\"\nshow_startup_tips false\n")
        );
        assert_eq!(saved_config.options.show_startup_tips, Some(false));
        assert_eq!(saved_config.options.pane_frames, None);
    }

    #[test]
    fn a_reconfigure_that_writes_to_disk_saves_env_aliases_and_themes() {
        let (_config_dir, path) = config_file_with(FILE_WITH_COMMENTS);
        let mut session_configuration = session_configuration_with_one_client(FILE_WITH_COMMENTS);
        let before = session_configuration.get_client_configuration(&1);
        let (after, _) = session_configuration.reconfigure_runtime_config(
            &1,
            "env { EDITOR \"vim\"; }\nplugins { mine location=\"tessera:strider\"; }".to_owned(),
        );
        let outcome = session_configuration.save_change_to_file(
            &path,
            Some(FILE_WITH_COMMENTS),
            &before,
            &after.unwrap(),
            true,
        );
        let (file_contents, saved_config) = written_config(outcome);
        assert_eq!(
            file_contents.as_deref(),
            Some("// mine\nmouse_mode false // off\n\ntheme \"nord\"\nplugins {\n    mine location=\"tessera:strider\"\n}\nenv {\n    EDITOR \"vim\"\n}\n")
        );
        assert_eq!(
            saved_config.env.inner().get("EDITOR"),
            Some(&"vim".to_owned())
        );
        assert!(saved_config.plugins.aliases.contains_key("mine"));
    }

    #[test]
    fn replacing_blocks_and_resetting_keys_change_only_the_runtime_config() {
        use tessera_utils::data::BareKey;
        let mut session_configuration =
            session_configuration_with_one_client("env { A \"1\"; B \"2\"; }");
        let (changed, did_change) =
            session_configuration.replace_config_blocks(&1, "env {\n    B \"3\"\n}");
        assert!(did_change);
        let env = changed.unwrap().env;
        assert_eq!(env.inner().get("A"), None);
        assert_eq!(env.inner().get("B"), Some(&"3".to_owned()));
        let snapshot = session_configuration.config_snapshot(&1, None);
        assert!(snapshot.setting(SettingKey::Env).unwrap().is_unsaved());
        assert_eq!(snapshot.blocks.env.len(), 1);
        assert_eq!(snapshot.saved_blocks.env.len(), 2);

        let alt_n = KeyWithModifier::new(BareKey::Char('n')).with_alt_modifier();
        session_configuration.rebind_keys(&1, vec![], vec![(InputMode::Tmux, alt_n.clone())]);
        let unbound = session_configuration.get_client_configuration(&1);
        assert!(unbound
            .keybinds
            .get_actions_for_key_in_mode(&InputMode::Tmux, &alt_n)
            .is_none());
        let (_, did_change) =
            session_configuration.reset_keys(&1, vec![(InputMode::Tmux, alt_n.clone())]);
        assert!(did_change);
        let reset = session_configuration.get_client_configuration(&1);
        assert!(reset
            .keybinds
            .get_actions_for_key_in_mode(&InputMode::Tmux, &alt_n)
            .is_some());
        assert!(!reset
            .keybinds_layers
            .user
            .changes
            .modes
            .contains_key(&InputMode::Tmux));
    }

    #[test]
    fn rebinding_keys_and_writing_to_disk_adds_only_those_keys() {
        use tessera_utils::data::BareKey;
        let file = "keybinds {\n    // locked keys\n    locked {\n        bind \"Alt n\" { NewTab; }\n    }\n}\n";
        let (_config_dir, path) = config_file_with(file);
        let mut session_configuration = session_configuration_with_one_client(file);
        let before = session_configuration.get_client_configuration(&1);
        let new_tab = before.keybinds_layers.user.changes.modes[&InputMode::Locked].bind
            [&KeyWithModifier::new(BareKey::Char('n')).with_alt_modifier()]
            .clone();
        let (after, changed) = session_configuration.rebind_keys(
            &1,
            vec![(
                InputMode::Locked,
                KeyWithModifier::new(BareKey::Char('m')).with_alt_modifier(),
                new_tab,
            )],
            vec![(
                InputMode::Normal,
                KeyWithModifier::new(BareKey::Char('g')).with_ctrl_modifier(),
            )],
        );
        assert!(changed);
        let outcome = session_configuration.save_change_to_file(
            &path,
            Some(file),
            &before,
            &after.unwrap(),
            true,
        );
        let (file_contents, _) = written_config(outcome);
        assert_eq!(
            file_contents.as_deref(),
            Some("keybinds {\n    // locked keys\n    locked {\n        bind \"Alt n\" { NewTab; }\n        bind \"Alt m\" { NewTab; }\n    }\n    normal {\n        unbind \"Ctrl g\"\n    }\n}\n")
        );
    }

    #[test]
    fn saving_after_an_outside_change_reports_it_and_writes_nothing() {
        let (_config_dir, path) = config_file_with(FILE_WITH_COMMENTS);
        let mut session_configuration = session_configuration_with_one_client(FILE_WITH_COMMENTS);
        session_configuration.reconfigure_runtime_config(&1, "mouse_mode true".to_owned());
        let outside = "// edited elsewhere\nmouse_mode false\n";
        std::fs::write(&path, outside).unwrap();
        let outcome = session_configuration.save_client_config_to_file(
            &1,
            &path,
            Some(FILE_WITH_COMMENTS),
            false,
        );
        assert_eq!(outcome, SaveOutcome::ChangedOutside);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), outside);
        let outcome = session_configuration.save_client_config_to_file(
            &1,
            &path,
            Some(FILE_WITH_COMMENTS),
            true,
        );
        let (file_contents, _) = written_config(outcome);
        assert_eq!(
            file_contents.as_deref(),
            Some("// edited elsewhere\nmouse_mode true\n")
        );
    }

    fn test_session(
        session_configuration: SessionConfiguration,
        config_file_path: Option<PathBuf>,
    ) -> SessionScreenPluginFixture {
        let (to_screen, screen_receiver): ChannelWithContext<ScreenInstruction> =
            channels::unbounded();
        let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> =
            channels::unbounded();
        let current_input_modes = session_configuration
            .client_ids()
            .into_iter()
            .map(|client_id| {
                (
                    client_id,
                    session_configuration.get_client_default_input_mode(&client_id),
                )
            })
            .collect();
        let contents_when_read = config_file_path
            .as_deref()
            .and_then(|path| read_config_file(path).ok().flatten());
        let session = SessionMetaData {
            runtime_id: "test-runtime".to_owned(),
            senders: ThreadSenders {
                to_screen: Some(SenderWithContext::new(to_screen)),
                to_plugin: Some(SenderWithContext::new(to_plugin)),
                should_silently_fail: true,
                ..Default::default()
            },
            default_shell: None,
            current_input_modes,
            session_configuration,
            key_passthrough_clients: HashMap::new(),
            popup_clients: HashSet::new(),
            modal_popup_clients: HashSet::new(),
            sidebar_focus: Default::default(),
            live_view_captures: Default::default(),
            terminal_command_submitted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            before_screen_join: None,
            screen_thread: None,
            pty_thread: None,
            plugin_thread: None,
            pty_writer_thread: None,
            background_jobs_thread: None,
            worktree_worker: None,
            config_file_path,
            config_file: ConfigFileState {
                contents_when_read,
                ..Default::default()
            },
            applied_env: AppliedEnv::default(),
            live_sessions: Default::default(),
        };
        (
            Arc::new(RwLock::new(Some(session))),
            screen_receiver,
            plugin_receiver,
        )
    }

    const SHUTDOWN_TEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

    fn strict_shutdown_session() -> ShutdownFixture {
        let (session, screen, plugin) = test_session(Default::default(), None);
        let mut session = session.write().unwrap().take().unwrap();
        session.senders.should_silently_fail = false;
        (session, screen, plugin)
    }

    #[test]
    fn shutdown_delivers_final_screen_update_before_plugin_exit() {
        use tessera_utils::data::Event;
        let (mut session, screen, plugin) = strict_shutdown_session();
        let (release_screen, screen_gate) = channels::bounded(1);
        let (release_plugin, plugin_gate) = channels::bounded(1);
        let (acknowledge, acknowledgement) = channels::bounded(1);
        let (screen_result, screen_results) = channels::bounded(1);
        let (plugin_result, plugin_results) = channels::bounded(1);
        let senders = session.senders.clone();
        session
            .senders
            .send_to_screen(ScreenInstruction::RenderToClients)
            .unwrap();
        session.screen_thread = Some(thread::spawn(move || {
            let mut result = (false, false, false, false);
            if screen_gate.recv_timeout(SHUTDOWN_TEST_TIMEOUT).is_ok() {
                while let Ok((event, _)) = screen.recv_timeout(SHUTDOWN_TEST_TIMEOUT) {
                    match event {
                        ScreenInstruction::RenderToClients => {
                            result.0 = senders
                                .send_to_plugin(PluginInstruction::Update(vec![(
                                    None,
                                    Some(1),
                                    Event::TabUpdate(vec![]),
                                )]))
                                .is_ok();
                            result.1 = acknowledgement.recv_timeout(SHUTDOWN_TEST_TIMEOUT).is_ok();
                        },
                        ScreenInstruction::SessionEnding => result.2 = true,
                        ScreenInstruction::Exit => {
                            result.3 = true;
                            break;
                        },
                        _ => {},
                    }
                }
            }
            let _ = screen_result.send(result);
        }));
        session.plugin_thread = Some(thread::spawn(move || {
            let mut delivered = 0;
            if plugin_gate.recv_timeout(SHUTDOWN_TEST_TIMEOUT).is_ok() {
                while let Ok((event, _)) = plugin.recv_timeout(SHUTDOWN_TEST_TIMEOUT) {
                    match event {
                        PluginInstruction::Update(updates) if matches!(updates.as_slice(), [(None, Some(1), Event::TabUpdate(tabs))] if tabs.is_empty()) =>
                        {
                            delivered += 1;
                            let _ = acknowledge.send(());
                        },
                        PluginInstruction::Exit => break,
                        _ => {},
                    }
                }
            }
            let _ = plugin_result.send(delivered);
        }));
        session.before_screen_join = Some(Box::new(move || {
            // Old Drop has already queued plugin Exit here. Keep that ordering
            // deterministic rather than racing workers against the destructor.
            let _ = release_plugin.send(());
            let _ = release_screen.send(());
        }));
        drop(session);
        let (published, acknowledged, ending, exited) =
            screen_results.recv_timeout(SHUTDOWN_TEST_TIMEOUT).unwrap();
        let delivered = plugin_results.recv_timeout(SHUTDOWN_TEST_TIMEOUT).unwrap();
        assert!(
            published,
            "the strict final screen Update publication failed"
        );
        assert!(
            acknowledged,
            "the plugin exited before acknowledging the final screen Update"
        );
        assert_eq!(
            delivered, 1,
            "an enqueue behind Exit is not a delivered update"
        );
        assert!(
            ending && exited,
            "the early SessionEnding and Screen Exit requests must remain"
        );
    }

    #[test]
    fn shutdown_disconnects_a_full_screen_queue_before_joining_its_producer() {
        let (mut session, screen, _plugin) = strict_shutdown_session();
        let (to_pty, pty) = channels::unbounded();
        session.senders.to_pty = Some(SenderWithContext::new(to_pty));
        let (to_bounded_screen, bounded_screen) = channels::bounded(1);
        to_bounded_screen
            .send((
                ScreenInstruction::Render,
                tessera_utils::errors::ErrorContext::default(),
            ))
            .unwrap();
        let (release_screen, screen_gate) = channels::bounded(1);
        let (release_pty, pty_gate) = channels::bounded(1);
        let (started, producer_started) = channels::bounded(1);
        let (producer_result, producer_results) = channels::bounded(1);
        let (screen_result, screen_results) = channels::bounded(1);
        session.screen_thread = Some(thread::spawn(move || {
            let mut saw_exit = false;
            if screen_gate.recv_timeout(SHUTDOWN_TEST_TIMEOUT).is_ok() {
                while let Ok((event, _)) = screen.recv_timeout(SHUTDOWN_TEST_TIMEOUT) {
                    if matches!(event, ScreenInstruction::Exit) {
                        saw_exit = true;
                        break;
                    }
                }
            }
            // This is the only receiver; retaining a clone would conceal the
            // production bounded-channel shutdown dependency.
            drop(bounded_screen);
            let _ = screen_result.send(saw_exit);
        }));
        session.pty_thread = Some(thread::spawn(move || {
            let exit_requested = matches!(
                pty.recv_timeout(SHUTDOWN_TEST_TIMEOUT),
                Ok((PtyInstruction::Exit, _))
            );
            let mut disconnected = false;
            if pty_gate.recv_timeout(SHUTDOWN_TEST_TIMEOUT).is_ok() {
                let _ = started.send(());
                disconnected = matches!(
                    to_bounded_screen.send_timeout(
                        (
                            ScreenInstruction::Render,
                            tessera_utils::errors::ErrorContext::default()
                        ),
                        SHUTDOWN_TEST_TIMEOUT,
                    ),
                    Err(crossbeam::channel::SendTimeoutError::Disconnected(_))
                );
            }
            let _ = producer_result.send((exit_requested, disconnected));
        }));
        session.before_screen_join = Some(Box::new(move || {
            let _ = release_pty.send(());
            let _ = producer_started.recv_timeout(SHUTDOWN_TEST_TIMEOUT);
            let _ = release_screen.send(());
        }));
        drop(session);
        assert!(screen_results.recv_timeout(SHUTDOWN_TEST_TIMEOUT).unwrap());
        assert_eq!(producer_results.recv_timeout(SHUTDOWN_TEST_TIMEOUT).unwrap(), (true, true),
            "the early PTY stop must finish with a disconnected screen queue, not a timed-out retained receiver");
    }

    #[test]
    fn shutdown_keeps_writer_and_background_alive_through_all_producer_cleanup() {
        fn publish_cleanup(
            senders: &ThreadSenders,
            phase: u32,
            writer_ack: &channels::Receiver<u32>,
            background_ack: &channels::Receiver<u32>,
        ) -> (u32, bool, bool, bool, bool) {
            let writer_sent = senders
                .send_to_pty_writer(PtyWriteInstruction::Write(vec![], phase, None))
                .is_ok();
            let writer_delivered = writer_ack.recv_timeout(SHUTDOWN_TEST_TIMEOUT) == Ok(phase);
            let background_sent = senders
                .send_to_background_jobs(BackgroundJob::StopPluginLoadingAnimation(phase))
                .is_ok();
            let background_delivered =
                background_ack.recv_timeout(SHUTDOWN_TEST_TIMEOUT) == Ok(phase);
            (
                phase,
                writer_sent,
                writer_delivered,
                background_sent,
                background_delivered,
            )
        }
        let (mut session, screen, plugin) = strict_shutdown_session();
        let (to_pty, pty) = channels::unbounded();
        let (to_writer, writer) = channels::unbounded();
        let (to_background, background) = channels::unbounded();
        session.senders.to_pty = Some(SenderWithContext::new(to_pty));
        session.senders.to_pty_writer = Some(SenderWithContext::new(to_writer));
        session.senders.to_background_jobs = Some(SenderWithContext::new(to_background));
        let (release_screen, screen_gate) = channels::bounded(1);
        let (release_writer, writer_gate) = channels::bounded(1);
        let (release_background, background_gate) = channels::bounded(1);
        let (writer_ack, writer_acknowledged) = channels::unbounded();
        let (background_ack, background_acknowledged) = channels::unbounded();
        let (screen_done, screen_finished) = channels::bounded(1);
        let (pty_done, pty_finished) = channels::bounded(1);
        let (cleanup_result, cleanup_results) = channels::unbounded();
        let (consumer_result, consumer_results) = channels::unbounded();
        let senders = session.senders.clone();
        let screen_result = cleanup_result.clone();
        let screen_writer_ack = writer_acknowledged.clone();
        let screen_background_ack = background_acknowledged.clone();
        session.screen_thread = Some(thread::spawn(move || {
            if screen_gate.recv_timeout(SHUTDOWN_TEST_TIMEOUT).is_ok() {
                while let Ok((event, _)) = screen.recv_timeout(SHUTDOWN_TEST_TIMEOUT) {
                    if matches!(event, ScreenInstruction::Exit) {
                        break;
                    }
                }
            }
            let _ = screen_result.send(publish_cleanup(
                &senders,
                1,
                &screen_writer_ack,
                &screen_background_ack,
            ));
            let _ = screen_done.send(());
        }));
        let senders = session.senders.clone();
        let pty_result = cleanup_result.clone();
        let pty_writer_ack = writer_acknowledged.clone();
        let pty_background_ack = background_acknowledged.clone();
        session.pty_thread = Some(thread::spawn(move || {
            let _ = pty.recv_timeout(SHUTDOWN_TEST_TIMEOUT);
            let _ = screen_finished.recv_timeout(SHUTDOWN_TEST_TIMEOUT);
            let _ = pty_result.send(publish_cleanup(
                &senders,
                2,
                &pty_writer_ack,
                &pty_background_ack,
            ));
            let _ = pty_done.send(());
        }));
        let senders = session.senders.clone();
        session.plugin_thread = Some(thread::spawn(move || {
            let _ = plugin.recv_timeout(SHUTDOWN_TEST_TIMEOUT);
            let _ = pty_finished.recv_timeout(SHUTDOWN_TEST_TIMEOUT);
            let _ = cleanup_result.send(publish_cleanup(
                &senders,
                3,
                &writer_acknowledged,
                &background_acknowledged,
            ));
        }));
        let writer_result = consumer_result.clone();
        session.pty_writer_thread = Some(thread::spawn(move || {
            let mut phases = vec![];
            if writer_gate.recv_timeout(SHUTDOWN_TEST_TIMEOUT).is_ok() {
                while let Ok((event, _)) = writer.recv_timeout(SHUTDOWN_TEST_TIMEOUT) {
                    match event {
                        PtyWriteInstruction::Write(_, phase, _) => {
                            phases.push(phase);
                            let _ = writer_ack.send(phase);
                        },
                        PtyWriteInstruction::Exit => break,
                        _ => {},
                    }
                }
            }
            let _ = writer_result.send(("writer", phases));
        }));
        session.background_jobs_thread = Some(thread::spawn(move || {
            let mut phases = vec![];
            if background_gate.recv_timeout(SHUTDOWN_TEST_TIMEOUT).is_ok() {
                while let Ok((event, _)) = background.recv_timeout(SHUTDOWN_TEST_TIMEOUT) {
                    match event {
                        BackgroundJob::StopPluginLoadingAnimation(phase) => {
                            phases.push(phase);
                            let _ = background_ack.send(phase);
                        },
                        BackgroundJob::Exit => break,
                        _ => {},
                    }
                }
            }
            let _ = consumer_result.send(("background", phases));
        }));
        session.before_screen_join = Some(Box::new(move || {
            let _ = release_writer.send(());
            let _ = release_background.send(());
            let _ = release_screen.send(());
        }));
        drop(session);
        let cleanup: Vec<_> = cleanup_results.try_iter().collect();
        let consumers: Vec<_> = consumer_results.try_iter().collect();
        assert_eq!(
            cleanup.len(),
            3,
            "worker join errors must not conceal missing cleanup results"
        );
        assert_eq!(consumers.len(), 2);
        for (phase, writer_sent, writer_delivered, background_sent, background_delivered) in cleanup
        {
            assert!(writer_sent && writer_delivered && background_sent && background_delivered,
                "cleanup phase {phase} lost a downstream consumer: writer={writer_sent}/{writer_delivered}, background={background_sent}/{background_delivered}");
        }
        for (consumer, phases) in consumers {
            assert_eq!(
                phases,
                [1, 2, 3],
                "{consumer} exited before all producers finished"
            );
        }
    }

    fn reconfigure_session(
        session_data: &Arc<RwLock<Option<SessionMetaData>>>,
        client_id: ClientId,
        config: &str,
        write_config_to_disk: bool,
    ) {
        let config_before = client_configuration(session_data, client_id);
        let (new_config, changed) = session_data
            .write()
            .unwrap()
            .as_mut()
            .unwrap()
            .session_configuration
            .reconfigure_runtime_config(&client_id, config.to_owned());
        apply_runtime_change(
            config_before,
            new_config,
            write_config_to_disk,
            changed,
            session_data,
            client_id,
        );
    }

    #[test]
    fn choosing_a_preset_with_another_base_mode_switches_the_client_to_it_right_away() {
        let config_dir = tempfile::tempdir().unwrap();
        let mut session_configuration =
            session_configuration_with_custom_preset(config_dir.path(), "mouse_mode false");
        session_configuration
            .set_client_runtime_configuration(2, session_configuration.saved_config.clone());
        let (session_data, screen_receiver, _plugin_receiver) =
            test_session(session_configuration, None);

        reconfigure_session(&session_data, 1, "keybinds preset=\"custom-locked\"", false);

        assert_eq!(
            session_data
                .read()
                .unwrap()
                .as_ref()
                .unwrap()
                .current_input_modes
                .get(&1),
            Some(&InputMode::Locked)
        );
        assert_eq!(
            session_data
                .read()
                .unwrap()
                .as_ref()
                .unwrap()
                .current_input_modes
                .get(&2),
            Some(&InputMode::Normal)
        );
        let instructions: Vec<ScreenInstruction> = screen_receiver
            .try_iter()
            .map(|(instruction, _)| instruction)
            .collect();
        let reconfigured_at = instructions
            .iter()
            .position(|instruction| {
                matches!(
                    instruction,
                    ScreenInstruction::Reconfigure { client_id: 1, .. }
                )
            })
            .expect("the client was not reconfigured");
        let mode_changed_at = instructions
            .iter()
            .position(|instruction| {
                matches!(
                    instruction,
                    ScreenInstruction::ChangeMode(
                        InputMode::Locked,
                        Some(InputMode::Locked),
                        1,
                        None
                    )
                )
            })
            .expect("the client was not switched to its new base mode");
        assert!(reconfigured_at < mode_changed_at);

        reconfigure_session(&session_data, 1, "simplified_ui true", false);
        assert!(!screen_receiver
            .try_iter()
            .any(|(instruction, _)| matches!(instruction, ScreenInstruction::ChangeMode(..))));
    }

    #[test]
    fn an_overwrite_over_outside_changes_keeps_them_and_tells_every_client() {
        let (_config_dir, path) = config_file_with(FILE_WITH_COMMENTS);
        let mut session_configuration = session_configuration_with_one_client(FILE_WITH_COMMENTS);
        session_configuration
            .set_client_runtime_configuration(2, session_configuration.saved_config.clone());
        let (session_data, _screen_receiver, plugin_receiver) =
            test_session(session_configuration, Some(path.clone()));
        std::fs::write(
            &path,
            "// edited elsewhere\nmouse_mode false\nscroll_buffer_size 5000\n",
        )
        .unwrap();

        reconfigure_session(&session_data, 1, "simplified_ui true", true);

        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("// edited elsewhere"));
        assert!(written.contains("scroll_buffer_size 5000"));
        assert!(written.contains("simplified_ui true"));
        let session = session_data.read().unwrap();
        let session = session.as_ref().unwrap();
        let saved = session.session_configuration.saved_configuration();
        assert_eq!(saved.options.scroll_buffer_size, Some(5000));
        assert_eq!(saved.options.simplified_ui, Some(true));
        assert_eq!(saved.options.theme, None);
        assert_eq!(
            session.config_file.contents_when_read.as_deref(),
            Some(written.as_str())
        );
        assert_eq!(
            config_settings::setting_value(
                &session.session_configuration.get_client_configuration(&2),
                SettingKey::ScrollBufferSize
            ),
            Some("5000".to_owned())
        );
        let notified: Vec<ClientId> = plugin_receiver
            .try_iter()
            .filter_map(|(instruction, _)| match instruction {
                PluginInstruction::ConfigFileChangedSinceRead(client_id) => Some(client_id),
                _ => None,
            })
            .collect();
        assert_eq!(notified, vec![1, 2]);
    }

    #[test]
    fn an_attaching_client_that_doesn_t_say_gets_redaction_not_another_s_opt_out() {
        let with = |redact: Option<bool>| Options {
            redact_diagnostics: redact,
            ..Default::default()
        };
        let attaching = |saved: Option<bool>, client: Option<Option<bool>>| {
            options_for_attaching_client(&with(saved), client.map(with)).redact_diagnostics
        };
        // The session started with it off; a stock configuration attaches.
        assert_eq!(attaching(Some(false), Some(None)), Some(true));
        assert_eq!(attaching(Some(false), None), Some(true));
        // A client's own say stands.
        assert_eq!(attaching(Some(false), Some(Some(false))), Some(false));
        assert_eq!(attaching(Some(true), Some(Some(false))), Some(false));
        assert_eq!(attaching(None, Some(Some(true))), Some(true));
        // Nothing to override: left as it was, on by default.
        assert_eq!(attaching(None, Some(None)), None);
        assert_eq!(attaching(Some(true), Some(None)), Some(true));
    }

    #[test]
    fn diagnostics_are_redacted_while_any_attached_client_wants_it() {
        let mut session_configuration = session_configuration_with_one_client("");
        // Client 2 attached with redaction off; client 1 has it on.
        let mut off = session_configuration.saved_config.clone();
        off.options.redact_diagnostics = Some(false);
        session_configuration.set_client_runtime_configuration(2, off.clone());
        assert_eq!(
            session_configuration.take_redaction_policy_change(),
            Some(true)
        );
        let (session_data, _screen_receiver, plugin_receiver) =
            test_session(session_configuration, None);
        let policy_changes = || -> Vec<bool> {
            plugin_receiver
                .try_iter()
                .filter_map(|(instruction, _)| match instruction {
                    PluginInstruction::RedactDiagnostics(redact) => Some(redact),
                    _ => None,
                })
                .collect()
        };
        let in_session = |change: &dyn Fn(&mut SessionMetaData)| {
            change(session_data.write().unwrap().as_mut().unwrap());
        };

        reconfigure_session(&session_data, 2, "simplified_ui true", false);
        assert!(policy_changes().is_empty(), "client 1 still wants it");
        reconfigure_session(&session_data, 1, "redact_diagnostics false", false);
        assert_eq!(policy_changes(), vec![false], "no client wants it now");
        reconfigure_session(&session_data, 2, "redact_diagnostics true", false);
        assert_eq!(policy_changes(), vec![true]);
        // The client that wanted it detaches: client 1 has it off.
        in_session(&|session| {
            session.session_configuration.remove_client(&2);
            session.sync_redaction_policy();
        });
        assert_eq!(policy_changes(), vec![false]);
        // With none attached, it stays as it was.
        in_session(&|session| {
            session.session_configuration.remove_client(&1);
            session.sync_redaction_policy();
        });
        assert!(policy_changes().is_empty());
        // One attaching with it on turns it on.
        in_session(&|session| {
            let config = session.session_configuration.saved_config.clone();
            session
                .session_configuration
                .set_client_runtime_configuration(3, config);
            session.sync_redaction_policy();
        });
        assert_eq!(policy_changes(), vec![true]);
        // One attaching with it off leaves it on.
        in_session(&|session| {
            session
                .session_configuration
                .set_client_runtime_configuration(4, off.clone());
            session.sync_redaction_policy();
        });
        assert!(policy_changes().is_empty());
        // Both detach, the one with it on last: it stays on.
        in_session(&|session| {
            session.session_configuration.remove_client(&4);
            session.sync_redaction_policy();
            session.session_configuration.remove_client(&3);
            session.sync_redaction_policy();
        });
        assert!(
            policy_changes().is_empty(),
            "with no client attached, it stays as it was"
        );
    }

    #[test]
    fn an_overwrite_without_outside_changes_tells_no_client() {
        let (_config_dir, path) = config_file_with(FILE_WITH_COMMENTS);
        let session_configuration = session_configuration_with_one_client(FILE_WITH_COMMENTS);
        let (session_data, _screen_receiver, plugin_receiver) =
            test_session(session_configuration, Some(path.clone()));

        reconfigure_session(&session_data, 1, "simplified_ui true", true);

        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("simplified_ui true"));
        assert!(!plugin_receiver.try_iter().any(|(instruction, _)| matches!(
            instruction,
            PluginInstruction::ConfigFileChangedSinceRead(..)
        )));
    }

    fn session_configuration_with_command_line_pane_frames(
        file_contents: &str,
    ) -> SessionConfiguration {
        let mut session_configuration = session_configuration_with_one_client(file_contents);
        let mut runtime_config = session_configuration.saved_config.clone();
        runtime_config.options.pane_frames = Some(false);
        session_configuration.set_client_runtime_configuration(1, runtime_config);
        session_configuration
    }

    #[test]
    fn a_command_line_option_is_not_written_when_another_setting_is_saved() {
        let (_config_dir, path) = config_file_with(FILE_WITH_COMMENTS);
        let mut session_configuration =
            session_configuration_with_command_line_pane_frames(FILE_WITH_COMMENTS);
        assert_eq!(
            session_configuration
                .config_snapshot(&1, Some(&path))
                .unsaved_count(),
            0
        );
        session_configuration.reconfigure_runtime_config(&1, "simplified_ui true".to_owned());

        let outcome = session_configuration.save_client_config_to_file(
            &1,
            &path,
            Some(FILE_WITH_COMMENTS),
            false,
        );

        let (file_contents, saved_config) = written_config(outcome);
        let file_contents = file_contents.unwrap();
        assert!(file_contents.contains("simplified_ui true"));
        assert!(!file_contents.contains("pane_frames"));
        session_configuration.change_saved_config(saved_config);
        assert_eq!(
            current_value(&session_configuration, SettingKey::PaneFrames),
            Some("false".to_owned())
        );
        assert_eq!(
            session_configuration
                .config_snapshot(&1, Some(&path))
                .unsaved_count(),
            0
        );
    }

    #[test]
    fn a_command_line_option_changed_in_the_settings_is_written() {
        let (_config_dir, path) = config_file_with(FILE_WITH_COMMENTS);
        let mut session_configuration =
            session_configuration_with_command_line_pane_frames(FILE_WITH_COMMENTS);
        session_configuration.reconfigure_runtime_config(&1, "pane_frames false".to_owned());

        let outcome = session_configuration.save_client_config_to_file(
            &1,
            &path,
            Some(FILE_WITH_COMMENTS),
            false,
        );

        let (file_contents, _) = written_config(outcome);
        assert!(file_contents.unwrap().contains("pane_frames false"));
    }

    #[test]
    fn reverting_a_command_line_option_brings_back_its_command_line_value() {
        let (_config_dir, path) = config_file_with(FILE_WITH_COMMENTS);
        let mut session_configuration =
            session_configuration_with_command_line_pane_frames(FILE_WITH_COMMENTS);
        session_configuration.reconfigure_runtime_config(&1, "pane_frames true".to_owned());
        assert!(session_configuration
            .config_snapshot(&1, Some(&path))
            .setting(SettingKey::PaneFrames)
            .unwrap()
            .is_unsaved());

        session_configuration.revert_runtime_config(&1, Some(SettingKey::PaneFrames));

        assert_eq!(
            current_value(&session_configuration, SettingKey::PaneFrames),
            Some("false".to_owned())
        );
        let outcome = session_configuration.save_client_config_to_file(
            &1,
            &path,
            Some(FILE_WITH_COMMENTS),
            false,
        );
        let (file_contents, _) = written_config(outcome);
        assert!(!file_contents.unwrap().contains("pane_frames"));
    }

    #[test]
    fn layout_options_survive_a_config_file_reload_until_the_file_changes_them() {
        let load = |file_contents: &str| {
            Config::from_kdl(file_contents, Some(Config::from_default_assets().unwrap())).unwrap()
        };
        let config_without_layout = load("mouse_mode false");
        let mut config_with_layout = config_without_layout.clone();
        config_with_layout.options.pane_frames = Some(false);
        let mut session_configuration = SessionConfiguration::default();
        session_configuration.set_saved_configuration(config_with_layout.clone());
        session_configuration.set_layout_settings(config_without_layout);
        session_configuration.set_client_runtime_configuration(1, config_with_layout);

        let (_, dropped_changes) = session_configuration
            .change_saved_config(load("mouse_mode false\nscroll_buffer_size 5000"));

        assert!(dropped_changes.is_empty());
        assert_eq!(
            current_value(&session_configuration, SettingKey::PaneFrames),
            Some("false".to_owned())
        );
        assert_eq!(
            current_value(&session_configuration, SettingKey::ScrollBufferSize),
            Some("5000".to_owned())
        );
        assert_eq!(
            session_configuration
                .config_snapshot(&1, None)
                .unsaved_count(),
            0
        );

        session_configuration.change_saved_config(load("mouse_mode false\npane_frames true"));

        assert_eq!(
            current_value(&session_configuration, SettingKey::PaneFrames),
            Some("true".to_owned())
        );
    }

    fn next_preset_list(
        receiver: &tessera_utils::channels::Receiver<(
            PluginInstruction,
            tessera_utils::errors::ErrorContext,
        )>,
    ) -> Vec<String> {
        loop {
            let (instruction, _) = receiver
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("no preset list was sent");
            if let PluginInstruction::KeybindPresetListUpdate(presets, _) = instruction {
                return presets.into_iter().map(|preset| preset.name).collect();
            }
        }
    }

    #[test]
    fn the_keybinds_folder_watcher_follows_a_new_folder() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        std::fs::write(first.path().join("first.kdl"), "keybinds {\n}\n").unwrap();
        std::fs::write(second.path().join("second.kdl"), "keybinds {\n}\n").unwrap();
        let (sender, receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
        let to_plugin = SenderWithContext::new(sender);
        let mut watcher = KeybindsDirWatcher::default();
        assert!(watcher.needs_restart(&Some(first.path().to_path_buf())));
        watcher.restart(Some(first.path().to_path_buf()), to_plugin.clone());
        assert!(next_preset_list(&receiver).contains(&"first".to_owned()));
        let first_stop = watcher.stop.clone().unwrap();
        assert!(!watcher.needs_restart(&Some(first.path().to_path_buf())));
        watcher.restart(Some(second.path().to_path_buf()), to_plugin.clone());
        assert!(first_stop.load(Ordering::SeqCst));
        assert_eq!(watcher.watched_dir(), Some(&second.path().to_path_buf()));
        let presets = next_preset_list(&receiver);
        assert!(presets.contains(&"second".to_owned()));
        assert!(!presets.contains(&"first".to_owned()));
        std::fs::write(second.path().join("third.kdl"), "keybinds {\n}\n").unwrap();
        let mut presets = next_preset_list(&receiver);
        while !presets.contains(&"third".to_owned()) {
            presets = next_preset_list(&receiver);
        }
        assert!(!presets.contains(&"first".to_owned()));
        watcher.stop();
    }

    #[test]
    fn pick_forward_target_none_when_no_clients() {
        let s = SessionState::new();
        assert_eq!(s.pick_forward_target(), None);
    }

    #[test]
    fn remove_client_returns_stuck_forward_tokens() {
        let mut s = with_client(1);
        s.mark_forward_in_flight(10, 1);
        s.mark_forward_in_flight(11, 1);
        // A forward dispatched to a *different* client — must not be
        // returned when we remove client 1.
        s.clients.insert(2, None);
        s.mark_forward_in_flight(12, 2);

        let mut stuck = s.remove_client(1);
        stuck.sort_unstable();
        assert_eq!(stuck, vec![10, 11]);
        assert_eq!(s.forwards_in_flight.get(&12), Some(&2));
    }

    #[test]
    fn remove_client_returns_empty_when_no_forwards_in_flight() {
        let mut s = with_client(1);
        assert!(s.remove_client(1).is_empty());
    }

    #[test]
    fn clear_forward_in_flight_removes_entry() {
        let mut s = with_client(1);
        s.mark_forward_in_flight(42, 1);
        s.clear_forward_in_flight(42);
        // After clear, removing the client yields no stuck tokens.
        assert!(s.remove_client(1).is_empty());
    }
}

pub fn start_server(os_input: Box<dyn ServerOsApi>, socket_path: PathBuf) {
    info!("Starting Tessera server!");

    #[cfg(unix)]
    {
        use nix::sys::stat::{umask, Mode};
        // preserve the current umask: read current value by setting to another mode, and then restoring it
        let current_umask = umask(Mode::all());
        umask(current_umask);
        daemonize::Daemonize::new()
            .working_directory(std::env::current_dir().unwrap())
            .umask(current_umask.bits() as u32)
            .start()
            .expect("could not daemonize the server process");
    }

    configure_server_console();
    start_server_impl(os_input, socket_path, true);
}

/// The launching client owns this detached child until its listener is ready.
pub fn start_managed_server(
    os_input: Box<dyn ServerOsApi>,
    socket_path: PathBuf,
    deadline: WorktreeHandoffDeadline,
) {
    configure_server_console();
    start_server_with_deadline(os_input, socket_path, true, Some(deadline));
}

fn configure_server_console() {
    #[cfg(windows)]
    {
        // The server is spawned with CREATE_NEW_PROCESS_GROUP, which disables
        // Ctrl+C handling for the process.  Child processes inherit this
        // disabled state, so ConPTY children (shells, commands) would silently
        // ignore CTRL_C_EVENT signals.  Re-enable Ctrl+C here so that
        // descendants get the normal default handler (terminate on Ctrl+C).
        //
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
        unsafe {
            SetConsoleCtrlHandler(None, 0);
        }
    }
}

fn handle_new_connection(
    session_data: Arc<RwLock<Option<SessionMetaData>>>,
    session_state: Arc<RwLock<SessionState>>,
    os_input: Box<dyn ServerOsApi>,
    to_server: SenderWithContext<ServerInstruction>,
    stream: interprocess::local_socket::Stream,
    #[cfg(windows)] reply_stream: interprocess::local_socket::Stream,
) -> Result<()> {
    let mut receiver: IpcReceiverWithContext<ClientToServerMsg> =
        IpcReceiverWithContext::new(stream);

    let _ = receiver.set_read_timeout(Some(PRE_HANDSHAKE_READ_TIMEOUT));
    let first_instruction = match receiver.try_recv_client_msg() {
        Ok((instruction, _err_ctx)) => instruction,
        Err(IpcReceiveError::Undecodable) => {
            answer_before_registration(
                &receiver,
                #[cfg(windows)]
                reply_stream,
                ServerToClientMsg::LogError {
                    lines: vec![UNREADABLE_FIRST_MESSAGE_ERROR.to_owned()],
                },
            );
            return Ok(());
        },
        Err(IpcReceiveError::Disconnected) => return Ok(()),
    };
    let _ = receiver.set_read_timeout(None);

    let first_instruction = match first_instruction {
        ClientToServerMsg::ManageSessionInRuntime { runtime_id, action } => {
            let matches_runtime = session_data
                .read()
                .unwrap()
                .as_ref()
                .is_some_and(|session| session.runtime_id == runtime_id);
            if !matches_runtime {
                answer_before_registration(
                    &receiver,
                    #[cfg(windows)]
                    reply_stream,
                    ServerToClientMsg::LogError {
                        lines: vec![
                            "The selected session has restarted. Select the item again.".into()
                        ],
                    },
                );
                return Ok(());
            }
            match action {
                Some(action) => ClientToServerMsg::Action {
                    action,
                    terminal_id: None,
                    client_id: None,
                    is_cli_client: true,
                },
                None => ClientToServerMsg::KillSession,
            }
        },
        instruction => instruction,
    };

    match first_instruction {
        ClientToServerMsg::ConnStatus => {
            answer_before_registration(
                &receiver,
                #[cfg(windows)]
                reply_stream,
                ServerToClientMsg::Connected,
            );
            Ok(())
        },
        ClientToServerMsg::RequestSessionAttention {
            include_command_text,
        } => {
            let senders = session_data
                .read()
                .unwrap()
                .as_ref()
                .map(|s| s.senders.clone());
            let attention = senders
                .map(|senders| {
                    crate::session_link::local_session_attention(&senders, include_command_text)
                })
                .unwrap_or_default();
            answer_before_registration(
                &receiver,
                #[cfg(windows)]
                reply_stream,
                ServerToClientMsg::SessionAttention { attention },
            );
            Ok(())
        },
        ClientToServerMsg::RequestSessionPreview {
            tab_index,
            pane_id,
            anchor,
        } => {
            let senders = session_data
                .read()
                .unwrap()
                .as_ref()
                .map(|s| s.senders.clone());
            let preview = crate::session_previews::answer_preview_request(
                senders.as_ref(),
                tab_index,
                pane_id,
                anchor,
            );
            answer_before_registration(
                &receiver,
                #[cfg(windows)]
                reply_stream,
                ServerToClientMsg::SessionPreview { preview },
            );
            Ok(())
        },
        ClientToServerMsg::PeerAttentionChanged {
            session_name,
            attention,
        } => {
            if let Some(session_data) = session_data.read().unwrap().as_ref() {
                let _ = session_data
                    .senders
                    .send_to_background_jobs(BackgroundJob::PeerAttention(
                        crate::attention::peers::PeerAttentionJob::PeerChanged {
                            session_name,
                            attention,
                        },
                    ));
            }
            answer_before_registration(
                &receiver,
                #[cfg(windows)]
                reply_stream,
                ServerToClientMsg::Connected,
            );
            Ok(())
        },
        ClientToServerMsg::PaneMirror { payload } => {
            crate::pane_mirror::source::serve_mirror_connection(
                session_data,
                receiver,
                #[cfg(windows)]
                reply_stream,
                payload,
            );
            Ok(())
        },
        first_instruction => {
            return handle_client_connection(
                session_data,
                session_state,
                os_input,
                to_server,
                receiver,
                first_instruction,
                #[cfg(windows)]
                reply_stream,
            );
        },
    }
}

fn answer_before_registration(
    receiver: &IpcReceiverWithContext<ClientToServerMsg>,
    #[cfg(windows)] reply_stream: interprocess::local_socket::Stream,
    message: ServerToClientMsg,
) {
    #[cfg(windows)]
    let mut sender = {
        let _ = receiver;
        tessera_utils::ipc::IpcSenderWithContext::<ServerToClientMsg>::new(reply_stream)
    };
    #[cfg(not(windows))]
    let mut sender = receiver.get_sender::<ServerToClientMsg>();
    let _ = sender.send_server_msg(message);
}

fn handle_client_connection(
    session_data: Arc<RwLock<Option<SessionMetaData>>>,
    session_state: Arc<RwLock<SessionState>>,
    mut os_input: Box<dyn ServerOsApi>,
    to_server: SenderWithContext<ServerInstruction>,
    receiver: IpcReceiverWithContext<ClientToServerMsg>,
    first_instruction: ClientToServerMsg,
    #[cfg(windows)] reply_stream: interprocess::local_socket::Stream,
) -> Result<()> {
    let client_id = {
        let mut state = session_state.write().unwrap();
        let client_id = state.new_client();
        if matches!(
            &first_instruction,
            ClientToServerMsg::FirstClientConnected { cli_assets }
                | ClientToServerMsg::AttachClient { cli_assets, .. }
                if cli_assets.supports_exact_session_switch
        ) {
            state.exact_session_switch_clients.insert(client_id);
        }
        client_id
    };

    #[cfg(windows)]
    let registered = os_input.register_client_with_reply(client_id, reply_stream);
    #[cfg(not(windows))]
    let registered = os_input.register_client(client_id, &receiver);

    if let Err(err) = registered {
        log::error!("Failed to register client {}: {:?}", client_id, err);
        let _ = session_state.write().unwrap().remove_client(client_id);
        return Ok(());
    }
    if matches!(
        &first_instruction,
        ClientToServerMsg::FirstClientConnected { .. } | ClientToServerMsg::AttachClient { .. }
    ) {
        let _ = os_input.send_to_client(client_id, ServerToClientMsg::ConnectedWithHostPaste);
    }

    route_thread_main(
        session_data,
        session_state,
        os_input,
        to_server,
        receiver,
        client_id,
        Some(first_instruction),
    )
}

#[cfg(unix)]
use tessera_utils::sessions::SessionSocketOwnership as SocketOwnership;

#[cfg(not(unix))]
struct SocketOwnership;

#[cfg(not(unix))]
impl SocketOwnership {
    // Windows refuses to create a second pipe with the same name and writes the marker file only
    // after a successful bind, so no lock is needed.
    fn acquire(_socket_path: &Path) -> std::io::Result<Self> {
        Ok(SocketOwnership)
    }

    fn release(self) {}
}

/// The server's socket path. Only a server that bound the socket may remove it on exit: a server
/// that lost a bind race to another server must leave the winner's socket alone.
#[derive(Clone)]
struct ServerSocket {
    path: Arc<std::sync::Mutex<PathBuf>>,
    ownership: Arc<std::sync::Mutex<Option<SocketOwnership>>>,
}

impl ServerSocket {
    fn new(path: PathBuf) -> Self {
        ServerSocket {
            path: Arc::new(std::sync::Mutex::new(path)),
            ownership: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    fn path(&self) -> PathBuf {
        self.path.lock().unwrap().clone()
    }

    fn bind(
        &self,
        deadline: Option<WorktreeHandoffDeadline>,
    ) -> std::io::Result<interprocess::local_socket::Listener> {
        let mut owned = self.ownership.lock().unwrap();
        if let Some(deadline) = deadline {
            deadline.remaining()?;
        }
        let path = self.path();
        let ownership = SocketOwnership::acquire(&path)?;
        drop(std::fs::remove_file(&path));
        let listener = tessera_utils::consts::ipc_bind(&path)?;
        *owned = Some(ownership);
        Ok(listener)
    }

    fn rename(&self, new_path: PathBuf) -> std::io::Result<()> {
        let mut ownership = self.ownership.lock().unwrap();
        let mut path = self.path.lock().unwrap();
        if *path == new_path {
            return Ok(());
        }
        if ownership.is_none() {
            *path = new_path;
            return Ok(());
        }
        if cfg!(windows) {
            // A pipe keeps the name it was created with. Moving only its marker file would list
            // the session under a name nobody can connect to, so it stays at its old path.
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "a named pipe can't be renamed, so the session keeps its socket",
            ));
        }
        let new_ownership = SocketOwnership::acquire(&new_path)?;
        if let Err(e) = std::fs::rename(&*path, &new_path) {
            new_ownership.release();
            return Err(e);
        }
        if let Some(old_ownership) = ownership.replace(new_ownership) {
            old_ownership.release();
        }
        *path = new_path;
        Ok(())
    }

    fn remove_on_exit(&self) {
        if let Some(ownership) = self.ownership.lock().unwrap().take() {
            drop(std::fs::remove_file(self.path()));
            ownership.release();
        }
    }
}

#[cfg(test)]
mod server_socket_tests {
    use super::*;

    #[test]
    fn a_server_that_never_bound_the_socket_leaves_the_winners_socket_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session");
        let winner = ServerSocket::new(path.clone());
        let _winner_listener = winner.bind(None).unwrap();

        let loser = ServerSocket::new(path.clone());
        loser.remove_on_exit();

        assert!(path.exists());
    }

    #[test]
    fn the_server_that_bound_the_socket_removes_it_on_exit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session");
        let server = ServerSocket::new(path.clone());
        let _listener = server.bind(None).unwrap();
        assert!(path.exists());

        server.remove_on_exit();

        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_second_server_cannot_take_over_the_socket_of_a_running_server() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session");
        let winner = ServerSocket::new(path.clone());
        let _winner_listener = winner.bind(None).unwrap();

        let loser = ServerSocket::new(path.clone());
        let error = loser.bind(None).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
        loser.remove_on_exit();

        assert!(path.exists());
        assert!(tessera_utils::consts::ipc_connect(&path).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn acquiring_socket_ownership_preserves_lock_file_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session");
        let lock_path = SocketOwnership::lock_path(&path).unwrap();
        let sentinel = b"existing ownership metadata";
        std::fs::write(&lock_path, sentinel).unwrap();
        let owner = SocketOwnership::acquire(&path).unwrap();
        assert_eq!(std::fs::read(&lock_path).unwrap(), sentinel);
        let error = SocketOwnership::acquire(&path)
            .err()
            .expect("the held lock must reject a second owner");
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
        assert_eq!(std::fs::read(&lock_path).unwrap(), sentinel);
        owner.release();
        assert!(!lock_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_leftover_socket_file_without_a_running_server_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session");
        std::fs::write(&path, "").unwrap();

        let server = ServerSocket::new(path.clone());
        let _listener = server.bind(None).unwrap();

        assert!(tessera_utils::consts::ipc_connect(&path).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_new_server_can_bind_after_the_previous_one_exits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session");
        let first = ServerSocket::new(path.clone());
        let first_listener = first.bind(None).unwrap();
        drop(first_listener);
        first.remove_on_exit();
        assert!(!SocketOwnership::lock_path(&path).unwrap().exists());

        let second = ServerSocket::new(path.clone());
        let _second_listener = second.bind(None).unwrap();

        assert!(tessera_utils::consts::ipc_connect(&path).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn a_renamed_server_keeps_its_pipe_and_marker_where_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = dir.path().join("old-name");
        let new_path = dir.path().join("new-name");
        let server = ServerSocket::new(old_path.clone());
        let _listener = server.bind(None).unwrap();

        assert!(server.rename(new_path.clone()).is_err());

        assert_eq!(server.path(), old_path);
        assert!(old_path.exists());
        assert!(!new_path.exists());
        assert!(tessera_utils::consts::ipc_connect(&old_path).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_renamed_server_moves_its_socket_and_lock_and_removes_them_on_exit() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = dir.path().join("old-name");
        let new_path = dir.path().join("new-name");
        let server = ServerSocket::new(old_path.clone());
        let _listener = server.bind(None).unwrap();

        server.rename(new_path.clone()).unwrap();

        assert!(!old_path.exists());
        assert!(!SocketOwnership::lock_path(&old_path).unwrap().exists());
        assert!(new_path.exists());
        assert!(SocketOwnership::lock_path(&new_path).unwrap().exists());
        let other = ServerSocket::new(new_path.clone());
        assert_eq!(
            other.bind(None).unwrap_err().kind(),
            std::io::ErrorKind::AddrInUse
        );

        server.remove_on_exit();

        assert!(!old_path.exists());
        assert!(!new_path.exists());
        assert!(!SocketOwnership::lock_path(&new_path).unwrap().exists());
    }
}

pub fn start_server_impl(
    os_input: Box<dyn ServerOsApi>,
    socket_path: PathBuf,
    install_panic_hook: bool,
) {
    start_server_with_deadline(os_input, socket_path, install_panic_hook, None);
}

fn start_server_with_deadline(
    mut os_input: Box<dyn ServerOsApi>,
    socket_path: PathBuf,
    install_panic_hook: bool,
    deadline: Option<WorktreeHandoffDeadline>,
) {
    use tessera_utils::worktrees::WorktreeStore;

    envs::set_tessera("0".to_string());

    // The socket/pipe filename is the stable session id, decoupled from the
    // (renameable) display name. It is threaded into the per-session threads
    // (screen / pty / background_jobs) so they key the session-info cache and
    // the session index by id — NOT via a process-global, which would collide
    // between the many sessions an integration test runs in one process.
    let session_id = socket_path
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_default();
    envs::set_session_id(&session_id);
    // A managed checkout cannot be removed while any session worker still owns
    // it. Keep this lease until after session_data drains and socket removal.
    let lease = match deadline {
        Some(deadline) => deadline
            .git_deadline()
            .map_err(|error| error.to_string())
            .and_then(|git_deadline| WorktreeStore::runtime_lease_until(&session_id, git_deadline))
            .map(Some),
        None => WorktreeStore::runtime_lease_default(&session_id),
    };
    let leased_worktree = match lease {
        Ok(worktree) => worktree,
        Err(error) => {
            log::error!("Cannot start worktree session: {}", error);
            return;
        },
    };

    let retention = (!session_id.is_empty()
        && !tessera_utils::consts::is_internal_session_name(&session_id))
    .then(SavedSessions::default);
    let claim_wait = deadline.map(|deadline| deadline.remaining().unwrap_or_default());
    let (retention_lease, retention_claim_error) = match retention
        .as_ref()
        .map(|store| store.claim_for_startup(&session_id, claim_wait))
        .transpose()
    {
        Ok(lease) => (lease, None),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
            // Another daemon owns startup for this identity. Leave the
            // endpoint available so that daemon can serve the waiting client.
            log::debug!("Another server holds the saved-session lease for {session_id}");
            return;
        },
        Err(error) => {
            // Let a starting client reach the socket and receive an error.
            // Ordinary clients wait for their new server to bind.
            (None, Some(error))
        },
    };
    let mut stop_saved_session_maintenance = None;
    let session_was_resurrected = !session_id.is_empty()
        && tessera_utils::consts::session_layout_cache_file_name(&session_id).exists();

    let (to_server, server_receiver): ChannelWithContext<ServerInstruction> = channels::bounded(50);
    let to_server = SenderWithContext::new(to_server);
    let session_data: Arc<RwLock<Option<SessionMetaData>>> = Arc::new(RwLock::new(None));
    let session_state = Arc::new(RwLock::new(SessionState::new()));

    if install_panic_hook {
        std::panic::set_hook({
            use tessera_utils::errors::handle_panic;
            let to_server = to_server.clone();
            Box::new(move |info| {
                handle_panic(info, Some(&to_server));
            })
        });
    }

    let server_socket = ServerSocket::new(socket_path.clone());

    let _ = thread::Builder::new()
        .name("server_listener".to_string())
        .spawn({
            #[cfg(not(windows))]
            use interprocess::local_socket::prelude::*;
            #[cfg(unix)]
            use tessera_utils::shared::set_permissions;

            let os_input = os_input.clone();
            let session_data = session_data.clone();
            let session_state = session_state.clone();
            let to_server = to_server.clone();
            let socket_path = socket_path.clone();
            let server_socket = server_socket.clone();
            move || {
                let listener = match server_socket.bind(deadline) {
                    Ok(listener) => listener,
                    Err(err) => {
                        let message = format!(
                            "Failed to bind the session socket {}: {}",
                            socket_path.display(),
                            err
                        );
                        log::error!("{}", message);
                        let _ = to_server.send(ServerInstruction::Error(message));
                        return;
                    },
                };
                // set the sticky bit to avoid the socket file being potentially cleaned up
                // https://specifications.freedesktop.org/basedir-spec/basedir-spec-latest.html states that for XDG_RUNTIME_DIR:
                // "To ensure that your files are not removed, they should have their access time timestamp modified at least once every 6 hours of monotonic time or the 'sticky' bit should be set on the file. "
                // It is not guaranteed that all platforms allow setting the sticky bit on sockets!
                #[cfg(unix)]
                drop(set_permissions(&socket_path, 0o1700));

                #[cfg(windows)]
                let reply_listener = tessera_utils::consts::ipc_bind_reply(&socket_path).unwrap();

                if let Some(deadline) = deadline {
                    use std::io::{self, Write};
                    use tessera_utils::worktrees::WORKTREE_STARTUP_READY;

                    let ready = deadline.remaining().and_then(|_| {
                        let mut stdout = io::stdout().lock();
                        stdout.write_all(WORKTREE_STARTUP_READY)?;
                        stdout.flush()
                    });
                    if let Err(error) = ready {
                        let _ = to_server.send(ServerInstruction::Error(format!(
                            "Cannot confirm managed worktree server startup: {error}"
                        )));
                        return;
                    }
                }

                let route = |stream: interprocess::local_socket::Stream,
                             #[cfg(windows)] reply_stream: interprocess::local_socket::Stream| {
                    let os_input = os_input.clone();
                    let session_data = session_data.clone();
                    let session_state = session_state.clone();
                    let to_server = to_server.clone();
                    let spawn_result = thread::Builder::new()
                        .name("server_router".to_string())
                        .spawn(move || {
                            handle_new_connection(
                                session_data,
                                session_state,
                                os_input,
                                to_server,
                                stream,
                                #[cfg(windows)]
                                reply_stream,
                            )
                            .fatal()
                        });
                    if let Err(err) = spawn_result {
                        log::error!("Failed to spawn router thread: {:?}", err);
                    }
                };

                // On Windows, named pipes are half-duplex, so a connection has a separate reply
                // pipe for server→client messages. Its two pipes are accepted separately and
                // paired by the client process that connected them.
                #[cfg(windows)]
                {
                    for (stream, reply_stream) in
                        tessera_utils::pipe_pairs::accept_pairs(listener, reply_listener)
                    {
                        route(stream, reply_stream);
                    }
                }

                #[cfg(not(windows))]
                for stream in listener.incoming() {
                    match stream {
                        Ok(stream) => route(stream),
                        Err(err) => {
                            log::error!("Failed to accept connection: {:?}", err);
                            thread::sleep(ACCEPT_ERROR_BACKOFF);
                        },
                    }
                }
            }
        });

    let mut last_attached_client_count = 0;
    let mut last_has_inventory_view = false;
    let mut delete_session_on_exit = false;
    let mut last_host_program_status: Option<tessera_utils::attention::HostProgramStatus> = None;
    // The socket filename is the session id, not the (renameable) display name.
    let mut own_session_name = tessera_utils::sessions::display_name_for_session_id(&session_id);
    let mut client_histories: HashMap<ClientId, tessera_utils::session_history::SessionHistory> =
        HashMap::new();
    let mut last_detached_at_ms: Option<u64> = None;
    let mut startup_deadline = deadline;
    loop {
        let (attached_client_count, has_inventory_view) = {
            let state = session_state.read().unwrap();
            let attached = state.attached_client_count();
            (attached, attached > 0 || !state.watchers.is_empty())
        };
        if has_inventory_view != last_has_inventory_view {
            last_has_inventory_view = has_inventory_view;
            if let Some(session_data) = session_data.read().unwrap().as_ref() {
                let _ = session_data.senders.send_to_background_jobs(
                    BackgroundJob::SetLiveInventoryPolling(has_inventory_view),
                );
            }
        }
        if attached_client_count != last_attached_client_count {
            if attached_client_count == 0 && last_attached_client_count > 0 {
                last_detached_at_ms = Some(crate::attention::now_ms());
            }
            last_attached_client_count = attached_client_count;
            if let Some(session_data) = session_data.read().unwrap().as_ref() {
                let _ = session_data.senders.send_to_background_jobs(
                    BackgroundJob::SessionSuggestions(SessionSuggestionsJob::ClientCountChanged(
                        attached_client_count,
                    )),
                );
            }
        }
        let (instruction, mut err_ctx) = if let Some(deadline) = startup_deadline {
            let received = deadline
                .remaining()
                .ok()
                .and_then(|remaining| server_receiver.recv_timeout(remaining).ok());
            let Some(received) = received else {
                log::warn!("Worktree handoff timed out before the first interactive render");
                break;
            };
            received
        } else {
            server_receiver.recv().unwrap()
        };
        let instruction = match instruction {
            // Competing openers can reach the same listener with a startup
            // handshake. Once the session exists, later openers join it.
            ServerInstruction::FirstClientConnected(assets, id)
                if session_data.read().unwrap().is_some() =>
            {
                ServerInstruction::AttachClient(assets, None, None, id)
            },
            instruction => instruction,
        };
        err_ctx.add_call(ContextType::IPCServer((&instruction).into()));
        match instruction {
            ServerInstruction::FirstClientConnected(cli_assets, client_id) => {
                let expected_layout =
                    tessera_utils::consts::session_layout_cache_file_name(&session_id);
                let is_resumed_session =
                    match validate_startup_layout(&cli_assets, &expected_layout) {
                        Ok(resumed) => resumed,
                        Err(error) => {
                            let _ = os_input.send_to_client(
                                client_id,
                                ServerToClientMsg::Exit {
                                    exit_reason: ExitReason::Error(error.to_string()),
                                },
                            );
                            break;
                        },
                    };
                let host_terminal_env = cli_assets.host_terminal_env.clone();
                let switch_context = cli_assets.switch_context.clone().unwrap_or_default();
                let mut initial_panes = cli_assets.initial_panes.clone();
                let startup_config =
                    match FirstClientConfiguration::load(&cli_assets, startup_deadline) {
                        Ok(config) => config,
                        Err(error) => {
                            log::warn!(
                                "Could not load managed worktree startup configuration: {error}"
                            );
                            break;
                        },
                    };
                let FirstClientConfiguration {
                    config,
                    layout,
                    config_file_snapshot,
                    config_without_layout,
                    successfully_written_config,
                } = startup_config;
                let layout_is_welcome_screen = cli_assets.layout
                    == Some(LayoutInfo::BuiltIn("welcome".to_owned()))
                    || config.options.default_layout == Some(PathBuf::from("welcome"));

                let created_from_welcome_screen = switch_context.startup_card
                    == Some(tessera_utils::input::attention::StartupCard::Never);
                let runtime_config_options = match &cli_assets.configuration_options {
                    Some(configuration_options) => {
                        config.options.merge(configuration_options.clone())
                    },
                    None => config.options.clone(),
                };
                if let Some(error) = &retention_claim_error {
                    let message =
                        format!("Cannot claim the saved-session identity {session_id}: {error}");
                    let fresh_without_serialization = runtime_config_options.session_serialization
                        == Some(false)
                        && !is_resumed_session
                        && !session_was_resurrected
                        && leased_worktree.is_none()
                        && matches!(
                            error.kind(),
                            std::io::ErrorKind::NotADirectory
                                | std::io::ErrorKind::InvalidData
                                | std::io::ErrorKind::PermissionDenied
                                | std::io::ErrorKind::ReadOnlyFilesystem
                        )
                        && tessera_utils::consts::session_info_folder_for_session(&session_id)
                            .try_exists()
                            .is_ok_and(|exists| !exists);
                    if fresh_without_serialization {
                        log::warn!("Starting a session without saved-session retention: {message}");
                    } else {
                        let _ = os_input.send_to_client(
                            client_id,
                            ServerToClientMsg::Exit {
                                exit_reason: ExitReason::Error(message),
                            },
                        );
                        break;
                    }
                }

                let should_launch_setup_wizard =
                    runtime_config_options.show_setup_screen.unwrap_or(true)
                        && session_may_show_setup(
                            is_resumed_session,
                            layout_is_welcome_screen,
                            created_from_welcome_screen,
                            initial_panes
                                .as_ref()
                                .map(|p| !p.is_empty())
                                .unwrap_or(false),
                        )
                        && successfully_written_config;

                let client_attributes = ClientAttributes {
                    size: cli_assets.terminal_window_size,
                    style: Style {
                        colors: config
                            .theme_config(runtime_config_options.theme.as_ref())
                            .unwrap_or_else(Styling::default),
                        rounded_corners: config.ui.pane_frames.rounded_corners,
                        hide_session_name: config.ui.pane_frames.hide_session_name,
                        border_style: config.ui.pane_frames.resolved_border_style(),
                        floating_border_style: config
                            .ui
                            .pane_frames
                            .resolved_floating_border_style(),
                    },
                };

                let worktree_cwd = leased_worktree
                    .as_ref()
                    .map(|worktree| worktree.checkout().to_path_buf());
                let cwd = worktree_cwd
                    .clone()
                    .or_else(|| cli_assets.cwd.clone())
                    .or_else(|| runtime_config_options.default_cwd.clone());
                info!("FirstClientConnected: initializing session");
                let mut session = init_session(
                    os_input.clone(),
                    to_server.clone(),
                    crate::SessionStartup {
                        client_attributes: client_attributes.clone(),
                        config_options: Box::new(runtime_config_options.clone()),
                        layout: Box::new(layout.clone()),
                        cli_assets: cli_assets.clone(),
                        cwd: cwd.clone(),
                        config: config.clone(),
                        config_file_snapshot,
                        plugin_aliases: config.plugins.clone(),
                    },
                    client_id,
                    session_id.clone(),
                    retention.is_none() || retention_lease.is_some(),
                );
                if let Some(store) = retention.clone().filter(|_| retention_lease.is_some()) {
                    let _ = session
                        .senders
                        .send_to_background_jobs(BackgroundJob::RefreshSavedSessionUse);
                    let policy = runtime_config_options
                        .saved_session_limit
                        .unwrap_or(DEFAULT_SAVED_SESSION_LIMIT);
                    if let Err(error) = store.publish_limit(policy) {
                        log::warn!("Could not publish the saved session limit: {error}");
                    }
                    let (stop, shutdown) = std::sync::mpsc::channel();
                    stop_saved_session_maintenance = Some(stop);
                    start_saved_session_maintenance(
                        store,
                        Some((std::time::Duration::from_secs(15 * 60), shutdown)),
                    );
                }
                crate::worktree_jobs::schedule_history_maintenance();
                info!("FirstClientConnected: session initialized, spawning tabs");
                let mut runtime_configuration = config.clone();
                runtime_configuration.options = runtime_config_options.clone();
                session
                    .session_configuration
                    .set_saved_configuration(config.clone());
                if let Some(config_without_layout) = config_without_layout {
                    session
                        .session_configuration
                        .set_layout_settings(config_without_layout);
                }
                session
                    .session_configuration
                    .set_client_runtime_configuration(client_id, runtime_configuration);
                session
                    .senders
                    .send_to_screen(ScreenInstruction::UpdateDefaultPaneName(
                        Some(client_id),
                        runtime_config_options.default_pane_name.clone(),
                    ))
                    .unwrap();
                session.sync_redaction_policy();
                let default_input_mode = session
                    .session_configuration
                    .get_client_default_input_mode(&client_id);
                session
                    .current_input_modes
                    .insert(client_id, default_input_mode);

                *session_data.write().unwrap() = Some(session);
                session_state
                    .write()
                    .unwrap()
                    .set_client_data(client_id, client_attributes.size);

                session_data
                    .read()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .senders
                    .send_to_screen(ScreenInstruction::RecomputeTabSize(
                        client_id,
                        client_attributes.size,
                    ))
                    .unwrap();

                let default_shell = runtime_config_options.default_shell.map(|shell| {
                    TerminalAction::RunCommand(RunCommand {
                        command: shell,
                        cwd: worktree_cwd
                            .clone()
                            .or_else(|| config.options.default_cwd.clone()),
                        use_terminal_title: true,
                        ..Default::default()
                    })
                });
                let mut spawn_tabs = |tab_layout,
                                      floating_panes_layout,
                                      tab_name,
                                      swap_layouts,
                                      should_focus_tab| {
                    let initial_panes = if should_focus_tab {
                        initial_panes.take()
                    } else {
                        None
                    };
                    session_data
                        .read()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .senders
                        .send_to_screen(ScreenInstruction::NewTab(
                            cwd.clone(),
                            default_shell.clone(),
                            tab_layout,
                            floating_panes_layout,
                            tab_name,
                            swap_layouts,
                            initial_panes,
                            false, // block_on_first_terminal
                            should_focus_tab,
                            is_resumed_session,
                            client_id,
                            None,
                        ))
                        .unwrap()
                };

                let mut onboarding_pane = if is_resumed_session {
                    None
                } else {
                    onboarding_floating_pane(&Onboarding {
                        setup_wizard: should_launch_setup_wizard,

                        show_release_notes: runtime_config_options.show_release_notes,
                        show_startup_tips: runtime_config_options.show_startup_tips,
                        layout_is_welcome_screen,
                    })
                };
                if layout.has_tabs() {
                    let focused_tab_index = layout.focused_tab_index().unwrap_or(0);
                    for (tab_index, (tab_name, tab_layout, floating_panes_layout)) in
                        layout.tabs().into_iter().enumerate()
                    {
                        let should_focus_tab = tab_index == focused_tab_index;
                        let mut floating_panes_layout = floating_panes_layout.clone();
                        if should_focus_tab {
                            if let Some(pane) = onboarding_pane.take() {
                                floating_panes_layout.push(pane);
                            }
                        }
                        spawn_tabs(
                            Some(tab_layout.clone()),
                            floating_panes_layout,
                            tab_name,
                            (
                                Some(layout.swap_tiled_layouts.clone()),
                                Some(layout.swap_floating_layouts.clone()),
                            ),
                            should_focus_tab,
                        );
                    }
                } else {
                    let mut floating_panes =
                        layout.template.map(|t| t.1).clone().unwrap_or_default();
                    if let Some(pane) = onboarding_pane.take() {
                        floating_panes.push(pane);
                    }
                    spawn_tabs(
                        None,
                        floating_panes,
                        None,
                        (
                            Some(layout.swap_tiled_layouts.clone()),
                            Some(layout.swap_floating_layouts.clone()),
                        ),
                        true,
                    );
                }
                {
                    let rlock = session_data.read().unwrap();
                    let session_data = rlock.as_ref().unwrap();
                    let _ = session_data.senders.send_to_background_jobs(
                        BackgroundJob::SessionSuggestions(SessionSuggestionsJob::Configure {
                            config: config.session_suggestions.clone(),
                            startup_card: config.attention.startup_card(),
                            session_indicator: runtime_config_options
                                .session_indicator
                                .unwrap_or(true),
                        }),
                    );
                    let _ = session_data.senders.send_to_background_jobs(
                        BackgroundJob::SessionSuggestions(SessionSuggestionsJob::SessionStarted {
                            name: own_session_name.clone(),
                            cwd: cwd.clone().or_else(|| std::env::current_dir().ok()),
                            card_for_client: if !is_resumed_session && !layout_is_welcome_screen {
                                Some(client_id)
                            } else {
                                None
                            },
                            startup_card: switch_context.startup_card,
                        }),
                    );
                    report_attached_client_history(
                        &mut client_histories,
                        &session_data.senders,
                        client_id,
                        Some(&switch_context),
                        false,
                        None,
                    );
                    session_data
                        .senders
                        .send_to_plugin(PluginInstruction::AddClient(client_id))
                        .unwrap();
                    session_data
                        .senders
                        .send_to_screen(ScreenInstruction::SetClientHostTerminalEnv(
                            client_id,
                            host_terminal_env,
                        ))
                        .unwrap();
                }
            },
            ServerInstruction::AttachClient(
                cli_assets,
                tab_position_to_focus,
                pane_id_to_focus,
                client_id,
            ) => {
                let mut rlock = session_data.write().unwrap();
                let Some(session_data) = rlock.as_mut() else {
                    drop(rlock);
                    log::error!(
                        "Client {} tried to attach before the session finished starting",
                        client_id
                    );
                    let _ = os_input.send_to_client(
                        client_id,
                        ServerToClientMsg::Exit {
                            exit_reason: ExitReason::Error(
                                "The session is not ready yet, please try attaching again."
                                    .to_owned(),
                            ),
                        },
                    );
                    remove_client!(client_id, os_input, session_state, session_data);
                    continue;
                };
                if retention_lease.is_some() {
                    let _ = session_data
                        .senders
                        .send_to_background_jobs(BackgroundJob::RefreshSavedSessionUse);
                }
                let config = session_data.session_configuration.saved_config.clone();
                let host_terminal_env = cli_assets.host_terminal_env.clone();
                let is_a_reattach = !session_state
                    .read()
                    .unwrap()
                    .other_clients_are_attached(client_id);
                report_attached_client_history(
                    &mut client_histories,
                    &session_data.senders,
                    client_id,
                    cli_assets.switch_context.as_ref(),
                    is_a_reattach && pane_id_to_focus.is_none(),
                    last_detached_at_ms,
                );
                if cli_assets
                    .switch_context
                    .as_ref()
                    .map(|c| c.disconnect_others)
                    .unwrap_or(false)
                {
                    let _ = to_server.send(ServerInstruction::DisconnectAllClientsExcept(
                        client_id,
                        ExitReason::KickedByHost,
                    ));
                }
                let runtime_config_options =
                    options_for_attaching_client(&config.options, cli_assets.configuration_options);

                let client_attributes = ClientAttributes {
                    size: cli_assets.terminal_window_size,
                    style: Style {
                        colors: config
                            .theme_config(runtime_config_options.theme.as_ref())
                            .unwrap_or_else(Styling::default),
                        rounded_corners: config.ui.pane_frames.rounded_corners,
                        hide_session_name: config.ui.pane_frames.hide_session_name,
                        border_style: config.ui.pane_frames.resolved_border_style(),
                        floating_border_style: config
                            .ui
                            .pane_frames
                            .resolved_floating_border_style(),
                    },
                };

                let mut runtime_configuration = config.clone();
                runtime_configuration.options = runtime_config_options.clone();
                session_data
                    .session_configuration
                    .set_client_runtime_configuration(client_id, runtime_configuration);
                session_data
                    .senders
                    .send_to_screen(ScreenInstruction::UpdateDefaultPaneName(
                        Some(client_id),
                        runtime_config_options.default_pane_name.clone(),
                    ))
                    .unwrap();
                session_data.sync_redaction_policy();

                let default_input_mode = session_data
                    .session_configuration
                    .get_client_default_input_mode(&client_id);
                session_data
                    .current_input_modes
                    .insert(client_id, default_input_mode);

                session_state
                    .write()
                    .unwrap()
                    .set_client_data(client_id, client_attributes.size);

                session_data
                    .senders
                    .send_to_screen(ScreenInstruction::SetClientHostTerminalEnv(
                        client_id,
                        host_terminal_env,
                    ))
                    .unwrap();
                session_data
                    .senders
                    .send_to_screen(ScreenInstruction::AddClient(
                        client_id,
                        client_attributes.size,
                        tab_position_to_focus,
                        pane_id_to_focus,
                    ))
                    .unwrap();
                session_data
                    .senders
                    .send_to_plugin(PluginInstruction::AddClient(client_id))
                    .unwrap();
                let client_configuration = session_data
                    .session_configuration
                    .get_client_configuration(&client_id);
                if client_configuration.has_command_line_keybinds() {
                    session_data.propagate_configuration_changes(
                        vec![(client_id, client_configuration)],
                        false,
                    );
                }
                let default_mode = default_input_mode;
                // ModeUpdate broadcast is handled by the screen thread via
                // change_mode() -> update_input_modes()
                session_data
                    .senders
                    .send_to_screen(ScreenInstruction::ChangeMode(
                        default_mode,
                        Some(default_mode),
                        client_id,
                        None,
                    ))
                    .unwrap();
                if last_host_program_status.is_some() {
                    let _ = os_input.send_to_client(
                        client_id,
                        ServerToClientMsg::HostProgramStatus {
                            status: last_host_program_status.clone(),
                        },
                    );
                }
            },
            ServerInstruction::AttachWatcherClient(client_id, terminal_size) => {
                // the client_id was inserted into clients upon ipc tunnel initialization
                // now that it identified itself as a watcher, we need to convert it

                // Convert to watcher in SessionState (needed for input filtering in route.rs)
                session_state
                    .write()
                    .unwrap()
                    .convert_client_to_watcher(client_id);

                // Also notify Screen to add this as a watcher client (for rendering) with the terminal size
                session_data
                    .write()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .senders
                    .send_to_screen(ScreenInstruction::AddWatcherClient(
                        client_id,
                        terminal_size,
                    ))
                    .unwrap();
            },
            ServerInstruction::UnblockInputThread => {
                let client_ids = session_state.read().unwrap().input_unblock_clients();
                for client_id in client_ids {
                    send_to_client!(
                        client_id,
                        os_input,
                        ServerToClientMsg::UnblockInputThread,
                        session_state,
                        session_data
                    );
                }
            },
            ServerInstruction::UnblockCliPipeInput(pipe_name, exit_code) => {
                let pipe = session_state.read().unwrap().get_pipe(&pipe_name);
                match pipe {
                    Some(client_id) => {
                        send_to_client!(
                            client_id,
                            os_input,
                            ServerToClientMsg::UnblockCliPipeInput {
                                pipe_name: pipe_name.clone(),
                                exit_code,
                            },
                            session_state,
                            session_data
                        );
                    },
                    None => {
                        // send to all clients, this pipe might not have been associated yet
                        let client_ids = session_state.read().unwrap().client_ids();
                        for client_id in client_ids {
                            send_to_client!(
                                client_id,
                                os_input,
                                ServerToClientMsg::UnblockCliPipeInput {
                                    pipe_name: pipe_name.clone(),
                                    exit_code,
                                },
                                session_state,
                                session_data
                            );
                        }
                    },
                }
            },
            ServerInstruction::CliPipeOutput(pipe_name, output) => {
                let pipe = session_state.read().unwrap().get_pipe(&pipe_name);
                match pipe {
                    Some(client_id) => {
                        send_to_client!(
                            client_id,
                            os_input,
                            ServerToClientMsg::CliPipeOutput {
                                pipe_name: pipe_name.clone(),
                                output: output.clone()
                            },
                            session_state,
                            session_data
                        );
                    },
                    None => {
                        // send to all clients, this pipe might not have been associated yet
                        let client_ids = session_state.read().unwrap().client_ids();
                        for client_id in client_ids {
                            send_to_client!(
                                client_id,
                                os_input,
                                ServerToClientMsg::CliPipeOutput {
                                    pipe_name: pipe_name.clone(),
                                    output: output.clone()
                                },
                                session_state,
                                session_data
                            );
                        }
                    },
                }
            },
            ServerInstruction::ClientExit(client_id, completion_tx) => {
                client_histories.remove(&client_id);
                let _ = os_input.send_to_client(
                    client_id,
                    ServerToClientMsg::Exit {
                        exit_reason: ExitReason::NormalDetached,
                    },
                );

                // Check if this is a watcher
                let is_watcher = session_state.read().unwrap().is_watcher(&client_id);
                if is_watcher {
                    // Remove from SessionState watchers set
                    session_state.write().unwrap().remove_watcher(client_id);

                    // Also notify Screen to remove watcher
                    if let Some(session_data) = session_data.write().unwrap().as_ref() {
                        let _ = session_data
                            .senders
                            .send_to_screen(ScreenInstruction::RemoveWatcherClient(client_id));
                    }

                    os_input.remove_client(client_id).unwrap();
                } else {
                    if let Some(session_data) = session_data.write().unwrap().as_mut() {
                        session_data.remove_key_passthrough_client(client_id);
                    }
                    // Handle regular client removal
                    remove_client!(client_id, os_input, session_state, session_data);
                    drop(completion_tx); // prevent deadlock with route thread
                    if let Some(session_data) = session_data.write().unwrap().as_mut() {
                        session_data.session_configuration.remove_client(&client_id);
                        session_data.sync_redaction_policy();
                        let _ = session_data
                            .senders
                            .send_to_screen(ScreenInstruction::RemoveClient(client_id));
                        let _ = session_data
                            .senders
                            .send_to_plugin(PluginInstruction::RemoveClient(client_id));
                    }
                    if !session_state.read().unwrap().active_clients_are_connected() {
                        *session_data.write().unwrap() = None;
                        let client_ids_to_cleanup: Vec<ClientId> = session_state
                            .read()
                            .unwrap()
                            .clients
                            .keys()
                            .copied()
                            .collect();
                        // these are just the pipes
                        for client_id in client_ids_to_cleanup {
                            remove_client!(client_id, os_input, session_state, session_data);
                        }

                        let watcher_client_ids: Vec<ClientId> =
                            session_state.read().unwrap().watcher_client_ids();
                        for watcher_id in watcher_client_ids {
                            let _ = os_input.send_to_client(
                                watcher_id,
                                ServerToClientMsg::Exit {
                                    exit_reason: ExitReason::NormalDetached,
                                },
                            );
                        }

                        break;
                    }
                }
            },
            ServerInstruction::RemoveClient(client_id) => {
                client_histories.remove(&client_id);
                // Check if this is a watcher
                let is_watcher = session_state.read().unwrap().is_watcher(&client_id);
                if is_watcher {
                    // Remove from SessionState watchers set
                    session_state.write().unwrap().remove_watcher(client_id);

                    // Also notify Screen to remove watcher
                    if let Some(session_data) = session_data.write().unwrap().as_ref() {
                        let _ = session_data
                            .senders
                            .send_to_screen(ScreenInstruction::RemoveWatcherClient(client_id));
                    }

                    os_input.remove_client(client_id).unwrap();
                } else {
                    if let Some(session_data) = session_data.write().unwrap().as_mut() {
                        session_data.remove_key_passthrough_client(client_id);
                    }
                    // Handle regular client removal
                    remove_client!(client_id, os_input, session_state, session_data);
                    if let Some(session_data) = session_data.write().unwrap().as_mut() {
                        session_data.session_configuration.remove_client(&client_id);
                        session_data.sync_redaction_policy();
                        let _ = session_data
                            .senders
                            .send_to_screen(ScreenInstruction::RemoveClient(client_id));
                        let _ = session_data
                            .senders
                            .send_to_plugin(PluginInstruction::RemoveClient(client_id));
                    }
                }
            },
            instruction @ (ServerInstruction::KillSession | ServerInstruction::QuitSession(_)) => {
                if let Some(worker) = session_data
                    .read()
                    .unwrap()
                    .as_ref()
                    .and_then(|session| session.worktree_worker.as_ref())
                {
                    worker.stop_admission();
                }
                let intentional_client = match instruction {
                    ServerInstruction::QuitSession(client_id) => Some(client_id),
                    _ => None,
                };
                let client_ids = session_state.read().unwrap().client_ids();
                for client_id in client_ids {
                    let _ = os_input.send_to_client(
                        client_id,
                        ServerToClientMsg::Exit {
                            exit_reason: if intentional_client == Some(client_id) {
                                ExitReason::IntentionalQuit
                            } else {
                                ExitReason::Normal
                            },
                        },
                    );
                    remove_client!(client_id, os_input, session_state, session_data);
                }
                break;
            },
            ServerInstruction::DisconnectAllClientsExcept(client_id, exit_reason) => {
                let client_ids: Vec<ClientId> = session_state
                    .read()
                    .unwrap()
                    .client_ids()
                    .iter()
                    .copied()
                    .filter(|c| c != &client_id)
                    .collect();
                for client_id in client_ids {
                    if let Some(session_data) = session_data.write().unwrap().as_mut() {
                        session_data.remove_key_passthrough_client(client_id);
                    }
                    let _ = os_input.send_to_client(
                        client_id,
                        ServerToClientMsg::Exit {
                            exit_reason: exit_reason.clone(),
                        },
                    );
                    remove_client!(client_id, os_input, session_state, session_data);
                }
            },
            ServerInstruction::DetachSession(client_ids, completion_tx) => {
                for client_id in &client_ids {
                    if let Some(session_data) = session_data.write().unwrap().as_mut() {
                        session_data.remove_key_passthrough_client(*client_id);
                    }
                    let _ = os_input.send_to_client(
                        *client_id,
                        ServerToClientMsg::Exit {
                            exit_reason: ExitReason::NormalDetached,
                        },
                    );
                    remove_client!(*client_id, os_input, session_state, session_data);
                }
                drop(completion_tx); // we do this here explicitly to signal that the clients have
                                     // already disconnected and to prevent a deadlock below caused
                                     // by us having to wait for session_data to send cleanup
                                     // signals to the various threads
                for client_id in client_ids {
                    if let Some(session_data) = session_data.write().unwrap().as_mut() {
                        session_data.session_configuration.remove_client(&client_id);
                        session_data.sync_redaction_policy();
                        let _ = session_data
                            .senders
                            .send_to_screen(ScreenInstruction::RemoveClient(client_id));
                        let _ = session_data
                            .senders
                            .send_to_plugin(PluginInstruction::RemoveClient(client_id));
                    }
                }
            },
            ServerInstruction::Render(serialized_output) => {
                let client_ids = session_state.read().unwrap().client_ids();
                // If `Some(_)`- unwrap it and forward it to the clients to render.
                // If `None`- Send an exit instruction. This is the case when a user closes the last Tab/Pane.
                if let Some(output) = serialized_output {
                    for (client_id, content) in output {
                        let msg = ServerToClientMsg::Render { content };
                        send_to_client!(client_id, os_input, msg, session_state, session_data);
                        if startup_deadline.is_some()
                            && session_state
                                .read()
                                .unwrap()
                                .has_interactive_client(client_id)
                        {
                            startup_deadline = None;
                        }
                    }
                } else {
                    // Session is exiting - disconnect all regular clients
                    for client_id in client_ids {
                        let _ = os_input.send_to_client(
                            client_id,
                            ServerToClientMsg::Exit {
                                exit_reason: ExitReason::Normal,
                            },
                        );
                        remove_client!(client_id, os_input, session_state, session_data);
                    }

                    // Also disconnect all watchers
                    let watcher_ids: Vec<ClientId> = session_state
                        .read()
                        .unwrap()
                        .watchers
                        .keys()
                        .copied()
                        .collect();
                    for watcher_id in watcher_ids {
                        let _ = os_input.send_to_client(
                            watcher_id,
                            ServerToClientMsg::Exit {
                                exit_reason: ExitReason::Normal,
                            },
                        );
                        remove_client!(watcher_id, os_input, session_state, session_data);
                    }
                    break;
                }
            },
            ServerInstruction::Error(backtrace) => {
                let client_ids = session_state.read().unwrap().client_ids();
                for client_id in client_ids {
                    let _ = os_input.send_to_client(
                        client_id,
                        ServerToClientMsg::Exit {
                            exit_reason: ExitReason::Error(backtrace.clone()),
                        },
                    );
                    remove_client!(client_id, os_input, session_state, session_data);
                }
                break;
            },
            ServerInstruction::ConnStatus(client_id) => {
                let _ = os_input.send_to_client(client_id, ServerToClientMsg::Connected);
            },
            ServerInstruction::Log(
                lines_to_log,
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything waiting
                                // for it
            ) => {
                send_to_client!(
                    client_id,
                    os_input,
                    ServerToClientMsg::Log {
                        lines: lines_to_log
                    },
                    session_state,
                    session_data
                );
            },
            ServerInstruction::LogError(
                lines_to_log,
                client_id,
                _completion_tx, // the action ends here, dropping this will release anything waiting
                                // for it
            ) => {
                send_to_client!(
                    client_id,
                    os_input,
                    ServerToClientMsg::LogError {
                        lines: lines_to_log
                    },
                    session_state,
                    session_data
                );
            },
            ServerInstruction::SessionRenamed(new_name) => {
                if let Err(e) =
                    server_socket.rename(tessera_utils::consts::session_socket_path(&new_name))
                {
                    log::error!("Failed to rename ipc socket: {:?}", e);
                }
                rename_in_client_histories(&mut client_histories, &own_session_name, &new_name);
                own_session_name = new_name;
            },
            ServerInstruction::TerminalCommandSubmitted => {
                if let Some(session_data) = session_data.read().unwrap().as_ref() {
                    session_data
                        .terminal_command_submitted
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
            },
            ServerInstruction::SwitchSession(ref target, client_id, mut completion)
            | ServerInstruction::SwitchSessionAndCloseCurrent(
                ref target,
                client_id,
                mut completion,
            ) if !session_state
                .read()
                .unwrap()
                .permits_session_switch(target, client_id) =>
            {
                let message =
                    "Update the Tessera client to switch to the selected running session.";
                if let Some(completion) = completion.as_mut() {
                    completion.set_error_message(message.to_owned());
                }
                if let Some(session) = session_data.read().unwrap().as_ref() {
                    let _ = session
                        .senders
                        .send_to_plugin(PluginInstruction::PromptRequest {
                            caller: PromptCaller::exact_switch_error(client_id),
                            owner_client_id: client_id,
                            caller_pane_id: None,
                            request: tessera_utils::prompt::PromptRequest::info(
                                "Could not switch sessions",
                                message,
                            ),
                        });
                }
            },
            ServerInstruction::SwitchSessionAndCloseCurrent(
                connect_to_session,
                client_id,
                completion_tx,
            ) => {
                let can_close_source = can_close_source_for_switch(
                    &connect_to_session,
                    &session_id,
                    &own_session_name,
                );
                let command_was_run = session_data
                    .read()
                    .unwrap()
                    .as_ref()
                    .map(|s| {
                        s.terminal_command_submitted
                            .load(std::sync::atomic::Ordering::SeqCst)
                    })
                    .unwrap_or(true);
                let other_clients_attached = session_state
                    .read()
                    .unwrap()
                    .other_clients_are_attached(client_id);
                let _ = to_server.send(ServerInstruction::SwitchSession(
                    connect_to_session,
                    client_id,
                    completion_tx,
                ));
                if can_close_source
                    && !command_was_run
                    && !other_clients_attached
                    && !session_was_resurrected
                {
                    delete_session_on_exit = true;
                    let _ = to_server.send(ServerInstruction::KillSession);
                }
            },
            ServerInstruction::HistoryMove(history_move, client_id, completion_tx) => {
                let live_sessions = session_data
                    .read()
                    .unwrap()
                    .as_ref()
                    .map(|s| s.live_sessions.clone())
                    .unwrap_or_default();
                match history_move_switch(
                    &mut client_histories,
                    &own_session_name,
                    &live_sessions,
                    history_move,
                    client_id,
                ) {
                    Ok(HistoryStep::Switch(connect_to_session)) => {
                        let _ = to_server.send(ServerInstruction::SwitchSession(
                            *connect_to_session,
                            client_id,
                            completion_tx,
                        ));
                    },
                    Ok(HistoryStep::GoHome) => {
                        let _ = to_server.send(ServerInstruction::DetachSession(
                            vec![client_id],
                            completion_tx,
                        ));
                    },
                    Err(history) => {
                        if let Some(session_data) = session_data.read().unwrap().as_ref() {
                            let _ = session_data.senders.send_to_screen(
                                ScreenInstruction::UpdateClientSessionHistory {
                                    client_id,
                                    history,
                                },
                            );
                        }
                        drop(completion_tx);
                    },
                }
            },
            ServerInstruction::SwitchSession(mut connect_to_session, client_id, completion_tx) => {
                if connect_to_session.managed_worktree_id.is_some()
                    && !session_state
                        .read()
                        .unwrap()
                        .has_interactive_client(client_id)
                {
                    drop(completion_tx);
                    continue;
                }
                if switch_targets_current_session(
                    &connect_to_session,
                    &session_id,
                    &own_session_name,
                ) {
                    log::error!("Cannot attach to same session");
                } else {
                    attach_switch_context(
                        &mut connect_to_session,
                        &mut client_histories,
                        &own_session_name,
                        client_id,
                    );
                    let layout_dir = session_data
                        .read()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .session_configuration
                        .get_client_configuration(&client_id)
                        .options
                        .layout_dir
                        .or_else(default_layout_dir);
                    if let Some(layout_dir) = layout_dir {
                        connect_to_session.apply_layout_dir(&layout_dir);
                    }

                    send_to_client!(
                        client_id,
                        os_input,
                        ServerToClientMsg::SwitchSession { connect_to_session },
                        session_state,
                        session_data
                    );
                    remove_client!(client_id, os_input, session_state, session_data);
                    drop(completion_tx); // do not deadlock with route thread

                    if let Some(session_data) = session_data.write().unwrap().as_mut() {
                        session_data.session_configuration.remove_client(&client_id);
                        session_data.sync_redaction_policy();
                    }
                    session_data
                        .write()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .senders
                        .send_to_screen(ScreenInstruction::RemoveClient(client_id))
                        .unwrap();
                    session_data
                        .write()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .senders
                        .send_to_plugin(PluginInstruction::RemoveClient(client_id))
                        .unwrap();
                }
            },
            ServerInstruction::AssociatePipeWithClient { pipe_id, client_id } => {
                session_state
                    .write()
                    .unwrap()
                    .associate_pipe_with_client(pipe_id, client_id);
            },
            ServerInstruction::ChangeMode(client_id, input_mode, completion) => {
                let mut session_data = session_data.write().unwrap();
                let session_data = session_data.as_mut().unwrap();
                let base_mode = session_data
                    .session_configuration
                    .get_client_default_input_mode(&client_id);
                session_data
                    .current_input_modes
                    .insert(client_id, input_mode);
                session_data
                    .senders
                    .send_to_screen(ScreenInstruction::ChangeMode(
                        input_mode,
                        Some(base_mode),
                        client_id,
                        completion,
                    ))
                    .unwrap();
            },
            ServerInstruction::ChangeModeForAllClients(input_mode) => {
                session_data
                    .write()
                    .unwrap()
                    .as_mut()
                    .unwrap()
                    .change_mode_for_all_clients(input_mode);
            },
            ServerInstruction::Reconfigure {
                client_id,
                config,
                write_config_to_disk,
            } => {
                let config_before = client_configuration(&session_data, client_id);
                let (new_config, runtime_config_changed) = session_data
                    .write()
                    .unwrap()
                    .as_mut()
                    .unwrap()
                    .session_configuration
                    .reconfigure_runtime_config(&client_id, config);
                apply_runtime_change(
                    config_before,
                    new_config,
                    write_config_to_disk,
                    runtime_config_changed,
                    &session_data,
                    client_id,
                );
            },
            ServerInstruction::ConfigWrittenToDisk(new_config) => {
                apply_new_saved_config(*new_config, &session_data);
                let client_ids = session_state.read().unwrap().client_ids();
                for client_id in client_ids {
                    send_to_client!(
                        client_id,
                        os_input,
                        ServerToClientMsg::ConfigFileUpdated,
                        session_state,
                        session_data
                    );
                }
            },
            ServerInstruction::AdoptSessionHistory(client_id, history) => {
                let merged = adopt_client_history(
                    &mut client_histories,
                    &own_session_name,
                    client_id,
                    history,
                );
                if let Some(session_data) = session_data.read().unwrap().as_ref() {
                    let _ = session_data.senders.send_to_screen(
                        ScreenInstruction::UpdateClientSessionHistory {
                            client_id,
                            history: merged,
                        },
                    );
                }
            },
            ServerInstruction::FailedToWriteConfigToDisk(_client_id, file_path) => {
                send_to_plugin_thread(
                    &session_data,
                    PluginInstruction::FailedToWriteConfigToDisk { file_path },
                );
            },
            ServerInstruction::ReadConfig {
                client_id,
                response_channel,
            } => {
                let snapshot = session_data
                    .read()
                    .unwrap()
                    .as_ref()
                    .map(|session_data| session_data.config_snapshot_for(client_id));
                if let Some(snapshot) = snapshot {
                    let _ = response_channel.send(snapshot);
                }
            },
            ServerInstruction::CreateWorktreeInBackground {
                client_id,
                startup_cwd,
                plugin_cwd,
                branch,
                updates,
            } => {
                let is_connected = session_state
                    .read()
                    .unwrap()
                    .client_ids()
                    .contains(&client_id);
                let mut session = session_data.write().unwrap();
                if let Some(session) = session.as_mut().filter(|_| is_connected) {
                    let source_cwd = match worktree_jobs::snapshot_source_folder(
                        &session_id,
                        startup_cwd,
                        plugin_cwd,
                    ) {
                        Ok(folder) => folder,
                        Err(error) => {
                            updates.reject(error);
                            continue;
                        },
                    };
                    let directory = session
                        .session_configuration
                        .get_client_configuration(&client_id)
                        .options
                        .worktree_dir;
                    let worker = match session.ensure_worktree_worker() {
                        Ok(worker) => worker,
                        Err(error) => {
                            updates.reject(format!("Could not start worktree checkout: {error}"));
                            continue;
                        },
                    };
                    worker.submit_checkout(
                        worktree_jobs::CheckoutRequest {
                            source_id: session_id.clone(),
                            source_name: own_session_name.clone(),
                            source_cwd,
                            branch,
                            directory,
                        },
                        updates,
                    );
                } else {
                    updates.reject("The source session is closing.".into());
                }
            },
            ServerInstruction::RunWorktreeOperationInBackground {
                client_id,
                source_cwd,
                operation,
                updates,
            } => {
                let connected = session_state
                    .read()
                    .unwrap()
                    .has_interactive_client(client_id);
                let mut session = session_data.write().unwrap();
                if let Some(session) = session.as_mut().filter(|_| connected) {
                    let background_jobs = session.senders.to_background_jobs.clone();
                    match session.ensure_worktree_worker() {
                        Ok(worker) => worker.submit_operation(
                            worktree_jobs::OperationRequest {
                                source_id: session_id.clone(),
                                source_name: own_session_name.clone(),
                                source_cwd,
                                operation,
                            },
                            updates,
                            background_jobs,
                        ),
                        Err(error) => {
                            updates.reject(format!("Could not start worktree operation: {error}"));
                        },
                    }
                } else {
                    updates.reject("The requesting client is no longer connected.".into());
                }
            },
            ServerInstruction::RevertConfig { client_id, key } => {
                let reverted_config = session_data
                    .write()
                    .unwrap()
                    .as_mut()
                    .unwrap()
                    .session_configuration
                    .revert_runtime_config(&client_id, key);
                propagate_runtime_config_change(reverted_config, &session_data, client_id);
            },
            ServerInstruction::UnsetConfigSetting { client_id, key } => {
                let unset_config = session_data
                    .write()
                    .unwrap()
                    .as_mut()
                    .unwrap()
                    .session_configuration
                    .unset_runtime_config_setting(&client_id, key);
                propagate_runtime_config_change(unset_config, &session_data, client_id);
            },
            ServerInstruction::SaveConfig { client_id } => {
                save_client_config_to_disk(&session_data, client_id, false);
            },
            ServerInstruction::OverwriteConfigFile { client_id } => {
                save_client_config_to_disk(&session_data, client_id, true);
            },
            ServerInstruction::ReloadConfigFile { client_id: _ } => {
                reload_config_file(&session_data);
            },
            ServerInstruction::SaveKeybindsAsPreset {
                client_id,
                new_name,
                response_channel,
            } => {
                let result = session_data
                    .read()
                    .unwrap()
                    .as_ref()
                    .map(|session_data| {
                        session_data.session_configuration.save_keybinds_as_preset(
                            &client_id,
                            session_data.config_file_path.as_ref(),
                            &new_name,
                        )
                    })
                    .unwrap_or_else(|| Err("No active session".to_owned()));
                let _ = response_channel.send(result);
            },
            ServerInstruction::CopyKeybindPreset {
                client_id,
                preset,
                new_name,
                response_channel,
            } => {
                let result = session_data
                    .read()
                    .unwrap()
                    .as_ref()
                    .map(|session_data| {
                        session_data
                            .session_configuration
                            .copy_keybind_preset(&client_id, &preset, &new_name)
                    })
                    .unwrap_or_else(|| Err("No active session".to_owned()));
                let _ = response_channel.send(result);
            },
            ServerInstruction::WriteThemeFile {
                client_id,
                name,
                copy_from,
                colours,
                response_channel,
            } => {
                let written = session_data
                    .read()
                    .unwrap()
                    .as_ref()
                    .map(|session_data| {
                        session_data.session_configuration.write_theme_file(
                            &client_id,
                            &name,
                            copy_from.as_deref(),
                            &colours,
                        )
                    })
                    .unwrap_or_else(|| Err("No active session".to_owned()));
                let result = match written {
                    Ok((path, theme)) => {
                        let new_saved_config =
                            session_data.read().unwrap().as_ref().map(|session_data| {
                                session_data
                                    .session_configuration
                                    .saved_config_with_theme(&name, Some(theme))
                            });
                        if let Some(new_saved_config) = new_saved_config {
                            apply_new_saved_config(new_saved_config, &session_data);
                        }
                        Ok(path.display().to_string())
                    },
                    Err(error) => Err(error),
                };
                let _ = response_channel.send(result);
            },
            ServerInstruction::DeleteThemeFile {
                client_id,
                name,
                response_channel,
            } => {
                let deleted = session_data
                    .read()
                    .unwrap()
                    .as_ref()
                    .map(|session_data| {
                        session_data
                            .session_configuration
                            .delete_theme_file(&client_id, &name)
                    })
                    .unwrap_or_else(|| Err("No active session".to_owned()));
                let result = match deleted {
                    Ok((path, replacement)) => {
                        let new_saved_config =
                            session_data.read().unwrap().as_ref().map(|session_data| {
                                session_data
                                    .session_configuration
                                    .saved_config_with_theme(&name, replacement)
                            });
                        if let Some(new_saved_config) = new_saved_config {
                            apply_new_saved_config(new_saved_config, &session_data);
                        }
                        Ok(path.display().to_string())
                    },
                    Err(error) => Err(error),
                };
                let _ = response_channel.send(result);
            },
            ServerInstruction::RebindKeys {
                client_id,
                keys_to_rebind,
                keys_to_unbind,
                write_config_to_disk,
            } => {
                let config_before = client_configuration(&session_data, client_id);
                let (new_config, runtime_config_changed) = session_data
                    .write()
                    .unwrap()
                    .as_mut()
                    .unwrap()
                    .session_configuration
                    .rebind_keys(&client_id, keys_to_rebind, keys_to_unbind);
                apply_runtime_change(
                    config_before,
                    new_config,
                    write_config_to_disk,
                    runtime_config_changed,
                    &session_data,
                    client_id,
                );
            },
            ServerInstruction::ReplaceConfigBlocks { client_id, config } => {
                let config_before = client_configuration(&session_data, client_id);
                let (new_config, runtime_config_changed) = session_data
                    .write()
                    .unwrap()
                    .as_mut()
                    .unwrap()
                    .session_configuration
                    .replace_config_blocks(&client_id, &config);
                apply_runtime_change(
                    config_before,
                    new_config,
                    false,
                    runtime_config_changed,
                    &session_data,
                    client_id,
                );
            },
            ServerInstruction::ResetMousebinds {
                client_id,
                triggers,
                write_config_to_disk,
            } => {
                let config_before = client_configuration(&session_data, client_id);
                let (new_config, runtime_config_changed) = session_data
                    .write()
                    .unwrap()
                    .as_mut()
                    .unwrap()
                    .session_configuration
                    .reset_mousebinds(&client_id, triggers);
                apply_runtime_change(
                    config_before,
                    new_config,
                    write_config_to_disk,
                    runtime_config_changed,
                    &session_data,
                    client_id,
                );
            },
            ServerInstruction::ResetKeys {
                client_id,
                keys,
                write_config_to_disk,
            } => {
                let config_before = client_configuration(&session_data, client_id);
                let (new_config, runtime_config_changed) = session_data
                    .write()
                    .unwrap()
                    .as_mut()
                    .unwrap()
                    .session_configuration
                    .reset_keys(&client_id, keys);
                apply_runtime_change(
                    config_before,
                    new_config,
                    write_config_to_disk,
                    runtime_config_changed,
                    &session_data,
                    client_id,
                );
            },
            ServerInstruction::ClearMouseHelpText(client_id) => {
                session_data
                    .write()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .senders
                    .send_to_screen(ScreenInstruction::ClearMouseHelpText(client_id))
                    .unwrap();
            },
            ServerInstruction::ClearCommandOutputFlash(pane_id) => {
                session_data
                    .write()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .senders
                    .send_to_screen(ScreenInstruction::ClearCommandOutputFlash(pane_id))
                    .unwrap();
            },
            ServerInstruction::ForwardQueryToHost(token, query_bytes, resolve_async) => {
                // Pick a regular (non-watcher) client to carry the
                // forward. Preference is the most recently active
                // client (whichever last sent input); falls back to
                // any connected client. When the host terminals of
                // attached clients differ, the recently-active one
                // is the best proxy for "what the user is currently
                // looking at".
                let target_client_id = {
                    let mut session = session_state.write().unwrap();
                    let picked = session.pick_forward_target();
                    if let Some(cid) = picked {
                        session.mark_forward_in_flight(token, cid);
                    }
                    picked
                };
                if let Some(client_id) = target_client_id {
                    send_to_client!(
                        client_id,
                        os_input,
                        ServerToClientMsg::ForwardQueryToHost {
                            token,
                            query_bytes,
                            resolve_async
                        },
                        session_state,
                        session_data
                    );
                } else {
                    // No client to ask — synthesize an empty reply
                    // so `Screen`'s in-flight slot releases. Without
                    // this, a detached session (apps still running)
                    // accumulates forwards in `forward_queue` with
                    // no way for them to drain until someone
                    // reattaches.
                    log::warn!(
                        "No connected client to forward host query (token={}); returning empty reply",
                        token
                    );
                    if let Some(session) = session_data.read().unwrap().as_ref() {
                        let _ = session.senders.send_to_screen(
                            ScreenInstruction::ForwardedReplyFromHost {
                                token,
                                reply_bytes: Vec::new(),
                            },
                        );
                    }
                }
            },
            ServerInstruction::PopupStateChanged(
                client_id,
                is_open,
                takes_all_keys,
                completion,
            ) => {
                let mut session_data = session_data.write().unwrap();
                if let Some(session_data) = session_data.as_mut() {
                    if is_open {
                        session_data.popup_clients.insert(client_id);
                    } else {
                        session_data.popup_clients.remove(&client_id);
                    }
                    if is_open && takes_all_keys {
                        session_data.modal_popup_clients.insert(client_id);
                    } else {
                        session_data.modal_popup_clients.remove(&client_id);
                    }
                }
                drop(session_data);
                drop(completion);
            },
            ServerInstruction::KeyPassthroughChanged(
                client_id,
                _old_pane_id,
                new_pane_id,
                should_route,
                entered_from_direction,
                notify_guest,
            ) => {
                let mut session_data = session_data.write().unwrap();
                if let Some(session_data) = session_data.as_mut() {
                    let previous_pane = session_data
                        .key_passthrough_clients
                        .get(&client_id)
                        .copied();

                    if should_route {
                        if previous_pane != Some(new_pane_id) {
                            if let Some(previous_pane_id) = previous_pane {
                                session_data.key_passthrough_clients.remove(&client_id);
                                let pane_still_active = session_data
                                    .key_passthrough_clients
                                    .values()
                                    .any(|p| *p == previous_pane_id);
                                if !pane_still_active && notify_guest {
                                    if let crate::panes::PaneId::Terminal(terminal_id) =
                                        previous_pane_id
                                    {
                                        let frame = tessera_utils::nested_session::encode_frame(
                                            &tessera_utils::nested_session::NestedSessionMessage::FocusLost,
                                        );
                                        let _ = session_data.senders.send_to_pty_writer(
                                            PtyWriteInstruction::Write(frame, terminal_id, None),
                                        );
                                    }
                                }
                            }
                            let pane_already_active = session_data
                                .key_passthrough_clients
                                .values()
                                .any(|p| *p == new_pane_id);
                            session_data
                                .key_passthrough_clients
                                .insert(client_id, new_pane_id);
                            if previous_pane.is_none() {
                                let _ = session_data.senders.send_to_plugin(
                                    PluginInstruction::ClientKeyPassthroughChanged(client_id, true),
                                );
                            }
                            if !pane_already_active {
                                if let crate::panes::PaneId::Terminal(terminal_id) = new_pane_id {
                                    let frame = tessera_utils::nested_session::encode_frame(
                                        &tessera_utils::nested_session::NestedSessionMessage::FocusGained {
                                            from_direction: entered_from_direction,
                                        },
                                    );
                                    let _ = session_data.senders.send_to_pty_writer(
                                        PtyWriteInstruction::Write(frame, terminal_id, None),
                                    );
                                }
                            }
                        }
                    } else if previous_pane.is_some() {
                        session_data
                            .remove_key_passthrough_client_with_notify(client_id, notify_guest);
                    }
                }
            },
            ServerInstruction::EmitNestedSessionFrameToClient(client_id, payload_bytes) => {
                send_to_client!(
                    client_id,
                    os_input,
                    ServerToClientMsg::EmitNestedSessionFrame { payload_bytes },
                    session_state,
                    session_data
                );
            },
            ServerInstruction::HostProgramStatus(status) => {
                if last_host_program_status != status {
                    last_host_program_status = status.clone();
                    let client_ids = session_state.read().unwrap().client_ids();
                    for client_id in client_ids {
                        let _ = os_input.send_to_client(
                            client_id,
                            ServerToClientMsg::HostProgramStatus {
                                status: status.clone(),
                            },
                        );
                    }
                }
            },
        }
    }

    // Drop cached session data before exit.
    *session_data.write().unwrap() = None;

    server_socket.remove_on_exit();
    if delete_session_on_exit {
        delete_unused_session_after_exit(&session_id);
    }
    let retention_initialized = stop_saved_session_maintenance.is_some();
    drop(stop_saved_session_maintenance);
    drop(retention_lease);
    if let Some(store) = retention.filter(|_| retention_initialized) {
        // The terminal client has already been released. Finish this pass
        // before the daemon exits, even when this was the last server.
        if let Some(worker) = start_saved_session_maintenance(store, None) {
            let _ = worker.join();
        }
    }
}

fn start_saved_session_maintenance(
    store: SavedSessions,
    repeat: Option<(std::time::Duration, std::sync::mpsc::Receiver<()>)>,
) -> Option<thread::JoinHandle<()>> {
    match thread::Builder::new()
        .name("saved_session_retention".into())
        .spawn(move || loop {
            for delay_ms in [Some(150), Some(500), Some(2_000), None] {
                match store.maintain(None) {
                    Ok(()) => break,
                    Err(error) => log::warn!("Saved session maintenance failed: {error}"),
                }
                if let Some(delay_ms) = delay_ms {
                    thread::sleep(std::time::Duration::from_millis(delay_ms));
                }
            }
            // A peer can stop without a final scan. Recheck while this server
            // stays up, and wake immediately when it begins its own shutdown.
            let Some((interval, shutdown)) = &repeat else {
                break;
            };
            if shutdown.recv_timeout(*interval) != Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                break;
            }
        }) {
        Ok(worker) => Some(worker),
        Err(error) => {
            log::warn!("Couldn't start saved session maintenance: {error}");
            None
        },
    }
}

#[cfg(test)]
#[test]
fn saved_session_maintenance_rechecks_when_a_peer_stops_after_startup() {
    use std::fs;
    use std::time::{Duration, Instant, SystemTime};

    let root = tempfile::tempdir().unwrap();
    let cache = root.path().join("session_info");
    let store = SavedSessions::new(
        cache.clone(),
        root.path().join("sockets"),
        root.path().join("session_index.sqlite"),
    );
    store.publish_limit(1).unwrap();
    let _keeper = store.claim("keeper").unwrap();
    let save = |id: &str, age| {
        let lease = store.claim(id).unwrap();
        let timestamp = SystemTime::now() - age;
        lease.set_modified(timestamp).unwrap();
        let folder = cache.join(id);
        fs::create_dir_all(&folder).unwrap();
        let mut layout = fs::File::create(folder.join("session-layout.kdl")).unwrap();
        std::io::Write::write_all(&mut layout, b"layout { pane; }").unwrap();
        layout.set_modified(timestamp).unwrap();
        (lease, folder)
    };
    let (oldest, startup_victim) = save("oldest", Duration::from_secs(200));
    drop(oldest);
    let (old, later_victim) = save("old", Duration::from_secs(100));
    drop(old);
    let (peer, peer_layout) = save("peer", Duration::from_secs(10));
    let (stop, shutdown) = std::sync::mpsc::channel();
    let worker =
        start_saved_session_maintenance(store, Some((Duration::from_millis(20), shutdown)))
            .unwrap();
    let wait_until_retired = |folder: &Path| {
        let deadline = Instant::now() + Duration::from_secs(2);
        while folder.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        !folder.exists()
    };

    let startup_completed = wait_until_retired(&startup_victim);
    drop(peer);
    let later_completed = wait_until_retired(&later_victim);
    drop(stop);
    worker.join().unwrap();

    assert!(
        startup_completed,
        "startup pass did not evict the oldest layout"
    );
    assert!(
        later_completed,
        "no pass ran after the peer released its lease"
    );
    assert!(peer_layout.is_dir());
}

fn validate_startup_layout(assets: &CliAssets, expected: &Path) -> std::io::Result<bool> {
    let uses_own_snapshot =
        matches!(&assets.layout, Some(LayoutInfo::File(path, _)) if Path::new(path) == expected);
    // Older clients send only the layout path. A restore uses this session's exact snapshot.
    if !assets.restore_saved_session.unwrap_or(uses_own_snapshot) {
        return Ok(false);
    }
    if !uses_own_snapshot {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "The saved layout belongs to a different session.",
        ));
    }
    match std::fs::symlink_metadata(expected) {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "The saved session layout is not a regular file.",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "The saved session layout is no longer available.",
        )),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
#[test]
fn startup_validates_saved_layouts_for_restores_but_can_use_them_as_templates() {
    let directory = tempfile::tempdir().unwrap();
    let layout = directory.path().join("session-layout.kdl");
    std::fs::write(&layout, "layout { pane; }").unwrap();
    let mut assets = CliAssets {
        layout: Some(LayoutInfo::File(
            layout.display().to_string(),
            Default::default(),
        )),
        ..Default::default()
    };
    let another_layout = layout.with_file_name("another-layout.kdl");
    assert!(validate_startup_layout(&assets, &layout).unwrap());
    assert!(!validate_startup_layout(&assets, &another_layout).unwrap());
    assets.restore_saved_session = Some(false);
    assert!(!validate_startup_layout(&assets, &layout).unwrap());
    assets.restore_saved_session = Some(true);
    assert!(validate_startup_layout(&assets, &layout).unwrap());
    assert_eq!(
        validate_startup_layout(&assets, &another_layout)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidInput,
    );
    std::fs::remove_file(&layout).unwrap();
    assert_eq!(
        validate_startup_layout(&assets, &layout)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound,
    );
}

struct FirstClientConfiguration {
    config: Config,
    layout: Layout,
    config_file_snapshot: Option<Option<ConfigFileSnapshot>>,
    config_without_layout: Option<Config>,
    successfully_written_config: bool,
}

impl FirstClientConfiguration {
    fn load(
        assets: &CliAssets,
        deadline: Option<WorktreeHandoffDeadline>,
    ) -> std::io::Result<Self> {
        let Some(deadline) = deadline else {
            return Ok(Self::read(assets));
        };
        deadline.remaining()?;
        let assets = assets.clone();
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        // A stalled file must not keep the listening server and its worktree
        // lease alive after the opener has returned to the terminal.
        thread::Builder::new()
            .name("worktree_startup_config".into())
            .spawn(move || {
                let _ = send.send(Self::read(&assets));
            })?;
        let configuration =
            receive
                .recv_timeout(deadline.remaining()?)
                .map_err(|error| match error {
                    std::sync::mpsc::RecvTimeoutError::Timeout => std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "Worktree handoff timed out",
                    ),
                    std::sync::mpsc::RecvTimeoutError::Disconnected => {
                        std::io::Error::other("Worktree startup configuration loader stopped")
                    },
                })?;
        deadline.remaining()?;
        Ok(configuration)
    }

    fn read(assets: &CliAssets) -> Self {
        let (config, mut layout, config_file_snapshot) =
            assets.load_config_and_layout_with_snapshot();
        layout.populate_plugin_aliases_in_swap_layouts(&config.plugins);
        let successfully_written_config = tessera_utils::distribution::bundled_config().is_none()
            && Config::write_config_to_disk_if_it_does_not_exist(
                config.to_string(true),
                &assets.config_file_path,
            );
        let config_without_layout = assets.layout.as_ref().map(|_| {
            let mut assets = assets.clone();
            assets.layout = None;
            assets.load_config_and_layout().0
        });
        Self {
            config,
            layout,
            config_file_snapshot,
            config_without_layout,
            successfully_written_config,
        }
    }
}

// The session-info cache folder is named by session id; the session index row by name.
fn delete_unused_session_after_exit(session_id: &str) {
    if session_id.is_empty() {
        return;
    }
    if let Ok(index) = tessera_utils::session_index::SessionIndex::open_default() {
        let _ = index.delete_id_or_legacy_name(session_id);
    }
    let _ = std::fs::remove_dir_all(tessera_utils::consts::session_info_folder_for_session(
        session_id,
    ));
}

fn init_session(
    os_input: Box<dyn ServerOsApi>,
    to_server: SenderWithContext<ServerInstruction>,
    startup: SessionStartup,
    client_id: ClientId,
    session_id: String,
    allow_saved_sessions: bool,
) -> SessionMetaData {
    let SessionStartup {
        client_attributes,
        config_options,
        layout,
        cli_assets,
        cwd,
        mut config,
        config_file_snapshot,
        plugin_aliases,
    } = startup;
    let runtime_id = uuid::Uuid::new_v4().to_string();
    config.options = config.options.merge(*config_options.clone());
    if config.has_command_line_keybinds() {
        config.resolve_keybinds_for_startup();
    }

    let _ = SCROLL_BUFFER_SIZE.set(
        config_options
            .scroll_buffer_size
            .unwrap_or(DEFAULT_SCROLL_BUFFER_SIZE),
    );

    let (to_screen, screen_receiver): ChannelWithContext<ScreenInstruction> = channels::unbounded();
    let (to_screen_priority, screen_priority_receiver): ChannelWithContext<ScreenInstruction> =
        channels::unbounded();
    let to_screen_priority = SenderWithContext::new(to_screen_priority);
    let to_screen = SenderWithContext::new(to_screen);

    let (to_screen_bounded, bounded_screen_receiver): ChannelWithContext<ScreenInstruction> =
        channels::bounded(50);
    let to_screen_bounded = SenderWithContext::new(to_screen_bounded);

    let (to_plugin, plugin_receiver): ChannelWithContext<PluginInstruction> = channels::unbounded();
    let to_plugin = SenderWithContext::new(to_plugin);
    let (to_pty, pty_receiver): ChannelWithContext<PtyInstruction> = channels::unbounded();
    let to_pty = SenderWithContext::new(to_pty);

    let (to_pty_writer, pty_writer_receiver): ChannelWithContext<PtyWriteInstruction> =
        channels::unbounded();
    let to_pty_writer = SenderWithContext::new(to_pty_writer);

    let (to_background_jobs, background_jobs_receiver): ChannelWithContext<BackgroundJob> =
        channels::unbounded();
    let to_background_jobs = SenderWithContext::new(to_background_jobs);

    // Determine and initialize the data directory
    let data_dir = cli_assets.data_dir.unwrap_or_else(get_default_data_dir);

    let serialization_interval = config_options.serialization_interval;
    let disable_session_metadata = config_options.disable_session_metadata.unwrap_or(false);
    let saved_layout = Arc::new(std::sync::Mutex::new(
        crate::saved_layout::SavedLayoutWriter::new(
            tessera_utils::consts::session_layout_cache_file_name(&session_id),
        ),
    ));
    let default_shell = config_options.default_shell.clone().map(|command| {
        TerminalAction::RunCommand(RunCommand {
            command,
            use_terminal_title: true,
            ..Default::default()
        })
    });
    let path_to_default_shell = config_options
        .default_shell
        .clone()
        .unwrap_or_else(get_default_shell);

    let default_mode = config.options.default_mode.unwrap_or_default();
    let default_keybinds: SharedKeybinds = Arc::new(config.keybinds.to_keybinds_vec());
    let live_view_captures = crate::pane_mirror::SharedLiveViewCaptures::default();
    let sidebar_focus = crate::screen::SharedSidebarFocus::default();
    let applied_env = AppliedEnv::at_startup(config.env.inner());

    let pty_thread = thread::Builder::new()
        .name("pty".to_string())
        .spawn({
            let layout = layout.clone();
            let pty = Pty::new(
                Bus::new(
                    vec![pty_receiver],
                    crate::thread_bus::ThreadSenders {
                        to_screen: (Some(&to_screen_bounded)).cloned(),
                        to_pty: None,
                        to_plugin: (Some(&to_plugin)).cloned(),
                        to_server: (Some(&to_server)).cloned(),
                        to_pty_writer: (Some(&to_pty_writer)).cloned(),
                        to_background_jobs: (Some(&to_background_jobs)).cloned(),
                        ..Default::default()
                    },
                    Some(os_input.clone()),
                ),
                cli_assets.is_debug,
                config_options.scrollback_editor.clone(),
                config_options.post_command_discovery_hook.clone(),
                applied_env.pane_env(),
            );

            let session_id = session_id.clone();
            let saved_layout = saved_layout.clone();
            move || {
                pty_thread_main(pty, layout, session_id, allow_saved_sessions, saved_layout).fatal()
            }
        })
        .unwrap();

    let screen_thread = thread::Builder::new()
        .name("screen".to_string())
        .spawn({
            let screen_bus = Bus::new(
                vec![screen_receiver, bounded_screen_receiver],
                crate::thread_bus::ThreadSenders {
                    to_screen: (Some(&to_screen)).cloned(),
                    to_pty: (Some(&to_pty)).cloned(),
                    to_plugin: (Some(&to_plugin)).cloned(),
                    to_server: (Some(&to_server)).cloned(),
                    to_pty_writer: (Some(&to_pty_writer)).cloned(),
                    to_background_jobs: (Some(&to_background_jobs)).cloned(),
                    ..Default::default()
                },
                Some(os_input.clone()),
            )
            .with_priority(screen_priority_receiver, &to_screen_priority);
            let max_panes = cli_assets.max_panes;

            let client_attributes_clone = client_attributes.clone();
            let debug = cli_assets.is_debug;
            let layout = layout.clone();
            let config = config.clone();
            let default_keybinds = default_keybinds.clone();
            let session_id = session_id.clone();
            let live_view_captures = live_view_captures.clone();
            let sidebar_focus = sidebar_focus.clone();
            let runtime_id = runtime_id.clone();
            move || {
                screen_thread_main(
                    screen_bus,
                    crate::screen::ScreenThreadSettings {
                        max_panes,
                        config,
                        debug,
                        default_layout: layout,
                        default_keybinds,
                        runtime_id: Some(runtime_id),
                        sidebar_focus,
                    },
                    client_attributes_clone,
                    session_id,
                    live_view_captures,
                )
                .fatal();
            }
        })
        .unwrap();

    let tessera_cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let session_cwd = cwd.map_or_else(
        || tessera_cwd.clone(),
        |cwd| std::path::absolute(&cwd).unwrap_or_else(|_| tessera_cwd.join(cwd)),
    );
    let session_env_vars: std::collections::BTreeMap<String, String> = std::env::vars().collect();

    let (available_layouts, available_layout_errors) = get_available_layouts(&config_options);

    let plugin_thread = thread::Builder::new()
        .name("components".to_string())
        .spawn({
            let plugin_bus = Bus::new(
                vec![plugin_receiver],
                crate::thread_bus::ThreadSenders {
                    to_screen: (Some(&to_screen_bounded)).cloned(),
                    to_pty: (Some(&to_pty)).cloned(),
                    to_plugin: (Some(&to_plugin)).cloned(),
                    to_server: (Some(&to_server)).cloned(),
                    to_pty_writer: (Some(&to_pty_writer)).cloned(),
                    to_background_jobs: (Some(&to_background_jobs)).cloned(),
                    ..Default::default()
                },
                None,
            );

            let layout = layout.clone();
            let default_shell = default_shell.clone();
            let layout_dir = config_options
                .layout_dir
                .clone()
                .or_else(default_layout_dir);
            let background_plugins = config.background_plugins.clone();
            let session_env_vars = session_env_vars.clone();
            let redact_diagnostics = config_options.redact_diagnostics.unwrap_or(true);
            move || {
                plugin_thread_main(
                    plugin_bus,
                    data_dir,
                    layout,
                    crate::plugins::NativeBridgeSettings {
                        path_to_default_shell,
                        tessera_cwd,
                        session_cwd,
                        session_env_vars,
                        default_shell,
                        layout_dir,
                        available_layouts,
                        available_layout_errors,
                        default_mode,
                        default_keybinds,
                    },
                    crate::plugins::PluginStartup {
                        plugin_aliases,
                        background_plugins,
                    },
                    client_id,
                    redact_diagnostics,
                )
                .fatal()
            }
        })
        .unwrap();

    let pty_writer_thread = thread::Builder::new()
        .name("pty_writer".to_string())
        .spawn({
            let pty_writer_bus = Bus::new(
                vec![pty_writer_receiver],
                crate::thread_bus::ThreadSenders {
                    to_screen: (Some(&to_screen)).cloned(),
                    to_pty: (Some(&to_pty)).cloned(),
                    to_plugin: (Some(&to_plugin)).cloned(),
                    to_server: (Some(&to_server)).cloned(),
                    to_pty_writer: None,
                    to_background_jobs: (Some(&to_background_jobs)).cloned(),
                    ..Default::default()
                },
                Some(os_input.clone()),
            );
            || pty_writer_main(pty_writer_bus).fatal()
        })
        .unwrap();

    let live_sessions = crate::attention::peers::LiveSessions::default();
    let background_jobs_thread = thread::Builder::new()
        .name("background_jobs".to_string())
        .spawn({
            let live_sessions = live_sessions.clone();
            let background_jobs_bus = Bus::new(
                vec![background_jobs_receiver],
                crate::thread_bus::ThreadSenders {
                    to_screen: (Some(&to_screen)).cloned(),
                    to_pty: (Some(&to_pty)).cloned(),
                    to_plugin: (Some(&to_plugin)).cloned(),
                    to_server: (Some(&to_server)).cloned(),
                    to_pty_writer: (Some(&to_pty_writer)).cloned(),
                    to_background_jobs: None,
                    ..Default::default()
                },
                Some(os_input.clone()),
            );
            let session_id = session_id.clone();
            move || {
                background_jobs_main(
                    background_jobs_bus,
                    serialization_interval,
                    disable_session_metadata,
                    session_id,
                    live_sessions,
                    saved_layout,
                )
                .fatal()
            }
        })
        .unwrap();
    let mut keybinds_dir_watcher = None;
    if let Some(config_file_path) = cli_assets.config_file_path.clone() {
        let layout_dir = config_options
            .layout_dir
            .clone()
            .or_else(default_layout_dir);
        let default_layout_name = config_options
            .default_layout
            .map(|l| format!("{}", l.display()));
        report_changes_in_config_file(
            config_file_path,
            cli_assets.config_dir.as_deref(),
            config_file_snapshot,
            to_server.clone(),
        );

        // Watch layout directory for changes
        if let Some(layout_dir_path) = layout_dir {
            report_changes_in_layout_dir(
                layout_dir_path,
                default_layout_name,
                to_plugin.clone(),
                to_screen.clone(),
            );
        }
        let mut watcher = KeybindsDirWatcher::default();
        watcher.restart(config.keybinds_dir(), to_plugin.clone());
        keybinds_dir_watcher = Some(watcher);
    }
    let active_preset_files: Vec<PathBuf> = config
        .active_keybind_preset_file()
        .filter(|_| config.keybinds_layers.active.info.source == KeybindPresetSource::File)
        .into_iter()
        .collect();
    let (keybind_presets, keybind_preset_errors) =
        list_keybind_presets(config.keybinds_dir().as_deref(), &active_preset_files);
    let _ = to_plugin.send(PluginInstruction::KeybindPresetListUpdate(
        keybind_presets,
        keybind_preset_errors,
    ));

    SessionMetaData {
        runtime_id,
        senders: ThreadSenders {
            to_screen: Some(to_screen),
            to_screen_priority: Some(to_screen_priority),
            to_pty: Some(to_pty),
            to_plugin: Some(to_plugin),
            to_pty_writer: Some(to_pty_writer),
            to_background_jobs: Some(to_background_jobs),
            to_server: Some(to_server),
            should_silently_fail: false,
        },
        default_shell,
        session_configuration: Default::default(),
        current_input_modes: HashMap::new(),
        #[cfg(test)]
        before_screen_join: None,
        screen_thread: Some(screen_thread),
        pty_thread: Some(pty_thread),
        plugin_thread: Some(plugin_thread),
        pty_writer_thread: Some(pty_writer_thread),
        background_jobs_thread: Some(background_jobs_thread),
        worktree_worker: None,
        key_passthrough_clients: HashMap::new(),
        popup_clients: HashSet::new(),
        modal_popup_clients: HashSet::new(),
        sidebar_focus,
        live_view_captures,
        terminal_command_submitted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        applied_env,
        live_sessions,
        config_file: ConfigFileState {
            contents_when_read: cli_assets
                .config_file_path
                .as_deref()
                .and_then(|path| read_config_file(path).ok().flatten()),
            config_dir: cli_assets.config_dir.clone(),
            keybinds_dir_watcher,
        },
        config_file_path: cli_assets.config_file_path,
    }
}

fn session_may_show_setup(
    is_resumed_session: bool,
    layout_is_welcome_screen: bool,
    created_from_welcome_screen: bool,
    runs_a_command: bool,
) -> bool {
    !is_resumed_session
        && !layout_is_welcome_screen
        && !created_from_welcome_screen
        && !runs_a_command
}

struct Onboarding {
    setup_wizard: bool,
    show_release_notes: Option<bool>,
    show_startup_tips: Option<bool>,
    layout_is_welcome_screen: bool,
}

fn onboarding_floating_pane(onboarding: &Onboarding) -> Option<FloatingPaneLayout> {
    if onboarding.setup_wizard {
        return Some(onboarding_plugin_pane(
            "configuration",
            BTreeMap::from([("is_setup_wizard".to_owned(), "true".to_owned())]),
        ));
    }
    if onboarding.layout_is_welcome_screen {
        return None;
    }
    let page = if should_show_release_notes(onboarding.show_release_notes, false) {
        "is_release_notes"
    } else if should_show_startup_tip(onboarding.show_startup_tips, false) {
        "is_startup_tip"
    } else {
        return None;
    };
    Some(onboarding_plugin_pane(
        "about",
        BTreeMap::from([(page.to_owned(), "true".to_owned())]),
    ))
}

fn onboarding_plugin_pane(
    alias: &str,
    configuration: BTreeMap<String, String>,
) -> FloatingPaneLayout {
    FloatingPaneLayout {
        is_automatic_onboarding: true,
        run: Some(Run::Plugin(RunPluginOrAlias::Alias(PluginAlias::new(
            alias,
            &Some(configuration),
            None,
        )))),
        ..Default::default()
    }
}

fn should_show_release_notes(
    should_show_release_notes_config: Option<bool>,
    layout_is_welcome_screen: bool,
) -> bool {
    if layout_is_welcome_screen {
        return false;
    }
    if let Some(should_show_release_notes_config) = should_show_release_notes_config {
        if !should_show_release_notes_config {
            // if we were explicitly told not to show release notes, we don't show them,
            // otherwise we make sure we only show them if they were not seen AND we know
            // we are able to write to the cache
            return false;
        }
    }
    if TESSERA_SEEN_RELEASE_NOTES_CACHE_FILE.exists() {
        false
    } else {
        if let Some(parent) = TESSERA_SEEN_RELEASE_NOTES_CACHE_FILE.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&*TESSERA_SEEN_RELEASE_NOTES_CACHE_FILE, []) {
            log::error!(
                "Failed to write seen release notes indication to disk: {}",
                e
            );
            return false;
        }
        true
    }
}

fn should_show_startup_tip(
    should_show_startup_tip_config: Option<bool>,
    layout_is_welcome_screen: bool,
) -> bool {
    if layout_is_welcome_screen {
        false
    } else {
        should_show_startup_tip_config.unwrap_or(true)
    }
}

fn report_changes_in_config_file(
    config_file_path: PathBuf,
    config_dir: Option<&Path>,
    startup_snapshot: Option<Option<ConfigFileSnapshot>>,
    to_server: SenderWithContext<ServerInstruction>,
) {
    let config_dir = config_dir.map(Path::to_path_buf);
    global_async_runtime::get_tokio_runtime().spawn(async move {
        let publish = move |new_config| {
            let to_server = to_server.clone();
            async move {
                let _ =
                    to_server.send(ServerInstruction::ConfigWrittenToDisk(Box::new(new_config)));
            }
        };
        match startup_snapshot {
            Some(snapshot) => {
                watch_config_file_changes_from_snapshot(
                    config_file_path,
                    config_dir.as_deref(),
                    snapshot,
                    publish,
                )
                .await
            },
            None => {
                watch_config_file_changes(config_file_path, config_dir.as_deref(), publish).await
            },
        }
    });
}

fn report_changes_in_keybinds_dir(
    keybinds_dir: PathBuf,
    to_plugin: SenderWithContext<PluginInstruction>,
) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let watcher_stop = stop.clone();
    std::thread::spawn(move || {
        let rt = crate::global_async_runtime::get_tokio_runtime();
        rt.block_on(async move {
            watch_keybinds_dir_changes(
                keybinds_dir,
                watcher_stop,
                move |presets, preset_errors| {
                    let to_plugin = to_plugin.clone();
                    async move {
                        let _ = to_plugin.send(PluginInstruction::KeybindPresetListUpdate(
                            presets,
                            preset_errors,
                        ));
                    }
                },
            )
            .await;
        });
    });
    stop
}

fn report_changes_in_layout_dir(
    layout_dir: PathBuf,
    default_layout_name: Option<String>,
    to_plugin: SenderWithContext<PluginInstruction>,
    to_screen: SenderWithContext<ScreenInstruction>,
) {
    std::thread::spawn(move || {
        let rt = crate::global_async_runtime::get_tokio_runtime();
        rt.block_on(async move {
            watch_layout_dir_changes(
                layout_dir,
                default_layout_name,
                move |new_layouts, layout_errors| {
                    let to_plugin = to_plugin.clone();
                    let to_screen = to_screen.clone();
                    async move {
                        let _ = to_plugin.send(PluginInstruction::LayoutListUpdate(
                            new_layouts.clone(),
                            layout_errors.clone(),
                        ));
                        let _ = to_screen.send(ScreenInstruction::UpdateAvailableLayouts(
                            new_layouts,
                            layout_errors,
                        ));
                    }
                },
            )
            .await;
        });
    });
}

fn apply_new_saved_config(
    new_saved_config: Config,
    session_data: &Arc<RwLock<Option<SessionMetaData>>>,
) -> bool {
    let (changes, dropped_changes) = session_data
        .write()
        .unwrap()
        .as_mut()
        .unwrap()
        .session_configuration
        .change_saved_config(new_saved_config);
    let propagated_changes = !changes.is_empty();
    let config_was_written_to_disk = true;
    let mut session_data = session_data.write().unwrap();
    let session_data = session_data.as_mut().unwrap();
    session_data.propagate_configuration_changes(changes, config_was_written_to_disk);
    for (client_id, dropped_settings) in dropped_changes {
        let _ = session_data
            .senders
            .send_to_plugin(PluginInstruction::ConfigChangesDropped(
                client_id,
                dropped_settings,
            ));
    }
    propagated_changes
}

fn propagate_runtime_config_change(
    new_config: Option<Config>,
    session_data: &Arc<RwLock<Option<SessionMetaData>>>,
    client_id: ClientId,
) {
    if let Some(new_config) = new_config {
        let config_was_written_to_disk = false;
        session_data
            .write()
            .unwrap()
            .as_mut()
            .unwrap()
            .propagate_configuration_changes(
                vec![(client_id, new_config)],
                config_was_written_to_disk,
            );
    }
}

fn send_to_plugin_thread(
    session_data: &Arc<RwLock<Option<SessionMetaData>>>,
    instruction: PluginInstruction,
) {
    if let Some(session_data) = session_data.read().unwrap().as_ref() {
        let _ = session_data.senders.send_to_plugin(instruction);
    }
}

fn client_configuration(
    session_data: &Arc<RwLock<Option<SessionMetaData>>>,
    client_id: ClientId,
) -> Config {
    session_data
        .read()
        .unwrap()
        .as_ref()
        .map(|session_data| {
            session_data
                .session_configuration
                .get_client_configuration(&client_id)
        })
        .unwrap_or_default()
}

#[inline(never)]
fn history_move_switch(
    client_histories: &mut HashMap<ClientId, tessera_utils::session_history::SessionHistory>,
    own_session_name: &str,
    live_sessions: &crate::attention::peers::LiveSessions,
    history_move: tessera_utils::session_history::HistoryMove,
    client_id: ClientId,
) -> std::result::Result<HistoryStep, tessera_utils::session_history::SessionHistory> {
    use tessera_utils::session_history::HistoryEntry;
    let mut history = client_histories
        .get(&client_id)
        .cloned()
        .unwrap_or_default();
    history.remove_session(own_session_name);
    loop {
        let Some(target) = history.target(history_move).map(|t| t.to_owned()) else {
            if history_move == tessera_utils::session_history::HistoryMove::Toggle {
                if let Some(target) = next_live_session(live_sessions, own_session_name) {
                    let context = tessera_utils::session_history::SwitchContext::local_switch(
                        &history,
                        own_session_name,
                        &target,
                        tessera_utils::session_history::SessionArrival::Toggle,
                    );
                    return Ok(HistoryStep::Switch(Box::new(ConnectToSession {
                        name: Some(target),
                        switch_context: Some(context),
                        ..Default::default()
                    })));
                }
            }
            client_histories.insert(client_id, history.clone());
            return Err(history);
        };
        let switch_context = |history| tessera_utils::session_history::SwitchContext {
            history,
            arrival: Some(history_move.into()),
            from_session: Some(own_session_name.to_owned()),
            startup_card: None,
            disconnect_others: false,
        };
        match HistoryEntry::parse(&target) {
            HistoryEntry::Home { .. } => {
                history.apply(history_move, own_session_name);
                client_histories.insert(client_id, history);
                return Ok(HistoryStep::GoHome);
            },
            HistoryEntry::Remote { .. } => {},
            HistoryEntry::Local(_) => {
                let is_live = live_sessions.is_live(&target).unwrap_or_else(|| {
                    tessera_utils::consts::session_socket_path(&target).exists()
                });
                if is_live {
                    history.apply(history_move, own_session_name);
                    return Ok(HistoryStep::Switch(Box::new(ConnectToSession {
                        name: Some(target),
                        switch_context: Some(switch_context(history)),
                        ..Default::default()
                    })));
                }
            },
        }
        history.remove_session(&target);
    }
}

#[derive(Debug, PartialEq)]
enum HistoryStep {
    Switch(Box<ConnectToSession>),
    GoHome,
}

fn next_live_session(
    live_sessions: &crate::attention::peers::LiveSessions,
    own_session_name: &str,
) -> Option<String> {
    let names: std::collections::BTreeSet<String> = live_sessions.known().unwrap_or_else(|| {
        tessera_utils::session_index::running_session_names_in(
            &tessera_utils::consts::TESSERA_SOCK_DIR,
            &tessera_utils::session_index::session_names_by_id(),
        )
        .into_iter()
        .collect()
    });
    tessera_utils::session_history::next_session_after(names.iter(), own_session_name)
}

#[inline(never)]
fn rename_in_client_histories(
    client_histories: &mut HashMap<ClientId, tessera_utils::session_history::SessionHistory>,
    old_name: &str,
    new_name: &str,
) {
    for history in client_histories.values_mut() {
        history.rename_session(old_name, new_name);
    }
}

#[inline(never)]
fn attach_switch_context(
    connect_to_session: &mut ConnectToSession,
    client_histories: &mut HashMap<ClientId, tessera_utils::session_history::SessionHistory>,
    own_session_name: &str,
    client_id: ClientId,
) {
    let mut switch_context = connect_to_session.switch_context.take().unwrap_or_default();
    if switch_context.from_session.is_none() {
        let mut history = client_histories
            .get(&client_id)
            .cloned()
            .unwrap_or_default();
        history.record_switch(
            own_session_name,
            connect_to_session.name.as_deref().unwrap_or_default(),
        );
        switch_context.history = history;
        switch_context.from_session = Some(own_session_name.to_owned());
        if switch_context.arrival.is_none() {
            switch_context.arrival = Some(tessera_utils::session_history::SessionArrival::Switch);
        }
    }
    connect_to_session.switch_context = Some(switch_context);
    client_histories.remove(&client_id);
}

#[inline(never)]
fn adopt_client_history(
    client_histories: &mut HashMap<ClientId, tessera_utils::session_history::SessionHistory>,
    own_session_name: &str,
    client_id: ClientId,
    handed: tessera_utils::session_history::SessionHistory,
) -> tessera_utils::session_history::SessionHistory {
    let history = client_histories.entry(client_id).or_default();
    history.adopt(handed, own_session_name);
    history.clone()
}

#[inline(never)]
fn report_attached_client_history(
    client_histories: &mut HashMap<ClientId, tessera_utils::session_history::SessionHistory>,
    senders: &ThreadSenders,
    client_id: ClientId,
    switch_context: Option<&tessera_utils::session_history::SwitchContext>,
    may_be_a_reattach: bool,
    last_detached_at_ms: Option<u64>,
) {
    let switch_context = switch_context.cloned().unwrap_or_default();
    client_histories.insert(client_id, switch_context.history.clone());
    let _ = senders.send_to_screen(ScreenInstruction::ClientSessionHistory {
        client_id,
        history: switch_context.history.clone(),
        arrival: switch_context.arrival.clone(),
        arrived_from: switch_context.from_session.clone(),
    });
    if may_be_a_reattach && !switch_context.is_a_switch() {
        let _ = senders.send_to_background_jobs(BackgroundJob::SessionSuggestions(
            SessionSuggestionsJob::ClientReattached {
                client_id,
                away_since_ms: last_detached_at_ms.unwrap_or_else(crate::attention::now_ms),
                startup_card: switch_context.startup_card,
            },
        ));
    }
}

fn apply_runtime_change(
    config_before: Config,
    new_config: Option<Config>,
    write_config_to_disk: bool,
    runtime_config_changed: bool,
    session_data: &Arc<RwLock<Option<SessionMetaData>>>,
    client_id: ClientId,
) {
    let Some(new_config) = new_config else {
        return;
    };
    if runtime_config_changed {
        propagate_runtime_config_change(Some(new_config.clone()), session_data, client_id);
    }
    if write_config_to_disk {
        let overwrite = true;
        write_config_change(
            session_data,
            client_id,
            Some(config_before),
            new_config,
            overwrite,
        );
    }
}

fn save_client_config_to_disk(
    session_data: &Arc<RwLock<Option<SessionMetaData>>>,
    client_id: ClientId,
    overwrite: bool,
) {
    let client_config = session_data
        .read()
        .unwrap()
        .as_ref()
        .map(|session_data| {
            session_data
                .session_configuration
                .client_config_to_save(&client_id)
        })
        .unwrap_or_default();
    write_config_change(session_data, client_id, None, client_config, overwrite);
}

fn write_config_change(
    session_data: &Arc<RwLock<Option<SessionMetaData>>>,
    client_id: ClientId,
    base: Option<Config>,
    target: Config,
    overwrite: bool,
) {
    let outcome = {
        let session_data = session_data.read().unwrap();
        let Some(session_data) = session_data.as_ref() else {
            return;
        };
        match session_data.config_file_path.as_ref() {
            Some(config_file_path) => {
                let session_configuration = &session_data.session_configuration;
                let base =
                    base.unwrap_or_else(|| session_configuration.saved_configuration().clone());
                session_configuration.save_change_to_file(
                    config_file_path,
                    session_data.config_file.contents_when_read.as_deref(),
                    &base,
                    &target,
                    overwrite,
                )
            },
            None => {
                log::error!("No config file path found.");
                SaveOutcome::Failed(None)
            },
        }
    };
    match outcome {
        SaveOutcome::Written {
            file_contents,
            saved_config,
            changed_outside,
        } => {
            let saved_config = *saved_config;
            let saved_config = if changed_outside {
                load_saved_config_from_disk(session_data)
                    .map(|(_, reloaded)| reloaded)
                    .unwrap_or(saved_config)
            } else {
                saved_config
            };
            if let Some(session_data) = session_data.write().unwrap().as_mut() {
                session_data.config_file.contents_when_read = file_contents;
            }
            let propagated_changes = apply_new_saved_config(saved_config, session_data);
            if !propagated_changes {
                send_to_plugin_thread(session_data, PluginInstruction::ConfigWasWrittenToDisk);
            }
            if changed_outside {
                notify_every_client_that_the_config_file_changed(session_data);
            }
        },
        SaveOutcome::ChangedOutside => {
            send_to_plugin_thread(
                session_data,
                PluginInstruction::ConfigFileChangedSinceRead(client_id),
            );
        },
        SaveOutcome::Failed(file_path) => {
            log::error!("Failed to write config to disk: {:?}", file_path);
            send_to_plugin_thread(
                session_data,
                PluginInstruction::FailedToWriteConfigToDisk { file_path },
            );
        },
    }
}

fn notify_every_client_that_the_config_file_changed(
    session_data: &Arc<RwLock<Option<SessionMetaData>>>,
) {
    if let Some(session_data) = session_data.read().unwrap().as_ref() {
        for client_id in session_data.session_configuration.client_ids() {
            let _ = session_data
                .senders
                .send_to_plugin(PluginInstruction::ConfigFileChangedSinceRead(client_id));
        }
    }
}

fn load_saved_config_from_disk(
    session_data: &Arc<RwLock<Option<SessionMetaData>>>,
) -> Result<(Option<String>, Config), Option<PathBuf>> {
    let paths = session_data.read().unwrap().as_ref().map(|session_data| {
        (
            session_data.config_file_path.clone(),
            session_data.config_file.config_dir.clone(),
        )
    });
    let Some((Some(config_file_path), config_dir)) = paths else {
        return Err(None);
    };
    let contents = read_config_file(&config_file_path).ok().flatten();
    let reloaded = if contents.is_some() {
        load_config_file(&config_file_path, config_dir.as_deref())
    } else {
        Config::from_default_assets().ok()
    };
    match reloaded {
        Some(reloaded) => Ok((contents, reloaded)),
        None => Err(Some(config_file_path)),
    }
}

fn reload_config_file(session_data: &Arc<RwLock<Option<SessionMetaData>>>) {
    let (contents, reloaded) = match load_saved_config_from_disk(session_data) {
        Ok(loaded) => loaded,
        Err(file_path) => {
            send_to_plugin_thread(
                session_data,
                PluginInstruction::FailedToWriteConfigToDisk { file_path },
            );
            return;
        },
    };
    if let Some(session_data) = session_data.write().unwrap().as_mut() {
        session_data.config_file.contents_when_read = contents;
    }
    let propagated_changes = apply_new_saved_config(reloaded, session_data);
    if !propagated_changes {
        send_to_plugin_thread(session_data, PluginInstruction::ConfigWasWrittenToDisk);
    }
}

// TODO: move elsewhere
fn get_available_layouts(config_options: &Options) -> (Vec<LayoutInfo>, Vec<LayoutWithError>) {
    let layout_dir = config_options
        .layout_dir
        .clone()
        .or_else(default_layout_dir);
    let default_layout_name = config_options
        .default_layout
        .as_ref()
        .map(|l| format!("{}", l.display()));
    Layout::list_available_layouts(layout_dir, &default_layout_name)
}

#[cfg(test)]
mod theme_file_tests {
    use super::*;

    fn session_with_theme_dir(theme_dir: &Path) -> SessionConfiguration {
        let mut config = Config::from_default_assets().unwrap();
        config.themes = config
            .themes
            .merge(config_blocks::built_in_themes().clone());
        config.options.theme_dir = Some(theme_dir.to_path_buf());
        let mut session_configuration = SessionConfiguration::default();
        session_configuration.set_saved_configuration(config.clone());
        session_configuration.set_client_runtime_configuration(1, config);
        session_configuration
    }

    #[test]
    fn a_copied_theme_is_written_to_its_own_file_and_reaches_the_clients() {
        let dir = tempfile::tempdir().unwrap();
        let theme_dir = dir.path().join("themes");
        let mut session_configuration = session_with_theme_dir(&theme_dir);
        let (path, theme) = session_configuration
            .write_theme_file(&1, "mine", Some("dracula"), &[])
            .unwrap();
        assert_eq!(path, theme_dir.join("mine.kdl"));
        assert!(theme.sourced_from_external_file);
        let dracula = config_blocks::built_in_themes()
            .get_theme("dracula")
            .unwrap();
        assert_eq!(theme.palette, dracula.palette);
        let new_saved_config = session_configuration.saved_config_with_theme("mine", Some(theme));
        let (changes, dropped) = session_configuration.change_saved_config(new_saved_config);
        assert!(dropped.is_empty());
        assert!(changes.iter().any(
            |(client_id, config)| *client_id == 1 && config.themes.get_theme("mine").is_some()
        ));
        let taken = session_configuration
            .write_theme_file(&1, "mine", Some("dracula"), &[])
            .unwrap_err();
        assert!(taken.contains("already exists"));
        let unknown = session_configuration
            .write_theme_file(&1, "other", Some("no-such-theme"), &[])
            .unwrap_err();
        assert!(unknown.contains("no-such-theme"));
    }

    #[test]
    fn editing_a_theme_file_rewrites_its_colours() {
        let dir = tempfile::tempdir().unwrap();
        let theme_dir = dir.path().join("themes");
        let session_configuration = session_with_theme_dir(&theme_dir);
        session_configuration
            .write_theme_file(&1, "mine", Some("dracula"), &[])
            .unwrap();
        let mut colours = config_blocks::styling_colours(&tessera_utils::data::DEFAULT_STYLES);
        colours[0] = "#010203".to_owned();
        let (path, theme) = session_configuration
            .write_theme_file(&1, "mine", None, &colours)
            .unwrap();
        let on_disk = tessera_utils::input::theme::Themes::from_path(path)
            .unwrap()
            .get_theme("mine")
            .cloned()
            .unwrap();
        assert_eq!(on_disk.palette, theme.palette);
        assert_eq!(
            config_blocks::styling_colours(&on_disk.palette)[0],
            "#010203"
        );
        assert!(session_configuration
            .write_theme_file(&1, "not-in-a-file", None, &colours)
            .is_err());
    }

    #[test]
    fn deleting_a_folder_theme_brings_back_the_built_in_one() {
        let dir = tempfile::tempdir().unwrap();
        let theme_dir = dir.path().join("themes");
        let session_configuration = session_with_theme_dir(&theme_dir);
        let mut palette = tessera_utils::data::DEFAULT_STYLES;
        palette.text_unselected.base = tessera_utils::data::PaletteColor::Rgb((1, 2, 3));
        let path = config_blocks::create_theme_file(&theme_dir, "dracula", &palette, None).unwrap();
        let (deleted_path, replacement) = session_configuration
            .delete_theme_file(&1, "dracula")
            .unwrap();
        assert_eq!(deleted_path, path);
        assert!(!path.exists());
        assert_eq!(
            replacement,
            config_blocks::built_in_themes()
                .get_theme("dracula")
                .cloned()
        );
        let saved = session_configuration.saved_config_with_theme("gone", None);
        assert!(saved.themes.get_theme("gone").is_none());
        assert!(session_configuration
            .delete_theme_file(&1, "dracula")
            .is_err());
    }
}

#[cfg(test)]
mod adopted_history_tests {
    use super::adopt_client_history;
    use std::collections::HashMap;
    use tessera_utils::session_history::{HistoryMove, SessionHistory};

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn a_handed_over_history_is_the_most_recent_and_toggling_returns_where_the_user_came_from() {
        let mut client_histories = HashMap::new();
        client_histories.insert(
            7,
            SessionHistory {
                back: names(&["older", "s2"]),
                forward: names(&["ahead"]),
                last: Some("older".to_owned()),
            },
        );
        let handed = SessionHistory {
            back: names(&["far", "s1"]),
            forward: vec![],
            last: Some("s1".to_owned()),
        };
        let merged = adopt_client_history(&mut client_histories, "s2", 7, handed);
        assert_eq!(merged.back, names(&["older", "far", "s1"]));
        assert!(merged.forward.is_empty());
        assert_eq!(merged.last.as_deref(), Some("s1"));
        assert_eq!(client_histories.get(&7), Some(&merged));
        let mut toggled = merged.clone();
        assert_eq!(
            toggled.apply(HistoryMove::Toggle, "s2"),
            Some("s1".to_owned())
        );
        let mut walked = merged.clone();
        assert_eq!(walked.apply(HistoryMove::Back, "s2"), Some("s1".to_owned()));
        assert_eq!(
            walked.apply(HistoryMove::Back, "s1"),
            Some("far".to_owned())
        );
        assert_eq!(
            walked.apply(HistoryMove::Back, "far"),
            Some("older".to_owned())
        );
    }

    #[test]
    fn a_client_with_no_history_of_its_own_takes_the_handed_over_one() {
        let mut client_histories = HashMap::new();
        let handed = SessionHistory {
            back: names(&["s1"]),
            forward: vec![],
            last: Some("s1".to_owned()),
        };
        let merged = adopt_client_history(&mut client_histories, "s2", 3, handed.clone());
        assert_eq!(merged, handed);
        assert!(
            adopt_client_history(&mut client_histories, "s2", 4, SessionHistory::default())
                .is_empty()
        );
    }
}

#[cfg(test)]
mod way_home_tests {
    use super::*;
    use tessera_utils::session_history::{home_entry, HistoryMove, SessionHistory};

    #[test]
    fn toggling_back_past_a_remote_arrival_goes_home_to_the_other_machine() {
        let home = home_entry("A-laptop on laptop").unwrap();
        let mut history = SessionHistory::default();
        history.record_switch(&home, "B-main");
        let mut client_histories = HashMap::new();
        client_histories.insert(3, history);
        let step = history_move_switch(
            &mut client_histories,
            "B-main",
            &crate::attention::peers::LiveSessions::default(),
            HistoryMove::Toggle,
            3,
        );
        assert_eq!(step, Ok(HistoryStep::GoHome));
    }

    #[test]
    fn a_saved_remote_history_entry_is_skipped_by_local_toggle() {
        let remote = tessera_utils::session_history::remote_entry("ssh://unavailable", "api");
        let mut history = SessionHistory::default();
        history.record_switch(&remote, "A-laptop");
        let mut client_histories = HashMap::new();
        client_histories.insert(4, history);
        let step = history_move_switch(
            &mut client_histories,
            "A-laptop",
            &crate::attention::peers::LiveSessions::default(),
            HistoryMove::Back,
            4,
        );
        assert!(step.is_err());
    }
}

#[cfg(test)]
mod setup_screen_session_tests {
    use super::session_may_show_setup;

    #[test]
    fn only_a_plain_new_session_may_show_the_setup_screen() {
        assert!(session_may_show_setup(false, false, false, false));
        assert!(!session_may_show_setup(true, false, false, false));
        assert!(!session_may_show_setup(false, true, false, false));
        assert!(!session_may_show_setup(false, false, true, false));
        assert!(!session_may_show_setup(false, false, false, true));
    }
}

pub type ConfigSavedChanges = (Vec<(ClientId, Config)>, Vec<(ClientId, Vec<SettingKey>)>);

pub struct SessionStartup {
    pub client_attributes: ClientAttributes,
    pub config_options: Box<Options>,
    pub layout: Box<Layout>,
    pub cli_assets: CliAssets,
    pub cwd: Option<PathBuf>,
    pub config: Config,
    pub config_file_snapshot: Option<Option<ConfigFileSnapshot>>,
    pub plugin_aliases: PluginAliases,
}

fn switch_targets_current_session(target: &ConnectToSession, own_id: &str, own_name: &str) -> bool {
    match target
        .managed_worktree_id
        .as_deref()
        .or(target.session_id.as_deref())
    {
        Some(id) => id == own_id,
        None => target.name.as_deref() == Some(own_name),
    }
}

fn can_close_source_for_switch(target: &ConnectToSession, own_id: &str, own_name: &str) -> bool {
    // An exact live attach can fail after dispatch if the selected endpoint
    // disappears or changes. Keep the source available without an attach acknowledgment.
    if target.managed_worktree_id.is_none() && target.session_id.is_some() {
        return false;
    }
    (target.name.is_some() || target.managed_worktree_id.is_some())
        && !switch_targets_current_session(target, own_id, own_name)
}

#[cfg(test)]
mod managed_switch_identity_tests {
    use super::*;
    #[test]
    fn managed_server_switch_self_check_uses_id_across_rename_and_name_reuse() {
        let target = ConnectToSession {
            name: Some("reused".into()),
            managed_worktree_id: Some("owned123".into()),
            ..Default::default()
        };
        assert!(
            !switch_targets_current_session(&target, "foreign123", "reused"),
            "matching old name must not reject a different managed ID"
        );
        assert!(
            switch_targets_current_session(&target, "owned123", "renamed-owned"),
            "same managed ID must not look like switching away and delete current session"
        );
        assert!(switch_targets_current_session(
            &ConnectToSession {
                name: Some("ordinary".into()),
                ..Default::default()
            },
            "ordinary123",
            "ordinary"
        ));
    }

    #[test]
    fn an_exact_attach_does_not_close_the_source_during_dispatch() {
        let mut target = ConnectToSession {
            name: Some("destination".into()),
            session_id: Some("destination-id".into()),
            ..Default::default()
        };
        assert!(!can_close_source_for_switch(&target, "source-id", "source"));

        target.session_id = None;
        assert!(can_close_source_for_switch(&target, "source-id", "source"));
    }
}
