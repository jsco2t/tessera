use super::action_types::ActionType;
use std::collections::HashSet;
use tessera_tile::prelude::actions::Action;
use tessera_tile::prelude::*;

pub(super) struct TooltipEntry {
    pub keys: String,
    pub description: String,
}

pub struct KeybindProcessor;

impl KeybindProcessor {
    pub fn find_predetermined_actions<F>(
        mode_info: &ModeInfo,
        mode: InputMode,
        predicates: Vec<F>,
    ) -> Vec<TooltipEntry>
    where
        F: Fn(&Action) -> bool,
    {
        let mut result = Vec::new();
        let keybinds = mode_info.get_keybinds_for_mode(mode);
        let mut processed_action_types = HashSet::new();

        for predicate in predicates {
            for (_key, actions) in &keybinds {
                if let Some(first_action) = actions.first() {
                    if predicate(first_action) {
                        let action_type = ActionType::from_action(first_action);

                        if processed_action_types.contains(&action_type) {
                            break;
                        }

                        let mut matching_keys = Vec::new();

                        for (inner_key, inner_actions) in &keybinds {
                            if let Some(inner_first_action) = inner_actions.first() {
                                if ActionType::from_action(inner_first_action) == action_type {
                                    matching_keys.push(inner_key.to_string());
                                }
                            }
                        }

                        if !matching_keys.is_empty() {
                            let description = action_type.description();
                            let should_add_brackets_to_keys = mode != InputMode::Normal;

                            let is_switching_to_locked = matches!(
                                first_action,
                                Action::SwitchToMode {
                                    input_mode: InputMode::Locked
                                }
                            );

                            let keys = Self::group_keys(
                                &matching_keys,
                                should_add_brackets_to_keys,
                                is_switching_to_locked,
                            );
                            result.push(TooltipEntry { keys, description });
                            processed_action_types.insert(action_type);
                        }

                        break;
                    }
                }
            }
        }

        result
    }

    fn group_keys(
        keys: &[String],
        should_add_brackets_to_keys: bool,
        is_switching_to_locked: bool,
    ) -> String {
        if keys.is_empty() {
            return String::new();
        }

        let filtered_keys: Vec<String> = if is_switching_to_locked {
            let non_esc_enter_keys: Vec<String> = keys
                .iter()
                .filter(|key| !matches!(key.as_str(), "ESC" | "ENTER"))
                .cloned()
                .collect();

            if non_esc_enter_keys.is_empty() {
                keys.to_vec()
            } else {
                non_esc_enter_keys
            }
        } else {
            keys.to_vec()
        };

        let bracketed = |text: &str| -> String {
            if should_add_brackets_to_keys {
                format!("<{}>", text)
            } else {
                text.to_owned()
            }
        };

        if filtered_keys.len() == 1 {
            return bracketed(&filtered_keys[0]);
        }

        let mut arrow_keys: Vec<&str> = Vec::new();
        let mut hjkl_lower: Vec<&str> = Vec::new();
        let mut hjkl_upper: Vec<&str> = Vec::new();
        let mut square_bracket_keys: Vec<&str> = Vec::new();
        let mut plus_minus_keys: Vec<&str> = Vec::new();
        let mut pgup_pgdown: Vec<&str> = Vec::new();
        let mut other_keys: Vec<String> = Vec::new();

        for key in &filtered_keys {
            match key.as_str() {
                "Left" | "←" => arrow_keys.push("←"),
                "Down" | "↓" => arrow_keys.push("↓"),
                "Up" | "↑" => arrow_keys.push("↑"),
                "Right" | "→" => arrow_keys.push("→"),
                "h" => hjkl_lower.push("h"),
                "j" => hjkl_lower.push("j"),
                "k" => hjkl_lower.push("k"),
                "l" => hjkl_lower.push("l"),
                "H" => hjkl_upper.push("H"),
                "J" => hjkl_upper.push("J"),
                "K" => hjkl_upper.push("K"),
                "L" => hjkl_upper.push("L"),
                "[" => square_bracket_keys.push("["),
                "]" => square_bracket_keys.push("]"),
                "+" => plus_minus_keys.push("+"),
                "-" => plus_minus_keys.push("-"),
                "=" => plus_minus_keys.push("="),
                "PgUp" => pgup_pgdown.push("PgUp"),
                "PgDn" => pgup_pgdown.push("PgDn"),
                _ => other_keys.push(bracketed(key)),
            }
        }

        let mut groups = Vec::new();
        let mut add_group = |keys: Vec<&str>, order: &[&str], separator: &str| {
            let ordered: Vec<_> = order
                .iter()
                .copied()
                .filter(|key| keys.contains(key))
                .collect();
            if !ordered.is_empty() {
                groups.push(bracketed(&ordered.join(separator)));
            }
        };
        add_group(hjkl_lower, &["h", "j", "k", "l"], "");
        add_group(hjkl_upper, &["H", "J", "K", "L"], "");
        add_group(arrow_keys, &["←", "↓", "↑", "→"], "");
        add_group(square_bracket_keys, &["[", "]"], "");
        let plus_minus_order = if plus_minus_keys.contains(&"+") {
            ["+", "-"]
        } else {
            ["-", "="]
        };
        add_group(plus_minus_keys, &plus_minus_order, "");
        add_group(pgup_pgdown, &["PgUp", "PgDn"], "|");
        groups.extend(other_keys);
        groups.join("/")
    }

    pub fn get_tooltip_entries(mode_info: &ModeInfo, mode: InputMode) -> Vec<TooltipEntry> {
        match mode {
            InputMode::Locked => {
                let ordered_predicates = vec![|action: &Action| {
                    matches!(
                        action,
                        Action::SwitchToMode {
                            input_mode: InputMode::Normal
                        }
                    )
                }];
                Self::find_predetermined_actions(mode_info, mode, ordered_predicates)
            },
            InputMode::Normal => {
                let ordered_predicates = vec![
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SwitchToMode {
                                input_mode: InputMode::Locked
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SwitchToMode {
                                input_mode: InputMode::Pane
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SwitchToMode {
                                input_mode: InputMode::Tab
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SwitchToMode {
                                input_mode: InputMode::Resize
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SwitchToMode {
                                input_mode: InputMode::Move
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SwitchToMode {
                                input_mode: InputMode::Scroll
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SwitchToMode {
                                input_mode: InputMode::Session
                            }
                        )
                    },
                    |action: &Action| matches!(action, Action::Quit),
                ];
                Self::find_predetermined_actions(mode_info, mode, ordered_predicates)
            },
            InputMode::Pane => {
                let ordered_predicates = vec![
                    |action: &Action| {
                        matches!(
                            action,
                            Action::NewPane {
                                direction: None,
                                pane_name: None,
                                start_suppressed: false
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::MoveFocus {
                                direction: Direction::Left
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::MoveFocus {
                                direction: Direction::Down
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::MoveFocus {
                                direction: Direction::Up
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::MoveFocus {
                                direction: Direction::Right
                            }
                        )
                    },
                    |action: &Action| matches!(action, Action::CloseFocus),
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SwitchToMode {
                                input_mode: InputMode::RenamePane
                            }
                        )
                    },
                    |action: &Action| matches!(action, Action::ToggleFocusFullscreen),
                    |action: &Action| matches!(action, Action::ToggleFloatingPanes),
                    |action: &Action| matches!(action, Action::TogglePaneEmbedOrFloating),
                    |action: &Action| matches!(action, Action::ToggleBars { .. }),
                    |action: &Action| {
                        matches!(
                            action,
                            Action::NewStackedPane {
                                command: None,
                                pane_name: None,
                                near_current_pane: false,
                                ..
                            }
                        )
                    },
                    |action: &Action| matches!(action, Action::ToggleStackListOrientation),
                    |action: &Action| {
                        matches!(
                            action,
                            Action::NewPane {
                                direction: Some(Direction::Right),
                                pane_name: None,
                                start_suppressed: false
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::NewPane {
                                direction: Some(Direction::Down),
                                pane_name: None,
                                start_suppressed: false
                            }
                        )
                    },
                ];
                Self::find_predetermined_actions(mode_info, mode, ordered_predicates)
            },
            InputMode::Tab => {
                let ordered_predicates = vec![
                    |action: &Action| matches!(action, Action::GoToPreviousTab),
                    |action: &Action| matches!(action, Action::GoToNextTab),
                    |action: &Action| {
                        matches!(
                            action,
                            Action::NewTab {
                                tiled_layout: None,
                                floating_layouts: _,
                                swap_tiled_layouts: None,
                                swap_floating_layouts: None,
                                tab_name: None,
                                should_change_focus_to_new_tab: true,
                                cwd: None,
                                initial_panes: _,
                                first_pane_unblock_condition: _,
                            }
                        )
                    },
                    |action: &Action| matches!(action, Action::CloseTab),
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SwitchToMode {
                                input_mode: InputMode::RenameTab
                            }
                        )
                    },
                    |action: &Action| matches!(action, Action::TabNameInput { .. }),
                    |action: &Action| matches!(action, Action::ToggleActiveSyncTab),
                    |action: &Action| matches!(action, Action::BreakPane),
                    |action: &Action| matches!(action, Action::BreakPaneLeft),
                    |action: &Action| matches!(action, Action::BreakPaneRight),
                    |action: &Action| matches!(action, Action::ToggleTab),
                ];
                Self::find_predetermined_actions(mode_info, mode, ordered_predicates)
            },
            InputMode::Resize => {
                let ordered_predicates = vec![
                    |action: &Action| {
                        matches!(
                            action,
                            Action::Resize {
                                resize: Resize::Increase,
                                direction: None
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::Resize {
                                resize: Resize::Decrease,
                                direction: None
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::Resize {
                                resize: Resize::Increase,
                                direction: Some(Direction::Left)
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::Resize {
                                resize: Resize::Increase,
                                direction: Some(Direction::Down)
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::Resize {
                                resize: Resize::Increase,
                                direction: Some(Direction::Up)
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::Resize {
                                resize: Resize::Increase,
                                direction: Some(Direction::Right)
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::Resize {
                                resize: Resize::Decrease,
                                direction: Some(Direction::Left)
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::Resize {
                                resize: Resize::Decrease,
                                direction: Some(Direction::Down)
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::Resize {
                                resize: Resize::Decrease,
                                direction: Some(Direction::Up)
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::Resize {
                                resize: Resize::Decrease,
                                direction: Some(Direction::Right)
                            }
                        )
                    },
                ];
                Self::find_predetermined_actions(mode_info, mode, ordered_predicates)
            },
            InputMode::Move => {
                let ordered_predicates = vec![
                    |action: &Action| {
                        matches!(
                            action,
                            Action::MovePane {
                                direction: Some(Direction::Left)
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::MovePane {
                                direction: Some(Direction::Down)
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::MovePane {
                                direction: Some(Direction::Up)
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::MovePane {
                                direction: Some(Direction::Right)
                            }
                        )
                    },
                ];
                Self::find_predetermined_actions(mode_info, mode, ordered_predicates)
            },
            InputMode::Scroll => {
                let ordered_predicates = vec![
                    |action: &Action| matches!(action, Action::ScrollDown),
                    |action: &Action| matches!(action, Action::ScrollUp),
                    |action: &Action| matches!(action, Action::HalfPageScrollDown),
                    |action: &Action| matches!(action, Action::HalfPageScrollUp),
                    |action: &Action| matches!(action, Action::PageScrollDown),
                    |action: &Action| matches!(action, Action::PageScrollUp),
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SwitchToMode {
                                input_mode: InputMode::EnterSearch
                            }
                        )
                    },
                    |action: &Action| matches!(action, Action::EditScrollback { .. }),
                ];
                Self::find_predetermined_actions(mode_info, mode, ordered_predicates)
            },
            InputMode::Search => {
                let ordered_predicates = vec![
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SwitchToMode {
                                input_mode: InputMode::EnterSearch
                            }
                        )
                    },
                    |action: &Action| matches!(action, Action::SearchInput { .. }),
                    |action: &Action| matches!(action, Action::ScrollDown),
                    |action: &Action| matches!(action, Action::ScrollUp),
                    |action: &Action| matches!(action, Action::PageScrollDown),
                    |action: &Action| matches!(action, Action::PageScrollUp),
                    |action: &Action| matches!(action, Action::HalfPageScrollDown),
                    |action: &Action| matches!(action, Action::HalfPageScrollUp),
                    |action: &Action| {
                        matches!(
                            action,
                            Action::Search {
                                direction: actions::SearchDirection::Down
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::Search {
                                direction: actions::SearchDirection::Up
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SearchToggleOption {
                                option: actions::SearchOption::CaseSensitivity
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SearchToggleOption {
                                option: actions::SearchOption::Wrap
                            }
                        )
                    },
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SearchToggleOption {
                                option: actions::SearchOption::WholeWord
                            }
                        )
                    },
                ];
                Self::find_predetermined_actions(mode_info, mode, ordered_predicates)
            },
            InputMode::Session => {
                let ordered_predicates = vec![
                    |action: &Action| matches!(action, Action::ToggleSessionCard),
                    |action: &Action| matches!(action, Action::Detach),
                    |action: &Action| {
                        matches!(
                            action,
                            Action::SwitchToMode {
                                input_mode: InputMode::RenameSession
                            }
                        )
                    },
                    |action: &Action| action.launches_plugin("session-manager"),
                    |action: &Action| action.launches_plugin("plugin-manager"),
                    |action: &Action| action.launches_plugin("configuration"),
                    |action: &Action| action.launches_plugin("tessera:about"),
                ];
                Self::find_predetermined_actions(mode_info, mode, ordered_predicates)
            },
            InputMode::Tmux => {
                use crate::contextual_help::model::{discover, key_label};
                const MAX_COMMAND_HINTS: usize = 8;
                discover(&mode_info.get_keybinds_for_mode(mode), false)
                    .into_iter()
                    .take(MAX_COMMAND_HINTS)
                    .map(|entry| TooltipEntry {
                        keys: entry
                            .keys
                            .iter()
                            .map(key_label)
                            .collect::<Vec<_>>()
                            .join("/"),
                        description: entry.label,
                    })
                    .collect()
            },
            InputMode::EnterSearch
            | InputMode::RenameTab
            | InputMode::RenamePane
            | InputMode::RenameSession
            | InputMode::Prompt => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn related_keys_use_their_display_order_and_separators() {
        for (keys, brackets, lock, expected) in [
            (
                &["Right", "Left", "Up", "Down", "h"][..],
                true,
                false,
                "<h>/<←↓↑→>",
            ),
            (&["=", "-", "+"][..], true, false, "<+->"),
            (&["Ctrl g", "ESC"][..], false, true, "Ctrl g"),
            (&["PgDn", "PgUp", "x"][..], true, false, "<PgUp|PgDn>/<x>"),
        ] {
            let keys: Vec<_> = keys.iter().map(|key| (*key).to_owned()).collect();
            assert_eq!(
                KeybindProcessor::group_keys(&keys, brackets, lock),
                expected
            );
        }
    }
}
