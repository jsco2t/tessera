use super::interaction::{Gesture, Outcome, Target};
use super::layout::{self, DisplayRow};
use super::model::{self, HelpEntry};
use super::state::{automatic_mode, Visit};
use crate::{sidebar::SidebarActions, Role};
use std::collections::{BTreeMap, BTreeSet};
use tessera_tile::prelude::sidebar_keys::{self, LocalShortcut, SidebarNavigation};
use tessera_tile::prelude::*;

pub const ROLE: &str = "contextual-help";
pub const TOGGLE: &str = "contextual_help_toggle";
pub const NEXT: &str = "contextual_help_next";
pub const PREVIOUS: &str = "contextual_help_previous";
const COMPLETION: &str = "contextual_help_click";
const MAX_POPUP_COLS: usize = 104;

#[derive(Debug)]
pub enum Effect {
    Open(BTreeMap<String, String>, usize, usize),
    Close(SlotId),
    Run(ContextualHelpBinding, BTreeMap<String, String>),
}

#[derive(Default)]
struct BarConfig {
    enabled: bool,
    requires_sidebar_focus: bool,
    delay_ms: u64,
}

#[derive(Default)]
struct Client {
    mode_info: Option<ModeInfo>,
    visit: Visit,
    keybinds: Option<KeybindsVec>,
    entries: Vec<HelpEntry>,
    sidebar_actions: Option<SidebarActions>,
    rows: Vec<DisplayRow>,
    size: (usize, usize),
    viewport: (usize, usize),
    dirty: bool,
    scroll: usize,
    gesture: Gesture,
    click: Option<u64>,
    footer: Vec<(usize, usize, Target)>,
    requested_size: Option<(usize, usize)>,
}

#[derive(Default)]
pub struct ContextualHelp {
    bars: BTreeMap<SlotId, BarConfig>,
    sidebar_slots: BTreeSet<SlotId>,
    sidebar_clients: BTreeSet<ClientId>,
    slot_tabs: BTreeMap<SlotId, usize>,
    popup_owners: BTreeMap<SlotId, ClientId>,
    clients: BTreeMap<ClientId, Client>,
    next_token: u64,
    effects: Vec<Effect>,
    timers: Vec<f64>,
}

impl ContextualHelp {
    pub fn set_sidebar_focused(&mut self, client: ClientId, focused: bool, now: u64) {
        let changed = if focused {
            self.sidebar_clients.insert(client)
        } else {
            self.sidebar_clients.remove(&client)
        };
        if !changed {
            return;
        }
        if let Some(state) = self
            .clients
            .get(&client)
            .filter(|state| state.visit.mode != InputMode::Tmux)
        {
            let (mode, tab) = (state.visit.mode, state.visit.tab);
            self.close_visit(client, mode, tab);
        }
        if let Some(state) = self.clients.get_mut(&client) {
            if focused && state.visit.mode == InputMode::Tmux && state.visit.slot.is_some() {
                state.visit.saw_sidebar_focus = true;
            }
            state.sidebar_actions = focused.then_some(SidebarActions::default());
            Self::rebuild(state);
        }
        self.sync(client, now);
    }
    pub fn set_sidebar_actions(&mut self, client: ClientId, availability: SidebarActions) -> bool {
        let focused = self.sidebar_clients.contains(&client);
        if let Some(state) = self.clients.get_mut(&client) {
            let actions = focused.then_some(availability);
            if state.sidebar_actions != actions {
                state.sidebar_actions = actions;
                Self::rebuild(state);
                return true;
            }
        }
        false
    }
    pub fn sidebar_focused(&self, client: ClientId) -> bool {
        self.sidebar_clients.contains(&client)
    }
    pub fn has_slots(&self) -> bool {
        !self.popup_owners.is_empty()
    }
    fn token(&mut self) -> u64 {
        self.next_token = self.next_token.wrapping_add(1);
        self.next_token
    }

    fn config(configuration: &BTreeMap<String, String>, sidebar: bool) -> BarConfig {
        let alongside_content =
            configuration.get("contextual_help").map(String::as_str) == Some("true");
        BarConfig {
            enabled: sidebar || alongside_content,
            requires_sidebar_focus: sidebar && !alongside_content,
            delay_ms: configuration
                .get("contextual_help_delay_ms")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
                .min(10_000),
        }
    }

    pub fn slot_added(&mut self, slot: &Slot) {
        match Role::from_configuration(&slot.configuration) {
            Role::Sidebar if slot.kind == SlotKind::Pane => {
                self.sidebar_slots.insert(slot.id);
                self.bars
                    .insert(slot.id, Self::config(&slot.configuration, true));
            },
            Role::TabBar if slot.kind == SlotKind::Pane => {
                self.bars
                    .insert(slot.id, Self::config(&slot.configuration, false));
            },
            Role::ContextualHelp => {
                let owner = slot
                    .configuration
                    .get("owner_client")
                    .and_then(|v| v.parse::<ClientId>().ok());
                let token = slot
                    .configuration
                    .get("visit_token")
                    .and_then(|v| v.parse::<u64>().ok());
                let accepted = match (owner, token) {
                    (Some(owner), Some(token)) if self.delay(owner, false).is_some() => {
                        let client = self.clients.get_mut(&owner).unwrap();
                        let mode_matches = slot.configuration.get("origin_mode")
                            == Some(&format!("{:?}", client.visit.mode));
                        let tab_matches = slot
                            .configuration
                            .get("origin_tab")
                            .and_then(|v| v.parse::<usize>().ok())
                            == client.visit.tab;
                        if mode_matches && tab_matches && client.visit.accept(token, slot.id) {
                            client.visit.saw_sidebar_focus = self.sidebar_clients.contains(&owner);
                            client.dirty = true;
                            self.popup_owners.insert(slot.id, owner);
                            true
                        } else {
                            false
                        }
                    },
                    _ => false,
                };
                if !accepted {
                    self.effects.push(Effect::Close(slot.id));
                }
            },
            _ => {},
        }
    }

    fn close_visit(&mut self, client_id: ClientId, mode: InputMode, tab: Option<usize>) {
        let token = self.token();
        let client = self.clients.entry(client_id).or_default();
        if let Some(slot) = client.visit.enter(mode, tab, token) {
            self.popup_owners.remove(&slot);
            self.effects.push(Effect::Close(slot));
        }
        client.scroll = 0;
        client.gesture.cancel();
        client.requested_size = None;
        client.dirty = true;
    }

    pub fn slot_removed(&mut self, slot: SlotId) {
        self.bars.remove(&slot);
        self.sidebar_slots.remove(&slot);
        self.slot_tabs.remove(&slot);
        if let Some(owner) = self.popup_owners.remove(&slot) {
            if let Some(client) = self.clients.get_mut(&owner) {
                if client.visit.slot == Some(slot) {
                    client.visit.slot = None;
                    client.visit.suppressed = true;
                    client.gesture.cancel();
                }
            }
        }
        self.close_disabled_visits();
    }

    fn close_disabled_visits(&mut self) {
        let disabled: Vec<_> = self
            .clients
            .iter()
            .filter(|(id, client)| {
                // An unfocused sidebar-only provider can no longer open help.
                // Its just-dismissed popup may still be unloading.
                let hidden_tmux_visit =
                    client.visit.mode == InputMode::Tmux && client.visit.suppressed;
                !hidden_tmux_visit && !self.enabled(**id)
            })
            .map(|(id, c)| (*id, c.visit.mode, c.visit.tab))
            .collect();
        for (id, mode, tab) in disabled {
            self.close_visit(id, mode, tab);
        }
    }

    pub fn client_disconnected(&mut self, client: ClientId) {
        self.sidebar_clients.remove(&client);
        if let Some(client) = self.clients.remove(&client) {
            if let Some(slot) = client.visit.slot {
                self.popup_owners.remove(&slot);
                self.effects.push(Effect::Close(slot));
            }
        }
    }

    fn rebuild(client: &mut Client) {
        let mode = client.visit.mode;
        let bindings = client
            .keybinds
            .as_ref()
            .and_then(|modes| modes.iter().find(|(bound_mode, _)| *bound_mode == mode))
            .map(|(_, bindings)| bindings.as_slice())
            .unwrap_or_default();
        client.entries = match client.sidebar_actions.as_ref() {
            Some(availability) if matches!(mode, InputMode::Normal | InputMode::Tmux) => {
                Self::sidebar_entries(mode, bindings, availability)
            },
            _ => model::discover(bindings, false),
        };
        client.scroll = 0;
        client.gesture.cancel();
        client.dirty = true;
    }

    fn sidebar_entries(
        mode: InputMode,
        bindings: &[(KeyWithModifier, Vec<actions::Action>)],
        availability: &SidebarActions,
    ) -> Vec<HelpEntry> {
        let mut entries = if mode == InputMode::Tmux {
            model::discover(bindings, true)
        } else {
            let mut resolved_movement = bindings
                .iter()
                .filter_map(|(key, actions)| {
                    if sidebar_keys::overrides_normal_binding(key) {
                        return None;
                    }
                    let navigation = SidebarNavigation::for_normal_binding(actions)?;
                    Some((key.clone(), navigation.label()))
                })
                .collect::<Vec<_>>();
            resolved_movement.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            SidebarNavigation::ALL
                .into_iter()
                .flat_map(SidebarNavigation::key_hints)
                .filter(|(key, _)| availability.collapse.as_ref() != Some(key))
                .chain(
                    availability
                        .collapse
                        .iter()
                        .map(|key| (key.clone(), "Toggle sidebar width")),
                )
                .filter(|(key, _)| {
                    sidebar_keys::overrides_normal_binding(key)
                        || !bindings.iter().any(|(bound, _)| bound == key)
                })
                .chain(resolved_movement)
                .fold(Vec::<HelpEntry>::new(), |mut entries, (key, label)| {
                    if let Some(entry) = entries.iter_mut().find(|entry| entry.label == label) {
                        entry.keys.push(key);
                    } else {
                        entries.push(Self::sidebar_entry(key, label));
                    }
                    entries
                })
        };
        for shortcut in LocalShortcut::ALL {
            let available = match shortcut {
                LocalShortcut::Rename | LocalShortcut::Close => availability.rename_or_close,
                LocalShortcut::NewTab => availability.new_tab,
                LocalShortcut::NewPane => availability.new_pane,
                _ => true,
            };
            let key = shortcut.key();
            if mode == InputMode::Normal && availability.collapse.as_ref() == Some(&key) {
                continue;
            }
            let overrides_local = bindings.iter().any(|(bound, actions)| {
                *bound == key
                    && match mode {
                        InputMode::Normal => !sidebar_keys::overrides_normal_binding(bound),
                        _ => sidebar_keys::tmux_binding_label(bound, actions).is_some(),
                    }
            });
            if available && !overrides_local {
                entries.push(Self::sidebar_entry(key, shortcut.label()));
            }
        }
        entries
    }

    fn sidebar_entry(key: KeyWithModifier, label: &str) -> HelpEntry {
        HelpEntry {
            keys: vec![key],
            actions: vec![],
            label: label.to_owned(),
            category: model::Category::Sidebar,
        }
    }

    fn delay(&self, client: ClientId, retain_open: bool) -> Option<u64> {
        let visit = &self.clients.get(&client)?.visit;
        let tab = visit.tab?;
        let sidebar_eligible = self.sidebar_clients.contains(&client)
            || (retain_open
                && visit.mode == InputMode::Tmux
                && visit.slot.is_some()
                && visit.saw_sidebar_focus);
        self.bars
            .iter()
            .find(|(id, c)| {
                c.enabled
                    && self.slot_tabs.get(id) == Some(&tab)
                    && (!c.requires_sidebar_focus || sidebar_eligible)
            })
            .map(|(_, c)| c.delay_ms)
    }

    pub fn enabled(&self, client: ClientId) -> bool {
        self.delay(client, true).is_some()
    }

    fn sync(&mut self, client_id: ClientId, now: u64) {
        let Some(delay) = self.delay(client_id, true) else {
            if let Some(client) = self.clients.get(&client_id) {
                if client.visit.slot.is_some() || client.visit.pending || client.visit.due.is_some()
                {
                    self.close_visit(client_id, client.visit.mode, client.visit.tab);
                }
            }
            return;
        };
        let Some(client) = self.clients.get_mut(&client_id) else {
            return;
        };
        let Some(info) = &client.mode_info else {
            return;
        };
        let wanted = client.visit.manual
            || (automatic_mode(info.mode, info.base_mode.unwrap_or(InputMode::Normal))
                && (!self.sidebar_clients.contains(&client_id) || info.mode == InputMode::Tmux));
        if !wanted || client.visit.suppressed || client.visit.pending || client.visit.slot.is_some()
        {
            return;
        }
        if !client.visit.manual && delay > 0 {
            match client.visit.due {
                None => {
                    client.visit.due = Some(now.saturating_add(delay));
                    self.timers.push(delay as f64 / 1000.0);
                    return;
                },
                Some(due) if due > now => return,
                _ => {},
            }
        }
        let Some(tab) = client.visit.tab else {
            return;
        };
        if !client.visit.request() {
            return;
        }
        let width = client.viewport.0.clamp(1, MAX_POPUP_COLS);
        let height = client.viewport.1.clamp(1, 24);
        self.effects.push(Effect::Open(
            BTreeMap::from([
                ("role".into(), ROLE.into()),
                ("owner_client".into(), client_id.to_string()),
                ("origin_mode".into(), format!("{:?}", client.visit.mode)),
                ("origin_tab".into(), tab.to_string()),
                ("visit_token".into(), client.visit.token.to_string()),
            ]),
            width,
            height,
        ));
    }

    pub fn update(&mut self, event: &Event, context: EventContext, now: u64) -> RenderResponse {
        if matches!(event, Event::ClientTimer(_)) {
            return self.timer(context, now);
        }
        if let Event::PaneUpdate(manifest) = event {
            self.slot_tabs.clear();
            for (tab, panes) in &manifest.panes {
                for pane in panes
                    .iter()
                    .filter(|p| p.is_plugin && self.bars.contains_key(&p.id))
                {
                    self.slot_tabs.insert(pane.id, *tab);
                }
            }
        }
        if let Event::PluginConfigurationChanged(configuration) = event {
            if let Some(slot) = context.slot_id.filter(|slot| self.bars.contains_key(slot)) {
                let sidebar = self.sidebar_slots.contains(&slot);
                self.bars.insert(slot, Self::config(configuration, sidebar));
            }
            // Shared alias reloads have a slot but no acting client. Closing
            // existing views is safe here; opening a view still needs that
            // client's ordinary event context.
            self.close_disabled_visits();
        }
        if !self.bars.values().any(|bar| bar.enabled)
            && !self.clients.values().any(|client| {
                client.visit.slot.is_some() || client.visit.pending || client.visit.due.is_some()
            })
        {
            return RenderResponse::Nothing;
        }
        let Some(client_id) = context.client_id else {
            return RenderResponse::Nothing;
        };
        match event {
            Event::ModeUpdate(info) => {
                let old_mode = self.clients.get(&client_id).map(|c| c.visit.mode);
                if old_mode != Some(info.mode) {
                    let tab = self.clients.get(&client_id).and_then(|c| c.visit.tab);
                    self.close_visit(client_id, info.mode, tab);
                }
                let client = self.clients.entry(client_id).or_default();
                let changed = client.mode_info.as_ref() != Some(info);
                client.mode_info = Some(info.clone());
                if old_mode != Some(info.mode) {
                    Self::rebuild(client);
                }
                if changed {
                    client.dirty = true;
                    client.gesture.cancel();
                }
            },
            Event::TabUpdate(tabs) => {
                let tab = tabs.iter().find(|t| t.active);
                let current_tab = tab.map(|t| t.position);
                let old_tab = self.clients.get(&client_id).and_then(|c| c.visit.tab);
                if current_tab != old_tab {
                    let mode = self
                        .clients
                        .get(&client_id)
                        .map(|c| c.visit.mode)
                        .unwrap_or_default();
                    self.close_visit(client_id, mode, current_tab);
                }
                let client = self.clients.entry(client_id).or_default();
                let viewport = tab
                    .map(|t| (t.viewport_columns, t.viewport_rows))
                    .unwrap_or((0, 0));
                if client.viewport != viewport {
                    client.viewport = viewport;
                    client.dirty = true;
                    client.gesture.cancel();
                }
            },
            Event::ResolvedKeybinds(bindings) => {
                let client = self.clients.entry(client_id).or_default();
                if &client.keybinds != bindings {
                    client.keybinds = bindings.clone();
                    Self::rebuild(client);
                }
            },
            Event::Mouse(mouse) => {
                if let Some(slot) = context.slot_id {
                    if self.popup_owners.get(&slot) == Some(&client_id) {
                        self.mouse(client_id, mouse);
                    }
                }
            },
            Event::Key(key)
                if context
                    .slot_id
                    .is_some_and(|slot| self.popup_owners.get(&slot) == Some(&client_id))
                    && sidebar_keys::is_help_paging_key(key) =>
            {
                self.page(client_id, key.bare_key == BareKey::PageDown);
            },
            Event::ActionComplete(_, _, completion) => {
                if let Some(client) = self.clients.get_mut(&client_id) {
                    if completion
                        .get(COMPLETION)
                        .and_then(|v| v.parse::<u64>().ok())
                        == client.click
                        && client.click.is_some()
                    {
                        client.click = None;
                    }
                }
            },
            _ => {},
        }
        self.sync(client_id, now);
        if self.clients.get(&client_id).is_some_and(|client| {
            client.visit.slot.is_some() || client.visit.pending || client.visit.due.is_some()
        }) {
            RenderResponse::Client(client_id)
        } else {
            RenderResponse::Nothing
        }
    }

    pub fn toggle(&mut self, client_id: ClientId, now: u64) {
        if !self.enabled(client_id) {
            return;
        }
        let token = self.token();
        let client = self.clients.get_mut(&client_id).unwrap();
        if !client.visit.toggle(token) {
            if let Some(slot) = client.visit.slot.take() {
                self.popup_owners.remove(&slot);
                self.effects.push(Effect::Close(slot));
            }
        }
        client.gesture.cancel();
        self.sync(client_id, now);
    }

    pub fn show(&mut self, client_id: ClientId, now: u64) {
        if self.enabled(client_id) {
            let client = self.clients.get_mut(&client_id).unwrap();
            client.visit.manual = true;
            client.visit.suppressed = false;
            client.visit.due = None;
            self.sync(client_id, now);
        }
    }

    pub fn pipe(&mut self, message: &PipeMessage, context: EventContext, now: u64) -> bool {
        let Some(client) = context.client_id else {
            return false;
        };
        if !message.is_private || !self.enabled(client) {
            return false;
        }
        match message.name.as_str() {
            TOGGLE | "toggle_tooltip" => self.toggle(client, now),
            NEXT => self.page(client, true),
            PREVIOUS => self.page(client, false),
            _ => return false,
        }
        true
    }

    pub fn timer(&mut self, context: EventContext, now: u64) -> RenderResponse {
        if let Some(client) = context.client_id {
            self.sync(client, now);
            RenderResponse::Client(client)
        } else {
            RenderResponse::Nothing
        }
    }

    fn scroll(client: &mut Client, delta: isize) {
        let max_scroll = client
            .rows
            .len()
            .saturating_sub(client.size.0.saturating_sub(3).max(1));
        client.scroll = client.scroll.saturating_add_signed(delta).min(max_scroll);
    }

    fn page(&mut self, client_id: ClientId, forward: bool) {
        if let Some(client) = self.clients.get_mut(&client_id) {
            client.gesture.cancel();
            let page = client
                .size
                .0
                .saturating_sub(3)
                .max(1)
                .min(isize::MAX as usize) as isize;
            Self::scroll(client, if forward { page } else { -page });
        }
    }

    fn target(client: &Client, mouse: &Mouse) -> Option<Target> {
        let (row, col) = mouse.position()?;
        if row == client.size.0.saturating_sub(2) {
            return client
                .footer
                .iter()
                .find(|(start, end, _)| col >= *start && col < *end)
                .map(|(_, _, target)| *target);
        }
        if row == 0 || row >= client.size.0.saturating_sub(2) || col < 2 {
            return None;
        }
        let row = client.rows.get(client.scroll + row - 1)?;
        row.regions
            .iter()
            .find(|r| col - 2 >= r.start && col - 2 < r.end)
            .map(|r| Target::Entry(r.entry))
    }

    fn mouse(&mut self, client_id: ClientId, mouse: &Mouse) {
        let outcome = {
            let client = self.clients.get_mut(&client_id).unwrap();
            let target = Self::target(client, mouse);
            client.gesture.event(mouse, target)
        };
        match outcome {
            Outcome::Scroll(delta) => {
                Self::scroll(self.clients.get_mut(&client_id).unwrap(), delta)
            },
            Outcome::Activate(Target::Next) => self.page(client_id, true),
            Outcome::Activate(Target::Previous) => self.page(client_id, false),
            Outcome::Activate(Target::Hide) => self.toggle(client_id, crate::timers::now_ms()),
            Outcome::Activate(Target::Entry(index)) => {
                let nonce = self.token();
                let client = self.clients.get_mut(&client_id).unwrap();
                if client.click.is_some() || client.dirty {
                    return;
                }
                let Some(entry) = client.entries.get(index) else {
                    return;
                };
                let Some(key) = entry.keys.first() else {
                    return;
                };
                // Sidebar shortcut rows are read-only, including rows with
                // resolved movement bindings.
                if entry.actions.is_empty() {
                    return;
                }
                client.click = Some(nonce);
                self.effects.push(Effect::Run(
                    ContextualHelpBinding {
                        mode: client.visit.mode,
                        key: key.clone(),
                        actions: entry.actions.clone(),
                    },
                    BTreeMap::from([(COMPLETION.into(), nonce.to_string())]),
                ));
            },
            Outcome::None => {},
        }
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }
    pub fn take_timers(&mut self) -> Vec<f64> {
        std::mem::take(&mut self.timers)
    }

    pub fn render(&mut self, rows: usize, cols: usize, slot: SlotId, client_id: ClientId) {
        if self.popup_owners.get(&slot) != Some(&client_id) || rows == 0 || cols == 0 {
            return;
        }
        let Some(client) = self.clients.get_mut(&client_id) else {
            return;
        };
        let width = cols.saturating_sub(4).max(1);
        if client.dirty || client.size != (rows, cols) {
            client.rows = layout::layout(&client.entries, width);
            client.size = (rows, cols);
            client.gesture.cancel();
            client.dirty = false;
        }
        let capacity = rows.saturating_sub(3).max(1);
        client.scroll = client
            .scroll
            .min(client.rows.len().saturating_sub(capacity));
        let wanted = (
            client.viewport.0.clamp(1, MAX_POPUP_COLS),
            client
                .rows
                .len()
                .saturating_add(3)
                .max(4)
                .min(client.viewport.1.clamp(1, 24)),
        );
        if client.requested_size != Some(wanted) {
            client.requested_size = Some(wanted);

            if wanted != (cols, rows) {
                set_popup_size(wanted.0, wanted.1);
            }
        }
        let last = (client.scroll + capacity).min(client.rows.len());
        let first = if client.rows.is_empty() {
            0
        } else {
            client.scroll + 1
        };
        let range = format!("{first}-{last}/{}", client.rows.len());
        let paging_hints: Vec<_> = [
            (BareKey::PageDown, "Alt-PgDn"),
            (BareKey::PageUp, "Alt-PgUp"),
        ]
        .into_iter()
        .filter_map(|(bare, label)| {
            let key = KeyWithModifier::new(bare).with_alt_modifier();
            let bound = client
                .keybinds
                .as_ref()
                .and_then(|modes| modes.iter().find(|(mode, _)| *mode == client.visit.mode))
                .is_some_and(|(_, bindings)| bindings.iter().any(|(bound, _)| *bound == key));
            let toggles_sidebar = client
                .sidebar_actions
                .as_ref()
                .and_then(|actions| actions.collapse.as_ref())
                .is_some_and(|width| sidebar_keys::is_width_toggle(client.visit.mode, width, &key));
            (client.keybinds.is_some() && !bound && !toggles_sidebar).then_some(label)
        })
        .collect();
        let hints_fit_footer = "< > Hide ".len()
            + range.len()
            + paging_hints
                .iter()
                .map(|hint| hint.len() + 1)
                .sum::<usize>()
            <= width;
        let mut title =
            if client.visit.mode == InputMode::Normal && client.sidebar_actions.is_some() {
                "SIDEBAR".to_owned()
            } else {
                format!("{:?}", client.visit.mode).to_uppercase()
            };
        let mode_title = title.clone();
        if let Some(keys) = client
            .keybinds
            .as_ref()
            .and_then(|modes| modes.iter().find(|(mode, _)| *mode == InputMode::Normal))
        {
            if let Some((key, _)) = keys.1.iter().find(|(_, actions)| actions.iter().any(|action|
                matches!(action, actions::Action::SwitchToMode { input_mode } if *input_mode == client.visit.mode))) {
                title.push_str(" · "); title.push_str(&model::key_label(key));
            }
        }
        if !hints_fit_footer {
            if let Some(hint) = paging_hints.first() {
                // Keep pointer controls in the footer. A narrow title can still
                // advertise an available key without hiding Hide.
                let mode_width = cols.saturating_sub(hint.len() + 5);
                title = if mode_width == 0 {
                    (*hint).to_owned()
                } else {
                    format!("{} {hint}", layout::fit_cells(&mode_title, mode_width))
                };
            }
        }
        if cols < 5 || rows < 4 {
            emit(&layout::fit_cells("+ Help", cols), 0, 0, cols, true);
            client.footer.clear();
            return;
        }
        let inner = cols - 2;
        let title = layout::fit_cells(&format!(" {} ", title), inner);
        emit(
            &format!(
                "┌{}{}┐",
                title,
                "─".repeat(inner.saturating_sub(tessera_tile::graphemes::display_width(&title)))
            ),
            0,
            0,
            cols,
            true,
        );
        for row in 1..rows - 1 {
            emit("│", 0, row, 1, true);
            emit("│", cols - 1, row, 1, true);
        }
        emit(&format!("└{}┘", "─".repeat(inner)), 0, rows - 1, cols, true);
        if client.keybinds.is_none() {
            emit(
                &layout::fit_cells("Keymap not available yet", width),
                2,
                1,
                width,
                false,
            );
        } else if client.entries.is_empty() {
            emit(
                &layout::fit_cells("No bindings in this mode", width),
                2,
                1,
                width,
                false,
            );
        } else {
            for (index, row) in client
                .rows
                .iter()
                .skip(client.scroll)
                .take(capacity)
                .enumerate()
            {
                emit(&row.text, 2, index + 1, width, row.regions.is_empty());
            }
        }
        client.footer.clear();
        let mut footer = String::new();
        if hints_fit_footer {
            for label in paging_hints {
                footer.push_str(label);
                footer.push(' ');
            }
        }
        for (label, target) in [
            ("<", Target::Previous),
            (">", Target::Next),
            ("Hide", Target::Hide),
        ] {
            let start = tessera_tile::graphemes::display_width(&footer);
            if start + label.len() > width {
                break;
            }
            footer.push_str(label);
            client
                .footer
                .push((start + 2, start + label.len() + 2, target));
            footer.push(' ');
        }
        if footer.len() + range.len() <= width {
            footer.push_str(&range);
        }
        if client.rows.len() > capacity {
            footer.push_str(" drag/wheel");
        }
        if let Some(modes) = &client.keybinds {
            if let Some((_, bindings)) = modes.iter().find(|(mode, _)| *mode == client.visit.mode) {
                for (name, label) in [(NEXT, "next"), (PREVIOUS, "prev"), (TOGGLE, "hide")] {
                    if let Some((key, _)) = bindings.iter().find(|(_, actions)| actions.iter().any(|action|
                        matches!(action, actions::Action::KeybindPipe { name: Some(pipe_name), .. } if pipe_name == name))) {
                        footer.push_str(&format!(" {} {label}", model::key_label(key)));
                    }
                }
            }
        }
        emit(&layout::fit_cells(&footer, width), 2, rows - 2, width, true);
    }

    pub fn flush(&mut self) {
        for effect in self.take_effects() {
            match effect {
                Effect::Open(config, cols, rows) => open_plugin_popup_with_options(
                    "tessera:bars",
                    config,
                    0,
                    0,
                    cols,
                    rows,
                    PopupOptions::default()
                        .focused(false)
                        .corner(PopupCorner::BottomRight),
                ),
                Effect::Close(slot) => {
                    let _ = close_slot(slot);
                },
                Effect::Run(binding, context) => run_keybinding(binding, context),
            }
        }
    }
}

fn emit(text: &str, x: usize, y: usize, width: usize, emphasis: bool) {
    let text = if emphasis {
        Text::from(text).color_all(2)
    } else {
        Text::from(text)
    };
    crate::output::emit(&serialize_text_with_coordinates(
        &text,
        x,
        y,
        Some(width),
        Some(1),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessera_tile::prelude::actions::Action;

    fn context(client: ClientId) -> EventContext {
        EventContext {
            client_id: Some(client),
            slot_id: None,
        }
    }
    fn mode(mode: InputMode) -> Event {
        Event::ModeUpdate(ModeInfo {
            mode,
            base_mode: Some(InputMode::Normal),
            ..Default::default()
        })
    }
    fn setup(delay: u64) -> ContextualHelp {
        setup_with_role(delay, Some("tab-bar"))
    }
    fn setup_with_role(delay: u64, role: Option<&str>) -> ContextualHelp {
        let mut help = ContextualHelp::default();
        let mut configuration = BTreeMap::from([
            ("contextual_help".into(), "true".into()),
            ("contextual_help_delay_ms".into(), delay.to_string()),
        ]);
        if let Some(role) = role {
            configuration.insert("role".into(), role.into());
        }
        help.slot_added(&Slot {
            id: 10,
            kind: SlotKind::Pane,
            configuration,
        });
        help.update(
            &Event::PaneUpdate(PaneManifest {
                panes: std::collections::HashMap::from([(
                    0,
                    vec![PaneInfo {
                        id: 10,
                        is_plugin: true,
                        ..Default::default()
                    }],
                )]),
            }),
            context(1),
            0,
        );
        help.update(
            &Event::TabUpdate(vec![TabInfo {
                position: 0,
                active: true,
                viewport_rows: 23,
                viewport_columns: 80,
                ..Default::default()
            }]),
            context(1),
            0,
        );
        help.update(&mode(InputMode::Normal), context(1), 0);
        help.take_effects();
        help
    }
    #[test]
    fn supported_top_bar_can_open_contextual_help() {
        for role in [Some("tab-bar"), None] {
            let mut help = setup_with_role(0, role);
            help.update(&mode(InputMode::Tmux), context(1), 1);
            assert!(
                help.enabled(1),
                "the top bar with role {role:?} should help"
            );
            assert!(help
                .take_effects()
                .iter()
                .any(|effect| matches!(effect, Effect::Open(..))));
        }
    }
    #[test]
    fn supported_sidebar_can_offer_contextual_help_from_a_terminal_pane() {
        let mut help = setup_with_role(0, Some("sidebar"));
        help.update(&mode(InputMode::Tmux), context(1), 1);
        assert!(!help.sidebar_focused(1));
        assert!(
            help.enabled(1),
            "a configured sidebar should serve content panes"
        );
        assert!(help
            .take_effects()
            .iter()
            .any(|effect| matches!(effect, Effect::Open(..))));
    }
    fn open(help: &mut ContextualHelp) -> BTreeMap<String, String> {
        help.take_effects()
            .into_iter()
            .find_map(|effect| match effect {
                Effect::Open(config, cols, rows) => {
                    assert!((1..=MAX_POPUP_COLS).contains(&cols));
                    assert!((1..=24).contains(&rows));
                    Some(config)
                },
                _ => None,
            })
            .expect("a contextual popup was requested")
    }
    fn attach(help: &mut ContextualHelp, config: BTreeMap<String, String>, slot: SlotId) {
        help.slot_added(&Slot {
            id: slot,
            kind: SlotKind::Pane,
            configuration: config,
        });
    }

    #[test]
    fn tmux_opens_once_and_normal_closes_without_touching_bindings() {
        let mut help = setup(0);
        help.update(&mode(InputMode::Tmux), context(1), 1);
        let config = open(&mut help);
        assert_eq!(config["origin_mode"], "Tmux");
        attach(&mut help, config, 20);
        help.update(&mode(InputMode::Tmux), context(1), 2);
        assert!(help.take_effects().is_empty());
        help.update(&mode(InputMode::Normal), context(1), 3);
        assert!(matches!(
            help.take_effects().as_slice(),
            [Effect::Close(20)]
        ));
    }

    #[test]
    fn pending_old_visit_is_rejected_and_cannot_consume_current_visit() {
        let mut help = setup(0);
        help.update(&mode(InputMode::Tmux), context(1), 1);
        let old = open(&mut help);
        help.update(&mode(InputMode::Normal), context(1), 2);
        help.update(&mode(InputMode::Tmux), context(1), 3);
        let new = open(&mut help);
        attach(&mut help, old, 20);
        assert!(matches!(
            help.take_effects().as_slice(),
            [Effect::Close(20)]
        ));
        attach(&mut help, new, 21);
        assert_eq!(help.clients[&1].visit.slot, Some(21));
    }

    #[test]
    fn dismissal_survives_redraw_and_reload_until_mode_exit() {
        let mut help = setup(0);
        help.update(&mode(InputMode::Tmux), context(1), 1);
        let config = open(&mut help);
        attach(&mut help, config, 20);
        help.toggle(1, 2);
        help.take_effects();
        help.update(&mode(InputMode::Tmux), context(1), 3);
        help.update(&Event::ResolvedKeybinds(Some(vec![])), context(1), 4);
        assert!(help.take_effects().is_empty());
        assert!(help.clients[&1].visit.suppressed);
        help.update(&mode(InputMode::Normal), context(1), 5);
        help.update(&mode(InputMode::Tmux), context(1), 6);
        open(&mut help);
    }

    #[test]
    fn delay_cancels_on_text_entry_and_manual_dismissal() {
        let mut help = setup(100);
        help.update(&mode(InputMode::Tmux), context(1), 1);
        assert!(help.take_effects().is_empty());
        assert_eq!(help.take_timers().len(), 1);
        help.update(&mode(InputMode::EnterSearch), context(1), 2);
        help.timer(context(1), 200);
        assert!(help.take_effects().is_empty());
        help.update(&mode(InputMode::Tmux), context(1), 300);
        help.toggle(1, 301);
        help.timer(context(1), 500);
        assert!(help.take_effects().is_empty());
        assert!(help.clients[&1].visit.suppressed);
    }

    #[test]
    fn unavailable_metadata_clears_entries_and_empty_metadata_is_known() {
        let mut help = setup(0);
        help.update(&mode(InputMode::Tmux), context(1), 1);
        help.take_effects();
        help.update(
            &Event::ResolvedKeybinds(Some(vec![(
                InputMode::Tmux,
                vec![(
                    KeyWithModifier::new(BareKey::Char('x')),
                    vec![Action::CloseFocus],
                )],
            )])),
            context(1),
            2,
        );
        assert_eq!(help.clients[&1].entries.len(), 1);
        help.update(&Event::ResolvedKeybinds(None), context(1), 3);
        assert!(help.clients[&1].entries.is_empty());
        assert!(help.clients[&1].keybinds.is_none());
        help.update(&Event::ResolvedKeybinds(Some(vec![])), context(1), 4);
        assert_eq!(help.clients[&1].keybinds, Some(vec![]));
    }

    #[test]
    fn client_disconnect_does_not_reuse_a_pending_request() {
        let mut help = setup(0);
        help.update(&mode(InputMode::Tmux), context(1), 1);
        let old = open(&mut help);
        help.client_disconnected(1);
        attach(&mut help, old, 20);
        assert!(matches!(
            help.take_effects().as_slice(),
            [Effect::Close(20)]
        ));
        assert!(!help.clients.contains_key(&1));
    }

    #[test]
    fn broadcast_disablement_closes_all_clients_and_invalidates_pending_slots() {
        let mut help = setup(0);
        help.update(&mode(InputMode::Tmux), context(1), 1);
        let first = open(&mut help);
        attach(&mut help, first, 20);
        help.update(
            &Event::TabUpdate(vec![TabInfo {
                position: 0,
                active: true,
                viewport_rows: 23,
                viewport_columns: 80,
                ..Default::default()
            }]),
            context(2),
            1,
        );
        help.update(&mode(InputMode::Tmux), context(2), 1);
        let pending = open(&mut help);
        help.update(
            &Event::PluginConfigurationChanged(BTreeMap::from([
                ("role".into(), "tab-bar".into()),
                ("contextual_help".into(), "false".into()),
            ])),
            EventContext {
                slot_id: Some(10),
                client_id: None,
            },
            2,
        );
        assert!(matches!(
            help.take_effects().as_slice(),
            [Effect::Close(20)]
        ));
        assert!(!help.clients[&1].visit.pending && help.clients[&1].visit.slot.is_none());
        assert!(!help.clients[&2].visit.pending);
        attach(&mut help, pending, 21);
        assert!(matches!(
            help.take_effects().as_slice(),
            [Effect::Close(21)]
        ));
    }

    fn displayed() -> ContextualHelp {
        let mut help = setup(0);
        help.update(&mode(InputMode::Tmux), context(1), 1);
        let config = open(&mut help);
        attach(&mut help, config, 20);
        let bindings = (0..40)
            .map(|i| {
                (
                    KeyWithModifier::new(BareKey::Char(char::from_u32(0x61 + i).unwrap())),
                    vec![
                        Action::GoToTab { index: i },
                        Action::SwitchToMode {
                            input_mode: InputMode::Normal,
                        },
                    ],
                )
            })
            .collect();
        help.update(
            &Event::ResolvedKeybinds(Some(vec![(InputMode::Tmux, bindings)])),
            context(1),
            2,
        );
        help.render(12, 40, 20, 1);
        help.take_effects();
        help
    }

    fn first_cell(help: &ContextualHelp) -> (isize, usize) {
        help.clients[&1]
            .rows
            .iter()
            .enumerate()
            .find_map(|(row, r)| {
                r.regions
                    .first()
                    .map(|region| ((row + 1) as isize, region.start + 2))
            })
            .expect("a command is laid out")
    }

    fn paging_key(help: &mut ContextualHelp, bare_key: BareKey) {
        help.update(
            &Event::Key(KeyWithModifier::new(bare_key).with_alt_modifier()),
            EventContext {
                client_id: Some(1),
                slot_id: Some(20),
            },
            3,
        );
    }

    #[test]
    fn keyboard_paging_matches_pointer_rows_and_reaches_the_partial_last_page() {
        let _host = crate::test_host::bind();
        for (rows, cols) in [(12, 40), (6, 14)] {
            let mut keyboard = displayed();
            let mut pointer = displayed();
            keyboard.render(rows, cols, 20, 1);
            pointer.render(rows, cols, 20, 1);
            let capacity = rows - 3;
            let last = keyboard.clients[&1].rows.len().saturating_sub(capacity);
            assert!(last > capacity, "fixture must have multiple pages");
            let mut expected = 0;
            while expected < last {
                paging_key(&mut keyboard, BareKey::PageDown);
                mouse(&mut pointer, Mouse::ScrollDown(capacity));
                expected = (expected + capacity).min(last);
                assert_eq!(keyboard.clients[&1].scroll, expected);
                assert_eq!(keyboard.clients[&1].scroll, pointer.clients[&1].scroll);
                assert!(keyboard.take_effects().is_empty());
            }
            paging_key(&mut keyboard, BareKey::PageDown);
            assert_eq!(keyboard.clients[&1].scroll, last, "last page must clamp");
            paging_key(&mut keyboard, BareKey::PageUp);
            assert_eq!(keyboard.clients[&1].scroll, last.saturating_sub(capacity));
        }
    }

    #[test]
    fn keyboard_paging_cancels_a_pending_tap_and_single_page_input_is_harmless() {
        let _host = crate::test_host::bind();
        let mut help = displayed();
        let (row, col) = first_cell(&help);
        mouse(&mut help, Mouse::LeftClick(row, col));
        paging_key(&mut help, BareKey::PageDown);
        assert!(help.clients[&1].scroll > 0);
        mouse(&mut help, Mouse::Release(row, col));
        assert!(
            help.take_effects().is_empty(),
            "paging must cancel the old tap"
        );

        let state = help.clients.get_mut(&1).unwrap();
        state.entries.truncate(1);
        state.dirty = true;
        help.render(24, 104, 20, 1);
        let rows = help.clients[&1].rows.clone();
        paging_key(&mut help, BareKey::PageDown);
        paging_key(&mut help, BareKey::PageUp);
        assert_eq!(help.clients[&1].scroll, 0);
        assert_eq!(help.clients[&1].rows, rows);
        assert!(help.take_effects().is_empty());
    }

    #[test]
    fn keyboard_paging_belongs_only_to_the_owning_popup_and_advertises_available_keys() {
        let _host = crate::test_host::bind();
        let mut help = displayed();
        let key = KeyWithModifier::new(BareKey::PageDown).with_alt_modifier();
        for context in [
            EventContext {
                client_id: Some(2),
                slot_id: Some(20),
            },
            EventContext {
                client_id: Some(1),
                slot_id: Some(10),
            },
            EventContext {
                client_id: Some(1),
                slot_id: None,
            },
        ] {
            help.update(&Event::Key(key.clone()), context, 3);
            assert_eq!(help.clients[&1].scroll, 0);
        }
        for cols in [12, 14, 20, 24, 40, 80] {
            crate::output::take_captured();
            help.render(12, cols, 20, 1);
            assert!(
                help.clients[&1]
                    .footer
                    .iter()
                    .any(|(_, _, target)| *target == Target::Hide),
                "narrow keyboard hints must retain pointer dismissal at {cols} columns"
            );
            let raw = crate::output::take_captured();
            let rendered = tessera_server::styled_snapshot::render_plugin_output(
                &raw,
                12,
                cols,
                Style::default(),
                false,
            );
            assert!(
                rendered.contains("Alt-PgDn"),
                "next-page discovery must fit a narrow footer: {rendered}"
            );
        }
        let (_, bindings) = help
            .clients
            .get_mut(&1)
            .unwrap()
            .keybinds
            .as_mut()
            .unwrap()
            .iter_mut()
            .find(|(mode, _)| *mode == InputMode::Tmux)
            .unwrap();
        bindings.push((key, vec![Action::Quit]));
        crate::output::take_captured();
        help.render(12, 40, 20, 1);
        let raw = crate::output::take_captured();
        let rendered = tessera_server::styled_snapshot::render_plugin_output(
            &raw,
            12,
            40,
            Style::default(),
            false,
        );
        assert!(
            !rendered.contains("Alt-PgDn"),
            "a reserved custom key must not be advertised as built-in paging"
        );
        assert!(rendered.contains("Alt-PgUp"));
    }

    fn mouse(help: &mut ContextualHelp, event: Mouse) {
        help.update(
            &Event::Mouse(event),
            EventContext {
                client_id: Some(1),
                slot_id: Some(20),
            },
            3,
        );
    }

    #[test]
    fn phone_view_reports_overflow_and_drag_reaches_more_without_actions() {
        let _host = crate::test_host::bind();
        let mut help = displayed();
        assert!(help.clients[&1].rows.len() > 9);
        assert!(help.clients[&1]
            .footer
            .iter()
            .any(|(_, _, target)| *target == Target::Next));
        let (row, col) = first_cell(&help);
        mouse(&mut help, Mouse::LeftClick(row + 3, col));
        mouse(&mut help, Mouse::Hold(row, col));
        mouse(&mut help, Mouse::Release(row, col));
        assert!(help.clients[&1].scroll > 0);
        assert!(help.take_effects().is_empty());
    }

    #[test]
    fn duplicate_metadata_keeps_scrolled_view_and_pending_tap_intact() {
        let _host = crate::test_host::bind();
        let mut help = displayed();
        help.page(1, true);
        let scroll = help.clients[&1].scroll;
        assert!(scroll > 0);
        let (row, col) = help.clients[&1]
            .rows
            .iter()
            .skip(scroll)
            .enumerate()
            .find_map(|(row, r)| {
                r.regions
                    .first()
                    .map(|region| ((row + 1) as isize, region.start + 2))
            })
            .unwrap();
        mouse(&mut help, Mouse::LeftClick(row, col));
        let same = help.clients[&1].keybinds.clone();
        help.update(&Event::ResolvedKeybinds(same), context(1), 4);
        assert_eq!(help.clients[&1].scroll, scroll);
        mouse(&mut help, Mouse::Release(row, col));
        assert!(matches!(help.take_effects().as_slice(), [Effect::Run(..)]));
    }

    #[test]
    fn accepted_click_is_exact_and_completion_survives_popup_closure() {
        let _host = crate::test_host::bind();
        let mut help = displayed();
        let (row, col) = first_cell(&help);
        mouse(&mut help, Mouse::LeftClick(row, col));
        assert!(help.take_effects().is_empty());
        mouse(&mut help, Mouse::Release(row, col));
        let effects = help.take_effects();
        let Effect::Run(binding, completion) = &effects[0] else {
            panic!("expected a deliberate clicked binding");
        };
        assert_eq!(binding.actions.len(), 2);
        assert_eq!(binding.mode, InputMode::Tmux);
        mouse(&mut help, Mouse::LeftClick(row, col));
        mouse(&mut help, Mouse::Release(row, col));
        assert!(help.take_effects().is_empty());
        help.update(&mode(InputMode::Normal), context(1), 4);
        assert!(help.clients[&1].click.is_some());
        help.update(
            &Event::ActionComplete(Action::NoOp, None, completion.clone()),
            context(1),
            5,
        );
        assert!(help.clients[&1].click.is_none());
    }

    #[test]
    fn metadata_reload_and_resize_cancel_pending_activation() {
        let _host = crate::test_host::bind();
        let mut help = displayed();
        let (row, col) = first_cell(&help);
        mouse(&mut help, Mouse::LeftClick(row, col));
        help.update(&Event::ResolvedKeybinds(None), context(1), 4);
        mouse(&mut help, Mouse::Release(row, col));
        assert!(help.take_effects().is_empty());
        help.render(12, 40, 20, 1);
        assert!(help.clients[&1].rows.is_empty());
        assert!(help.clients[&1].keybinds.is_none());
    }

    #[test]
    fn shared_state_routes_enabled_bars_to_contextual_help() {
        let (_host, commands) = crate::test_host::recording();
        let mut state = crate::State::default();
        state.slot_added(Slot {
            id: 10,
            kind: SlotKind::Pane,
            configuration: BTreeMap::from([
                ("role".into(), "tab-bar".into()),
                ("contextual_help".into(), "true".into()),
            ]),
        });
        state.update(
            Event::PaneUpdate(PaneManifest {
                panes: std::collections::HashMap::from([(
                    0,
                    vec![PaneInfo {
                        id: 10,
                        is_plugin: true,
                        ..Default::default()
                    }],
                )]),
            }),
            context(1),
        );
        state.update(
            Event::TabUpdate(vec![TabInfo {
                position: 0,
                active: true,
                viewport_rows: 23,
                viewport_columns: 80,
                ..Default::default()
            }]),
            context(1),
        );
        state.update(mode(InputMode::Tmux), context(1));
        assert!(commands
            .lock()
            .unwrap()
            .iter()
            .any(|effect| matches!(effect, PluginCommand::OpenPluginPopup { .. })));
    }
    #[test]
    fn sidebar_provider_enables_help_only_for_focused_client() {
        let mut help = setup(0);
        help.slot_removed(10);
        help.slot_added(&Slot {
            id: 30,
            kind: SlotKind::Pane,
            configuration: BTreeMap::from([("role".into(), "sidebar".into())]),
        });
        help.update(
            &Event::PaneUpdate(PaneManifest {
                panes: std::collections::HashMap::from([(
                    0,
                    vec![PaneInfo {
                        id: 30,
                        is_plugin: true,
                        ..Default::default()
                    }],
                )]),
            }),
            context(1),
            1,
        );
        help.update(&mode(InputMode::Tmux), context(1), 2);
        assert!(
            !help.enabled(1),
            "sidebar must not enable content help implicitly"
        );
        help.set_sidebar_focused(1, true, 3);
        assert!(help.enabled(1));
        open(&mut help);
        help.set_sidebar_focused(1, false, 4);
        assert!(!help.enabled(1));

        help.set_sidebar_focused(1, true, 5);
        let config = open(&mut help);
        attach(&mut help, config, 20);
        help.set_sidebar_focused(1, false, 6);
        assert_eq!(help.clients[&1].visit.slot, Some(20));
        assert!(help.take_effects().is_empty());

        help.toggle(1, 7);
        assert!(matches!(
            help.take_effects().as_slice(),
            [Effect::Close(20)]
        ));
        help.slot_removed(20);
        help.set_sidebar_focused(1, true, 8);
        assert!(help.clients[&1].visit.suppressed);
        assert!(help.take_effects().is_empty());

        help.set_sidebar_focused(1, false, 9);
        help.update(&mode(InputMode::Normal), context(1), 10);
        help.update(&mode(InputMode::Tmux), context(1), 11);
        assert!(!help.enabled(1));
        assert!(help.take_effects().is_empty());

        help.set_sidebar_focused(1, true, 12);
        let config = open(&mut help);
        attach(&mut help, config, 21);
        help.set_sidebar_focused(1, false, 13);
        help.slot_removed(30);
        assert!(matches!(
            help.take_effects().as_slice(),
            [Effect::Close(21)]
        ));
    }

    #[test]
    fn tmux_sidebar_focus_updates_only_the_owners_open_visit_and_respects_hide() {
        let mut help = setup(0);
        help.update(
            &Event::TabUpdate(vec![TabInfo {
                position: 0,
                active: true,
                ..Default::default()
            }]),
            context(2),
            1,
        );
        let bindings = Event::ResolvedKeybinds(Some(vec![(
            InputMode::Tmux,
            vec![
                (
                    "Down".parse().unwrap(),
                    vec![Action::MoveFocus {
                        direction: Direction::Down,
                    }],
                ),
                (
                    "Left".parse().unwrap(),
                    vec![Action::MoveFocus {
                        direction: Direction::Left,
                    }],
                ),
            ],
        )]));
        for (client, popup) in [(1, 20), (2, 21)] {
            help.update(&bindings, context(client), 2);
            help.update(&mode(InputMode::Tmux), context(client), 3);
            let config = open(&mut help);
            attach(&mut help, config, popup);
        }
        let token = help.clients[&1].visit.token;
        help.set_sidebar_focused(1, true, 4);
        assert_eq!(
            help.clients[&1].entries[0].category,
            model::Category::Sidebar
        );
        assert!(help.clients[&1]
            .entries
            .iter()
            .all(|entry| entry.category == model::Category::Sidebar));
        assert_eq!(
            help.clients[&2].entries[0].category,
            model::Category::Navigation
        );

        help.set_sidebar_focused(1, false, 5);
        assert_eq!(
            help.clients[&1].entries[0].category,
            model::Category::Navigation
        );
        assert_eq!(help.clients[&1].visit.token, token);
        assert_eq!(help.clients[&1].visit.slot, Some(20));
        assert_eq!(help.clients[&2].visit.slot, Some(21));
        assert!(help.take_effects().is_empty());

        help.toggle(1, 6);
        assert!(matches!(
            help.take_effects().as_slice(),
            [Effect::Close(20)]
        ));
        help.set_sidebar_focused(1, true, 7);
        help.set_sidebar_focused(1, false, 8);
        assert!(help.clients[&1].visit.suppressed);
        assert!(help.take_effects().is_empty());
    }

    #[test]
    fn tmux_keyboard_hints_describe_the_focused_sidebar_without_duplicate_chords() {
        let mut help = setup(0);
        let down = "Ctrl y".parse().unwrap();
        let right = "Alt Right".parse().unwrap();
        let enter = "Alt Enter".parse().unwrap();
        let normal = Action::SwitchToMode {
            input_mode: InputMode::Normal,
        };
        help.update(
            &Event::ResolvedKeybinds(Some(vec![(
                InputMode::Tmux,
                vec![
                    (
                        down,
                        vec![Action::MoveFocus {
                            direction: Direction::Down,
                        }],
                    ),
                    (
                        right,
                        vec![Action::MoveFocus {
                            direction: Direction::Right,
                        }],
                    ),
                    (enter, vec![normal.clone()]),
                    ("Esc".parse().unwrap(), vec![normal]),
                ],
            )])),
            context(1),
            1,
        );
        help.update(&mode(InputMode::Tmux), context(1), 2);
        help.set_sidebar_focused(1, true, 3);
        let entries = &help.clients[&1].entries;
        for (chord, label, clickable) in [
            ("Ctrl y", "Select next sidebar item", false),
            ("Alt Right", "Focus content pane", false),
            ("Alt Enter", "Activate selected sidebar item", false),
            ("Esc", "Return to Normal mode", false),
        ] {
            let key = chord.parse().unwrap();
            let matches: Vec<_> = entries
                .iter()
                .filter(|entry| entry.keys.contains(&key))
                .collect();
            assert_eq!(matches.len(), 1, "{chord}");
            assert_eq!(matches[0].label, label);
            assert_eq!(!matches[0].actions.is_empty(), clickable);
        }
    }

    #[test]
    fn unfocused_sidebar_does_not_inherit_a_removed_top_bars_help() {
        let mut help = setup(0);
        help.slot_added(&Slot {
            id: 30,
            kind: SlotKind::Pane,
            configuration: BTreeMap::from([("role".into(), "sidebar".into())]),
        });
        help.update(
            &Event::PaneUpdate(PaneManifest {
                panes: [(
                    0,
                    [10, 30]
                        .into_iter()
                        .map(|id| PaneInfo {
                            id,
                            is_plugin: true,
                            ..Default::default()
                        })
                        .collect(),
                )]
                .into_iter()
                .collect(),
            }),
            context(1),
            1,
        );
        help.update(&mode(InputMode::Tmux), context(1), 2);
        let config = open(&mut help);
        attach(&mut help, config, 20);
        help.slot_removed(10);
        assert!(matches!(
            help.take_effects().as_slice(),
            [Effect::Close(20)]
        ));
        assert!(!help.enabled(1));
    }

    #[test]
    fn sidebar_manual_help_and_tmux_help_are_available() {
        let mut help = setup(0);
        help.set_sidebar_focused(1, true, 1);
        help.toggle(1, 2);
        let config = open(&mut help);
        assert_eq!(config["origin_mode"], "Normal");
        attach(&mut help, config, 20);
        help.update(&mode(InputMode::Tmux), context(1), 3);
        let config = open(&mut help);
        assert_eq!(config["origin_mode"], "Tmux");
        assert!(!help.sidebar_focused(2));
    }

    #[test]
    fn showing_sidebar_help_preserves_pending_and_visible_visits() {
        let mut help = setup(100);
        help.set_sidebar_focused(1, true, 1);
        help.update(&mode(InputMode::Tmux), context(1), 2);
        assert!(help.clients[&1].visit.due.is_some());
        help.show(1, 3);
        let configuration = open(&mut help);
        help.show(1, 4);
        assert!(help.clients[&1].visit.pending);
        assert!(help.take_effects().is_empty());
        attach(&mut help, configuration, 20);
        help.show(1, 5);
        assert_eq!(help.clients[&1].visit.slot, Some(20));
        assert!(help.take_effects().is_empty());
        help.toggle(1, 6);
        assert!(help.clients[&1].visit.suppressed);
        help.take_effects();
        help.show(1, 7);
        open(&mut help);
    }

    #[test]
    fn normal_sidebar_help_shows_the_configured_width_key_instead_of_the_default() {
        for key in [
            LocalShortcut::NewSession.key(),
            LocalShortcut::ShowHelp.key(),
        ] {
            let entries = ContextualHelp::sidebar_entries(
                InputMode::Normal,
                &[],
                &SidebarActions {
                    collapse: Some(key.clone()),
                    ..Default::default()
                },
            );
            let matching: Vec<_> = entries
                .iter()
                .filter(|entry| entry.keys.contains(&key))
                .collect();
            assert_eq!(matching.len(), 1);
            assert_eq!(matching[0].label, "Toggle sidebar width");
        }
    }

    #[test]
    fn sidebar_width_key_on_shift_space_takes_precedence_over_a_normal_binding() {
        let key = LocalShortcut::ShowHelp.key();
        let entries = ContextualHelp::sidebar_entries(
            InputMode::Normal,
            &[(key.clone(), vec![Action::NoOp])],
            &SidebarActions {
                collapse: Some(key.clone()),
                ..Default::default()
            },
        );
        let matching: Vec<_> = entries
            .iter()
            .filter(|entry| entry.keys.contains(&key))
            .collect();
        assert_eq!(matching.len(), 1);
        assert_eq!(matching[0].label, "Toggle sidebar width");
    }

    #[test]
    fn sidebar_focus_preserves_configured_modes_and_independent_clients() {
        let mut help = setup(0);
        help.set_sidebar_focused(1, true, 1);
        help.set_sidebar_actions(
            1,
            SidebarActions {
                rename_or_close: true,
                new_tab: true,
                new_pane: true,
                ..Default::default()
            },
        );
        help.toggle(1, 2);
        let configuration = open(&mut help);
        attach(&mut help, configuration, 20);
        for (key, label) in [
            ('r', "Rename selected session, tab or pane"),
            ('c', "Create tab in selected session"),
            ('p', "Create pane in selected tab"),
            ('d', "Close selected session, tab or pane"),
        ] {
            assert!(help.clients[&1].entries.iter().any(|entry| {
                entry.keys == [KeyWithModifier::new(BareKey::Char(key))] && entry.label == label
            }));
        }
        assert!(help.clients[&1]
            .entries
            .iter()
            .all(|e| e.actions.is_empty()));
        help.update(
            &Event::ResolvedKeybinds(Some(vec![(
                InputMode::Tmux,
                vec![(
                    KeyWithModifier::new(BareKey::Char('x')),
                    vec![Action::Detach],
                )],
            )])),
            context(1),
            3,
        );
        help.update(&mode(InputMode::Tmux), context(1), 4);
        assert!(!help.clients[&1].entries.iter().any(|entry| entry
            .keys
            .iter()
            .any(|key| key.bare_key == BareKey::Char('x'))));
        help.update(
            &Event::TabUpdate(vec![TabInfo {
                position: 0,
                active: true,
                ..Default::default()
            }]),
            context(2),
            5,
        );
        help.update(&mode(InputMode::Pane), context(2), 6);
        assert!(help.enabled(2));
        assert!(!help.sidebar_focused(2));
        help.update(&mode(InputMode::Normal), context(1), 7);
        assert!(help.clients[&1]
            .entries
            .iter()
            .any(|entry| entry.label == "Create pane in selected tab"));
        help.set_sidebar_actions(1, SidebarActions::default());
        assert!(!help.clients[&1]
            .entries
            .iter()
            .any(|entry| entry.label == "Create pane in selected tab"));
        help.set_sidebar_focused(1, false, 8);
        assert!(help.clients[&1].sidebar_actions.is_none());
    }
    #[test]
    fn tab_session_help_explains_selection_and_enter_activation() {
        let mut help = setup(0);
        help.set_sidebar_focused(1, true, 1);
        help.set_sidebar_actions(1, SidebarActions::default());
        help.toggle(1, 2);
        let entries = &help.clients[&1].entries;
        assert!(entries
            .iter()
            .any(|entry| entry.keys == vec!["Tab".parse().unwrap()]
                && entry.label.contains("session")
                && entry.label.contains("wrap")));
        assert!(entries
            .iter()
            .any(|entry| entry.keys == vec!["Enter".parse().unwrap()]
                && entry.label.contains("selected")));
    }
    #[test]
    fn tab_session_help_respects_a_configured_tab_binding() {
        let mut help = setup(0);
        help.set_sidebar_focused(1, true, 1);
        help.update(
            &Event::ResolvedKeybinds(Some(vec![(
                InputMode::Normal,
                vec![(
                    "Tab".parse().unwrap(),
                    vec![Action::MoveFocus {
                        direction: Direction::Right,
                    }],
                )],
            )])),
            context(1),
            2,
        );
        assert!(!help.clients[&1]
            .entries
            .iter()
            .any(|entry| entry.keys == vec!["Tab".parse().unwrap()] && entry.actions.is_empty()));
    }
    #[test]
    fn sidebar_help_omits_enter_reserved_by_normal_bindings() {
        for actions in [vec![Action::Quit], vec![]] {
            let mut help = setup(0);
            help.set_sidebar_focused(1, true, 1);
            assert!(help.clients[&1].entries.iter().any(|entry| {
                entry.keys == vec!["Enter".parse().unwrap()] && entry.actions.is_empty()
            }));
            help.update(
                &Event::ResolvedKeybinds(Some(vec![(
                    InputMode::Normal,
                    vec![("Enter".parse().unwrap(), actions)],
                )])),
                context(1),
                2,
            );
            assert!(!help.clients[&1].entries.iter().any(|entry| {
                entry.keys == vec!["Enter".parse().unwrap()] && entry.actions.is_empty()
            }));
            assert!(help.clients[&1].entries.iter().any(|entry| {
                entry.keys == vec!["Tab".parse().unwrap()] && entry.actions.is_empty()
            }));
            help.update(
                &Event::ResolvedKeybinds(Some(vec![(InputMode::Normal, vec![])])),
                context(1),
                3,
            );
            assert!(help.clients[&1].entries.iter().any(|entry| {
                entry.keys == vec!["Enter".parse().unwrap()] && entry.actions.is_empty()
            }));
        }
    }
    #[test]
    fn sidebar_help_retains_bare_normal_enter_for_other_bindings() {
        for (mode, key) in [
            (InputMode::Normal, "Ctrl Enter"),
            (InputMode::Tmux, "Enter"),
        ] {
            let mut help = setup(0);
            help.set_sidebar_focused(1, true, 1);
            help.update(
                &Event::ResolvedKeybinds(Some(vec![(
                    mode,
                    vec![(key.parse().unwrap(), vec![Action::Quit])],
                )])),
                context(1),
                2,
            );
            assert!(help.clients[&1].entries.iter().any(|entry| {
                entry.keys == vec!["Enter".parse().unwrap()] && entry.actions.is_empty()
            }));
        }
    }
    #[test]
    fn sidebar_focus_is_routed_through_shared_state_before_automatic_help() {
        let (_host, commands) = crate::test_host::recording();
        let mut state = crate::State::default();
        state.slot_added(Slot {
            id: 10,
            kind: SlotKind::Pane,
            configuration: BTreeMap::from([
                ("role".into(), "tab-bar".into()),
                ("contextual_help".into(), "true".into()),
            ]),
        });
        state.slot_added(Slot {
            id: 30,
            kind: SlotKind::Pane,
            configuration: BTreeMap::from([("role".into(), "sidebar".into())]),
        });
        state.update(
            Event::PaneUpdate(PaneManifest {
                panes: [(
                    0,
                    vec![
                        PaneInfo {
                            id: 10,
                            is_plugin: true,
                            ..Default::default()
                        },
                        PaneInfo {
                            id: 30,
                            is_plugin: true,
                            ..Default::default()
                        },
                    ],
                )]
                .into_iter()
                .collect(),
            }),
            context(1),
        );
        state.update(
            Event::TabUpdate(vec![TabInfo {
                position: 0,
                active: true,
                viewport_rows: 23,
                viewport_columns: 80,
                ..Default::default()
            }]),
            context(1),
        );
        commands.lock().unwrap().clear();
        state.update(
            Event::TabUpdate(vec![TabInfo {
                active: true,
                focused_pane: Some(PaneId::Plugin(30)),
                viewport_rows: 23,
                viewport_columns: 80,
                ..Default::default()
            }]),
            context(1),
        );
        state.update(mode(InputMode::Pane), context(1));
        assert!(!commands
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, PluginCommand::OpenPluginPopup { .. })));
        state.update(
            Event::TabUpdate(vec![TabInfo {
                active: true,
                focused_pane: Some(PaneId::Terminal(7)),
                viewport_rows: 23,
                viewport_columns: 80,
                ..Default::default()
            }]),
            context(1),
        );
        state.update(mode(InputMode::Pane), context(1));
        assert!(commands
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, PluginCommand::OpenPluginPopup { .. })));
    }
}
