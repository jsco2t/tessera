#![cfg(unix)]

use std::time::Duration;
use tessera_integration_tests::{keys, FakePtyHandle, GridSnapshot, Size, TestRunner, TestSession};

const SIZE: Size = Size {
    cols: 120,
    rows: 32,
};
const PREFIX: u8 = 0;
const POWERLINE_SEPARATOR: char = '\u{e0b0}';

fn start_interface(layout: Option<&str>) -> (TestSession, FakePtyHandle) {
    let mut config = "pane_frames false\n".to_owned();
    if let Some(layout) = layout {
        config.push_str(&format!("default_layout \"{layout}\"\n"));
    }
    let session = TestRunner::new(SIZE).with_config(&config).start();
    let terminal = session.expect_pty_spawn();
    terminal.disable_echo();
    terminal.output(b"FIRST-APPLICATION");
    session.wait_until("first application is visible", |grid| {
        grid.contains("FIRST-APPLICATION")
    });
    (session, terminal)
}

fn verify_tmux_input_and_panes(
    session: &TestSession,
    terminal: &FakePtyHandle,
    top_bar_powerline: Option<bool>,
) {
    session.send_stdin(&[PREFIX]);
    session.wait_until("the active interface shows TMUX commands", |grid| {
        grid.contains("┌ TMUX") && grid.contains("Focus pane left")
    });
    session.send_stdin(&keys::ESC);
    session.wait_until("Esc dismisses command help", |grid| {
        !grid.contains("┌ TMUX")
    });

    let before = terminal.stdin_bytes().len();
    session.send_stdin(&[PREFIX, PREFIX, b'q']);
    terminal.wait_for_stdin("double prefix sends one literal Ctrl+Space", |bytes| {
        bytes.get(before..) == Some(&[PREFIX, b'q'])
    });
    session.send_stdin(&[PREFIX, b'v']);
    let right = session.expect_pty_spawn();
    right.output(b"RIGHT-APPLICATION");
    session.wait_until("vertical pane split is visible", |grid| {
        match (
            grid.position_of("FIRST-APPLICATION"),
            grid.position_of("RIGHT-APPLICATION"),
        ) {
            (Some((first_x, first_y)), Some((right_x, right_y))) => {
                first_x < right_x && first_y == right_y
            },
            _ => false,
        }
    });
    session.send_stdin(&[PREFIX, b's']);
    let bottom = session.expect_pty_spawn();
    bottom.output(b"BOTTOM-APPLICATION");
    let split = session.wait_until(
        "horizontal split works inside the right pane",
        |grid| match (
            grid.position_of("RIGHT-APPLICATION"),
            grid.position_of("BOTTOM-APPLICATION"),
        ) {
            (Some((right_x, right_y)), Some((bottom_x, bottom_y))) => {
                right_x == bottom_x && right_y < bottom_y
            },
            _ => false,
        },
    );
    let chrome_visible = |grid: &GridSnapshot, tab_name: &str| {
        if let Some(powerline) = top_bar_powerline {
            grid.text.lines().next().is_some_and(|top| {
                top.contains(tab_name) && top.contains(POWERLINE_SEPARATOR) == powerline
            })
        } else {
            grid.contains("Sessions (")
        }
    };
    let markers = [
        "FIRST-APPLICATION",
        "RIGHT-APPLICATION",
        "BOTTOM-APPLICATION",
    ];
    let split_positions = markers.map(|marker| split.position_of(marker));
    // After manual splits, the first swap reapplies the current layout. The
    // second advances to the next arrangement.
    session.send_stdin(&[PREFIX, b' ']);
    session.send_stdin(&[PREFIX, b' ']);
    session.wait_until(
        "TMUX layout swap rearranges panes and keeps the interface",
        |grid| {
            let positions = markers.map(|marker| grid.position_of(marker));
            positions.iter().all(Option::is_some)
                && positions != split_positions
                && chrome_visible(grid, "Tab #1")
        },
    );
    session.send_stdin(&[PREFIX, b'c']);
    let tab = session.expect_pty_spawn();
    tab.output(b"NEXT-TAB-APPLICATION");
    session.wait_until("TMUX shortcut creates an active tab", |grid| {
        grid.contains("NEXT-TAB-APPLICATION") && chrome_visible(grid, "Tab #2")
    });
    session.send_stdin(&[PREFIX, b'p']);
    session.wait_until("TMUX shortcut returns to the split tab", |grid| {
        grid.contains("FIRST-APPLICATION")
            && grid.contains("RIGHT-APPLICATION")
            && grid.contains("BOTTOM-APPLICATION")
    });
}

#[test]
fn stock_default_uses_only_the_sidebar() {
    let (mut session, terminal) = start_interface(None);
    let grid = session.wait_until_quiet_for_up_to(
        "stock interface has settled",
        Duration::from_millis(250),
        |grid| grid.contains("FIRST-APPLICATION") && grid.contains("Sessions ("),
    );
    let size = terminal.size().expect("the application has a PTY size");
    assert_eq!(
        size,
        (98, 32),
        "stock sidebar has no horizontal bar:\n{}",
        grid.text
    );
    verify_tmux_input_and_panes(&session, &terminal, None);
    session.kill_session();
}

#[test]
fn tmux_prefix_passthrough_uses_the_panes_kitty_keyboard_protocol() {
    let (mut session, terminal) = start_interface(None);
    terminal.output(b"\x1b[>1u\x1b[?u");
    terminal.wait_for_stdin("pane enables Kitty keyboard mode", |bytes| {
        bytes.ends_with(b"\x1b[?1u")
    });
    let before = terminal.stdin_bytes().len();
    session.send_stdin(&[PREFIX, PREFIX]);
    terminal.wait_for_stdin("double prefix sends Kitty Ctrl+Space", |bytes| {
        bytes.get(before..) == Some(b"\x1b[32;5u")
    });
    session.kill_session();
}

fn verify_top_interface(name: &str, powerline: bool) {
    let (mut session, terminal) = start_interface(Some(name));
    let grid = session.wait_until_quiet_for_up_to(
        "stock top bar displays the active tab",
        Duration::from_millis(250),
        |grid| {
            grid.contains("FIRST-APPLICATION")
                && grid
                    .text
                    .lines()
                    .next()
                    .is_some_and(|top| top.contains("Tab #1"))
        },
    );
    let size = terminal.size().expect("the application has a PTY size");
    let top = grid.text.lines().next().expect("the grid has a top row");
    assert_eq!(
        size,
        (120, 31),
        "{name} reserves one row at the top:\n{}",
        grid.text
    );
    assert_eq!(top.contains(POWERLINE_SEPARATOR), powerline, "{top}");
    verify_tmux_input_and_panes(&session, &terminal, Some(powerline));
    session.kill_session();
}

#[test]
fn stock_powerline_top_bar_uses_the_tmux_model() {
    verify_top_interface("tab-bar", true);
}

#[test]
fn stock_simple_top_bar_uses_the_tmux_model() {
    verify_top_interface("tab-bar-simple", false);
}

#[test]
fn stock_input_passes_through_former_direct_mode_chords() {
    let (mut session, terminal) = start_interface(Some("sidebar"));
    let before = terminal.stdin_bytes().len();
    session.send_stdin(&[keys::ctrl('p')[0], b'q']);
    terminal.wait_for_stdin(
        "Ctrl+P passes through to the application without a leader",
        |bytes| bytes.get(before..) == Some(&[keys::ctrl('p')[0], b'q']),
    );
    session.kill_session();
}
