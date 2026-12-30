#![cfg(unix)]

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tessera_integration_tests::inbox::{ATTENTION_CONFIG, INBOX_HELP, SESSIONS_HELP};
use tessera_integration_tests::{
    keys, test_env, wait_for, Size, TestClient, TestRunner, TestSession,
};
use tessera_utils::remote::RemoteSessionSummary;
use tessera_utils::ssh::{self, PeerResponse};

const SIZE: Size = Size {
    cols: 140,
    rows: 44,
};
const ALIAS: &str = "form-target";
const BARRIER: &str = "zz-discovery-barrier";
const ADDED_ALIAS: &str = "form-added";
const ADDED_SESSION: &str = "shared-remote-workspace";
const PENDING: &str = "Checking SSH connection";
const CONNECTED: &str = "SSH discovery connected.";
const TEST_FAILURE: &str = "SSH authentication failed.";
static ENVIRONMENT: Mutex<()> = Mutex::new(());

struct ControlledSsh {
    _environment: MutexGuard<'static, ()>,
    directory: TempDir,
    previous_path: OsString,
}

impl ControlledSsh {
    fn new() -> Self {
        let environment = ENVIRONMENT
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let directory = TempDir::new_in(test_env::init()).unwrap();
        let fixture = directory.path().join("ssh");
        let inventory = serde_json::to_string(&PeerResponse::Inventory {
            sessions: vec![],
            attention: vec![],
        })
        .unwrap();
        let added_inventory = serde_json::to_string(&PeerResponse::Inventory {
            sessions: vec![RemoteSessionSummary {
                name: ADDED_SESSION.to_owned(),
                ..Default::default()
            }],
            attention: vec![],
        })
        .unwrap();
        std::fs::write(
            &fixture,
            format!(
                r#"#!/bin/sh
fixture=$(dirname "$0")
for arg do
  case "$arg" in
    {BARRIER})
      if mkdir "$fixture/poll-held" 2>/dev/null; then
        while [ -d "$fixture" ] && [ ! -f "$fixture/finish-poll" ]; do sleep 0.02; done
      fi
      ;;
    {ALIAS})
      if [ -f "$fixture/arm" ]; then
        request=1
        while [ -f "$fixture/arm" ] && ! mkdir "$fixture/request-$request" 2>/dev/null; do
          request=$((request + 1))
        done
        while [ -f "$fixture/arm" ] && [ ! -f "$fixture/request-$request/success" ] && [ ! -f "$fixture/request-$request/failure" ]; do
          sleep 0.02
        done
        if [ -f "$fixture/request-$request/failure" ]; then
          printf 'Permission denied (publickey).\n' >&2
          touch "$fixture/request-$request/replied"
          exit 255
        fi
        if [ -f "$fixture/request-$request/success" ]; then
          printf '%s\n' '{inventory}'
          touch "$fixture/request-$request/replied"
          exit 0
        fi
      else
        touch "$fixture/ordinary-discovery"
      fi
      ;;
    {ADDED_ALIAS})
      printf '%s\n' '{added_inventory}'
      exit 0
      ;;
  esac
done
printf '%s\n' '{inventory}'
"#,
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();
        let previous_path = std::env::var_os("PATH").unwrap();
        let path = std::env::join_paths(
            [directory.path().to_owned()]
                .into_iter()
                .chain(std::env::split_paths(&previous_path)),
        )
        .unwrap();
        std::env::set_var("PATH", path);
        ssh::add_remote(ALIAS).unwrap();
        ssh::add_remote(BARRIER).unwrap();
        Self {
            _environment: environment,
            directory,
            previous_path,
        }
    }

    fn signal(&self, name: &str) {
        std::fs::write(self.directory.path().join(name), []).unwrap();
    }

    fn wait_for(&self, signal: &str) {
        wait_for(signal, || self.directory.path().join(signal).exists());
    }

    fn arm_tests(&self) {
        self.wait_for("poll-held");
        self.wait_for("ordinary-discovery");
        self.signal("arm");
    }

    fn reply(&self, request: usize, success: bool) {
        let result = if success { "success" } else { "failure" };
        self.signal(&format!("request-{request}/{result}"));
        self.wait_for(&format!("request-{request}/replied"));
    }
}

impl Drop for ControlledSsh {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.directory.path().join("arm"));
        let _ = std::fs::write(self.directory.path().join("finish-poll"), []);
        std::env::set_var("PATH", &self.previous_path);
        let _ = ssh::remove_remote(ALIAS);
        let _ = ssh::remove_remote(BARRIER);
        let _ = ssh::remove_remote(ADDED_ALIAS);
    }
}

fn start_session() -> TestSession {
    let session = TestRunner::new(SIZE)
        .with_top_bar()
        .with_config(ATTENTION_CONFIG)
        .start();
    session
        .expect_pty_spawn()
        .output(b"local workspace is ready");
    session.wait_until("the local workspace is ready", |grid| {
        grid.contains("local workspace is ready")
    });
    session
}

fn attach_second_client(session: &TestSession) -> TestClient {
    let second = session.attach_client(SIZE);
    second.wait_until("the second client is attached", |grid| {
        grid.contains("local workspace is ready")
    });
    second.send_stdin(&[keys::TMUX_PREFIX, b'c']);
    session
        .expect_pty_spawn()
        .output(b"second client workspace is ready");
    second.wait_until("the second client is on its own tab", |grid| {
        grid.contains("second client workspace is ready")
    });
    second
}

fn open_remotes(client: &TestClient) {
    client.send_stdin(&keys::INBOX_KEY);
    client.wait_until("Session Manager is open", |grid| {
        grid.contains(INBOX_HELP) || grid.contains(SESSIONS_HELP)
    });
    client.send_stdin(&keys::ctrl('e'));
    client.wait_until(
        "Remotes lists the test alias and discovery barrier",
        |grid| grid.contains(ALIAS) && grid.contains(BARRIER) && grid.contains("+ Add a server"),
    );
    client.send_stdin(&keys::RIGHT);
}

fn open_first_form(client: &TestClient) {
    client.send_stdin(&keys::ENTER);
    client.wait_until("the first host form is open", |grid| {
        grid.contains(ALIAS) && grid.contains("Session name") && grid.contains("Test connection")
    });
}

fn start_test(client: &TestClient, ssh: &ControlledSsh, request: usize) {
    for _ in 0..3 {
        client.send_stdin(&keys::TAB);
    }
    client.send_stdin(&keys::ENTER);
    client.wait_until("the form starts Test connection", |grid| {
        grid.contains(PENDING)
    });
    ssh.wait_for(&format!("request-{request}"));
}

fn assert_still_testing(client: &TestClient, scenario: &str) {
    let deadline = Instant::now() + Duration::from_millis(400);
    loop {
        let grid = client.snapshot();
        assert!(
            grid.contains(PENDING) && !grid.contains(CONNECTED) && !grid.contains(TEST_FAILURE),
            "{scenario}: the form changed before its own result\n{}",
            grid.text
        );
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_test_result(client: &TestClient, result: &str) {
    client.wait_until("the form shows its own Test connection result", |grid| {
        grid.contains(result) && !grid.contains(PENDING)
    });
}

#[test]
fn same_alias_tests_complete_in_reverse_order_only_in_their_own_forms() {
    let ssh = ControlledSsh::new();
    let mut session = start_session();
    let second = attach_second_client(&session);
    open_remotes(session.main_client());
    open_first_form(session.main_client());
    open_remotes(&second);
    open_first_form(&second);
    ssh.arm_tests();

    start_test(session.main_client(), &ssh, 1);
    start_test(&second, &ssh, 2);
    ssh.reply(2, false);
    wait_for_test_result(&second, TEST_FAILURE);
    assert_still_testing(
        session.main_client(),
        "second client's result arrived first",
    );

    ssh.reply(1, true);
    wait_for_test_result(session.main_client(), CONNECTED);
    let second_grid = second.snapshot();
    assert!(second_grid.contains(TEST_FAILURE) && !second_grid.contains(CONNECTED));
    second.detach();
    session.quit();
}

#[test]
fn closing_and_retrying_the_same_test_ignores_the_previous_result() {
    let ssh = ControlledSsh::new();
    let mut session = start_session();
    let client = session.main_client();
    open_remotes(client);
    open_first_form(client);
    ssh.arm_tests();

    start_test(client, &ssh, 1);
    client.send_stdin(&keys::ESC);
    client.wait_until("the old form is closed", |grid| {
        grid.contains("+ Add a server") && !grid.contains("Session name")
    });
    open_first_form(client);
    start_test(client, &ssh, 2);
    ssh.reply(1, false);
    assert_still_testing(client, "the old test from the closed form arrived");
    ssh.reply(2, true);
    wait_for_test_result(client, CONNECTED);
    session.quit();
}

#[test]
fn disconnected_clients_test_does_not_finish_the_other_clients_form() {
    let ssh = ControlledSsh::new();
    let mut session = start_session();
    let second = attach_second_client(&session);
    open_remotes(session.main_client());
    open_first_form(session.main_client());
    open_remotes(&second);
    open_first_form(&second);
    ssh.arm_tests();

    start_test(session.main_client(), &ssh, 1);
    start_test(&second, &ssh, 2);
    session.detach_main_client();
    ssh.reply(1, false);
    assert_still_testing(&second, "the disconnected client's result arrived");
    ssh.reply(2, true);
    wait_for_test_result(&second, CONNECTED);
    second.detach();
    session.kill_session();
}

fn register_alias(client: &TestClient) {
    client.send_stdin(&keys::DOWN);
    client.send_stdin(&keys::DOWN);
    client.send_stdin(&keys::ENTER);
    client.wait_until("the registration form opens", |grid| {
        grid.contains("Add a remote server") && grid.contains("SSH alias")
    });
    client.send_stdin(ADDED_ALIAS.as_bytes());
    client.send_stdin(&keys::ENTER);
    client.wait_until(
        "the registering client sees its success and new alias",
        |grid| {
            grid.contains(ADDED_ALIAS)
                && grid.contains("Added SSH alias")
                && grid.contains("1 session")
        },
    );
}

#[test]
fn registered_alias_and_discovered_session_are_shared_by_both_clients() {
    let ssh = ControlledSsh::new();
    let mut session = start_session();
    let second = attach_second_client(&session);
    open_remotes(session.main_client());
    open_remotes(&second);
    ssh.signal("finish-poll");
    let first = session.main_client();
    register_alias(first);
    let other = second.wait_until("the other client sees the same alias and session", |grid| {
        grid.contains(ADDED_ALIAS) && grid.contains("1 session")
    });
    assert!(!other.contains("Added SSH alias"));

    second.send_stdin(&keys::DELETE);
    second.wait_until(
        "the other client can forget the newly registered alias",
        |grid| grid.contains("Forget this server?") && grid.contains(ADDED_ALIAS),
    );
    second.send_stdin(&keys::SHIFT_TAB);
    second.send_stdin(&keys::ENTER);
    let removal = format!("Removed ssh://{ADDED_ALIAS} from Tessera.");
    for client in [first, &second] {
        client.wait_until("both clients see the alias was removed", |grid| {
            grid.contains(&removal) && !grid.contains("1 session")
        });
    }
    register_alias(first);
    let other = second.wait_until(
        "the other client sees the restored alias and session",
        |grid| grid.contains(ADDED_ALIAS) && grid.contains("1 session"),
    );
    assert!(
        !other.contains(&removal),
        "the restored alias still shows the removal notice"
    );
    assert!(!other.contains("Added SSH alias"));

    for client in [first, &second] {
        client.send_stdin(&keys::ESC);
        client.wait_until("Session Manager is back in the browser", |grid| {
            grid.contains(INBOX_HELP) || grid.contains(SESSIONS_HELP)
        });
        if !client.snapshot().contains(SESSIONS_HELP) {
            client.send_stdin(&keys::TAB);
        }
        client.wait_until("Sessions shows the discovered remote session", |grid| {
            grid.contains(ADDED_SESSION)
        });
    }
    second.detach();
    session.quit();
}
