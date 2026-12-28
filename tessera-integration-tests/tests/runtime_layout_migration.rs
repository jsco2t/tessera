#![cfg(unix)]

use std::time::Duration;
use tessera_integration_tests::{FakePtyHandle, Size, TestRunner, TestSession};
use tessera_utils::cli::CliAction;
use tessera_utils::data::LayoutInfo;

const SIZE: Size = Size {
    cols: 120,
    rows: 32,
};
const RETIRED_ALIAS_LAYOUT: &str = r#"
    layout {
        pane name="working pane"
        pane size=1 borderless=true { plugin location="legacy-bottom"; }
    }
"#;

fn start_session_with_retired_alias() -> (TestSession, FakePtyHandle) {
    let session = TestRunner::new(SIZE)
        .with_config(
            r#"
                pane_frames false
                plugins {
                    legacy-bottom location="tessera:bars" { role "compact-bar"; }
                }
            "#,
        )
        .start();
    let first_terminal = session.expect_pty_spawn();
    first_terminal.output(b"ORIGINAL-APPLICATION");
    session.wait_until("the original tab is visible", |grid| {
        grid.contains("ORIGINAL-APPLICATION")
    });
    (session, first_terminal)
}

fn verify_retired_alias_does_not_reserve_a_row(session: &TestSession, terminal: &FakePtyHandle) {
    terminal.output(b"LAYOUT-APPLICATION");
    let grid = session.wait_until_quiet_for_up_to(
        "the application in the requested layout is visible",
        Duration::from_millis(250),
        |grid| grid.contains("LAYOUT-APPLICATION"),
    );
    assert_eq!(
        terminal.size(),
        Some((SIZE.cols as u16, SIZE.rows as u16)),
        "a retired bar alias must leave the whole viewport available:\n{}",
        grid.text
    );
}

fn new_tab_action(layout: &str, initial_plugin: Option<&str>) -> CliAction {
    CliAction::NewTab {
        name: Some("CLI layout".to_owned()),
        layout: None,
        layout_string: Some(layout.to_owned()),
        layout_dir: None,
        cwd: None,
        initial_command: vec![],
        initial_plugin: initial_plugin.map(str::to_owned),
        close_on_exit: false,
        start_suspended: false,
        block_until_exit_success: false,
        block_until_exit_failure: false,
        block_until_exit: false,
        no_focus: false,
    }
}

#[test]
fn runtime_new_tab_removes_retired_session_bar_alias() {
    let (mut session, _) = start_session_with_retired_alias();
    assert_eq!(
        session.run_cli_action(new_tab_action(RETIRED_ALIAS_LAYOUT, None)),
        0
    );
    verify_retired_alias_does_not_reserve_a_row(&session, &session.expect_pty_spawn());
    session.kill_session();
}

#[test]
fn runtime_new_tab_preserves_a_reassigned_status_bar_alias() {
    let mut session = TestRunner::new(SIZE)
        .with_config(
            r#"
                pane_frames false
                plugins {
                    status-bar location="tessera:bars" { role "tab-bar"; }
                }
            "#,
        )
        .start();
    let _original_terminal = session.expect_pty_spawn();
    assert_eq!(
        session.run_cli_action(new_tab_action(
            r#"
                layout {
                    pane
                    pane size=1 borderless=true { plugin location="status-bar"; }
                }
            "#,
            None,
        )),
        0,
    );
    let terminal = session.expect_pty_spawn();
    terminal.output(b"LAYOUT-APPLICATION");
    terminal.wait_for_size("the reassigned bar reserves one row", |width, height| {
        usize::from(width) == SIZE.cols && usize::from(height) == SIZE.rows - 1
    });
    session.wait_until("the reassigned bar and application are visible", |grid| {
        grid.contains("LAYOUT-APPLICATION")
            && grid
                .text
                .lines()
                .last()
                .is_some_and(|line| line.contains("CLI layout"))
    });
    session.kill_session();
}

#[test]
fn runtime_override_removes_retired_session_bar_alias() {
    let (mut session, terminal) = start_session_with_retired_alias();
    assert_eq!(
        session.run_cli_action(CliAction::OverrideLayout {
            layout: None,
            layout_string: Some(RETIRED_ALIAS_LAYOUT.to_owned()),
            layout_dir: None,
            retain_existing_terminal_panes: true,
            retain_existing_plugin_panes: false,
            apply_only_to_active_tab: false,
        }),
        0
    );
    verify_retired_alias_does_not_reserve_a_row(&session, &terminal);
    session.kill_session();
}

#[test]
fn runtime_new_tab_preserves_its_terminal_when_initial_plugin_is_retired() {
    let (mut session, _) = start_session_with_retired_alias();
    assert_eq!(
        session.run_cli_action(new_tab_action("layout { pane; }", Some("legacy-bottom"))),
        0
    );
    verify_retired_alias_does_not_reserve_a_row(&session, &session.expect_pty_spawn());
    session.kill_session();
}

#[test]
fn runtime_new_tab_preserves_swap_capacity_after_retiring_an_alias() {
    let (mut session, _) = start_session_with_retired_alias();
    assert_eq!(
        session.run_cli_action(new_tab_action(
            r#"
                layout {
                    pane
                    pane
                    swap_tiled_layout name="side-by-side" {
                        tab exact_panes=3 {
                            pane size=1 borderless=true { plugin location="legacy-bottom"; }
                            pane split_direction="vertical" { pane; pane; }
                        }
                    }
                }
            "#,
            None,
        )),
        0
    );
    let first = session.expect_pty_spawn();
    let second = session.expect_pty_spawn();
    first.output(b"FIRST-LAYOUT-PANE");
    second.output(b"SECOND-LAYOUT-PANE");
    session.wait_until("the initial custom layout has two panes", |grid| {
        grid.contains("FIRST-LAYOUT-PANE") && grid.contains("SECOND-LAYOUT-PANE")
    });
    assert_eq!(
        session.run_cli_action(CliAction::ApplyTiledSwapLayout {
            name: "side-by-side".to_owned(),
            tab_id: None,
        }),
        0,
        "the named swap must fit two content panes after retiring the bar alias"
    );
    session.wait_until(
        "the custom swap arranges the panes side by side",
        |grid| match (
            grid.position_of("FIRST-LAYOUT-PANE"),
            grid.position_of("SECOND-LAYOUT-PANE"),
        ) {
            (Some((first_x, first_y)), Some((second_x, second_y))) => {
                first_x != second_x && first_y == second_y
            },
            _ => false,
        },
    );
    session.kill_session();
}

#[test]
fn startup_all_fixed_layout_recovers_retired_bar_space() {
    let mut session = TestRunner::new(SIZE)
        .with_config("pane_frames false")
        .with_layout(LayoutInfo::Stringified(
            r#"
                layout {
                    pane name="fixed content" size=31 borderless=true
                    pane size=1 borderless=true { plugin location="tessera:status-bar"; }
                }
            "#
            .to_owned(),
        ))
        .start();
    verify_retired_alias_does_not_reserve_a_row(&session, &session.expect_pty_spawn());
    session.kill_session();
}

#[test]
fn startup_all_fixed_layout_keeps_the_supported_bar_one_row_high() {
    let mut session = TestRunner::new(SIZE)
        .with_config("pane_frames false")
        .with_layout(LayoutInfo::Stringified(
            r#"
                layout {
                    pane name="fixed content" size=30 borderless=true
                    pane size=1 borderless=true { plugin location="tessera:status-bar"; }
                    pane size=1 borderless=true { plugin location="tab-bar"; }
                }
            "#
            .to_owned(),
        ))
        .start();
    let terminal = session.expect_pty_spawn();
    terminal.output(b"FIXED-APPLICATION");
    terminal.wait_for_size("the supported bar reserves one row", |width, height| {
        usize::from(width) == SIZE.cols && usize::from(height) == SIZE.rows - 1
    });
    session.wait_until(
        "the fixed application and bottom tab bar are visible",
        |grid| {
            grid.contains("FIXED-APPLICATION")
                && grid
                    .text
                    .lines()
                    .last()
                    .is_some_and(|line| line.contains("Tab #1"))
        },
    );
    session.kill_session();
}
