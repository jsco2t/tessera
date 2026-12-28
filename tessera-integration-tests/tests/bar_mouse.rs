#![cfg(unix)]

use tessera_integration_tests::{
    claim_first_terminal_and_wait_for_prompt, keys, FakePtyHandle, GridSnapshot, TestRunner,
    TestSession, PROMPT, TERMINAL_SIZE,
};

fn start_top_bar(layout: &str) -> TestSession {
    TestRunner::new(TERMINAL_SIZE)
        .with_config(&format!("mouse_mode true\ndefault_layout \"{layout}\""))
        .start()
}

fn sgr(button: u8, column: usize, line: usize, final_byte: char) -> Vec<u8> {
    format!("\u{1b}[<{};{};{}{}", button, column, line, final_byte).into_bytes()
}

fn press(zellij: &TestSession, column: usize, line: usize) {
    zellij.send_stdin(&sgr(0, column, line, 'M'));
}

fn drag_to(zellij: &TestSession, column: usize, line: usize) {
    zellij.send_stdin(&sgr(32, column, line, 'M'));
}

fn release(zellij: &TestSession, column: usize, line: usize) {
    zellij.send_stdin(&sgr(0, column, line, 'm'));
}

fn left_click(zellij: &TestSession, column: usize, line: usize) {
    press(zellij, column, line);
    release(zellij, column, line);
}

fn right_click(zellij: &TestSession, column: usize, line: usize) {
    zellij.send_stdin(&sgr(2, column, line, 'M'));
    zellij.send_stdin(&sgr(2, column, line, 'm'));
}

fn column_of(grid_snapshot: &GridSnapshot, row: usize, needle: &str) -> usize {
    let line = grid_snapshot
        .lines()
        .get(row)
        .cloned()
        .unwrap_or_else(|| panic!("row {} is not on screen", row));
    let byte_index = line
        .find(needle)
        .unwrap_or_else(|| panic!("{:?} is not on row {}: {:?}", needle, row, line));
    line[..byte_index].chars().count()
}

fn row_order(line: &str, labels: &[&str]) -> bool {
    let mut search_from = 0;
    for label in labels {
        match line[search_from..].find(label) {
            Some(offset) => search_from += offset + label.len(),
            None => return false,
        }
    }
    true
}

fn first_row_order(grid_snapshot: &GridSnapshot, labels: &[&str]) -> bool {
    grid_snapshot
        .lines()
        .first()
        .map(|line| row_order(line, labels))
        .unwrap_or(false)
}

fn open_marked_tab(zellij: &TestSession, expected_tab: &str, marker: &str) -> FakePtyHandle {
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);
    terminal.output(marker.as_bytes());
    let expected_tab = expected_tab.to_owned();
    let marker = marker.to_owned();
    zellij.wait_until("new marked tab opened", move |grid_snapshot| {
        grid_snapshot.contains(&expected_tab) && grid_snapshot.contains(&marker)
    });
    terminal
}

fn three_marked_tabs(zellij: &TestSession) -> GridSnapshot {
    let first_terminal = claim_first_terminal_and_wait_for_prompt(zellij);
    first_terminal.output(b"FIRST-TAB");
    zellij.wait_until("first tab marked", |grid_snapshot| {
        grid_snapshot.contains("FIRST-TAB")
    });
    open_marked_tab(zellij, "Tab #2", "SECOND-TAB");
    open_marked_tab(zellij, "Tab #3", "THIRD-TAB");
    zellij.wait_until("three tabs in order", |grid_snapshot| {
        first_row_order(grid_snapshot, &["Tab #1", "Tab #2", "Tab #3"])
    })
}

#[test]
fn dragging_a_tab_moves_it_live_and_releasing_focuses_it() {
    let mut zellij = start_top_bar("tab-bar");
    let grid_snapshot = three_marked_tabs(&zellij);
    let first_tab = column_of(&grid_snapshot, 0, "Tab #1");
    let second_tab = column_of(&grid_snapshot, 0, "Tab #2");

    press(&zellij, first_tab + 2, 1);
    drag_to(&zellij, second_tab + 5, 1);
    let grid_snapshot = zellij.wait_until("tab one moved past tab two", |grid_snapshot| {
        first_row_order(grid_snapshot, &["Tab #2", "Tab #1", "Tab #3"])
    });
    assert!(grid_snapshot.contains("THIRD-TAB"));

    let third_tab = column_of(&grid_snapshot, 0, "Tab #3");
    drag_to(&zellij, third_tab + 5, 1);
    zellij.wait_until("tab one moved past tab three", |grid_snapshot| {
        first_row_order(grid_snapshot, &["Tab #2", "Tab #3", "Tab #1"])
    });

    release(&zellij, third_tab + 5, 1);
    zellij.wait_until("the dragged tab is focused", |grid_snapshot| {
        grid_snapshot.contains("FIRST-TAB")
            && !grid_snapshot.contains("THIRD-TAB")
            && first_row_order(grid_snapshot, &["Tab #2", "Tab #3", "Tab #1"])
    });
    zellij.quit();
}

#[test]
fn dragging_within_the_same_tab_does_not_move_it() {
    let mut zellij = start_top_bar("tab-bar");
    let grid_snapshot = three_marked_tabs(&zellij);
    let third_tab = column_of(&grid_snapshot, 0, "Tab #3");

    press(&zellij, third_tab + 1, 1);
    drag_to(&zellij, third_tab + 4, 1);
    release(&zellij, third_tab + 4, 1);
    open_marked_tab(&zellij, "Tab #4", "FOURTH-TAB");
    zellij.wait_until("order is unchanged", |grid_snapshot| {
        first_row_order(grid_snapshot, &["Tab #1", "Tab #2", "Tab #3", "Tab #4"])
    });
    zellij.quit();
}

#[test]
fn clicking_a_tab_focuses_it_in_both_top_bar_styles() {
    for layout in ["tab-bar", "tab-bar-simple"] {
        let mut zellij = start_top_bar(layout);
        let grid_snapshot = three_marked_tabs(&zellij);
        let first_tab = column_of(&grid_snapshot, 0, "Tab #1");

        left_click(&zellij, first_tab + 2, 1);
        zellij.wait_until("first tab focused", |grid_snapshot| {
            grid_snapshot.contains("FIRST-TAB")
                && first_row_order(grid_snapshot, &["Tab #1", "Tab #2", "Tab #3"])
        });
        zellij.quit();
    }
}

fn click_menu_item(zellij: &TestSession, grid_snapshot: &GridSnapshot, label: &str) {
    let row = grid_snapshot
        .row_of_line(label)
        .unwrap_or_else(|| panic!("menu item {} is not on screen", label));
    let column = column_of(grid_snapshot, row, label);
    left_click(zellij, column + 2, row + 1);
}

fn open_tab_menu(zellij: &TestSession, tab: &str) -> GridSnapshot {
    let grid_snapshot = zellij.snapshot();
    let tab_column = column_of(&grid_snapshot, 0, tab);
    right_click(zellij, tab_column + 2, 1);
    zellij.wait_until("tab menu opened", |grid_snapshot| {
        grid_snapshot.contains("Move to start") && grid_snapshot.contains("Move to end")
    })
}

#[test]
fn the_tab_menu_moves_a_tab_to_the_start_and_to_the_end() {
    let mut zellij = start_top_bar("tab-bar");
    three_marked_tabs(&zellij);

    let grid_snapshot = open_tab_menu(&zellij, "Tab #3");
    click_menu_item(&zellij, &grid_snapshot, "Move to start");
    zellij.wait_until("tab three moved to the start", |grid_snapshot| {
        !grid_snapshot.contains("Move to end")
            && first_row_order(grid_snapshot, &["Tab #3", "Tab #1", "Tab #2"])
    });

    let grid_snapshot = open_tab_menu(&zellij, "Tab #3");
    click_menu_item(&zellij, &grid_snapshot, "Move to end");
    zellij.wait_until("tab three moved back to the end", |grid_snapshot| {
        !grid_snapshot.contains("Move to start")
            && first_row_order(grid_snapshot, &["Tab #1", "Tab #2", "Tab #3"])
    });
    zellij.quit();
}
