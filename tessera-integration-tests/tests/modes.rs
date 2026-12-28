#![cfg(unix)]

use tessera_integration_tests::{
    claim_first_terminal_and_wait_for_prompt, keys, split_right_and_wait_for_prompt, start_tessera,
    TestRunner, TestSession, PROMPT, TERMINAL_SIZE,
};

fn wait_for_mode(session: &TestSession, mode: &str) {
    session.wait_until(mode, |grid| {
        grid.text
            .lines()
            .next()
            .is_some_and(|top| top.contains(mode))
    });
}

fn start_with_custom_keys(bindings: &str) -> TestSession {
    TestRunner::new(TERMINAL_SIZE)
        .with_config(&format!(
            "default_layout \"tab-bar\"\nkeybinds {{\n{bindings}\n}}"
        ))
        .start()
}

#[test]
fn explicit_custom_binding_can_still_enter_pane_mode() {
    let mut zellij =
        start_with_custom_keys(r#"normal { bind "Ctrl p" { SwitchToMode "Pane"; }; }"#);
    claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&keys::ctrl('p'));

    wait_for_mode(&zellij, "PANE");
    zellij.quit();
}

#[test]
fn explicit_custom_binding_can_still_enter_tab_mode() {
    let mut zellij = start_with_custom_keys(r#"normal { bind "Ctrl t" { SwitchToMode "Tab"; }; }"#);
    claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&keys::ctrl('t'));

    wait_for_mode(&zellij, "TAB");
    zellij.quit();
}

#[test]
fn switch_to_resize_mode() {
    let mut zellij = start_tessera();
    claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&[keys::TMUX_PREFIX, b'r']);

    wait_for_mode(&zellij, "RESIZE");
    zellij.quit();
}

#[test]
fn switch_to_move_mode() {
    let mut zellij = start_tessera();
    claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&[keys::TMUX_PREFIX, b'm']);

    wait_for_mode(&zellij, "MOVE");
    zellij.quit();
}

#[test]
fn switch_to_scroll_mode() {
    let mut zellij = start_tessera();
    claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&[keys::TMUX_PREFIX, b'[']);

    wait_for_mode(&zellij, "SCROLL");
    zellij.quit();
}

#[test]
fn explicit_custom_binding_can_still_enter_session_mode() {
    let mut zellij =
        start_with_custom_keys(r#"normal { bind "Ctrl o" { SwitchToMode "Session"; }; }"#);
    claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&keys::ctrl('o'));

    wait_for_mode(&zellij, "SESSION");
    zellij.quit();
}

#[test]
fn enter_search_mode() {
    let mut zellij = start_tessera();
    claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&[keys::TMUX_PREFIX, b'/']);

    wait_for_mode(&zellij, "ENTER SEARCH");
    zellij.quit();
}

#[test]
fn switch_to_search_mode() {
    let mut zellij = start_tessera();
    claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&[keys::TMUX_PREFIX, b'/']);
    wait_for_mode(&zellij, "ENTER SEARCH");
    zellij.send_stdin(b"needle");
    zellij.send_stdin(&keys::ENTER);

    zellij.wait_until("search navigation mode active", |grid| {
        grid.text
            .lines()
            .next()
            .is_some_and(|top| top.contains("SEARCH") && !top.contains("ENTER SEARCH"))
    });
    zellij.quit();
}

#[test]
fn return_to_normal_mode() {
    let mut zellij = start_tessera();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&[keys::TMUX_PREFIX]);
    wait_for_mode(&zellij, "TMUX");

    zellij.send_stdin(&keys::ENTER);

    wait_for_mode(&zellij, "NORMAL");
    zellij.send_stdin(b"q");
    terminal.wait_for_stdin("q is ordinary application input again", |bytes| {
        bytes.ends_with(b"q")
    });
    zellij.quit();
}

#[test]
fn lock_mode() {
    let mut zellij = start_with_custom_keys(
        r#"
        normal { bind "Ctrl g" { SwitchToMode "Locked"; }; }
        locked { bind "Ctrl g" { SwitchToMode "Normal"; }; }
        "#,
    );
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&keys::ctrl('g'));
    wait_for_mode(&zellij, "LOCKED");

    zellij.send_stdin(&keys::ctrl('t'));
    zellij.send_stdin(&keys::key('n'));
    zellij.send_stdin(b"abc");

    terminal.wait_for_stdin("forwarded keys reached the pane", |stdin_bytes| {
        stdin_bytes.windows(3).any(|window| window == b"abc")
    });
    zellij.wait_until("forwarded keys rendered in locked pane", |grid_snapshot| {
        grid_snapshot.contains("abc") && !grid_snapshot.contains("Tab #2")
    });

    zellij.send_stdin(&keys::ctrl('g'));
    wait_for_mode(&zellij, "NORMAL");
    zellij.quit();
}

#[test]
fn tmux_mode() {
    let mut zellij = start_tessera();
    claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&[keys::TMUX_PREFIX, b'%']);
    let right_terminal = zellij.expect_pty_spawn();
    right_terminal.output(PROMPT);

    zellij.wait_until("right terminal opened via tmux mode", |grid_snapshot| {
        grid_snapshot
            .cursor
            .is_some_and(|cursor| cursor.x > TERMINAL_SIZE.cols / 2)
    });
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'q']);
    zellij.wait_for_main_client_to_exit();
    zellij.quit();
}

#[test]
fn bracketed_paste() {
    let mut zellij = start_tessera();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&keys::BRACKETED_PASTE_START);
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    zellij.send_stdin(b"abc");
    zellij.send_stdin(&keys::BRACKETED_PASTE_END);

    terminal.wait_for_stdin("pasted text reached the pane", |stdin_bytes| {
        stdin_bytes.windows(3).any(|window| window == b"abc")
    });
    zellij.wait_until("pasted text rendered, no new tab", |grid_snapshot| {
        grid_snapshot.contains("abc") && !grid_snapshot.contains("Tab #2")
    });
    zellij.quit();
}

#[test]
fn keystroke_after_split_bracketed_paste_arrives_intact() {
    let mut zellij = start_tessera();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&keys::BRACKETED_PASTE_START);
    zellij.send_stdin(b"hello\x1b[201~");
    zellij.send_stdin(&keys::key('x'));

    terminal.wait_for_stdin(
        "keystroke following a split bracketed paste reached the pane unshifted",
        |stdin_bytes| stdin_bytes.windows(6).any(|window| window == b"hellox"),
    );
    zellij.quit();
}

#[test]
fn keystrokes_sharing_a_read_with_mouse_motion_reach_the_pane_clean() {
    let mut zellij = start_tessera();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(b"a\x1b[<35;30;10M\x1b[<35;31;10M\x1b[<35;32;10Mb");
    zellij.send_stdin(&keys::key('c'));

    let stdin_bytes = terminal
        .wait_for_stdin("all three keystrokes reached the pane", |stdin_bytes| {
            stdin_bytes.windows(3).any(|window| window == b"abc")
        });
    assert!(
        !stdin_bytes.windows(3).any(|window| window == b"\x1b[<"),
        "mouse report bytes must not be forwarded to the pane: {:?}",
        stdin_bytes
    );
    zellij.quit();
}

#[test]
fn multibyte_key_split_across_reads_after_parked_esc_arrives_intact() {
    let mut zellij = start_tessera();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(b"\x1b\xc3");
    zellij.send_stdin(b"\xa9");

    terminal.wait_for_stdin(
        "the utf-8 bytes of the alt-modified key reached the pane",
        |stdin_bytes| stdin_bytes.windows(2).any(|window| window == [0xc3, 0xa9]),
    );
    zellij.quit();
}

#[test]
fn scrolling_inside_a_pane() {
    let mut zellij = start_tessera();
    claim_first_terminal_and_wait_for_prompt(&zellij);

    let right_terminal = split_right_and_wait_for_prompt(&zellij);

    for line in 1..=40 {
        right_terminal.output(format!("line{}\r\n", line).as_bytes());
    }
    zellij.wait_until("right terminal filled past its viewport", |grid| {
        grid.contains("line40")
    });
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'[']);
    wait_for_mode(&zellij, "SCROLL");
    let before = zellij.wait_until("latest output fills the viewport", |grid| {
        grid.position_of("line20").is_some_and(|(_, y)| y == 2)
    });
    let (x, y) = before.position_of("line20").unwrap();
    zellij.send_stdin(&keys::key('k'));
    zellij.send_stdin(&keys::key('k'));

    zellij.wait_until("scrollback reveals two earlier lines", |grid| {
        grid.position_of("line18") == Some((x, y)) && grid.position_of("line20") == Some((x, y + 2))
    });
    zellij.quit();
}
