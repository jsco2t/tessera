use crate::{col, keys, FakePtyHandle, Size, TestRunner, TestSession};

pub const TERMINAL_SIZE: Size = Size {
    cols: 120,
    rows: 24,
};
pub const PROMPT: &[u8] = b"$ ";
pub const TOP_BAR_WITHOUT_CONTEXTUAL_HELP: &str = r#"
layout {
    pane size=1 borderless=true {
        plugin location="tab-bar" {
            tab_style "powerline"
            mode_indicator true
            contextual_help false
        }
    }
    pane focus=true
}
"#;

pub fn start_tessera() -> TestSession {
    TestRunner::new(TERMINAL_SIZE).with_top_bar().start()
}

pub fn claim_first_terminal_and_wait_for_prompt(zellij: &TestSession) -> FakePtyHandle {
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);
    zellij.wait_until(
        "first terminal prompt rendered in loaded app",
        |grid_snapshot| grid_snapshot.contains("$ ") && grid_snapshot.cursor.is_some(),
    );
    terminal
}

pub fn split_right_and_wait_for_prompt(zellij: &TestSession) -> FakePtyHandle {
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'v']);
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);
    zellij.wait_until("right terminal prompt rendered", |grid_snapshot| {
        grid_snapshot.cursor_is_at(col(62).row(2))
    });
    terminal
}

pub fn split_down_and_wait_for_prompt(zellij: &TestSession) -> FakePtyHandle {
    zellij.send_stdin(&[keys::TMUX_PREFIX, b's']);
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);
    zellij.wait_until("lower terminal prompt rendered", |grid_snapshot| {
        grid_snapshot.cursor_is_at(col(2).row(14))
    });
    terminal
}
