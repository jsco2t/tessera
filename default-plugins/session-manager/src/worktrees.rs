//! Worktree controls inside the session navigator, including interrupted creations.
use tessera_tile::prelude::*;

use crate::help::{self, hint, Hint};

const MANAGER_KEY: BareKey = BareKey::Char('g');

#[derive(Default)]
pub struct WorktreePanel {
    pub open: bool,
    pub direct_entry: bool,
    pub records: Vec<WorktreeSession>,
    selected: usize,
    branch: Option<String>,
    remove: Option<String>,
    mode: InputMode,
    base_mode: Option<InputMode>,
    resolved_keybinds: Option<KeybindsVec>,
    manager_key: Option<KeyWithModifier>,
    help_key: Option<BareKey>,
    help_scroll: Option<usize>,
    pub error: Option<String>,
    pub pending_checkout: Option<tessera_tile::native::WorktreeCreationTicket>,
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
        self.error = None;
    }
    pub fn update_shortcuts(&mut self, mode: &ModeInfo) {
        self.mode = mode.mode;
        self.base_mode = mode.base_mode;
        let bindings = self.resolved_keybinds.as_ref().unwrap_or(&mode.keybinds);
        (self.manager_key, self.help_key) =
            Self::available_shortcuts(self.mode, self.base_mode, bindings);
    }

    pub fn update_resolved_keybinds(&mut self, bindings: KeybindsVec) {
        (self.manager_key, self.help_key) =
            Self::available_shortcuts(self.mode, self.base_mode, &bindings);
        self.resolved_keybinds = Some(bindings);
    }

    fn available_shortcuts(
        mode: InputMode,
        base_mode: Option<InputMode>,
        keybinds: &KeybindsVec,
    ) -> (Option<KeyWithModifier>, Option<BareKey>) {
        // A floating plugin receives unbound keys in the base mode. A
        // configured binding takes priority over the panel shortcut.
        if mode != base_mode.unwrap_or(InputMode::Normal) && mode != InputMode::Locked {
            return (None, None);
        }
        let bindings = keybinds.iter().find(|(input_mode, _)| *input_mode == mode);
        let manager_key = [
            KeyWithModifier::new(MANAGER_KEY).with_ctrl_modifier(),
            KeyWithModifier::new(MANAGER_KEY).with_alt_modifier(),
        ]
        .into_iter()
        .find(|candidate| {
            !bindings.is_some_and(|(_, bindings)| bindings.iter().any(|(key, _)| key == candidate))
        });
        let help_key = (1..=12).map(BareKey::F).find(|candidate| {
            !bindings.is_some_and(|(_, bindings)| {
                bindings
                    .iter()
                    .any(|(key, _)| key.is_key_without_modifier(*candidate))
            })
        });
        (manager_key, help_key)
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
        if self.pending_checkout.is_some() {
            if key.is_key_without_modifier(BareKey::Esc) {
                self.close();
            }
            return None;
        }
        self.selected = self.selected.min(self.records.len().saturating_sub(1));
        let plain = key.has_no_modifiers();
        if let Some(scroll) = self.help_scroll {
            self.help_scroll = match key.bare_key {
                BareKey::Up if plain => Some(scroll.saturating_sub(1)),
                BareKey::Down if plain => Some(scroll.saturating_add(1)),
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
                    Some(record) if record.state=="ready" => return Some(Action::Open(record.session_id.clone())),
                    Some(_) => self.error=Some("The checkout may still be running. If it was interrupted, inspect the recorded path before using Delete to clean up.".into()),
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
        self.branch = None;
        self.open = false;
    }
    fn empty_message() -> &'static str {
        "This session has no worktree. Start a Tessera session in a Git repository, then press n here to create a worktree."
    }
    fn shortcuts(&self) -> Vec<Hint> {
        if self.remove.is_some() {
            return vec![
                hint("<y>", "remove worktree"),
                hint("<n>/<Esc>", "cancel removal"),
            ];
        }
        if let Some(branch) = &self.branch {
            let mut shortcuts = vec![hint("<type>", "enter branch suffix")];
            if !branch.is_empty() {
                shortcuts.push(hint("<Backspace>", "erase a character"));
                shortcuts.push(hint("<Enter>", "create worktree"));
            }
            shortcuts.push(hint("<Esc>", "cancel branch entry"));
            return shortcuts;
        }
        let mut shortcuts = vec![hint("<n>", "new worktree branch")];
        let selected = self.selected.min(self.records.len().saturating_sub(1));
        if let Some(record) = self.records.get(selected) {
            shortcuts.push(hint("<Up>/<Down>", "select a worktree"));
            if record.state == "ready" {
                let action = if record.checkout_problem.is_some() {
                    "retry opening worktree"
                } else {
                    "open selected worktree"
                };
                shortcuts.push(hint("<Enter>", action));
            }
            shortcuts.push(hint("<Delete>", "request removal"));
        }
        shortcuts.push(self.back_hint());
        shortcuts
    }
    fn back_hint(&self) -> Hint {
        let label = if self.direct_entry {
            "close worktrees"
        } else {
            "back to Session Manager"
        };
        hint("<Esc>", label)
    }
    pub fn render(&mut self, rows: usize, cols: usize) {
        for y in 0..rows {
            print_text_with_coordinates(Text::from(" ".repeat(cols)), 0, y, Some(cols), None);
        }
        if let Some(mut scroll) = self.help_scroll {
            help::render_all_keys(
                "Git worktree keys",
                &self.shortcuts(),
                rows,
                cols,
                &mut scroll,
            );
            self.help_scroll = Some(scroll);
            return;
        }
        let width = cols.saturating_sub(4).max(1);
        let mut lines = vec![match (self.pending_checkout.is_some(), self.help_key) {
            (false, Some(key)) => format!("Git worktrees   <{key}> all keys"),
            _ => "Git worktrees".to_owned(),
        }];
        if let Some(ticket) = &self.pending_checkout {
            let status = if ticket.is_accepted() {
                "Creating worktree…"
            } else {
                "Waiting for the session to accept the checkout…"
            };
            lines.push(status.to_owned());
            lines.extend(help::hint_lines(&[self.back_hint()], width, 2));
            lines.push("Accepted checkouts continue in the background.".into());
            let lines = lines.iter().flat_map(|line| super::wrap_words(line, width));
            for (row, line) in lines.take(rows).enumerate() {
                print_text_with_coordinates(Text::from(line), 2, row, Some(width), None);
            }
            return;
        }
        if let Some(record) = self
            .remove
            .as_ref()
            .and_then(|id| self.records.iter().find(|record| &record.session_id == id))
        {
            lines.push("y: remove n: cancel".into());
            lines.push(format!(
                "Remove {} and its owned branch, checkout and session data?",
                record.name
            ));
            lines.push(
                "Stop it in Sessions first. Dirty files or new commits prevent removal.".into(),
            );
        }
        if let Some(error) = &self.error {
            lines.push(format!("Error: {error}"));
        } else if let Some(problem) = self
            .records
            .get(self.selected)
            .and_then(|record| record.checkout_problem.as_deref())
        {
            lines.push(format!("Unavailable: {problem}"));
        }
        if self.remove.is_none() && self.branch.is_none() {
            lines.extend(help::hint_lines(&self.shortcuts(), width, 2));
        }
        lines.push(String::new());
        if let Some(branch) = &self.branch {
            lines.push(format!("New worktree branch: {branch}_"));
            lines.push(
                "Press Enter to create the branch from this session's HEAD and open its session."
                    .into(),
            );
        }
        if self.records.is_empty() {
            lines.push(Self::empty_message().into());
        }
        let capacity = rows.saturating_sub(12).max(3) / 3;
        let start = self.selected.saturating_sub(capacity.saturating_sub(1));
        for (i, r) in self.records.iter().enumerate().skip(start).take(capacity) {
            lines.push(format!(
                "{} {} [{}]",
                if i == self.selected { ">" } else { " " },
                r.name,
                if r.checkout_problem.is_some() {
                    "unavailable"
                } else {
                    r.state.as_str()
                }
            ));
            lines.push(format!(
                "  branch: {} | parent: {}",
                r.branch, r.parent_name
            ));
            lines.push(format!("  path: {}", r.path.display()));
        }
        if self.remove.is_none() && self.branch.is_none() && !self.records.is_empty() {
            lines.push(String::new());
            lines.push("Open Sessions from the parent or another related session.".into());
            lines.push("Select the worktree session and press Delete, then y to stop it.".into());
            lines.push("Back here, Delete then y removes the stopped worktree from disk.".into());
        }
        let mut y = 1;
        for line in lines {
            for wrapped in crate::wrap_words(&sanitize_display_text(&line), width) {
                if y >= rows {
                    return;
                }
                print_text_with_coordinates(
                    Text::from(crate::panel::truncate_plain(&wrapped, width)),
                    2.min(cols.saturating_sub(1)),
                    y,
                    Some(width),
                    None,
                );
                y += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(bare: BareKey) -> KeyWithModifier {
        KeyWithModifier::new(bare)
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
            state: "ready".into(),
            ..Default::default()
        }]);
        let host = crate::test_host::bind();
        panel.render(8, 31);
        let (_, output) = host.finish();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains(&Text::from("> feature [ready]").serialize()));
    }

    #[test]
    fn unavailable_checkout_shows_the_problem_and_can_retry_opening() {
        let mut panel = WorktreePanel::default();
        panel.show(vec![WorktreeSession {
            session_id: "child123".into(),
            name: "feature".into(),
            state: "ready".into(),
            checkout_problem: Some("Restore the checkout's permissions.".into()),
            ..Default::default()
        }]);

        let host = crate::test_host::bind();
        panel.render(24, 75);
        let (_, output) = host.finish();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains(&Text::from("> feature [unavailable]").serialize()));
        assert!(output
            .contains(&Text::from("Unavailable: Restore the checkout's permissions.").serialize()));
        assert!(matches!(
            panel.key(&key(BareKey::Enter)),
            Some(Action::Open(id)) if id == "child123"
        ));
    }

    #[test]
    fn removal_controls_remain_visible_in_a_short_navigator() {
        let mut panel = WorktreePanel::default();
        panel.show(vec![WorktreeSession {
            session_id: "child123".into(),
            name: "long worktree name for a feature under development".into(),
            branch: "long branch name".into(),
            path: "/long/project/path/to/a/checkout".into(),
            state: "ready".into(),
            ..Default::default()
        }]);
        panel.key(&key(BareKey::Delete));
        let host = crate::test_host::bind();
        panel.render(8, 31);
        let (_, output) = host.finish();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains(&Text::from("y: remove n: cancel").serialize()));
    }
    #[test]
    fn opening_a_materializing_worktree_allows_for_an_active_checkout() {
        let mut panel = WorktreePanel::default();
        panel.show(vec![WorktreeSession {
            state: "materializing".into(),
            ..Default::default()
        }]);
        assert!(panel.key(&key(BareKey::Enter)).is_none());
        assert!(panel.error.unwrap().contains("may still be running"));
    }

    #[test]
    fn open_and_cleanup_require_ready_custody_and_deliberate_plain_confirmation() {
        let mut panel = WorktreePanel::default();
        panel.show(vec![WorktreeSession {
            session_id: "child123".into(),
            state: "ready".into(),
            ..Default::default()
        }]);
        panel.records.push(WorktreeSession {
            session_id: "child456".into(),
            state: "ready".into(),
            ..Default::default()
        });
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
        panel.records[0].state = "planned".into();
        assert!(panel.key(&key(BareKey::Enter)).is_none());
        assert!(panel.error.unwrap().contains("interrupted"));
    }
}
