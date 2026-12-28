#![cfg(unix)]

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use std::time::Duration;
use tessera_integration_tests::{
    claim_first_terminal_and_wait_for_prompt, keys, BackgroundTestSession, FakePtyHandle,
    GridSnapshot, TestRunner, TestSession, TERMINAL_SIZE,
};

const LIMIT: Duration = Duration::from_secs(10);
const CONFIG: &str = "session_indicator true\nmouse_mode true";

fn needs_you(text: &str) -> Vec<u8> {
    format!(
        "\u{1b}]7501;state=blocked:kind=question:msg={}\u{1b}\\",
        STANDARD.encode(text)
    )
    .into_bytes()
}

fn other_session() -> BackgroundTestSession {
    let background = TestRunner::new(TERMINAL_SIZE)
        .with_top_bar()
        .with_config(CONFIG)
        .skip_concurrency_slot()
        .start_in_background();
    let terminal = background.expect_pty_spawn();
    terminal.output(b"$ ");
    background
}

fn main_session() -> TestSession {
    let zellij = TestRunner::new(TERMINAL_SIZE)
        .with_top_bar()
        .with_config(CONFIG)
        .start();
    claim_first_terminal_and_wait_for_prompt(&zellij);
    zellij
}

fn selected_session_line(grid_snapshot: &GridSnapshot, name: &str) -> bool {
    grid_snapshot.contains(&format!("┌ {} ", name))
}

fn open_sessions_tab(zellij: &TestSession, other: &str) {
    zellij.send_stdin(&keys::INBOX_KEY);
    zellij.wait_until(
        "the session manager opens on the sessions",
        |grid_snapshot| grid_snapshot.contains("<F1> all keys") && grid_snapshot.contains(other),
    );
}

fn open_sessions_with(zellij: &TestSession, other: &str, help: &str) {
    open_sessions_tab(zellij, other);
    zellij.send_stdin(&keys::DOWN);
    zellij.wait_until(
        "the session is selected and the help offers it",
        |grid_snapshot| selected_session_line(grid_snapshot, other) && grid_snapshot.contains(help),
    );
}

#[test]
fn switching_with_alt_x_disconnects_the_other_clients_of_the_target() {
    let other = other_session();
    let bystander = other.attach_client(TERMINAL_SIZE);
    bystander.wait_until("the bystander is attached", |grid_snapshot| {
        grid_snapshot.workspace_interface_appears()
    });
    let mut zellij = main_session();
    open_sessions_with(
        &zellij,
        other.session_name(),
        "<Alt x> open here, disconnect others",
    );
    zellij.send_stdin(&keys::alt('x'));
    let (switch, _first) = zellij.follow_switch_into(other);
    assert!(switch.disconnects_others());
    let deadline = std::time::Instant::now() + LIMIT;
    while !bystander.has_exited() {
        assert!(
            std::time::Instant::now() < deadline,
            "the other client was not disconnected"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(bystander
        .received_server_messages()
        .iter()
        .any(|message| message == "Exit"));
    zellij.wait_until("the switched client is attached", |grid_snapshot| {
        grid_snapshot.workspace_interface_appears()
    });
    zellij.quit();
}

fn other_session_needing_you(text: &str) -> (BackgroundTestSession, FakePtyHandle) {
    let other = TestRunner::new(TERMINAL_SIZE)
        .with_top_bar()
        .with_config(CONFIG)
        .skip_concurrency_slot()
        .start_in_background();
    let terminal = other.expect_pty_spawn();
    terminal.output(b"$ ");
    terminal.output(&needs_you(text));
    (other, terminal)
}

fn open_inbox_on(zellij: &TestSession, text: &str) {
    zellij.wait_until("the item reached this session", |grid_snapshot| {
        grid_snapshot.lines()[0].contains("need you")
    });
    zellij.send_stdin(&keys::INBOX_KEY);
    zellij.wait_until("the inbox selects the item", |grid_snapshot| {
        grid_snapshot.contains("Status (1)")
            && grid_snapshot.contains(text)
            && grid_snapshot.contains("<c> dismiss")
    });
}

fn wait_for_exit(client: &tessera_integration_tests::TestClient, what: &str) {
    let deadline = std::time::Instant::now() + LIMIT;
    while !client.has_exited() {
        assert!(std::time::Instant::now() < deadline, "{}", what);
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn alt_x_in_the_inbox_switches_to_the_items_pane_and_disconnects_the_other_clients() {
    let (other, terminal) = other_session_needing_you("Ship it?");
    let bystander = other.attach_client(TERMINAL_SIZE);
    bystander.wait_until("the bystander is attached", |grid_snapshot| {
        grid_snapshot.workspace_interface_appears()
    });
    let mut zellij = main_session();
    open_inbox_on(&zellij, "Ship it?");
    zellij.send_stdin(&keys::alt('x'));
    let (switch, _first) = zellij.follow_switch_into(other);
    assert!(switch.disconnects_others());
    assert_eq!(switch.pane_id, Some((terminal.terminal_id(), false)));
    wait_for_exit(&bystander, "the other client was not disconnected");
    zellij.wait_until("the switched client is attached", |grid_snapshot| {
        grid_snapshot.workspace_interface_appears()
    });
    zellij.quit();
}

#[test]
fn alt_x_in_the_inbox_on_this_session_goes_to_the_pane_and_disconnects_the_other_clients() {
    let tessera_runner = TestRunner::new(TERMINAL_SIZE)
        .with_top_bar()
        .with_config(CONFIG);
    let mut zellij = tessera_runner.start();
    let first = claim_first_terminal_and_wait_for_prompt(&zellij);
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let second = zellij.expect_pty_spawn();
    second.output(b"$ ");
    zellij.wait_until("the second tab is open", |grid_snapshot| {
        grid_snapshot.lines()[0].contains("Tab #2")
    });
    first.output(&needs_you("Here?"));
    open_inbox_on(&zellij, "Here?");
    let bystander = zellij.attach_client(TERMINAL_SIZE);
    bystander.wait_until("the bystander is attached", |grid_snapshot| {
        grid_snapshot.workspace_interface_appears()
    });
    zellij.send_stdin(&keys::alt('x'));
    wait_for_exit(&bystander, "the other client was not disconnected");
    let grid_snapshot = zellij.wait_until("this client is on the item's tab", |grid_snapshot| {
        grid_snapshot.workspace_interface_appears() && !grid_snapshot.contains("<c> dismiss")
    });
    assert!(
        !zellij.main_client().has_exited(),
        "this client stays:\n{}",
        grid_snapshot.text
    );
    zellij.quit();
}
