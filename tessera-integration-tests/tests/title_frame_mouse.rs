#![cfg(unix)]

use insta::assert_snapshot;
use tessera_integration_tests::{normalized, FakePtyHandle, Size, TestRunner, TestSession};

const PROMPT: &[u8] = b"$ ";

fn start_tessera(cols: usize) -> TestSession {
    TestRunner::new(Size { cols, rows: 24 })
        .with_top_bar()
        .with_config("mouse_mode true\npane_frame_style \"titles\"")
        .start()
}

fn sgr_left_click(column: usize, line: usize) -> Vec<u8> {
    format!(
        "\u{1b}[<0;{};{}M\u{1b}[<0;{};{}m",
        column, line, column, line
    )
    .into_bytes()
}

fn display_column_of(line: &str, needle: &str) -> Option<usize> {
    line.find(needle)
        .map(|byte_offset| line[..byte_offset].chars().count())
}

fn claim_first_terminal_and_wait_for_prompt(zellij: &TestSession) -> FakePtyHandle {
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);
    zellij.wait_until("first terminal prompt rendered", |grid_snapshot| {
        grid_snapshot.tab_bar_appears() && grid_snapshot.contains("$ ")
    });
    terminal
}

#[test]
fn mouse_click_new_tab_button_in_tab_bar_opens_a_new_tab() {
    let mut zellij = start_tessera(120);
    claim_first_terminal_and_wait_for_prompt(&zellij);

    let grid_snapshot = zellij.wait_until("tab bar shows the new tab button", |grid_snapshot| {
        grid_snapshot
            .lines()
            .first()
            .is_some_and(|tab_bar| tab_bar.contains('+'))
    });
    let tab_bar = grid_snapshot.lines().first().cloned().unwrap();
    let new_tab_button_column =
        display_column_of(&tab_bar, "+").expect("new tab button is on the tab bar") + 1;

    zellij.send_stdin(&sgr_left_click(new_tab_button_column, 1));
    let new_tab_terminal = zellij.expect_pty_spawn();
    new_tab_terminal.output(PROMPT);

    let grid_snapshot = zellij.wait_until("a second tab opened", |grid_snapshot| {
        grid_snapshot.contains("Tab #1")
            && grid_snapshot.contains("Tab #2")
            && grid_snapshot.contains("$ ")
            && grid_snapshot.workspace_interface_appears()
    });
    assert_snapshot!(normalized(&grid_snapshot));
    zellij.quit();
}
