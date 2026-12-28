#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::sync::{Mutex, Once};
use tessera_integration_tests::inbox::{open_inbox, ATTENTION_CONFIG, SESSIONS_HELP};
use tessera_integration_tests::{keys, test_env, FakePtyHandle, Size, TestRunner, TestSession};
use tessera_utils::attention::{
    AttentionCounts, AttentionItem, AttentionStatus, PaneAttention, SessionAttention,
};
use tessera_utils::cli::CliAction;
use tessera_utils::data::PaneId;
use tessera_utils::input::command::TerminalAction;
use tessera_utils::pane_mirror::{SourceMessage, PANE_MIRROR_VERSION};
use tessera_utils::remote::{RemotePaneSummary, RemoteSessionSummary, RemoteTabSummary};
use tessera_utils::ssh::{self, PeerRequest, PeerResponse};
use tessera_utils::structured_render::{FrameBuilder, WireCell};

const SIZE: Size = Size {
    cols: 140,
    rows: 44,
};
const ALIAS: &str = "tessera-test-ssh";
const ORIGIN: &str = "local-workspace";
const EXACT_SESSION: &str = "work bench";
const ENCODED_TARGET: &str = "ssh://tessera-test-ssh/work%20bench";
const INVENTORY_ALIAS: &str = "z-mirror";
const REMOTE_ATTENTION: &str = "Remote command needs approval";
const REMOTE_PREVIEW: &str = "SSH pane preview";
static TESTS: Mutex<()> = Mutex::new(());

fn configure_ssh_fixture() {
    static SETUP: Once = Once::new();
    SETUP.call_once(|| {
        let root = test_env::init();
        let bin = root.join("ssh-fixture-bin");
        std::fs::create_dir_all(&bin).unwrap();
        let fixture = bin.join("ssh");
        let item = AttentionItem {
            pane_id: PaneId::Terminal(9),
            tab_id: 0,
            tab_name: "remote tab".to_owned(),
            pane_title: "remote shell".to_owned(),
            attention: PaneAttention {
                status: AttentionStatus::NeedsYou,
                text: REMOTE_ATTENTION.to_owned(),
                ..Default::default()
            },
        };
        let working_item = AttentionItem {
            pane_id: PaneId::Terminal(10),
            pane_title: "background remote shell".to_owned(),
            attention: PaneAttention {
                status: AttentionStatus::Working,
                ..Default::default()
            },
            ..item.clone()
        };
        let response = PeerResponse::Inventory {
            sessions: vec![RemoteSessionSummary {
                name: EXACT_SESSION.to_owned(),
                tab_count: 1,
                pane_count: 2,
                tabs: vec![RemoteTabSummary {
                    position: 0,
                    name: "remote tab".to_owned(),
                    active: true,
                    panes: vec![
                        RemotePaneSummary {
                            id: 9,
                            title: "remote shell".to_owned(),
                            is_focused: true,
                            ..Default::default()
                        },
                        RemotePaneSummary {
                            id: 10,
                            title: "background remote shell".to_owned(),
                            ..Default::default()
                        },
                    ],
                }],
                ..Default::default()
            }],
            attention: vec![(
                EXACT_SESSION.to_owned(),
                SessionAttention {
                    status: AttentionStatus::NeedsYou,
                    counts: AttentionCounts {
                        needs_you: 1,
                        working: 1,
                        ..Default::default()
                    },
                    top: Some(item.clone()),
                    items: vec![item, working_item],
                    ..Default::default()
                },
            )],
        };
        let reply = serde_json::to_string(&response).unwrap();
        let mirror_request = ssh::encode_request(&PeerRequest::Mirror {
            session: EXACT_SESSION.to_owned(),
        })
        .unwrap();
        let mut frame = FrameBuilder::new(SIZE.cols as u16, SIZE.rows as u16, 0);
        frame.set_full_repaint(true);
        frame.set_clear(true);
        let cells: Vec<_> = REMOTE_PREVIEW
            .chars()
            .map(|ch| WireCell {
                ch: ch as u32,
                ..Default::default()
            })
            .collect();
        frame.push_row(0, 0, &cells);
        let mut packets = Vec::new();
        for message in [
            SourceMessage::Attached {
                version: PANE_MIRROR_VERSION,
                capabilities: vec!["structured-frame".to_owned()],
                pane_size: SIZE,
            },
            SourceMessage::Frame {
                frame: frame.finish(),
                alternate_screen: false,
            },
        ] {
            let payload = message.encode();
            packets.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            packets.extend_from_slice(&payload);
        }
        let mirror_packets = bin.join("mirror-packets");
        std::fs::write(&mirror_packets, packets).unwrap();
        let mirror_packets = mirror_packets.display();
        std::fs::write(
            &fixture,
            format!(
                r#"#!/bin/sh
for arg do
  if [ "$arg" = '{mirror_request}' ]; then
    cat '{mirror_packets}'
    cat >/dev/null
    exit 0
  fi
done
for arg do
  if [ "$arg" = '{INVENTORY_ALIAS}' ]; then
    cat <<'REPLY'
{reply}
REPLY
    exit 0
  fi
done
printf 'Permission denied (publickey).\n' >&2
exit 255
"#,
            ),
        )
        .unwrap();
        std::fs::set_permissions(fixture, std::fs::Permissions::from_mode(0o700)).unwrap();
        let old = std::env::var_os("PATH").unwrap_or_default();
        let search =
            std::env::join_paths([bin].into_iter().chain(std::env::split_paths(&old))).unwrap();
        std::env::set_var("PATH", search);
        ssh::add_remote(ALIAS).unwrap();
    });
}

fn start_local_workspace() -> (TestSession, FakePtyHandle) {
    configure_ssh_fixture();
    let session = TestRunner::new(SIZE)
        .with_top_bar()
        .with_session_name(ORIGIN)
        .with_config(ATTENTION_CONFIG)
        .start();
    let original = session.expect_pty_spawn();
    original.output(b"original local pane");
    session.wait_until("the original workspace is drawn", |grid| {
        grid.contains(ORIGIN) && grid.contains("original local pane")
    });
    (session, original)
}

fn assert_manual_ssh_action(create: bool) {
    let _serial = TESTS.lock().unwrap_or_else(|error| error.into_inner());
    let (mut session, original) = start_local_workspace();
    open_inbox(&session);
    session.send_stdin(&keys::ctrl('e'));
    session.wait_until(
        "remote dialog shows a registered alias even after SSH discovery fails",
        |grid| {
            grid.contains("Remote machines")
                && grid.contains(ALIAS)
                && grid.contains("SSH authentication failed")
                && grid.contains("<Ctrl c>/<Ctrl e> close")
        },
    );
    session.send_stdin(&keys::RIGHT);
    session.send_stdin(&keys::ENTER);
    session.wait_until("the exact-name form offers both actions", |grid| {
        grid.contains("Session name")
            && grid.contains("[ Attach ]")
            && grid.contains("[ Start ]")
            && grid.contains("<Shift Tab>")
            && grid.contains("<Ctrl c>")
    });
    session.send_stdin(b"discard-this-name");
    session.send_stdin(&keys::ctrl('c'));
    session.send_stdin(EXACT_SESSION.as_bytes());
    session.send_stdin(&keys::ENTER);
    session.send_stdin(&keys::TAB);
    if !create {
        session.send_stdin(&keys::SHIFT_TAB);
    }
    session.send_stdin(&keys::ENTER);
    let ssh_pane = session.expect_pty_spawn();
    let Some(TerminalAction::RunCommand(command)) = ssh_pane.terminal_action() else {
        panic!("the Session Manager did not open a command pane");
    };
    let registry = ssh::registry_path();
    let mut expected = vec!["attach", "--remote-registry", registry.to_str().unwrap()];
    if create {
        expected.push("--create");
    }
    expected.push(ENCODED_TARGET);
    assert_eq!(command.command, std::env::current_exe().unwrap());
    assert_eq!(command.args, expected);
    assert!(command.hold_on_close);
    ssh_pane.output(b"remote terminal in a separate pane");
    session.wait_until(
        "the new command tab is focused and the original session still owns it",
        |grid| {
            grid.contains(&format!("{ALIAS}/{EXACT_SESSION}"))
                && grid.contains(ORIGIN)
                && grid.contains("remote terminal in a separate pane")
        },
    );
    ssh_pane.exit(Some(255));
    assert_eq!(session.run_cli_action(CliAction::GoToTab { index: 1 }), 0);
    session.wait_until(
        "the original pane is visible and the Session Manager is closed",
        |grid| grid.contains("original local pane") && !grid.contains("Session Manager"),
    );
    session.send_stdin(b"back in the original shell");
    original.wait_for_stdin(
        "typing reaches the original pane after SSH exits",
        |bytes| {
            bytes
                .windows(b"back in the original shell".len())
                .any(|part| part == b"back in the original shell")
        },
    );
    session.quit();
}

#[test]
fn manual_attach_opens_an_exact_ssh_target_when_batch_authentication_fails() {
    assert_manual_ssh_action(false);
}

#[test]
fn manual_start_opens_an_exact_ssh_target_with_create_when_batch_authentication_fails() {
    assert_manual_ssh_action(true);
}

#[test]
fn ssh_inventory_reaches_the_session_list_and_status_view() {
    let _serial = TESTS.lock().unwrap_or_else(|error| error.into_inner());
    configure_ssh_fixture();
    ssh::add_remote(INVENTORY_ALIAS).unwrap();
    let (mut session, _original) = start_local_workspace();
    open_inbox(&session);
    session.wait_until(
        "Status shows the remote pane and its attach shortcut",
        |grid| {
            grid.contains(REMOTE_ATTENTION)
                && grid.contains(REMOTE_PREVIEW)
                && grid.contains("<ENTER> SSH tab")
        },
    );
    session.send_stdin(&keys::TAB);
    session.wait_until(
        "the session inventory shows the exact remote session",
        |grid| {
            grid.contains(SESSIONS_HELP)
                && grid.contains(&format!("{INVENTORY_ALIAS}/{EXACT_SESSION}"))
        },
    );
    session.send_stdin(format!("{INVENTORY_ALIAS}/{EXACT_SESSION}").as_bytes());
    session.wait_until(
        "Sessions shows the SSH attach shortcut for the typed session",
        |grid| grid.contains("<ENTER> attach in a new SSH tab"),
    );
    session.send_stdin(&keys::F1);
    session.wait_until("all keys shows the SSH host management chord", |grid| {
        grid.contains("All keys") && grid.contains("<Ctrl e>") && grid.contains("manage SSH hosts")
    });
    session.send_stdin(&keys::ESC);
    session.wait_until("the session search returns from all keys", |grid| {
        grid.contains("<ENTER> attach in a new SSH tab") && !grid.contains("All keys")
    });
    session.send_stdin(&keys::ENTER);
    let ssh_pane = session.expect_pty_spawn();
    let Some(TerminalAction::RunCommand(command)) = ssh_pane.terminal_action() else {
        panic!("the exact listed remote name did not launch an SSH tab");
    };
    assert_eq!(
        command.args.last().map(String::as_str),
        Some("ssh://z-mirror/work%20bench"),
    );
    session.quit();
}

#[test]
fn next_attention_advances_from_the_remote_pane_open_in_the_ssh_tab() {
    let _serial = TESTS.lock().unwrap_or_else(|error| error.into_inner());
    configure_ssh_fixture();
    ssh::add_remote(INVENTORY_ALIAS).unwrap();
    let (mut session, _original) = start_local_workspace();
    session.wait_until("the remote attention inventory has arrived", |grid| {
        grid.contains("1 need you")
    });

    let next_attention = [keys::TMUX_PREFIX, keys::ESC[0], b'a'];
    session.send_stdin(&next_attention);
    let first = session.expect_pty_spawn();
    let Some(TerminalAction::RunCommand(command)) = first.terminal_action() else {
        panic!("next attention did not open an SSH tab");
    };
    assert!(command
        .args
        .windows(2)
        .any(|args| args == ["--remote-pane", "terminal_9"]));
    first.output(b"first remote pane ready");
    session.wait_until("first SSH tab has focus", |grid| {
        grid.contains("first remote pane ready") && grid.contains("1 need you")
    });

    session.send_stdin(&next_attention);
    let second = session.expect_pty_spawn();
    let Some(TerminalAction::RunCommand(command)) = second.terminal_action() else {
        panic!("next attention did not open the next SSH pane");
    };
    assert!(
        command
            .args
            .windows(2)
            .any(|args| args == ["--remote-pane", "terminal_10"]),
        "{:?}",
        command.args,
    );
    session.quit();
}
