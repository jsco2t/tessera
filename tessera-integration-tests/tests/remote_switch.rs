#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::sync::{Mutex, Once};
use tessera_integration_tests::inbox::{open_inbox, ATTENTION_CONFIG, SESSIONS_HELP};
use tessera_integration_tests::{
    keys, test_env, FakePtyHandle, GridSnapshot, Size, TestRunner, TestSession,
};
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
const INVENTORY_SESSION_ID: &str = "0123456789ab";
const REMOTE_ATTENTION: &str = "Remote command needs approval";
const RENAMED_SESSION: &str = "renamed workspace";
const REMOTE_PREVIEW: &str = "SSH pane preview";
const TERMINAL_TAB: &str = "remote tab";
const PLUGIN_TAB: &str = "remote plugin tab";
const PLUGIN_PANE: &str = "remote second app";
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
        let mut response = PeerResponse::Inventory {
            sessions: vec![RemoteSessionSummary {
                name: EXACT_SESSION.to_owned(),
                session_id: Some(INVENTORY_SESSION_ID.to_owned()),
                tab_count: 2,
                pane_count: 4,
                tabs: vec![
                    RemoteTabSummary {
                        position: 0,
                        name: TERMINAL_TAB.to_owned(),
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
                    },
                    RemoteTabSummary {
                        position: 1,
                        name: PLUGIN_TAB.to_owned(),
                        active: false,
                        panes: vec![
                            RemotePaneSummary {
                                id: 7,
                                title: "remote first app".to_owned(),
                                is_plugin: true,
                                is_focused: true,
                                ..Default::default()
                            },
                            RemotePaneSummary {
                                id: 8,
                                title: PLUGIN_PANE.to_owned(),
                                is_plugin: true,
                                ..Default::default()
                            },
                        ],
                    },
                ],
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
        if let PeerResponse::Inventory {
            sessions,
            attention,
        } = &mut response
        {
            sessions[0].name = RENAMED_SESSION.to_owned();
            attention[0].0 = RENAMED_SESSION.to_owned();
        }
        let renamed_reply = serde_json::to_string(&response).unwrap();
        let rename_flags = bin.join("renamed-");
        let rename_flags = rename_flags.display();
        let mirror_request = ssh::encode_request(&PeerRequest::Mirror {
            session: EXACT_SESSION.to_owned(),
        })
        .unwrap();
        let renamed_mirror_request = ssh::encode_request(&PeerRequest::Mirror {
            session: RENAMED_SESSION.to_owned(),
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
  if [ "$arg" = '{mirror_request}' ] || [ "$arg" = '{renamed_mirror_request}' ]; then
    cat '{mirror_packets}'
    cat >/dev/null
    exit 0
  fi
done
for arg do
  if [ "$arg" = '{INVENTORY_ALIAS}' ]; then
    for flag in '{rename_flags}'*; do
      if [ -f "$flag" ]; then
        cat <<'RENAMED_REPLY'
{renamed_reply}
RENAMED_REPLY
        exit 0
      fi
    done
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
    session.send_stdin(&keys::DOWN);
    session.wait_until("the peer session row is selected", |grid| {
        session_row_position(grid, &format!("{INVENTORY_ALIAS}/{EXACT_SESSION}"))
            .is_some_and(|(column, row)| grid.cell_style(column, row).background.is_some())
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
    assert!(!command.args.iter().any(|arg| arg == "--remote-pane"));
    assert!(command
        .args
        .windows(2)
        .any(|args| args == ["--remote-session-id", INVENTORY_SESSION_ID]));
    session.quit();
}

fn session_row_position(grid: &GridSnapshot, label: &str) -> Option<(usize, usize)> {
    grid.lines().iter().enumerate().find_map(|(row, line)| {
        let left: String = line.chars().take(SIZE.cols / 2).collect();
        let border = left.find('│')? + '│'.len_utf8();
        let label_start = border + left[border..].find(label)?;
        Some((left[..label_start].chars().count(), row))
    })
}

fn assert_ssh_focus_from_sessions(tab: &str, pane: Option<&str>, expected_focus: &str) {
    let _serial = TESTS.lock().unwrap_or_else(|error| error.into_inner());
    configure_ssh_fixture();
    ssh::add_remote(INVENTORY_ALIAS).unwrap();
    let (mut session, _original) = start_local_workspace();
    open_ssh_focus_from_sessions(&session, tab, pane, expected_focus);
    session.quit();
}

fn open_ssh_focus_from_sessions(
    session: &TestSession,
    tab: &str,
    pane: Option<&str>,
    expected_focus: &str,
) -> FakePtyHandle {
    open_inbox(session);
    session.wait_until("the peer inventory is available", |grid| {
        grid.contains(REMOTE_ATTENTION)
    });
    session.send_stdin(&keys::TAB);
    let remote = format!("{INVENTORY_ALIAS}/{EXACT_SESSION}");
    session.wait_until("Sessions lists the peer", |grid| {
        grid.contains(SESSIONS_HELP) && grid.contains(&remote)
    });
    session.send_stdin(b"\x1b[F"); // End selects the second and final session.
    let grid = session.wait_until("Sessions selects the peer", |grid| {
        grid.contains("<ENTER> attach in a new SSH tab")
    });
    let (column, row) = session_row_position(&grid, &remote).unwrap();
    let selected_background = grid.cell_style(column, row).background.unwrap();
    let is_selected = |grid: &GridSnapshot, label| {
        session_row_position(grid, label).is_some_and(|(column, row)| {
            grid.cell_style(column, row).background == Some(selected_background)
        })
    };
    session.send_stdin(&keys::RIGHT);
    session.wait_until("the peer session shows its tabs", |grid| {
        grid.contains(TERMINAL_TAB) && grid.contains(PLUGIN_TAB)
    });
    session.send_stdin(&keys::RIGHT);
    session.wait_until("the selected terminal tab has a live preview", |grid| {
        is_selected(grid, TERMINAL_TAB) && grid.contains(REMOTE_PREVIEW)
    });
    if tab == PLUGIN_TAB {
        session.send_stdin(&keys::DOWN);
        session.wait_until(
            "the selected plugin-only tab has no terminal preview",
            |grid| is_selected(grid, PLUGIN_TAB) && !grid.contains(REMOTE_PREVIEW),
        );
    }
    if let Some(pane) = pane {
        session.send_stdin(&keys::RIGHT);
        session.wait_until("the plugin tab shows its panes", |grid| {
            grid.contains("remote first app") && grid.contains(pane)
        });
        session.send_stdin(&keys::RIGHT);
        session.send_stdin(&keys::DOWN);
        session.wait_until("the explicit plugin pane is selected", |grid| {
            is_selected(grid, pane) && !grid.contains(REMOTE_PREVIEW)
        });
    }
    session.wait_until("Enter attaches the selected remote item", |grid| {
        grid.contains("<ENTER> attach in a new SSH tab")
    });
    session.send_stdin(&keys::ENTER);
    let ssh_pane = session.expect_pty_spawn();
    let Some(TerminalAction::RunCommand(command)) = ssh_pane.terminal_action() else {
        panic!("the selected remote item did not launch an SSH tab");
    };
    assert_eq!(
        command.args.last().map(String::as_str),
        Some("ssh://z-mirror/work%20bench"),
    );
    assert!(
        command
            .args
            .windows(2)
            .any(|args| args == ["--remote-pane", expected_focus]),
        "selected {tab:?} {pane:?}, expected {expected_focus:?}, got {:?}",
        command.args,
    );
    assert!(command
        .args
        .windows(2)
        .any(|args| args == ["--remote-session-id", INVENTORY_SESSION_ID]));
    ssh_pane
}

#[test]
fn ssh_plugin_only_tab_attaches_focusing_its_plugin() {
    assert_ssh_focus_from_sessions(PLUGIN_TAB, None, "plugin_7");
}

#[test]
fn ssh_terminal_tab_attaches_focusing_its_terminal() {
    assert_ssh_focus_from_sessions(TERMINAL_TAB, None, "terminal_9");
}

#[test]
fn ssh_explicit_plugin_pane_attaches_focusing_that_pane() {
    assert_ssh_focus_from_sessions(PLUGIN_TAB, Some(PLUGIN_PANE), "plugin_8");
}

#[test]
fn next_attention_advances_from_the_open_ssh_tab_after_a_workspace_rename() {
    let _serial = TESTS.lock().unwrap_or_else(|error| error.into_inner());
    configure_ssh_fixture();
    ssh::add_remote(INVENTORY_ALIAS).unwrap();
    let (mut session, _original) = start_local_workspace();
    session.wait_until("the remote attention inventory has arrived", |grid| {
        grid.contains("1 need you")
    });

    let first = open_ssh_focus_from_sessions(&session, TERMINAL_TAB, None, "terminal_9");
    first.output(b"first remote pane ready");
    session.wait_until("first SSH tab has focus", |grid| {
        grid.contains("first remote pane ready") && grid.contains("1 need you")
    });

    let _renamed = tempfile::Builder::new()
        .prefix("renamed-")
        .tempfile_in(test_env::init().join("ssh-fixture-bin"))
        .unwrap();
    open_inbox(&session);
    session.send_stdin(&keys::TAB);
    let renamed = format!("{INVENTORY_ALIAS}/{RENAMED_SESSION}");
    session.wait_until("Sessions lists the renamed workspace", |grid| {
        grid.contains(SESSIONS_HELP) && grid.contains(&renamed)
    });
    session.send_stdin(&keys::ESC);
    session.wait_until("the original SSH tab regains focus", |grid| {
        grid.contains("first remote pane ready") && !grid.contains("Session Manager")
    });

    session.send_stdin(&[keys::TMUX_PREFIX, keys::ESC[0], b'a']);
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
    assert!(
        command
            .args
            .windows(2)
            .any(|args| args == ["--remote-session-id", INVENTORY_SESSION_ID]),
        "the next SSH tab lost the discovered workspace identity: {:?}",
        command.args,
    );
    session.quit();
}
