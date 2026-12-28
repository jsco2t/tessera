//! Worktree controls inside the session navigator, including interrupted creations.
use zellij_tile::prelude::*;

#[derive(Default)]
pub struct WorktreePanel {
    pub open: bool,
    pub records: Vec<WorktreeSession>,
    selected: usize,
    branch: Option<String>,
    remove: Option<String>,
    pub error: Option<String>,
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
    pub fn key(&mut self, key: &KeyWithModifier) -> Option<Action> {
        self.selected = self.selected.min(self.records.len().saturating_sub(1));
        if !key.has_no_modifiers() {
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
                BareKey::Esc => self.open=false,
                BareKey::Char('n') => { self.branch=Some(String::new()); self.error=None; },
                BareKey::Up => self.selected=self.selected.saturating_sub(1),
                BareKey::Down => self.selected=(self.selected+1).min(self.records.len().saturating_sub(1)),
                BareKey::Enter => match self.records.get(self.selected) {
                    Some(record) if record.state=="ready" => return Some(Action::Open(record.session_id.clone())),
                    Some(_) => self.error=Some("Creation was interrupted. Inspect the recorded path, then use Delete to clean up before creating another worktree.".into()),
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
    pub fn created(&mut self) {
        self.branch = None;
        self.open = false;
    }
    fn empty_message() -> &'static str {
        "This session has no worktree. Start a Tessera session in a Git repository, then press n here to create a worktree."
    }
    pub fn render(&self, rows: usize, cols: usize) {
        for y in 0..rows {
            print_text_with_coordinates(Text::from(" ".repeat(cols)), 0, y, Some(cols), None);
        }
        let mut lines = vec!["Git worktrees".to_owned()];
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
        }
        lines.extend([
            "n: new branch   Enter: open   Delete: remove stopped worktree   Esc: back".into(),
            String::new(),
        ]);
        if let Some(branch) = &self.branch {
            lines.push(format!("New worktree branch: {branch}_"));
            lines.push(
                "Creates a new tessera/<identity>/<branch> branch from this session's HEAD.".into(),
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
                r.state
            ));
            lines.push(format!(
                "  branch: {} | parent: {}",
                r.branch, r.parent_name
            ));
            lines.push(format!("  path: {}", r.path.display()));
        }
        let width = cols.saturating_sub(4).max(1);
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
    fn open_and_cleanup_require_ready_custody_and_deliberate_plain_confirmation() {
        let mut panel = WorktreePanel::default();
        panel.show(vec![WorktreeSession {
            session_id: "child123".into(),
            state: "ready".into(),
            ..Default::default()
        }]);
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
