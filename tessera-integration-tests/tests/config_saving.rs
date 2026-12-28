#![cfg(unix)]

use tessera_integration_tests::{keys, TestRunner, TestSession, PROMPT, TERMINAL_SIZE};

use tessera_utils::data::LayoutInfo;

const ARROW_DOWN: &[u8] = b"\x1b[B";

const CUSTOM_PRESET: &str =
    include_str!("../../tessera-utils/src/test-fixtures/keybind-presets/custom-locked.kdl");

fn runner() -> TestRunner {
    TestRunner::new(TERMINAL_SIZE).with_layout(LayoutInfo::BuiltIn("tab-bar-simple".to_owned()))
}

fn start_tessera() -> TestSession {
    runner().start()
}

fn wait_for_first_prompt(zellij: &TestSession) {
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);
    zellij.wait_until("first terminal prompt rendered", |grid| {
        grid.tab_bar_appears() && grid.contains("$ ")
    });
}

fn open_settings(zellij: &TestSession) {
    zellij.send_stdin(b"\x00\x1bc");
    zellij.wait_until("settings screen opened", |grid_snapshot| {
        grid_snapshot.contains("unsaved change")
    });
}

fn hide_session_name_in_frames(zellij: &TestSession) {
    zellij.send_stdin(&keys::key('/'));
    zellij.send_stdin(b"hide session");
    zellij.wait_until("search shows the setting", |grid_snapshot| {
        grid_snapshot.contains("Hide session name")
    });
    zellij.send_stdin(&keys::ENTER);
    zellij.send_stdin(&keys::SPACE);
    zellij.wait_until("the change is unsaved", |grid_snapshot| {
        grid_snapshot.contains("● unsaved") && grid_snapshot.contains("1 unsaved change ")
    });
}

const HIDE_SESSION_NAME_BLOCK: &str =
    "ui {\n    pane_frames {\n        hide_session_name true\n    }\n}\n";

#[test]
fn saving_writes_only_the_changed_lines_and_keeps_comments() {
    let preset_dir = tempfile::tempdir().unwrap();
    std::fs::write(preset_dir.path().join("custom-locked.kdl"), CUSTOM_PRESET).unwrap();
    let mut zellij = runner()
        .with_config(&format!(
            "// a comment the user wrote\nkeybinds_dir \"{}\"\n",
            preset_dir.path().display()
        ))
        .start();
    wait_for_first_prompt(&zellij);
    let config_file_path = zellij.config_file_path().unwrap();
    let original = std::fs::read_to_string(&config_file_path).unwrap();
    open_settings(&zellij);
    hide_session_name_in_frames(&zellij);

    zellij.send_stdin(&keys::ESC);
    zellij.wait_until("search closed", |grid_snapshot| {
        grid_snapshot.contains("<↓↑> - category")
    });
    zellij.send_stdin(ARROW_DOWN);
    zellij.send_stdin(ARROW_DOWN);
    zellij.wait_until("keyboard settings shown", |grid_snapshot| {
        grid_snapshot.contains("Key bindings and preset…")
    });
    zellij.send_stdin(&keys::TAB);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("keys page shown", |grid_snapshot| {
        grid_snapshot.contains("Save as a preset")
    });
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("preset list opened", |grid_snapshot| {
        grid_snapshot.contains("custom-locked")
    });
    zellij.send_stdin(ARROW_DOWN);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("both changes are unsaved", |grid_snapshot| {
        grid_snapshot.contains("2 unsaved changes") && grid_snapshot.contains("Unlock key")
    });

    zellij.send_stdin(&keys::ctrl('a'));
    let grid_snapshot = zellij.wait_until("saved without a confirmation", |grid_snapshot| {
        grid_snapshot.contains("Saved to")
    });
    assert!(!grid_snapshot.contains("Save settings?"));
    let written = std::fs::read_to_string(&config_file_path).unwrap();
    assert_eq!(
        written,
        format!(
            "{}{}keybinds preset=\"custom-locked\"\n",
            original, HIDE_SESSION_NAME_BLOCK
        )
    );
    assert!(written.contains("// a comment the user wrote"));
    zellij.wait_until("nothing is left unsaved", |grid_snapshot| {
        grid_snapshot.contains("0 unsaved changes")
    });
    zellij.kill_session();
}

fn change_then_edit_the_file_outside(zellij: &TestSession) -> (std::path::PathBuf, String) {
    let config_file_path = zellij.config_file_path().unwrap();
    open_settings(zellij);
    hide_session_name_in_frames(zellij);
    let mut outside = std::fs::read_to_string(&config_file_path).unwrap();
    outside.push_str("// edited in another program\n");
    std::fs::write(&config_file_path, &outside).unwrap();
    zellij.send_stdin(&keys::ctrl('a'));
    zellij.wait_until("the outside change is reported", |grid_snapshot| {
        grid_snapshot.contains("changed outside Tessera")
            && grid_snapshot.contains("Overwrite:")
            && grid_snapshot.contains("Reload:")
            && grid_snapshot.contains("Cancel")
    });
    (config_file_path, outside)
}

#[test]
fn overwrite_after_an_outside_edit_applies_the_changes_to_the_edited_file() {
    let mut zellij = start_tessera();
    wait_for_first_prompt(&zellij);
    let (config_file_path, outside) = change_then_edit_the_file_outside(&zellij);

    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("saved", |grid_snapshot| {
        grid_snapshot.contains("Saved to") && grid_snapshot.contains("0 unsaved changes")
    });
    let written = std::fs::read_to_string(&config_file_path).unwrap();
    assert_eq!(written, format!("{}{}", outside, HIDE_SESSION_NAME_BLOCK));
    zellij.kill_session();
}

#[test]
fn reload_after_an_outside_edit_keeps_the_changes_unsaved() {
    let mut zellij = start_tessera();
    wait_for_first_prompt(&zellij);
    let (config_file_path, outside) = change_then_edit_the_file_outside(&zellij);

    zellij.send_stdin(ARROW_DOWN);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("reloaded with the change kept", |grid_snapshot| {
        grid_snapshot.contains("Reloaded the config file")
            && grid_snapshot.contains("1 unsaved change ")
    });
    assert_eq!(std::fs::read_to_string(&config_file_path).unwrap(), outside);

    zellij.send_stdin(&keys::ctrl('a'));
    zellij.wait_until("saved without asking again", |grid_snapshot| {
        grid_snapshot.contains("Saved to") && grid_snapshot.contains("0 unsaved changes")
    });
    let written = std::fs::read_to_string(&config_file_path).unwrap();
    assert_eq!(written, format!("{}{}", outside, HIDE_SESSION_NAME_BLOCK));
    zellij.kill_session();
}

#[test]
fn cancel_after_an_outside_edit_writes_nothing() {
    let mut zellij = start_tessera();
    wait_for_first_prompt(&zellij);
    let (config_file_path, outside) = change_then_edit_the_file_outside(&zellij);

    zellij.send_stdin(&keys::ESC);
    zellij.wait_until("not saved", |grid_snapshot| {
        grid_snapshot.contains("Not saved")
            && grid_snapshot.contains("1 unsaved change ")
            && !grid_snapshot.contains("changed outside Tessera")
    });
    assert_eq!(std::fs::read_to_string(&config_file_path).unwrap(), outside);
    zellij.kill_session();
}

#[test]
fn closing_the_settings_pane_during_a_theme_preview_restores_the_theme() {
    let mut zellij = start_tessera();
    wait_for_first_prompt(&zellij);
    open_settings(&zellij);
    zellij.send_stdin(ARROW_DOWN);
    zellij.wait_until("appearance settings shown", |grid_snapshot| {
        grid_snapshot.contains("Theme (dark terminal)")
    });
    zellij.send_stdin(&keys::TAB);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("theme list opened", |grid_snapshot| {
        grid_snapshot.contains("● default") && grid_snapshot.contains("ansi")
    });
    zellij.send_stdin(ARROW_DOWN);
    zellij.wait_until("the highlighted theme is previewed", |grid_snapshot| {
        grid_snapshot.contains("1 unsaved change ")
    });

    zellij.send_stdin(b"\x00x");
    zellij.wait_until("settings pane closed", |grid_snapshot| {
        !grid_snapshot.contains("unsaved change")
    });

    open_settings(&zellij);
    zellij.wait_until(
        "the original theme is back and nothing is unsaved",
        |grid_snapshot| grid_snapshot.contains("0 unsaved changes"),
    );
    zellij.kill_session();
}
