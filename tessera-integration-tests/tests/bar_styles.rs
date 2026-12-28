#![cfg(unix)]

use std::collections::BTreeMap;
use std::time::Duration;
use tessera_integration_tests::{GridSnapshot, LayoutInfo, Size, TestRunner, TestSession, PROMPT};
use tessera_utils::{cli::CliAction, input::layout::PluginUserConfiguration};

const BAR_TERMINAL_SIZE: Size = Size {
    cols: 160,
    rows: 12,
};
const QUIET: Duration = Duration::from_millis(400);

fn top_session(config: &str) -> TestSession {
    TestRunner::new(BAR_TERMINAL_SIZE)
        .with_config(&format!("default_layout \"tab-bar\"\n{config}"))
        .start()
}

fn wait_for_frame(tessera: &TestSession) -> GridSnapshot {
    tessera.wait_until_quiet_for_up_to("the top bar displays the initial tab", QUIET, |grid| {
        grid.lines()[0].contains("Tab #1") && grid.contains("APPLICATION-READY")
    })
}

#[test]
fn legacy_layout_bottom_chrome_is_removed_without_reserving_space() {
    let layout = r#"
layout {
    pane size=1 borderless=true { plugin location="tab-bar"; }
    pane
    pane size=2 borderless=true { plugin location="status-bar"; }
    pane size=1 borderless=true {
        plugin location="tessera:bars" { role "compact-bar"; }
    }
}
"#;
    let mut tessera = TestRunner::new(BAR_TERMINAL_SIZE)
        .with_layout(LayoutInfo::Stringified(layout.to_owned()))
        .start();
    let terminal = tessera.expect_pty_spawn();
    terminal.output(b"APPLICATION-READY");
    wait_for_frame(&tessera);
    terminal.wait_for_size("only the top row is reserved", |width, height| {
        usize::from(width) == BAR_TERMINAL_SIZE.cols
            && usize::from(height) == BAR_TERMINAL_SIZE.rows - 1
    });
    tessera.kill_session();
}

#[test]
fn direct_launch_rejects_retired_bottom_bar_roles() {
    let mut tessera = top_session(
        r#"
plugins { obsolete-chrome location="tessera:bars" { role "status-bar"; }; }
keybinds { normal { bind "Ctrl g" { LaunchPlugin "obsolete-chrome"; }; }; }
"#,
    );
    let terminal = tessera.expect_pty_spawn();
    terminal.disable_echo();
    terminal.output(b"APPLICATION-READY");
    let before = wait_for_frame(&tessera);
    terminal.wait_for_size("only the top row is reserved", |width, height| {
        usize::from(width) == BAR_TERMINAL_SIZE.cols
            && usize::from(height) == BAR_TERMINAL_SIZE.rows - 1
    });
    let sizes_before = terminal.size_history();

    let compact_role = PluginUserConfiguration::new(BTreeMap::from([(
        "role".to_owned(),
        "compact-bar".to_owned(),
    )]));
    for (location, configuration) in [
        ("tessera:status-bar", None),
        ("tessera:bars", Some(compact_role)),
    ] {
        let status = tessera.run_cli_action(CliAction::LaunchPlugin {
            floating: false,
            in_place: false,
            close_replaced_pane: false,
            url: location.parse().unwrap(),
            configuration,
            skip_plugin_cache: false,
            no_focus: true,
            tab_id: None,
        });
        assert_ne!(status, 0, "{location} must fail before creating a pane");
    }
    tessera.send_stdin(&[7]);
    tessera.send_stdin(b"after-launch");
    terminal.wait_for_stdin(
        "the pane still receives input after the rejected alias",
        |input| input == b"after-launch",
    );
    assert_eq!(wait_for_frame(&tessera).text, before.text);
    assert_eq!(terminal.size_history(), sizes_before);
    tessera.kill_session();
}

#[test]
fn tab_bar_with_three_tabs() {
    let mut tessera = top_session("");
    let first_terminal = tessera.expect_pty_spawn();
    first_terminal.output(b"APPLICATION-READY");
    wait_for_frame(&tessera);
    for (tab, marker) in [("Tab #2", "TWO"), ("Tab #3", "THREE")] {
        tessera.send_stdin(&[0, b'c']);
        let terminal = tessera.expect_pty_spawn();
        terminal.output(PROMPT);
        terminal.output(marker.as_bytes());
        tessera.wait_until("new tab opened through TMUX", move |grid| {
            grid.lines()[0].contains(tab) && grid.contains(marker)
        });
    }
    tessera.send_stdin(&[0, b'p']);
    let grid = tessera.wait_until("second tab focused", |grid| grid.contains("TWO"));
    let line = &grid.lines()[0];
    assert!(["Tab #1", "Tab #2", "Tab #3"]
        .iter()
        .all(|tab| line.contains(tab)));
    tessera.kill_session();
}

#[test]
fn top_bar_can_hide_the_session_name_without_hiding_tessera() {
    let mut tessera = top_session("ui { pane_frames { hide_session_name true; }; }");
    let terminal = tessera.expect_pty_spawn();
    terminal.output(b"APPLICATION-READY");
    let grid = wait_for_frame(&tessera);
    assert!(grid.lines()[0].contains("Tessera"));
    assert!(!grid.lines()[0].contains(tessera.session_name()));
    tessera.kill_session();
}

#[test]
fn tab_bar_while_hovering_the_new_tab_button() {
    let mut tessera = top_session("mouse_mode true");
    let terminal = tessera.expect_pty_spawn();
    terminal.output(b"APPLICATION-READY");
    let grid = wait_for_frame(&tessera);
    let first_row = grid.lines()[0].clone();
    let tab_end = first_row.find("Tab #1").unwrap() + "Tab #1".len();
    let plus_offset = first_row[tab_end..].find('+').unwrap();
    let plus_column = first_row[..tab_end + plus_offset].chars().count();
    let resting = grid.cell_style(plus_column, 0);
    tessera.send_stdin(format!("\u{1b}[<35;{};1M", plus_column + 1).as_bytes());
    tessera.wait_until_quiet_for_up_to("hover drawn", QUIET, |grid| {
        grid.cell_style(plus_column, 0) != resting
    });
    tessera.kill_session();
}
