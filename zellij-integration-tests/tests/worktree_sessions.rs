#![cfg(unix)]
use zellij_integration_tests::{keys, Size, TestRunner};
#[test]
fn navigator_opens_worktree_controls_and_actionable_empty_source() {
    let mut session = TestRunner::new(Size { cols: 140, rows: 44 })
    .with_config(r#"keybinds {
        normal { bind "Ctrl Space" { SwitchToMode "Session"; }; }
        session { bind "o" { LaunchOrFocusPlugin "session-manager" { floating true; move_to_focused_tab true; }; SwitchToMode "Normal"; }; }
    }"#).start();
    let pty = session.expect_pty_spawn();
    pty.output(b"SOURCE-READY");
    session.wait_until("source ready", |g| g.contains("SOURCE-READY"));
    session.send_stdin(b"\x00o");
    session.wait_until("navigator", |g| g.contains("Sessions ("));
    session.send_stdin(b"\x1bg");
    let shown = session.wait_until("Git worktree controls", |g| g.contains("Git worktrees"));
    assert!(
        shown.contains("no worktree") && shown.contains("Git repository"),
        "{}",
        shown.text
    );
    session.send_stdin(&keys::ENTER);
    session.wait_until("unsupported open explains how to proceed", |g| {
        g.contains("Error: This session has no worktree") && g.contains("press n")
    });
    session.send_stdin(b"n");
    session.wait_until("branch prompt", |g| g.contains("New worktree branch"));
    session.send_stdin(b"feature\r");
    session.wait_until("actionable non-repository creation error", |g| {
        g.contains("Error: This session is not in a Git repository")
    });
    session.send_stdin(&keys::ESC);
    session.send_stdin(&keys::ESC);
    session.quit();
}

fn git(cwd: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}
fn sidebar_text(grid: &zellij_integration_tests::GridSnapshot, width: usize) -> String {
    grid.lines()
        .iter()
        .map(|line| line.chars().take(width).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn managed_session_started_by_name_defaults_to_its_checkout() {
    use zellij_utils::{
        input::command::TerminalAction, session_index::SessionIndex, worktrees::WorktreeStore,
    };
    let root = zellij_integration_tests::test_env::init();
    let source = tempfile::tempdir_in(root).unwrap();
    git(source.path(), &["init", "-q"]);
    git(
        source.path(),
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "base",
            "-q",
        ],
    );
    let index = SessionIndex::open_default().unwrap();
    let store = WorktreeStore::open_default().unwrap();
    let record = store
        .create_with(source.path(), "parent123", "by-name", "feature", |record| {
            index
                .register_managed_worktree(&record.name, &record.session_id, &record.path)
                .map_err(|error| error.to_string())
        })
        .unwrap();

    let layout = format!(
        "layout {{\n    pane\n    pane cwd=\"{}\"\n}}",
        source.path().display(),
    );
    let mut session = TestRunner::new(Size {
        cols: 100,
        rows: 30,
    })
    .with_session_name(&record.name)
    .with_config(&format!(
        "default_shell \"sh\"\ndefault_cwd \"{}\"",
        root.join("cwd").display(),
    ))
    .with_layout(zellij_integration_tests::LayoutInfo::Stringified(layout))
    .start();
    let pane_cwd = |pane: zellij_integration_tests::FakePtyHandle| match pane.terminal_action() {
        Some(TerminalAction::RunCommand(command)) => command.cwd.unwrap(),
        other => panic!("expected a shell, got {other:?}"),
    };
    assert_eq!(session.session_id(), record.session_id);
    let default_cwd = pane_cwd(session.expect_pty_spawn());
    let explicit_cwd = pane_cwd(session.expect_pty_spawn());
    session.quit();
    store.remove(&record.session_id).unwrap();

    assert_eq!(default_cwd, record.path);
    assert_eq!(explicit_cwd, source.path());
}

#[test]
fn navigator_creates_groups_stops_and_explicitly_removes_owned_worktree_resources() {
    use zellij_utils::{input::actions::Action, worktrees::WorktreeStore};
    let root = zellij_integration_tests::test_env::init();
    let source = root.join("cwd");
    git(&source, &["init", "-q"]);
    git(
        &source,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "base",
            "-q",
        ],
    );
    let source_branch = git(&source, &["symbolic-ref", "HEAD"]);
    let layout = r#"layout { tab name="source" { pane split_direction="vertical" { pane size=46 borderless=true { plugin location="zellij:bars" { role "sidebar"; }; }; pane name="source-shell" focus=true; }; }; }"#;
    zellij_utils::input::layout::Layout::from_kdl(layout, None, None, None).unwrap();
    let size = Size {
        cols: 160,
        rows: 44,
    };
    let mut session=TestRunner::new(size).with_session_name("project")
        .with_config("default_layout \"sidebar\"\ndisable_session_metadata false\nsession_serialization true")
        .with_layout(zellij_integration_tests::LayoutInfo::Stringified(layout.into())).start();
    let source_pty = session.expect_pty_spawn();
    source_pty.output(b"SOURCE-GIT-READY");
    session.wait_until("Git source session", |g| g.contains("SOURCE-GIT-READY"));
    let parent_id = session.session_id();
    let parent = session.attach_client(size);
    parent.wait_until("parent observer", |g| g.contains("SOURCE-GIT-READY"));
    session.send_stdin(&keys::INBOX_KEY);
    session.wait_until("navigator opened", |g| g.contains("Sessions ("));
    session.send_stdin(b"\x1bg");
    session.wait_until("worktree list", |g| g.contains("Git worktrees"));
    session.send_stdin(b"n");
    session.wait_until("branch entry", |g| g.contains("New worktree branch"));
    session.send_stdin(b"feature\r");
    let switch = session.follow_switch();
    let record = WorktreeStore::open_default()
        .unwrap()
        .list()
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(switch.cwd.as_deref(), Some(record.path.as_path()));
    assert_eq!(record.parent_id, parent_id);
    assert!(session.session_name().contains("-wt-"));
    let child_pty = session.expect_pty_spawn();
    child_pty.output(b"CHILD-GIT-READY");
    session.wait_until("worktree session running", |g| {
        g.contains("CHILD-GIT-READY")
    });
    assert_eq!(
        child_pty.env_var("ZELLIJ_SESSION_ID").as_deref(),
        Some(record.session_id.as_str())
    );
    assert_eq!(
        git(&record.path, &["branch", "--show-current"]),
        record.branch
    );
    let store = WorktreeStore::open_default().unwrap();
    assert!(
        store
            .remove(&record.session_id)
            .unwrap_err()
            .contains("running"),
        "runtime ownership must block cleanup"
    );
    let grouped=parent.wait_until("actual sidebar groups worktree beneath parent",|g| {
        let text=sidebar_text(g,46);let lines:Vec<_>=text.lines().collect();
        let parent=lines.iter().position(|l|l.contains("project")&&!l.contains("[wt]"));
        let child=lines.iter().position(|l|l.contains("[wt]"));
        matches!((parent,child),(Some(p),Some(c)) if p<c && lines[c].find("[wt]").unwrap()>lines[p].find("project").unwrap())
    });
    assert!(sidebar_text(&grouped, 46).contains("[wt]"));
    parent.send_action(Action::RenameSession {
        name: "renamed-parent".into(),
    });
    parent.wait_until("renamed parent keeps child grouping", |g| {
        let text = sidebar_text(g, 46);
        text.find("renamed-parent")
            .zip(text.find("[wt]"))
            .is_some_and(|(p, c)| p < c)
    });
    session.send_stdin(&keys::INBOX_KEY);
    session.wait_until("child navigator", |g| g.contains("Sessions ("));
    session.send_stdin(b"\x1bg");
    session.wait_until("navigator worktree branch path parent details", |g| {
        g.contains(&record.branch)
            && g.contains(&record.path.display().to_string())
            && g.contains("renamed-parent")
    });
    session.send_stdin(&keys::ESC);
    session.send_stdin(&keys::ESC);
    let shutdown = child_pty.pause_shutdown();
    session.main_client().send_action(Action::Quit);
    shutdown.wait_started();
    assert!(
        store
            .remove(&record.session_id)
            .unwrap_err()
            .contains("running"),
        "cleanup must remain fenced after client exit while PTY shutdown is paused"
    );
    assert!(record.path.exists());
    assert!(!child_pty.is_exited());
    shutdown.resume();
    session.quit();
    assert!(
        child_pty.is_exited(),
        "session teardown must close its terminal resource"
    );
    assert!(
        record.path.exists(),
        "ordinary session stop must retain the checkout"
    );
    assert_eq!(store.list().unwrap().len(), 1);
    parent.send_stdin(&keys::INBOX_KEY);
    parent.wait_until("parent cleanup navigator", |g| g.contains("Sessions ("));
    parent.send_stdin(b"\x1bg");
    parent.wait_until("owned worktree remains discoverable", |g| {
        g.contains("Git worktrees") && g.contains(&record.branch)
    });
    parent.send_stdin(b"\x1b[3~");
    parent.wait_until("deliberate removal confirmation", |g| {
        g.contains("owned branch, checkout and session data?")
    });
    parent.send_stdin(b"n");
    parent.wait_until("cancellation retains worktree", |g| {
        g.contains("Git worktrees") && !g.contains("session data?")
    });
    assert!(record.path.exists());
    parent.send_stdin(b"\x1b[3~");
    parent.wait_until("second removal confirmation", |g| {
        g.contains("session data?")
    });
    parent.send_stdin(b"y");
    parent.wait_until("cleanup finished", |g| g.contains("no worktree"));
    assert!(!record.path.exists());
    assert!(!record.admin_dir.exists());
    assert!(!zellij_utils::consts::session_info_folder_for_session(&record.session_id).exists());
    assert!(!zellij_utils::consts::session_id_socket_path(&record.session_id).exists());
    assert!(!zellij_utils::session_index::SessionIndex::open_default()
        .unwrap()
        .names_by_id()
        .unwrap()
        .contains_key(&record.session_id));
    assert!(!git(&source, &["branch", "--list"]).contains(&record.branch));
    assert_eq!(git(&source, &["symbolic-ref", "HEAD"]), source_branch);
    assert!(!source_pty.is_exited(), "parent session must remain alive");
    assert!(store.runtime_lease(&record.session_id).is_err());
    parent.send_stdin(&keys::ESC);
    parent.send_stdin(&keys::ESC);
    parent.quit();
}

#[test]
fn navigator_exposes_interrupted_creation_without_socket_or_layout_for_deliberate_recovery() {
    use zellij_utils::worktrees::WorktreeStore;
    let source = zellij_integration_tests::test_env::init().join("cwd");
    git(&source, &["init", "-q"]);
    git(
        &source,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "base",
            "-q",
        ],
    );
    let mut session = TestRunner::new(Size {
        cols: 160,
        rows: 44,
    })
    .start();
    let pty = session.expect_pty_spawn();
    pty.output(b"RECOVERY-READY");
    session.wait_until("source initialized", |g| g.contains("RECOVERY-READY"));
    let store = WorktreeStore::open_default().unwrap();
    assert!(store
        .create_with(
            &source,
            &session.session_id(),
            session.session_name(),
            "interrupted",
            |_| Err("simulated interruption before ready".into())
        )
        .is_err());
    let record = store.list().unwrap().remove(0);
    assert!(!zellij_utils::consts::session_id_socket_path(&record.session_id).exists());
    assert!(!zellij_utils::consts::session_layout_cache_file_name(&record.session_id).exists());
    session.send_stdin(&keys::INBOX_KEY);
    session.wait_until("recovery navigator", |g| g.contains("Sessions ("));
    session.send_stdin(b"\x1bg");
    session.wait_until("pending custody is visible", |g| {
        g.contains("[materialized]") && g.contains(&record.branch)
    });
    session.send_stdin(&keys::ENTER);
    session.wait_until("pending open is actionable", |g| {
        g.contains("Creation was interrupted") && g.contains("Delete")
    });
    session.send_stdin(b"\x1b[3~");
    session.wait_until("recovery cleanup confirmation", |g| {
        g.contains("session data?")
    });
    session.send_stdin(b"y");
    session.wait_until("pending record cleaned", |g| g.contains("no worktree"));
    assert!(!record.path.exists());
    assert!(store.list().unwrap().is_empty());
    session.send_stdin(&keys::ESC);
    session.send_stdin(&keys::ESC);
    session.quit();
}

#[test]
fn unrelated_source_with_foreign_ready_worktree_gets_actionable_open_error() {
    use zellij_utils::worktrees::WorktreeStore;
    let root = zellij_integration_tests::test_env::init();
    let other = root.join("other-repository");
    std::fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q"]);
    git(
        &other,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "base",
            "-q",
        ],
    );
    let mut session = TestRunner::new(Size {
        cols: 160,
        rows: 44,
    })
    .start();
    let pty = session.expect_pty_spawn();
    pty.output(b"UNRELATED-READY");
    session.wait_until("unrelated source", |g| g.contains("UNRELATED-READY"));
    let foreign = WorktreeStore::open_default()
        .unwrap()
        .create(&other, "other123", "other-parent", "foreign")
        .unwrap();
    session.send_stdin(&keys::INBOX_KEY);
    session.wait_until("unrelated navigator", |g| g.contains("Sessions ("));
    session.send_stdin(b"\x1bg");
    let shown = session.wait_until("unrelated source has no eligible worktree", |g| {
        g.contains("Git worktrees") && g.contains("no worktree")
    });
    assert!(!shown.contains(&foreign.branch));
    session.send_stdin(&keys::ENTER);
    session.wait_until("actionable unsupported-source open", |g| {
        g.contains("Error: This session has no worktree") && g.contains("press n")
    });
    assert!(foreign.path.exists());
    session.send_stdin(&keys::ESC);
    session.send_stdin(&keys::ESC);
    session.quit();
}

#[test]
fn dirty_worktree_custody_and_native_reopen_identity_survive_cache_clearing() {
    use zellij_utils::worktrees::WorktreeStore;
    let root = zellij_integration_tests::test_env::init();
    let source = root.join("cwd");
    git(&source, &["init", "-q"]);
    git(
        &source,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "base",
            "-q",
        ],
    );
    let size = Size {
        cols: 160,
        rows: 44,
    };
    let mut session = TestRunner::new(size)
        .with_session_name("durable-parent")
        .start();
    let pty = session.expect_pty_spawn();
    pty.output(b"DURABLE-SOURCE");
    session.wait_until("source ready", |g| g.contains("DURABLE-SOURCE"));
    let parent = session.attach_client(size);
    parent.wait_until("parent observer", |g| g.contains("DURABLE-SOURCE"));
    session.send_stdin(&keys::INBOX_KEY);
    session.wait_until("navigator", |g| g.contains("Sessions ("));
    session.send_stdin(b"\x1bg");
    session.wait_until("worktrees", |g| g.contains("Git worktrees"));
    session.send_stdin(b"n");
    session.wait_until("branch prompt", |g| g.contains("New worktree branch"));
    session.send_stdin(b"durable\r");
    session.follow_switch();
    let child = session.expect_pty_spawn();
    child.output(b"DURABLE-CHILD");
    session.wait_until("child ready", |g| g.contains("DURABLE-CHILD"));
    let record = WorktreeStore::open_default()
        .unwrap()
        .list()
        .unwrap()
        .remove(0);
    let dirty = record.path.join("uncommitted-user-work");
    std::fs::write(&dirty, "preserve across cache cleanup").unwrap();
    session.quit();
    std::fs::remove_dir_all(root.join("cache")).unwrap();
    assert_eq!(
        std::fs::read_to_string(&dirty).unwrap(),
        "preserve across cache cleanup",
        "editable checkout must not be stored in cache"
    );
    let store = WorktreeStore::open_default().unwrap();
    assert_eq!(store.list().unwrap()[0].session_id, record.session_id);
    parent.send_stdin(&keys::INBOX_KEY);
    parent.wait_until("parent navigator after cache clear", |g| {
        g.contains("Sessions (")
    });
    parent.send_stdin(b"\x1bg");
    parent.wait_until("durable record visible", |g| g.contains(&record.branch));
    parent.send_stdin(&keys::ENTER);
    let switch = session.follow_client_switch(parent);
    assert_eq!(switch.cwd.as_deref(), Some(record.path.as_path()));
    let reopened = session.expect_pty_spawn();
    reopened.output(b"REOPENED-DURABLE");
    session.wait_until("reopened child", |g| g.contains("REOPENED-DURABLE"));
    assert_eq!(
        session.session_id(),
        record.session_id,
        "native reopen must restore durable managed identity"
    );
    assert!(store
        .remove(&record.session_id)
        .unwrap_err()
        .contains("running"));
    assert_eq!(
        std::fs::read_to_string(&dirty).unwrap(),
        "preserve across cache cleanup"
    );
    let parent_cleanup = session.attach_client_by_name("durable-parent", size);
    parent_cleanup.wait_until("parent remains alive", |g| g.contains("DURABLE-SOURCE"));
    session.quit();
    assert!(store.remove(&record.session_id).is_err());
    std::fs::remove_file(dirty).unwrap();
    store.remove(&record.session_id).unwrap();
    parent_cleanup.quit();
}

#[test]
fn captured_native_open_intent_cannot_reallocate_or_attach_reused_name_after_cleanup() {
    use zellij_utils::worktrees::WorktreeStore;
    const RENAMED_SESSION: &str = "moved-wt";
    let root = zellij_integration_tests::test_env::init();
    let source = root.join("cwd");
    git(&source, &["init", "-q"]);
    git(
        &source,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "base",
            "-q",
        ],
    );
    let size = Size {
        cols: 160,
        rows: 44,
    };
    let mut session = TestRunner::new(size)
        .with_session_name("handoff-parent")
        .start();
    let pty = session.expect_pty_spawn();
    pty.output(b"HANDOFF-SOURCE");
    session.wait_until("source ready", |g| g.contains("HANDOFF-SOURCE"));
    let parent = session.attach_client(size);
    parent.wait_until("parent ready", |g| g.contains("HANDOFF-SOURCE"));
    session.send_stdin(&keys::INBOX_KEY);
    session.wait_until("navigator", |g| g.contains("Sessions ("));
    session.send_stdin(b"\x1bg");
    session.wait_until("worktrees", |g| g.contains("Git worktrees"));
    session.send_stdin(b"n");
    session.wait_until("branch prompt", |g| g.contains("New worktree branch"));
    session.send_stdin(b"handoff\r");
    let create = session.follow_switch();
    let child = session.expect_pty_spawn();
    child.output(b"HANDOFF-CHILD");
    session.wait_until("child ready", |g| g.contains("HANDOFF-CHILD"));
    let store = WorktreeStore::open_default().unwrap();
    let record = store.list().unwrap().remove(0);
    assert_eq!(
        create.managed_worktree_id.as_deref(),
        Some(record.session_id.as_str()),
        "creation auto-switch must carry exact identity over actual IPC"
    );
    session
        .main_client()
        .send_action(zellij_utils::input::actions::Action::RenameSession {
            name: RENAMED_SESSION.into(),
        });
    session.wait_until("managed target renamed", |g| g.contains(RENAMED_SESSION));
    let mut reused = TestRunner::new(size)
        .with_session_name(&record.name)
        .skip_concurrency_slot()
        .start();
    let reused_terminal = reused.expect_pty_spawn();
    reused_terminal.output(b"READY-FOREIGN-NAME-REUSE");
    reused.wait_until("foreign old name ready", |g| {
        g.contains("READY-FOREIGN-NAME-REUSE")
    });
    let reused_id = reused.session_id();
    assert_ne!(reused_id, record.session_id);
    match zellij_client::managed_worktree_connection(&create, &Default::default()).unwrap() {
        zellij_client::ClientInfo::Attach(name, _) => assert_eq!(name, RENAMED_SESSION),
        other => panic!("ready renamed target must attach by its original ID: {other:?}"),
    }
    assert_eq!(
        zellij_client::managed_worktree_endpoint(&record.session_id).unwrap(),
        zellij_utils::consts::session_id_socket_path(&record.session_id)
    );
    reused.quit();
    session.quit();
    parent.send_stdin(&keys::INBOX_KEY);
    parent.wait_until("parent navigator", |g| g.contains("Sessions ("));
    parent.send_stdin(b"\x1bg");
    parent.wait_until("owned record", |g| g.contains(&record.branch));
    parent.send_stdin(&keys::ENTER);
    let intent = parent.expect_session_switch();
    assert_eq!(
        intent.managed_worktree_id.as_deref(),
        Some(record.session_id.as_str()),
        "native Open must carry exact identity over actual IPC"
    );
    let index = zellij_utils::session_index::SessionIndex::open_default().unwrap();
    store
        .remove_with(&record.session_id, |record| {
            let _ = std::fs::remove_dir_all(zellij_utils::consts::session_info_folder_for_session(
                &record.session_id,
            ));
            index
                .delete_registered_id(&record.session_id)
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .unwrap();
    let result = zellij_client::managed_worktree_connection(&intent, &Default::default());
    assert!(
        result.is_err(),
        "production resolver must reject a captured managed intent after completed cleanup"
    );
    assert!(
        index.session_name(&record.session_id).unwrap().is_none(),
        "managed ID mapping must be removed"
    );
    assert_eq!(
        index.session_id(&record.name).unwrap().as_deref(),
        Some(reused_id.as_str()),
        "foreign old-name mapping must survive managed cleanup"
    );
    assert!(!record.path.exists());
    assert_eq!(
        store.get(&record.session_id).unwrap().unwrap().state,
        "removed"
    );
    let mut foreign = TestRunner::new(size)
        .with_session_name(&record.name)
        .skip_concurrency_slot()
        .start();
    let terminal = foreign.expect_pty_spawn();
    terminal.output(b"FOREIGN-NAME-REUSE");
    foreign.wait_until("foreign session", |g| g.contains("FOREIGN-NAME-REUSE"));
    assert_ne!(foreign.session_id(), record.session_id);
    assert!(
        zellij_client::managed_worktree_connection(&intent, &Default::default()).is_err(),
        "a reused display name cannot override managed intent"
    );
    foreign.quit();
    let cleanup = session.attach_client_by_name("handoff-parent", size);
    cleanup.wait_until("parent alive", |g| g.contains("HANDOFF-SOURCE"));
    cleanup.quit();
}
