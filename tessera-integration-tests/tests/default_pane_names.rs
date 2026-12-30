#![cfg(unix)]

use std::{fs, process::Command};

use tessera_integration_tests::{keys, wait_for, LayoutInfo, Size, TestRunner, TestSession};
use tessera_utils::{
    consts::session_layout_cache_file_name,
    data::{Direction, ListPanesResponse, PaneId, PaneListEntry},
    input::{
        actions::Action,
        layout::{Layout, TabLayoutInfo, TiledPaneLayout},
    },
};

const SIDEBAR_LAYOUT: &str = r#"
layout {
    default_tab_template {
        pane split_direction="vertical" {
            pane size=22 borderless=true { plugin location="sidebar"; }
            children
        }
    }
    tab name="initial" { pane name="startup" focus=true; }
}
"#;

fn start(template_config: &str) -> TestSession {
    let session = TestRunner::new(Size {
        cols: 120,
        rows: 24,
    })
    .with_config(template_config)
    .with_layout(LayoutInfo::Stringified(SIDEBAR_LAYOUT.to_owned()))
    .start();
    let initial = session.expect_pty_spawn();
    initial.output(b"READY");
    session.wait_until("initial content and sidebar render", |grid| {
        grid.contains("READY") && grid.contains("startup")
    });
    session
}

fn list_panes(session: &TestSession) -> ListPanesResponse {
    let output = session.query_cli(Action::ListPanes {
        show_tab: true,
        show_command: false,
        show_state: false,
        show_geometry: false,
        show_all: true,
        output_json: true,
    });
    if output.is_empty() {
        return Vec::new();
    }
    serde_json::from_str(&output).unwrap()
}

fn terminal_panes(session: &TestSession) -> ListPanesResponse {
    list_panes(session)
        .into_iter()
        .filter(|pane| !pane.pane_info.is_plugin)
        .collect()
}

fn terminal_pane(session: &TestSession, id: u32) -> PaneListEntry {
    let mut pane = None;
    wait_for("the new terminal appears in pane inventory", || {
        pane = terminal_panes(session)
            .into_iter()
            .find(|pane| pane.pane_info.id == id);
        pane.is_some()
    });
    pane.unwrap()
}

fn new_tab(session: &TestSession, layout: &str) {
    let (tiled_layout, floating_layouts) = Layout::from_kdl(layout, None, None, None)
        .unwrap()
        .new_tab();
    session.main_client().send_action(Action::NewTab {
        tiled_layout: Some(tiled_layout),
        floating_layouts,
        swap_tiled_layouts: None,
        swap_floating_layouts: None,
        tab_name: None,
        should_change_focus_to_new_tab: true,
        cwd: None,
        initial_panes: None,
        first_pane_unblock_condition: None,
    });
}

#[test]
fn startup_tip_does_not_count_as_content_for_default_pane_names() {
    let mut session = TestRunner::new(Size {
        cols: 120,
        rows: 24,
    })
    .with_config(
        "default_pane_name \"shell{n:02}\"\nshow_release_notes false\nshow_startup_tips true",
    )
    .with_layout(LayoutInfo::Stringified("layout { pane; }".to_owned()))
    .start();
    let terminal = session.expect_pty_spawn();
    wait_for("the startup tip is present in the initial layout", || {
        list_panes(&session)
            .iter()
            .any(|pane| pane.pane_info.is_plugin && pane.pane_info.is_floating)
    });
    assert_eq!(
        terminal_pane(&session, terminal.terminal_id())
            .pane_info
            .title,
        "shell01"
    );
    session.quit();
}

#[test]
fn new_single_pane_tabs_get_sequential_names_with_sidebar_chrome() {
    let mut session = start(r#"default_pane_name "shell{n:02}""#);

    session.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let first = terminal_pane(&session, session.expect_pty_spawn().terminal_id());
    assert_eq!(first.pane_info.title, "shell01");

    session.main_client().send_action(Action::NewPane {
        direction: Some(Direction::Right),
        pane_name: None,
        start_suppressed: false,
    });
    let added_pane = terminal_pane(&session, session.expect_pty_spawn().terminal_id());
    assert_eq!(added_pane.tab_id, first.tab_id);
    assert_eq!(added_pane.pane_info.title, "Pane #2");
    assert_eq!(
        terminal_pane(&session, first.pane_info.id).pane_info.title,
        "shell01"
    );
    session.main_client().send_action(Action::BreakPane);
    wait_for("the just-split pane moves to a different tab", || {
        terminal_panes(&session)
            .iter()
            .any(|pane| pane.pane_info.id == added_pane.pane_info.id && pane.tab_id != first.tab_id)
    });
    assert_eq!(
        terminal_pane(&session, added_pane.pane_info.id)
            .pane_info
            .title,
        "Pane #2"
    );

    new_tab(&session, r#"layout { pane name="explicit"; }"#);
    let named = terminal_pane(&session, session.expect_pty_spawn().terminal_id());
    assert_eq!(named.pane_info.title, "explicit");

    new_tab(&session, "layout { pane; pane; }");
    let split_one = session.expect_pty_spawn();
    let split_two = session.expect_pty_spawn();
    for id in [split_one.terminal_id(), split_two.terminal_id()] {
        let split_pane = terminal_pane(&session, id);
        assert!(split_pane.pane_info.title.starts_with("Pane #"));
    }

    session.main_client().send_action(Action::GoToTabName {
        name: "named-tab".to_owned(),
        create: true,
    });
    let second = terminal_pane(&session, session.expect_pty_spawn().terminal_id());
    assert_eq!(second.tab_name, "named-tab");
    assert_eq!(second.pane_info.title, "shell02");

    session.main_client().send_action(Action::CloseTabById {
        id: first.tab_id as u64,
    });
    wait_for("the first numbered tab closes", || {
        let panes = terminal_panes(&session);
        !panes.is_empty() && panes.iter().all(|pane| pane.tab_id != first.tab_id)
    });
    session.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let third = terminal_pane(&session, session.expect_pty_spawn().terminal_id());
    assert_eq!(third.pane_info.title, "shell03");
    session.quit();
}

fn utc_date() -> String {
    let date = Command::new("date")
        .args(["-u", "+%Y-%m-%d"])
        .output()
        .unwrap();
    assert!(date.status.success());
    String::from_utf8(date.stdout).unwrap().trim().to_owned()
}

#[test]
fn new_tab_pane_name_expands_the_utc_date() {
    let mut session = start(r#"default_pane_name "work-{date}-{n}""#);
    let before = utc_date();
    session.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let pane = terminal_pane(&session, session.expect_pty_spawn().terminal_id());
    let after = utc_date();
    assert!(
        [before, after]
            .iter()
            .any(|date| pane.pane_info.title == format!("work-{date}-1")),
        "unexpected pane name {:?}",
        pane.pane_info.title
    );
    session.quit();
}

fn override_tab(tab_index: usize, name: &str, pane_name: Option<&str>) -> TabLayoutInfo {
    TabLayoutInfo {
        tab_index,
        tab_name: Some(name.to_owned()),
        tiled_layout: TiledPaneLayout {
            name: pane_name.map(str::to_owned),
            ..Default::default()
        },
        floating_layouts: vec![],
        swap_tiled_layouts: None,
        swap_floating_layouts: None,
    }
}

fn override_retained_titles(
    session: &TestSession,
    initial_tab: usize,
    target_tab: usize,
    name: &str,
) {
    session.query_cli(Action::OverrideLayout {
        tabs: vec![
            override_tab(initial_tab, "initial", Some("attempted-startup-rename")),
            override_tab(target_tab, "added by layout", Some(name)),
        ],
        retain_existing_terminal_panes: true,
        retain_existing_plugin_panes: false,
        apply_only_to_active_tab: false,
    });
}

#[test]
fn fresh_tab_created_by_layout_override_gets_a_default_name() {
    let mut session = start(r#"default_pane_name "shell{n:02}""#);
    let initial = terminal_panes(&session).pop().unwrap();
    session.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let retired = terminal_pane(&session, session.expect_pty_spawn().terminal_id());
    session.query_cli(Action::CloseTabById {
        id: retired.tab_id as u64,
    });
    session.main_client().send_action(Action::OverrideLayout {
        tabs: vec![
            override_tab(initial.tab_position, "initial", None),
            override_tab(retired.tab_position, "added by layout", None),
        ],
        retain_existing_terminal_panes: true,
        retain_existing_plugin_panes: false,
        apply_only_to_active_tab: false,
    });
    let terminal = session.expect_pty_spawn();
    let pane = terminal_pane(&session, terminal.terminal_id());
    assert_eq!(pane.tab_name, "added by layout");
    assert_ne!(pane.tab_id, retired.tab_id);
    assert_eq!(pane.pane_info.title, "shell02");
    assert_eq!(
        terminal_pane(&session, initial.pane_info.id)
            .pane_info
            .title,
        "startup"
    );

    terminal.output(b"\x1b]2;shell-title\x07TITLE SET");
    session.main_client().send_action(Action::GoToTabName {
        name: "added by layout".to_owned(),
        create: false,
    });
    session.wait_until("terminal has written its title", |grid| {
        grid.contains("TITLE SET")
    });

    let override_title = |name: &str| {
        override_retained_titles(&session, initial.tab_position, pane.tab_position, name);
        assert_eq!(
            terminal_pane(&session, initial.pane_info.id)
                .pane_info
                .title,
            "startup"
        );
        terminal_pane(&session, pane.pane_info.id).pane_info.title
    };
    assert_eq!(
        override_title("explicit-layout-name"),
        "explicit-layout-name"
    );
    assert_eq!(override_title("edited-layout-name"), "edited-layout-name");
    session.query_cli(Action::RenamePaneByPaneId {
        pane_id: Some(PaneId::Terminal(pane.pane_info.id)),
        name: b"manual-name".to_vec(),
    });
    assert_eq!(override_title("another-layout-name"), "manual-name");
    session.quit();
}

#[test]
fn retained_layout_titles_preserve_ordinary_explicit_names_without_a_template() {
    let mut session = start("");
    let initial = terminal_panes(&session).pop().unwrap();
    session.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let pane = terminal_pane(&session, session.expect_pty_spawn().terminal_id());
    assert_eq!(pane.pane_info.title, "Pane #1");
    for title in ["layout-title", "edited-layout-title"] {
        override_retained_titles(&session, initial.tab_position, pane.tab_position, title);
        assert_eq!(
            terminal_pane(&session, initial.pane_info.id)
                .pane_info
                .title,
            "startup"
        );
        assert_eq!(
            terminal_pane(&session, pane.pane_info.id).pane_info.title,
            title
        );
    }
    session.quit();
}

#[test]
fn restored_terminal_and_plugin_names_keep_following_layout_until_manually_renamed() {
    let mut session = start("default_pane_name \"generated-{n}\"\nsession_serialization true");
    new_tab(
        &session,
        r#"layout { pane { plugin location="tessera:strider"; }; }"#,
    );
    wait_for("generated title is applied to the plugin", || {
        list_panes(&session)
            .iter()
            .any(|pane| pane.pane_info.is_plugin && pane.pane_info.title == "generated-1")
    });
    let plugin_id = list_panes(&session)
        .into_iter()
        .find(|pane| pane.pane_info.is_plugin && pane.pane_info.title == "generated-1")
        .unwrap()
        .pane_info
        .id;
    session.query_cli(Action::NewPane {
        direction: None,
        pane_name: None,
        start_suppressed: false,
    });
    session.expect_pty_spawn();
    session.query_cli(Action::TogglePaneEmbedOrFloatingByPaneId {
        pane_id: PaneId::Plugin(plugin_id),
    });
    wait_for("the named plugin is now floating", || {
        list_panes(&session)
            .iter()
            .any(|pane| pane.pane_info.is_floating && pane.pane_info.title == "generated-1")
    });
    session.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let terminal = session.expect_pty_spawn();
    assert_eq!(
        terminal_pane(&session, terminal.terminal_id())
            .pane_info
            .title,
        "generated-2"
    );

    let override_names = |session: &TestSession, terminal_name: &str, plugin_name: &str| {
        let (plugin_tab_layout, plugin_floating_layout) = Layout::from_kdl(
            &format!(
                r#"layout {{
                    pane
                    floating_panes {{
                        pane name="{plugin_name}" {{ plugin location="tessera:strider"; }}
                    }}
                }}"#
            ),
            None,
            None,
            None,
        )
        .unwrap()
        .new_tab();
        session.query_cli(Action::OverrideLayout {
            tabs: vec![
                override_tab(0, "initial", Some("ignored")),
                TabLayoutInfo {
                    tiled_layout: plugin_tab_layout,
                    floating_layouts: plugin_floating_layout,
                    ..override_tab(1, "plugin", None)
                },
                override_tab(2, "terminal", Some(terminal_name)),
            ],
            retain_existing_terminal_panes: true,
            retain_existing_plugin_panes: true,
            apply_only_to_active_tab: false,
        });
    };
    let assert_titles = |session: &TestSession, terminal_title: &str, plugin_title: &str| {
        let panes = list_panes(session);
        assert_eq!(
            panes
                .iter()
                .find(|pane| pane.tab_name == "terminal" && !pane.pane_info.is_plugin)
                .map(|pane| pane.pane_info.title.as_str()),
            Some(terminal_title)
        );
        assert_eq!(
            panes
                .iter()
                .find(|pane| pane.tab_name == "plugin"
                    && pane.pane_info.is_floating
                    && pane.pane_info.plugin_url.as_deref() == Some("tessera:strider"))
                .map(|pane| pane.pane_info.title.as_str()),
            Some(plugin_title)
        );
        assert!(panes
            .iter()
            .any(|pane| pane.tab_name == "initial" && pane.pane_info.title == "startup"));
    };

    override_names(&session, "terminal-layout-one", "plugin-layout-one");
    assert_titles(&session, "terminal-layout-one", "plugin-layout-one");
    session.save_session();
    session.wait_for_serialized_session_matching(|layout| {
        layout.contains("terminal-layout-one") && layout.contains("plugin-layout-one")
    });
    session.quit();

    session.resurrect(Size {
        cols: 120,
        rows: 24,
    });
    session.expect_pty_spawn();
    session.expect_pty_spawn();
    session.expect_pty_spawn();
    wait_for("saved pane names are restored", || {
        let panes = list_panes(&session);
        panes
            .iter()
            .any(|pane| pane.pane_info.title == "terminal-layout-one")
            && panes
                .iter()
                .any(|pane| pane.pane_info.title == "plugin-layout-one")
    });
    override_names(&session, "terminal-layout-two", "plugin-layout-two");
    assert_titles(&session, "terminal-layout-two", "plugin-layout-two");
    for pane in list_panes(&session) {
        let pane_id = match pane.pane_info.title.as_str() {
            "terminal-layout-two" => PaneId::Terminal(pane.pane_info.id),
            "plugin-layout-two" => PaneId::Plugin(pane.pane_info.id),
            _ => continue,
        };
        session.query_cli(Action::RenamePaneByPaneId {
            pane_id: Some(pane_id),
            name: b"manual-override".to_vec(),
        });
    }
    override_names(&session, "terminal-layout-three", "plugin-layout-three");
    assert_titles(&session, "manual-override", "manual-override");
    session.quit();
}

#[test]
fn legacy_saved_names_preserve_layout_ownership_after_resurrection() {
    let size = Size {
        cols: 120,
        rows: 24,
    };
    let mut session = start("session_serialization true");
    let layout_path = session_layout_cache_file_name(&session.session_id());
    session.quit();
    fs::create_dir_all(layout_path.parent().unwrap()).unwrap();
    fs::write(
        &layout_path,
        r#"
layout {
    tab name="tiled" focus=true { pane name="legacy tiled" name_follows_layout=true; }
    tab name="floating" {
        pane name="explicit"
        floating_panes { pane name="legacy floating" name_follows_layout=true; }
    }
    tab name="manual" { pane name="manual rename"; }
}
"#,
    )
    .unwrap();

    session.resurrect(size);
    for _ in 0..4 {
        session.expect_pty_spawn();
    }
    let expect_titles = |tiled: &str, floating: &str| {
        wait_for("saved pane titles match their layout ownership", || {
            let panes = terminal_panes(&session);
            panes.len() == 4
                && [
                    ("tiled", false, tiled),
                    ("floating", true, floating),
                    ("floating", false, "explicit"),
                    ("manual", false, "manual rename"),
                ]
                .iter()
                .all(|(tab, floating, title)| {
                    panes.iter().any(|pane| {
                        pane.tab_name == *tab
                            && pane.pane_info.is_floating == *floating
                            && pane.pane_info.title == *title
                    })
                })
        });
    };
    expect_titles("legacy tiled", "legacy floating");

    let tabs = Layout::from_kdl(
        r#"
layout {
    tab name="tiled" { pane name="updated tiled"; }
    tab name="floating" {
        pane name="replace explicit"
        floating_panes { pane name="updated floating"; }
    }
    tab name="manual" { pane name="replace manual"; }
}
"#,
        None,
        None,
        None,
    )
    .unwrap()
    .tabs()
    .into_iter()
    .enumerate()
    .map(
        |(tab_index, (tab_name, tiled_layout, floating_layouts))| TabLayoutInfo {
            tab_index,
            tab_name,
            tiled_layout,
            floating_layouts,
            swap_tiled_layouts: None,
            swap_floating_layouts: None,
        },
    )
    .collect();
    session.query_cli(Action::OverrideLayout {
        tabs,
        retain_existing_terminal_panes: true,
        retain_existing_plugin_panes: false,
        apply_only_to_active_tab: false,
    });
    expect_titles("updated tiled", "updated floating");
    session.quit();
}

#[test]
fn periodic_save_replaces_the_generated_title_after_manual_rename_and_clear() {
    let mut session = TestRunner::new(Size {
        cols: 120,
        rows: 24,
    })
    .with_config(
        "session_serialization true\nserialization_interval 1\n\
         disable_session_metadata false\ndefault_pane_name \"generated-{n}\"",
    )
    .with_layout(LayoutInfo::Stringified(
        "layout { tab { pane; }; }".to_owned(),
    ))
    .start();
    let terminal_id = session.expect_pty_spawn().terminal_id();
    assert_eq!(
        terminal_pane(&session, terminal_id).pane_info.title,
        "generated-1"
    );
    session.wait_for_serialized_session_matching(|layout| {
        layout.contains("generated-1") && Layout::from_kdl(layout, None, None, None).is_ok()
    });
    let saved_layout =
        fs::read_to_string(session_layout_cache_file_name(&session.session_id())).unwrap();
    assert!(saved_layout.contains(r#"name="generated-1""#));
    assert!(
        !saved_layout.contains("name_follows_layout="),
        "a v0.3.0 reader rejects the new pane property:\n{saved_layout}"
    );
    let saved_layout = Layout::from_kdl(&saved_layout, None, None, None).unwrap();
    let (_, tiled, _) = saved_layout.tabs().into_iter().next().unwrap();
    assert!(tiled.children[0].name_follows_layout);

    let rename = |name: &[u8]| {
        session.query_cli(Action::RenamePaneByPaneId {
            pane_id: Some(PaneId::Terminal(terminal_id)),
            name: name.to_vec(),
        });
    };
    rename(b"manual-name");
    assert_eq!(
        terminal_pane(&session, terminal_id).pane_info.title,
        "manual-name"
    );
    session.wait_for_serialized_session_matching(|layout| {
        layout.contains("manual-name")
            && Layout::from_kdl(layout, None, None, None).is_ok_and(|layout| {
                let (_, tiled, _) = layout.tabs().into_iter().next().unwrap();
                tiled.children[0].name.as_deref() == Some("manual-name")
                    && !tiled.children[0].name_follows_layout
            })
    });

    rename(b"");
    assert_eq!(
        terminal_pane(&session, terminal_id).pane_info.title,
        "Pane #1"
    );
    session.wait_for_serialized_session_matching(|layout| {
        layout.contains("pane")
            && !layout.contains("manual-name")
            && Layout::from_kdl(layout, None, None, None).is_ok_and(|layout| {
                let (_, tiled, _) = layout.tabs().into_iter().next().unwrap();
                !tiled.children[0].name_follows_layout
            })
    });
    session.quit();
}

#[test]
fn omitted_pane_name_template_keeps_the_existing_default() {
    let mut session = start("");
    session.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let pane = terminal_pane(&session, session.expect_pty_spawn().terminal_id());
    assert_eq!(pane.pane_info.title, "Pane #1");
    session.quit();
}

#[test]
fn config_reload_changes_only_future_default_pane_names() {
    let mut session = start(r#"default_pane_name "shell{n:02}""#);
    let path = session.config_file_path().unwrap();
    let original = fs::read_to_string(&path).unwrap();
    let reload = |contents: &str| {
        let count_updates = || {
            session
                .received_server_messages()
                .iter()
                .filter(|message| message.as_str() == "ConfigFileUpdated")
                .count()
        };
        let before = count_updates();
        let replacement = path.with_extension("replacement.kdl");
        fs::write(&replacement, contents).unwrap();
        fs::rename(replacement, &path).unwrap();
        wait_for("attached client receives the config update", || {
            count_updates() > before
        });
    };

    session.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let first = terminal_pane(&session, session.expect_pty_spawn().terminal_id());
    assert_eq!(first.pane_info.title, "shell01");

    let updated = original.replace(
        r#"default_pane_name "shell{n:02}""#,
        r#"default_pane_name "work{n:02}""#,
    );
    assert_ne!(updated, original);
    reload(&updated);
    session.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let second = terminal_pane(&session, session.expect_pty_spawn().terminal_id());
    assert_eq!(second.pane_info.title, "work02");
    assert_eq!(
        terminal_pane(&session, first.pane_info.id).pane_info.title,
        "shell01"
    );

    let unset = updated.replace(r#"default_pane_name "work{n:02}""#, "");
    reload(&unset);
    session.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let third = terminal_pane(&session, session.expect_pty_spawn().terminal_id());
    assert_eq!(third.pane_info.title, "Pane #1");
    session.quit();
}
