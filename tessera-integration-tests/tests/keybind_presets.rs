#![cfg(unix)]

use tessera_integration_tests::{
    col, keys, FakePtyHandle, GridSnapshot, Size, TestRunner, TestSession, PROMPT, TERMINAL_SIZE,
};
use tessera_utils::data::LayoutInfo;
use tessera_utils::input::options::Options;

const ARROW_DOWN: &[u8] = b"\x1b[B";
const ARROW_UP: &[u8] = b"\x1b[A";

const KEYBOARD_CATEGORY: usize = 2;
const ADVANCED_CATEGORY: usize = 9;
const KEYS_LINK: &str = "Key bindings and preset…";
const BACK_ON_KEYS_LINK: &str = "Opens the key bindings page";

const TMUX_SETTINGS: &[u8] = b"\x00\x1bc";
const CREATING_A_TAB: &str = "Ctrl+Space c to create a tab";
const CUSTOM_PRESET: &str = r#"
preset {
    name "Custom locked"
    example "Ctrl y" "to open settings"
    default_mode "locked"
    defaults {
        unlock "Ctrl g"
    }
}
keybinds {
    locked {
        bind "{unlock}" { SwitchToMode "Normal"; }
    }
    shared_among "normal" "locked" {
        bind "Ctrl y" { LaunchOrFocusPlugin "configuration" { floating true; }; }
    }
}
"#;

fn runner(size: Size) -> TestRunner {
    TestRunner::new(size).with_layout(LayoutInfo::BuiltIn("tab-bar-simple".to_owned()))
}

fn custom_preset_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("custom-locked.kdl"), CUSTOM_PRESET).unwrap();
    dir
}

fn custom_preset_config(dir: &tempfile::TempDir) -> String {
    format!("keybinds_dir \"{}\"", dir.path().display())
}

fn claim_prompt(zellij: &TestSession) -> FakePtyHandle {
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);
    zellij.wait_until("first terminal prompt rendered", |grid| {
        grid.tab_bar_appears() && grid.cursor_is_at(col(2).row(1))
    });
    terminal
}

fn wait_for_settings(zellij: &TestSession) {
    zellij.wait_until("settings screen opened", |grid_snapshot| {
        grid_snapshot.contains("unsaved change")
    });
}

fn open_keys_link(zellij: &TestSession) {
    zellij.wait_until("keyboard settings shown", |grid_snapshot| {
        grid_snapshot.contains(KEYS_LINK)
    });
    zellij.send_stdin(&keys::TAB);
    zellij.send_stdin(&keys::ENTER);
}

fn open_keys_page(zellij: &TestSession) {
    wait_for_settings(zellij);
    for _ in 0..KEYBOARD_CATEGORY {
        zellij.send_stdin(ARROW_DOWN);
    }
    open_keys_link(zellij);
}

fn open_keys_screen(zellij: &TestSession) {
    open_keys_page(zellij);
    zellij.wait_until("keys screen opened", |grid_snapshot| {
        grid_snapshot.contains("Preset")
            && (grid_snapshot.contains("Save as a preset") || grid_snapshot.contains("Unlock key"))
    });
}

fn choose_preset(zellij: &TestSession, arrow: &[u8], applied_marker: &str) {
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("preset list opened", |grid_snapshot| {
        grid_snapshot.contains("custom-locked") && grid_snapshot.contains("default")
    });
    zellij.send_stdin(arrow);
    zellij.send_stdin(&keys::ENTER);
    let applied_marker = applied_marker.to_owned();
    zellij.wait_until("preset applied to the running session", |grid_snapshot| {
        grid_snapshot.contains(&applied_marker)
    });
}

fn close_configuration(zellij: &TestSession) {
    zellij.send_stdin(&keys::ctrl('c'));
    zellij.wait_until("back on the keyboard settings", |grid_snapshot| {
        grid_snapshot.contains(BACK_ON_KEYS_LINK)
    });
    zellij.send_stdin(&keys::ESC);
    zellij.wait_until("configuration plugin closed", |grid_snapshot| {
        !grid_snapshot.contains("unsaved change")
    });
}

#[test]
fn switching_between_stock_and_custom_presets_updates_live_input() {
    let dir = custom_preset_dir();
    let mut zellij = runner(TERMINAL_SIZE)
        .with_config(&custom_preset_config(&dir))
        .start();
    let terminal = claim_prompt(&zellij);

    zellij.send_stdin(TMUX_SETTINGS);
    open_keys_screen(&zellij);
    choose_preset(&zellij, ARROW_DOWN, "Unlock key");
    close_configuration(&zellij);

    zellij.send_stdin(b"\x00");
    terminal.wait_for_stdin(
        "the custom locked preset passes the stock prefix through",
        |bytes| bytes.contains(&0),
    );
    zellij.send_stdin(&keys::ctrl('y'));
    open_keys_screen(&zellij);
    choose_preset(&zellij, ARROW_UP, CREATING_A_TAB);
    close_configuration(&zellij);

    zellij.send_stdin(b"\x00c");
    let second = zellij.expect_pty_spawn();
    second.output(PROMPT);
    zellij.wait_until("the restored stock prefix opens a tab", |grid| {
        grid.contains("Tab #2")
    });
    zellij.kill_session();
}

#[test]
fn saving_after_switching_to_a_custom_preset_writes_only_the_preset_attribute() {
    let dir = custom_preset_dir();
    let mut zellij = runner(TERMINAL_SIZE)
        .with_config(&custom_preset_config(&dir))
        .start();
    claim_prompt(&zellij);

    zellij.send_stdin(TMUX_SETTINGS);
    open_keys_screen(&zellij);
    choose_preset(&zellij, ARROW_DOWN, "Unlock key");
    zellij.wait_until("the custom preset and unsaved change appear", |grid| {
        grid.contains("custom-locked.kdl") && grid.contains("1 unsaved change")
    });

    zellij.send_stdin(&keys::ctrl('a'));
    zellij.wait_until("config saved", |grid| grid.contains("Saved to"));

    let written = std::fs::read_to_string(zellij.config_file_path().unwrap()).unwrap();
    assert!(
        written.contains("keybinds preset=\"custom-locked\""),
        "{written}"
    );
    assert!(!written.contains("bind \""), "{written}");
    assert!(!written.contains("keybinds clear-defaults"), "{written}");
    assert!(
        !written
            .lines()
            .any(|line| line.trim_start().starts_with("default_mode")),
        "{written}"
    );
    close_configuration(&zellij);
    zellij.kill_session();
}

#[test]
fn an_old_config_that_clears_the_defaults_gets_exactly_its_own_keys() {
    let mut zellij = runner(TERMINAL_SIZE)
        .with_config(
            r#"
keybinds clear-defaults=true {
    normal {
        bind "Ctrl y" { NewTab; }
    }
    shared {
        bind "Ctrl q" { Quit; }
    }
}
"#,
        )
        .start();
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);
    zellij.wait_until("first terminal prompt rendered", |grid_snapshot| {
        grid_snapshot.tab_bar_appears() && grid_snapshot.cursor_is_at(col(2).row(1))
    });

    zellij.send_stdin(&keys::ctrl('t'));
    terminal.wait_for_stdin("ctrl t reaches the terminal instead of tab mode", |bytes| {
        bytes.contains(&0x14)
    });
    zellij.send_stdin(&keys::ctrl('o'));
    terminal.wait_for_stdin(
        "ctrl o reaches the terminal instead of session mode",
        |bytes| bytes.contains(&0x0f),
    );

    zellij.send_stdin(&keys::ctrl('y'));
    let second_terminal = zellij.expect_pty_spawn();
    second_terminal.output(PROMPT);
    zellij.wait_until("a second tab opened", |grid_snapshot| {
        grid_snapshot.contains("Tab #2")
    });

    zellij.kill_session();
}

#[test]
fn a_custom_preset_given_on_the_command_line_applies_but_is_not_saved() {
    let dir = custom_preset_dir();
    let mut zellij = runner(TERMINAL_SIZE)
        .with_config(&custom_preset_config(&dir))
        .with_cli_options(Options {
            keybinds_preset: Some("custom-locked".to_owned()),
            ..Default::default()
        })
        .start();
    let terminal = claim_prompt(&zellij);
    zellij.send_stdin(b"\x00");
    terminal.wait_for_stdin(
        "custom locked preset passes the stock prefix through",
        |bytes| bytes.contains(&0),
    );
    zellij.send_stdin(&keys::ctrl('y'));
    open_keys_screen(&zellij);
    zellij.wait_until("the keys page names the command line preset", |grid| {
        grid.contains("command line")
            && grid.contains("custom-locked")
            && grid.contains("0 unsaved changes")
    });

    zellij.send_stdin(&keys::ctrl('a'));
    zellij.wait_until("config saved", |grid| grid.contains("Saved to"));
    let written = std::fs::read_to_string(zellij.config_file_path().unwrap()).unwrap();
    assert!(!written.contains("custom-locked"), "{written}");
    assert!(!written.contains("keybinds_preset"), "{written}");
    close_configuration(&zellij);
    zellij.kill_session();
}

#[test]
fn switching_away_from_custom_keybindings_also_drops_their_default_mode() {
    let mut zellij = runner(TERMINAL_SIZE)
        .with_config(
            r#"
default_mode "locked"
keybinds clear-defaults=true {
    locked {
        bind "Ctrl y" {
            LaunchOrFocusPlugin "configuration" {
                floating true
                move_to_focused_tab true
            };
        }
    }
    shared {
        bind "Ctrl q" { Quit; }
    }
}
"#,
        )
        .start();
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);
    zellij.wait_until("first terminal prompt rendered", |grid_snapshot| {
        grid_snapshot.tab_bar_appears() && grid_snapshot.cursor_is_at(col(2).row(1))
    });

    zellij.send_stdin(&keys::ctrl('y'));
    open_keys_page(&zellij);
    zellij.wait_until("custom keybindings shown", |grid_snapshot| {
        grid_snapshot.contains("Using custom keybinds block")
    });
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("preset list opened", |grid_snapshot| {
        grid_snapshot.contains("custom") && grid_snapshot.contains("default")
    });
    zellij.send_stdin(ARROW_DOWN);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until(
        "switch confirmation mentions the default mode",
        |grid_snapshot| {
            grid_snapshot.contains("Switch to a preset?") && grid_snapshot.contains("default mode")
        },
    );
    zellij.send_stdin(b"\x1b[C");
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("default preset applied in normal mode", |grid_snapshot| {
        grid_snapshot.contains(CREATING_A_TAB)
    });

    zellij.send_stdin(&keys::ctrl('a'));
    zellij.wait_until("config saved", |grid_snapshot| {
        grid_snapshot.contains("Saved to")
    });
    let written = std::fs::read_to_string(zellij.config_file_path().unwrap()).unwrap();
    assert!(
        !written
            .lines()
            .any(|line| line.trim_start().starts_with("default_mode")),
        "{}",
        written
    );
    assert!(!written.contains("keybinds clear-defaults"), "{}", written);

    zellij.kill_session();
}

fn row_containing(grid_snapshot: &GridSnapshot, needle: &str) -> String {
    grid_snapshot
        .lines()
        .into_iter()
        .find(|line| line.contains(needle))
        .unwrap_or_default()
}

#[test]
fn tab_moves_through_the_leader_key_fields_before_leaving_the_keys_page() {
    let mut zellij = runner(TERMINAL_SIZE).start();
    claim_prompt(&zellij);
    zellij.send_stdin(TMUX_SETTINGS);
    open_keys_screen(&zellij);

    zellij.send_stdin(&keys::TAB);
    zellij.send_stdin(&keys::TAB);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("the primary key list opened", |grid_snapshot| {
        grid_snapshot.contains("Ctrl Alt")
    });
    zellij.send_stdin(ARROW_DOWN);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("primary equal to secondary is refused", |grid_snapshot| {
        grid_snapshot.contains("must differ")
    });

    zellij.send_stdin(&keys::TAB);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("the secondary key list opened", |grid_snapshot| {
        grid_snapshot.contains("Ctrl Alt")
    });
    zellij.send_stdin(ARROW_DOWN);
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("the secondary key changed", |grid_snapshot| {
        row_containing(grid_snapshot, "Secondary key").contains("Super")
            && grid_snapshot.contains("1 unsaved change")
    });

    zellij.send_stdin(&keys::TAB);
    zellij.wait_until(
        "the keybindings below the preset are focused",
        |grid_snapshot| grid_snapshot.contains("search keys and actions"),
    );
    for _ in 0..4 {
        zellij.send_stdin(&keys::TAB);
    }
    zellij.wait_until("focus went back to the keys link", |grid_snapshot| {
        grid_snapshot.contains(BACK_ON_KEYS_LINK)
    });

    zellij.kill_session();
}

#[test]
fn the_keys_page_shows_stock_examples_and_links_custom_presets() {
    let dir = custom_preset_dir();
    let mut zellij = runner(Size {
        cols: 120,
        rows: 40,
    })
    .with_config(&custom_preset_config(&dir))
    .start();
    claim_prompt(&zellij);
    zellij.send_stdin(TMUX_SETTINGS);
    open_keys_screen(&zellij);
    let grid = zellij.wait_until("the stock TMUX examples", |grid| {
        grid.contains(CREATING_A_TAB) && grid.contains("Ctrl+Space o to open the session navigator")
    });
    let needle = "Ctrl+Space c to create";
    let row = grid.row_of_line(needle).unwrap();
    let line = grid.lines()[row].clone();
    let start = line[..line.find(needle).unwrap()].chars().count();
    assert!(!(start..start + needle.chars().count()).any(|col| grid.char_is_bold(col, row)));

    choose_preset(&zellij, ARROW_DOWN, "Unlock key");
    zellij.wait_until("the custom preset file link", |grid| {
        grid.contains("custom-locked.kdl")
    });
    zellij.kill_session();
}

fn left_click(zellij: &TestSession, column: usize, line: usize) {
    zellij.send_stdin(format!("\u{1b}[<0;{};{}M", column, line).as_bytes());
    zellij.send_stdin(format!("\u{1b}[<0;{};{}m", column, line).as_bytes());
}

#[test]
fn a_preset_from_the_keybinds_folder_links_to_its_file() {
    let keybinds_dir = tempfile::tempdir().unwrap();
    let preset_path = keybinds_dir.path().join("mine.kdl");
    std::fs::write(
        &preset_path,
        "preset {\n    description \"My own keys\"\n}\nkeybinds {\n    locked {\n        bind \"Ctrl g\" { SwitchToMode \"Normal\"; }\n    }\n    shared_except \"locked\" {\n        bind \"Ctrl g\" { SwitchToMode \"Locked\"; }\n        bind \"Ctrl o\" { SwitchToMode \"Session\"; }\n    }\n    session {\n        bind \"c\" { LaunchOrFocusPlugin \"configuration\" { floating true; }; SwitchToMode \"Normal\"; }\n    }\n    shared {\n        bind \"Ctrl q\" { Quit; }\n    }\n}\n",
    )
    .unwrap();
    let mut zellij = runner(TERMINAL_SIZE)
        .with_config(&format!(
            "mouse_mode true\nkeybinds_dir \"{}\"\nkeybinds preset=\"mine\"",
            keybinds_dir.path().display()
        ))
        .start();
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);
    zellij.wait_until("first terminal prompt rendered", |grid_snapshot| {
        grid_snapshot.tab_bar_appears() && grid_snapshot.cursor_is_at(col(2).row(1))
    });
    zellij.send_stdin(&keys::ctrl('o'));
    zellij.send_stdin(&keys::key('c'));
    open_keys_page(&zellij);
    let grid_snapshot = zellij.wait_until("the preset links to its file", |grid_snapshot| {
        grid_snapshot.contains("mine.kdl") && grid_snapshot.contains("Preset")
    });
    assert!(
        !grid_snapshot.contains("My own keys"),
        "{}",
        grid_snapshot.text
    );
    let row = grid_snapshot.row_of_line("mine.kdl").unwrap();
    let line = grid_snapshot.lines()[row].clone();
    let column = line[..line.find("mine.kdl").unwrap()].chars().count();

    left_click(&zellij, column + 2, row + 1);
    let editor = zellij.expect_pty_spawn();
    let action = format!("{:?}", editor.terminal_action());
    let folder_name = keybinds_dir.path().file_name().unwrap().to_str().unwrap();
    assert!(
        action.contains(&format!("{}/mine.kdl", folder_name)),
        "{}",
        action
    );

    zellij.kill_session();
}

#[test]
fn the_keys_page_fits_its_fields_at_the_default_size() {
    let mut zellij = runner(TERMINAL_SIZE).start();
    claim_prompt(&zellij);
    zellij.send_stdin(TMUX_SETTINGS);
    open_keys_screen(&zellij);
    zellij.wait_until("every field of the keys page is shown", |grid_snapshot| {
        grid_snapshot.contains(CREATING_A_TAB)
            && grid_snapshot.contains("Secondary key")
            && grid_snapshot.contains("Save as a preset")
    });
    for _ in 0..3 {
        zellij.send_stdin(&keys::TAB);
    }
    zellij.wait_until(
        "the last leader key is focused without scrolling the page",
        |grid_snapshot| {
            grid_snapshot.contains("<Space> - change") && grid_snapshot.contains(CREATING_A_TAB)
        },
    );
    zellij.kill_session();
}

#[test]
fn tab_past_the_fields_of_a_small_keys_page_reaches_the_keybindings_and_back() {
    let mut zellij = runner(Size {
        cols: 120,
        rows: 20,
    })
    .start();
    claim_prompt(&zellij);
    zellij.send_stdin(TMUX_SETTINGS);
    open_keys_page(&zellij);
    zellij.wait_until("the top of the keys page is shown", |grid_snapshot| {
        grid_snapshot.contains(CREATING_A_TAB)
    });
    for _ in 0..4 {
        zellij.send_stdin(&keys::TAB);
    }
    zellij.wait_until(
        "the keybindings below the preset are focused",
        |grid_snapshot| grid_snapshot.contains("search keys and actions"),
    );
    for _ in 0..4 {
        zellij.send_stdin(&keys::TAB);
    }
    zellij.wait_until(
        "back on the keys link when focus leaves the page",
        |grid_snapshot| {
            grid_snapshot.contains(BACK_ON_KEYS_LINK) && grid_snapshot.contains(KEYS_LINK)
        },
    );
    zellij.kill_session();
}

#[test]
fn the_preset_folder_set_on_the_files_page_lists_its_presets_on_the_keys_page() {
    let keybinds_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        keybinds_dir.path().join("from-new-folder.kdl"),
        "keybinds {\n}\n",
    )
    .unwrap();
    let mut zellij = runner(TERMINAL_SIZE).start();
    claim_prompt(&zellij);
    zellij.send_stdin(TMUX_SETTINGS);
    wait_for_settings(&zellij);
    for _ in 0..ADVANCED_CATEGORY {
        zellij.send_stdin(ARROW_DOWN);
    }
    zellij.wait_until("advanced settings shown", |grid_snapshot| {
        grid_snapshot.contains("Plugins and environment…")
    });
    zellij.send_stdin(&keys::TAB);
    let mut focused = false;
    for _ in 0..10 {
        let grid_snapshot = zellij.snapshot();
        if grid_snapshot.contains("Folder searched for keybinding presets") {
            focused = true;
            break;
        }
        zellij.send_stdin(ARROW_DOWN);
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert!(focused, "{}", zellij.snapshot().text);
    zellij.send_stdin(&keys::ENTER);
    zellij.send_stdin(keybinds_dir.path().display().to_string().as_bytes());
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until("the folder is applied", |grid_snapshot| {
        grid_snapshot.contains("1 unsaved change") && grid_snapshot.contains("● unsaved")
    });
    zellij.send_stdin(b"\x1b[D");
    zellij.wait_until("the category menu is focused", |grid_snapshot| {
        grid_snapshot.contains("<↓↑> - category")
    });
    for _ in 0..ADVANCED_CATEGORY - KEYBOARD_CATEGORY {
        zellij.send_stdin(ARROW_UP);
    }
    open_keys_link(&zellij);
    zellij.wait_until("keys page shown", |grid_snapshot| {
        grid_snapshot.contains("Save as a preset")
    });
    zellij.send_stdin(&keys::ENTER);
    zellij.wait_until(
        "the preset list shows the new folder's preset",
        |grid_snapshot| grid_snapshot.contains("from-new-folder"),
    );
    zellij.kill_session();
}

#[test]
fn a_command_line_preset_overrides_an_old_config_that_clears_the_defaults() {
    let mut zellij = runner(TERMINAL_SIZE)
        .with_config(
            r#"
keybinds clear-defaults=true {
    normal {
        bind "Ctrl y" { NewTab; }
    }
}
"#,
        )
        .with_cli_options(Options {
            keybinds_preset: Some("default".to_owned()),
            ..Default::default()
        })
        .start();
    let terminal = claim_prompt(&zellij);
    zellij.send_stdin(b"\x00c");
    let other = zellij.expect_pty_spawn();
    other.output(PROMPT);
    zellij.wait_until("the preset creates a tab", |grid| grid.contains("Tab #2"));
    assert!(!terminal.stdin_bytes().contains(&0));
    zellij.kill_session();
}

#[test]
fn a_command_line_preset_overrides_the_config_default_mode() {
    let mut zellij = runner(TERMINAL_SIZE)
        .with_config("default_mode \"locked\"")
        .with_cli_options(Options {
            keybinds_preset: Some("default".to_owned()),
            ..Default::default()
        })
        .start();
    let terminal = claim_prompt(&zellij);
    zellij.send_stdin(b"\x00c");
    let other = zellij.expect_pty_spawn();
    other.output(PROMPT);
    zellij.wait_until(
        "normal mode accepts the stock prefix and opens a tab",
        |grid| grid.contains("Tab #2"),
    );
    assert!(!terminal.stdin_bytes().contains(&0));
    zellij.kill_session();
}
