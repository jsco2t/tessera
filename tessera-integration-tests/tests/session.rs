#![cfg(unix)]

use tessera_integration_tests::{claim_first_terminal_and_wait_for_prompt, keys, start_tessera};

#[test]
fn launch_session_manager_plugin() {
    let mut zellij = start_tessera();
    claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&[keys::TMUX_PREFIX, b'o']);

    zellij.wait_until("session manager plugin opened", |grid_snapshot| {
        grid_snapshot.contains("Session Manager") && grid_snapshot.workspace_interface_appears()
    });
    zellij.quit();
}

#[test]
fn launch_about_plugin() {
    let mut zellij = start_tessera();
    claim_first_terminal_and_wait_for_prompt(&zellij);

    zellij.send_stdin(&[keys::TMUX_PREFIX, b'A']);

    zellij.wait_until("about plugin opened", |grid_snapshot| {
        grid_snapshot.contains("About Tessera") && grid_snapshot.workspace_interface_appears()
    });
    zellij.quit();
}
