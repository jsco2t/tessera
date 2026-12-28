#![cfg(unix)]

use std::time::Duration;
use tessera_integration_tests::attention::needs_you;
use tessera_integration_tests::inbox::{open_inbox_on, ATTENTION_CONFIG, SESSIONS_HELP};
use tessera_integration_tests::{
    claim_first_terminal_and_wait_for_prompt, keys, Size, TestRunner, TestSession, TERMINAL_SIZE,
};

const BROWSER_SIZE: Size = Size {
    cols: 140,
    rows: 44,
};
const LEFT: &[u8] = b"\x1b[D";
const HOME: &[u8] = b"\x1b[H";
const END: &[u8] = b"\x1b[F";
const DELETE: &[u8] = b"\x1b[3~";
const SHIFT_DELETE: &[u8] = b"\x1b[3;2~";
const BACKSPACE: &[u8] = b"\x7f";
const EMPTY_PREVIEW: &str = "Select a session to see its preview";

fn start_session_manager() -> TestSession {
    let session = TestRunner::new(BROWSER_SIZE)
        .with_top_bar()
        .with_config(ATTENTION_CONFIG)
        .start();
    claim_first_terminal_and_wait_for_prompt(&session);
    session.send_stdin(&keys::INBOX_KEY);
    session.wait_until("the terminal session manager is open", |grid| {
        grid.contains(SESSIONS_HELP)
    });
    session
}

#[test]
fn exited_sessions_are_collapsed_under_one_line_in_the_sessions_view() {
    let background = TestRunner::new(TERMINAL_SIZE)
        .with_top_bar()
        .skip_concurrency_slot()
        .start_in_background();
    leave_older_exited_sessions(&["gone-one", "gone-two"]);
    let mut session = start_session_manager();
    let grid_snapshot = session.wait_until("the exited sessions are folded", |grid_snapshot| {
        grid_snapshot.contains("▸ Exited (2)") && grid_snapshot.contains(background.session_name())
    });
    assert!(!grid_snapshot.contains("gone-one"));
    let lines = grid_snapshot.lines();
    let row = lines.iter().position(|l| l.contains("Exited (2)")).unwrap();
    let column = lines[row][..lines[row].find("Exited").unwrap()]
        .chars()
        .count();
    session.send_stdin(&keys::sgr_click(column, row));
    session.wait_until("the exited sessions unfold", |grid_snapshot| {
        grid_snapshot.contains("▾ Exited (2)")
            && grid_snapshot.contains("gone-one")
            && grid_snapshot.contains("gone-two")
    });
    session.quit();
}

const RECENT_SESSIONS: [&str; 3] = ["recent-a", "recent-b", "recent-c"];

fn leave_exited_sessions_used(names: &[&str], seconds_ago: u64) {
    let index = tessera_utils::session_index::SessionIndex::open_default().unwrap();
    let used = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - seconds_ago;
    for name in names {
        let folder = tessera_utils::consts::session_info_folder_for_session(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("session-layout.kdl"), "layout {\n    pane\n}\n").unwrap();
        index.ensure_row(name, used).unwrap();
    }
}

fn leave_older_exited_sessions(names: &[&str]) {
    leave_exited_sessions_used(names, 600);
    leave_exited_sessions_used(&RECENT_SESSIONS, 0);
}

fn saved_layout_exists(name: &str) -> bool {
    tessera_utils::consts::session_info_folder_for_session(name)
        .join("session-layout.kdl")
        .exists()
}

fn position(
    grid_snapshot: &tessera_integration_tests::GridSnapshot,
    needle: &str,
) -> (usize, usize) {
    let lines = grid_snapshot.lines();
    let row = lines
        .iter()
        .position(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("{:?} is not on screen:\n{}", needle, grid_snapshot.text));
    let column = lines[row][..lines[row].find(needle).unwrap()]
        .chars()
        .count();
    (column, row)
}

fn list_position(
    grid_snapshot: &tessera_integration_tests::GridSnapshot,
    needle: &str,
) -> (usize, usize) {
    let lines = grid_snapshot.lines();
    let row = lines
        .iter()
        .position(|line| line.contains(needle) && !line.contains('┌'))
        .unwrap_or_else(|| panic!("{:?} is not listed:\n{}", needle, grid_snapshot.text));
    let column = lines[row][..lines[row].find(needle).unwrap()]
        .chars()
        .count();
    (column, row)
}

fn is_selected(grid_snapshot: &tessera_integration_tests::GridSnapshot, needle: &str) -> bool {
    if !grid_snapshot.contains(needle) {
        return false;
    }
    if needle.starts_with("Exited") {
        return grid_snapshot.contains(EMPTY_PREVIEW);
    }
    grid_snapshot
        .lines()
        .iter()
        .any(|line| line.contains(&format!("┌ {} ", needle)))
}

fn is_coloured(code: Option<tessera_integration_tests::client_screen::AnsiCode>) -> bool {
    !matches!(
        code,
        None | Some(tessera_integration_tests::client_screen::AnsiCode::Reset)
    )
}

fn wait_for_selected(session: &tessera_integration_tests::TestSession, needle: &str) {
    session.wait_until(&format!("{:?} to be selected", needle), |grid_snapshot| {
        is_selected(grid_snapshot, needle)
    });
}

#[test]
fn the_keyboard_walks_onto_into_and_out_of_the_exited_group() {
    let background = TestRunner::new(TERMINAL_SIZE)
        .with_top_bar()
        .skip_concurrency_slot()
        .start_in_background();
    leave_older_exited_sessions(&["gone-one", "gone-two"]);
    let live = background.session_name().to_owned();
    let mut session = start_session_manager();
    session.wait_until("the exited sessions are folded", |grid_snapshot| {
        grid_snapshot.contains("▸ Exited (2)") && grid_snapshot.contains(&live)
    });
    session.send_stdin(&keys::DOWN);
    wait_for_selected(&session, &live);
    session.send_stdin(&keys::DOWN);
    wait_for_selected(&session, session.session_name());
    session.send_stdin(&keys::DOWN);
    wait_for_selected(&session, RECENT_SESSIONS[0]);
    session.send_stdin(&keys::UP);
    wait_for_selected(&session, session.session_name());
    session.send_stdin(&keys::UP);
    wait_for_selected(&session, &live);
    session.send_stdin(END);
    wait_for_selected(&session, "Exited (2)");
    session.send_stdin(&keys::UP);
    wait_for_selected(&session, RECENT_SESSIONS[2]);
    session.send_stdin(&keys::DOWN);
    wait_for_selected(&session, "Exited (2)");
    session.send_stdin(&keys::RIGHT);
    session.wait_until("right opens the group", |grid_snapshot| {
        grid_snapshot.contains("▾ Exited (2)") && is_selected(grid_snapshot, "Exited (2)")
    });
    session.send_stdin(&keys::RIGHT);
    wait_for_selected(&session, "gone-one");
    session.send_stdin(LEFT);
    wait_for_selected(&session, "Exited (2)");
    session.send_stdin(LEFT);
    session.wait_until("left closes the group", |grid_snapshot| {
        grid_snapshot.contains("▸ Exited (2)") && !grid_snapshot.contains("gone-one")
    });
    session.send_stdin(&keys::ENTER);
    session.wait_until("enter opens the group", |grid_snapshot| {
        grid_snapshot.contains("▾ Exited (2)") && grid_snapshot.contains("gone-two")
    });
    session.send_stdin(END);
    wait_for_selected(&session, "gone-two");
    session.send_stdin(HOME);
    wait_for_selected(&session, &live);
    session.send_stdin(END);
    wait_for_selected(&session, "gone-two");
    session.send_stdin(LEFT);
    wait_for_selected(&session, "Exited (2)");
    session.send_stdin(&keys::ENTER);
    session.wait_until("enter closes the group", |grid_snapshot| {
        grid_snapshot.contains("▸ Exited (2)")
    });
    session.send_stdin(HOME);
    wait_for_selected(&session, &live);
    session.send_stdin(END);
    wait_for_selected(&session, "Exited (2)");
    session.quit();
}

#[test]
fn searching_opens_the_exited_group_and_clearing_the_search_folds_it_again() {
    let background = TestRunner::new(TERMINAL_SIZE)
        .with_top_bar()
        .skip_concurrency_slot()
        .start_in_background();
    leave_older_exited_sessions(&["gone-one", "gone-two"]);
    let mut session = start_session_manager();
    session.wait_until("the exited sessions are folded", |grid_snapshot| {
        grid_snapshot.contains("▸ Exited (2)") && grid_snapshot.contains(background.session_name())
    });
    for character in "two".chars() {
        session.send_stdin(&keys::key(character));
    }
    session.wait_until(
        "the match is shown under an opened header",
        |grid_snapshot| {
            grid_snapshot.contains("▾ Exited (1)")
                && grid_snapshot.contains("gone-two")
                && !grid_snapshot.contains("gone-one")
        },
    );
    for _ in 0..3 {
        session.send_stdin(BACKSPACE);
    }
    session.wait_until("clearing the search folds the group", |grid_snapshot| {
        grid_snapshot.contains("▸ Exited (2)") && !grid_snapshot.contains("gone-two")
    });
    session.quit();
}

#[test]
fn the_most_recent_exited_sessions_are_listed_above_the_folded_rest() {
    let background = TestRunner::new(TERMINAL_SIZE)
        .with_top_bar()
        .skip_concurrency_slot()
        .start_in_background();
    leave_older_exited_sessions(&["gone-one"]);
    let mut session = start_session_manager();
    let grid_snapshot = session.wait_until("the recent sessions are listed", |grid_snapshot| {
        grid_snapshot.contains("Recent")
            && RECENT_SESSIONS
                .iter()
                .all(|name| grid_snapshot.contains(name))
            && grid_snapshot.contains("▸ Exited (1)")
            && grid_snapshot.contains(background.session_name())
    });
    assert!(
        !grid_snapshot.contains("gone-one"),
        "{}",
        grid_snapshot.text
    );
    let (_, heading_row) = list_position(&grid_snapshot, "Recent");
    let (_, first_row) = list_position(&grid_snapshot, RECENT_SESSIONS[0]);
    let (_, exited_row) = list_position(&grid_snapshot, "Exited (1)");
    assert!(heading_row < first_row && first_row < exited_row);
    session.quit();
}

#[test]
fn shift_delete_asks_and_then_deletes_every_exited_session() {
    let background = TestRunner::new(TERMINAL_SIZE)
        .with_top_bar()
        .skip_concurrency_slot()
        .start_in_background();
    leave_older_exited_sessions(&["gone-one"]);
    let mut session = start_session_manager();
    session.wait_until("the exited sessions are listed", |grid_snapshot| {
        grid_snapshot.contains("▸ Exited (1)") && grid_snapshot.contains(background.session_name())
    });
    session.send_stdin(SHIFT_DELETE);
    session.wait_until("the deletion is confirmed first", |grid_snapshot| {
        grid_snapshot.contains("This will delete all 4 exited sessions")
            && grid_snapshot.contains("Are you sure? (y/n)")
    });
    session.send_stdin(&keys::key('n'));
    session.wait_until("no cancels", |grid_snapshot| {
        grid_snapshot.contains("▸ Exited (1)") && !grid_snapshot.contains("Are you sure")
    });
    assert!(saved_layout_exists("gone-one"));
    session.send_stdin(SHIFT_DELETE);
    session.wait_until("the question is asked again", |grid_snapshot| {
        grid_snapshot.contains("This will delete all 4 exited sessions")
    });
    session.send_stdin(&keys::key('y'));
    tessera_integration_tests::wait_for("the exited sessions are deleted", || {
        !saved_layout_exists("gone-one")
            && RECENT_SESSIONS
                .iter()
                .all(|name| !saved_layout_exists(name))
    });
    session.wait_until("the list has no exited sessions", |grid_snapshot| {
        !grid_snapshot.contains("Exited")
            && !grid_snapshot.contains("Recent")
            && grid_snapshot.contains(background.session_name())
    });
    session.quit();
}

#[test]
fn delete_and_rename_do_nothing_on_the_exited_header_and_it_has_no_preview() {
    let background = TestRunner::new(TERMINAL_SIZE)
        .with_top_bar()
        .skip_concurrency_slot()
        .start_in_background();
    leave_older_exited_sessions(&["gone-one", "gone-two"]);
    let live = background.session_name().to_owned();
    let mut session = start_session_manager();
    session.wait_until("the exited sessions are folded", |grid_snapshot| {
        grid_snapshot.contains("▸ Exited (2)") && grid_snapshot.contains(&live)
    });
    session.send_stdin(&keys::DOWN);
    session.wait_until("the live session is previewed", |grid_snapshot| {
        is_selected(grid_snapshot, &live) && !grid_snapshot.contains(EMPTY_PREVIEW)
    });
    session.send_stdin(END);
    session.wait_until("the header has no preview", |grid_snapshot| {
        is_selected(grid_snapshot, "Exited (2)") && grid_snapshot.contains(EMPTY_PREVIEW)
    });
    std::thread::sleep(Duration::from_millis(300));
    let before = session.snapshot().text;
    session.send_stdin(DELETE);
    session.send_stdin(&keys::ctrl('r'));
    std::thread::sleep(Duration::from_millis(500));
    let after = session.snapshot();
    assert_eq!(before, after.text, "a key changed the screen on the header");
    for name in ["gone-one", "gone-two"] {
        assert!(tessera_utils::consts::session_info_folder_for_session(name)
            .join("session-layout.kdl")
            .exists());
    }
    session.quit();
}

#[test]
fn the_exited_header_is_dim_and_exited_sessions_sit_one_level_in() {
    let background = TestRunner::new(TERMINAL_SIZE)
        .with_top_bar()
        .skip_concurrency_slot()
        .start_in_background();
    leave_older_exited_sessions(&["gone-one"]);
    let live = background.session_name().to_owned();
    let mut session = start_session_manager();
    session.wait_until("the exited session is folded", |grid_snapshot| {
        grid_snapshot.contains("▸ Exited (1)") && grid_snapshot.contains(&live)
    });
    session.send_stdin(&keys::DOWN);
    wait_for_selected(&session, &live);
    session.send_stdin(END);
    session.send_stdin(&keys::RIGHT);
    session.send_stdin(HOME);
    let grid_snapshot = session.wait_until(
        "the group is open with the header unselected",
        |grid_snapshot| {
            grid_snapshot.contains("▾ Exited (1)")
                && grid_snapshot.contains("gone-one")
                && is_selected(grid_snapshot, &live)
        },
    );
    let (header_column, header_row) = position(&grid_snapshot, "▾ Exited (1)");
    let width = "▾ Exited (1)".chars().count();
    for column in header_column..header_column + width {
        let style = grid_snapshot.cell_style(column, header_row);
        assert!(
            style.dim,
            "the header is dim at column {}: {:?}",
            column, style
        );
        assert!(
            !is_coloured(style.foreground),
            "the header has no emphasis colour at column {}: {:?}",
            column,
            style
        );
    }
    let (live_column, live_row) = list_position(&grid_snapshot, &live);
    let (exited_column, exited_row) = list_position(&grid_snapshot, "gone-one");
    assert_eq!(
        exited_column,
        live_column + 2,
        "exited sessions are indented one level:\n{}",
        grid_snapshot.text
    );
    let lines = grid_snapshot.lines();
    let folder_column = |row: usize| {
        let line = &lines[row];
        line[..line.find('—').unwrap()].chars().count()
    };
    let (header_folder_column, _) = list_position(&grid_snapshot, "Folder");
    assert_eq!(
        folder_column(live_row),
        header_folder_column,
        "{}",
        grid_snapshot.text
    );
    assert_eq!(
        folder_column(exited_row),
        header_folder_column,
        "the columns of an indented exited session line up with the others:\n{}",
        grid_snapshot.text
    );
    session.quit();
}

#[test]
fn the_inbox_and_sessions_symbols_use_a_badge_colour_set_in_the_config() {
    let background = TestRunner::new(TERMINAL_SIZE)
        .with_top_bar()
        .skip_concurrency_slot()
        .start_in_background();
    let terminal = background.expect_pty_spawn();
    terminal.output(b"$ ");
    terminal.output(&needs_you("Deploy now?"));
    let mut session = TestRunner::new(BROWSER_SIZE)
        .with_top_bar()
        .with_config(ATTENTION_CONFIG)
        .with_config(
            "attention {\n    tray_badge_colors {\n        needs_you \"#8e4ec6\"\n    }\n}",
        )
        .start();
    claim_first_terminal_and_wait_for_prompt(&session);
    let purple = Some(tessera_integration_tests::client_screen::AnsiCode::RgbCode(
        (0x8e, 0x4e, 0xc6),
    ));
    session.wait_until("the pane is counted by attention", |grid| {
        grid.lines()[0].contains("need you")
    });
    let grid_snapshot = open_inbox_on(&session, "Deploy now");
    let lines = grid_snapshot.lines();
    let row = lines
        .iter()
        .position(|line| line.contains('●') && line.contains(background.session_name()))
        .expect("the item row is drawn");
    let column = lines[row][..lines[row].find('●').unwrap()].chars().count();
    assert_eq!(grid_snapshot.cell_foreground(column, row), purple);
    session.send_stdin(&keys::TAB);
    let grid_snapshot = session.wait_until("the sessions list is shown", |grid_snapshot| {
        grid_snapshot.contains(SESSIONS_HELP)
    });
    let (column, row) = list_position(&grid_snapshot, background.session_name());
    assert_eq!(
        grid_snapshot.cell_foreground(column.saturating_sub(2), row),
        purple,
        "{}",
        grid_snapshot.text
    );
    session.quit();
}
