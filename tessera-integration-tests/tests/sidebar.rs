#![cfg(unix)]

use std::collections::BTreeSet;
use std::time::Duration;
use tessera_integration_tests::{
    keys, FakePtyHandle, GridSnapshot, LayoutInfo, Size, TestRunner, TestSession,
};
use tessera_utils::{
    data::{Direction, InputMode},
    diagnostics::{DiagnosticsReport, DiagnosticsSection},
    input::actions::Action,
};

const SIZE: Size = Size {
    cols: 120,
    rows: 24,
};

fn exact_tab_inventory(zellij: &TestSession) -> Vec<serde_json::Value> {
    use tessera_utils::{
        ipc::{ClientToServerMsg, ServerToClientMsg},
        session_link::SessionLink,
    };
    let mut link = SessionLink::open_path(&tessera_utils::consts::session_id_socket_path(
        &zellij.session_id(),
    ))
    .unwrap();
    link.send(ClientToServerMsg::Action {
        action: Action::ListTabs {
            show_state: false,
            show_dimensions: false,
            show_panes: false,
            show_layout: false,
            show_all: true,
            output_json: true,
        },
        terminal_id: None,
        client_id: None,
        is_cli_client: true,
    })
    .unwrap();
    let mut output = Vec::new();
    loop {
        match link.recv(Duration::from_secs(2)).unwrap() {
            ServerToClientMsg::Log { lines } => output.extend(lines),
            ServerToClientMsg::UnblockInputThread => break,
            ServerToClientMsg::LogError { lines } => panic!("{lines:?}"),
            _ => {},
        }
    }
    link.send(ClientToServerMsg::ClientExited).unwrap();
    serde_json::from_str(&output.join("\n")).unwrap()
}

fn select_session_item(zellij: &TestSession, session_name: &str, child_steps: usize) {
    let tree = sidebar_text(&zellij.snapshot(), 22);
    let rows: Vec<_> = tree.lines().collect();
    let heading = rows.iter().position(|r| r.contains("Sessions (")).unwrap();
    let target = rows.iter().position(|r| r.contains(session_name)).unwrap();
    let steps = rows[heading + 1..=target]
        .iter()
        .filter(|r| !r.trim_matches('│').trim().is_empty())
        .count()
        + child_steps;
    zellij.send_stdin(b"\x1b[H");
    for _ in 0..steps {
        zellij.send_stdin(&keys::DOWN);
    }
}

#[test]
fn sidebar_shortcuts_rename_selected_items_and_create_a_tab() {
    let (mut zellij, _) = start(SIDEBAR_LAYOUT, "");
    ready(&zellij);
    enter_sidebar(&zellij);
    for (steps, kind, original, replacement) in [
        (2, "tab", "work".to_owned(), "renamed-tab"),
        (3, "pane", "shell-one".to_owned(), "編集中"),
        (
            1,
            "session",
            zellij.session_name().to_owned(),
            "renamed-session",
        ),
    ] {
        select_session_item(&zellij, zellij.session_name(), steps - 1);
        zellij.send_stdin(b"r");
        zellij.wait_until("sidebar opens a visible rename editor", |grid| {
            grid.contains(&format!("New {kind} name"))
        });
        for _ in original.chars() {
            zellij.send_stdin(b"\x7f");
        }
        zellij.send_stdin(replacement.as_bytes());
        zellij.send_stdin(&keys::ENTER);
        zellij.wait_until("selected item is renamed and editor closes", |grid| {
            grid.contains(replacement) && !grid.contains(&format!("New {kind} name"))
        });
    }
    select_session_item(&zellij, "renamed-session", 0);
    zellij.send_stdin(b"c");
    let second = zellij.expect_pty_spawn();
    second.output(b"CREATED CONTENT");
    zellij.wait_until("new tab appears while sidebar retains focus", |grid| {
        grid.contains("Tab #2") && grid.cursor.is_none()
    });
    zellij.quit();
}

#[test]
fn normal_sidebar_shortcuts_work_with_locked_as_the_default_mode() {
    let layout = SIDEBAR_LAYOUT.replace(
        "role \"sidebar\";",
        "role \"sidebar\"; toggle_key \"Alt y\";",
    );
    let (mut session, terminal) = start(
        &layout,
        r#"
default_mode "locked"
keybinds {
    locked { bind "Ctrl g" { SwitchToMode "Normal"; }; }
    normal {
        bind "d" { SwitchToMode "Locked"; }
        bind "x" { WriteChars "content input"; }
    }
}
"#,
    );
    session.wait_until("client starts in Locked mode", |grid| {
        sidebar_text(grid, 22).contains("LOCKED")
    });
    session.send_stdin(&keys::ctrl('g'));
    ready(&session);
    enter_sidebar(&session);
    session.send_stdin(&keys::TAB);
    session.send_stdin(b"c");
    session.wait_until("Tab selects the session and c creates a tab", |grid| {
        grid.contains("Tab #2") && grid.cursor.is_none()
    });
    session.send_stdin(&keys::alt('y'));
    session.wait_until("configured width shortcut collapses the sidebar", |grid| {
        sidebar_text(grid, 4).contains("[N]│")
    });
    session.send_stdin(&keys::alt('y'));
    session.wait_until("configured width shortcut restores the sidebar", |grid| {
        sidebar_text(grid, 22).contains("NORMAL")
    });
    session.send_stdin(b"d");
    session.wait_until("explicit Normal binding takes precedence", |grid| {
        sidebar_text(grid, 22).contains("LOCKED")
    });
    session.send_stdin(&keys::ctrl('g'));
    session.wait_until("the sidebar returns to Normal mode", |grid| {
        sidebar_text(grid, 22).contains("NORMAL")
    });
    session.send_stdin(&keys::RIGHT);
    session.wait_until("Right returns focus to the content pane", |grid| {
        grid.cursor.is_some()
    });
    session.send_stdin(b"x");
    terminal.wait_for_stdin("explicit content binding reaches the shell", |bytes| {
        bytes.ends_with(b"content input")
    });
    session.quit();
}

#[test]
fn sidebar_shortcuts_create_and_close_content_in_the_selected_tab() {
    let (mut session, source) = start(SIDEBAR_LAYOUT, "");
    ready(&session);
    source.output(b"ORIGINAL CONTENT");
    enter_sidebar(&session);
    select_session_item(&session, session.session_name(), 0);
    session.send_stdin(b"c");
    let other = session.expect_pty_spawn();
    session.wait_until("second tab appears", |g| g.contains("Tab #2"));

    select_session_item(&session, session.session_name(), 3);
    session.send_stdin(b"p");
    let added = session.expect_pty_spawn();
    added.output(b"ADDED CONTENT");
    assert!(session.snapshot().contains("ORIGINAL CONTENT"));
    assert!(
        session.snapshot().cursor.is_none(),
        "creation keeps sidebar focus"
    );
    session.send_stdin(&keys::ENTER);
    session.wait_until("new pane belongs to selected second tab", |g| {
        g.contains("ADDED CONTENT") && !g.contains("ORIGINAL CONTENT")
    });

    enter_sidebar(&session);
    select_session_item(&session, session.session_name(), 5);
    session.send_stdin(b"d");
    session.wait_until("selected pane close requires confirmation", |g| {
        g.contains("Close pane")
    });
    session.send_stdin(&keys::ESC);
    session.wait_until("cancel leaves pane live", |g| {
        g.contains("ADDED CONTENT") && !g.contains("Close pane")
    });
    session.send_stdin(b"d");
    session.wait_until("selected pane close can be tried again", |g| {
        g.contains("Close pane")
    });
    session.send_stdin(&keys::ENTER);
    tessera_integration_tests::wait_for("only the selected pane closes", || added.is_exited());
    assert!(!source.is_exited());
    assert!(!other.is_exited());

    select_session_item(&session, session.session_name(), 3);
    session.send_stdin(b"d");
    session.wait_until("selected tab close requires confirmation", |g| {
        g.contains("Close tab")
    });
    session.send_stdin(&keys::ENTER);
    session.wait_until("selected second tab closes", |g| {
        !g.contains("Tab #2") && g.contains("ORIGINAL CONTENT")
    });
    assert_eq!(exact_tab_inventory(&session).len(), 1);
    session.quit();
}

#[test]
fn sidebar_close_confirmation_does_not_close_a_replacement_tab() {
    use tessera_utils::data::SessionManagementCommand;

    let (mut session, _) = start(SIDEBAR_LAYOUT, "");
    ready(&session);
    enter_sidebar(&session);
    select_session_item(&session, session.session_name(), 0);
    session.send_stdin(b"c");
    let original = session.expect_pty_spawn();
    session.wait_until("second tab appears", |grid| grid.contains("Tab #2"));
    let old_tab_id = exact_tab_inventory(&session)[1]["tab_id"].as_u64().unwrap();

    select_session_item(&session, session.session_name(), 3);
    session.send_stdin(b"d");
    session.wait_until("close confirmation is open", |grid| {
        grid.contains("Close tab")
    });

    session.query_cli(Action::CloseTabById { id: old_tab_id });
    tessera_integration_tests::wait_for("the original tab closes", || original.is_exited());
    session.query_cli(SessionManagementCommand::NewTab.into_action().unwrap());
    let replacement = session.expect_pty_spawn();
    session.send_stdin(&keys::ENTER);
    session.wait_until("confirmation rejects the stale target", |grid| {
        grid.contains("selected item is no longer available")
    });
    assert!(!replacement.is_exited());
    assert_eq!(exact_tab_inventory(&session).len(), 2);
    session.quit();
}

#[test]
fn sidebar_close_confirmation_rejects_a_restored_peer_tab() {
    use tessera_utils::{
        data::SessionInfo,
        ipc::{ClientToServerMsg, ServerToClientMsg},
        session_link::SessionLink,
    };

    let mut peer = TestRunner::new(SIZE)
        .with_session_name("peer")
        .with_layout(LayoutInfo::Stringified(
            SIDEBAR_LAYOUT.replace("shell-one", "peer-shell"),
        ))
        .skip_concurrency_slot()
        .start();
    peer.expect_pty_spawn();
    peer.wait_until("peer sidebar is ready", |grid| grid.contains("peer-shell"));
    peer.save_session();
    peer.wait_for_serialized_session();
    let original_id = peer.session_id();
    let original_tab = exact_tab_inventory(&peer)[0]["tab_id"].clone();
    let manifest = tessera_utils::consts::session_info_cache_file_name(&original_id);
    let original_runtime = SessionInfo::from_string(
        &std::fs::read_to_string(manifest).unwrap(),
        peer.session_name(),
    )
    .unwrap()
    .runtime_id
    .unwrap();

    let (mut session, _) = start(SIDEBAR_LAYOUT, "");
    session.wait_until("peer is listed in the sidebar", |grid| {
        sidebar_text(grid, 22).contains("peer-shell")
    });
    enter_sidebar(&session);
    session.send_stdin(b"\x1b[32;2u");
    session.wait_until("the sidebar refreshes the live peer inventory", |grid| {
        grid.contains("Sidebar shortcuts")
    });
    select_session_item(&session, peer.session_name(), 1);
    session.send_stdin(b"d");
    session.wait_until("close confirmation is open", |grid| {
        grid.contains("Close tab")
    });

    peer.quit();
    peer.resurrect(SIZE);
    let replacement = peer.expect_pty_spawn();
    assert_eq!(peer.session_id(), original_id);
    assert_eq!(exact_tab_inventory(&peer)[0]["tab_id"], original_tab);
    let mut stale_request = SessionLink::open_path(&peer.socket_path()).unwrap();
    stale_request
        .send(ClientToServerMsg::ManageSessionInRuntime {
            runtime_id: original_runtime,
            action: Some(Action::CloseTabById {
                id: original_tab.as_u64().unwrap(),
            }),
        })
        .unwrap();
    assert!(matches!(
        stale_request.recv(std::time::Duration::from_secs(2)).unwrap(),
        ServerToClientMsg::LogError { lines } if lines.iter().any(|line| line.contains("restarted"))
    ));
    session.send_stdin(&keys::ENTER);
    session.wait_until("confirmation rejects the previous runtime", |grid| {
        grid.contains("selected item is no longer available")
            || grid.contains("selected session has restarted")
    });
    assert!(!replacement.is_exited());
    assert_eq!(exact_tab_inventory(&peer).len(), 1);
    session.quit();
    peer.quit();
}

#[test]
fn sidebar_shortcuts_create_and_stop_a_live_session() {
    use tessera_utils::input::command::TerminalAction;

    let (mut session, _) = start(
        SIDEBAR_LAYOUT,
        "default_layout \"sidebar\"\ndefault_shell \"sh\"\ndefault_cwd \".\"\ndisable_session_metadata false",
    );
    ready(&session);
    let startup_directory = std::env::current_dir().unwrap();
    let parent_id = session.session_id();
    let source = session.attach_client(SIZE);
    enter_sidebar(&session);
    session.send_stdin(b"n");
    tessera_integration_tests::wait_for("sidebar starts an ordinary session switch", || {
        session.main_client().has_exited()
    });
    let switch = session.follow_switch();
    assert_eq!(switch.cwd.as_deref(), Some(startup_directory.as_path()));
    assert_ne!(session.session_id(), parent_id);
    let child = session.expect_pty_spawn();
    let Some(TerminalAction::RunCommand(shell)) = child.terminal_action() else {
        panic!("expected a shell in the new session");
    };
    assert_eq!(shell.cwd.as_deref(), Some(startup_directory.as_path()));
    child.output(b"NEW SESSION CONTENT");
    session.wait_until("new session is usable", |g| {
        g.contains("NEW SESSION CONTENT")
    });
    enter_sidebar(&session);
    session.wait_until("both live sessions are listed", |g| {
        session_rows(g, 22).len() == 2
    });
    select_session_item(&session, session.session_name(), 0);
    session.send_stdin(b"d");
    session.wait_until("session close requires confirmation", |g| {
        g.contains("Close session")
    });
    session.send_stdin(&keys::ENTER);
    tessera_integration_tests::wait_for("selected session stops", || {
        session.main_client().has_exited()
    });
    assert!(
        !source.has_exited(),
        "closing the selected session preserves its parent"
    );
    source.detach();
    session.wait_for_main_client_to_exit();
}

#[test]
fn collapsed_sidebar_rename_can_cancel_without_changing_the_name() {
    let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, "");
    ready(&zellij);
    enter_sidebar(&zellij);
    select_session_item(&zellij, zellij.session_name(), 1);
    zellij.send_stdin(&keys::SHIFT_TAB);
    terminal.wait_for_size("sidebar collapses for rename", |cols, _| cols == 116);
    zellij.send_stdin(b"r");
    zellij.wait_until("collapsed sidebar has a full rename prompt", |grid| {
        grid.contains("New tab name")
    });
    zellij.send_stdin(b"cancelled");
    zellij.send_stdin(&keys::ESC);
    zellij.wait_until("cancel restores sidebar focus", |grid| {
        !grid.contains("New tab name") && grid.cursor.is_none()
    });
    zellij.send_stdin(&keys::SHIFT_TAB);
    zellij.wait_until("original name survives cancellation", |grid| {
        sidebar_text(grid, 22).contains("shell-one")
    });
    let tabs = exact_tab_inventory(&zellij);
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0]["name"], "work");
    zellij.quit();
}

#[test]
fn attached_client_rename_keeps_prompt_completion_and_confirmation_scoped_to_its_owner() {
    let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, "");
    ready(&zellij);
    let peer = zellij.attach_client(SIZE);
    peer.wait_until("attached client sees session", |g| g.contains("shell-one"));
    peer.send_action(Action::MoveFocus {
        direction: Direction::Left,
    });
    peer.send_action(Action::SwitchToMode {
        input_mode: InputMode::Normal,
    });
    peer.wait_until("attached client focuses sidebar", |g| g.cursor.is_none());
    let text = sidebar_text(&peer.snapshot(), 22);
    let rows: Vec<_> = text.lines().collect();
    let heading = rows.iter().position(|r| r.contains("Sessions (")).unwrap();
    let target = rows
        .iter()
        .position(|r| r.contains(zellij.session_name()))
        .unwrap();
    let steps = rows[heading + 1..=target]
        .iter()
        .filter(|r| !r.trim_matches('│').trim().is_empty())
        .count()
        + 1;
    peer.send_stdin(b"\x1b[H");
    for _ in 0..steps {
        peer.send_stdin(&keys::DOWN);
    }
    peer.send_stdin(b"r");
    peer.wait_until("attached client's rename prompt appears", |g| {
        g.contains("New tab name")
    });
    assert!(!zellij.snapshot().contains("New tab name"));
    zellij.send_stdin(b"owner-one");
    terminal.wait_for_stdin("other client's input remains content input", |b| {
        b.ends_with(b"owner-one")
    });
    for _ in 0..4 {
        peer.send_stdin(b"\x7f");
    }
    peer.send_stdin(b"peer-renamed");
    peer.send_stdin(&keys::ENTER);
    peer.wait_until("attached client sees confirmed name", |g| {
        sidebar_text(g, 22).contains("peer-renamed") && !g.contains("New tab name")
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    while std::time::Instant::now() < deadline {
        assert!(!zellij.snapshot().contains("Could not confirm"),"another client's successful rename must not produce a confirmation failure on the creator");
        assert!(
            !peer.snapshot().contains("Could not confirm"),
            "the initiating client must receive its own acknowledgement: {}",
            peer.snapshot().text
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    peer.detach();
    zellij.quit();
}

#[test]
fn sidebar_manual_help_and_tmux_bindings_use_the_focused_context() {
    let config = r#"keybinds {
        shared {
            bind "Ctrl y" {
                MessagePlugin "sidebar" { name "toggle_tooltip"; }
            }
        }
        tmux clear-defaults=true {
            bind "h" { MoveFocus "Left"; SwitchToMode "Normal"; }
            bind "r" { SwitchToMode "Normal"; }
            bind "c" { MoveFocus "Right"; SwitchToMode "Normal"; }
            bind "x" { MoveFocus "Right"; CloseFocus; SwitchToMode "Normal"; }
        }
    }"#;
    let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, config);
    ready(&zellij);
    enter_sidebar(&zellij);
    select_session_item(&zellij, zellij.session_name(), 0);
    zellij.send_stdin(&keys::ctrl('y'));
    zellij.wait_until(
        "manual sidebar help lists session navigation and activation alongside local actions",
        |grid| {
            grid.contains("Rename")
                && grid.contains("Create tab")
                && grid.contains("wraps")
                && grid.contains("Activate selected")
                && grid.cursor.is_none()
        },
    );
    zellij.send_stdin(&keys::ctrl('y'));
    zellij.main_client().send_action(Action::SwitchToMode {
        input_mode: InputMode::Tmux,
    });
    zellij.wait_until("Tmux help replaces local sidebar help", |grid| {
        grid.contains("TMUX") && !grid.contains("Create tab in selected session")
    });
    zellij.send_stdin(b"xr");
    zellij.wait_until("Tmux r returns to Normal instead of renaming", |grid| {
        sidebar_text(grid, 22).contains("NORMAL")
            && !grid.contains("New session name")
            && grid.cursor.is_none()
    });
    zellij.main_client().send_action(Action::SwitchToMode {
        input_mode: InputMode::Tmux,
    });
    zellij.send_stdin(b"c");
    zellij.wait_until(
        "Tmux c moves focus to content instead of creating a tab",
        |grid| grid.cursor.is_some() && sidebar_text(grid, 22).contains("NORMAL"),
    );
    zellij.send_stdin(b"rc");
    terminal.wait_for_stdin("local shortcuts do not consume content input", |bytes| {
        bytes.ends_with(b"rc")
    });
    assert_eq!(
        exact_tab_inventory(&zellij).len(),
        1,
        "Tmux c must not also create a sidebar tab"
    );
    zellij.quit();
}

#[test]
fn tmux_sidebar_rename_captures_keys_bound_as_tmux_commands() {
    let (mut session, _) = start(SIDEBAR_LAYOUT, "");
    ready(&session);
    enter_sidebar(&session);
    select_session_item(&session, session.session_name(), 1);
    session.send_stdin(&[keys::TMUX_PREFIX, b'r']);
    session.wait_until("Tmux sidebar opens the selected tab rename prompt", |g| {
        g.contains("New tab name")
    });
    for _ in "work".chars() {
        session.send_stdin(b"\x7f");
    }
    session.send_stdin(b"cmd");
    session.send_stdin(&keys::ENTER);
    session.wait_until("command letters become the tab name", |g| {
        sidebar_text(g, 22).contains("cmd") && !g.contains("New tab name")
    });
    let tabs = exact_tab_inventory(&session);
    assert_eq!(tabs.len(), 1, "rename input must leave the tab list intact");
    assert_eq!(tabs[0]["name"], "cmd");
    session.quit();
}

#[test]
fn shift_space_shows_sidebar_help_and_content_splits_resume_after_focus_leaves() {
    let layout = SIDEBAR_LAYOUT.replace(
        "role \"sidebar\"",
        "role \"sidebar\"; contextual_help_delay_ms \"10000\"",
    );
    let (mut session, terminal) = start(&layout, "");
    ready(&session);
    enter_sidebar(&session);
    select_session_item(&session, session.session_name(), 1);
    let initial_slots = shared_bars_slots(&session);
    session.main_client().send_action(Action::SwitchToMode {
        input_mode: InputMode::Locked,
    });
    session.wait_until("sidebar enters Locked", |g| {
        sidebar_text(g, 22).contains("LOCKED")
    });
    session.send_stdin(b"\x1b[32;2u");
    session.send_stdin(&keys::SHIFT_TAB);
    terminal.wait_for_size(
        "sidebar has processed the following collapse key",
        |cols, _| cols == 116,
    );
    assert_eq!(
        shared_bars_slots(&session),
        initial_slots,
        "Shift Space leaves help closed in Locked"
    );
    session.send_stdin(&keys::SHIFT_TAB);
    terminal.wait_for_size("sidebar expands again in Locked", |cols, _| cols == 98);
    session.main_client().send_action(Action::SwitchToMode {
        input_mode: InputMode::Normal,
    });
    session.wait_until("sidebar returns to Normal", |g| {
        sidebar_text(g, 22).contains("NORMAL")
    });
    session.send_stdin(b"\x1b[32;2u");
    session.wait_until("physical Shift Space opens Normal sidebar help", |g| {
        g.contains("Create tab") && g.contains("Rename selected")
    });
    session.send_stdin(&[keys::TMUX_PREFIX]);
    session.wait_until(
        "the sidebar enters Tmux before its automatic help delay",
        |g| sidebar_text(g, 22).contains("TMUX") && !g.contains("Sidebar shortcuts"),
    );
    session.send_stdin(b"\x1b[32;2u");
    session.wait_until(
        "physical Shift Space opens focused Tmux help immediately",
        |g| {
            g.contains("Sidebar shortcuts")
                && g.contains("Create tab")
                && !g.contains("Focus pane left")
        },
    );
    let visible = shared_bars_slots(&session);
    session.send_stdin(b"\x1b[32;2u");
    assert_eq!(shared_bars_slots(&session), visible, "help stays open");
    let original_size = terminal.size();
    session.send_stdin(b"v");
    session.wait_until("a disallowed split keeps the sidebar in Tmux", |g| {
        sidebar_text(g, 22).contains("TMUX") && g.cursor.is_none()
    });
    assert_eq!(terminal.size(), original_size);
    session.send_stdin(b"l");
    session.wait_until("Right leaves the sidebar and returns to Normal", |g| {
        sidebar_text(g, 22).contains("NORMAL") && g.cursor.is_some()
    });
    session.send_stdin(&[keys::TMUX_PREFIX, b'v']);
    let split = session.expect_pty_spawn();
    split.output(b"SPLIT CONTENT");
    session.wait_until("ordinary split works with content focus", |g| {
        g.contains("SPLIT CONTENT") && sidebar_text(g, 22).contains("NORMAL")
    });
    assert_ne!(terminal.size(), original_size);
    session.quit();
}

#[test]
fn sidebar_last_content_exit_closes_all_clients() {
    let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, "");
    ready(&zellij);
    let peer = zellij.attach_client(SIZE);
    peer.wait_until("attached client sees content", |grid| {
        grid.contains("shell-one")
    });
    terminal.exit(Some(0));
    tessera_integration_tests::wait_for("last content exit closes main client", || {
        zellij.main_client().has_exited()
    });
    tessera_integration_tests::wait_for("last content exit closes attached client", || {
        peer.has_exited()
    });
    peer.wait_for_client_to_exit();
    zellij.wait_for_main_client_to_exit();
}

#[test]
fn sidebar_last_content_close_focus_and_explicit_tab_close_exit() {
    for (collapsed, close_tab) in [(false, false), (true, false), (false, true)] {
        let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, "");
        ready(&zellij);
        if collapsed {
            enter_sidebar(&zellij);
            zellij.send_stdin(&keys::SHIFT_TAB);
            terminal.wait_for_size("sidebar collapsed before close", |cols, _| cols == 116);
            zellij.main_client().send_action(Action::MoveFocus {
                direction: Direction::Right,
            });
        }
        zellij.main_client().send_action(if close_tab {
            Action::CloseTab
        } else {
            Action::CloseFocus
        });
        tessera_integration_tests::wait_for("final close exits client", || {
            zellij.main_client().has_exited()
        });
        zellij.wait_for_main_client_to_exit();
    }
}

#[test]
fn sidebar_empty_tab_closes_and_preserves_other_content_tab() {
    let (mut zellij, first) = start(SIDEBAR_LAYOUT, "");
    ready(&zellij);
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let second = zellij.expect_pty_spawn();
    second.output(b"$ SECOND");
    zellij.wait_until("second tab ready", |grid| grid.contains("SECOND"));
    second.exit(Some(0));
    zellij.wait_until("surviving first tab regains focus", |grid| {
        grid.contains("$ ") && !grid.contains("SECOND")
    });
    assert!(!zellij.main_client().has_exited());
    first.output(b"SURVIVED");
    zellij.wait_until("first content remains usable", |grid| {
        grid.contains("SURVIVED")
    });
    zellij.quit();
}

#[test]
fn sidebar_keeps_remaining_borderless_and_stacked_content() {
    for content in [
        "pane borderless=true name=\"other\"",
        "pane stacked=true { pane name=\"other\"; pane name=\"hidden\"; }",
    ] {
        let layout = SIDEBAR_LAYOUT.replace(
            "pane name=\"shell-one\" focus=true;",
            &format!("pane name=\"shell-one\" focus=true; {content};"),
        );
        let (mut zellij, first) = start(&layout, "");
        let other = zellij.expect_pty_spawn();
        other.output(b"REMAINING");
        let stacked = if content.contains("stacked") {
            let active = zellij.expect_pty_spawn();
            active.output(b"STACK ACTIVE");
            Some(active)
        } else {
            None
        };
        first.exit(Some(0));
        if let Some(active) = stacked {
            zellij.wait_until("active stack survives", |grid| {
                grid.contains("STACK ACTIVE")
            });
            active.exit(Some(0));
        }
        zellij.wait_until("remaining content stays alive", |grid| {
            grid.contains("REMAINING") && !sidebar_text(grid, 22).contains("shell-one")
        });
        assert!(!zellij.main_client().has_exited());
        zellij.quit();
    }
}

#[test]
fn sidebar_keeps_floating_content_after_last_tiled_terminal_exits() {
    let layout = SIDEBAR_LAYOUT.replace(
        "pane name=\"shell-one\" focus=true; }",
        "pane name=\"shell-one\" focus=true;\n floating_panes {\n pane name=\"floating\"\n }\n }",
    );
    let (mut zellij, first) = start(&layout, "");
    let floating = zellij.expect_pty_spawn();
    floating.output(b"FLOATING CONTENT");
    first.exit(Some(0));
    zellij.wait_until("floating content keeps tab alive", |grid| {
        grid.contains("FLOATING CONTENT") && !sidebar_text(grid, 22).contains("shell-one")
    });
    assert!(!zellij.main_client().has_exited());
    floating.exit(Some(0));
    tessera_integration_tests::wait_for("last floating content exit closes tab", || {
        zellij.main_client().has_exited()
    });
    zellij.wait_for_main_client_to_exit();
}

#[test]
fn sidebar_keeps_genuine_application_plugin_content() {
    for location in ["tessera:configuration", "sidebar"] {
        let layout = SIDEBAR_LAYOUT.replace(
            "pane name=\"shell-one\" focus=true;",
            &format!(
                "pane name=\"shell-one\" focus=true;\n pane {{\n plugin location=\"{location}\"\n }}\n"
            ),
        );
        let (mut zellij, first) = start(
            &layout,
            "plugins { sidebar location=\"tessera:configuration\"; }",
        );
        zellij.wait_until("application plugin loads", |grid| grid.contains("Settings"));
        first.exit(Some(0));
        zellij.wait_until("application plugin survives terminal exit", |grid| {
            grid.contains("unsaved change")
        });
        assert!(!zellij.main_client().has_exited());
        zellij.quit();
    }
}
const SIDEBAR_LAYOUT: &str = r#"
layout {
    default_tab_template {
        pane split_direction="vertical" {
            pane size=22 borderless=true {
                plugin location="tessera:bars" { role "sidebar"; }
            }
            children
        }
    }
    tab name="work" { pane name="shell-one" focus=true; }
}
"#;

const WITH_BARS: &str = r#"
layout {
    default_tab_template {
        pane size=1 borderless=true { plugin location="tab-bar"; }
        pane split_direction="vertical" {
            pane size=22 borderless=true {
                plugin location="tessera:bars" { role "sidebar"; }
            }
            children
        }
    }
    tab name="work" { pane name="shell-one" focus=true; }
}
"#;

const WITH_CONTEXTUAL_HELP: &str = r#"
layout {
    default_tab_template {
        pane size=1 borderless=true {
            plugin location="tab-bar" { contextual_help true; }
        }
        pane split_direction="vertical" {
            pane size=22 borderless=true {
                plugin location="tessera:bars" { role "sidebar"; }
            }
            children
        }
    }
    tab name="work" { pane name="shell-one" focus=true; }
}
"#;

fn start(layout: &str, config: &str) -> (TestSession, FakePtyHandle) {
    start_with_size(SIZE, layout, config)
}

fn start_with_size(size: Size, layout: &str, config: &str) -> (TestSession, FakePtyHandle) {
    tessera_utils::input::layout::Layout::from_kdl(
        layout,
        Some("sidebar test layout".into()),
        None,
        None,
    )
    .expect("sidebar test fixtures must parse before starting the application");
    let zellij = TestRunner::new(size)
        .with_config(config)
        .with_layout(LayoutInfo::Stringified(layout.to_owned()))
        .start();
    let terminal = zellij.expect_pty_spawn();
    terminal.disable_echo();
    terminal.output(b"$ ");
    zellij.wait_until("sidebar layout terminal is ready", |grid| {
        grid.contains("$ ")
    });
    (zellij, terminal)
}

fn sidebar_text(grid: &GridSnapshot, width: usize) -> String {
    grid.lines()
        .iter()
        .map(|line| line.chars().take(width).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn session_rows(grid: &GridSnapshot, width: usize) -> Vec<usize> {
    let text = sidebar_text(grid, width);
    let start = if width > 4 {
        let Some(heading) = text.lines().position(|line| line.contains("Sessions (")) else {
            return vec![];
        };
        heading + 1
    } else {
        4
    };
    // These fixtures use TestRunner's test-N session names and a tab named work.
    text.lines()
        .enumerate()
        .skip(start)
        .filter(|(_, line)| {
            if width > 4 {
                line.contains("test-")
            } else {
                line.starts_with('t')
            }
        })
        .map(|(row, _)| row)
        .collect()
}

#[test]
fn tab_session_native_input_skips_children_wraps_and_handles_list_changes() {
    let background = TestRunner::new(SIZE)
        .with_layout(LayoutInfo::Stringified(
            SIDEBAR_LAYOUT.replace("shell-one", "peer-shell"),
        ))
        .skip_concurrency_slot()
        .start_in_background();
    background.expect_pty_spawn().output(b"peer ready");
    let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, "");
    let grid = zellij.wait_until("both expanded session trees are displayed", |grid| {
        sidebar_text(grid, 22).contains("peer-shell") && grid.contains("shell-one")
    });
    assert_eq!(session_rows(&grid, 22).len(), 2);
    zellij.send_stdin(&keys::TAB);
    terminal.wait_for_stdin(
        "Tab retains terminal input outside sidebar focus",
        |bytes| bytes.ends_with(b"\t"),
    );
    enter_sidebar(&zellij);
    let selected = zellij.snapshot().cell_style(1, 3).background;
    for compact in [false, true] {
        let width = if compact { 4 } else { 22 };
        if compact {
            zellij.send_stdin(b"\x1b[Z");
            terminal.wait_for_size("Shift-Tab collapses without changing session", |cols, _| {
                cols == 116
            });
        }
        zellij.send_stdin(b"\x1b[H");
        for index in [0, 1, 0, 1] {
            zellij.send_stdin(&keys::TAB);
            zellij.wait_until(
                "Tab selects each session in displayed order and wraps",
                |grid| {
                    let rows = session_rows(grid, width);
                    rows.len() == 2
                        && grid.cursor.is_none()
                        && grid
                            .cell_style(usize::from(!compact), rows[index])
                            .background
                            == selected
                        && grid
                            .cell_style(usize::from(!compact), rows[1 - index])
                            .background
                            != selected
                },
            );
        }
        zellij.send_stdin(&keys::DOWN); // A tab child of the second session.
        zellij.send_stdin(&keys::TAB);
        zellij.wait_until(
            "Tab skips remaining children and wraps to the first session",
            |grid| {
                grid.cell_style(usize::from(!compact), session_rows(grid, width)[0])
                    .background
                    == selected
            },
        );
        if !compact {
            let peer = zellij.attach_client(SIZE);
            peer.send_action(Action::MoveFocus {
                direction: Direction::Left,
            });
            peer.send_action(Action::SwitchToMode {
                input_mode: InputMode::Normal,
            });
            peer.wait_until("peer focuses its own sidebar", |grid| grid.cursor.is_none());
            zellij.send_stdin(&keys::TAB);
            zellij.wait_until("first client selects second session", |grid| {
                grid.cell_style(1, session_rows(grid, 22)[1]).background == selected
            });
            peer.send_stdin(&keys::TAB);
            peer.wait_until(
                "peer starts from its independent Status selection",
                |grid| grid.cell_style(1, session_rows(grid, 22)[0]).background == selected,
            );
            assert_eq!(
                zellij
                    .snapshot()
                    .cell_style(1, session_rows(&zellij.snapshot(), 22)[1])
                    .background,
                selected
            );
            peer.detach();
        }
    }
    zellij.send_stdin(b"\x1b[Z");
    terminal.wait_for_size("return to full sidebar for inventory update", |cols, _| {
        cols == 98
    });
    zellij.wait_until(
        "expanded inventory is rendered before selecting a removal target",
        |grid| session_rows(grid, 22).len() == 2,
    );
    select_session_item(&zellij, zellij.session_name(), 0);
    let current_row = sidebar_text(&zellij.snapshot(), 22)
        .lines()
        .position(|line| line.contains(zellij.session_name()))
        .unwrap();
    zellij.wait_until(
        "current session is selected before opening its rename modal",
        |grid| grid.cell_style(1, current_row).background == selected,
    );
    zellij.send_stdin(b"r");
    zellij.wait_until("rename modal opens on selected session", |grid| {
        grid.contains("New session name")
    });
    zellij.send_stdin(&keys::TAB);
    zellij.send_stdin(&keys::ESC);
    zellij.wait_until(
        "Tab in rename modal leaves sidebar session selection intact",
        |grid| {
            !grid.contains("New session name")
                && grid.cursor.is_none()
                && session_rows(grid, 22).len() == 2
                && grid.cell_style(1, current_row).background == selected
        },
    );
    select_session_item(&zellij, background.session_name(), 0);
    let mut peer = background.attach(SIZE);
    peer.wait_until(
        "background client is ready before its session is removed",
        |grid| grid.contains("peer-shell") && grid.cursor.is_some(),
    );
    peer.kill_session();
    zellij.wait_until(
        "removed session disappears from the actual native tree",
        |grid| !sidebar_text(grid, 22).contains("peer-shell") && session_rows(grid, 22).len() == 1,
    );
    for _ in 0..3 {
        zellij.send_stdin(&keys::TAB);
        zellij.wait_until("single remaining session stays selected", |grid| {
            grid.cell_style(1, session_rows(grid, 22)[0]).background == selected
                && grid.cursor.is_none()
        });
    }
    zellij.send_stdin(&keys::ENTER);
    assert_terminal_focus(&zellij, &terminal, 'a');
    zellij.quit();
}

#[test]
fn tab_session_configured_normal_and_tmux_bindings_keep_precedence() {
    let config = r#"keybinds {
        normal {
            bind "Tab" { MoveFocus "Right"; }
        }
        tmux {
            bind "Tab" { MoveFocus "Right"; SwitchToMode "Normal"; }
        }
    }"#;
    let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, config);
    ready(&zellij);
    for mode in [InputMode::Normal, InputMode::Tmux] {
        enter_sidebar(&zellij);
        zellij
            .main_client()
            .send_action(Action::SwitchToMode { input_mode: mode });
        zellij.send_stdin(&keys::TAB);
        assert_terminal_focus(&zellij, &terminal, 'b');
    }
    zellij.quit();
}

fn start_with_auto_collapse(size: Size, threshold: Option<&str>) -> (TestSession, FakePtyHandle) {
    let layout = SIDEBAR_LAYOUT.replace(
        "plugin location=\"tessera:bars\" { role \"sidebar\"; }",
        "plugin location=\"sidebar\";",
    );
    let option = threshold
        .map(|value| format!("auto_collapse_below \"{value}\";"))
        .unwrap_or_default();
    let config = format!(
        "plugins {{\n sidebar location=\"tessera:bars\" {{\n role \"sidebar\"\n {option}\n }}\n}}\n"
    );
    let zellij = TestRunner::new(size)
        .with_config(&config)
        .with_layout(LayoutInfo::Stringified(layout))
        .start();
    let terminal = zellij.expect_pty_spawn();
    terminal.disable_echo();
    terminal.output(b"$ ");
    zellij.wait_until("configured sidebar terminal starts", |grid| {
        grid.contains("$ ")
    });
    (zellij, terminal)
}

#[test]
fn automatic_sidebar_collapses_narrow_startup() {
    let (mut zellij, terminal) = start_with_auto_collapse(Size { cols: 52, rows: 24 }, Some("80"));
    terminal.wait_for_size("automatic collapse reclaims terminal columns", |cols, _| {
        cols == 48
    });
    zellij.wait_until("narrow opening renders the existing compact rail", |grid| {
        sidebar_text(grid, 4).contains("[N]│") && sidebar_text(grid, 4).contains("s:")
    });
    zellij.quit();
}

#[test]
fn automatic_sidebar_preserves_wide_boundary_and_opt_out_openings() {
    for (columns, value) in [
        (120, Some("80")),
        (80, Some("80")),
        (52, None),
        (52, Some("0")),
        (52, Some("invalid")),
    ] {
        let (mut zellij, terminal) = start_with_auto_collapse(
            Size {
                cols: columns,
                rows: 24,
            },
            value,
        );
        terminal.wait_for_size(
            "nonqualifying opening retains expanded geometry",
            |cols, _| usize::from(cols) == columns - 22,
        );
        ready(&zellij);
        zellij.quit();
    }
}

#[test]
fn automatic_sidebar_applies_on_narrow_attachment_and_preserves_manual_override() {
    let (mut zellij, terminal) = start_with_auto_collapse(SIZE, Some("80"));
    ready(&zellij);
    let peer = zellij.attach_client(Size { cols: 52, rows: 24 });
    terminal.wait_for_size(
        "narrow attachment collapses shared sidebar geometry",
        |cols, _| cols == 48,
    );
    peer.wait_until("attached narrow client sees the rail", |grid| {
        sidebar_text(grid, 4).contains("[N]│")
    });
    peer.send_action(Action::MoveFocus {
        direction: Direction::Left,
    });
    peer.wait_until("peer focuses sidebar", |grid| grid.cursor.is_none());
    peer.send_stdin(&keys::SHIFT_TAB);
    terminal.wait_for_size(
        "manual expansion is available after auto-collapse",
        |cols, _| cols == 30,
    );
    peer.wait_until("manual expansion is drawn", |grid| {
        sidebar_text(grid, 22).contains("NORMAL")
    });
    peer.resize(Size { cols: 54, rows: 24 });
    terminal.wait_for_size(
        "subsequent narrow resize preserves manual expansion",
        |cols, _| cols == 32,
    );
    peer.wait_until("resized opening remains expanded", |grid| {
        sidebar_text(grid, 22).contains("NORMAL")
    });
    peer.send_action(Action::MoveFocus {
        direction: Direction::Left,
    });
    peer.wait_until(
        "peer focuses sidebar for manual collapse after resize",
        |grid| grid.cursor.is_none(),
    );
    peer.send_stdin(&keys::SHIFT_TAB);
    terminal.wait_for_size("manual collapse still works", |cols, _| cols == 50);
    zellij.kill_session();
    peer.wait_for_client_to_exit();
}

#[test]
fn automatic_sidebar_uses_opening_width_for_new_tabs_not_continuous_resize() {
    let (mut zellij, first) = start_with_auto_collapse(SIZE, Some("80"));
    ready(&zellij);
    zellij.resize(Size { cols: 52, rows: 24 });
    first.wait_for_size(
        "old opening does not automatically collapse on resize",
        |cols, _| cols == 30,
    );
    ready(&zellij);
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let second = zellij.expect_pty_spawn();
    second.output(b"$ NEW");
    second.wait_for_size("new narrow tab opens collapsed", |cols, _| cols == 48);
    zellij.wait_until("new tab renders the compact sidebar", |grid| {
        sidebar_text(grid, 4).contains("[N]│")
    });
    zellij.quit();
}

fn ready(zellij: &TestSession) -> GridSnapshot {
    zellij.wait_until("sidebar lists its content", |grid| {
        let text = sidebar_text(grid, 22);
        text.contains("NORMAL") && text.contains("shell-one")
    })
}

fn enter_sidebar(zellij: &TestSession) {
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'h']);
    zellij.wait_until("pane navigation reaches sidebar", |grid| {
        sidebar_text(grid, 22).contains("NORMAL") && grid.cursor.is_none()
    });
}

fn assert_terminal_focus(zellij: &TestSession, terminal: &FakePtyHandle, marker: char) {
    zellij.main_client().send_action(Action::SwitchToMode {
        input_mode: InputMode::Normal,
    });
    zellij.wait_until(
        "activation focuses content with a visible terminal cursor",
        |grid| grid.cursor.is_some(),
    );
    zellij.send_stdin(&keys::key(marker));
    terminal.wait_for_stdin("sidebar activation returns to the content pane", |bytes| {
        bytes.ends_with(&[marker as u8])
    });
}

#[test]
fn sidebar_runs_without_horizontal_bars_and_lists_the_content_tree() {
    let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, "");
    let grid = ready(&zellij);
    let text = sidebar_text(&grid, 22);
    assert!(
        text.contains("NORMAL"),
        "sidebar mode is missing:\n{}",
        grid.text
    );
    assert!(text.contains("work"), "tab is missing:\n{}", grid.text);
    assert!(
        text.contains("shell-one"),
        "pane is missing:\n{}",
        grid.text
    );
    assert!(
        text.lines().next().unwrap().starts_with("┌"),
        "sidebar needs its own frame: {text}"
    );
    assert!(
        text.contains("Status:")
            && text.contains("working")
            && text.contains("running")
            && text.contains("Sessions (1)")
    );
    assert!(!grid.tab_bar_appears());

    terminal.wait_for_size("content receives the sidebar remainder", |cols, _| {
        cols == 98
    });
    zellij.quit();
}

#[test]
fn keyboard_collapse_returns_exact_columns_and_expansion_restores_them() {
    let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, "");
    ready(&zellij);
    terminal.wait_for_size("expanded content width", |cols, _| cols == 98);
    enter_sidebar(&zellij);
    zellij.send_stdin(&keys::SHIFT_TAB);
    terminal.wait_for_size(
        "collapsed sidebar gives back eighteen columns",
        |cols, _| cols == 116,
    );
    let compact = zellij.wait_until("compact bracketed mode", |grid| {
        sidebar_text(grid, 4).contains("[N]│")
    });
    let text = sidebar_text(&compact, 3);
    assert!(!text.contains("shell-one"));
    assert!(
        text.lines()
            .any(|line| line.trim() == "w1*" || line.trim() == "w1"),
        "compact tab initial and number missing:\n{text}"
    );
    zellij.send_stdin(&keys::SHIFT_TAB);
    terminal.wait_for_size("expansion reserves twenty-two columns again", |cols, _| {
        cols == 98
    });
    ready(&zellij);
    zellij.main_client().send_action(Action::MoveFocus {
        direction: Direction::Right,
    });
    assert_terminal_focus(&zellij, &terminal, 'x');
    zellij.quit();
}

#[test]
fn enter_on_current_session_and_tab_returns_to_content_in_both_widths() {
    for compact in [false, true] {
        let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, "");
        ready(&zellij);
        enter_sidebar(&zellij);
        if compact {
            zellij.send_stdin(&keys::SHIFT_TAB);
            terminal.wait_for_size("compact before selecting a session", |cols, _| cols == 116);
        }
        zellij.send_stdin(&keys::DOWN); // Inbox -> current session.
        zellij.send_stdin(&keys::ENTER);
        assert_terminal_focus(&zellij, &terminal, 's');
        zellij.main_client().send_action(Action::MoveFocus {
            direction: Direction::Left,
        });
        zellij.wait_until("tab selection has sidebar focus", |grid| {
            grid.cursor.is_none()
        });
        zellij.send_stdin(&keys::DOWN); // Session -> its tab.
        zellij.send_stdin(&keys::ENTER);
        assert_terminal_focus(&zellij, &terminal, 't');
        zellij.quit();
    }
}

#[test]
fn remapped_pane_keys_navigate_the_sidebar_and_enter_activates() {
    let config = r#"
keybinds {
    normal {
        bind "Ctrl p" { SwitchToMode "Pane"; }
    }
    pane {
        bind "d" { MoveFocus "Down"; }
        bind "u" { MoveFocus "Up"; }
        bind "Enter" { SwitchToMode "Normal"; }
    }
}
"#;
    for compact in [false, true] {
        let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, config);
        ready(&zellij);
        enter_sidebar(&zellij);
        if compact {
            zellij.send_stdin(&keys::SHIFT_TAB);
            terminal.wait_for_size("remapped keys also work compact", |cols, _| cols == 116);
            zellij.wait_until("compact sidebar has rendered", |grid| {
                sidebar_text(grid, 4).contains("[N]│")
            });
        }
        zellij.send_stdin(&keys::ctrl('p'));
        let pane_mode = zellij.wait_until("sidebar is in pane mode", |grid| {
            if compact {
                sidebar_text(grid, 4).contains("[P]│")
            } else {
                sidebar_text(grid, 22).contains("PANE")
            }
        });
        let width = if compact { 4 } else { 22 };
        let column = usize::from(!compact);
        let inbox_row = if compact { 1 } else { 3 };
        let selected = pane_mode.cell_style(column, inbox_row).background;
        for (key, tab_selected, description) in [
            ('d', false, "remapped Down selects the session"),
            ('d', true, "remapped Down selects the tab"),
            ('u', false, "remapped Up returns to the session"),
        ] {
            zellij.send_stdin(&keys::key(key));
            zellij.wait_until(description, |grid| {
                let rows = session_rows(grid, width);
                let Some(&session_row) = rows.first() else {
                    return false;
                };
                let row = session_row + usize::from(tab_selected);
                grid.cell_style(column, row).background == selected
                    && grid.cell_style(column, inbox_row).background != selected
            });
        }
        zellij.send_stdin(&keys::ENTER);
        zellij.wait_until(
            "remapped Enter focuses the terminal in normal mode",
            |grid| {
                grid.cursor.is_some()
                    && if compact {
                        sidebar_text(grid, 4).contains("[N]│")
                    } else {
                        sidebar_text(grid, 22).contains("NORMAL")
                    }
            },
        );
        zellij.send_stdin(&keys::key('r'));
        terminal.wait_for_stdin("the terminal receives input after Enter", |bytes| {
            bytes.ends_with(b"r")
        });
        zellij.quit();
    }
}

#[test]
fn lowercase_o_opens_the_session_manager_only_from_the_sidebar() {
    let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, "");
    ready(&zellij);
    zellij.wait_until("the content terminal is focused", |grid| {
        grid.cursor.is_some()
    });
    zellij.send_stdin(b"o");
    terminal.wait_for_stdin("the terminal receives ordinary lowercase o", |bytes| {
        bytes == b"o"
    });

    enter_sidebar(&zellij);
    select_session_item(&zellij, zellij.session_name(), 0);
    zellij.send_stdin(b"o");
    zellij.wait_until(
        "lowercase o opens the Session Manager's Sessions view",
        |grid| grid.contains("Status (0) │ Sessions (") && grid.contains("Session: _"),
    );
    zellij.kill_session();
}

#[test]
fn enter_on_inbox_opens_the_full_session_manager() {
    for compact in [false, true] {
        let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, "");
        ready(&zellij);
        enter_sidebar(&zellij);
        if compact {
            zellij.send_stdin(&keys::SHIFT_TAB);
            terminal.wait_for_size("compact inbox activation", |cols, _| cols == 116);
        }
        zellij.send_stdin(&keys::ENTER);
        let grid = zellij.wait_until("full inbox/session manager is open", |grid| {
            grid.contains("Sessions") && grid.contains("Nothing in Status")
        });
        assert!(
            grid.contains("Status (0)"),
            "Status heading is missing:\n{}",
            grid.text
        );
        zellij.kill_session();
    }
}

#[test]
fn sidebar_coexists_with_bars_and_remains_at_the_left_during_fullscreen_and_resize() {
    let (mut zellij, terminal) = start(WITH_BARS, "");
    ready(&zellij);
    zellij.wait_until("top tab bar shows the app and tab names", |grid| {
        grid.lines()
            .first()
            .is_some_and(|line| line.contains("Tessera") && line.contains("work"))
    });

    terminal.wait_for_size(
        "combined layout reserves only a top row and sidebar columns",
        |cols, rows| cols == 98 && usize::from(rows) == SIZE.rows - 1,
    );
    zellij
        .main_client()
        .send_action(Action::ToggleFocusFullscreen);
    terminal.wait_for_size("fullscreen content excludes the sidebar", |cols, _| {
        cols == 98
    });
    assert!(sidebar_text(&zellij.snapshot(), 22).contains("NORMAL"));
    zellij.resize(Size {
        cols: 140,
        rows: 30,
    });
    terminal.wait_for_size("resizing keeps twenty-two sidebar columns", |cols, _| {
        cols == 118
    });
    assert!(sidebar_text(&zellij.snapshot(), 22).contains("NORMAL"));
    zellij
        .main_client()
        .send_action(Action::ToggleFocusFullscreen);
    terminal.wait_for_size("leaving fullscreen restores content frame", |cols, _| {
        cols == 118
    });
    zellij.quit();
}

#[test]
fn live_attention_marks_the_pane_and_inbox_without_a_top_bar() {
    let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, "session_indicator true");
    ready(&zellij);
    terminal.output(b"\x1b]7501;state=blocked:kind=question\x1b\\");
    zellij.wait_until("sidebar pane shows it needs input", |grid| {
        sidebar_text(grid, 22)
            .lines()
            .any(|line| line.contains("shell-one") && line.contains('!'))
    });
    zellij.wait_until(
        "sidebar separates working, running and input urgency",
        |grid| {
            let text = sidebar_text(grid, 22);
            text.contains("0 working")
                && text.contains("1 running")
                && text.contains("1 need input")
        },
    );
    enter_sidebar(&zellij);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("full inbox contains the blocked pane", |grid| {
        grid.contains("Status (1)") && grid.contains("shell-one")
    });
    zellij.kill_session();
}

#[test]
fn new_tabs_keep_the_sidebar_and_enter_on_a_pane_selects_that_pane() {
    let (mut zellij, first) = start(SIDEBAR_LAYOUT, "");
    ready(&zellij);
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let second = zellij.expect_pty_spawn();
    second.disable_echo();
    second.output(b"$ SECOND");
    second.wait_for_size("new tab retains its sidebar", |cols, _| cols == 98);
    zellij.wait_until("second tab and sidebar are drawn", |grid| {
        grid.contains("SECOND") && sidebar_text(grid, 22).contains("work")
    });
    enter_sidebar(&zellij);
    zellij.send_stdin(&keys::DOWN); // Current session.
    zellij.send_stdin(&keys::DOWN); // First tab.
    zellij.send_stdin(&keys::DOWN); // First pane.
    zellij.send_stdin(&keys::ENTER);
    assert_terminal_focus(&zellij, &first, 'p');
    zellij.wait_until("first tab is now active", |grid| {
        !grid.contains("SECOND") && grid.contains("shell-one")
    });
    zellij.quit();
}

#[test]
fn detached_sessions_include_their_tabs_and_panes_and_can_be_activated() {
    let remote_layout = SIDEBAR_LAYOUT
        .replace("work", "remote-tab")
        .replace("shell-one", "remote-shell");
    let background = TestRunner::new(SIZE)
        .with_config("session_indicator true")
        .with_layout(LayoutInfo::Stringified(remote_layout))
        .skip_concurrency_slot()
        .start_in_background();
    let remote = background.expect_pty_spawn();
    remote.disable_echo();
    remote.output(b"$ REMOTE");
    remote.output(b"\x1b]7501;state=blocked:kind=question\x1b\\");
    let (mut zellij, _) = start(SIDEBAR_LAYOUT, "session_indicator true");
    let grid = zellij.wait_until("sidebar lists detached session content", |grid| {
        let text = sidebar_text(grid, 22);
        text.contains("remote-tab")
            && text
                .lines()
                .any(|line| line.contains("remote-shell") && line.contains('!'))
            && text.contains("shell-one")
    });
    let lines = sidebar_text(&grid, 22);
    let lines: Vec<_> = lines.lines().collect();
    let remote_row = lines
        .iter()
        .position(|line| line.contains("remote-shell"))
        .unwrap();
    let heading = lines
        .iter()
        .position(|line| line.contains("Sessions ("))
        .unwrap();
    let steps = lines[heading + 1..=remote_row]
        .iter()
        .filter(|line| !line.trim_matches('│').trim().is_empty())
        .count();
    enter_sidebar(&zellij);
    zellij.send_stdin(b"\x1b[H");
    for _ in 0..steps {
        zellij.send_stdin(&keys::DOWN);
    }
    zellij.send_stdin(&keys::ENTER);
    let (destination, previous_session) = zellij.follow_switch_into(background);
    assert_eq!(destination.pane_id, Some((remote.terminal_id(), false)));
    zellij.wait_until("selected remote pane is shown", |grid| {
        grid.contains("REMOTE")
    });
    assert_terminal_focus(&zellij, &remote, 'z');
    zellij.quit();
    // Switching intentionally leaves the source session running. Reap this test's
    // detached source so the next test's "all running sessions" tree is isolated.
    let mut previous = previous_session.attach(SIZE);
    previous.wait_until("source session is attached for cleanup", |grid| {
        grid.contains("$ ")
    });
    previous.kill_session();
}

#[test]
fn bundled_sidebar_layout_keeps_other_client_selection_independent_and_shared_width() {
    let mut zellij = TestRunner::new(SIZE)
        .with_layout(LayoutInfo::BuiltIn("sidebar".into()))
        .start();
    let terminal = zellij.expect_pty_spawn();
    terminal.disable_echo();
    terminal.output(b"$ ");
    zellij.wait_until("bundled sidebar starts", |grid| {
        sidebar_text(grid, 22).contains("NORMAL")
    });
    let peer = zellij.attach_client(SIZE);
    peer.wait_until("peer sees sidebar", |grid| {
        sidebar_text(grid, 22).contains("NORMAL")
    });
    enter_sidebar(&zellij);
    zellij.send_stdin(&keys::DOWN); // First client's cursor is on session.
    zellij.send_stdin(&keys::SHIFT_TAB);
    terminal.wait_for_size("both clients share compact geometry", |cols, _| cols == 116);
    peer.wait_until("peer renders compact rail too", |grid| {
        sidebar_text(grid, 4).contains("[N]│")
    });
    peer.send_action(Action::MoveFocus {
        direction: Direction::Left,
    });
    peer.wait_until("peer enters its sidebar", |grid| grid.cursor.is_none());
    peer.send_stdin(&keys::ENTER); // Peer's cursor remains on Inbox.
    peer.wait_until("peer independent cursor opens manager", |grid| {
        grid.contains("Sessions") && grid.contains("Nothing in Status")
    });
    zellij.send_stdin(&keys::ENTER); // First client's cursor remains on session.
    assert_terminal_focus(&zellij, &terminal, 'c');
    zellij.kill_session();
    peer.wait_for_client_to_exit();
}

#[test]
fn expansion_that_cannot_fit_preserves_the_rail_and_the_next_toggle_can_retry() {
    let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, "");
    ready(&zellij);
    enter_sidebar(&zellij);
    zellij.send_stdin(&keys::SHIFT_TAB);
    terminal.wait_for_size("compact before narrow resize", |cols, _| cols == 116);
    zellij.resize(Size { cols: 20, rows: 24 });
    terminal.wait_for_size("narrow window leaves usable content", |cols, _| cols == 16);
    let inbox = zellij.snapshot().cell_style(2, 1);
    zellij.send_stdin(&keys::SHIFT_TAB);
    // The existing rail is already visible before Tab is processed. A later
    // selection frame proves the rejected request ran before we resize again.
    zellij.send_stdin(&keys::DOWN);
    let grid = zellij.wait_until(
        "rejected expansion is processed while the window is narrow",
        |grid| sidebar_text(grid, 3).contains("[N]") && grid.cell_style(2, 1) != inbox,
    );
    assert!(sidebar_text(&grid, 3).contains("[N]"));
    terminal.wait_for_size("rejected expansion keeps content geometry", |cols, _| {
        cols == 16
    });
    zellij.resize(SIZE);
    terminal.wait_for_size("growing window retains compact geometry", |cols, _| {
        cols == 116
    });
    zellij.send_stdin(&keys::SHIFT_TAB);
    terminal.wait_for_size("next toggle retries expansion", |cols, _| cols == 98);
    ready(&zellij);
    zellij.quit();
}

#[test]
fn each_client_returns_to_its_own_content_pane_from_the_sidebar() {
    let layout = SIDEBAR_LAYOUT.replace(
        "pane name=\"shell-one\" focus=true;",
        "pane split_direction=\"horizontal\" { pane name=\"shell-one\" focus=true; pane name=\"shell-two\"; };",
    );
    let (mut zellij, first) = start(&layout, "mirror_session false");
    let second = zellij.expect_pty_spawn();
    second.disable_echo();
    second.output(b"$ SECOND");
    ready(&zellij);
    let peer = zellij.attach_client(SIZE);
    peer.wait_until("peer sees both content panes", |grid| {
        grid.contains("SECOND")
    });
    peer.send_action(Action::FocusPaneByPaneId {
        pane_id: tessera_utils::data::PaneId::Terminal(second.terminal_id()),
    });
    peer.wait_until("peer focus moves to the second content pane", |grid| {
        grid.cursor.is_some_and(|cursor| {
            grid.position_of("SECOND")
                .is_some_and(|(_, row)| cursor.y == row)
        })
    });
    peer.send_stdin(&keys::key('b'));
    second.wait_for_stdin("peer focuses second content pane", |bytes| {
        bytes.ends_with(b"b")
    });
    zellij.main_client().send_action(Action::FocusPaneByPaneId {
        pane_id: tessera_utils::data::PaneId::Terminal(first.terminal_id()),
    });
    zellij.send_stdin(&keys::key('a'));
    first.wait_for_stdin("main client keeps first content pane", |bytes| {
        bytes.ends_with(b"a")
    });
    peer.send_action(Action::MoveFocus {
        direction: Direction::Left,
    });
    peer.wait_until("peer leaves content for sidebar", |grid| {
        grid.cursor.is_none()
    });
    peer.send_stdin(&keys::DOWN); // Inbox -> current session.
    peer.send_stdin(&keys::ENTER);
    peer.wait_until("peer returns from sidebar to content", |grid| {
        grid.cursor.is_some()
    });
    peer.send_stdin(&keys::key('c'));
    second.wait_for_stdin("peer session activation returns to its own pane", |bytes| {
        bytes.ends_with(b"bc")
    });
    zellij.send_stdin(&keys::key('d'));
    first.wait_for_stdin("other client's focus is unchanged", |bytes| {
        bytes.ends_with(b"ad")
    });
    peer.quit();
    zellij.quit();
}

#[test]
fn contextual_help_follows_focus_in_a_combined_sidebar_and_top_bar_layout() {
    let (mut zellij, terminal) = start(WITH_CONTEXTUAL_HELP, "");
    ready(&zellij);
    let initial_size = terminal.wait_for_size("terminal fits beside both bars", |cols, rows| {
        cols == 98 && usize::from(rows) == SIZE.rows - 1
    });
    let toggle_help = b"\x1b[32;6u";

    zellij.send_stdin(toggle_help);
    zellij.wait_until("content has global keybinding help", |grid| {
        grid.contains("┌ NORMAL") && grid.contains("Enter Tmux mode")
    });
    assert_eq!(terminal.size(), Some(initial_size));
    zellij.send_stdin(toggle_help);
    enter_sidebar(&zellij);

    zellij.send_stdin(toggle_help);
    zellij.wait_until("focused sidebar has its own help", |grid| {
        grid.contains("┌ SIDEBAR")
            && grid.contains("Activate selected")
            && !grid.contains("Enter Tmux mode")
    });
    assert_eq!(terminal.size(), Some(initial_size));
    zellij.send_stdin(toggle_help);
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'l']);
    zellij.wait_until("focus returns to the terminal", |grid| {
        grid.cursor.is_some() && !grid.contains("┌ SIDEBAR")
    });
    zellij.send_stdin(&[keys::TMUX_PREFIX]);
    zellij.wait_until(
        "the top bar provides contextual help for the command mode",
        |grid| grid.contains("│ TMUX") && grid.contains("Focus pane left"),
    );
    assert_eq!(terminal.size(), Some(initial_size));
    zellij.quit();
}

const ALT_PAGE_DOWN: &[u8] = b"\x1b[6;3~";
const ALT_PAGE_UP: &[u8] = b"\x1b[5;3~";
const SIDEBAR_HELP: &[u8] = b"\x1b[32;2u";

fn shortcut_row<'a>(grid: &'a GridSnapshot, label: &str) -> Option<&'a str> {
    grid.text.lines().find(|line| line.contains(label))
}

fn help_range(grid: &GridSnapshot) -> Option<(usize, usize, usize)> {
    let range = regex::Regex::new(r"(\d+)-(\d+)/(\d+)").unwrap();
    let captures = range.captures(&grid.text)?;
    Some((
        captures[1].parse().ok()?,
        captures[2].parse().ok()?,
        captures[3].parse().ok()?,
    ))
}

fn session_sidebar_row(grid: &GridSnapshot, session_name: &str) -> usize {
    let sidebar = sidebar_text(grid, 22);
    session_rows(grid, 22)
        .into_iter()
        .find(|row| sidebar.lines().nth(*row).unwrap().contains(session_name))
        .expect("the session row appears in the sidebar")
}

#[test]
fn normal_sidebar_help_follows_physical_movement_and_reloaded_bindings() {
    let layout = WITH_CONTEXTUAL_HELP.replace(
        "role \"sidebar\";",
        "role \"sidebar\"; toggle_key \"Alt PageDown\";",
    );
    let (mut session, terminal) = start(
        &layout,
        r#"mouse_mode true
keybinds {
    normal {
        bind "Ctrl y" "Alt PageDown" { MoveFocus "Down"; }
        bind "Ctrl z" { MoveFocus "Down"; WriteChars "compound"; }
    }
}"#,
    );
    ready(&session);
    enter_sidebar(&session);
    session.send_stdin(b"\x1b[H");
    session.send_stdin(SIDEBAR_HELP);
    let label = "Select next sidebar item";
    let initial = session.wait_until("the focused sidebar shows its movement help", |grid| {
        grid.contains("┌ SIDEBAR") && shortcut_row(grid, label).is_some()
    });
    let session_name = session.session_name();
    let session_row = session_sidebar_row(&initial, session_name);
    let unselected = initial.cell_style(1, session_row).background;
    session.send_stdin(&keys::ctrl('y'));
    session.wait_until("physical Ctrl+y selects the same session row", |grid| {
        grid.cell_style(1, session_row).background != unselected
    });
    session.send_stdin(&keys::ENTER);
    assert_terminal_focus(&session, &terminal, 'a');
    assert!(
        shortcut_row(&initial, label).unwrap().contains("Ctrl y"),
        "Ctrl+y dispatched movement but its physical key was absent from the help:\n{}",
        initial.text
    );
    assert!(shortcut_row(&initial, label).unwrap().contains("Alt PgDn"));
    assert!(!shortcut_row(&initial, label).unwrap().contains("Ctrl z"));
    assert!(!initial.contains("Alt-PgDn"));
    assert!(!initial.contains("Toggle sidebar width"));

    enter_sidebar(&session);
    session.send_stdin(b"\x1b[H");
    session.send_stdin(SIDEBAR_HELP);
    let reopened = session.wait_until("sidebar help is reopened on Status", |grid| {
        grid.cell_style(1, session_row).background == unselected
            && grid.contains("┌ SIDEBAR")
            && shortcut_row(grid, label).is_some_and(|r| r.contains("Ctrl y"))
    });
    session.send_stdin(ALT_PAGE_DOWN);
    session.wait_until(
        "the explicit global movement binding retains precedence",
        |grid| {
            grid.contains("┌ SIDEBAR")
                && shortcut_row(grid, label).is_some_and(|r| r.contains("Ctrl y"))
                && grid.cell_style(1, session_row).background != unselected
                && help_range(grid).map(|(first, _, _)| first)
                    == help_range(&reopened).map(|(first, _, _)| first)
        },
    );
    assert_eq!(
        terminal.size().unwrap().0,
        98,
        "bound Alt+PageDown does not toggle width"
    );
    session.send_stdin(b"\x1b[H");
    let before_click = session.wait_until("Home restores Status without closing help", |grid| {
        grid.contains("┌ SIDEBAR") && grid.cell_style(1, session_row).background == unselected
    });
    let (column, line) = before_click.position_of(label).unwrap();
    click(&session, column, line);
    let path = session.config_file_path().unwrap();
    let original = std::fs::read_to_string(&path).unwrap();
    let changed = original.replace(
        "bind \"Ctrl y\" \"Alt PageDown\"",
        "unbind \"Alt PageDown\"; bind \"Ctrl u\"",
    );
    assert_ne!(original, changed);
    let replacement = path.with_extension("replacement.kdl");
    std::fs::write(&replacement, changed).unwrap();
    std::fs::rename(&replacement, &path).unwrap();
    session.wait_until(
        "the visible help reflects the reloaded physical bindings",
        |grid| {
            grid.contains("┌ SIDEBAR")
                && shortcut_row(grid, label)
                    .is_some_and(|row| row.contains("Ctrl u") && !row.contains("Ctrl y"))
                && shortcut_row(grid, "Toggle sidebar width")
                    .is_some_and(|row| row.contains("Alt PgDn"))
                && grid.cell_style(1, session_row).background == unselected
        },
    );
    session.send_stdin(&keys::ctrl('u'));
    session.wait_until(
        "the reloaded movement binding selects the session",
        |grid| {
            grid.contains("┌ SIDEBAR") && grid.cell_style(1, session_row).background != unselected
        },
    );
    session.send_stdin(ALT_PAGE_DOWN);
    terminal.wait_for_size(
        "after reload the freed chord dispatches to width",
        |cols, _| cols == 116,
    );
    session.quit();
}

#[test]
fn a_resolved_arrow_binding_does_not_trigger_a_sidebar_width_key() {
    let layout = SIDEBAR_LAYOUT.replace(
        "role \"sidebar\";",
        "role \"sidebar\"; toggle_key \"Down\";",
    );
    let (mut session, terminal) = start(
        &layout,
        r#"keybinds { normal { bind "Ctrl y" { MoveFocus "Down"; }; }; }"#,
    );
    ready(&session);
    enter_sidebar(&session);
    session.send_stdin(b"\x1b[H");
    let before = session.snapshot();
    let session_row = session_sidebar_row(&before, session.session_name());
    let unselected = before.cell_style(2, session_row);
    session.send_stdin(&keys::ctrl('y'));
    session.wait_until(
        "the resolved movement selects the session instead of collapsing",
        |grid| {
            sidebar_text(grid, 22).contains("NORMAL")
                && grid.cell_style(2, session_row) != unselected
        },
    );
    assert_eq!(terminal.size().unwrap().0, 98);
    session.send_stdin(&keys::DOWN);
    terminal.wait_for_size("the physical width key can still collapse", |cols, _| {
        cols == 116
    });
    session.quit();
}

fn sidebar_width_and_paging_use_focused_context(rows: usize, overflow: bool) {
    let layout = WITH_CONTEXTUAL_HELP.replace(
        "role \"sidebar\";",
        "role \"sidebar\"; toggle_key \"Alt PageDown\";",
    );
    // Use distinct executable bindings so the short content view really pages.
    let config = if overflow {
        r#"mouse_mode true
keybinds {
    normal {
        bind "Alt a" { NewTab; }
        bind "Alt b" { NewPane; }
        bind "Alt d" { Detach; }
        bind "Alt f" { ToggleFocusFullscreen; }
        bind "Alt r" { TogglePaneFrames; }
        bind "Alt s" { SwitchToMode "Scroll"; }
    }
}"#
    } else {
        "mouse_mode true"
    };
    let (mut session, terminal) = start_with_size(Size { cols: 120, rows }, &layout, config);
    if overflow {
        session.wait_until("sidebar shows Normal and the shell", |grid| {
            sidebar_text(grid, 22).contains("NORMAL") && grid.contains("$ ")
        });
    } else {
        ready(&session);
    }
    enter_sidebar(&session);
    session.send_stdin(SIDEBAR_HELP);
    let initial = session.wait_until("sidebar help displays the requested page shape", |grid| {
        grid.contains("┌ SIDEBAR")
            && help_range(grid)
                .is_some_and(|(first, last, total)| first == 1 && (last < total) == overflow)
    });
    session.send_stdin(ALT_PAGE_DOWN);
    terminal.wait_for_size(
        "the width chord collapses while help is visible",
        |cols, _| cols == 116,
    );
    let collapsed = session.wait_until("the width chord has one advertised action", |grid| {
        grid.contains("┌ SIDEBAR")
            && !grid.contains("Alt-PgDn")
            && shortcut_row(grid, "Toggle sidebar width")
                .is_some_and(|row| row.contains("Alt PgDn"))
    });
    assert_eq!(collapsed.text.matches("Alt PgDn").count(), 1);
    let (first, last, total) = help_range(&collapsed).unwrap();
    assert_eq!(
        first,
        help_range(&initial).unwrap().0,
        "toggling width must not page"
    );
    if overflow {
        assert!(
            last < total,
            "the compact fixture must still have more than one page"
        );
        let (column, row) = collapsed.position_of("< > Hide").unwrap();
        click(&session, column + 2, row);
        session.wait_until("the pointer moves to the next help page", |grid| {
            help_range(grid).is_some_and(|(first, _, _)| first > 1)
        });
        session.send_stdin(ALT_PAGE_UP);
        session.wait_until(
            "the other unbound paging chord returns to the first page",
            |grid| help_range(grid) == help_range(&collapsed),
        );
    } else {
        session.send_stdin(ALT_PAGE_UP);
        session.wait_until_quiet_for_up_to(
            "the other paging chord clamps on one page",
            Duration::from_millis(300),
            |grid| grid.contains("┌ SIDEBAR") && help_range(grid) == help_range(&collapsed),
        );
    }
    assert_eq!(terminal.size().unwrap().0, 116);
    session.send_stdin(ALT_PAGE_DOWN);
    terminal.wait_for_size("the width chord expands without closing help", |cols, _| {
        cols == 98
    });
    session.send_stdin(&keys::RIGHT);
    session.wait_until("focus returns to content", |grid| {
        grid.cursor.is_some() && !grid.contains("┌ SIDEBAR")
    });
    session.send_stdin(b"\x1b[32;6u");
    let content = session.wait_until(
        "content help advertises the now free paging chord",
        |grid| {
            // The content cursor can cover the first letter of the title.
            grid.contains("ORMAL ─")
                && grid.contains("Alt-PgDn")
                && help_range(grid)
                    .is_some_and(|(first, last, total)| first == 1 && (!overflow || last < total))
        },
    );
    if overflow {
        let (first, _, _) = help_range(&content).unwrap();
        session.send_stdin(ALT_PAGE_DOWN);
        session.wait_until("the width chord now pages in content", |grid| {
            help_range(grid).is_some_and(|(current, _, _)| current > first)
        });
    }
    assert_eq!(terminal.size().unwrap().0, 98);
    session.quit();
}

#[test]
fn sidebar_width_takes_precedence_in_a_single_help_page() {
    sidebar_width_and_paging_use_focused_context(36, false);
}

#[test]
fn sidebar_width_takes_precedence_with_more_help_pages() {
    sidebar_width_and_paging_use_focused_context(10, true);
}

fn shared_bars_slots(session: &TestSession) -> BTreeSet<u32> {
    let report = session.query_cli(Action::DumpDiagnostics {
        sections: vec![DiagnosticsSection::Plugins],
        output_json: true,
    });
    let mut document: serde_json::Value = serde_json::from_str(&report).unwrap();
    let report: DiagnosticsReport = serde_json::from_value(document["report"].take()).unwrap();
    report
        .plugins
        .into_iter()
        .filter(|plugin| plugin.is_shared && plugin.location == "tessera:bars")
        .flat_map(|plugin| plugin.slot_ids)
        .collect()
}

fn tmux_help_during_sidebar_focus(layout: &str, start_focused: bool) {
    let (mut session, terminal) = start(layout, "");
    ready(&session);
    let initial_slots = shared_bars_slots(&session);
    assert!(!initial_slots.is_empty(), "the native bars are loaded");
    if start_focused {
        enter_sidebar(&session);
    }
    session.main_client().send_action(Action::SwitchToMode {
        input_mode: InputMode::Tmux,
    });
    session.wait_until("ordinary Tmux help is open", |grid| {
        if start_focused {
            grid.contains("Sidebar shortcuts")
        } else {
            grid.contains("Focus pane left")
        }
    });
    let open_slots = shared_bars_slots(&session);
    assert_eq!(
        open_slots.difference(&initial_slots).count(),
        1,
        "{open_slots:?}"
    );
    if !start_focused {
        assert!(!session.snapshot().contains("Sidebar shortcuts"));
        session.main_client().send_action(Action::MoveFocus {
            direction: Direction::Left,
        });
    }
    let focused = session.wait_until(
        "the focused sidebar shows its restricted Tmux keys",
        |grid| {
            sidebar_text(grid, 22).contains("TMUX")
                && grid.cursor.is_none()
                && grid.contains("Sidebar shortcuts")
                && grid.contains("Select next sidebar item")
                && !grid.contains("Focus pane left")
        },
    );
    let sidebar_heading = focused.position_of("Sidebar shortcuts").unwrap().1;
    for label in [
        "Select previous sidebar item",
        "Select next sidebar item",
        "Activate selected sidebar item",
        "Focus content pane",
    ] {
        let row = focused.position_of(label).unwrap().1;
        assert!(sidebar_heading < row, "{focused:?}");
    }
    assert!(
        focused
            .lines()
            .iter()
            .any(|line| line.contains("↓ / j  Select next sidebar item")),
        "{}",
        focused.lines().join("\n"),
    );
    assert!(!focused.contains("Focus pane down"));
    assert!(!focused.contains("Rename selected session"));
    assert!(!focused.contains("Create tab in selected session"));
    assert_eq!(shared_bars_slots(&session), open_slots);

    session.main_client().send_action(Action::MoveFocus {
        direction: Direction::Right,
    });
    session.wait_until("the same help returns to ordinary Tmux commands", |grid| {
        sidebar_text(grid, 22).contains("TMUX")
            && grid.cursor.is_some()
            && !grid.contains("Sidebar shortcuts")
            && grid.contains("Focus pane left")
    });
    assert_eq!(shared_bars_slots(&session), open_slots);

    session.main_client().send_action(Action::MoveFocus {
        direction: Direction::Left,
    });
    session.wait_until(
        "sidebar focus restores its shortcuts to the same help",
        |grid| grid.cursor.is_none() && grid.contains("Select next sidebar item"),
    );
    assert_eq!(shared_bars_slots(&session), open_slots);
    // Tmux Down acts in the sidebar and finishes with the stock mode transition.
    session.send_stdin(&keys::DOWN);
    session.wait_until(
        "Tmux Down returns to Normal without leaving the sidebar",
        |grid| sidebar_text(grid, 22).contains("NORMAL") && grid.cursor.is_none(),
    );
    // Home selects Status. One Down selects the sole session in this fixture.
    // Send the leader on the same input stream after both sidebar keys.
    session.send_stdin(
        &[
            b"\x1b[H".as_slice(),
            keys::DOWN.as_slice(),
            &[keys::TMUX_PREFIX],
        ]
        .concat(),
    );
    session.wait_until("help shows the sidebar activation key", |grid| {
        grid.contains("Activate selected sidebar item")
    });
    session.send_stdin(&keys::ENTER);
    session.wait_until(
        "Tmux Enter activates the selected session and returns to content",
        |grid| sidebar_text(grid, 22).contains("NORMAL") && grid.cursor.is_some(),
    );
    session.send_stdin(b"content-after-help");
    terminal.wait_for_stdin("the terminal still receives regular input", |input| {
        input.ends_with(b"content-after-help")
    });
    session.quit();
}

#[test]
fn tmux_help_updates_in_place_when_sidebar_focus_changes() {
    tmux_help_during_sidebar_focus(WITH_CONTEXTUAL_HELP, false);
}

#[test]
fn tmux_help_from_a_focused_sidebar_stays_open_after_focus_leaves() {
    tmux_help_during_sidebar_focus(SIDEBAR_LAYOUT, true);
}

fn click(zellij: &TestSession, column: usize, line: usize) {
    zellij.send_stdin(format!("\u{1b}[<0;{};{}M", column + 1, line + 1).as_bytes());
    zellij.send_stdin(format!("\u{1b}[<0;{};{}m", column + 1, line + 1).as_bytes());
}

#[test]
fn live_working_and_running_counts_survive_collapse_and_remain_clickable() {
    let (mut zellij, terminal) = start(
        SIDEBAR_LAYOUT,
        "session_indicator true\nmouse_mode true\nmouse_click_through true",
    );
    ready(&zellij);
    terminal.output(b"\x1b]7501;state=working\x1b\\");
    zellij.wait_until(
        "expanded sidebar distinguishes work from local sessions",
        |grid| {
            let text = sidebar_text(grid, 22);
            text.contains("1 working") && text.contains("1 running")
        },
    );
    enter_sidebar(&zellij);
    zellij.send_stdin(&keys::SHIFT_TAB);
    terminal.wait_for_size("collapse retains the content width", |cols, _| cols == 116);
    zellij.wait_until("compact sidebar shows labelled counts", |grid| {
        let text = sidebar_text(grid, 4);
        text.lines()
            .nth(1)
            .is_some_and(|line| line.starts_with("s:"))
            && text
                .lines()
                .nth(2)
                .is_some_and(|line| line.starts_with("1w"))
            && text
                .lines()
                .nth(3)
                .is_some_and(|line| line.starts_with("1r"))
    });
    terminal.output(b"\x1b]7501;state=done\x1b\\");
    zellij.wait_until("working count updates while collapsed", |grid| {
        let text = sidebar_text(grid, 4);
        text.lines()
            .nth(2)
            .is_some_and(|line| line.starts_with("0w"))
            && text
                .lines()
                .nth(3)
                .is_some_and(|line| line.starts_with("1r"))
    });
    click(&zellij, 1, 3);
    zellij.wait_until("the running counter opens the full Inbox", |grid| {
        grid.contains("Status (")
    });
    zellij.kill_session();
}

#[test]
fn mode_header_collapse_control_is_clickable() {
    let (mut zellij, terminal) = start(SIDEBAR_LAYOUT, "mouse_mode true\nmouse_click_through true");
    let grid = ready(&zellij);
    let (line, column) = grid
        .lines()
        .iter()
        .enumerate()
        .find_map(|(y, line)| line.chars().take(22).position(|c| c == '‹').map(|x| (y, x)))
        .expect("expanded mode header needs a visible collapse control");
    click(&zellij, column, line);
    terminal.wait_for_size("header click collapses the sidebar", |cols, _| cols == 116);
    zellij.wait_until("compact frame stays visible", |grid| {
        sidebar_text(grid, 4).contains("[N]│")
    });
    click(&zellij, 1, 0);
    terminal.wait_for_size("compact mode click expands the sidebar", |cols, _| {
        cols == 98
    });
    ready(&zellij);
    zellij.quit();
}

#[test]
fn inbox_stays_pinned_and_clickable_while_the_expanded_hierarchy_scrolls() {
    let tabs = (0..10)
        .map(|i| {
            format!(
                "tab name=\"tab-{i}\" {{ pane name=\"shell-{i}\"{}; }}\n",
                if i == 0 { " focus=true" } else { "" }
            )
        })
        .collect::<String>();
    let layout = SIDEBAR_LAYOUT.replace(
        "tab name=\"work\" { pane name=\"shell-one\" focus=true; }",
        &tabs,
    );
    let (mut zellij, _) = start(&layout, "mouse_mode true");
    zellij.wait_until("long hierarchy is available", |grid| {
        sidebar_text(grid, 22).contains("shell-0")
    });
    enter_sidebar(&zellij);
    zellij.send_stdin(&keys::DOWN);
    zellij.send_stdin(b"\x1b[D");
    zellij.wait_until_quiet_for_up_to(
        "Left keeps session children visible",
        Duration::from_millis(300),
        |grid| sidebar_text(grid, 22).contains("shell-0"),
    );
    zellij.send_stdin(b"\x1b[F");
    let grid = zellij.wait_until(
        "last pane scrolls into view below pinned controls",
        |grid| {
            let text = sidebar_text(grid, 22);
            text.contains("shell-9") && text.contains("Status") && text.contains("Sessions (1)")
        },
    );
    let inbox_line = grid
        .lines()
        .iter()
        .position(|line| line.chars().take(22).collect::<String>().contains("Status"))
        .unwrap();
    click(&zellij, 3, inbox_line);
    zellij.wait_until(
        "pinned Inbox click opens Inbox rather than a scrolled destination",
        |grid| grid.contains("Nothing in Status"),
    );
    zellij.kill_session();
}

#[test]
fn explicitly_configured_three_column_rail_is_preserved() {
    let layout = SIDEBAR_LAYOUT.replace(
        "role \"sidebar\";",
        "role \"sidebar\"; collapsed_width \"3\";",
    );
    let (mut zellij, terminal) = start(&layout, "");
    ready(&zellij);
    enter_sidebar(&zellij);
    zellij.send_stdin(&keys::SHIFT_TAB);
    terminal.wait_for_size("explicit legacy rail remains three columns", |cols, _| {
        cols == 117
    });
    zellij.wait_until("legacy rail renders bracketed mode after resize", |grid| {
        sidebar_text(grid, 3).contains("[N]")
    });
    zellij.quit();
}

#[test]
fn explicit_inbox_action_still_opens_inbox_when_attention_is_disabled() {
    let (mut zellij, _) = start(SIDEBAR_LAYOUT, "attention { enabled false; }");
    ready(&zellij);
    enter_sidebar(&zellij);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until(
        "disabled attention does not redirect explicit Inbox action to Sessions",
        |grid| grid.contains("Nothing in Status"),
    );
    zellij.kill_session();
}

#[test]
fn sidebar_startup_and_navigation_latency() {
    let started = std::time::Instant::now();
    let (mut zellij, _) = start(SIDEBAR_LAYOUT, "");
    ready(&zellij);
    let startup = started.elapsed();
    enter_sidebar(&zellij);
    let mut timings = Vec::new();
    for index in 0..12 {
        let before = zellij.snapshot();
        let started = std::time::Instant::now();
        zellij.send_stdin(if index % 2 == 0 {
            &keys::DOWN
        } else {
            &keys::UP
        });
        zellij.wait_until("navigation selection is rendered", |grid| {
            (3..10).any(|y| grid.cell_style(2, y) != before.cell_style(2, y))
        });
        timings.push(started.elapsed().as_millis());
    }
    eprintln!(
        "sidebar startup_ms={} navigation_ms={timings:?}",
        startup.as_millis()
    );
    zellij.quit();
    assert!(
        startup < Duration::from_millis(1_500),
        "sidebar startup exceeded its debug-build budget: {startup:?}"
    );
}

#[test]
fn sidebar_navigation_burst_with_a_long_hierarchy() {
    let tabs = (0..12)
        .map(|tab| {
            let first_pane = if tab == 0 {
                "shell-one".to_owned()
            } else {
                format!("shell-{tab}")
            };
            format!(
                "tab name=\"work-{tab}\" {{ pane split_direction=\"horizontal\" {{ \
                 pane name=\"{first_pane}\" focus=true; \
                 pane name=\"other-{tab}-1\"; pane name=\"other-{tab}-2\"; }}; }}\n"
            )
        })
        .collect::<String>();
    let layout = SIDEBAR_LAYOUT.replace(
        "tab name=\"work\" { pane name=\"shell-one\" focus=true; }",
        &tabs,
    );
    let (mut zellij, _) = start(&layout, "");
    ready(&zellij);
    enter_sidebar(&zellij);
    let inbox = zellij.snapshot().cell_style(2, 3);
    zellij.send_stdin(&keys::DOWN);
    zellij.wait_until("cursor leaves Inbox before the burst", |grid| {
        grid.cell_style(2, 3) != inbox
    });
    let started = std::time::Instant::now();
    for _ in 0..32 {
        zellij.send_stdin(&keys::DOWN);
    }
    zellij.send_stdin(b"\x1b[H");
    zellij.wait_until(
        "the final Home selection is rendered after the entire burst",
        |grid| grid.cell_style(2, 3) == inbox,
    );
    let elapsed = started.elapsed();
    zellij.quit();
    eprintln!(
        "long hierarchy: 32 Down + Home rendered in {}ms",
        elapsed.as_millis()
    );
    assert!(
        elapsed < Duration::from_millis(500),
        "cursor input backlog: {elapsed:?}"
    );
}

#[test]
fn individual_arrows_render_promptly_in_a_large_terminal() {
    use tessera_integration_tests::{client_screen::build_terminal_pane, HostTerminal};
    let size = Size {
        cols: 256,
        rows: 66,
    };
    let (frames_tx, frames_rx) = crossbeam::channel::unbounded();
    let mut zellij = TestRunner::new(size)
        .with_config("")
        .with_layout(LayoutInfo::Stringified(SIDEBAR_LAYOUT.to_owned()))
        .with_stdout_tap(frames_tx)
        .with_host_terminal(HostTerminal::Basic)
        .start();
    let terminal = zellij.expect_pty_spawn();
    terminal.output(b"$ ");
    ready(&zellij);
    enter_sidebar(&zellij);
    let mut display = build_terminal_pane(size);
    let mut parser = tessera_server::vt_parser::Parser::new();
    for frame in frames_rx.try_iter() {
        parser.feed(&mut display.grid, &frame);
    }
    let mut timings = Vec::new();
    for index in 0..64 {
        let before = display.read_buffer_as_lines()[3][2].styles.clone();
        let started = std::time::Instant::now();
        zellij.send_stdin(if index % 2 == 0 {
            &keys::DOWN
        } else {
            &keys::UP
        });
        loop {
            let frame = frames_rx
                .recv_timeout(Duration::from_secs(3))
                .expect("arrow selection frame");
            parser.feed(&mut display.grid, &frame);
            if display.read_buffer_as_lines()[3][2].styles != before {
                timings.push(started.elapsed());
                break;
            }
        }
        // Keep exercising input across periodic inventory refreshes too.
        std::thread::sleep(Duration::from_millis(33).saturating_sub(started.elapsed()));
    }
    zellij.quit();
    timings.sort();
    let p95 = timings[(timings.len() - 1) * 95 / 100];
    eprintln!(
        "large-terminal arrow latency: median={:?} p95={p95:?} max={:?}",
        timings[timings.len() / 2],
        timings.last().unwrap()
    );
    assert!(
        p95 < Duration::from_millis(50),
        "individual arrow feedback is too slow: {p95:?}"
    );
}
