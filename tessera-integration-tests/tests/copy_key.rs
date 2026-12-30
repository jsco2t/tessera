#![cfg(unix)]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::engine::Engine as _;
use tessera_integration_tests::{
    claim_first_terminal_and_wait_for_prompt, keys, wait_for, FakePtyHandle, GridSnapshot, Size,
    TestClient, TestRunner, TestSession, TERMINAL_SIZE,
};

const CONFIG: &str = concat!(
    "mouse_mode true\n",
    "copy_on_select false\n",
    "copy_clipboard \"system\"\n",
    "keybinds {\n normal {\n  bind \"Ctrl y\" { Copy; }\n }\n}\n",
);

const LINE: &str = "copy me please";
const OSC52_START: &[u8] = b"\x1b]52;c;";
const COPY_NOTICE: &str = "Copied to clipboard";
const DISPATCH_NOTICE: &str = "Clipboard write sent";
const MOUSE_COPY_CONFIG: &str = "mouse_mode true\ncopy_on_select true\ncopy_clipboard \"system\"\n";

fn start_with_config(config: &str) -> (TestSession, FakePtyHandle, (usize, usize)) {
    let zellij = TestRunner::new(TERMINAL_SIZE).with_config(config).start();
    let terminal = claim_first_terminal_and_wait_for_prompt(&zellij);
    terminal.disable_echo();
    terminal.output(format!("{}\r\n", LINE).as_bytes());
    let snapshot = zellij.wait_until("the line to copy is drawn", |grid| grid.contains(LINE));
    (zellij, terminal, line_coordinates(&snapshot))
}

fn line_coordinates(snapshot: &GridSnapshot) -> (usize, usize) {
    text_coordinates(snapshot, LINE)
}

fn text_coordinates(snapshot: &GridSnapshot, text: &str) -> (usize, usize) {
    snapshot
        .lines()
        .iter()
        .enumerate()
        .find_map(|(row, line)| {
            line.find(text)
                .map(|start| (row, line[..start].chars().count()))
        })
        .expect("the line is on screen")
}

fn send_mouse(client: &TestClient, row: usize, column: usize, button: u8, terminator: char) {
    let report = format!("\x1b[<{button};{};{}{terminator}", column + 1, row + 1);
    client.send_stdin(report.as_bytes());
}

fn drag(client: &TestClient, row: usize, from: usize, to: usize) {
    send_mouse(client, row, from, 0, 'M');
    send_mouse(client, row, to, 32, 'M');
    send_mouse(client, row, to, 0, 'm');
}

fn copies(bytes: &[u8]) -> Vec<String> {
    let mut found = vec![];
    let mut rest = bytes;
    while let Some(start) = rest
        .windows(OSC52_START.len())
        .position(|window| window == OSC52_START)
    {
        let body = &rest[start + OSC52_START.len()..];
        let Some(end) = body.iter().position(|byte| *byte == 0x1b || *byte == 0x07) else {
            break;
        };
        if let Ok(decoded) = BASE64_STANDARD.decode(&body[..end]) {
            found.push(String::from_utf8_lossy(&decoded).into_owned());
        }
        rest = &body[end..];
    }
    found
}

#[test]
fn the_copy_key_copies_a_selection_when_copy_on_select_is_off() {
    let (mut zellij, terminal, _) = start_with_config(CONFIG);
    let second_client = zellij.attach_client(TERMINAL_SIZE);
    let snapshot = second_client.wait_until("the second client drew the line to copy", |grid| {
        grid.contains(LINE)
    });
    let (row, column) = line_coordinates(&snapshot);
    let stdin_before = terminal.stdin_bytes().len();

    drag(&second_client, row, column, column + 7);
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        copies(&zellij.raw_bytes()).is_empty(),
        "nothing may be copied when the mouse is released"
    );

    second_client.send_stdin(&keys::ctrl('y'));
    zellij.wait_until_raw_output("the selection to be copied", |bytes| {
        copies(bytes).iter().any(|text| text == "copy me")
    });
    assert!(!second_client.snapshot().contains(COPY_NOTICE));
    let leaked = terminal.stdin_bytes()[stdin_before..].to_vec();
    assert!(
        leaked.is_empty(),
        "copying must not reach the pane: {:?}",
        String::from_utf8_lossy(&leaked)
    );

    zellij.quit();
}

#[test]
fn mouse_selection_sends_clipboard_data_and_shows_a_brief_dispatch_notice() {
    let (mut zellij, terminal, (row, column)) = start_with_config(MOUSE_COPY_CONFIG);
    drag(zellij.main_client(), row, column, column + 7);

    let clipboard_output = zellij
        .wait_until_raw_output("the host clipboard received a copy", |raw| {
            copies(raw).iter().any(|copy| copy == "copy me")
        });
    let copied = copies(&clipboard_output).pop().unwrap();
    zellij.wait_until("clipboard dispatch notice is visible", |grid| {
        grid.contains(DISPATCH_NOTICE) && !grid.contains(COPY_NOTICE)
    });

    let input_before = terminal.stdin_bytes().len();
    let paste = [
        keys::BRACKETED_PASTE_START.as_slice(),
        copied.as_bytes(),
        keys::BRACKETED_PASTE_END.as_slice(),
    ]
    .concat();
    zellij.send_stdin(&paste);
    terminal.wait_for_stdin(
        "the captured clipboard text pastes into the focused pane",
        |stdin| {
            stdin[input_before..]
                .windows(copied.len())
                .any(|bytes| bytes == copied.as_bytes())
        },
    );
    zellij.wait_until("clipboard dispatch notice expires", |grid| {
        !grid.contains(DISPATCH_NOTICE)
    });
    zellij.quit();
}

fn assert_no_mouse_copy(zellij: &TestSession, terminal: &FakePtyHandle) {
    let input_before = terminal.stdin_bytes().len();
    zellij.send_stdin(b"!");
    terminal.wait_for_stdin("the terminal processed input after the gesture", |input| {
        input[input_before..].contains(&b'!')
    });
    let marker = format!("mouse gesture processed {}", zellij.raw_bytes().len());
    terminal.output(format!("\r\n{marker}\r\n").as_bytes());
    let screen = zellij.wait_until("the pane rendered after the gesture", |grid| {
        grid.contains(&marker)
    });
    let output = zellij.raw_bytes();
    assert!(
        copies(&output).is_empty(),
        "the gesture must not replace the host clipboard contents"
    );
    assert!(!output
        .windows(COPY_NOTICE.len())
        .any(|bytes| bytes == COPY_NOTICE.as_bytes()));
    assert!(!screen.contains(COPY_NOTICE));
    assert!(!screen.contains(DISPATCH_NOTICE));
}

#[test]
fn a_click_or_blank_drag_does_not_copy_or_show_a_confirmation() {
    let (mut zellij, terminal, (row, column)) = start_with_config(MOUSE_COPY_CONFIG);
    send_mouse(zellij.main_client(), row, column, 0, 'M');
    send_mouse(zellij.main_client(), row, column, 0, 'm');
    assert_no_mouse_copy(&zellij, &terminal);
    drag(zellij.main_client(), row, column + 4, column + 5);
    assert_no_mouse_copy(&zellij, &terminal);
    zellij.quit();
}

#[test]
fn leaving_a_tab_before_release_cancels_the_mouse_copy() {
    let (mut zellij, _terminal, (row, column)) = start_with_config(MOUSE_COPY_CONFIG);
    send_mouse(zellij.main_client(), row, column, 0, 'M');
    send_mouse(zellij.main_client(), row, column + 7, 32, 'M');
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    let other_terminal = zellij.expect_pty_spawn();
    other_terminal.output(b"the new tab is active");
    zellij.wait_until("the active tab changed before mouse release", |grid| {
        grid.contains("the new tab is active") && !grid.contains(LINE)
    });
    send_mouse(zellij.main_client(), row, column + 7, 0, 'm');
    assert_no_mouse_copy(&zellij, &other_terminal);
    zellij.quit();
}

#[test]
fn an_application_handles_its_mouse_drag_and_clipboard_feedback() {
    let (mut zellij, terminal, (row, column)) = start_with_config(MOUSE_COPY_CONFIG);
    // Model a terminal application that owns drag reports and handles the copy itself.
    terminal.output(b"\x1b[?1002h\x1b[?1006happlication mouse enabled");
    zellij.wait_until("the application enabled mouse reporting", |grid| {
        grid.contains("application mouse enabled")
    });
    let input_before = terminal.stdin_bytes().len();
    drag(zellij.main_client(), row, column, column + 7);
    terminal.wait_for_stdin(
        "the application received press, drag and release reports",
        |input| {
            let reports = &input[input_before..];
            reports
                .windows(5)
                .filter(|bytes| *bytes == b"\x1b[<0;")
                .count()
                == 2
                && reports.windows(6).any(|bytes| bytes == b"\x1b[<32;")
                && reports.last() == Some(&b'm')
        },
    );
    assert_no_mouse_copy(&zellij, &terminal);

    terminal.output(b"\x1b]52;c;YXBwIGNvcHk=\x1b\\application copied");
    zellij.wait_until_raw_output("host received the application's clipboard write", |raw| {
        copies(raw).iter().any(|copy| copy == "app copy")
    });
    let screen = zellij.wait_until("the application showed its own feedback", |grid| {
        grid.contains("application copied")
    });
    assert!(!screen.contains(COPY_NOTICE));
    zellij.quit();
}

#[test]
fn a_failed_clipboard_command_does_not_show_a_success_notice() {
    let config = format!("{MOUSE_COPY_CONFIG}copy_command \"/tessera-test-missing-copy-helper\"\n");
    let (mut zellij, terminal, (row, column)) = start_with_config(&config);
    drag(zellij.main_client(), row, column, column + 7);
    assert_no_mouse_copy(&zellij, &terminal);
    zellij.quit();
}

#[test]
fn a_clipboard_helper_that_reads_then_fails_does_not_show_success() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("copy-helper");
    let received = directory.path().join("received");
    std::fs::write(&script, format!("cat > '{}'\nexit 1\n", received.display())).unwrap();
    let config = format!(
        "{MOUSE_COPY_CONFIG}copy_command \"sh {}\"\n",
        script.display()
    );
    let (mut zellij, terminal, (row, column)) = start_with_config(&config);
    drag(zellij.main_client(), row, column, column + 7);
    zellij.wait_briefly("the failing helper read the selection", |_| {
        std::fs::read(&received).is_ok_and(|text| text == b"copy me")
    });
    assert_no_mouse_copy(&zellij, &terminal);
    zellij.quit();
}

#[test]
fn a_clipboard_helper_that_succeeds_shows_the_notice() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("copy-helper");
    let received = directory.path().join("received");
    std::fs::write(&script, format!("cat > '{}'\n", received.display())).unwrap();
    let config = format!(
        "{MOUSE_COPY_CONFIG}copy_command \"sh {}\"\n",
        script.display()
    );
    let (mut zellij, _terminal, (row, column)) = start_with_config(&config);
    drag(zellij.main_client(), row, column, column + 7);
    zellij.wait_until("the successful helper shows the notice", |grid| {
        grid.contains(COPY_NOTICE)
    });
    assert_eq!(std::fs::read(received).unwrap(), b"copy me");
    zellij.quit();
}

struct GatedClipboard {
    directory: tempfile::TempDir,
}

impl GatedClipboard {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("copy-helper"),
            r#"cd "$1" || exit 1
printf '%s\n' "$$" > started
step=0
while ! test -e read-gate; do
    step=$((step + 1))
    test "$step" -lt 300 || exit 1
    sleep 0.05
done
cat > received || exit 1
touch finished
"#,
        )
        .unwrap();
        Self { directory }
    }

    fn config(&self) -> String {
        let directory = self.directory.path();
        format!(
            "{MOUSE_COPY_CONFIG}copy_command \"sh {} {}\"\n",
            directory.join("copy-helper").display(),
            directory.display()
        )
    }

    fn pid(&self) -> Option<u32> {
        std::fs::read_to_string(self.directory.path().join("started"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    fn release(&self) {
        std::fs::write(self.directory.path().join("read-gate"), []).unwrap();
    }

    fn assert_delivered(&self, expected: &str, pid: u32) {
        wait_for(
            "the clipboard helper to receive stdin and be reaped",
            || self.directory.path().join("finished").exists() && !process_exists(pid),
        );
        assert_eq!(
            std::fs::read(self.directory.path().join("received")).unwrap(),
            expected.as_bytes()
        );
    }
}

impl Drop for GatedClipboard {
    fn drop(&mut self) {
        // Release a blocked baseline too, so a failed assertion cannot strand the
        // Screen or the helper. Keep the fixture files until the helper sees EOF.
        let _ = std::fs::write(self.directory.path().join("read-gate"), []);
        if let Some(pid) = self.pid() {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline && process_exists(pid) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn process_exists(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

fn start_large_selection(clipboard: &GatedClipboard) -> (TestSession, FakePtyHandle, String) {
    let session = TestRunner::new(Size {
        cols: 240,
        rows: 440,
    })
    .with_top_bar()
    .with_config(&clipboard.config())
    .start();
    let terminal = claim_first_terminal_and_wait_for_prompt(&session);
    terminal.disable_echo();

    // More than 80 KiB, with no wrapped lines or trailing blanks.
    let text = (0..420)
        .map(|line| format!("selection-{line:03} {}", "x".repeat(180)))
        .collect::<Vec<_>>()
        .join("\n");
    terminal.output(format!("\r\x1b[2J\x1b[H{}\r\n", text.replace('\n', "\r\n")).as_bytes());
    session.wait_until("the full clipboard selection is visible", |grid| {
        grid.contains("selection-000") && grid.contains("selection-419")
    });
    (session, terminal, text)
}

fn select_large_text(session: &TestSession) {
    let grid = session.snapshot();
    let (start_row, start_column) = text_coordinates(&grid, "selection-000");
    let (last_row, last_column) = text_coordinates(&grid, "selection-419");
    let end_column = last_column + "selection-419 ".len() + 180;
    let client = session.main_client();
    send_mouse(client, start_row, start_column, 0, 'M');
    send_mouse(client, last_row, end_column, 32, 'M');
    send_mouse(client, last_row, end_column, 0, 'm');
}

#[test]
fn a_clipboard_helper_waiting_for_stdin_does_not_block_screen_or_notify_late() {
    let clipboard = GatedClipboard::new();
    let (mut session, terminal, text) = start_large_selection(&clipboard);
    select_large_text(&session);
    wait_for("the clipboard helper to start behind the gate", || {
        clipboard.pid().is_some()
    });
    let pid = clipboard.pid().unwrap();
    let helper_started = Instant::now();
    let stdin_before = terminal.stdin_bytes().len();
    terminal.output(b"output during clipboard copy");
    session.send_stdin(b"!");
    let responsive_by = helper_started + Duration::from_secs(1);
    let (rendered, received_key) = loop {
        let rendered = session.snapshot().contains("output during clipboard copy");
        let received_key = terminal.stdin_bytes()[stdin_before..].contains(&b'!');
        if (rendered && received_key) || Instant::now() >= responsive_by {
            break (rendered, received_key);
        }
        std::thread::sleep(Duration::from_millis(20));
    };

    assert!(!clipboard.directory.path().join("read-gate").exists());
    let raw_before_release = session.raw_bytes().len();
    std::thread::sleep(Duration::from_millis(2100).saturating_sub(helper_started.elapsed()));
    clipboard.release();
    clipboard.assert_delivered(&text, pid);

    // Keep observing a fresh frame after the successful late exit as well as
    // the raw output, which retains any notice that had already disappeared.
    terminal.output(b"\r\noutput after late clipboard exit");
    session.wait_until("Screen rendered after the late successful copy", |grid| {
        grid.contains("output after late clipboard exit")
    });
    std::thread::sleep(Duration::from_millis(400));
    let late_notice = session.raw_bytes()[raw_before_release..]
        .windows(COPY_NOTICE.len())
        .any(|bytes| bytes == COPY_NOTICE.as_bytes());
    session.quit();
    assert!(
        rendered && received_key && !late_notice,
        "clipboard copy failed the activity or deadline check (rendered: {rendered}, received key: {received_key}, late notice: {late_notice})"
    );
}

#[test]
fn releasing_the_clipboard_helper_promptly_delivers_all_bytes_and_shows_one_notice() {
    let clipboard = GatedClipboard::new();
    let (mut session, terminal, text) = start_large_selection(&clipboard);
    let accepted_at = Instant::now();
    select_large_text(&session);
    wait_for("the clipboard helper to wait for stdin", || {
        clipboard.pid().is_some()
    });
    let pid = clipboard.pid().unwrap();
    assert!(!clipboard.directory.path().join("received").exists());
    assert!(accepted_at.elapsed() < Duration::from_secs(2));
    clipboard.release();

    let notice = session.wait_until("the successful large copy shows its notice", |grid| {
        grid.contains(COPY_NOTICE)
    });
    let shown_at = Instant::now();
    assert_eq!(
        notice
            .lines()
            .iter()
            .filter(|line| line.contains(COPY_NOTICE))
            .count(),
        1
    );
    clipboard.assert_delivered(&text, pid);
    session.wait_until("the copy notice expires", |grid| {
        !grid.contains(COPY_NOTICE)
    });
    assert!(shown_at.elapsed() < Duration::from_secs(3));

    let output_after_notice = session.raw_bytes().len();
    terminal.output(b"\r\noutput after clipboard notice");
    session.wait_until(
        "the terminal renders without reopening the notice",
        |grid| grid.contains("output after clipboard notice") && !grid.contains(COPY_NOTICE),
    );
    assert!(!session.raw_bytes()[output_after_notice..]
        .windows(COPY_NOTICE.len())
        .any(|bytes| bytes == COPY_NOTICE.as_bytes()));
    session.quit();
}

#[test]
fn the_notice_does_not_intercept_an_application_drag() {
    let (mut zellij, terminal, (row, column)) = start_with_config(MOUSE_COPY_CONFIG);
    let client = zellij.main_client();
    drag(client, row, column, column + 7);
    zellij.wait_until("the copy notice opened", |grid| {
        grid.contains(DISPATCH_NOTICE)
    });
    terminal.output(b"\x1b[?1002h\x1b[?1006happlication drag ready");
    let grid = zellij.wait_until(
        "the application enabled mouse reporting under the notice",
        |grid| grid.contains("application drag ready") && grid.contains(DISPATCH_NOTICE),
    );
    let (notice_row, notice_column) = text_coordinates(&grid, DISPATCH_NOTICE);
    let input_before = terminal.stdin_bytes().len();
    send_mouse(client, row, column, 0, 'M');
    send_mouse(client, notice_row, notice_column, 32, 'M');
    send_mouse(client, notice_row, notice_column, 0, 'm');
    terminal.wait_for_stdin(
        "application received the entire drag across the notice",
        |input| {
            let reports = &input[input_before..];
            reports.windows(6).any(|bytes| bytes == b"\x1b[<32;") && reports.last() == Some(&b'm')
        },
    );
    zellij.quit();
}
