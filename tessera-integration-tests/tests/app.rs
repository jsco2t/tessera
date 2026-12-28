#![cfg(unix)]

use insta::assert_snapshot;
use tessera_integration_tests::{
    claim_first_terminal_and_wait_for_prompt, col, keys, normalized,
    split_right_and_wait_for_prompt, start_tessera, Size, TestRunner, PROMPT, TERMINAL_SIZE,
};

const CHANGED_KEYS_CONFIG: &str = r#"
keybinds clear-defaults=true {
    normal {
        bind "F1" { SwitchToMode "Locked"; }
        bind "F2" { SwitchToMode "Pane"; }
        bind "F3" { SwitchToMode "Tab"; }
        bind "F4" { SwitchToMode "Resize"; }
        bind "F5" { SwitchToMode "Move"; }
        bind "F6" { SwitchToMode "Scroll"; }
        bind "Alt F7" { SwitchToMode "Session"; }
        bind "Ctrl F8" { Quit; }
        bind "F9" { MessagePlugin "tessera:bars" { name "contextual_help_toggle"; }; }
    }
}
"#;

#[test]
fn exit_tessera() {
    let zellij = TestRunner::new(TERMINAL_SIZE).start();
    claim_first_terminal_and_wait_for_prompt(&zellij);
    let socket_path = tessera_utils::consts::session_id_socket_path(&zellij.session_id());

    zellij.send_stdin(&[keys::TMUX_PREFIX, b'q']);

    zellij.wait_until("the client has restored its terminal", |grid_snapshot| {
        !grid_snapshot.workspace_interface_appears() && grid_snapshot.contains("Bye from Tessera!")
    });
    tessera_integration_tests::wait_for("Quit stopped the server", || !socket_path.exists());
}

#[test]
fn resize_terminal_window() {
    let mut zellij = start_tessera();
    let first_terminal = claim_first_terminal_and_wait_for_prompt(&zellij);
    let right_terminal = split_right_and_wait_for_prompt(&zellij);

    zellij.resize(Size {
        cols: 100,
        rows: 24,
    });
    right_terminal.wait_for_size("right terminal reacted to window resize", |cols, _| {
        cols < (TERMINAL_SIZE.cols / 2) as u16
    });
    first_terminal.wait_for_size("left terminal reacted to window resize", |cols, _| {
        cols < (TERMINAL_SIZE.cols / 2) as u16
    });

    let grid_snapshot =
        zellij.wait_until("app re-rendered at the new window size", |grid_snapshot| {
            grid_snapshot
                .text
                .lines()
                .next()
                .is_some_and(|top| top.contains(" NORMAL "))
                && grid_snapshot.cursor_is_at(col(52).row(2))
        });
    assert_snapshot!(normalized(&grid_snapshot));
    zellij.quit();
}

#[test]
fn resize_re_queries_pixel_sizes() {
    let mut zellij = TestRunner::new(TERMINAL_SIZE).start();
    claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.wait_until_raw_output("startup pixel size query", |bytes| {
        count_pixel_size_queries(bytes) == 1
    });

    zellij.resize(Size {
        cols: 100,
        rows: 24,
    });

    zellij.wait_until_raw_output("pixel size re-query after resize", |bytes| {
        count_pixel_size_queries(bytes) >= 2
    });
    zellij.quit();
}

fn count_pixel_size_queries(client_stdout_bytes: &[u8]) -> usize {
    let pixel_size_query = b"\x1b[14t\x1b[16t";
    client_stdout_bytes
        .windows(pixel_size_query.len())
        .filter(|window| window == pixel_size_query)
        .count()
}

#[test]
fn contextual_help_loads_custom_keybindings() {
    let zellij = TestRunner::new(TERMINAL_SIZE)
        .with_config("default_layout \"tab-bar\"")
        .with_config(CHANGED_KEYS_CONFIG)
        .start();
    claim_first_terminal_and_wait_for_prompt(&zellij);
    zellij.send_stdin(&keys::F9);

    zellij.wait_until("contextual help reflects the custom keybindings", |grid| {
        grid.contains("F1") && grid.contains("F6") && grid.contains("F7")
    });
}

#[test]
fn use_custom_layout_with_relative_path() {
    let layout_dir = format!(
        "{}/../src/tests/fixtures/config-dirs/e2e-upside-down/layouts",
        env!("CARGO_MANIFEST_DIR")
    );
    let config = format!(
        "layout_dir \"{}\"\ndefault_layout \"upside-down\"\n",
        layout_dir
    );
    let mut zellij = TestRunner::new(TERMINAL_SIZE).with_config(&config).start();
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);

    zellij.wait_until(
        "relative layout places the terminal above its tab bar",
        |grid| {
            grid.text
                .lines()
                .last()
                .is_some_and(|bottom| bottom.contains("Tab #1"))
                && grid.cursor.is_some_and(|cursor| cursor.y < 2)
        },
    );
    zellij.quit();
}

#[test]
fn edit_scrollback() {
    let mut zellij = TestRunner::new(TERMINAL_SIZE).start();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);
    terminal.output(b"SCROLLBACK_MARKER_ONE\r\nSCROLLBACK_MARKER_TWO\r\n");
    zellij.wait_until("scrollback content rendered", |grid_snapshot| {
        grid_snapshot.contains("SCROLLBACK_MARKER_TWO")
    });

    zellij.send_stdin(&[keys::TMUX_PREFIX, b'e']);
    zellij.expect_pty_spawn();

    let grid_snapshot = zellij.wait_until("scrollback editor pane open", |grid_snapshot| {
        grid_snapshot.contains("EDITING SCROLL")
            && grid_snapshot.contains("SCROLLBACK_MARKER_ONE")
            && grid_snapshot.contains("SCROLLBACK_MARKER_TWO")
            && grid_snapshot.contains("│ NORMAL")
            && grid_snapshot.contains("0 working")
    });
    assert_snapshot!(normalized(&grid_snapshot));
    zellij.quit();
}
