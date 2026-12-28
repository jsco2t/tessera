#![cfg(unix)]

use tessera_integration_tests::{
    assert_same_rendered_grid, keys, GridSnapshot, LayoutInfo, TestRunner, TestSession, PROMPT,
    TERMINAL_SIZE,
};
use tessera_utils::cli::CliAction;

const TMUX_MODE_HINT: &str = "- Focus pane left";
const TAB_BAR_MENU_ITEM: &str = "Hide tab bar";
const SHOW_BARS_MENU_ITEM: &str = "Show bars";

fn start_tessera_with(extra_config: &str) -> TestSession {
    TestRunner::new(TERMINAL_SIZE)
        .with_config(&format!("default_layout \"tab-bar\"\n{extra_config}"))
        .start()
}

fn start_without_contextual_help() -> TestSession {
    let layout = r#"
layout {
    pane size=1 borderless=true {
        plugin location="tab-bar" {
            mode_indicator true
            contextual_help false
        }
    }
    pane
}
"#;
    TestRunner::new(TERMINAL_SIZE)
        .with_config("hidden_bars_notification false")
        .with_layout(LayoutInfo::Stringified(layout.to_owned()))
        .start()
}

fn toggle_bars_via_keybinding(zellij: &TestSession) {
    zellij.send_stdin(&[0]);
    zellij.send_stdin(b"\x1bb");
}

fn wait_for_top_bar(tessera: &TestSession) {
    let pane = tessera.expect_pty_spawn();
    pane.output(PROMPT);
    pane.output(b"TOP-BAR-TERMINAL-READY");
    tessera.wait_until("the top bar and terminal are ready", |grid| {
        grid.tab_bar_appears() && grid.contains("TOP-BAR-TERMINAL-READY")
    });
}

fn bars_are_hidden(grid_snapshot: &GridSnapshot) -> bool {
    !grid_snapshot.workspace_interface_appears()
}

fn sgr_press(column: usize, line: usize, button: u8) -> Vec<u8> {
    format!("\u{1b}[<{};{};{}M", button, column, line).into_bytes()
}

fn sgr_release(column: usize, line: usize, button: u8) -> Vec<u8> {
    format!("\u{1b}[<{};{};{}m", button, column, line).into_bytes()
}

fn right_click(zellij: &TestSession, column: usize, line: usize) {
    zellij.send_stdin(&sgr_press(column, line, 2));
    zellij.send_stdin(&sgr_release(column, line, 2));
}

fn left_click(zellij: &TestSession, column: usize, line: usize) {
    zellij.send_stdin(&sgr_press(column, line, 0));
    zellij.send_stdin(&sgr_release(column, line, 0));
}

fn click_menu_item(zellij: &TestSession, grid_snapshot: &GridSnapshot, label: &str) {
    let row = grid_snapshot
        .row_of_line(label)
        .unwrap_or_else(|| panic!("menu item {} is not on screen", label));
    let line = grid_snapshot.lines()[row].clone();
    let byte_index = line.find(label).unwrap();
    let column = line[..byte_index].chars().count();
    left_click(zellij, column + 2, row + 1);
}

#[test]
fn the_toggle_key_hides_the_bars_and_brings_them_back_unchanged() {
    let mut zellij = start_tessera_with("hidden_bars_notification false");
    wait_for_top_bar(&zellij);
    zellij.send_stdin(&[0, b'v']);
    let right = zellij.expect_pty_spawn();
    right.output(PROMPT);
    right.output(b"RIGHT-PANE-READY");
    let settled = |grid: &GridSnapshot| {
        grid.tab_bar_appears()
            && grid.lines()[0].contains("NORMAL")
            && grid.contains("TOP-BAR-TERMINAL-READY")
            && grid.contains("RIGHT-PANE-READY")
    };
    let before = zellij.wait_until_quiet_for_up_to(
        "two panes settled with their top bar",
        std::time::Duration::from_millis(250),
        settled,
    );

    toggle_bars_via_keybinding(&zellij);
    zellij.wait_until("the top bar hidden", bars_are_hidden);

    toggle_bars_via_keybinding(&zellij);
    let after = zellij.wait_until_quiet_for_up_to(
        "both panes and the top bar restored in Normal",
        std::time::Duration::from_millis(250),
        settled,
    );
    assert_same_rendered_grid(&after, &before, "panes and bars are restored exactly");
    zellij.quit();
}

#[test]
fn hiding_a_named_top_bar_does_not_change_the_selected_interface() {
    let mut tessera = start_tessera_with("hidden_bars_notification false");
    wait_for_top_bar(&tessera);

    let exit_code = tessera.run_cli_action(CliAction::HideBars {
        bars: vec!["tab-bar".to_owned()],
    });
    assert_eq!(exit_code, 0);
    tessera.wait_until("the top bar is hidden", bars_are_hidden);

    let exit_code = tessera.run_cli_action(CliAction::ShowBars);
    assert_eq!(exit_code, 0);
    tessera.wait_until("the same top bar is back", |grid| grid.tab_bar_appears());
    tessera.quit();
}

#[test]
fn hiding_the_bars_says_how_to_bring_them_back() {
    let mut zellij = start_tessera_with("hidden_bars_notification true");
    wait_for_top_bar(&zellij);

    toggle_bars_via_keybinding(&zellij);
    zellij.wait_until("the notice names what was hidden", |grid_snapshot| {
        bars_are_hidden(grid_snapshot) && grid_snapshot.contains("Bars hidden.")
    });
    zellij.quit();
}

#[test]
fn key_hints_appear_in_a_mode_while_the_bars_are_hidden_and_leave_with_it() {
    let mut zellij = start_without_contextual_help();
    wait_for_top_bar(&zellij);

    toggle_bars_via_keybinding(&zellij);
    zellij.wait_until("the top bar hidden", |grid_snapshot| {
        bars_are_hidden(grid_snapshot) && !grid_snapshot.contains(TMUX_MODE_HINT)
    });

    zellij.send_stdin(&[0]);
    zellij.wait_until(
        "TMUX keys shown in a framed corner popup",
        |grid_snapshot| {
            bars_are_hidden(grid_snapshot)
                && grid_snapshot.contains("╭─ TMUX ")
                && grid_snapshot.contains("╰─")
                && grid_snapshot.contains(TMUX_MODE_HINT)
        },
    );

    zellij.send_stdin(&keys::ESC);
    zellij.wait_until("key hints closed back in the base mode", |grid_snapshot| {
        bars_are_hidden(grid_snapshot) && !grid_snapshot.contains(TMUX_MODE_HINT)
    });
    zellij.quit();
}

#[test]
fn key_hints_stay_away_while_the_top_bar_shows_the_mode() {
    let mut tessera = start_without_contextual_help();
    wait_for_top_bar(&tessera);

    tessera.send_stdin(&[0]);
    let visible = tessera.wait_until("the top bar shows TMUX mode", |grid| {
        grid.lines()[0].contains("TMUX")
    });
    assert!(!visible.contains("╭─ TMUX "), "{}", visible.text);

    let exit_code = tessera.run_cli_action(CliAction::HideBars {
        bars: vec!["tab-bar".to_owned()],
    });
    assert_eq!(exit_code, 0);
    tessera.wait_until("key hints appear once the top bar is hidden", |grid| {
        bars_are_hidden(grid) && grid.contains("╭─ TMUX ") && grid.contains(TMUX_MODE_HINT)
    });
    tessera.quit();
}

#[test]
fn stock_help_stays_available_when_the_top_bar_is_hidden() {
    let mut tessera = start_tessera_with("hidden_bars_notification false");
    wait_for_top_bar(&tessera);
    toggle_bars_via_keybinding(&tessera);
    tessera.wait_until("the stock top bar is hidden", bars_are_hidden);

    tessera.send_stdin(&[keys::TMUX_PREFIX]);
    let full_help = |grid: &GridSnapshot| {
        bars_are_hidden(grid) && grid.contains("┌ TMUX") && grid.contains("Focus pane left")
    };
    let grid = tessera.wait_until_quiet_for_up_to(
        "one contextual help overlay",
        std::time::Duration::from_millis(400),
        full_help,
    );
    assert!(!grid.contains("╭─ TMUX "), "{}", grid.text);

    tessera.send_stdin(&keys::ESC);
    tessera.wait_until("the overlay closes with command mode", |grid| {
        bars_are_hidden(grid) && !grid.contains("Focus pane left")
    });
    tessera.quit();
}

#[test]
fn key_hints_only_show_to_the_user_who_is_in_the_mode() {
    let mut zellij = start_without_contextual_help();
    wait_for_top_bar(&zellij);
    let second_client = zellij.attach_client(TERMINAL_SIZE);

    toggle_bars_via_keybinding(&zellij);
    zellij.wait_until("the top bar hidden", |grid_snapshot| {
        bars_are_hidden(grid_snapshot) && !grid_snapshot.contains(TMUX_MODE_HINT)
    });
    second_client.wait_until("the top bar hidden for the second user", bars_are_hidden);

    zellij.send_stdin(&[0]);
    zellij.wait_until("the first user sees the key hints", |grid_snapshot| {
        grid_snapshot.contains(TMUX_MODE_HINT)
    });
    let second_grid = second_client.snapshot();
    assert!(
        !second_grid.contains(TMUX_MODE_HINT),
        "the second user is not in a mode and sees no key hints:\n{}",
        second_grid.text
    );
    zellij.quit();
}

#[test]
fn the_right_click_menu_hides_the_clicked_bar_and_shows_the_bars_again() {
    let mut zellij = start_tessera_with("mouse_mode true\nhidden_bars_notification false");
    wait_for_top_bar(&zellij);
    zellij.wait_until("the top bar shown", |grid_snapshot| {
        grid_snapshot.tab_bar_appears()
    });

    right_click(&zellij, 60, 1);
    let grid_snapshot = zellij
        .wait_until("the bar menu offers to hide the top bar", |grid_snapshot| {
            grid_snapshot.contains(TAB_BAR_MENU_ITEM)
        });
    assert!(
        !grid_snapshot.contains(SHOW_BARS_MENU_ITEM),
        "nothing is hidden yet, so there is nothing to show:\n{}",
        grid_snapshot.text
    );
    click_menu_item(&zellij, &grid_snapshot, TAB_BAR_MENU_ITEM);
    zellij.wait_until("the clicked top bar is hidden", |grid_snapshot| {
        bars_are_hidden(grid_snapshot) && !grid_snapshot.contains(TAB_BAR_MENU_ITEM)
    });

    right_click(&zellij, 30, 10);
    let grid_snapshot = zellij
        .wait_until("the pane menu offers to show the bars", |grid_snapshot| {
            grid_snapshot.contains(SHOW_BARS_MENU_ITEM)
        });
    click_menu_item(&zellij, &grid_snapshot, SHOW_BARS_MENU_ITEM);
    zellij.wait_until("the top bar is back", |grid_snapshot| {
        grid_snapshot.tab_bar_appears() && !grid_snapshot.contains(SHOW_BARS_MENU_ITEM)
    });
    zellij.quit();
}

#[test]
fn the_pane_menu_offers_to_show_the_bars_only_while_they_are_hidden() {
    let mut zellij = start_tessera_with("mouse_mode true\nhidden_bars_notification false");
    wait_for_top_bar(&zellij);
    zellij.wait_until("the top bar shown", |grid_snapshot| {
        grid_snapshot.tab_bar_appears()
    });

    right_click(&zellij, 30, 10);
    let grid_snapshot = zellij.wait_until("the pane menu opened", |grid_snapshot| {
        grid_snapshot.contains("Close pane")
    });
    assert!(
        !grid_snapshot.contains(SHOW_BARS_MENU_ITEM),
        "nothing is hidden yet, so there is nothing to show:\n{}",
        grid_snapshot.text
    );
    zellij.send_stdin(&keys::ESC);
    zellij.wait_until("the pane menu closed", |grid_snapshot| {
        !grid_snapshot.contains("Close pane")
    });

    toggle_bars_via_keybinding(&zellij);
    zellij.wait_until("every bar is hidden", bars_are_hidden);

    right_click(&zellij, 30, 10);
    let grid_snapshot =
        zellij.wait_until("the pane menu offers to show the bars", |grid_snapshot| {
            grid_snapshot.contains(SHOW_BARS_MENU_ITEM) && grid_snapshot.contains("Close pane")
        });
    click_menu_item(&zellij, &grid_snapshot, SHOW_BARS_MENU_ITEM);
    zellij.wait_until("the top bar are back", |grid_snapshot| {
        grid_snapshot.tab_bar_appears()
    });
    zellij.quit();
}
