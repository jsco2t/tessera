//! Worktree controls inside the session navigator, including interrupted creations.
use tessera_tile::graphemes::{display_width, prefix_within, truncate_end, truncate_start};
use tessera_tile::native::{WorktreeOperation, WorktreeOperationTicket};
use tessera_tile::prelude::*;

use crate::help::{self, hint, BlockLine, Hint};
use crate::panel::truncate_plain;

const MANAGER_KEY: BareKey = BareKey::Char('g');
const CONTROL_KEYS: [BareKey; 8] = [
    BareKey::Esc,
    BareKey::Enter,
    BareKey::Up,
    BareKey::Down,
    BareKey::Delete,
    BareKey::Backspace,
    BareKey::Char('n'),
    BareKey::Char('y'),
];

#[derive(Default)]
pub struct WorktreePanel {
    pub open: bool,
    pub direct_entry: bool,
    records: Vec<WorktreeSession>,
    selected: usize,
    branch: Option<String>,
    remove: Option<String>,
    mode: InputMode,
    base_mode: Option<InputMode>,
    mode_keybinds: KeybindsVec,
    resolved_keybinds: Option<KeybindsVec>,
    key_routing: PluginKeyRouting,
    manager_key: Option<KeyWithModifier>,
    help_key: Option<BareKey>,
    available_controls: Vec<BareKey>,
    help_scroll: Option<usize>,
    pub error: Option<String>,
    pub pending_checkout: Option<tessera_tile::native::WorktreeCreationTicket>,
    pub pending_operation: Option<PendingOperation>,
}

pub struct PendingOperation {
    pub operation: WorktreeOperation,
    pub ticket: WorktreeOperationTicket,
}

pub enum Action {
    Create(String),
    Open(String),
    Remove(String),
}
impl WorktreePanel {
    pub fn show(&mut self, records: Vec<WorktreeSession>) {
        self.open = true;
        self.records = records;
        self.selected = 0;
        self.remove = None;
        self.help_scroll = None;
        self.error = None;
        self.leave_operation();
    }

    pub fn refresh(&mut self, mut records: Vec<WorktreeSession>) {
        self.update_records(|current| {
            // Inventory refreshes do not probe storage. Keep the last access
            // problem for an unchanged ready checkout until the view is reopened.
            for previous in current
                .iter_mut()
                .filter(|record| record.checkout_problem.is_some())
            {
                if let Some(record) = records.iter_mut().find(|record| {
                    record.state.is_ready()
                        && record.session_id == previous.session_id
                        && record.path == previous.path
                }) {
                    record.checkout_problem = previous.checkout_problem.take();
                }
            }
            *current = records;
        });
    }

    pub fn forget_removed(&mut self, id: &str) {
        self.update_records(|records| records.retain(|record| record.session_id != id));
    }

    fn update_records(&mut self, update: impl FnOnce(&mut Vec<WorktreeSession>)) {
        let selected_id = self
            .records
            .get(self.selected)
            .map(|record| record.session_id.clone());
        update(&mut self.records);
        let position = |id: &str| {
            self.records
                .iter()
                .position(|record| record.session_id == id)
        };
        self.selected = selected_id
            .as_deref()
            .and_then(position)
            .unwrap_or_else(|| self.selected.min(self.records.len().saturating_sub(1)));
        if self
            .remove
            .as_deref()
            .is_some_and(|id| position(id).is_none())
        {
            self.remove = None;
            self.help_scroll = None;
        }
    }

    pub fn update_shortcuts(&mut self, mode: &ModeInfo) {
        self.mode = mode.mode;
        self.base_mode = mode.base_mode;
        self.mode_keybinds.clone_from(&mode.keybinds);
        self.refresh_shortcuts();
    }

    pub fn update_resolved_keybinds(&mut self, bindings: KeybindsVec) {
        self.resolved_keybinds = Some(bindings);
        self.refresh_shortcuts();
    }

    pub fn update_key_routing(&mut self, routing: PluginKeyRouting) {
        self.key_routing = routing;
        self.refresh_shortcuts();
    }

    fn refresh_shortcuts(&mut self) {
        let keybinds = self
            .resolved_keybinds
            .as_ref()
            .unwrap_or(&self.mode_keybinds);
        let bindings = keybinds
            .iter()
            .find(|(input_mode, _)| *input_mode == self.mode)
            .map(|(_, bindings)| bindings.as_slice())
            .unwrap_or_default();
        let reaches_panel = |key: &KeyWithModifier| {
            if self.key_routing.captures_key(key) {
                return true;
            }
            let Some((_, actions)) = bindings.iter().find(|(bound, _)| bound == key) else {
                return unbound_key_writes(self.mode, self.base_mode.unwrap_or(InputMode::Normal));
            };
            match self.key_routing {
                PluginKeyRouting::Pane => {
                    let mut writes = actions
                        .iter()
                        .filter(|action| !matches!(action, actions::Action::NoOp));
                    writes.next().is_some_and(|action| writes_key(action, key))
                        && writes.next().is_none()
                },
                // Popups coalesce configured writes into one event for the physical key.
                PluginKeyRouting::Popup => {
                    actions.iter().any(writes_to_popup)
                        && actions.iter().all(|action| {
                            writes_to_popup(action)
                                || popup_ignores_action(action)
                                || matches!(action, actions::Action::NoOp)
                        })
                },
                PluginKeyRouting::CapturingPopup => true,
            }
        };
        self.available_controls = CONTROL_KEYS
            .into_iter()
            .filter(|control| reaches_panel(&KeyWithModifier::new(*control)))
            .collect();
        self.manager_key = [
            KeyWithModifier::new(MANAGER_KEY).with_ctrl_modifier(),
            KeyWithModifier::new(MANAGER_KEY).with_alt_modifier(),
        ]
        .into_iter()
        .find(reaches_panel);
        self.help_key = (1..=12)
            .map(BareKey::F)
            .find(|candidate| reaches_panel(&KeyWithModifier::new(*candidate)));
        if self.help_key.is_none() {
            self.help_scroll = None;
        }
    }

    pub fn manager_hint(&self) -> Option<Hint> {
        self.manager_key
            .as_ref()
            .map(|key| hint(format!("<{key}>"), "Git worktrees"))
    }

    pub fn opens_from_sessions(key: &KeyWithModifier) -> bool {
        key.bare_key == MANAGER_KEY
            && (key.has_only_modifiers(&[KeyModifier::Ctrl]) || Self::opens_with_legacy_key(key))
    }

    pub fn opens_with_legacy_key(key: &KeyWithModifier) -> bool {
        key.bare_key == MANAGER_KEY && key.has_only_modifiers(&[KeyModifier::Alt])
    }

    pub fn key(&mut self, key: &KeyWithModifier) -> Option<Action> {
        if self.pending_checkout.is_some() || self.pending_operation.is_some() {
            if key.is_key_without_modifier(BareKey::Esc) {
                self.close();
            }
            return None;
        }
        let plain = key.has_no_modifiers();
        if let Some(scroll) = self.help_scroll {
            self.help_scroll = match key.bare_key {
                BareKey::Up if plain => Some(scroll.saturating_sub(1)),
                BareKey::Down if plain => Some(scroll.saturating_add(1)),
                BareKey::Esc if plain => {
                    self.branch = None;
                    self.remove = None;
                    None
                },
                BareKey::Char('n') if plain => {
                    self.remove = None;
                    None
                },
                _ => None,
            };
            return None;
        }
        if !plain {
            return None;
        }
        if self.help_key == Some(key.bare_key) {
            self.help_scroll = Some(0);
            return None;
        }
        if let Some(id) = self.remove.clone() {
            match key.bare_key {
                BareKey::Char('y') => {
                    self.remove = None;
                    return Some(Action::Remove(id));
                },
                BareKey::Char('n') | BareKey::Esc => self.remove = None,
                _ => {},
            }
        } else if let Some(branch) = self.branch.as_mut() {
            match key.bare_key {
                BareKey::Enter if !branch.is_empty() => {
                    return Some(Action::Create(branch.clone()))
                },
                BareKey::Esc => self.branch = None,
                BareKey::Backspace => {
                    branch.pop();
                },
                BareKey::Char(c) if !c.is_control() && branch.len() < 128 => branch.push(c),
                _ => {},
            }
        } else {
            match key.bare_key {
                BareKey::Esc => self.close(),
                BareKey::Char('n') => { self.branch=Some(String::new()); self.error=None; },
                BareKey::Up => self.selected=self.selected.saturating_sub(1),
                BareKey::Down => self.selected=(self.selected+1).min(self.records.len().saturating_sub(1)),
                BareKey::Enter => match self.records.get(self.selected) {
                    Some(record) if record.state.is_ready() => return Some(Action::Open(record.session_id.clone())),
                    Some(_) => self.error=Some("The checkout may still be running. If it was interrupted, inspect the recorded path before requesting removal.".into()),
                    None => self.error=Some(Self::empty_message().into()),
                },
                BareKey::Delete => match self.records.get(self.selected) {
                    Some(record) => self.remove=Some(record.session_id.clone()),
                    None => self.error=Some(Self::empty_message().into()),
                },
                _ => {},
            }
        }
        None
    }
    pub fn close(&mut self) {
        self.pending_checkout = None;
        self.leave_operation();
        self.branch = None;
        self.open = false;
    }
    pub fn leave_operation(&mut self) {
        if let Some(pending) = self.pending_operation.as_mut() {
            // An accepted removal continues in Git. Keep its result so a reopened view can refresh.
            if matches!(pending.operation, WorktreeOperation::Remove(_))
                && !pending.ticket.withdraw_if_unaccepted()
            {
                return;
            }
            self.pending_operation = None;
        }
    }
    fn empty_message() -> &'static str {
        "This session has no worktree. Start a Tessera session in a Git repository, then press n here to create a worktree."
    }
    fn control_hint(&self, keys: &[(BareKey, &str)], label: &str) -> Option<Hint> {
        let available = keys
            .iter()
            .filter(|(key, _)| self.available_controls.contains(key))
            .map(|(_, text)| *text)
            .collect::<Vec<_>>();
        (!available.is_empty()).then(|| hint(available.join("/"), label))
    }

    fn action_hint(&self, keys: &[(BareKey, &str)], label: &str, action: &str) -> Hint {
        self.control_hint(keys, label)
            .unwrap_or_else(|| hint("", format!("{action} unavailable")))
    }

    fn select_hint(&self, compact: bool, label: &str) -> Option<Hint> {
        let (up, down) = if compact {
            ("<↑>", "<↓>")
        } else {
            ("<Up>", "<Down>")
        };
        self.control_hint(&[(BareKey::Up, up), (BareKey::Down, down)], label)
    }

    fn pending_status(&self) -> Option<(&'static str, &'static str)> {
        if let Some(ticket) = &self.pending_checkout {
            let status = if ticket.is_accepted() {
                "Creating worktree…"
            } else {
                "Waiting for the session to accept the checkout…"
            };
            Some((status, "Accepted checkouts continue in the background."))
        } else {
            self.pending_operation.as_ref().map(|pending| {
                let (status, detail) = match pending.operation {
                    WorktreeOperation::Open(_) => {
                        ("Opening worktree…", "Leaving this view cancels the switch.")
                    },
                    WorktreeOperation::Remove(_) => (
                        "Removing worktree…",
                        "Accepted removals continue in the background.",
                    ),
                };
                let status = if pending.ticket.is_accepted() {
                    status
                } else {
                    "Waiting for the session to accept the worktree request…"
                };
                (status, detail)
            })
        }
    }

    fn shortcuts(&self, compact: bool, reference: bool) -> Vec<Hint> {
        if self.pending_checkout.is_some() || self.pending_operation.is_some() {
            return vec![self.back_hint(compact, false)];
        }
        if self.remove.is_some() {
            return vec![
                self.action_hint(
                    &[(BareKey::Char('y'), "<y>")],
                    if reference {
                        "remove from prompt"
                    } else if compact {
                        "remove"
                    } else {
                        "remove checkout"
                    },
                    "remove checkout",
                ),
                self.action_hint(
                    &[(BareKey::Char('n'), "<n>"), (BareKey::Esc, "<Esc>")],
                    if compact && !reference {
                        "cancel"
                    } else {
                        "cancel removal"
                    },
                    "cancel removal",
                ),
            ];
        }
        if let Some(branch) = &self.branch {
            let mut shortcuts = Vec::new();
            if reference {
                shortcuts.push(hint("<type>", "branch suffix"));
            }
            if !branch.is_empty() || !self.available_controls.contains(&BareKey::Enter) {
                shortcuts.push(self.action_hint(
                    &[(BareKey::Enter, "<Enter>")],
                    if reference {
                        "create worktree from prompt"
                    } else if compact {
                        "create"
                    } else {
                        "create worktree"
                    },
                    "create worktree",
                ));
            }
            if !branch.is_empty() {
                shortcuts.push(self.action_hint(
                    &[(BareKey::Backspace, "<Backspace>")],
                    if compact {
                        "erase"
                    } else {
                        "erase a character"
                    },
                    "erase",
                ));
            }
            shortcuts.push(self.action_hint(
                &[(BareKey::Esc, "<Esc>")],
                if compact {
                    "cancel"
                } else {
                    "cancel branch entry"
                },
                if compact {
                    "cancel branch"
                } else {
                    "cancel branch entry"
                },
            ));
            return shortcuts;
        }
        let mut shortcuts = Vec::new();
        let selected = self.records.get(self.selected);
        if let Some(record) = selected {
            let select = self.select_hint(
                compact,
                if compact {
                    "select"
                } else {
                    "select a worktree"
                },
            );
            shortcuts.extend(
                select.or_else(|| {
                    (self.records.len() > 1).then(|| hint("", "selection unavailable"))
                }),
            );
            if record.state.is_ready() {
                let action = match (record.checkout_problem.is_some(), compact) {
                    (true, true) => "retry",
                    (true, false) => "retry opening worktree",
                    (false, true) => "open",
                    (false, false) => "open selected worktree",
                };
                shortcuts.push(self.action_hint(
                    &[(BareKey::Enter, "<Enter>")],
                    action,
                    "open worktree",
                ));
            }
        }
        shortcuts.push(self.action_hint(
            &[(BareKey::Char('n'), "<n>")],
            if compact {
                "new branch"
            } else {
                "new worktree branch"
            },
            "new branch",
        ));
        if selected.is_some() {
            shortcuts.push(self.action_hint(
                &[(BareKey::Delete, if compact { "<Del>" } else { "<Delete>" })],
                if compact { "remove" } else { "remove checkout" },
                "remove checkout",
            ));
        }
        shortcuts.push(self.back_hint(compact, reference));
        shortcuts
    }

    fn back_hint(&self, compact: bool, reference: bool) -> Hint {
        let label = match (self.direct_entry, compact, reference) {
            (true, _, true) => "close worktrees from list",
            (false, _, true) => "back to Session Manager from list",
            (true, true, false) => "close",
            (true, false, false) => "close worktrees",
            (false, true, false) => "back",
            (false, false, false) => "back to Session Manager",
        };
        self.action_hint(&[(BareKey::Esc, "<Esc>")], label, "worktree back key")
    }

    fn removal_title(record: &WorktreeSession, width: usize, rows: usize) -> String {
        let name = sanitize_display_text(&record.name);
        let question = format!("Remove {name}?");
        if display_width(&question) <= width {
            return question;
        }
        let mut remaining = name.as_str();
        let mut lines = vec![];
        for _ in 0..rows {
            let (line, _) = prefix_within(remaining, width);
            if line.is_empty() {
                break;
            }
            lines.push(line);
            remaining = &remaining[line.len()..];
            if remaining.is_empty() {
                return lines.join("\n");
            }
        }
        // If the full name needs more rows than the prompt can spare, keep the immutable ID visible.
        let id_label = format!("ID {}", record.session_id);
        let id = if display_width(&id_label) <= width {
            id_label
        } else {
            record.session_id.clone()
        };
        if rows > 1 {
            format!("{}\n{id}", truncate_end(&name, width, "…"))
        } else {
            id
        }
    }

    pub fn render(&mut self, rows: usize, cols: usize) {
        if rows == 0 || cols == 0 {
            return;
        }
        for y in 0..rows {
            print_text_with_coordinates(Text::from(" ".repeat(cols)), 0, y, Some(cols), None);
        }
        let x = usize::from(cols >= 20);
        let view = WorktreeView {
            x,
            width: cols - x * 2,
        };
        let removal_target = self
            .remove
            .as_ref()
            .and_then(|id| self.records.iter().find(|record| &record.session_id == id));
        let compact = view.width < 52 || rows < 7;
        if let (Some(mut scroll), Some(key)) = (self.help_scroll, self.help_key) {
            let removal_title = removal_target.map(|record| {
                let title_rows = rows.saturating_sub(5).max(1);
                Self::removal_title(record, cols, title_rows)
            });
            let close = format!("<{key}> back");
            let scroll_keys = self.select_hint(true, "scroll");
            let scroll_and_close = match scroll_keys {
                Some(keys) => format!("{} {}  {close}", keys.key, keys.label),
                None => close.clone(),
            };
            help::render_all_keys_with_controls(
                removal_title.as_deref().unwrap_or("Git worktree keys"),
                &self.shortcuts(compact, true),
                rows,
                cols,
                &mut scroll,
                Some([&close, &scroll_and_close]),
            );
            self.help_scroll = Some(scroll);
            return;
        }

        let pending = self.pending_status();
        let mut shortcuts = self.shortcuts(compact, false);
        let help = self
            .help_key
            .filter(|_| pending.is_none())
            .map(|key| hint(format!("<{key}>"), "all keys"));
        shortcuts.extend(help.clone());
        let mut footer = help::hint_lines(&shortcuts, view.width, usize::MAX);
        // Keep room for the heading and body as the terminal shrinks.
        footer.drain(..footer.len().saturating_sub(rows.saturating_sub(2)));
        let footer_y = rows - footer.len();
        let footer: Vec<_> = footer
            .into_iter()
            .map(|text| BlockLine {
                secondary: help
                    .as_ref()
                    .is_some_and(|help| text == format!("{} {}", help.key, help.label)),
                text,
            })
            .collect();
        view.line(
            0,
            Text::from(truncate_plain("Git worktrees", view.width)).color_all(2),
        );
        help::render_block(&footer, view.x, footer_y, view.width);

        let mut y = 1;
        if let Some(record) = removal_target {
            let effects =
                crate::wrap_words("Removes checkout, branch and session data.", view.width);
            let title_rows = footer_y.saturating_sub(y + effects.len()).max(1);
            let title = Self::removal_title(record, view.width, title_rows);
            for line in title.lines().take(footer_y.saturating_sub(y)) {
                view.line(y, Text::from(line).color_all(0));
                y += 1;
            }
            y = view.prose(y, footer_y, &effects.join(" "), false);
            view.prose(
                y,
                footer_y,
                "Stop the session in Sessions. Dirty files or new commits prevent removal.",
                false,
            );
            return;
        }

        if pending.is_some() || self.branch.is_some() {
            let prompt_rows = if pending.is_some() { 2 } else { 3 };
            let selected = match self
                .pending_operation
                .as_ref()
                .map(|pending| &pending.operation)
            {
                Some(WorktreeOperation::Open(id) | WorktreeOperation::Remove(id)) => {
                    self.records.iter().find(|record| record.session_id == *id)
                },
                None => self.records.get(self.selected),
            };
            if let Some(record) = selected.filter(|_| footer_y > y + prompt_rows) {
                view.record(y, record, true);
                y += 1;
            }
            if let Some((status, detail)) = pending {
                y = view.prose(y, footer_y, status, true);
                view.prose(y, footer_y, detail, false);
                return;
            }
            if let Some(branch) = &self.branch {
                if y < footer_y {
                    view.line(
                        y,
                        Text::from(truncate_plain("New worktree branch", view.width)).color_all(2),
                    );
                    y += 1;
                }
                if y < footer_y {
                    let value = sanitize_display_text(&format!("{branch}_"));
                    view.line(
                        y,
                        Text::from(truncate_start(&value, view.width, "…").as_ref()).selected(),
                    );
                    y += 1;
                }
                if let Some(error) = &self.error {
                    view.prose(y, footer_y, &format!("Error: {error}"), true);
                } else {
                    view.prose(
                        y,
                        footer_y,
                        "Create from this session’s HEAD and open the new session.",
                        false,
                    );
                }
                return;
            }
        }
        self.render_records(&view, footer_y);
    }

    fn render_records(&self, view: &WorktreeView, footer_y: usize) {
        let mut y = 1;
        let Some(record) = self.records.get(self.selected) else {
            if let Some(error) = self
                .error
                .as_deref()
                .filter(|error| *error != Self::empty_message())
            {
                y = view.prose(y, footer_y, &format!("Error: {error}"), true);
            }
            let unsupported_action = self.error.as_deref() == Some(Self::empty_message());
            let heading = if unsupported_action {
                "Error: This session has no worktree."
            } else {
                "This session has no worktree."
            };
            y = view.prose(y, footer_y, heading, unsupported_action);
            let guidance = if self.available_controls.contains(&BareKey::Char('n')) {
                "Start a Tessera session in a Git repository, then press n to create a worktree."
            } else {
                "Start a Tessera session in a Git repository to create a worktree."
            };
            view.prose(y, footer_y, guidance, false);
            return;
        };
        let body_rows = footer_y.saturating_sub(y);
        let minimum_list_rows = 1 + usize::from(self.records.len() > 1 && body_rows >= 4);
        let detail_room = body_rows.saturating_sub(minimum_list_rows);
        let notice = self
            .error
            .as_ref()
            .map(|error| format!("Error: {error}"))
            .or_else(|| {
                record
                    .checkout_problem
                    .as_ref()
                    .map(|problem| format!("Unavailable: {problem}"))
            });
        let notice_lines = notice
            .map(|text| crate::wrap_words(&sanitize_display_text(&text), view.width))
            .unwrap_or_default();
        let notice_rows = notice_lines
            .len()
            .min(detail_room.saturating_sub(3).max(1))
            .min(detail_room);
        let detail_rows = detail_room.saturating_sub(notice_rows).min(3);
        let show_stop_guide = body_rows >= 9 && view.width >= 66;
        let list_rows =
            body_rows.saturating_sub(detail_rows + notice_rows + usize::from(show_stop_guide));
        let start = self
            .selected
            .saturating_sub(list_rows.saturating_sub(1))
            .min(self.records.len().saturating_sub(list_rows));
        for (index, record) in self.records.iter().enumerate().skip(start).take(list_rows) {
            view.record(y, record, index == self.selected);
            y += 1;
        }
        for (label, value) in [
            ("Branch", record.branch.as_str()),
            ("Path", &record.path.to_string_lossy()),
            ("Parent", record.parent_name.as_str()),
        ]
        .into_iter()
        .take(detail_rows)
        {
            view.detail(y, label, value);
            y += 1;
        }
        for line in notice_lines.iter().take(notice_rows) {
            view.line(y, Text::from(truncate_plain(line, view.width)).color_all(0));
            y += 1;
        }
        if show_stop_guide {
            view.prose(
                y,
                y + 1,
                "Stop the worktree session in Sessions before removing its checkout.",
                false,
            );
        }
    }
}

fn writes_key(action: &actions::Action, expected: &KeyWithModifier) -> bool {
    // Floating panes receive the configured output, which can differ from the physical key.
    let bytes = match action {
        actions::Action::Write {
            key_with_modifier: Some(key),
            ..
        } => return key == expected,
        actions::Action::Write { bytes, .. } => bytes.as_slice(),
        actions::Action::WriteChars { chars } => chars.as_bytes(),
        _ => return false,
    };
    matches!(parse_keys(bytes).as_slice(), [key] if key == expected)
}

struct WorktreeView {
    x: usize,
    width: usize,
}

impl WorktreeView {
    fn line(&self, y: usize, text: Text) {
        print_text_with_coordinates(text, self.x, y, Some(self.width), None);
    }

    fn prose(&self, y: usize, end: usize, text: &str, emphasized: bool) -> usize {
        let mut row = y;
        for line in crate::wrap_words(&sanitize_display_text(text), self.width)
            .into_iter()
            .take(end.saturating_sub(y))
        {
            let line = Text::from(truncate_plain(&line, self.width));
            self.line(
                row,
                if emphasized {
                    line.color_all(0)
                } else {
                    line.dim_all()
                },
            );
            row += 1;
        }
        row
    }

    fn detail(&self, row: usize, label: &str, value: &str) {
        let prefix = format!("{label}: ");
        let available = self.width.saturating_sub(prefix.len());
        let value = sanitize_display_text(value);
        let line = format!("{prefix}{}", truncate_start(&value, available, "…"));
        self.line(row, Text::from(truncate_plain(&line, self.width)).dim_all());
    }

    fn record(&self, row: usize, record: &WorktreeSession, selected: bool) {
        let status = if record.checkout_problem.is_some() {
            "unavailable".into()
        } else {
            sanitize_display_text(record.state.as_str())
        };
        let status = format!(" [{status}]");
        let name = sanitize_display_text(&record.name);
        let name = truncate_end(
            &name,
            self.width.saturating_sub(display_width(&status) + 2),
            "…",
        );
        let prefix = if selected { "> " } else { "  " };
        let line = truncate_plain(&format!("{prefix}{name}{status}"), self.width);
        let name_end = 2 + name.chars().count();
        let line = Text::from(line).color_range(2, 2..name_end);
        let line = if record.checkout_problem.is_some() {
            line.color_range(0, name_end..)
        } else {
            line.dim_range(name_end..)
        };
        self.line(row, if selected { line.selected() } else { line });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(bare: BareKey) -> KeyWithModifier {
        KeyWithModifier::new(bare)
    }

    struct RenderedLine {
        row: usize,
        text: String,
        style: String,
    }

    fn rendered_lines(panel: &mut WorktreePanel, rows: usize, cols: usize) -> Vec<RenderedLine> {
        let host = crate::test_host::bind();
        panel.render(rows, cols);
        let (_, output) = host.finish();
        let output = String::from_utf8(output).unwrap();
        let mut lines = Vec::new();
        for command in output.split("\x1bPztext;").skip(1) {
            let (coordinates, body) = command.split_once(';').unwrap();
            let mut coordinates = coordinates.split('/');
            let x: usize = coordinates.next().unwrap().parse().unwrap();
            let row: usize = coordinates.next().unwrap().parse().unwrap();
            let width: usize = coordinates.next().unwrap().parse().unwrap();
            assert!(row < rows && x + width <= cols, "{coordinates:?}");
            let body = body.split('\x1b').next().unwrap();
            if body.is_empty() {
                continue;
            }
            let (style, bytes) = body.rsplit_once('$').unwrap_or_else(|| {
                let prefix = body.find(|c: char| c.is_ascii_digit()).unwrap();
                body.split_at(prefix)
            });
            let text =
                String::from_utf8(bytes.split(',').map(|byte| byte.parse().unwrap()).collect())
                    .unwrap();
            assert!(display_width(&text) <= width, "row {row}: {text}");
            if !text.trim().is_empty() {
                assert!(lines.iter().all(|line: &RenderedLine| line.row != row));
                lines.push(RenderedLine {
                    row,
                    text,
                    style: style.to_owned(),
                });
            }
        }
        lines
    }

    fn narrow_worktree() -> WorktreePanel {
        let mut panel = WorktreePanel::default();
        panel.show(vec![WorktreeSession {
            session_id: "123456789abc".into(),
            name: "feature".into(),
            branch: "tessera/123456789abc/path-to-a-very-long-branch-suffix".into(),
            path: "/home/developer/source-projects/my-very-long-checkout".into(),
            parent_name: "main-project".into(),
            state: WorktreeState::Ready,
            checkout_problem: Some("Restore the checkout's permissions and make sure the source repository is readable and reachable before trying again.".into()),
            ..Default::default()
        }]);
        panel.update_shortcuts(&ModeInfo::default());
        panel
    }

    #[test]
    fn narrow_worktree_warning_cannot_displace_the_selected_row() {
        let mut panel = narrow_worktree();
        for direct_entry in [false, true] {
            panel.direct_entry = direct_entry;
            let lines = rendered_lines(&mut panel, 8, 31);
            let selection = lines.iter().find(|line| line.text.contains("feature"));
            assert!(
                selection.is_some(),
                "the selected checkout disappeared behind its warning"
            );
            let selection = selection.unwrap();
            assert!(selection.style.starts_with('x'));
            assert!(selection.text.contains("unavailable"));
            let footer = lines
                .iter()
                .find(|line| line.text.contains("<Esc>"))
                .unwrap();
            assert!(footer.row > selection.row && !footer.style.is_empty());
            assert!(footer
                .text
                .contains(if direct_entry { "close" } else { "back" }));
            assert!(lines.iter().any(|line| line.text.contains("<Enter> retry")));
            assert!(lines.iter().any(|line| line.text.contains("remove")));
        }
    }

    #[test]
    fn narrow_removal_names_the_target_and_keeps_consequences_and_keys_visible() {
        let mut panel = narrow_worktree();
        panel.records[0].name = "multiple-connected-components-".repeat(6);
        panel.key(&key(BareKey::Delete));
        let lines = rendered_lines(&mut panel, 8, 31);
        for required in [
            "123456789abc",
            "checkout",
            "branch",
            "session data",
            "<y>",
            "<Esc>",
        ] {
            assert!(
                lines.iter().any(|line| line.text.contains(required)),
                "missing {required}"
            );
        }
        panel.key(&key(BareKey::F(1)));
        assert!(panel.help_scroll.is_some());
        assert!(panel.key(&key(BareKey::Char('y'))).is_none());
        assert!(panel.remove.is_some());
        assert!(panel.key(&key(BareKey::Esc)).is_none());
        assert!(panel.remove.is_none());
    }

    #[test]
    fn bound_worktree_action_keys_are_not_advertised() {
        let mut panel = narrow_worktree();
        panel.update_resolved_keybinds(vec![(
            InputMode::Normal,
            vec![
                (key(BareKey::F(1)), vec![actions::Action::NoOp]),
                (key(BareKey::Delete), vec![actions::Action::NoOp]),
                (key(BareKey::Esc), vec![actions::Action::NoOp]),
                (
                    key(BareKey::Char('n')),
                    vec![actions::Action::WriteChars { chars: "x".into() }],
                ),
            ],
        )]);
        let lines = rendered_lines(&mut panel, 16, 70);
        assert!(lines.iter().any(|line| line.text.contains("<F2> all keys")));
        assert!(lines.iter().all(|line| !line.text.contains("<Delete>")));
        assert!(lines
            .iter()
            .all(|line| !line.text.contains("<Esc>") && !line.text.contains("<n>")));
        panel.key(&key(BareKey::F(2)));
        let help = rendered_lines(&mut panel, 16, 70);
        assert!(help
            .iter()
            .any(|line| line.text.contains("Git worktree keys")));
        assert!(help.iter().all(|line| !line.text.contains("<Delete>")));
        assert!(help
            .iter()
            .all(|line| !line.text.contains("<Esc>") && !line.text.contains("<n>")));
        assert!(help.iter().any(|line| line.text.contains("<F2>")));
        assert!(help.iter().all(|line| !line.text.contains("any key")));
    }

    #[test]
    fn worktree_noop_creation_key_reports_the_blocked_action_in_list_and_help() {
        let mut panel = narrow_worktree();
        panel.update_resolved_keybinds(vec![(
            InputMode::Normal,
            vec![(key(BareKey::Char('n')), vec![actions::Action::NoOp])],
        )]);

        let list = rendered_lines(&mut panel, 16, 80);
        assert!(list.iter().all(|line| !line.text.contains("<n>")));
        assert!(list
            .iter()
            .any(|line| line.text.contains("new branch unavailable")));

        panel.key(&key(BareKey::F(1)));
        let help = rendered_lines(&mut panel, 16, 80);
        assert!(help.iter().all(|line| !line.text.contains("<n>")));
        assert!(help
            .iter()
            .any(|line| line.text.contains("new branch unavailable")));
    }

    #[test]
    fn worktree_branch_help_escape_cancels_the_branch_as_advertised() {
        let mut panel = narrow_worktree();
        panel.key(&key(BareKey::Char('n')));
        panel.key(&key(BareKey::Char('a')));
        panel.key(&key(BareKey::F(1)));
        let help = rendered_lines(&mut panel, 16, 80);
        assert!(help.iter().any(|line| {
            line.text.contains("<Esc>") && line.text.contains("cancel branch entry")
        }));

        assert!(panel.key(&key(BareKey::Esc)).is_none());
        assert!(panel.open);
        assert!(
            panel.branch.is_none(),
            "Escape must cancel the branch prompt"
        );
        assert!(panel.help_scroll.is_none());
    }

    #[test]
    fn worktree_prompt_feedback_tracks_submit_and_cancel_after_keymap_changes() {
        let mut panel = narrow_worktree();
        panel.key(&key(BareKey::Char('n')));
        panel.key(&key(BareKey::Char('a')));
        panel.update_resolved_keybinds(vec![(
            InputMode::Normal,
            vec![
                (key(BareKey::Esc), vec![actions::Action::NoOp]),
                (key(BareKey::Enter), vec![actions::Action::NoOp]),
            ],
        )]);
        let branch = rendered_lines(&mut panel, 16, 80);
        for label in [
            "create worktree unavailable",
            "cancel branch entry unavailable",
        ] {
            assert!(
                branch.iter().any(|line| line.text.contains(label)),
                "{label}"
            );
        }
        assert!(branch
            .iter()
            .all(|line| { !line.text.contains("<Enter>") && !line.text.contains("<Esc>") }));
        assert_eq!(panel.branch.as_deref(), Some("a"));

        panel.update_resolved_keybinds(vec![]);
        panel.key(&key(BareKey::Esc));
        panel.key(&key(BareKey::Delete));
        panel.update_resolved_keybinds(vec![(
            InputMode::Normal,
            ['y', 'n']
                .into_iter()
                .map(|c| (key(BareKey::Char(c)), vec![actions::Action::NoOp]))
                .chain([(key(BareKey::Esc), vec![actions::Action::NoOp])])
                .collect(),
        )]);
        let remove = rendered_lines(&mut panel, 16, 80);
        for label in ["remove checkout unavailable", "cancel removal unavailable"] {
            assert!(
                remove.iter().any(|line| line.text.contains(label)),
                "{label}"
            );
        }
        assert!(remove.iter().all(|line| {
            !line.text.contains("<y>") && !line.text.contains("<n>") && !line.text.contains("<Esc>")
        }));
        panel.update_resolved_keybinds(vec![]);
        assert!(panel.key(&key(BareKey::Char('n'))).is_none());
        assert!(panel.remove.is_none());
        assert_eq!(panel.records.len(), 1);
    }

    #[test]
    fn worktree_hints_follow_the_host_and_current_input_mode() {
        let mut panel = narrow_worktree();
        let normal = ModeInfo::default();
        panel.update_resolved_keybinds(vec![(
            InputMode::Normal,
            vec![
                (key(BareKey::Esc), vec![actions::Action::NoOp]),
                (key(BareKey::Enter), vec![actions::Action::NoOp]),
                (key(BareKey::F(1)), vec![actions::Action::NoOp]),
                (
                    key(BareKey::Char('n')),
                    vec![
                        actions::Action::ToggleFocusFullscreen,
                        actions::Action::WriteChars { chars: "x".into() },
                    ],
                ),
                (
                    key(BareKey::Char('y')),
                    vec![
                        actions::Action::WriteChars { chars: "x".into() },
                        actions::Action::WriteChars { chars: "z".into() },
                    ],
                ),
                (
                    key(BareKey::Delete),
                    vec![
                        actions::Action::WriteChars { chars: "x".into() },
                        actions::Action::CloseFocus,
                    ],
                ),
            ],
        )]);
        assert!(!panel.available_controls.contains(&BareKey::Esc));
        assert!(!panel.available_controls.contains(&BareKey::Char('n')));
        assert!(!panel.available_controls.contains(&BareKey::Char('y')));

        panel.update_key_routing(PluginKeyRouting::Popup);
        assert_eq!(panel.help_key, Some(BareKey::F(2)));
        assert!(!panel.available_controls.contains(&BareKey::Delete));
        for reaches_popup in [
            BareKey::Esc,
            BareKey::Enter,
            BareKey::Char('n'),
            BareKey::Char('y'),
        ] {
            assert!(
                panel.available_controls.contains(&reaches_popup),
                "{reaches_popup}"
            );
        }

        panel.update_shortcuts(&ModeInfo {
            mode: InputMode::Tmux,
            ..normal.clone()
        });
        assert_eq!(panel.available_controls, vec![BareKey::Esc, BareKey::Enter]);
        assert_eq!(panel.help_key, None);

        panel.update_key_routing(PluginKeyRouting::CapturingPopup);
        assert_eq!(panel.available_controls, CONTROL_KEYS);
        assert_eq!(panel.help_key, Some(BareKey::F(1)));

        panel.update_key_routing(PluginKeyRouting::Pane);
        assert!(panel.available_controls.is_empty());
        panel.update_shortcuts(&normal);
        assert_eq!(panel.help_key, Some(BareKey::F(2)));
        assert!(!panel.available_controls.contains(&BareKey::Esc));
        assert!(!panel.available_controls.contains(&BareKey::Char('n')));
    }

    #[test]
    fn narrow_help_keeps_every_key_visible_when_down_is_bound() {
        let mut panel = narrow_worktree();
        panel.update_resolved_keybinds(vec![(
            InputMode::Normal,
            vec![(key(BareKey::Down), vec![actions::Action::NoOp])],
        )]);
        panel.key(&key(BareKey::F(1)));
        let lines = rendered_lines(&mut panel, 8, 31);
        for required in ["<↑>", "<Enter>", "<n>", "<Del>", "<Esc>", "<F1>"] {
            assert!(
                lines.iter().any(|line| line.text.contains(required)),
                "missing {required}"
            );
        }
        assert!(lines.iter().all(|line| !line.text.contains("<↓>")));
    }

    #[test]
    fn pending_removal_never_highlights_a_replacement_record() {
        let mut panel = narrow_worktree();
        let (reply, mut ticket) = WorktreeOperationTicket::operation_channel();
        assert!(reply.accept());
        ticket.try_update().unwrap();
        panel.pending_operation = Some(PendingOperation {
            operation: WorktreeOperation::Remove("123456789abc".into()),
            ticket,
        });
        let before = rendered_lines(&mut panel, 8, 31);
        assert!(before
            .iter()
            .any(|line| line.text.contains("feature") && line.style.starts_with('x')));
        panel.refresh(vec![WorktreeSession {
            session_id: "replaced123".into(),
            name: "unrelated".into(),
            state: WorktreeState::Ready,
            ..Default::default()
        }]);
        let pending = rendered_lines(&mut panel, 8, 31);
        assert!(pending
            .iter()
            .any(|line| line.text.contains("Removing worktree")));
        assert!(pending.iter().all(|line| !line.text.contains("unrelated")));
        panel.pending_operation = None;
        let settled = rendered_lines(&mut panel, 8, 31);
        assert!(settled
            .iter()
            .any(|line| line.text.contains("unrelated") && line.style.starts_with('x')));
    }

    #[test]
    fn narrow_branch_entry_keeps_the_edit_tail_and_prompt_keys_visible() {
        let mut panel = narrow_worktree();
        panel.key(&key(BareKey::Char('n')));
        for ch in "very-long-branch-suffix-for-a-checkout".chars() {
            panel.key(&key(BareKey::Char(ch)));
        }
        panel.key(&key(BareKey::Backspace));
        let lines = rendered_lines(&mut panel, 8, 31);
        for required in [
            "feature",
            "New worktree branch",
            "checkou_",
            "<Enter>",
            "<Esc>",
        ] {
            assert!(
                lines.iter().any(|line| line.text.contains(required)),
                "missing {required}"
            );
        }
        assert!(
            matches!(panel.key(&key(BareKey::Enter)), Some(Action::Create(branch)) if branch.ends_with("checkou"))
        );
        panel.key(&key(BareKey::Esc));
        assert!(panel.open && panel.branch.is_none());
    }

    #[test]
    fn narrow_pending_checkout_keeps_selection_status_and_escape_visible() {
        use tessera_tile::native::WorktreeCreationTicket;

        let mut panel = narrow_worktree();
        let (reply, ticket) = WorktreeCreationTicket::channel();
        panel.pending_checkout = Some(ticket);
        let waiting = rendered_lines(&mut panel, 8, 31);
        assert!(waiting
            .iter()
            .any(|line| line.text.contains("Waiting for the session")));
        assert!(reply.accept());
        panel
            .pending_checkout
            .as_mut()
            .unwrap()
            .try_update()
            .unwrap();
        let creating = rendered_lines(&mut panel, 8, 31);
        for required in ["feature", "Creating worktree", "<Esc>"] {
            assert!(
                creating.iter().any(|line| line.text.contains(required)),
                "missing {required}"
            );
        }
        assert!(creating.iter().all(|line| !line.text.contains("all keys")));
        panel.key(&key(BareKey::Esc));
        assert!(!panel.open);
    }

    #[test]
    fn narrow_empty_list_uses_the_space_for_guidance_and_reachable_keys() {
        let mut panel = WorktreePanel::default();
        panel.show(vec![]);
        panel.update_shortcuts(&ModeInfo::default());
        let lines = rendered_lines(&mut panel, 8, 31);
        for required in ["no worktree", "<n>", "<Esc>", "<F1>"] {
            assert!(
                lines.iter().any(|line| line.text.contains(required)),
                "missing {required}"
            );
        }
        assert!(lines.iter().all(|line| !line.style.starts_with('x')));
    }

    #[test]
    fn a_modified_key_dismisses_worktree_help_without_leaving_worktrees() {
        let mut panel = WorktreePanel::default();
        panel.show(vec![]);
        panel.update_shortcuts(&ModeInfo::default());
        panel.key(&key(BareKey::F(1)));
        assert_eq!(panel.help_scroll, Some(0));

        panel.key(&key(MANAGER_KEY).with_ctrl_modifier());

        assert!(panel.open);
        assert_eq!(panel.help_scroll, None);
    }

    #[test]
    fn hides_worktree_help_hint_if_every_function_key_is_bound() {
        let mut panel = WorktreePanel::default();
        let bindings = (1..=12)
            .map(|number| (key(BareKey::F(number)), vec![actions::Action::NoOp]))
            .collect();
        let mode = ModeInfo {
            mode: InputMode::Normal,
            keybinds: vec![(InputMode::Normal, bindings)],
            ..Default::default()
        };
        panel.update_shortcuts(&mode);
        assert!(panel.help_key.is_none());
        let host = crate::test_host::bind();
        panel.render(12, 70);
        let (_, output) = host.finish();
        let output = String::from_utf8(output).unwrap();
        assert!(!output.contains("all keys"));
    }

    #[test]
    fn the_selected_worktree_stays_visible_in_a_short_navigator() {
        let mut panel = WorktreePanel::default();
        panel.show(vec![WorktreeSession {
            session_id: "child123".into(),
            name: "feature".into(),
            state: WorktreeState::Ready,
            ..Default::default()
        }]);
        let lines = rendered_lines(&mut panel, 8, 31);
        assert!(lines
            .iter()
            .any(|line| line.text == "> feature [ready]" && line.style.starts_with('x')));
    }

    #[test]
    fn unavailable_checkout_shows_the_problem_and_can_retry_opening() {
        let mut panel = WorktreePanel::default();
        panel.show(vec![WorktreeSession {
            session_id: "child123".into(),
            name: "feature".into(),
            state: WorktreeState::Ready,
            checkout_problem: Some("Restore the checkout's permissions.".into()),
            ..Default::default()
        }]);

        let lines = rendered_lines(&mut panel, 24, 75);
        assert!(lines
            .iter()
            .any(|line| line.text == "> feature [unavailable]" && line.style.starts_with('x')));
        assert!(lines
            .iter()
            .any(|line| line.text == "Unavailable: Restore the checkout's permissions."));
        assert!(matches!(
            panel.key(&key(BareKey::Enter)),
            Some(Action::Open(id)) if id == "child123"
        ));
    }

    #[test]
    fn removal_controls_remain_visible_in_a_short_navigator() {
        let mut panel = WorktreePanel::default();
        panel.update_shortcuts(&ModeInfo::default());
        panel.show(vec![WorktreeSession {
            session_id: "child123".into(),
            name: "long worktree name for a feature under development".into(),
            branch: "long branch name".into(),
            path: "/long/project/path/to/a/checkout".into(),
            state: WorktreeState::Ready,
            ..Default::default()
        }]);
        panel.key(&key(BareKey::Delete));
        let lines = rendered_lines(&mut panel, 8, 31);
        assert!(lines
            .iter()
            .any(|line| line.text.contains("<y> remove") && !line.style.is_empty()));
        assert!(lines
            .iter()
            .any(|line| line.text.contains("<n>/<Esc> cancel") && !line.style.is_empty()));
    }

    #[test]
    fn narrow_list_highlights_only_the_row_chosen_with_arrows() {
        let mut panel = WorktreePanel::default();
        panel.show(
            vec!["alpha", "bravo", "charlie"]
                .into_iter()
                .map(|name| WorktreeSession {
                    session_id: name.into(),
                    name: name.into(),
                    state: WorktreeState::Ready,
                    ..Default::default()
                })
                .collect(),
        );
        panel.update_shortcuts(&ModeInfo::default());
        for (direction, selected) in [
            (BareKey::Down, "bravo"),
            (BareKey::Down, "charlie"),
            (BareKey::Up, "bravo"),
        ] {
            panel.key(&key(direction));
            let lines = rendered_lines(&mut panel, 8, 31);
            let selected_lines: Vec<_> = lines
                .iter()
                .filter(|line| line.style.starts_with('x'))
                .collect();
            assert_eq!(selected_lines.len(), 1);
            assert!(selected_lines[0].text.contains(selected));
            assert!(lines
                .iter()
                .any(|line| !line.style.starts_with('x') && line.text.contains("[ready]")));
            assert!(
                matches!(panel.key(&key(BareKey::Enter)), Some(Action::Open(id)) if id == selected)
            );
        }
    }
    #[test]
    fn opening_a_materializing_worktree_allows_for_an_active_checkout() {
        let mut panel = WorktreePanel::default();
        panel.show(vec![WorktreeSession {
            state: WorktreeState::Materializing,
            ..Default::default()
        }]);
        assert!(panel.key(&key(BareKey::Enter)).is_none());
        assert!(panel.error.unwrap().contains("may still be running"));
    }

    #[test]
    fn open_and_cleanup_require_ready_custody_and_deliberate_plain_confirmation() {
        let mut panel = WorktreePanel::default();
        panel.show(vec![
            WorktreeSession {
                session_id: "child123".into(),
                state: WorktreeState::Ready,
                ..Default::default()
            },
            WorktreeSession {
                session_id: "child456".into(),
                state: WorktreeState::Ready,
                ..Default::default()
            },
        ]);
        panel.key(&key(BareKey::Down));
        assert!(matches!(panel.key(&key(BareKey::Enter)),Some(Action::Open(id)) if id=="child456"));
        panel.key(&key(BareKey::Up));
        assert!(matches!(panel.key(&key(BareKey::Enter)),Some(Action::Open(id)) if id=="child123"));
        assert!(panel
            .key(&key(BareKey::Delete).with_shift_modifier())
            .is_none());
        assert!(panel.remove.is_none());
        panel.key(&key(BareKey::Delete));
        panel.key(&key(BareKey::Char('n')));
        assert!(panel.remove.is_none());
        panel.key(&key(BareKey::Delete));
        assert!(
            matches!(panel.key(&key(BareKey::Char('y'))),Some(Action::Remove(id)) if id=="child123")
        );
        panel.records[0].state = WorktreeState::Planned;
        assert!(panel.key(&key(BareKey::Enter)).is_none());
        assert!(panel.error.unwrap().contains("interrupted"));
    }
}
