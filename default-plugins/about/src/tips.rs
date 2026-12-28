use tessera_tile::prelude::*;

use std::cell::RefCell;
use std::rc::Rc;

use crate::active_component::{ActiveComponent, ClickAction};
use crate::pages::{BulletinList, ComponentLine, Page, TextOrCustomRender};

pub const MAX_TIP_INDEX: usize = crate::onboarding::LAST_ONBOARDING_TIP_INDEX;

impl Page {
    pub fn new_tip_screen(link_executable: Rc<RefCell<String>>, tip_index: usize) -> Self {
        if tip_index == 0 {
            Page::tip_1(link_executable)
        } else if tip_index == 1 {
            Page::tip_2(link_executable)
        } else if tip_index == 2 {
            Page::tip_3(link_executable)
        } else if tip_index == 3 {
            Page::tip_4(link_executable)
        } else if tip_index == 4 {
            Page::tip_5(link_executable)
        } else if tip_index == 5 {
            Page::tip_6(link_executable)
        } else if tip_index == 6 {
            Page::tip_7(link_executable)
        } else if tip_index == 7 {
            Page::tip_8(link_executable)
        } else if tip_index == 8 {
            Page::tip_9(link_executable)
        } else if tip_index == 9 {
            Page::tip_10(link_executable)
        } else if tip_index == 10 {
            Page::tip_11(link_executable)
        } else if tip_index == 11 {
            Page::tip_12(link_executable)
        } else if tip_index == crate::onboarding::FIRST_ONBOARDING_TIP_INDEX {
            Page::tip_inbox_keys()
        } else if tip_index == crate::onboarding::FIRST_ONBOARDING_TIP_INDEX + 1 {
            Page::tip_pane_controls()
        } else if tip_index == crate::onboarding::FIRST_ONBOARDING_TIP_INDEX + 2 {
            Page::tip_run_notify()
        } else if tip_index == crate::onboarding::FIRST_ONBOARDING_TIP_INDEX + 3 {
            Page::tip_session_history()
        } else {
            Page::tip_1(link_executable)
        }
    }
    pub fn tip_1(link_executable: Rc<RefCell<String>>) -> Self {
        Page::new()
            .main_screen()
            .with_title(Text::from("Tessera Tip #1").color_range(0, ..))
            .with_paragraph(vec![
                ComponentLine::new(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(
                            Text::from("Check out the upstream Zellij screencasts/tutorials to learn how to better take advantage")
                    ))
                ]),
                ComponentLine::new(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(
                            Text::from("of all the Tessera features. Learn about basic usage, layouts, sessions and more!")
                    ))
                ])
            ])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(Text::from("Follow this link: ").color_range(2, ..))),
                ActiveComponent::new(TextOrCustomRender::Text(Text::from("https://zellij.dev/screencasts")))
                .with_hover(TextOrCustomRender::CustomRender(
                    Box::new(screencasts_link_selected()),
                    Box::new(screencasts_link_selected_len()),
                ))
                .with_left_click_action(ClickAction::new_open_link(
                    "https://zellij.dev/screencasts".to_string(),
                    link_executable.clone(),
                )),
            ])])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(support_the_developer_text())),
                ActiveComponent::new(TextOrCustomRender::Text(sponsors_link_text_unselected()))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(sponsors_link_text_selected),
                        Box::new(sponsors_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://github.com/sponsors/imsnif".to_owned(),
                        link_executable.clone(),
                    )),
            ])])
            .with_help(Box::new(|hovering_over_link, _menu_item_is_selected| {
                tips_help_text(hovering_over_link)
            }))
    }
    pub fn tip_2(link_executable: Rc<RefCell<String>>) -> Self {
        Page::new()
            .main_screen()
            .with_title(Text::from("Tessera Tip #2").color_range(0, ..))
            .with_paragraph(vec![
                ComponentLine::new(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(
                            Text::from("You can open the terminal contents in your $EDITOR, allowing you to search")
                                .color_range(2, 43..=49)
                    ))
                ]),
                ComponentLine::new(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(
                            Text::from("through them, copy to your clipboard or even save them for later.")
                    ))
                ])
            ])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("While focused on a terminal pane, press Ctrl+Space, then e.")
                        .color_substring(3, "Ctrl+Space, then e"),
                )),
            ])])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(support_the_developer_text())),
                ActiveComponent::new(TextOrCustomRender::Text(sponsors_link_text_unselected()))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(sponsors_link_text_selected),
                        Box::new(sponsors_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://github.com/sponsors/imsnif".to_owned(),
                        link_executable.clone(),
                    )),
            ])])
            .with_help(Box::new(|hovering_over_link, _menu_item_is_selected| {
                tips_help_text(hovering_over_link)
            }))
    }
    pub fn tip_3(link_executable: Rc<RefCell<String>>) -> Self {
        Page::new()
            .main_screen()
            .with_title(Text::from("Tessera Tip #3").color_range(0, ..))
            .with_paragraph(vec![
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("Want to make your floating pane bigger?"),
                ))]),
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("Switch to the ENLARGED layout with Ctrl+Space, then Space.")
                        .color_substring(2, "ENLARGED")
                        .color_substring(3, "Ctrl+Space, then Space"),
                ))]),
            ])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(support_the_developer_text())),
                ActiveComponent::new(TextOrCustomRender::Text(sponsors_link_text_unselected()))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(sponsors_link_text_selected),
                        Box::new(sponsors_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://github.com/sponsors/imsnif".to_owned(),
                        link_executable.clone(),
                    )),
            ])])
            .with_help(Box::new(|hovering_over_link, _menu_item_is_selected| {
                tips_help_text(hovering_over_link)
            }))
    }
    fn tip_4(link_executable: Rc<RefCell<String>>) -> Page {
        Page::new()
            .main_screen()
            .with_title(Text::from("Tessera tip #4").color_range(0, ..))
            .with_paragraph(vec![
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("It's possible to \"pin\" a floating pane so that it will always"),
                ))]),
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("be visible even if floating panes are hidden."),
                ))]),
            ])
            .with_bulletin_list(
                BulletinList::new(
                    Text::from("Floating panes can be \"pinned\": ".to_string()).color_range(2, ..),
                )
                .with_items(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(
                        Text::from("With a mouse click on their top right corner")
                            .color_range(3, 7..=17),
                    )),
                    ActiveComponent::new(TextOrCustomRender::Text(
                        Text::from("With Ctrl+Space, then Shift+i")
                            .color_substring(3, "Ctrl+Space, then Shift+i"),
                    )),
                ]),
            )
            .with_paragraph(vec![
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("A great use case for these is to tail log files or to show"),
                ))]),
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("real-time compiler output while working in other panes."),
                ))]),
            ])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(support_the_developer_text())),
                ActiveComponent::new(TextOrCustomRender::Text(sponsors_link_text_unselected()))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(sponsors_link_text_selected),
                        Box::new(sponsors_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://github.com/sponsors/imsnif".to_owned(),
                        link_executable.clone(),
                    )),
            ])])
            .with_help(Box::new(|hovering_over_link, _menu_item_is_selected| {
                tips_help_text(hovering_over_link)
            }))
    }
    pub fn tip_5(link_executable: Rc<RefCell<String>>) -> Page {
        Page::new()
            .main_screen()
            .with_title(Text::from("Tessera Tip #5").color_range(0, ..))
            .with_paragraph(vec![
                ComponentLine::new(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(Text::from("Panes can be resized into stacks to be managed easier."))),
                ]),
            ])
            .with_bulletin_list(BulletinList::new(Text::from("To try it out:").color_range(2, ..))
                .with_items(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(
                            Text::from("Hide or show floating panes with Ctrl+Space, then f.")
                                .color_substring(3, "Ctrl+Space, then f")
                    )),
                    ActiveComponent::new(TextOrCustomRender::Text(
                            Text::from("Open more tiled panes with Ctrl+Space, then Alt+n.")
                                .color_substring(3, "Ctrl+Space, then Alt+n")
                    )),
                    ActiveComponent::new(TextOrCustomRender::Text(
                            Text::from("Press Ctrl+Space, then r to resize. Use + or - to resize, then Esc.")
                                .color_substring(3, "Ctrl+Space, then r")
                                .color_substring(3, "Esc")
                    )),
                    ActiveComponent::new(TextOrCustomRender::Text(
                            Text::from("Return to swap layouts with Ctrl+Space, then Space.")
                                .color_substring(3, "Ctrl+Space, then Space")
                    )),
                ])
            )
            .with_paragraph(vec![
                ComponentLine::new(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(
                            Text::from("To disable this behavior, add stacked_resize false to the Tessera Configuration")
                                .color_range(3, 30..=49)
                    )),
                ])
            ])
            .with_paragraph(vec![
                ComponentLine::new(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(
                        Text::from("For more details, see: ")
                            .color_range(2, ..)
                    )),
                    ActiveComponent::new(TextOrCustomRender::Text(Text::from("https://zellij.dev/tutorials/stacked-resize")))
                        .with_hover(TextOrCustomRender::CustomRender(Box::new(stacked_resize_screencast_link_selected), Box::new(stacked_resize_screencast_link_selected_len)))
                        .with_left_click_action(ClickAction::new_open_link("https://zellij.dev/tutorials/stacked-resize".to_owned(), link_executable.clone()))
                ])
            ])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(support_the_developer_text())),
                ActiveComponent::new(TextOrCustomRender::Text(sponsors_link_text_unselected()))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(sponsors_link_text_selected),
                        Box::new(sponsors_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://github.com/sponsors/imsnif".to_owned(),
                        link_executable.clone(),
                    )),
            ])])
            .with_help(Box::new(|hovering_over_link, _menu_item_is_selected| {
                tips_help_text(hovering_over_link)
            }))
    }
    pub fn tip_6(link_executable: Rc<RefCell<String>>) -> Page {
        Page::new()
            .main_screen()
            .with_title(Text::from("Tessera Tip #6").color_range(0, ..))
            .with_paragraph(vec![
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("Tessera’s bundled shortcuts start with Ctrl+Space.")
                        .color_substring(3, "Ctrl+Space"),
                ))]),
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("Press Ctrl+Space twice to send it to the focused pane.")
                        .color_substring(3, "Ctrl+Space"),
                ))]),
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("To edit shortcuts, open settings with Ctrl+Space, then Alt+c.")
                        .color_substring(3, "Ctrl+Space, then Alt+c"),
                ))]),
            ])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(support_the_developer_text())),
                ActiveComponent::new(TextOrCustomRender::Text(sponsors_link_text_unselected()))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(sponsors_link_text_selected),
                        Box::new(sponsors_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://github.com/sponsors/imsnif".to_owned(),
                        link_executable.clone(),
                    )),
            ])])
            .with_help(Box::new(|hovering_over_link, _menu_item_is_selected| {
                tips_help_text(hovering_over_link)
            }))
    }
    pub fn tip_7(link_executable: Rc<RefCell<String>>) -> Page {
        Page::new()
            .main_screen()
            .with_title(Text::from("Tessera Tip #7").color_range(0, ..))
            .with_paragraph(vec![ComponentLine::new(vec![ActiveComponent::new(
                TextOrCustomRender::Text(Text::from(
                    "Want to customize the appearance and colors of Tessera?",
                )),
            )])])
            .with_paragraph(vec![
                ComponentLine::new(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(
                        Text::from("Check out the built-in themes: ").color_range(2, ..),
                    )),
                    ActiveComponent::new(TextOrCustomRender::Text(Text::from(
                        "https://zellij.dev/documentation/theme-list",
                    )))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(theme_list_selected),
                        Box::new(theme_list_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://zellij.dev/documentation/theme-list".to_owned(),
                        link_executable.clone(),
                    )),
                ]),
                ComponentLine::new(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(
                        Text::from("Or create your own theme: ").color_range(2, ..),
                    )),
                    ActiveComponent::new(TextOrCustomRender::Text(Text::from(
                        "https://zellij.dev/documentation/themes",
                    )))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(theme_link_selected),
                        Box::new(theme_link_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://zellij.dev/documentation/themes".to_owned(),
                        link_executable.clone(),
                    )),
                ]),
            ])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(support_the_developer_text())),
                ActiveComponent::new(TextOrCustomRender::Text(sponsors_link_text_unselected()))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(sponsors_link_text_selected),
                        Box::new(sponsors_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://github.com/sponsors/imsnif".to_owned(),
                        link_executable.clone(),
                    )),
            ])])
            .with_help(Box::new(|hovering_over_link, _menu_item_is_selected| {
                tips_help_text(hovering_over_link)
            }))
    }
    pub fn tip_8(link_executable: Rc<RefCell<String>>) -> Page {
        Page::new()
            .main_screen()
            .with_title(Text::from("Tessera Tip #8").color_range(0, ..))
            .with_paragraph(vec![
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("Use Ctrl+Space, then Alt+h or Alt+l to move focus left or right.")
                        .color_substring(3, "Ctrl+Space, then Alt+h or Alt+l"),
                ))]),
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("Moving past the edge goes to the previous or next tab."),
                ))]),
            ])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(support_the_developer_text())),
                ActiveComponent::new(TextOrCustomRender::Text(sponsors_link_text_unselected()))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(sponsors_link_text_selected),
                        Box::new(sponsors_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://github.com/sponsors/imsnif".to_owned(),
                        link_executable.clone(),
                    )),
            ])])
            .with_help(Box::new(|hovering_over_link, _menu_item_is_selected| {
                tips_help_text(hovering_over_link)
            }))
    }
    pub fn tip_9(link_executable: Rc<RefCell<String>>) -> Page {
        Page::new()
            .main_screen()
            .with_title(Text::from("Tessera Tip #9").color_range(0, ..))
            .with_paragraph(vec![
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("For resources from the upstream Zellij community, see:"),
                ))]),
                ComponentLine::new(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(
                        Text::from("Upstream Awesome Zellij: ").color_range(2, ..),
                    )),
                    ActiveComponent::new(TextOrCustomRender::Text(Text::from(
                        "https://github.com/zellij-org/awesome-zellij",
                    )))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(upstream_awesome_link_text_selected),
                        Box::new(upstream_awesome_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://github.com/zellij-org/awesome-zellij".to_owned(),
                        link_executable.clone(),
                    )),
                ]),
            ])
            .with_paragraph(vec![
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("Upstream Zellij community:").color_range(2, ..),
                ))]),
                ComponentLine::new(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(Text::from("Discord: "))),
                    ActiveComponent::new(TextOrCustomRender::Text(Text::from(
                        "https://discord.com/invite/CrUAFH3",
                    )))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(discord_link_text_selected),
                        Box::new(discord_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://discord.com/invite/CrUAFH3".to_owned(),
                        link_executable.clone(),
                    )),
                ]),
                ComponentLine::new(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(Text::from("Matrix: "))),
                    ActiveComponent::new(TextOrCustomRender::Text(Text::from(
                        "https://matrix.to/#/#zellij_general:matrix.org",
                    )))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(matrix_link_text_selected),
                        Box::new(matrix_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://matrix.to/#/#zellij_general:matrix.org".to_owned(),
                        link_executable.clone(),
                    )),
                ]),
            ])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(support_the_developer_text())),
                ActiveComponent::new(TextOrCustomRender::Text(sponsors_link_text_unselected()))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(sponsors_link_text_selected),
                        Box::new(sponsors_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://github.com/sponsors/imsnif".to_owned(),
                        link_executable.clone(),
                    )),
            ])])
            .with_help(Box::new(|hovering_over_link, _menu_item_is_selected| {
                tips_help_text(hovering_over_link)
            }))
    }
    pub fn tip_10(link_executable: Rc<RefCell<String>>) -> Page {
        Page::new()
            .main_screen()
            .with_title(Text::from("Tessera Tip #10").color_range(0, ..))
            .with_bulletin_list(
                BulletinList::new(
                    Text::from("The Tessera session-manager can:").color_range(2, 11..=25),
                )
                .with_items(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(Text::from(
                        "Create new sessions",
                    ))),
                    ActiveComponent::new(TextOrCustomRender::Text(Text::from(
                        "Switch between existing sessions",
                    ))),
                    ActiveComponent::new(TextOrCustomRender::Text(Text::from(
                        "Resurrect exited sessions",
                    ))),
                    ActiveComponent::new(TextOrCustomRender::Text(Text::from(
                        "Change the session name",
                    ))),
                    ActiveComponent::new(TextOrCustomRender::Text(Text::from(
                        "Disconnect other users from the current session",
                    ))),
                ]),
            )
            .with_paragraph(vec![ComponentLine::new(vec![ActiveComponent::new(
                TextOrCustomRender::Text(
                    Text::from("Open it with Ctrl+Space, then o.")
                        .color_substring(3, "Ctrl+Space, then o"),
                ),
            )])])
            .with_paragraph(vec![ComponentLine::new(vec![ActiveComponent::new(
                TextOrCustomRender::Text(
                    Text::from("You can also use it as a welcome screen with: tessera -l welcome")
                        .color_range(0, 46..=62),
                ),
            )])])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(support_the_developer_text())),
                ActiveComponent::new(TextOrCustomRender::Text(sponsors_link_text_unselected()))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(sponsors_link_text_selected),
                        Box::new(sponsors_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://github.com/sponsors/imsnif".to_owned(),
                        link_executable.clone(),
                    )),
            ])])
            .with_help(Box::new(|hovering_over_link, _menu_item_is_selected| {
                tips_help_text(hovering_over_link)
            }))
    }
    pub fn tip_11(link_executable: Rc<RefCell<String>>) -> Page {
        Page::new()
            .main_screen()
            .with_title(Text::from("Tessera Tip #11").color_range(0, ..))
            .with_paragraph(vec![
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from(
                        "Press Ctrl+Space, then Space or Shift+Space to cycle pane layouts.",
                    )
                    .color_substring(3, "Ctrl+Space, then Space or Shift+Space"),
                ))]),
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from(
                        "This works with tiled or floating panes, depending which is visible.",
                    ),
                ))]),
            ])
            .with_paragraph(vec![
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("Resizing or splitting a pane changes the arrangement."),
                ))]),
                ComponentLine::new(vec![ActiveComponent::new(TextOrCustomRender::Text(
                    Text::from("Use the same shortcut to return to a swap layout."),
                ))]),
            ])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(support_the_developer_text())),
                ActiveComponent::new(TextOrCustomRender::Text(sponsors_link_text_unselected()))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(sponsors_link_text_selected),
                        Box::new(sponsors_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://github.com/sponsors/imsnif".to_owned(),
                        link_executable.clone(),
                    )),
            ])])
            .with_help(Box::new(|hovering_over_link, _menu_item_is_selected| {
                tips_help_text(hovering_over_link)
            }))
    }
    pub fn tip_12(link_executable: Rc<RefCell<String>>) -> Page {
        Page::new()
            .main_screen()
            .with_title(Text::from("Tessera Tip #12").color_range(0, ..))
            .with_paragraph(vec![
                ComponentLine::new(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(
                        Text::from("Tessera plugins can be loaded, reloaded and tracked from the plugin-manager.")
                    )),
                ]),
                ComponentLine::new(vec![
                    ActiveComponent::new(TextOrCustomRender::Text(
                        Text::from("Open it with Ctrl+Space, then Shift+p.")
                            .color_substring(3, "Ctrl+Space, then Shift+p"),
                    )),
                ]),
            ])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(Text::from("To learn more: ").color_range(2, ..))),
                ActiveComponent::new(TextOrCustomRender::Text(Text::from(NATIVE_COMPONENTS_GUIDE)))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(plugin_docs_link_text_selected),
                        Box::new(plugin_docs_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        concat!(env!("CARGO_PKG_REPOSITORY"), "/blob/main/docs/MIGRATION.md#native-components-and-rust-apis").to_owned(),
                        link_executable.clone(),
                    )),
            ])])
            .with_paragraph(vec![ComponentLine::new(vec![
                ActiveComponent::new(TextOrCustomRender::Text(support_the_developer_text())),
                ActiveComponent::new(TextOrCustomRender::Text(sponsors_link_text_unselected()))
                    .with_hover(TextOrCustomRender::CustomRender(
                        Box::new(sponsors_link_text_selected),
                        Box::new(sponsors_link_text_selected_len),
                    ))
                    .with_left_click_action(ClickAction::new_open_link(
                        "https://github.com/sponsors/imsnif".to_owned(),
                        link_executable.clone(),
                    )),
            ])])
            .with_help(Box::new(|hovering_over_link, _menu_item_is_selected| {
                tips_help_text(hovering_over_link)
            }))
    }
}

fn sponsors_link_text_unselected() -> Text {
    Text::from("https://github.com/sponsors/imsnif")
}

fn sponsors_link_text_selected(x: usize, y: usize) -> usize {
    tessera_tile::component_print!(
        "\u{1b}[{};{}H\u{1b}[m\u{1b}[1;4mhttps://github.com/sponsors/imsnif",
        y + 1,
        x + 1
    );
    34
}

fn sponsors_link_text_selected_len() -> usize {
    34
}

const NATIVE_COMPONENTS_GUIDE: &str = "Tessera native component guide";

fn plugin_docs_link_text_selected(x: usize, y: usize) -> usize {
    tessera_tile::component_print!(
        "\u{1b}[{};{}H\u{1b}[m\u{1b}[1;4m{}",
        y + 1,
        x + 1,
        NATIVE_COMPONENTS_GUIDE,
    );
    NATIVE_COMPONENTS_GUIDE.len()
}

fn plugin_docs_link_text_selected_len() -> usize {
    NATIVE_COMPONENTS_GUIDE.len()
}

fn upstream_awesome_link_text_selected(x: usize, y: usize) -> usize {
    tessera_tile::component_print!(
        "\u{1b}[{};{}H\u{1b}[m\u{1b}[1;4mhttps://github.com/zellij-org/awesome-zellij",
        y + 1,
        x + 1
    );
    44
}

fn upstream_awesome_link_text_selected_len() -> usize {
    44
}

fn discord_link_text_selected(x: usize, y: usize) -> usize {
    tessera_tile::component_print!(
        "\u{1b}[{};{}H\u{1b}[m\u{1b}[1;4mhttps://discord.com/invite/CrUAFH3",
        y + 1,
        x + 1
    );
    34
}

fn discord_link_text_selected_len() -> usize {
    34
}

fn matrix_link_text_selected(x: usize, y: usize) -> usize {
    tessera_tile::component_print!(
        "\u{1b}[{};{}H\u{1b}[m\u{1b}[1;4mhttps://matrix.to/#/#zellij_general:matrix.org",
        y + 1,
        x + 1
    );
    46
}

fn matrix_link_text_selected_len() -> usize {
    46
}

fn stacked_resize_screencast_link_selected(x: usize, y: usize) -> usize {
    tessera_tile::component_print!(
        "\u{1b}[{};{}H\u{1b}[m\u{1b}[1;4mhttps://zellij.dev/tutorials/stacked-resize",
        y + 1,
        x + 1
    );
    45
}

fn stacked_resize_screencast_link_selected_len() -> usize {
    45
}

fn theme_link_selected(x: usize, y: usize) -> usize {
    tessera_tile::component_print!(
        "\u{1b}[{};{}H\u{1b}[m\u{1b}[1;4mhttps://zellij.dev/documentation/themes",
        y + 1,
        x + 1
    );
    39
}
fn theme_link_selected_len() -> usize {
    39
}

fn theme_list_selected(x: usize, y: usize) -> usize {
    tessera_tile::component_print!(
        "\u{1b}[{};{}H\u{1b}[m\u{1b}[1;4mhttps://zellij.dev/documentation/theme-list",
        y + 1,
        x + 1
    );
    43
}
fn theme_list_selected_len() -> usize {
    43
}

fn support_the_developer_text() -> Text {
    let support_text = "Support the upstream Zellij developer <3: ".to_string();
    Text::from(support_text).color_range(3, ..)
}

fn screencasts_link_selected() -> Box<dyn Fn(usize, usize) -> usize> {
    Box::new(move |x, y| {
        tessera_tile::component_print!(
            "\u{1b}[{};{}H\u{1b}[m\u{1b}[1;4mhttps://zellij.dev/screencasts",
            y + 1,
            x + 1,
        );
        30
    })
}

fn screencasts_link_selected_len() -> Box<dyn Fn() -> usize> {
    Box::new(move || 30)
}

fn tips_help_text(hovering_over_link: bool) -> Text {
    if hovering_over_link {
        let help_text = "Help: Click or Shift-Click to open in browser".to_string();
        Text::from(help_text)
            .color_range(3, 6..=10)
            .color_range(3, 15..=25)
    } else {
        let help_text =
            "Help: <ESC> - Dismiss, <↓↑> - Browse tips, <Ctrl c> - Don't show tips on startup"
                .to_string();
        Text::from(help_text)
            .color_range(1, 6..=10)
            .color_range(1, 23..=26)
            .color_range(1, 43..=50)
    }
}

#[cfg(test)]
mod stock_tmux_tip_tests {
    use super::*;

    #[test]
    fn usage_tips_describe_the_bundled_prefix_and_commands() {
        let onboarding = crate::onboarding::FIRST_ONBOARDING_TIP_INDEX;
        for (tip, chord) in [
            (1, "Ctrl+Space, then e"),
            (3, "Ctrl+Space, then Shift+i"),
            (5, "Ctrl+Space, then Alt+c"),
            (9, "Ctrl+Space, then o"),
            (11, "Ctrl+Space, then Shift+p"),
            (onboarding, "Ctrl+Space, then i"),
            (onboarding + 1, "Ctrl+Space, then Shift+v"),
            (onboarding + 3, "Ctrl+Space, then Shift+Tab"),
        ] {
            let page = Page::new_tip_screen(Rc::new(RefCell::new(String::new())), tip);
            assert!(
                format!("{page:?}").contains(chord),
                "tip {tip} must show {chord}"
            );
        }
    }
}
