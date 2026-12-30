#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tessera_integration_tests::inbox::{shows_inbox, ATTENTION_CONFIG, SESSIONS_HELP};
use tessera_integration_tests::{
    keys, test_env, wait_for, GridSnapshot, Size, TestRunner, TestSession,
};
use tessera_utils::attention::{
    AttentionCounts, AttentionItem, AttentionStatus, PaneAttention, SessionAttention,
};
use tessera_utils::data::PaneId;
use tessera_utils::remote::RemoteSessionSummary;
use tessera_utils::ssh::{self, PeerRequest, PeerResponse};

const FAST: &str = "fast-peer";
const SLOW: &str = "slow-peer";
const REMOVED: &str = "gone-peer";
const FAST_FIRST: &str = "fast-first";
const FAST_NEXT: &str = "fast-next";
const SLOW_WORKSPACE: &str = "slow-workspace";
const FAST_FIRST_STATUS: &str = "Fast peer needs input";
const FAST_NEXT_STATUS: &str = "Fast peer has new input";
const SLOW_STATUS: &str = "Slow peer is back";
const REMOTE_LIST: &str = "+ Add a server";
static ENVIRONMENT: Mutex<()> = Mutex::new(());

struct GatedSsh<'a> {
    directory: TempDir,
    aliases: &'a [&'a str],
    _environment: MutexGuard<'static, ()>,
}

impl<'a> GatedSsh<'a> {
    fn new(aliases: &'a [&'a str]) -> Self {
        let environment = ENVIRONMENT
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let directory = TempDir::new_in(test_env::init()).unwrap();
        let bin = test_env::init().join("gated-ssh-bin");
        fs::create_dir_all(&bin).unwrap();
        let executable = directory.path().join("ssh");
        let discovery = ssh::encode_request(&PeerRequest::InventoryWithSessionIds).unwrap();
        fs::write(
            &executable,
            format!(
                r#"#!/bin/sh
fixture=$TESSERA_TEST_SSH_GATES
[ -d "$fixture" ] || exit 2
for arg do
  case "$arg" in
    {aliases}) alias=$arg ;;
    {discovery}) poll=yes ;;
  esac
done
[ -n "$alias" ] && [ "$poll" = yes ] || exit 2
round=1
while [ -d "$fixture" ] && ! mkdir "$fixture/$alias-$round" 2>/dev/null; do
  round=$((round + 1))
done
call="$fixture/$alias-$round"
while [ -d "$call" ] && [ ! -f "$call/reply" ] && [ ! -f "$call/failure" ]; do
  sleep 0.02
done
if [ -f "$call/failure" ]; then
  printf 'Permission denied (publickey).\n' >&2
  touch "$call/replied"
  exit 255
fi
[ -f "$call/reply" ] || exit 2
cat "$call/reply"
touch "$call/replied"
"#,
                aliases = aliases.join("|")
            ),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        fs::rename(executable, bin.join("ssh")).unwrap();
        let previous_path = std::env::var_os("PATH").unwrap();
        let path = std::env::join_paths(
            [bin.clone()]
                .into_iter()
                .chain(std::env::split_paths(&previous_path).filter(|entry| entry != &bin)),
        )
        .unwrap();
        // Keep the stub first on PATH for the life of this test process, including after a panic.
        std::env::set_var("TESSERA_TEST_SSH_GATES", directory.path());
        std::env::set_var("PATH", path);
        for alias in aliases {
            ssh::add_remote(alias).unwrap();
        }
        Self {
            directory,
            aliases,
            _environment: environment,
        }
    }

    fn call(&self, alias: &str, round: usize) -> PathBuf {
        self.directory.path().join(format!("{alias}-{round}"))
    }

    fn wait_for_call(&self, alias: &str, round: usize) {
        wait_for(&format!("{alias} starts request {round}"), || {
            self.call(alias, round).is_dir()
        });
    }

    fn reply(&self, alias: &str, round: usize, response: PeerResponse) {
        let call = self.call(alias, round);
        let pending = call.join("pending-reply");
        fs::write(&pending, serde_json::to_vec(&response).unwrap()).unwrap();
        fs::rename(pending, call.join("reply")).unwrap();
        self.wait_for_reply(alias, round);
    }

    fn fail(&self, alias: &str, round: usize) {
        fs::write(self.call(alias, round).join("failure"), []).unwrap();
        self.wait_for_reply(alias, round);
    }

    fn wait_for_reply(&self, alias: &str, round: usize) {
        wait_for(&format!("{alias} writes reply {round}"), || {
            self.call(alias, round).join("replied").is_file()
        });
    }

    fn started(&self, round: usize) -> Vec<&'a str> {
        self.aliases
            .iter()
            .copied()
            .filter(|alias| self.call(alias, round).exists())
            .collect()
    }
}

impl Drop for GatedSsh<'_> {
    fn drop(&mut self) {
        for alias in self.aliases {
            let _ = ssh::remove_remote(alias);
        }
    }
}

fn inventory(name: &str, status_text: &str) -> PeerResponse {
    let item = AttentionItem {
        pane_id: PaneId::Terminal(1),
        tab_id: 0,
        tab_name: "peer tab".to_owned(),
        pane_title: "peer pane".to_owned(),
        attention: PaneAttention {
            status: AttentionStatus::NeedsYou,
            text: status_text.to_owned(),
            ..Default::default()
        },
    };
    PeerResponse::Inventory {
        sessions: vec![RemoteSessionSummary {
            name: name.to_owned(),
            session_id: Some("0123456789ab".to_owned()),
            ..Default::default()
        }],
        attention: vec![(
            name.to_owned(),
            SessionAttention {
                status: AttentionStatus::NeedsYou,
                counts: AttentionCounts {
                    needs_you: 1,
                    ..Default::default()
                },
                top: Some(item.clone()),
                items: vec![item],
                ..Default::default()
            },
        )],
    }
}

fn start_sessions() -> TestSession {
    let session = TestRunner::new(Size {
        cols: 140,
        rows: 44,
    })
    .with_top_bar()
    .with_config(ATTENTION_CONFIG)
    .start();
    session
        .expect_pty_spawn()
        .output(b"local workspace is ready");
    session.wait_until("the local workspace is ready", |grid| {
        grid.contains("local workspace is ready")
    });
    session.send_stdin(&[keys::TMUX_PREFIX, b'o']);
    let manager = session.wait_until("Ctrl+Space then o opens Session Manager", |grid| {
        grid.contains(SESSIONS_HELP) || shows_inbox(grid)
    });
    // Pick Sessions explicitly before discovery can make the default view choose Status.
    if !shows_inbox(&manager) {
        session.send_stdin(&keys::TAB);
        session.wait_until("Tab opens Status", shows_inbox);
    }
    session.send_stdin(&keys::TAB);
    session.wait_until("Tab opens Sessions", |grid| grid.contains(SESSIONS_HELP));
    session
}

fn open_remotes(session: &TestSession) {
    session.send_stdin(&keys::ctrl('e'));
    session.wait_until("Ctrl+e opens Remote machines", |grid| {
        grid.contains(REMOTE_LIST)
    });
}

fn close_remotes(session: &TestSession) -> GridSnapshot {
    session.send_stdin(&keys::ESC);
    session.wait_until("Remote machines closes", |grid| {
        !grid.contains(REMOTE_LIST) && (grid.contains(SESSIONS_HELP) || shows_inbox(grid))
    })
}

fn return_to_status(session: &TestSession, browser: GridSnapshot) {
    if !shows_inbox(&browser) {
        session.send_stdin(&keys::TAB);
        session.wait_until("Tab returns to Status", shows_inbox);
    }
}

fn host_status(grid: &GridSnapshot, alias: &str, status: &str) -> bool {
    grid.lines()
        .iter()
        .any(|line| line.contains(alias) && line.contains(status))
}

fn while_peer_is_pending(
    session: &TestSession,
    what: &str,
    predicate: impl Fn(&GridSnapshot) -> bool,
) {
    // A peer's own SSH timeout must not release the batch for this assertion.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let grid = session.snapshot();
        if predicate(&grid) {
            return;
        }
        assert!(Instant::now() < deadline, "{what}\n{}", grid.text);
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn each_peer_publishes_sessions_and_status_before_the_other_peer_completes() {
    let ssh = GatedSsh::new(&[FAST, SLOW]);
    let mut session = start_sessions();
    let fast_first_row = format!("{FAST}/{FAST_FIRST}");
    let fast_next_row = format!("{FAST}/{FAST_NEXT}");
    let slow_row = format!("{SLOW}/{SLOW_WORKSPACE}");
    ssh.wait_for_call(SLOW, 1);
    ssh.wait_for_call(FAST, 1);
    ssh.reply(FAST, 1, inventory(FAST_FIRST, FAST_FIRST_STATUS));

    while_peer_is_pending(
        &session,
        "healthy Sessions row must arrive before slow reply",
        |grid| grid.contains(&fast_first_row),
    );
    session.send_stdin(&keys::TAB);
    while_peer_is_pending(
        &session,
        "healthy Status item must arrive before slow reply",
        |grid| shows_inbox(grid) && grid.contains(FAST_FIRST_STATUS),
    );
    open_remotes(&session);
    session.wait_until("the pending peer remains connecting", |grid| {
        host_status(grid, FAST, "online") && host_status(grid, SLOW, "connecting")
    });

    ssh.fail(SLOW, 1);
    session.wait_until(
        "the slow peer's failure preserves the healthy peer",
        |grid| host_status(grid, SLOW, "login needed") && host_status(grid, FAST, "online"),
    );
    return_to_status(&session, close_remotes(&session));

    // Opening Remote machines queued a follow-up while the first round was active.
    ssh.wait_for_call(SLOW, 2);
    ssh.wait_for_call(FAST, 2);
    ssh.reply(FAST, 2, inventory(FAST_FIRST, FAST_FIRST_STATUS));
    ssh.fail(SLOW, 2);

    // The periodic round starts without another explicit refresh.
    ssh.wait_for_call(SLOW, 3);
    ssh.wait_for_call(FAST, 3);
    ssh.reply(FAST, 3, inventory(FAST_NEXT, FAST_NEXT_STATUS));
    while_peer_is_pending(
        &session,
        "updated healthy Status must arrive before the next slow reply",
        |grid| {
            shows_inbox(grid)
                && grid.contains(FAST_NEXT_STATUS)
                && !grid.contains(FAST_FIRST_STATUS)
        },
    );
    session.send_stdin(&keys::TAB);
    while_peer_is_pending(
        &session,
        "updated healthy Sessions row must arrive before the next slow reply",
        |grid| grid.contains(&fast_next_row) && !grid.contains(&fast_first_row),
    );
    ssh.reply(SLOW, 3, inventory(SLOW_WORKSPACE, SLOW_STATUS));
    session.wait_until("the slow peer joins the healthy peer in Sessions", |grid| {
        grid.contains(&fast_next_row) && grid.contains(&slow_row)
    });
    session.send_stdin(&keys::TAB);
    let status = session.wait_until("the slow peer joins the healthy peer in Status", |grid| {
        shows_inbox(grid) && grid.contains("fast-peer:") && grid.contains("slow-peer:")
    });
    if !status.contains(SLOW_STATUS) {
        session.send_stdin(&keys::DOWN);
        session.wait_until("the slow peer shows its new Status detail", |grid| {
            grid.contains(SLOW_STATUS) && grid.contains("fast-peer:")
        });
    }
    session.quit();
}

#[test]
fn removed_and_replaced_registrations_cannot_publish_old_discovery() {
    const OLD_WORKSPACE: &str = "stale-workspace";
    const OLD_STATUS: &str = "Stale attention";
    const CURRENT_WORKSPACE: &str = "current-workspace";
    const CURRENT_STATUS: &str = "Current attention";
    let ssh = GatedSsh::new(&[FAST, REMOVED, SLOW]);
    let mut session = start_sessions();
    for alias in [FAST, REMOVED, SLOW] {
        ssh.wait_for_call(alias, 1);
    }
    open_remotes(&session);
    session.wait_until("the original aliases are registered", |grid| {
        host_status(grid, REMOVED, "connecting") && host_status(grid, SLOW, "connecting")
    });
    close_remotes(&session);

    // These are the registry operations used by the CLI, without notifying the remote service.
    assert!(ssh::remove_remote(REMOVED).unwrap());
    assert!(ssh::remove_remote(SLOW).unwrap());
    ssh::add_remote(SLOW).unwrap();
    ssh.reply(REMOVED, 1, inventory(OLD_WORKSPACE, OLD_STATUS));
    ssh.reply(SLOW, 1, inventory(OLD_WORKSPACE, OLD_STATUS));
    ssh.reply(FAST, 1, inventory(FAST_FIRST, FAST_FIRST_STATUS));
    // The follow-up starts after the old results have been handled.
    ssh.wait_for_call(SLOW, 2);
    let fast_row = format!("{FAST}/{FAST_FIRST}");
    let sessions = session.wait_until("Sessions shows the healthy result", |grid| {
        grid.contains(&fast_row)
    });
    assert!(!sessions.contains(OLD_WORKSPACE), "{}", sessions.text);
    assert!(!session
        .raw_bytes()
        .windows(OLD_WORKSPACE.len())
        .any(|bytes| bytes == OLD_WORKSPACE.as_bytes()));

    session.send_stdin(&keys::TAB);
    let status = session.wait_until("Status shows the healthy result", |grid| {
        shows_inbox(grid) && grid.contains(FAST_FIRST_STATUS)
    });
    assert!(!status.contains("gone-peer:"), "{}", status.text);
    assert!(!status.contains("slow-peer:"), "{}", status.text);
    assert!(!status.contains(OLD_STATUS), "{}", status.text);
    open_remotes(&session);
    let remotes = session.snapshot();
    assert!(
        host_status(&remotes, SLOW, "connecting"),
        "{}",
        remotes.text
    );
    assert!(!remotes.contains(REMOVED), "{}", remotes.text);
    return_to_status(&session, close_remotes(&session));

    ssh.reply(SLOW, 2, inventory(CURRENT_WORKSPACE, CURRENT_STATUS));
    let status = session.wait_until(
        "Status receives the current registration's result",
        |grid| shows_inbox(grid) && grid.contains("fast-peer:") && grid.contains("slow-peer:"),
    );
    assert!(!status.contains("gone-peer:"), "{}", status.text);
    if !status.contains(CURRENT_STATUS) {
        session.send_stdin(&keys::DOWN);
        session.wait_until("Status shows the current registration's detail", |grid| {
            grid.contains(CURRENT_STATUS) && !grid.contains(OLD_STATUS)
        });
    }
    session.send_stdin(&keys::TAB);
    session.wait_until(
        "Sessions receives only the current registration's result",
        |grid| {
            grid.contains(&format!("{SLOW}/{CURRENT_WORKSPACE}"))
                && grid.contains(&fast_row)
                && !grid.contains(OLD_WORKSPACE)
        },
    );
    session.quit();
}

#[test]
fn refresh_requests_coalesce_and_periodic_discovery_keeps_the_worker_limit() {
    const ALIASES: [&str; 6] = ["peer-a", "peer-b", "peer-c", "peer-d", "peer-e", "peer-f"];
    let ssh = GatedSsh::new(&ALIASES);
    let mut session = start_sessions();
    let empty_inventory = || PeerResponse::Inventory {
        sessions: vec![],
        attention: vec![],
    };

    for alias in &ALIASES[..4] {
        ssh.wait_for_call(alias, 1);
    }
    for _ in 0..3 {
        open_remotes(&session);
        close_remotes(&session);
        assert_eq!(ssh.started(1), ALIASES[..4]);
        assert!(ssh.started(2).is_empty());
    }
    for (released, admitted) in [(0, 4), (1, 5)] {
        ssh.reply(ALIASES[released], 1, empty_inventory());
        ssh.wait_for_call(ALIASES[admitted], 1);
        assert_eq!(ssh.started(1), ALIASES[..=admitted]);
        assert!(ssh.started(2).is_empty());
    }
    for alias in &ALIASES[2..] {
        ssh.reply(alias, 1, empty_inventory());
    }

    let first_finished = Instant::now();
    for alias in &ALIASES[..4] {
        ssh.wait_for_call(alias, 2);
    }
    assert!(
        first_finished.elapsed() < Duration::from_secs(4),
        "the queued refresh must start without waiting for the periodic interval"
    );
    assert_eq!(ssh.started(2), ALIASES[..4]);
    for (released, admitted) in [(0, 4), (1, 5)] {
        ssh.reply(ALIASES[released], 2, empty_inventory());
        ssh.wait_for_call(ALIASES[admitted], 2);
        assert!(ssh.started(3).is_empty());
    }
    let (last, others) = ALIASES.split_last().unwrap();
    for alias in &others[2..] {
        ssh.reply(alias, 2, empty_inventory());
    }
    let second_finishing = Instant::now();
    ssh.reply(last, 2, empty_inventory());
    for alias in &ALIASES[..4] {
        ssh.wait_for_call(alias, 3);
    }
    assert!(
        second_finishing.elapsed() >= Duration::from_secs(5),
        "repeated explicit refresh requests must not leave another immediate round queued"
    );
    assert_eq!(ssh.started(3), ALIASES[..4]);
    assert!(ssh.started(4).is_empty());
    session.quit();
}
