use std::collections::BTreeMap;

use tessera_tile::prelude::actions::Action;
use tessera_tile::prelude::*;

use crate::active_component::{ActiveComponent, ClickAction};
use crate::keybindings::Feature;
use crate::pages::{
    feature_page_help, link, missing_binds_note, ComponentLine, Page, PageKind, Shared,
    TextOrCustomRender,
};

pub const FIRST_ONBOARDING_TIP_INDEX: usize = 12;
pub const LAST_ONBOARDING_TIP_INDEX: usize = 15;
pub const STATUS_GUIDE_URL: &str =
    concat!(env!("CARGO_PKG_REPOSITORY"), "/blob/main/docs/sidebar.md");
pub const HOME_MANAGER_NOTE: &str =
    "For Home Manager, update the declarative source of this Tessera config.";

pub fn line(text: &str) -> ComponentLine {
    ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
        Text::from(text),
    ))])
}

pub fn styled(text: Text) -> ComponentLine {
    ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(text))])
}

fn tmux_keys(key: &str) -> String {
    format!("Ctrl+Space, then {key}")
}

fn esc_help() -> Text {
    Text::from("Help: <ESC> - Go back").color_range(1, 6..=10)
}

fn text_piece(text: &str) -> ActiveComponent {
    ActiveComponent::new(TextOrCustomRender::Text(Text::from(text)))
}

fn settings_link_line(prefix: &str, targets: &[(&'static str, &'static str)]) -> ComponentLine {
    let mut components = vec![text_piece(prefix)];
    for (index, (label, page)) in targets.iter().enumerate() {
        if index > 0 {
            components.push(text_piece(" · "));
        }
        let page = *page;
        components.push(link(
            format!("Settings → {}", label),
            ClickAction::new_run(move || open_settings(Some(page))),
        ));
    }
    ComponentLine::new(components)
}

fn try_it_out_line(keys: Option<String>, fallback: &str, action: ClickAction) -> ComponentLine {
    ComponentLine::new(vec![
        text_piece("Try it out: "),
        link(keys.unwrap_or_else(|| fallback.to_owned()), action),
    ])
}

fn open_inbox_action(shared: &Shared) -> ClickAction {
    let keybinding_state = shared.keybinding_state.clone();
    ClickAction::new_run(move || keybinding_state.borrow().open_inbox())
}

fn open_session_manager_action(shared: &Shared) -> ClickAction {
    let keybinding_state = shared.keybinding_state.clone();
    ClickAction::new_run(move || keybinding_state.borrow().open_session_manager())
}

impl Page {
    pub fn new_inbox(shared: &Shared) -> Page {
        let inbox_keys = shared.keybinding_state.borrow().inbox_keys();
        let mut page = Page::new()
            .with_kind(PageKind::Inbox)
            .with_title(Text::from("Status").color_range(0, ..))
            .with_paragraph(vec![
                line(
                    "Tessera now includes a built-in attention system managed in the Status view.",
                ),
                line("Programs and shells can request your attention, and you can follow running"),
                line("programs to find out when they are done or have errored."),
            ])
            .with_paragraph(vec![ComponentLine::new(vec![
                text_piece("Read more about Status in the "),
                link(
                    "sidebar guide",
                    ClickAction::new_open_link(
                        STATUS_GUIDE_URL.to_owned(),
                        shared.link_executable.clone(),
                    ),
                ),
                text_piece("."),
            ])])
            .with_paragraph(vec![try_it_out_line(
                inbox_keys,
                "open Status",
                open_inbox_action(shared),
            )]);
        for feature in [Feature::Inbox, Feature::SessionHistory] {
            if let Some(note) = missing_binds_note(shared, feature) {
                page = page.with_paragraph(note);
                break;
            }
        }
        page.with_paragraph(vec![settings_link_line(
            "Don't want this? ",
            &[("Attention", "attention")],
        )])
        .with_help(Box::new(feature_page_help))
    }

    pub fn new_session_previews(shared: &Shared) -> Page {
        let session_manager_keys = shared.keybinding_state.borrow().session_manager_keys();
        Page::new()
            .with_kind(PageKind::SessionPreviews)
            .with_title(Text::from("Session Previews").color_range(0, ..))
            .with_paragraph(vec![
                ComponentLine::new(vec![
                    text_piece("The "),
                    link("session manager", open_session_manager_action(shared)),
                    text_piece(" now includes session previews, allowing you to"),
                ]),
                line("both view all sessions running on the machine and type into them for quick"),
                line("commands without switching."),
            ])
            .with_paragraph(vec![try_it_out_line(
                session_manager_keys,
                "open the session manager",
                open_session_manager_action(shared),
            )])
            .with_help(Box::new(feature_page_help))
    }

    pub fn new_mouse_control(_shared: &Shared) -> Page {
        Page::new()
            .with_title(
                Text::from("Right-click Menu and Improved Mouse Control").color_range(0, ..),
            )
            .with_paragraph(vec![
                line(
                    "Tessera now includes a configurable right-click menu, allowing quick actions",
                ),
                line(
                    "with a mouse click. The menu is contextual on terminal panes, tabs and stack",
                ),
                line("titles."),
            ])
            .with_paragraph(vec![styled(
                Text::from(
                    "It's now also possible to create a floating pane by Ctrl+dragging the mouse.",
                )
                .color_substring(3, "Ctrl+dragging"),
            )])
            .with_paragraph(vec![settings_link_line(
                "Don't want this? ",
                &[
                    ("Right-click menu", "right_click_menu"),
                    ("Mouse bindings", "mouse_bindings"),
                ],
            )])
            .with_help(Box::new(feature_page_help))
    }

    pub fn new_settings_screen(_shared: &Shared) -> Page {
        Page::new()
            .with_title(Text::from("Settings Screen").color_range(0, ..))
            .with_paragraph(vec![
                line(
                    "Tessera now includes a settings screen to change its behavior and appearance",
                ),
                line("in a straightforward way, without hunting through configuration files."),
                line("Configuration files still work as before, with the settings screen acting"),
                line("as their user interface."),
            ])
            .with_paragraph(vec![ComponentLine::new(vec![
                text_piece("Open it: "),
                link("Settings", ClickAction::new_run(|| open_settings(None))),
            ])])
            .with_help(Box::new(feature_page_help))
    }

    pub fn new_message(title: &str, message_lines: &[String]) -> Page {
        let mut lines = vec![];
        for text in message_lines {
            for wrapped in wrap(text, 76) {
                lines.push(line(&wrapped));
            }
        }
        Page::new()
            .with_title(Text::from(title).color_range(2, ..))
            .with_paragraph(lines)
            .with_help(Box::new(|_hovering_over_link, _menu_item_is_selected| {
                esc_help()
            }))
    }

    pub fn tip_inbox_keys() -> Page {
        tip_page(
            FIRST_ONBOARDING_TIP_INDEX,
            vec![
                styled(
                    Text::from(format!(
                        "Press {} to open Status: everything that needs you, in every",
                        tmux_keys("i")
                    ))
                    .color_substring(3, tmux_keys("i")),
                ),
                line("session. Preview a pane's output, reply to it, or go straight there."),
                styled(
                    Text::from(format!("{} jumps to the next item.", tmux_keys("Alt+a")))
                        .color_substring(3, tmux_keys("Alt+a")),
                ),
            ],
        )
    }

    pub fn tip_pane_controls() -> Page {
        let mute = tmux_keys("u");
        let ignore = tmux_keys("g");
        let watch = tmux_keys("Shift+v");
        tip_page(
            FIRST_ONBOARDING_TIP_INDEX + 1,
            vec![
                line("Too many notifications from one pane?"),
                styled(Text::from(format!("{mute} mutes it.")).color_substring(3, &mute)),
                styled(Text::from(format!("{ignore} ignores output.")).color_substring(3, &ignore)),
                styled(
                    Text::from(format!("{watch} reports every pause in its output."))
                        .color_substring(3, &watch),
                ),
            ],
        )
    }

    pub fn tip_run_notify() -> Page {
        tip_page(
            FIRST_ONBOARDING_TIP_INDEX + 2,
            vec![
                styled(
                    Text::from("tessera run --notify -- cargo build")
                        .color_substring(3, "tessera run --notify"),
                ),
                line("runs a command in a new pane and tells you when it finishes, even when you"),
                line("are looking at another tab or another session."),
            ],
        )
    }

    pub fn tip_session_history() -> Page {
        let back = tmux_keys("Shift+Tab");
        let left = tmux_keys("Ctrl+Left");
        let right = tmux_keys("Ctrl+Right");
        let next = tmux_keys("Alt+a");
        tip_page(
            FIRST_ONBOARDING_TIP_INDEX + 3,
            vec![
                styled(
                    Text::from(format!("{} returns to the previous session.", back))
                        .color_substring(3, &back),
                ),
                styled(
                    Text::from(format!("{left} goes back through recent sessions."))
                        .color_substring(3, &left),
                ),
                styled(Text::from(format!("{right} goes forward.")).color_substring(3, &right)),
                styled(
                    Text::from(format!("{} jumps to the next one that needs you.", next))
                        .color_substring(3, &next),
                ),
            ],
        )
    }
}

fn tip_page(index: usize, lines: Vec<ComponentLine>) -> Page {
    Page::new()
        .main_screen()
        .with_title(Text::from(format!("Tessera Tip #{}", index + 1)).color_range(0, ..))
        .with_paragraph(lines)
        .with_help(Box::new(|_hovering_over_link, _menu_item_is_selected| {
            Text::from(
                "Help: <ESC> - Dismiss, <↓↑> - Browse tips, <Ctrl c> - Don't show tips on startup",
            )
            .color_range(1, 6..=10)
            .color_range(1, 23..=26)
            .color_range(1, 43..=50)
        }))
}

pub fn open_settings(page: Option<&str>) {
    let mut configuration = BTreeMap::new();
    if let Some(page) = page {
        configuration.insert("page".to_owned(), page.to_owned());
    }
    open_plugin_pane_floating(
        "tessera:configuration",
        configuration,
        None,
        BTreeMap::new(),
    );
}

pub fn kdl_for_binds(binds: &[(InputMode, KeyWithModifier, Vec<Action>)]) -> Vec<String> {
    let mut lines = vec!["keybinds {".to_owned()];
    for (mode, key, actions) in binds {
        let actions: Vec<String> = actions
            .iter()
            .map(|action| {
                let written = action
                    .to_kdl()
                    .map(|node| node.to_string().trim().to_owned())
                    .unwrap_or_else(|| action.to_string());
                format!("{};", written)
            })
            .collect();
        lines.push(format!(
            "    {} {{ bind \"{}\" {{ {} }} }}",
            format!("{:?}", mode).to_lowercase(),
            key.to_kdl(),
            actions.join(" ")
        ));
    }
    lines.push("}".to_owned());
    lines
}

pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![];
    let mut current = String::new();
    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_owned()
        } else {
            format!("{} {}", current, word)
        };
        if candidate.chars().count() > width && !current.is_empty() {
            lines.push(std::mem::take(&mut current));
            current = word.to_owned();
        } else {
            current = candidate;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}
