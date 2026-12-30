use crate::data::{BareKey, Direction, InputMode, KeyModifier, KeyWithModifier};
use crate::input::actions::Action;

/// Commands delivered directly to the focused sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalShortcut {
    Rename,
    NewTab,
    NewPane,
    Close,
    NewSession,
    OpenSessionManager,
    NewWorktree,
    ShowHelp,
}

impl LocalShortcut {
    pub const ALL: [Self; 8] = [
        Self::Rename,
        Self::NewTab,
        Self::NewPane,
        Self::Close,
        Self::NewSession,
        Self::OpenSessionManager,
        Self::NewWorktree,
        Self::ShowHelp,
    ];

    fn chord(self) -> (BareKey, Option<KeyModifier>) {
        match self {
            Self::Rename => (BareKey::Char('r'), None),
            Self::NewTab => (BareKey::Char('c'), None),
            Self::NewPane => (BareKey::Char('p'), None),
            Self::Close => (BareKey::Char('d'), None),
            Self::NewSession => (BareKey::Char('n'), None),
            Self::OpenSessionManager => (BareKey::Char('o'), None),
            Self::NewWorktree => (BareKey::Char('g'), Some(KeyModifier::Ctrl)),
            Self::ShowHelp => (BareKey::Char(' '), Some(KeyModifier::Shift)),
        }
    }

    pub fn key(self) -> KeyWithModifier {
        let (bare_key, modifier) = self.chord();
        KeyWithModifier {
            bare_key,
            key_modifiers: modifier.into_iter().collect(),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Rename => "Rename selected session, tab or pane",
            Self::NewTab => "Create tab in selected session",
            Self::NewPane => "Create pane in selected tab",
            Self::Close => "Close selected session, tab or pane",
            Self::NewSession => "Create session",
            Self::OpenSessionManager => "Open session manager",
            Self::NewWorktree => "Create Git worktree session",
            Self::ShowHelp => "Show sidebar shortcuts",
        }
    }
}

pub fn local_shortcut(key: &KeyWithModifier) -> Option<LocalShortcut> {
    if key.key_modifiers.len() > 1 {
        return None;
    }
    let modifier = key.key_modifiers.iter().next().copied();
    LocalShortcut::ALL
        .into_iter()
        .find(|shortcut| shortcut.chord() == (key.bare_key, modifier))
}

/// With sidebar focus, this Normal-mode chord goes to the sidebar even when bound.
pub fn overrides_normal_binding(key: &KeyWithModifier) -> bool {
    local_shortcut(key) == Some(LocalShortcut::ShowHelp)
}

pub fn width_toggle_key(configured: Option<&str>) -> KeyWithModifier {
    configured
        .and_then(|key| key.parse::<KeyWithModifier>().ok())
        // Plain Tab selects the next session, including in older layouts.
        .filter(|key| key != &KeyWithModifier::new(BareKey::Tab))
        .unwrap_or_else(|| KeyWithModifier::new(BareKey::Tab).with_shift_modifier())
}

pub fn is_width_toggle(
    mode: InputMode,
    configured: &KeyWithModifier,
    key: &KeyWithModifier,
) -> bool {
    matches!(mode, InputMode::Normal | InputMode::Locked) && configured == key
}

pub fn is_help_paging_key(key: &KeyWithModifier) -> bool {
    matches!(key.bare_key, BareKey::PageDown | BareKey::PageUp)
        && key.has_only_modifiers(&[KeyModifier::Alt])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarNavigation {
    NextSession,
    Activate,
    Previous,
    Next,
    Status,
    Last,
    PageUp,
    PageDown,
    FocusContent,
}

impl SidebarNavigation {
    pub const ALL: [Self; 9] = [
        Self::NextSession,
        Self::Activate,
        Self::Previous,
        Self::Next,
        Self::Status,
        Self::Last,
        Self::PageUp,
        Self::PageDown,
        Self::FocusContent,
    ];

    fn keys(self) -> &'static [BareKey] {
        match self {
            Self::NextSession => &[BareKey::Tab],
            Self::Activate => &[BareKey::Enter],
            Self::Previous => &[BareKey::Up, BareKey::Char('k')],
            Self::Next => &[BareKey::Down, BareKey::Char('j')],
            Self::Status => &[BareKey::Home],
            Self::Last => &[BareKey::End],
            Self::PageUp => &[BareKey::PageUp],
            Self::PageDown => &[BareKey::PageDown],
            Self::FocusContent => &[BareKey::Right, BareKey::Char('l'), BareKey::Esc],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NextSession => "Select next session (wraps)",
            Self::Activate => "Activate selected session, tab or pane",
            Self::Previous => "Select previous sidebar item",
            Self::Next => "Select next sidebar item",
            Self::Status => "Select Status",
            Self::Last => "Select last sidebar item",
            Self::PageUp => "Move selection up a page",
            Self::PageDown => "Move selection down a page",
            Self::FocusContent => "Focus content pane",
        }
    }

    pub fn key_hints(self) -> impl Iterator<Item = (KeyWithModifier, &'static str)> {
        self.keys()
            .iter()
            .map(move |key| (KeyWithModifier::new(*key), self.label()))
    }

    pub fn key_excluding(self, reserved: &KeyWithModifier) -> Option<KeyWithModifier> {
        self.key_hints()
            .map(|(key, _)| key)
            .find(|key| key != reserved)
    }

    /// A compound binding may have effects that a sidebar movement row cannot describe.
    pub fn for_normal_binding(actions: &[Action]) -> Option<Self> {
        match actions {
            [Action::MoveFocus {
                direction: Direction::Up,
            }] => Some(Self::Previous),
            [Action::MoveFocus {
                direction: Direction::Down,
            }] => Some(Self::Next),
            _ => None,
        }
    }

    pub fn for_key(key: &KeyWithModifier) -> Option<Self> {
        if !key.has_no_modifiers() {
            return None;
        }
        Self::ALL
            .into_iter()
            .find(|command| command.keys().contains(&key.bare_key))
    }
}

/// Approve the whole Tmux binding before either running or advertising it.
pub fn tmux_binding_label<'a>(
    key: &KeyWithModifier,
    actions: impl IntoIterator<Item = &'a Action>,
) -> Option<&'static str> {
    if local_shortcut(key) == Some(LocalShortcut::ShowHelp) {
        return None;
    }
    let mut actions = actions.into_iter();
    let first = actions.next()?;
    let second = actions.next();
    if actions.next().is_some() {
        return None;
    }
    match (first, second) {
        (Action::MoveFocus { direction }, None)
        | (
            Action::MoveFocus { direction },
            Some(Action::SwitchToMode {
                input_mode: InputMode::Normal,
            }),
        ) => match direction {
            Direction::Up => Some("Select previous sidebar item"),
            Direction::Down => Some("Select next sidebar item"),
            Direction::Right => Some("Focus content pane"),
            Direction::Left => None,
        },
        (
            Action::SwitchToMode {
                input_mode: InputMode::Normal,
            },
            None,
        ) if key.bare_key == BareKey::Enter => Some("Activate selected sidebar item"),
        (
            Action::SwitchToMode {
                input_mode: InputMode::Normal,
            },
            None,
        ) => Some("Return to Normal mode"),
        (
            Action::KeybindPipe {
                name: Some(name),
                plugin: Some(plugin),
                payload: None,
                args: None,
                plugin_id: None,
                configuration: None,
                launch_new: false,
                skip_cache: false,
                floating: None | Some(false),
                in_place: None | Some(false),
                cwd: None,
                pane_title: None,
            },
            None,
        ) if matches!(plugin.as_str(), "tessera:bars" | "sidebar") => match name.as_str() {
            "contextual_help_toggle" | "toggle_tooltip" => Some("Toggle sidebar help"),
            "contextual_help_next" => Some("Next help page"),
            "contextual_help_previous" => Some("Previous help page"),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::config::Config;

    #[test]
    fn sidebar_accepts_configured_help_paging_bindings_in_tmux_mode() {
        let config = Config::from_kdl(
            r#"keybinds {
                tmux {
                    bind "Ctrl n" { MessagePlugin "tessera:bars" { name "contextual_help_next"; }; }
                    bind "Ctrl p" { MessagePlugin "tessera:bars" { name "contextual_help_previous"; }; }
                }
            }"#,
            None,
        )
        .unwrap();
        for (chord, label) in [
            ("Ctrl n", "Next help page"),
            ("Ctrl p", "Previous help page"),
        ] {
            let key = chord.parse().unwrap();
            let actions = config
                .keybinds
                .get_actions_for_key_in_mode(&InputMode::Tmux, &key)
                .unwrap();
            assert_eq!(tmux_binding_label(&key, actions), Some(label));
        }
    }
}
