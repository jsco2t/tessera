#![cfg(unix)]

use tessera_integration_tests::{
    claim_first_terminal_and_wait_for_prompt, keys, start_tessera, wait_for, GridSnapshot,
    TestRunner, TestSession, TERMINAL_SIZE,
};

use tessera_utils::{data::ListPanesResponse, input::actions::Action};

fn session_manager_pane_count(grid_snapshot: &GridSnapshot) -> usize {
    grid_snapshot
        .lines()
        .iter()
        .map(|line| {
            line.matches("Session Manager").count() + line.matches("session-manager").count()
        })
        .sum()
}

fn focus_the_about_plugin(zellij: &TestSession) {
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'A']);
    zellij.wait_until("about plugin shown", |grid_snapshot| {
        grid_snapshot.contains("About Tessera")
    });
}

fn press_launch_or_focus_three_times(zellij: &TestSession, launch_keys: &[&[u8]]) {
    for _ in 0..3 {
        for key in launch_keys {
            zellij.send_stdin(key);
        }
        zellij.wait_until("session manager shown", |grid_snapshot| {
            session_manager_pane_count(grid_snapshot) > 0
        });
    }
}

fn assert_session_manager_count(zellij: &TestSession, expected_count: usize) {
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'O']);
    zellij.wait_until(
        "layout manager opened after the launch keys",
        |grid_snapshot| {
            grid_snapshot.contains("Layout:")
                && grid_snapshot
                    .lines()
                    .iter()
                    .any(|line| line.contains("tab-bar") && line.contains("Built-in"))
        },
    );
    let mut response = String::new();
    wait_for("the server returns its pane inventory", || {
        response = zellij.query_cli(Action::ListPanes {
            show_tab: false,
            show_command: false,
            show_state: false,
            show_geometry: false,
            show_all: true,
            output_json: true,
        });
        !response.is_empty()
    });
    let panes: ListPanesResponse = serde_json::from_str(&response).unwrap();
    let actual_count = panes
        .iter()
        .filter(|pane| {
            matches!(
                pane.pane_info.plugin_url.as_deref(),
                Some("session-manager" | "tessera:session-manager")
            )
        })
        .count();
    assert_eq!(actual_count, expected_count, "{response}");
}

fn start_with_session_manager_binding(launch_action: &str, binding_settings: &str) -> TestSession {
    let config = format!(
        r#"
keybinds {{
    shared {{
        bind "Ctrl y" {{
            {} "session-manager" {{
                {}
            }};
        }}
    }}
}}
"#,
        launch_action, binding_settings
    );
    let zellij = TestRunner::new(TERMINAL_SIZE)
        .with_top_bar()
        .with_config(&config)
        .start();
    claim_first_terminal_and_wait_for_prompt(&zellij);
    zellij
}

#[test]
fn launch_or_focus_plugin_with_the_default_alias_binding_reuses_the_running_instance() {
    let mut zellij = start_tessera();
    claim_first_terminal_and_wait_for_prompt(&zellij);
    focus_the_about_plugin(&zellij);

    press_launch_or_focus_three_times(&zellij, &[&[keys::TMUX_PREFIX], b"o"]);

    assert_session_manager_count(&zellij, 1);
    zellij.quit();
}

#[test]
fn launch_or_focus_plugin_with_an_alias_and_a_plugin_setting_reuses_the_running_instance() {
    let mut zellij = start_with_session_manager_binding(
        "LaunchOrFocusPlugin",
        "floating true; ignore_case true",
    );
    focus_the_about_plugin(&zellij);

    press_launch_or_focus_three_times(&zellij, &[&keys::ctrl('y')]);

    assert_session_manager_count(&zellij, 1);
    zellij.quit();
}

#[test]
fn launch_or_focus_plugin_with_an_alias_and_move_to_focused_pane_reuses_the_running_instance() {
    let mut zellij = start_with_session_manager_binding(
        "LaunchOrFocusPlugin",
        "floating true; move_to_focused_pane true",
    );
    focus_the_about_plugin(&zellij);

    press_launch_or_focus_three_times(&zellij, &[&keys::ctrl('y')]);

    assert_session_manager_count(&zellij, 1);
    zellij.quit();
}

#[test]
fn launch_or_focus_plugin_with_a_tessera_url_reuses_the_running_instance() {
    let mut zellij = TestRunner::new(TERMINAL_SIZE)
        .with_top_bar()
        .with_config(
            r#"
keybinds {
    shared {
        bind "Ctrl y" {
            LaunchOrFocusPlugin "tessera:session-manager" {
                floating true
                move_to_focused_tab true
            };
        }
    }
}
"#,
        )
        .start();
    claim_first_terminal_and_wait_for_prompt(&zellij);
    focus_the_about_plugin(&zellij);

    press_launch_or_focus_three_times(&zellij, &[&keys::ctrl('y')]);

    assert_session_manager_count(&zellij, 1);
    zellij.quit();
}

#[test]
fn launch_plugin_opens_a_new_session_manager_every_time() {
    let mut zellij = start_with_session_manager_binding("LaunchPlugin", "floating true");
    focus_the_about_plugin(&zellij);

    press_launch_or_focus_three_times(&zellij, &[&keys::ctrl('y')]);

    assert_session_manager_count(&zellij, 3);
    zellij.quit();
}
