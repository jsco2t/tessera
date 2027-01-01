use super::{Screen, ScreenInstruction};
use crate::background_jobs::BackgroundJob;
use crate::panes::PaneId;
use crate::plugins::{PluginInstruction, PopupRequest, PromptCaller, SERVER_NOTICE_CALLER_ID};
use crate::route::{NotificationEnd, PopupScroll};
use crate::tab::{
    ClipboardCopyCompletion, ContextMenuRequest, PopupBehavior, PopupMouseOutcome, PopupPlacement,
    Tab,
};
use crate::{ClientId, ServerInstruction};
use std::collections::BTreeMap;

const PREVIEW_SCROLLBACK_LINES: usize = 300;
use std::time::Instant;
use tessera_utils::data::{
    ClickedPaneAction, ContextMenuAction, ContextMenuContext, ContextMenuEntry, ContextMenuKind,
    ContextMenuTarget, Event, InputMode, KeybindsVec, PipePopupPlacement, PopupCorner,
    PopupOptions,
};
use tessera_utils::errors::prelude::*;
use tessera_utils::input::actions::Action;
use tessera_utils::input::context_menu::context_menu_shortcut;
use tessera_utils::input::context_menu::ContextMenuConfig;
use tessera_utils::input::layout::RunPluginOrAlias;
use tessera_utils::input::mouse::{MouseEvent, MouseEventType};
use tessera_utils::input::sidebar_keys;
use tessera_utils::pane_size::{Size, Viewport};
use tessera_utils::plugin_api::event::ProtobufContextMenuAction;
use tessera_utils::position::Position;
use tessera_utils::prompt::PromptPlacement;

const POPUP_REVEAL_FALLBACK_MS: u64 = 1000;

pub const CONTEXT_MENU_PLUGIN_ALIAS: &str = "context-menu";
pub const SESSION_MANAGER_PLUGIN_ALIAS: &str = "session-manager";
pub const SESSION_CARD_COLS: usize = 72;
pub const SESSION_CARD_ROWS: usize = 13;

pub const SESSION_MANAGER_ROLE: &str = "manager_focused";

pub fn session_manager_coordinates(
    tab: &Tab,
) -> (tessera_utils::data::FloatingPaneCoordinates, Size) {
    let display_area = tab.get_display_area();
    let viewport = tab.get_viewport();
    let (x, y, width, height) =
        session_manager_geometry(display_area.cols, viewport.rows.max(display_area.rows));
    let coordinates = tessera_utils::data::FloatingPaneCoordinates::default()
        .with_x_fixed(x)
        .with_y_fixed(y)
        .with_width_fixed(width)
        .with_height_fixed(height);
    let content = Size {
        rows: height.saturating_sub(2),
        cols: width.saturating_sub(2),
    };
    (coordinates, content)
}

pub fn is_session_manager(run_plugin_or_alias: &RunPluginOrAlias) -> bool {
    run_plugin_or_alias
        .location_string()
        .contains(SESSION_MANAGER_PLUGIN_ALIAS)
}

pub fn session_manager_geometry(
    display_cols: usize,
    display_rows: usize,
) -> (usize, usize, usize, usize) {
    let columns = display_cols.max(20);
    let rows = display_rows.max(10);
    let width = (columns * 3 / 4).max(40).min(columns);
    let height = (rows * 3 / 4).max(10).min(rows);
    let x = columns.saturating_sub(width) / 2;
    let y = rows.saturating_sub(height) / 2;
    (x, y, width, height)
}
pub const SWAP_LAYOUT_NOTIFICATION_MS: u64 = 2000;
pub const SESSION_RENAME_ERROR_REQUEST_ID: u64 = 1;
const CLIPBOARD_NOTICE_CALLER_ID: u32 = u32::MAX - 2;
pub const PIPE_POPUP_INITIAL_COLS: usize = 50;
pub const PIPE_POPUP_INITIAL_ROWS: usize = 8;

pub fn estimated_context_menu_size(
    entries: &[ContextMenuEntry],
    keybinds: &KeybindsVec,
    base_mode: InputMode,
) -> (usize, usize) {
    let widest_item = entries
        .iter()
        .filter_map(|entry| match entry {
            ContextMenuEntry::Item { label, actions, .. } => {
                let shortcut = context_menu_shortcut(keybinds, base_mode, actions)
                    .map(|shortcut| tessera_utils::graphemes::display_width(&shortcut) + 1)
                    .unwrap_or(0);
                Some(tessera_utils::graphemes::display_width(label) + 4 + shortcut)
            },
            ContextMenuEntry::Separator => None,
        })
        .max()
        .unwrap_or(0);
    let width = (widest_item + 3).max(16);
    let height = entries.len() + 2;
    (width, height)
}

pub fn entries_available_to_plugins(entries: Vec<ContextMenuEntry>) -> Vec<ContextMenuEntry> {
    entries
        .into_iter()
        .filter(|entry| match entry {
            ContextMenuEntry::Separator => true,
            ContextMenuEntry::Item { label, actions, .. } => {
                let failure = actions
                    .iter()
                    .find_map(|action| ProtobufContextMenuAction::try_from(action.clone()).err());
                if let Some(reason) = failure {
                    log::warn!(
                        "Right-click menu item \"{}\" was left out: {}",
                        label,
                        reason
                    );
                }
                failure.is_none()
            },
        })
        .collect()
}

pub fn entries_available_here(
    entries: Vec<ContextMenuEntry>,
    on_stack_titles: bool,
) -> Vec<ContextMenuEntry> {
    entries
        .into_iter()
        .filter(|entry| match entry {
            ContextMenuEntry::Separator => true,
            ContextMenuEntry::Item { actions, .. } => {
                actions
                    .iter()
                    .all(|action| match (action, action.as_action()) {
                        (
                            ContextMenuAction::ClickedPane(
                                ClickedPaneAction::ToggleStackListOrientation,
                            ),
                            _,
                        )
                        | (_, Some(Action::ToggleStackListOrientationByPaneId { .. })) => {
                            on_stack_titles
                        },
                        (_, _) => true,
                    })
            },
        })
        .collect()
}

pub fn is_contextual_help(run: &RunPluginOrAlias) -> bool {
    run.get_run_plugin()
        .map(|plugin| {
            plugin.location.display() == "tessera:bars"
                && plugin.configuration.inner().get("role").map(String::as_str)
                    == Some("contextual-help")
        })
        .unwrap_or(false)
}

impl Screen {
    pub(crate) fn page_contextual_help(
        &self,
        client_id: ClientId,
        key: tessera_utils::data::KeyWithModifier,
        claim: impl FnOnce() -> bool,
    ) -> bool {
        if !sidebar_keys::is_help_paging_key(&key)
            || self.client_has_focused_popup(client_id)
            || self.live_views.borrow().captured_by(client_id).is_some()
        {
            return false;
        }
        let mode = self.current_mode_for_client(client_id).0;
        if self
            .client_keybinds
            .get(&client_id)
            .unwrap_or(&self.default_keybinds)
            .iter()
            .find(|(candidate, _)| *candidate == mode)
            .is_some_and(|(_, bindings)| bindings.iter().any(|(bound, _)| *bound == key))
        {
            return false;
        }
        let Ok(tab) = self.get_active_tab(client_id) else {
            return false;
        };
        if tab
            .focused_sidebar_width_key(client_id)
            .is_some_and(|width| sidebar_keys::is_width_toggle(mode, &width, &key))
            || tab
                .get_active_pane_id(client_id)
                .is_some_and(|pane| self.should_route_keys_to_pane(client_id, pane))
        {
            return false;
        }
        let popup = tab
            .unfocused_popup_plugin_ids(client_id)
            .into_iter()
            .rev()
            .find(|id| {
                tab.popup_layer_of(client_id, *id).is_some()
                    && tab
                        .popup_pane(*id)
                        .and_then(|pane| pane.invoked_with().as_ref())
                        .and_then(|run| run.get_run_plugin())
                        .is_some_and(|run| {
                            let run = RunPluginOrAlias::RunPlugin(run);
                            self.contextual_help_origin_matches(&run, client_id, tab.id)
                                && is_contextual_help(&run)
                        })
            });
        let Some(id) = popup else {
            return false;
        };
        if !claim() {
            return false;
        }
        self.bus
            .senders
            .send_to_plugin(PluginInstruction::Update(vec![(
                Some(id),
                Some(client_id),
                Event::Key(key),
            )]))
            .is_ok()
    }

    pub(crate) fn contextual_help_actions(
        &self,
        popup_id: u32,
        client_id: ClientId,
        binding: &tessera_utils::data::ContextualHelpBinding,
    ) -> Option<(Vec<Action>, InputMode)> {
        let (current_mode, base_mode) = self.current_mode_for_client(client_id);
        if current_mode != binding.mode {
            return None;
        }
        let tab = self.get_active_tab(client_id).ok()?;
        if current_mode == InputMode::Tmux && tab.focused_sidebar_id(client_id).is_some() {
            return None;
        }
        if !tab
            .popup_plugin_ids_for_client(client_id)
            .contains(&popup_id)
        {
            return None;
        }
        let pane = tab.popup_pane(popup_id)?;
        let run = pane.invoked_with().as_ref()?.get_run_plugin()?;
        if run.location.display() != "tessera:bars"
            || run.configuration.inner().get("role").map(String::as_str) != Some("contextual-help")
        {
            return None;
        }
        if !self.contextual_help_origin_matches(
            &RunPluginOrAlias::RunPlugin(run),
            client_id,
            tab.id,
        ) {
            return None;
        }
        self.client_keybinds
            .get(&client_id)
            .unwrap_or(&self.default_keybinds)
            .iter()
            .find(|(mode, _)| *mode == binding.mode)?
            .1
            .iter()
            .find(|(key, actions)| {
                *key == binding.key && *actions == binding.actions && !actions.is_empty()
            })
            .map(|(_, actions)| {
                (
                    actions.clone(),
                    base_mode.unwrap_or_else(|| self.base_input_mode()),
                )
            })
    }

    fn contextual_help_origin_matches(
        &self,
        run: &RunPluginOrAlias,
        client_id: ClientId,
        tab_id: usize,
    ) -> bool {
        if !is_contextual_help(run) {
            return true;
        }
        let Some(plugin) = run.get_run_plugin() else {
            return false;
        };
        let configuration = plugin.configuration.inner();
        let mode = configuration
            .get("origin_mode")
            .and_then(|mode| mode.parse::<InputMode>().ok());
        let owner = configuration
            .get("owner_client")
            .and_then(|client| client.parse::<ClientId>().ok());
        let position = configuration
            .get("origin_tab")
            .and_then(|tab| tab.parse::<usize>().ok());
        owner == Some(client_id)
            && mode == Some(self.current_mode_for_client(client_id).0)
            && self.active_tab_ids.get(&client_id) == Some(&tab_id)
            && self.tabs.get(&tab_id).map(|tab| tab.position) == position
    }

    pub fn update_context_menu_enabled(&mut self, context_menu_enabled: bool) {
        self.context_menu_enabled = context_menu_enabled;
        for tab in self.tabs.values_mut() {
            tab.update_context_menu_enabled(context_menu_enabled);
        }
    }
    pub fn update_context_menu_config(
        &mut self,
        client_id: ClientId,
        context_menu_config: ContextMenuConfig,
    ) {
        self.context_menu_configs
            .insert(client_id, context_menu_config);
    }
    fn context_menu_config_for_client(&self, client_id: ClientId) -> &ContextMenuConfig {
        self.context_menu_configs
            .get(&client_id)
            .unwrap_or(&self.default_context_menu_config)
    }
    pub fn handle_popup_mouse_event(&mut self, event: &MouseEvent, client_id: ClientId) -> bool {
        let outcome = match self.get_active_tab_mut(client_id) {
            Ok(tab) => tab.handle_popup_mouse_event(event, client_id),
            Err(_) => None,
        };
        match outcome {
            Some(PopupMouseOutcome::CloseRequested) => {
                self.close_top_popup_for_client(client_id);
                self.render(None).non_fatal();
                true
            },
            Some(PopupMouseOutcome::Consumed) => {
                if event.event_type == MouseEventType::Motion {
                    let cleared = self
                        .get_active_tab_mut(client_id)
                        .map(|tab| tab.clear_hover_under_popups(client_id))
                        .unwrap_or(false);
                    if cleared {
                        self.render(None).non_fatal();
                    }
                }
                true
            },
            None => false,
        }
    }
    fn client_has_focused_popup(&self, client_id: ClientId) -> bool {
        self.tabs
            .values()
            .any(|tab| tab.has_focused_popup_for_client(client_id))
    }
    fn report_popup_state(&self, client_id: ClientId) {
        self.report_popup_state_with_completion(client_id, None);
    }
    pub(super) fn report_popup_state_with_completion(
        &self,
        client_id: ClientId,
        completion: Option<NotificationEnd>,
    ) {
        let takes_all_keys = self
            .tabs
            .values()
            .any(|tab| tab.focused_popup_takes_all_keys(client_id));
        let _ = self
            .bus
            .senders
            .send_to_server(ServerInstruction::PopupStateChanged(
                client_id,
                self.client_has_focused_popup(client_id),
                takes_all_keys,
                completion,
            ));
    }
    fn unload_popups(&self, plugin_ids: &[u32]) {
        for plugin_id in plugin_ids {
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::Unload(*plugin_id));
        }
    }
    pub fn scroll_popup(&mut self, client_id: ClientId, scroll: PopupScroll) -> bool {
        let Ok(tab) = self.get_active_tab(client_id) else {
            return false;
        };
        match scroll {
            PopupScroll::Up(lines) => tab.scroll_top_popup(client_id, true, lines),
            PopupScroll::Down(lines) => tab.scroll_top_popup(client_id, false, lines),
        }
    }
    pub fn dismiss_info_popups(&mut self, client_id: ClientId) -> bool {
        let mut closed_plugin_ids = vec![];
        for tab in self.tabs.values_mut() {
            closed_plugin_ids.append(&mut tab.close_info_popups(client_id));
        }
        self.unload_popups(&closed_plugin_ids);
        !closed_plugin_ids.is_empty()
    }
    pub fn close_popups_with_missing_anchor(&mut self) -> bool {
        let mut closed = vec![];
        for tab in self.tabs.values_mut() {
            closed.append(&mut tab.close_popups_with_missing_anchor());
        }
        if closed.is_empty() {
            return false;
        }
        let mut clients = vec![];
        for (client_id, plugin_id) in closed {
            self.unload_popups(&[plugin_id]);
            if !clients.contains(&client_id) {
                clients.push(client_id);
            }
        }
        for client_id in clients {
            self.forget_context_menu_unless_open(client_id);
            self.report_popup_state(client_id);
        }
        true
    }
    fn forget_context_menu_unless_open(&mut self, client_id: ClientId) {
        let menu_still_open = self
            .open_context_menus
            .get(&client_id)
            .map(|_| {
                self.tabs.values().any(|tab| {
                    tab.popup_plugin_id(client_id)
                        .and_then(|plugin_id| tab.popup_behavior_of_plugin(plugin_id))
                        .map(|behavior| behavior.menu)
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false);
        if !menu_still_open {
            self.open_context_menus.remove(&client_id);
        }
    }
    pub fn close_top_popup_for_client(&mut self, client_id: ClientId) -> bool {
        let closed = match self.get_active_tab_mut(client_id) {
            Ok(tab) => tab.close_top_popup(client_id),
            Err(_) => None,
        };
        match closed {
            Some(plugin_id) => {
                let _ = self
                    .bus
                    .senders
                    .send_to_plugin(PluginInstruction::Unload(plugin_id));
                self.forget_context_menu_unless_open(client_id);
                self.report_popup_state(client_id);
                true
            },
            None => false,
        }
    }
    pub fn record_client_input(&mut self, client_id: ClientId) {
        self.last_client_input.insert(client_id, Instant::now());
    }
    pub fn record_mouse_position(&mut self, client_id: ClientId, position: Position) {
        self.last_mouse_positions.insert(client_id, position);
    }
    pub fn popup_plugin_failed(&mut self, plugin_id: u32) -> bool {
        if self.close_popup_with_plugin_id(plugin_id) {
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::Unload(plugin_id));
            true
        } else {
            false
        }
    }
    pub fn context_menu_item_actions(
        &self,
        plugin_id: u32,
        client_id: ClientId,
        index: usize,
    ) -> Vec<Action> {
        let popup_belongs_to_client = self
            .get_active_tab(client_id)
            .ok()
            .and_then(|tab| tab.popup_plugin_id(client_id))
            == Some(plugin_id);
        if !popup_belongs_to_client {
            return vec![];
        }
        let Some((context, entries)) = self.open_context_menus.get(&client_id) else {
            return vec![];
        };
        match entries.get(index) {
            Some(ContextMenuEntry::Item { actions, .. }) => actions
                .iter()
                .cloned()
                .filter_map(|action| {
                    action.into_action(context.target_pane_id(), context.target_tab_id())
                })
                .collect(),
            _ => vec![],
        }
    }
    pub fn move_popups_to_new_tab(
        &mut self,
        client_id: ClientId,
        old_tab_id: usize,
        new_tab_id: usize,
    ) {
        self.open_context_menus.remove(&client_id);
        self.withdraw_clipboard_copy_notice(client_id);
        let had_focused_popup = self.client_has_focused_popup(client_id);
        let mut closed_plugin_ids = vec![];
        for tab in self.tabs.values_mut() {
            closed_plugin_ids.append(&mut tab.close_focused_popups(client_id));
        }
        self.unload_popups(&closed_plugin_ids);
        let info_popups = self
            .tabs
            .get_mut(&old_tab_id)
            .map(|tab| tab.take_info_popups(client_id))
            .unwrap_or_default();
        let (tab_popups, info_popups): (Vec<_>, Vec<_>) =
            info_popups.into_iter().partition(|popup| {
                popup.behavior.clipboard_notice.is_some()
                    || popup
                        .pane
                        .invoked_with()
                        .as_ref()
                        .and_then(|run| run.get_run_plugin())
                        .map(|plugin| is_contextual_help(&RunPluginOrAlias::RunPlugin(plugin)))
                        .unwrap_or(false)
            });
        let tab_popup_ids: Vec<_> = tab_popups
            .iter()
            .filter_map(|popup| match popup.pane.pid() {
                PaneId::Plugin(id) => Some(id),
                PaneId::Terminal(_) => None,
            })
            .collect();
        self.unload_popups(&tab_popup_ids);
        closed_plugin_ids.extend(tab_popup_ids);
        if let Some(tab) = self.tabs.get_mut(&new_tab_id) {
            tab.adopt_popups(client_id, info_popups);
        } else {
            let plugin_ids: Vec<u32> = info_popups
                .iter()
                .filter_map(|popup| match popup.pane.pid() {
                    PaneId::Plugin(plugin_id) => Some(plugin_id),
                    PaneId::Terminal(_) => None,
                })
                .collect();
            self.unload_popups(&plugin_ids);
        }
        if !closed_plugin_ids.is_empty()
            || self.client_has_focused_popup(client_id) != had_focused_popup
        {
            self.report_popup_state(client_id);
        }
    }
    pub fn close_popup_for_client(&mut self, client_id: ClientId) -> bool {
        self.open_context_menus.remove(&client_id);
        let mut closed_plugin_ids = vec![];
        for tab in self.tabs.values_mut() {
            closed_plugin_ids.append(&mut tab.close_popup(client_id));
        }
        let closed_any = !closed_plugin_ids.is_empty();
        for plugin_id in closed_plugin_ids {
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::Unload(plugin_id));
        }
        if closed_any {
            self.report_popup_state(client_id);
        }
        closed_any
    }
    fn close_menu_popups_for_client(&mut self, client_id: ClientId) {
        self.open_context_menus.remove(&client_id);
        let mut closed_plugin_ids = vec![];
        for tab in self.tabs.values_mut() {
            closed_plugin_ids.append(&mut tab.close_menu_popups(client_id));
        }
        let closed_any = !closed_plugin_ids.is_empty();
        for plugin_id in closed_plugin_ids {
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::Unload(plugin_id));
        }
        if closed_any {
            self.report_popup_state(client_id);
        }
    }
    pub fn close_popup_with_plugin_id(&mut self, plugin_id: u32) -> bool {
        let mut closed_for_client = None;
        for tab in self.tabs.values_mut() {
            if let Some(client_id) = tab.close_popup_with_plugin_id(plugin_id) {
                closed_for_client = Some(client_id);
                break;
            }
        }
        match closed_for_client {
            Some(client_id) => {
                self.forget_context_menu_unless_open(client_id);
                self.report_popup_state(client_id);
                true
            },
            None => false,
        }
    }
    pub fn close_popups_of_closed_tab(&mut self, popups: Vec<(ClientId, u32)>) {
        let mut clients = vec![];
        for (client_id, plugin_id) in popups {
            self.open_context_menus.remove(&client_id);
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::Unload(plugin_id));
            if !clients.contains(&client_id) {
                clients.push(client_id);
            }
        }
        for client_id in clients {
            self.report_popup_state(client_id);
        }
    }
    pub fn send_key_to_popup(
        &mut self,
        client_id: ClientId,
        key_with_modifier: tessera_utils::data::KeyWithModifier,
        raw_bytes: Vec<u8>,
        is_kitty_keyboard_protocol: bool,
    ) -> bool {
        let had_focused_popup = self.client_has_focused_popup(client_id);
        let sent = match self.get_active_tab_mut(client_id) {
            Ok(tab) => tab.send_key_to_popup(
                client_id,
                key_with_modifier,
                raw_bytes,
                is_kitty_keyboard_protocol,
            ),
            Err(_) => false,
        };
        if self.client_has_focused_popup(client_id) != had_focused_popup {
            self.report_popup_state(client_id);
        }
        sent
    }
    pub fn report_popup_state_for_plugin(&self, plugin_id: u32) {
        if let Some(client_id) = self
            .tabs
            .values()
            .find_map(|tab| tab.popup_client_for_plugin(plugin_id))
        {
            self.report_popup_state(client_id);
        }
    }
    pub fn open_context_menu_for_pane(&mut self, request: ContextMenuRequest, client_id: ClientId) {
        let tab_count = self.tabs.len();
        let Ok(tab) = self.get_active_tab(client_id) else {
            return;
        };
        let context = ContextMenuContext {
            kind: request.kind,
            pane_id: Some(request.pane_id.into()),
            pane_is_floating: request.is_floating,
            tab_index: Some(tab.position),
            tab_id: Some(tab.id),
            tab_count,
            line: request.position.line.0.max(0) as usize,
            column: request.position.column.0,
            client_id,
        };
        self.open_context_menu(context, request.on_stack_titles);
    }
    pub fn open_context_menu_for_focused_pane(&mut self, client_id: ClientId) {
        let client_id = match self.get_active_tab(client_id) {
            Ok(_) => client_id,
            Err(_) => match self.get_first_client_id() {
                Some(first_client_id) => first_client_id,
                None => return,
            },
        };
        let Ok(tab) = self.get_active_tab(client_id) else {
            return;
        };
        let Some(pane) = tab.get_active_pane(client_id) else {
            return;
        };
        let request = ContextMenuRequest {
            kind: ContextMenuKind::Pane,
            pane_id: pane.pid(),
            is_floating: tab.pane_id_is_floating(&pane.pid()),
            position: Position::new(pane.get_content_y() as i32, pane.get_content_x() as u16),
            on_stack_titles: false,
        };
        self.open_context_menu_for_pane(request, client_id);
    }
    pub fn open_context_menu_from_plugin(
        &mut self,
        plugin_id: u32,
        client_id: ClientId,
        target: ContextMenuTarget,
        line: usize,
        column: usize,
    ) {
        let (line, column) = self.plugin_relative_to_screen(plugin_id, client_id, line, column);
        let tab_count = self.tabs.len();
        let (kind, tab_index, tab_id) = match target {
            ContextMenuTarget::Tab(tab_index) => {
                match self.tabs.values().find(|tab| tab.position == tab_index) {
                    Some(tab) => (ContextMenuKind::Tab, Some(tab.position), Some(tab.id)),
                    None => return,
                }
            },
            ContextMenuTarget::Bar => match self.get_active_tab(client_id) {
                Ok(tab) => (ContextMenuKind::Bar, Some(tab.position), Some(tab.id)),
                Err(_) => return,
            },
        };
        let pane_id = match kind {
            ContextMenuKind::Bar => Some(PaneId::Plugin(plugin_id).into()),
            _ => None,
        };
        let context = ContextMenuContext {
            kind,
            pane_id,
            pane_is_floating: false,
            tab_index,
            tab_id,
            tab_count,
            line,
            column,
            client_id,
        };
        self.open_context_menu(context, false);
    }
    fn plugin_relative_to_screen(
        &self,
        plugin_id: u32,
        client_id: ClientId,
        line: usize,
        column: usize,
    ) -> (usize, usize) {
        let pane_offset = self
            .get_active_tab(client_id)
            .ok()
            .and_then(|tab| tab.get_pane_with_id(PaneId::Plugin(plugin_id)))
            .or_else(|| {
                self.tabs
                    .values()
                    .find_map(|tab| tab.get_pane_with_id(PaneId::Plugin(plugin_id)))
            })
            .map(|pane| (pane.get_content_y(), pane.get_content_x()));
        match pane_offset {
            Some((y, x)) => (line + y, column + x),
            None => (line, column),
        }
    }
    fn open_context_menu(&mut self, context: ContextMenuContext, on_stack_titles: bool) {
        let client_id = context.client_id;
        let entries = entries_available_to_plugins(
            self.context_menu_config_for_client(client_id)
                .entries_for(context.kind),
        );
        let entries = self.resolve_toggled_context_menu_labels(entries, &context);
        let entries = self.resolve_session_history_context_menu_entries(entries, client_id);
        let entries = self.resolve_hidden_bars_context_menu_entries(entries, &context);
        let entries = if self.attention.config().enabled() {
            entries
        } else {
            tessera_utils::input::context_menu::entries_without_attention(entries)
        };
        let entries = entries_available_here(entries, on_stack_titles);
        let entries = tessera_utils::input::context_menu::normalize_separators(entries);
        if entries.is_empty() {
            return;
        }
        let keybinds = self.keybinds_for_client(client_id);
        let mut mode_info = self
            .mode_info
            .get(&client_id)
            .unwrap_or(&self.default_mode_info)
            .clone();
        let base_mode = mode_info.base_mode.unwrap_or(self.default_mode_info.mode);
        mode_info.base_mode = Some(base_mode);
        let (width, height) = estimated_context_menu_size(&entries, &keybinds, base_mode);
        let anchor = Position::new(context.line as i32, context.column as u16);
        let run_plugin_or_alias =
            match RunPluginOrAlias::from_url(CONTEXT_MENU_PLUGIN_ALIAS, &None, None, None) {
                Ok(run_plugin_or_alias) => run_plugin_or_alias,
                Err(e) => {
                    log::error!("Failed to open context menu: {}", e);
                    return;
                },
            };
        let anchor_pane = context.pane_id.map(PaneId::from);
        self.request_popup(
            client_id,
            run_plugin_or_alias,
            crate::tab::PopupGeometry {
                placement: PopupPlacement::At(anchor),
                size: tessera_utils::pane_size::Size {
                    cols: width,
                    rows: height,
                },
            },
            PopupBehavior::menu(),
            anchor_pane,
            vec![
                Event::ModeUpdate(mode_info),
                Event::ContextMenu(context.clone(), entries.clone()),
            ],
        );
        self.open_context_menus
            .insert(client_id, (context, entries));
    }
    pub fn open_plugin_popup_for_plugin(
        &mut self,
        requesting_plugin_id: u32,
        client_id: ClientId,
        run_plugin_or_alias: RunPluginOrAlias,
        viewport: tessera_utils::pane_size::Viewport,
        options: PopupOptions,
    ) {
        let tessera_utils::pane_size::Viewport {
            y: line,
            x: column,
            cols: width,
            rows: height,
        } = viewport;
        let (line, column) =
            self.plugin_relative_to_screen(requesting_plugin_id, client_id, line, column);
        let placement = match options.corner {
            Some(corner) => PopupPlacement::Corner(corner),
            None => PopupPlacement::At(Position::new(line as i32, column as u16)),
        };
        let behavior = if options.focused {
            PopupBehavior::menu()
        } else {
            PopupBehavior::info()
        }
        .capturing_all_keys(options.capture_all_keys);
        let behavior = match options.outside_click {
            Some(outside_click) => behavior.on_outside_click(outside_click),
            None => behavior,
        };
        self.request_popup(
            client_id,
            run_plugin_or_alias,
            crate::tab::PopupGeometry {
                placement,
                size: tessera_utils::pane_size::Size {
                    cols: width,
                    rows: height,
                },
            },
            behavior,
            None,
            vec![],
        );
    }
    pub(super) fn request_popup(
        &mut self,
        client_id: ClientId,
        run_plugin_or_alias: RunPluginOrAlias,
        geometry: crate::tab::PopupGeometry,
        behavior: PopupBehavior,
        anchor_pane: Option<PaneId>,
        initial_events: Vec<Event>,
    ) {
        let crate::tab::PopupGeometry { placement, size } = geometry;
        let tessera_utils::pane_size::Size {
            cols: width,
            rows: height,
        } = size;
        if behavior.menu {
            self.close_menu_popups_for_client(client_id);
        }
        let Ok(tab) = self.get_active_tab(client_id) else {
            return;
        };
        let (tab_id, tab_index) = (tab.id, tab.position);
        let _ = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::LoadPopup {
                run_plugin_or_alias,
                tab_id,
                tab_index,
                client_id,
                placement,
                behavior,
                anchor_pane,
                size: Size {
                    rows: height,
                    cols: width,
                },
                initial_events,
                pipe: None,
            });
    }
    fn most_recently_active(&self, candidates: impl Iterator<Item = ClientId>) -> Option<ClientId> {
        candidates.max_by_key(|client_id| {
            (
                self.last_client_input.get(client_id).copied(),
                std::cmp::Reverse(*client_id),
            )
        })
    }
    pub fn pipe_popup_owner(
        &self,
        caller_pane_id: Option<PaneId>,
    ) -> Option<(ClientId, usize, Option<PaneId>)> {
        let caller_tab_id = caller_pane_id.and_then(|pane_id| {
            self.tabs
                .iter()
                .find(|(_, tab)| tab.get_pane_with_id(pane_id).is_some())
                .map(|(tab_id, _)| *tab_id)
        });
        let connected: Vec<ClientId> = self.active_tab_ids.keys().copied().collect();
        if let (Some(pane_id), Some(tab_id)) = (caller_pane_id, caller_tab_id) {
            let focused_on_caller = connected.iter().copied().filter(|client_id| {
                self.active_tab_ids.get(client_id) == Some(&tab_id)
                    && self
                        .tabs
                        .get(&tab_id)
                        .and_then(|tab| tab.get_active_pane_id(*client_id))
                        == Some(pane_id)
            });
            if let Some(client_id) = self.most_recently_active(focused_on_caller) {
                return Some((client_id, tab_id, Some(pane_id)));
            }
            let in_caller_tab = connected
                .iter()
                .copied()
                .filter(|client_id| self.active_tab_ids.get(client_id) == Some(&tab_id));
            if let Some(client_id) = self.most_recently_active(in_caller_tab) {
                return Some((client_id, tab_id, Some(pane_id)));
            }
        }
        let client_id = self.most_recently_active(connected.iter().copied())?;
        let tab_id = *self.active_tab_ids.get(&client_id)?;
        Some((client_id, tab_id, None))
    }
    pub fn open_pipe_popup(
        &mut self,
        pipe_id: String,
        run_plugin_or_alias: RunPluginOrAlias,
        caller_pane_id: Option<PaneId>,
        placement: PipePopupPlacement,
        behavior: crate::tab::PopupBehavior,
    ) {
        let crate::tab::PopupBehavior {
            focused,
            capture_all_keys,
            outside_click,
            ..
        } = behavior;
        let Some((client_id, tab_id, pane_in_tab)) = self.pipe_popup_owner(caller_pane_id) else {
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::PipePopupFailed {
                    pipe_id,
                    error: "No user is attached to this session to answer the prompt".to_owned(),
                });
            return;
        };
        self.load_answer_popup(
            PopupRequest::Cli(pipe_id),
            run_plugin_or_alias,
            crate::screen::popups::PopupCaller {
                client_id,
                tab_id,
                pane_in_tab,
                caller_pane_id,
            },
            placement,
            crate::tab::PopupBehavior {
                focused,
                capture_all_keys,
                outside_click,
                menu: false,
                clipboard_notice: None,
            },
        );
    }
    pub fn open_prompt_popup(
        &mut self,
        caller: PromptCaller,
        owner_client_id: ClientId,
        caller_pane_id: Option<PaneId>,
        run_plugin_or_alias: RunPluginOrAlias,
        placement: Option<PromptPlacement>,
        behavior: crate::tab::PopupBehavior,
    ) {
        let clipboard_notice = (caller.plugin_id == CLIPBOARD_NOTICE_CALLER_ID).then_some(caller);
        if (clipboard_notice.is_some() && !self.clipboard_notice_is_current(caller))
            || (caller.is_rename_dialogue() && !self.has_current_rename_prompt(caller))
        {
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::WithdrawPrompt(caller));
            return;
        }
        let crate::tab::PopupBehavior {
            focused,
            capture_all_keys,
            outside_click,
            ..
        } = behavior;
        let tab_id = match self.active_tab_ids.get(&owner_client_id) {
            Some(tab_id) if self.tabs.contains_key(tab_id) => *tab_id,
            _ => {
                let _ = self
                    .bus
                    .senders
                    .send_to_plugin(PluginInstruction::PromptPopupFailed {
                        caller,
                        error: "The user this prompt is for is not attached".to_owned(),
                    });
                return;
            },
        };
        let (pipe_placement, explicit_pane) = match placement {
            None => (PipePopupPlacement::Pane, None),
            Some(PromptPlacement::Pane(pane_id)) => {
                (PipePopupPlacement::Pane, Some(PaneId::from(pane_id)))
            },
            Some(PromptPlacement::Center) => (PipePopupPlacement::Center, None),
            Some(PromptPlacement::Mouse) => (PipePopupPlacement::Mouse, None),
            Some(PromptPlacement::Cursor) => (PipePopupPlacement::Cursor, None),
            Some(PromptPlacement::Corner(corner)) => (
                match corner {
                    PopupCorner::TopLeft => PipePopupPlacement::TopLeft,
                    PopupCorner::TopRight => PipePopupPlacement::TopRight,
                    PopupCorner::BottomLeft => PipePopupPlacement::BottomLeft,
                    PopupCorner::BottomRight => PipePopupPlacement::BottomRight,
                },
                None,
            ),
        };
        let caller_pane_id = caller_pane_id.filter(|pane_id| {
            self.tabs
                .values()
                .any(|tab| tab.get_pane_with_id(*pane_id).is_some())
        });
        let placement_pane = self.tabs.get(&tab_id).and_then(|tab| {
            explicit_pane
                .or(caller_pane_id)
                .filter(|pane_id| tab.get_pane_with_id(*pane_id).is_some())
                .or_else(|| tab.get_active_pane_id(owner_client_id))
        });
        self.load_answer_popup(
            PopupRequest::Prompt(caller),
            run_plugin_or_alias,
            crate::screen::popups::PopupCaller {
                client_id: owner_client_id,
                tab_id,
                pane_in_tab: placement_pane,
                caller_pane_id,
            },
            pipe_placement,
            crate::tab::PopupBehavior {
                focused,
                capture_all_keys,
                outside_click,
                menu: false,
                clipboard_notice,
            },
        );
    }
    fn load_answer_popup(
        &mut self,
        popup_request: PopupRequest,
        run_plugin_or_alias: RunPluginOrAlias,
        caller: PopupCaller,
        placement: PipePopupPlacement,
        behavior: crate::tab::PopupBehavior,
    ) {
        let PopupCaller {
            client_id,
            tab_id,
            pane_in_tab,
            caller_pane_id,
        } = caller;
        let crate::tab::PopupBehavior {
            focused,
            capture_all_keys,
            outside_click,
            clipboard_notice,
            ..
        } = behavior;
        let Some(tab) = self.tabs.get(&tab_id) else {
            return;
        };
        let bounds = tab.popup_bounds();
        let caller_pane = caller_pane_id.and_then(|pane_id| {
            self.tabs
                .values()
                .find_map(|tab| tab.get_pane_with_id(pane_id))
        });
        let caller_title = caller_pane
            .map(|pane| pane.current_title())
            .unwrap_or_default();
        let caller_tab_name = caller_pane_id.and_then(|pane_id| {
            self.tabs
                .values()
                .find(|tab| tab.get_pane_with_id(pane_id).is_some())
                .filter(|caller_tab| caller_tab.id != tab_id)
                .map(|caller_tab| caller_tab.name.clone())
        });
        let pane_area = pane_in_tab
            .and_then(|pane_id| tab.get_pane_with_id(pane_id))
            .map(|pane| {
                let geom = pane.current_geom();
                Viewport {
                    x: geom.x,
                    y: geom.y,
                    rows: geom.rows.as_usize(),
                    cols: geom.cols.as_usize(),
                }
            });
        let focused_area = tab
            .get_active_pane_id(client_id)
            .and_then(|pane_id| tab.get_pane_with_id(pane_id))
            .map(|pane| {
                let geom = pane.current_geom();
                Viewport {
                    x: geom.x,
                    y: geom.y,
                    rows: geom.rows.as_usize(),
                    cols: geom.cols.as_usize(),
                }
            })
            .unwrap_or(bounds);
        let cursor_position = tab
            .get_active_terminal_cursor_position(client_id)
            .map(|(x, y, _)| Position::new((y + 1) as i32, x as u16));
        let at_cursor = cursor_position
            .map(PopupPlacement::At)
            .unwrap_or(PopupPlacement::CenteredIn(focused_area));
        let popup_placement = match placement {
            PipePopupPlacement::Pane => PopupPlacement::CenteredIn(pane_area.unwrap_or(bounds)),
            PipePopupPlacement::Center => PopupPlacement::CenteredIn(bounds),
            PipePopupPlacement::Mouse => match self.last_mouse_positions.get(&client_id) {
                Some(position) => PopupPlacement::At(*position),
                None => at_cursor,
            },
            PipePopupPlacement::Cursor => at_cursor,
            PipePopupPlacement::TopLeft
            | PipePopupPlacement::TopRight
            | PipePopupPlacement::BottomLeft
            | PipePopupPlacement::BottomRight => match placement.corner() {
                Some(corner) => PopupPlacement::Corner(corner),
                None => PopupPlacement::CenteredIn(bounds),
            },
        };
        let mut behavior = if focused {
            PopupBehavior::prompt()
        } else {
            PopupBehavior::info()
        }
        .capturing_all_keys(capture_all_keys)
        .on_outside_click(outside_click);
        behavior.clipboard_notice = clipboard_notice;
        let mut caller_args = BTreeMap::new();
        if let Some(pane_id) = caller_pane_id {
            let pane_id: tessera_utils::data::PaneId = pane_id.into();
            caller_args.insert(
                tessera_utils::prompt::CALLER_PANE_ID_ARG.to_owned(),
                pane_id.to_string(),
            );
        }
        caller_args.insert(
            tessera_utils::prompt::CALLER_PANE_TITLE_ARG.to_owned(),
            caller_title,
        );
        if let Some(caller_tab_name) = caller_tab_name {
            caller_args.insert(
                tessera_utils::prompt::CALLER_TAB_NAME_ARG.to_owned(),
                caller_tab_name,
            );
        }
        let rename_caller = match &popup_request {
            PopupRequest::Prompt(caller) if caller.is_rename_dialogue() => Some(*caller),
            _ => None,
        };
        let result = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::LoadPopup {
                run_plugin_or_alias,
                tab_id,
                tab_index: tab.position,
                client_id,
                placement: popup_placement,
                behavior,
                anchor_pane: if focused { pane_in_tab } else { None },
                size: Size {
                    rows: PIPE_POPUP_INITIAL_ROWS,
                    cols: PIPE_POPUP_INITIAL_COLS,
                },
                initial_events: vec![],
                pipe: Some((popup_request, caller_args)),
            });
        if result.is_err() {
            if let Some(caller) = rename_caller {
                self.withdraw_rename_prompt(caller.client_id);
            }
        }
    }
    pub fn add_popup(
        &mut self,
        plugin_id: u32,
        target: PopupTarget,
        run_plugin_or_alias: RunPluginOrAlias,
        geometry: crate::tab::PopupGeometry,
        behavior: PopupBehavior,
    ) -> Result<()> {
        let PopupTarget {
            client_id,
            tab_id,
            anchor_pane,
        } = target;
        let crate::tab::PopupGeometry { placement, size } = geometry;
        let tessera_utils::pane_size::Size {
            cols: width,
            rows: height,
        } = size;
        if behavior
            .clipboard_notice
            .is_some_and(|caller| !self.clipboard_notice_is_current(caller))
            || !self.contextual_help_origin_matches(&run_plugin_or_alias, client_id, tab_id)
            || !self.accept_mode_hints_popup(&run_plugin_or_alias, client_id)
        {
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::Unload(plugin_id));
            return Ok(());
        }
        let anchor_still_exists = anchor_pane
            .map(|pane_id| {
                self.tabs
                    .get(&tab_id)
                    .map(|tab| tab.get_pane_with_id(pane_id).is_some())
                    .unwrap_or(false)
            })
            .unwrap_or(true);
        let tab_id = match self.active_tab_ids.get(&client_id) {
            Some(current_tab_id) if !behavior.focused && behavior.clipboard_notice.is_none() => {
                *current_tab_id
            },
            _ => tab_id,
        };
        let client_is_still_on_tab =
            anchor_still_exists && self.active_tab_ids.get(&client_id) == Some(&tab_id);
        if !client_is_still_on_tab {
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::Unload(plugin_id));
            return Ok(());
        }
        let clipboard_deadline = behavior
            .clipboard_notice
            .and_then(|caller| self.clipboard_notice_requests.get(&caller.client_id))
            .and_then(|(_, _, deadline)| *deadline);
        let title = run_plugin_or_alias.location_string();
        let invoked_with = Some(tessera_utils::input::layout::Run::Plugin(
            run_plugin_or_alias,
        ));
        let replaced = match self.tabs.get_mut(&tab_id) {
            Some(tab) => {
                let replaced = tab.open_popup(
                    client_id,
                    plugin_id,
                    crate::tab::PopupGeometry {
                        placement,
                        size: tessera_utils::pane_size::Size {
                            cols: width,
                            rows: height,
                        },
                    },
                    behavior,
                    invoked_with,
                    title,
                )?;
                tab.set_popup_anchor(plugin_id, anchor_pane);
                tab.hold_back_popup(plugin_id, clipboard_deadline);
                replaced
            },
            None => return Ok(()),
        };
        for replaced_plugin_id in replaced {
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::Unload(replaced_plugin_id));
        }
        // A command notice should only reveal on actual content. If none has
        // arrived by the deadline, the fallback discards the held popup.
        let reveal_delay_ms = clipboard_deadline
            .map(|deadline| {
                deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis() as u64
                    + 1
            })
            .unwrap_or(POPUP_REVEAL_FALLBACK_MS);
        self.schedule_popup_reveal(plugin_id, reveal_delay_ms);
        self.report_popup_state(client_id);
        self.report_client_visible_plugins();
        self.render(None)
    }
    pub fn set_popup_size(&mut self, plugin_id: u32, width: usize, height: usize) -> Result<()> {
        for tab in self.tabs.values_mut() {
            if tab.has_popup_plugin(plugin_id) {
                tab.resize_popup(plugin_id, width, height);
                break;
            }
        }
        self.render(None)
    }
    pub fn reveal_popup(&mut self, plugin_id: u32) -> Result<()> {
        let revealed = self
            .tabs
            .values_mut()
            .any(|tab| tab.reveal_popup(plugin_id));
        if revealed {
            self.render(None)?;
        }
        Ok(())
    }
    pub fn toggle_session_card(&mut self, client_id: ClientId) {
        if self.release_live_view_for_the_inbox_key(client_id) {
            return;
        }
        let Ok(tab) = self.get_active_tab(client_id) else {
            return;
        };
        let open_browser = tab.floating_plugin_for_location(SESSION_MANAGER_PLUGIN_ALIAS);
        let browser_hidden = !tab.are_floating_panes_visible();
        match tab.popup_for_location(client_id, SESSION_MANAGER_PLUGIN_ALIAS) {
            Some((plugin_id, true)) => self.pipe_to_popup_plugin(plugin_id, client_id, "close"),
            Some((plugin_id, false)) => {
                self.set_popup_focused(plugin_id, true);
                self.pipe_to_popup_plugin(plugin_id, client_id, "focus_card");
            },
            None => match open_browser {
                Some(plugin_id) if browser_hidden => {
                    self.reveal_session_manager(plugin_id, client_id)
                },
                Some(plugin_id) => self.pipe_to_popup_plugin(plugin_id, client_id, "close"),
                None => self.request_session_card(client_id, true),
            },
        }
    }
    fn reveal_session_manager(&mut self, plugin_id: u32, client_id: ClientId) {
        let Ok(tab) = self.get_active_tab_mut(client_id) else {
            return;
        };
        if let Err(e) = tab.focus_pane_with_id(PaneId::Plugin(plugin_id), true, false, client_id) {
            log::error!("Failed to show the session manager: {}", e);
            return;
        }
        self.render(None).non_fatal();
        self.log_and_report_session_state().non_fatal();
    }
    fn pipe_to_popup_plugin(&self, plugin_id: u32, client_id: ClientId, name: &str) {
        let _ = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::KeybindPipe {
                name: name.to_owned(),
                payload: None,
                plugin: None,
                args: None,
                configuration: None,
                floating: None,
                pane_id_to_replace: None,
                pane_title: None,
                cwd: None,
                skip_cache: false,
                cli_client_id: client_id,
                plugin_and_client_id: Some((plugin_id, client_id)),
                notification_end: None,
            });
    }
    pub fn open_session_card(&mut self, client_id: ClientId) {
        if !self.attention.config().enabled() {
            self.pending_session_card = None;
            return;
        }
        if self.get_active_tab(client_id).is_err() {
            self.pending_session_card = Some(client_id);
            return;
        }
        self.pending_session_card = None;
        self.request_session_card(client_id, false);
    }
    fn request_session_card(&mut self, client_id: ClientId, focused: bool) {
        if focused {
            self.open_session_manager(client_id);
            return;
        }
        let mut configuration = BTreeMap::from([("role".to_owned(), "card_startup".to_owned())]);
        if let Some(away_since_ms) = self.pending_session_card_away_since.remove(&client_id) {
            configuration.insert("away_since_ms".to_owned(), away_since_ms.to_string());
        }
        let run_plugin_or_alias = match RunPluginOrAlias::from_url(
            SESSION_MANAGER_PLUGIN_ALIAS,
            &Some(configuration),
            None,
            None,
        ) {
            Ok(run_plugin_or_alias) => run_plugin_or_alias,
            Err(e) => {
                log::error!("Failed to open the session card: {}", e);
                return;
            },
        };
        let mut mode_info = self
            .mode_info
            .get(&client_id)
            .unwrap_or(&self.default_mode_info)
            .clone();
        mode_info.base_mode = Some(mode_info.base_mode.unwrap_or(self.default_mode_info.mode));
        self.request_popup(
            client_id,
            run_plugin_or_alias,
            crate::tab::PopupGeometry {
                placement: PopupPlacement::Corner(PopupCorner::TopRight),
                size: tessera_utils::pane_size::Size {
                    cols: SESSION_CARD_COLS,
                    rows: SESSION_CARD_ROWS,
                },
            },
            PopupBehavior::info(),
            None,
            vec![Event::ModeUpdate(mode_info)],
        );
    }
    fn open_session_manager(&mut self, client_id: ClientId) {
        let Ok(tab) = self.get_active_tab(client_id) else {
            return;
        };
        let (coordinates, content) = session_manager_coordinates(tab);
        let tab_index = tab.position;
        let configuration = BTreeMap::from([("role".to_owned(), SESSION_MANAGER_ROLE.to_owned())]);
        let run_plugin_or_alias = match RunPluginOrAlias::from_url(
            SESSION_MANAGER_PLUGIN_ALIAS,
            &Some(configuration),
            None,
            None,
        ) {
            Ok(run_plugin_or_alias) => run_plugin_or_alias,
            Err(e) => {
                log::error!("Failed to open the session manager: {}", e);
                return;
            },
        };
        let _ = self.bus.senders.send_to_plugin(PluginInstruction::Load(
            Some(true),
            false,
            false,
            None,
            run_plugin_or_alias,
            Some(tab_index),
            None,
            client_id,
            content,
            None,
            None,
            false,
            Some(true),
            Some(coordinates),
            None,
        ));
    }
    pub fn terminal_input_submitted(&mut self, client_id: ClientId) {
        if self.terminal_command_submitted {
            return;
        }
        let Ok(tab) = self.get_active_tab(client_id) else {
            return;
        };
        if tab.has_focused_popup_for_client(client_id) {
            return;
        }
        if !matches!(tab.get_active_pane_id(client_id), Some(PaneId::Terminal(_))) {
            return;
        }
        self.terminal_command_submitted = true;
        let _ = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::Update(vec![(
                None,
                None,
                Event::TerminalCommandSubmitted,
            )]));
        let _ = self
            .bus
            .senders
            .send_to_background_jobs(BackgroundJob::SessionSuggestions(
                crate::session_suggestions::SessionSuggestionsJob::CommandSubmitted,
            ));
        let _ = self
            .bus
            .senders
            .send_to_server(ServerInstruction::TerminalCommandSubmitted);
    }
    pub fn terminal_escape_pressed(&mut self, client_id: ClientId) {
        let Ok(tab) = self.get_active_tab(client_id) else {
            return;
        };
        for plugin_id in tab.unfocused_popup_plugin_ids(client_id) {
            self.pipe_to_popup_plugin(plugin_id, client_id, "escape");
        }
    }
    pub fn open_pending_session_card(&mut self) {
        if let Some(client_id) = self.pending_session_card {
            self.open_session_card(client_id);
        }
    }
    pub fn set_popup_focused(&mut self, plugin_id: u32, focused: bool) {
        let mut changed_client = None;
        for tab in self.tabs.values_mut() {
            if let Some(client_id) = tab.set_popup_focused(plugin_id, focused) {
                changed_client = Some(client_id);
                break;
            }
        }
        if let Some(client_id) = changed_client {
            self.report_popup_state(client_id);
            self.render(None).non_fatal();
        }
    }
    pub fn popup_to_floating_pane(
        &mut self,
        plugin_id: u32,
        coordinates: Option<tessera_utils::data::FloatingPaneCoordinates>,
    ) -> bool {
        self.convert_popup_to_floating_pane(plugin_id, coordinates, None)
    }
    fn convert_popup_to_floating_pane(
        &mut self,
        plugin_id: u32,
        coordinates: Option<tessera_utils::data::FloatingPaneCoordinates>,
        pipe_after: Option<String>,
    ) -> bool {
        let mut converted_for = None;
        for tab in self.tabs.values_mut() {
            if tab.has_popup_plugin(plugin_id) {
                match tab.popup_to_floating_pane(plugin_id, coordinates.clone()) {
                    Ok(client_id) => converted_for = client_id,
                    Err(e) => log::error!("Failed to move popup to a floating pane: {}", e),
                }
                break;
            }
        }
        let Some(client_id) = converted_for else {
            return false;
        };
        let _ = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::PopupBecamePane {
                plugin_id,
                client_id,
                pipe_after,
            });
        self.report_plugin_tab_indices();
        self.report_popup_state(client_id);
        self.render(None).non_fatal();
        let _ = self.log_and_report_session_state();
        true
    }
    pub fn focus_popup_plugin_as_floating_pane(
        &mut self,
        run_plugin: &RunPluginOrAlias,
        client_id: ClientId,
    ) -> Option<u32> {
        let plugin_id = self
            .get_active_tab(client_id)
            .ok()
            .and_then(|tab| tab.find_popup_plugin(run_plugin))
            .map(|(_, plugin_id)| plugin_id)?;
        if self.convert_popup_to_floating_pane(plugin_id, None, Some("expand".to_owned())) {
            Some(plugin_id)
        } else {
            None
        }
    }
    pub fn show_swap_layout_notification(&mut self, client_id: ClientId) {
        if !self.swap_layout_notification {
            return;
        }
        let Ok(tab) = self.get_active_tab(client_id) else {
            return;
        };
        let layout_name = tab
            .swap_layout_info()
            .0
            .unwrap_or_else(|| "custom".to_owned());
        let request =
            tessera_utils::prompt::PromptRequest::notify(format!("Layout: {}", layout_name))
                .timeout(std::time::Duration::from_millis(
                    SWAP_LAYOUT_NOTIFICATION_MS,
                ));
        let _ = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::PromptRequest {
                caller: PromptCaller {
                    plugin_id: SERVER_NOTICE_CALLER_ID,
                    client_id,
                    request_id: 0,
                },
                owner_client_id: client_id,
                caller_pane_id: None,
                request,
            });
    }
    pub(super) fn start_clipboard_copy_notice(
        &mut self,
        client_id: ClientId,
        completion: ClipboardCopyCompletion,
    ) {
        let Some(tab_id) = self.active_tab_ids.get(&client_id).copied() else {
            return;
        };
        self.withdraw_clipboard_copy_notice(client_id);
        let deadline = match &completion {
            ClipboardCopyCompletion::Command(pending) => Some(pending.deadline),
            ClipboardCopyCompletion::Dispatched => None,
            ClipboardCopyCompletion::Failed => return,
        };
        let caller = PromptCaller {
            plugin_id: CLIPBOARD_NOTICE_CALLER_ID,
            client_id,
            request_id: self.next_clipboard_notice_request_id,
        };
        self.next_clipboard_notice_request_id += 1;
        self.clipboard_notice_requests
            .insert(client_id, (caller, tab_id, deadline));

        if let ClipboardCopyCompletion::Command(pending) = completion {
            let sender = self.bus.senders.to_screen.clone();
            crate::global_async_runtime::get_tokio_runtime().spawn(async move {
                // A clipboard owner can outlive this notice window. It still gets reaped.
                if let Ok(Ok(())) =
                    tokio::time::timeout_at(pending.deadline.into(), pending.completion).await
                {
                    if let Some(sender) = sender {
                        let _ = sender.send(ScreenInstruction::ClipboardCopyCompleted(caller));
                    }
                }
            });
        } else {
            self.show_clipboard_copy_notice(caller, "Clipboard write sent");
        }
    }
    fn clipboard_notice_is_current(&self, caller: PromptCaller) -> bool {
        self.clipboard_notice_requests
            .get(&caller.client_id)
            .is_some_and(|(current, tab_id, deadline)| {
                *current == caller
                    && self.active_tab_ids.get(&caller.client_id) == Some(tab_id)
                    && deadline.is_none_or(|deadline| Instant::now() < deadline)
            })
    }
    pub(super) fn withdraw_clipboard_copy_notice(&mut self, client_id: ClientId) {
        if let Some((caller, _, _)) = self.clipboard_notice_requests.remove(&client_id) {
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::WithdrawPrompt(caller));
        }
    }
    pub(super) fn show_clipboard_copy_notice(&self, caller: PromptCaller, message: &str) {
        if !self.clipboard_notice_is_current(caller) {
            return;
        }
        let request = tessera_utils::prompt::PromptRequest::notify(message)
            .hide_pane_name()
            .hide_tab_name()
            .timeout(std::time::Duration::from_millis(1500));
        let _ = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::PromptRequest {
                caller,
                owner_client_id: caller.client_id,
                caller_pane_id: None,
                request,
            });
    }
    pub fn show_session_rename_error(&mut self, client_id: ClientId, error_text: String) {
        let request =
            tessera_utils::prompt::PromptRequest::info("Could not rename session", error_text);
        let _ = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::PromptRequest {
                caller: PromptCaller {
                    plugin_id: SERVER_NOTICE_CALLER_ID,
                    client_id,
                    request_id: SESSION_RENAME_ERROR_REQUEST_ID,
                },
                owner_client_id: client_id,
                caller_pane_id: None,
                request,
            });
    }
    pub fn session_preview(
        &mut self,
        tab_index: Option<usize>,
        pane_id: Option<(u32, bool)>,
        anchor: Option<tessera_utils::data::PreviewAnchor>,
    ) -> tessera_utils::data::SessionPreview {
        let wanted_pane = pane_id.map(|(id, is_plugin)| {
            if is_plugin {
                PaneId::Plugin(id)
            } else {
                PaneId::Terminal(id)
            }
        });
        let client_id = self.get_first_client_id();
        let mut tabs: Vec<(usize, String)> = self
            .tabs
            .values()
            .map(|tab| (tab.position, tab.name.clone()))
            .collect();
        tabs.sort_by_key(|(position, _)| *position);
        let tab_names = tabs.into_iter().map(|(_, name)| name).collect();
        let active_tab_index = client_id
            .and_then(|client_id| self.active_tab_ids.get(&client_id))
            .and_then(|tab_id| self.tabs.get(tab_id))
            .map(|tab| tab.position);
        let tab_of_wanted_pane = match (tab_index, wanted_pane) {
            (None, Some(pane_id)) => self
                .tabs
                .values()
                .find(|tab| tab.get_pane_with_id(pane_id).is_some())
                .map(|tab| tab.position),
            _ => None,
        };
        let wanted_index = tab_index
            .or(tab_of_wanted_pane)
            .or(active_tab_index)
            .unwrap_or(0);
        let connected_clients = self.active_tab_ids.keys().len();
        let pane_client = client_id.unwrap_or(1);
        let mut ordered_tabs: Vec<&Tab> = self.tabs.values().collect();
        ordered_tabs.sort_by_key(|tab| tab.position);
        let preview_tabs = ordered_tabs
            .into_iter()
            .map(|tab| {
                let focused_pane = tab.get_active_pane_id_or_first_selectable(pane_client);
                tessera_utils::data::SessionPreviewTab {
                    name: tab.display_name(),
                    active: Some(tab.position) == active_tab_index,
                    panes: tab
                        .preview_panes()
                        .into_iter()
                        .map(|(pane_id, title)| {
                            let (id, is_plugin) = match pane_id {
                                PaneId::Terminal(id) => (id, false),
                                PaneId::Plugin(id) => (id, true),
                            };
                            tessera_utils::data::SessionPreviewPane {
                                id,
                                is_plugin,
                                title,
                                focused: focused_pane == Some(pane_id),
                                contents: None,
                            }
                        })
                        .collect(),
                }
            })
            .collect();
        let (contents, pane_count, shown_pane, anchor_line) = match self
            .tabs
            .values_mut()
            .find(|tab| tab.position == wanted_index)
        {
            Some(tab) => {
                let pane_count = tab.get_selectable_tiled_panes_count()
                    + tab.get_selectable_floating_panes_count();
                let shown_pane = wanted_pane
                    .filter(|pane_id| tab.get_pane_with_id(*pane_id).is_some())
                    .or_else(|| tab.get_active_pane_id_or_first_selectable(pane_client));
                let (contents, anchor_line) = match (shown_pane, anchor) {
                    (Some(pane_id), Some(anchor)) => tab
                        .get_pane_with_id(pane_id)
                        .map(|pane| pane.preview_with_anchor(anchor, PREVIEW_SCROLLBACK_LINES))
                        .unwrap_or_default(),
                    (Some(pane_id), None) => (
                        tab.get_dump_with_ansi_terminal_screen(pane_id, false)
                            .unwrap_or_default(),
                        None,
                    ),
                    (None, _) => (String::new(), None),
                };
                (contents, pane_count, shown_pane, anchor_line)
            },
            None => (String::new(), 0, None, None),
        };
        tessera_utils::data::SessionPreview {
            session_name: self.session_name.clone(),
            tab_index: Some(wanted_index),
            active_tab_index,
            tab_names,
            contents,
            pane_count,
            connected_clients,
            error: None,
            tabs: preview_tabs,
            pane_id: shown_pane.map(|pane_id| match pane_id {
                PaneId::Terminal(id) => (id, false),
                PaneId::Plugin(id) => (id, true),
            }),
            anchor_line,
        }
    }
    fn schedule_popup_reveal(&self, plugin_id: u32, delay_ms: u64) {
        let _ = self
            .bus
            .senders
            .send_to_background_jobs(BackgroundJob::RevealPopupAfter {
                plugin_id,
                delay_ms,
            });
    }
}

pub struct PopupTarget {
    pub client_id: ClientId,
    pub tab_id: usize,
    pub anchor_pane: Option<PaneId>,
}

pub struct PopupCaller {
    pub client_id: ClientId,
    pub tab_id: usize,
    pub pane_in_tab: Option<PaneId>,
    pub caller_pane_id: Option<PaneId>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessera_utils::data::{BareKey, KeyWithModifier};

    #[test]
    fn items_for_the_clicked_pane_or_tab_and_with_explicit_ids_reach_the_plugin() {
        use tessera_utils::data::{ClickedTabAction, Direction};
        let entries = vec![
            ContextMenuEntry::item(
                "Close pane",
                vec![ContextMenuAction::ClickedPane(
                    ClickedPaneAction::CloseFocus,
                )],
            ),
            ContextMenuEntry::item(
                "Move tab left",
                vec![ContextMenuAction::ClickedTab(ClickedTabAction::Move(
                    Direction::Left,
                ))],
            ),
            ContextMenuEntry::item(
                "Move tab to end",
                vec![ContextMenuAction::ClickedTab(
                    ClickedTabAction::MoveToPosition(tessera_utils::data::TAB_POSITION_END),
                )],
            ),
            ContextMenuEntry::Separator,
            ContextMenuEntry::item(
                "Close pane 3",
                vec![Action::CloseFocusByPaneId {
                    pane_id: tessera_utils::data::PaneId::Terminal(3),
                }
                .into()],
            ),
            ContextMenuEntry::item("Detach", vec![Action::Detach.into()]),
        ];
        assert_eq!(entries_available_to_plugins(entries.clone()), entries);
    }

    #[test]
    fn the_stack_title_item_is_only_offered_on_stack_titles() {
        let entries = vec![
            ContextMenuEntry::item(
                "Show titles in a row",
                vec![ContextMenuAction::ClickedPane(
                    ClickedPaneAction::ToggleStackListOrientation,
                )],
            ),
            ContextMenuEntry::item("Detach", vec![Action::Detach.into()]),
        ];
        let labels = |entries: Vec<ContextMenuEntry>| -> Vec<String> {
            entries
                .iter()
                .filter_map(|entry| entry.label().map(|label| label.to_owned()))
                .collect()
        };
        assert_eq!(
            labels(entries_available_here(entries.clone(), false)),
            vec!["Detach".to_owned()]
        );
        assert_eq!(
            labels(entries_available_here(entries, true)),
            vec!["Show titles in a row".to_owned(), "Detach".to_owned()]
        );
    }

    #[test]
    fn items_that_cannot_reach_the_plugin_are_left_out() {
        use tessera_utils::data::{ClickedTabAction, Direction};
        let entries = vec![
            ContextMenuEntry::item(
                "Move tab up",
                vec![ContextMenuAction::ClickedTab(ClickedTabAction::Move(
                    Direction::Up,
                ))],
            ),
            ContextMenuEntry::item("Detach", vec![Action::Detach.into()]),
        ];
        assert_eq!(
            entries_available_to_plugins(entries),
            vec![ContextMenuEntry::item(
                "Detach",
                vec![Action::Detach.into()]
            )]
        );
    }

    #[test]
    fn the_estimated_menu_width_leaves_room_for_the_shortcuts() {
        let entries = vec![
            ContextMenuEntry::Item {
                label: "Close pane".to_owned(),
                actions: vec![ContextMenuAction::ClickedPane(
                    ClickedPaneAction::CloseFocus,
                )],
                toggled_label: None,
            },
            ContextMenuEntry::Separator,
            ContextMenuEntry::Item {
                label: "Detach".to_owned(),
                actions: vec![Action::Detach.into()],
                toggled_label: None,
            },
        ];
        let keybinds: KeybindsVec = vec![
            (
                InputMode::Normal,
                vec![(
                    KeyWithModifier::new(BareKey::Char('p')).with_ctrl_modifier(),
                    vec![Action::SwitchToMode {
                        input_mode: InputMode::Pane,
                    }],
                )],
            ),
            (
                InputMode::Pane,
                vec![(
                    KeyWithModifier::new(BareKey::Char('x')),
                    vec![
                        Action::CloseFocus,
                        Action::SwitchToMode {
                            input_mode: InputMode::Normal,
                        },
                    ],
                )],
            ),
        ];
        let (without_keys, height) =
            estimated_context_menu_size(&entries, &vec![], InputMode::Normal);
        let (with_keys, _) = estimated_context_menu_size(&entries, &keybinds, InputMode::Normal);
        assert_eq!(height, 5);
        assert_eq!(without_keys, 17);
        assert_eq!(
            with_keys,
            "Close pane".len() + 4 + "Ctrl p, x".len() + 1 + 3
        );
    }
}
