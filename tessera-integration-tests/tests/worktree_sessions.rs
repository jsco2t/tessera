#![cfg(unix)]
use tessera_integration_tests::{keys, Size, TestRunner};

#[test]
fn sessions_shows_the_worktree_shortcut_and_keeps_search_text() {
    let mut session = TestRunner::new(Size {
        cols: 140,
        rows: 44,
    })
    .start();
    let pty = session.expect_pty_spawn();
    pty.output(b"SOURCE-READY");
    session.wait_until("source ready", |grid| grid.contains("SOURCE-READY"));
    session.send_stdin(&[keys::TMUX_PREFIX, b'o']);
    session.wait_until("Sessions shows the default worktree key", |grid| {
        grid.contains("Sessions (") && grid.contains("<Ctrl g> Git worktrees")
    });
    session.send_stdin("©".as_bytes());
    session.wait_until("plain Option-generated text goes to search", |grid| {
        grid.contains("©") && !grid.contains("new worktree branch")
    });
    session.send_stdin(&keys::F1);
    session.wait_until("All keys shows the same worktree key", |grid| {
        grid.contains("All keys")
            && grid
                .lines()
                .iter()
                .any(|line| line.contains("<Ctrl g>") && line.contains("Git worktrees"))
    });
    session.send_stdin(&keys::ctrl('g'));
    session.wait_until(
        "Ctrl+g dismisses the help and leaves Sessions open",
        |grid| {
            grid.contains("©")
                && grid.contains("<Ctrl g> Git worktrees")
                && !grid.contains("All keys")
                && !grid.contains("new worktree branch")
        },
    );
    session.send_stdin(&keys::ctrl('g'));
    session.wait_until("Ctrl+g opens worktrees from Sessions", |grid| {
        grid.contains("new worktree branch")
    });
    session.quit();
}

#[test]
fn sessions_shows_the_worktree_alias_when_a_global_binding_uses_ctrl_g() {
    let mut session = TestRunner::new(Size {
        cols: 140,
        rows: 44,
    })
    .with_config(r#"keybinds { normal { bind "Ctrl g" { NewTab; }; }; }"#)
    .start();
    let pty = session.expect_pty_spawn();
    pty.output(b"SOURCE-READY");
    session.wait_until("source ready", |grid| grid.contains("SOURCE-READY"));
    session.send_stdin(&[keys::TMUX_PREFIX, b'o']);
    session.wait_until("Sessions advertises the reachable worktree key", |grid| {
        grid.contains("<Alt g> Git worktrees") && !grid.contains("<Ctrl g> Git worktrees")
    });
    session.send_stdin(&keys::alt('g'));
    session.wait_until("the shown alias opens worktrees", |grid| {
        grid.contains("new worktree branch")
    });
    session.quit();
}

#[test]
fn navigator_opens_worktree_controls_and_actionable_empty_source() {
    use tessera_utils::session_index::{SessionContext, SessionIndex};

    let non_repo = tempfile::tempdir_in(tessera_integration_tests::test_env::init()).unwrap();
    let config = format!("default_cwd \"{}\"", non_repo.path().display());
    let mut session = TestRunner::new(Size {
        cols: 140,
        rows: 44,
    })
    .with_config(&config)
    .start();
    let pty = session.expect_pty_spawn();
    pty.output(b"SOURCE-READY");
    session.wait_until("source ready", |g| g.contains("SOURCE-READY"));
    session.send_stdin(&[keys::TMUX_PREFIX, b'o']);
    session.wait_until("navigator", |g| g.contains("Sessions ("));
    session.send_stdin(b"\x1bg");
    let shown = session.wait_until("Git worktree controls", |g| {
        g.contains("new worktree branch")
    });
    assert!(
        shown.contains("no worktree") && shown.contains("Git repository"),
        "{}",
        shown.text
    );
    session.send_stdin(&keys::F1);
    session.wait_until(
        "empty worktree help describes the available controls",
        |g| {
            g.contains("Git worktree keys")
                && g.contains("<n>")
                && g.contains("new worktree branch")
        },
    );
    session.send_stdin(&keys::ESC_KEY);
    session.wait_until("help closes without dismissing worktrees", |g| {
        g.contains("This session has no worktree") && !g.contains("Git worktree keys")
    });
    session.send_stdin(&keys::ENTER);
    session.wait_until("unsupported open explains how to proceed", |g| {
        g.contains("Error: This session has no worktree") && g.contains("press n")
    });
    session.send_stdin(b"n");
    session.wait_until("branch prompt", |g| g.contains("New worktree branch"));
    // The navigator uses the recorded session folder, while this test
    // process's shared working directory can contain another test's Git repo.
    SessionIndex::open_default()
        .unwrap()
        .write_context(
            session.session_name(),
            &SessionContext {
                folder: Some(non_repo.path().to_owned()),
                ..Default::default()
            },
            0,
        )
        .unwrap();
    session.send_stdin(b"feature\r");
    session.wait_until("actionable non-repository creation error", |g| {
        g.contains("Error: This session is not in a Git repository")
    });
    session.send_stdin(&keys::ESC);
    session.send_stdin(&keys::ESC);
    session.quit();
}

#[test]
fn direct_worktree_shortcut_keeps_the_ordinary_session_manager() {
    let mut session = TestRunner::new(Size {
        cols: 140,
        rows: 44,
    })
    .start();
    let pty = session.expect_pty_spawn();
    pty.output(b"SOURCE-READY");
    session.wait_until("source ready", |g| g.contains("SOURCE-READY"));
    session.send_stdin(&[keys::TMUX_PREFIX, b'o']);
    session.wait_until("ordinary session manager opens", |g| {
        g.contains("Sessions (")
    });
    session.send_stdin(&[keys::TMUX_PREFIX, keys::ctrl('g')[0]]);
    session.wait_until(
        "dedicated worktree view opens from the stock shortcut",
        |g| g.contains("Git worktrees") && g.contains("no worktree"),
    );
    session.send_stdin(&keys::ESC_KEY);
    session.wait_until("Esc returns to the ordinary session manager", |g| {
        g.contains("Sessions (") && !g.contains("new worktree branch")
    });
    session.send_stdin(&keys::alt('g'));
    session.wait_until("existing Alt+g reaches worktrees from the manager", |g| {
        g.contains("Git worktrees") && g.contains("no worktree")
    });
    session.send_stdin(&keys::ESC_KEY);
    session.wait_until(
        "Esc goes back to Sessions from the manager's worktree view",
        |g| g.contains("Sessions (") && !g.contains("new worktree branch"),
    );
    session.quit();
}

#[test]
fn worktree_help_uses_an_available_help_key() {
    let mut session = TestRunner::new(Size {
        cols: 140,
        rows: 44,
    })
    .with_config(r#"keybinds { normal { bind "F1" { NewTab; }; }; }"#)
    .start();
    let pty = session.expect_pty_spawn();
    pty.output(b"SOURCE-READY");
    session.wait_until("source ready", |g| g.contains("SOURCE-READY"));
    session.send_stdin(&[keys::TMUX_PREFIX, keys::ctrl('g')[0]]);
    session.wait_until("worktree list shows the available help key", |g| {
        g.contains("<F2> all keys") && !g.contains("<F1> all keys")
    });
    session.send_stdin(b"\x1bOQ");
    session.wait_until("F2 opens the worktree help", |g| {
        g.contains("Git worktree keys")
    });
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
fn sidebar_text(grid: &tessera_integration_tests::GridSnapshot, width: usize) -> String {
    grid.lines()
        .iter()
        .map(|line| line.chars().take(width).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn managed_session_started_by_name_defaults_to_its_checkout() {
    use tessera_utils::{
        input::command::TerminalAction, session_index::SessionIndex, worktrees::WorktreeStore,
    };
    let root = tessera_integration_tests::test_env::init();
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
    .with_layout(tessera_integration_tests::LayoutInfo::Stringified(layout))
    .start();
    let pane_cwd = |pane: tessera_integration_tests::FakePtyHandle| match pane.terminal_action() {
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
    use tessera_utils::{input::actions::Action, worktrees::WorktreeStore};
    let root = tessera_integration_tests::test_env::init();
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
    let layout = r#"layout { tab name="source" { pane split_direction="vertical" { pane size=46 borderless=true { plugin location="tessera:bars" { role "sidebar"; contextual_help true; }; }; pane name="source-shell" focus=true; }; }; }"#;
    tessera_utils::input::layout::Layout::from_kdl(layout, None, None, None).unwrap();
    let size = Size {
        cols: 160,
        rows: 44,
    };
    let mut session=TestRunner::new(size).with_session_name("project")
        .with_config("default_layout \"sidebar\"\ndisable_session_metadata false\nsession_serialization true")
        .with_layout(tessera_integration_tests::LayoutInfo::Stringified(layout.into())).start();
    let source_pty = session.expect_pty_spawn();
    source_pty.output(b"SOURCE-GIT-READY");
    session.wait_until("Git source session", |g| g.contains("SOURCE-GIT-READY"));
    let parent_id = session.session_id();
    let parent = session.attach_client(size);
    parent.wait_until("parent observer", |g| g.contains("SOURCE-GIT-READY"));
    session.send_stdin(&[keys::TMUX_PREFIX]);
    let help_range = regex::Regex::new(r"(\d+)-(\d+)/(\d+)").unwrap();
    let mut popup = session.wait_until("stock Tmux help opens", |g| {
        g.contains("┌ TMUX") && help_range.is_match(&g.text)
    });
    while !popup
        .lines()
        .iter()
        .any(|line| line.contains("Ctrl g") && line.contains("Open Git worktrees"))
    {
        let range = help_range.captures(&popup.text).unwrap();
        assert_ne!(
            &range[2], &range[3],
            "stock help must list the worktree shortcut"
        );
        let displayed = range[0].to_owned();
        session.send_stdin(b"\x1b[6;3~");
        popup = session.wait_until("stock help advances to the next page", |g| {
            help_range
                .find(&g.text)
                .is_some_and(|next| next.as_str() != displayed)
        });
    }
    session.send_stdin(&keys::ctrl('g'));
    session.wait_until("stock shortcut opens the worktree list", |g| {
        g.contains("Git worktrees") && g.contains("no worktree")
    });
    session.send_stdin(&keys::ESC_KEY);
    session.wait_until("Esc closes the directly launched view", |g| {
        g.contains("SOURCE-GIT-READY")
            && !g.contains("Git worktrees")
            && !g.contains("Session Manager")
    });
    session.send_stdin(&[keys::TMUX_PREFIX, keys::ctrl('g')[0]]);
    session.wait_until("stock shortcut reopens the dedicated worktree view", |g| {
        g.contains("Git worktrees") && g.contains("no worktree")
    });
    session.send_stdin(b"n");
    session.wait_until("branch entry", |g| g.contains("New worktree branch"));
    session.send_stdin(b"featurex\x7f");
    session.send_stdin(&keys::F1);
    session.wait_until("branch help displays the create and cancel keys", |g| {
        g.contains("Git worktree keys")
            && g.contains("<Enter>")
            && g.contains("create worktree")
            && g.contains("<Esc>")
            && g.contains("cancel branch entry")
    });
    // Closing help with the create key leaves the branch prompt and does not create anything.
    session.send_stdin(&keys::ENTER);
    session.wait_until("branch entry resumes with the same text", |g| {
        g.contains("New worktree branch: feature_") && !g.contains("Git worktree keys")
    });
    assert!(WorktreeStore::open_default()
        .unwrap()
        .list()
        .unwrap()
        .is_empty());
    session.send_stdin(&keys::ENTER);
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
        child_pty.env_var("TESSERA_SESSION_ID").as_deref(),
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
    parent.wait_until(
        "owned worktree appears with stop and removal guidance",
        |g| {
            g.contains(&record.branch)
                && g.contains("Open Sessions from the parent or another related session")
                && g.contains("press Delete, then y to stop it")
                && g.contains("removes the stopped worktree from disk")
        },
    );
    parent.send_stdin(&keys::F1);
    parent.wait_until(
        "worktree list help shows open, navigation and removal",
        |g| {
            g.contains("Git worktree keys")
                && g.contains("<Up>")
                && g.contains("<Down>")
                && g.contains("<Enter>")
                && g.contains("open selected worktree")
                && g.contains("<Delete>")
                && g.contains("request removal")
        },
    );
    parent.send_stdin(&keys::ESC_KEY);
    parent.wait_until("worktree list resumes after help", |g| {
        g.contains(&record.branch) && !g.contains("Git worktree keys")
    });
    parent.send_stdin(&keys::DELETE);
    parent.wait_until("deliberate removal confirmation", |g| {
        g.contains("owned branch, checkout and session data?")
    });
    parent.send_stdin(&keys::F1);
    parent.wait_until("removal help lists confirm and cancellation keys", |g| {
        g.contains("Git worktree keys")
            && g.contains("<y>")
            && g.contains("remove worktree")
            && g.contains("<n>")
            && g.contains("cancel removal")
    });
    parent.send_stdin(b"y");
    parent.wait_until("leaving removal help keeps the confirmation active", |g| {
        g.contains("session data?") && !g.contains("Git worktree keys")
    });
    assert!(record.path.exists());
    parent.send_stdin(b"n");
    parent.wait_until("cancellation retains worktree", |g| {
        g.contains("new worktree branch") && !g.contains("session data?")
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
    assert!(!tessera_utils::consts::session_info_folder_for_session(&record.session_id).exists());
    assert!(!tessera_utils::consts::session_id_socket_path(&record.session_id).exists());
    assert!(!tessera_utils::session_index::SessionIndex::open_default()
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
    use tessera_utils::worktrees::WorktreeStore;
    let source = tessera_integration_tests::test_env::init().join("cwd");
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
    assert!(!tessera_utils::consts::session_id_socket_path(&record.session_id).exists());
    assert!(!tessera_utils::consts::session_layout_cache_file_name(&record.session_id).exists());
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
    use tessera_utils::worktrees::WorktreeStore;
    let root = tessera_integration_tests::test_env::init();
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
    use tessera_utils::worktrees::WorktreeStore;
    let root = tessera_integration_tests::test_env::init();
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
    session.wait_until("worktrees", |g| g.contains("new worktree branch"));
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
    parent.send_stdin(&keys::F1);
    parent.wait_until("ready worktree help shows Enter", |g| {
        g.contains("Git worktree keys")
            && g.contains("<Enter>")
            && g.contains("open selected worktree")
    });
    parent.send_stdin(&keys::ESC_KEY);
    parent.wait_until("ready worktree returns after help", |g| {
        g.contains(&record.branch) && !g.contains("Git worktree keys")
    });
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
    use tessera_utils::worktrees::WorktreeStore;
    const RENAMED_SESSION: &str = "moved-wt";
    let root = tessera_integration_tests::test_env::init();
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
    session.wait_until("worktrees", |g| g.contains("new worktree branch"));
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
        .send_action(tessera_utils::input::actions::Action::RenameSession {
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
    match tessera_client::managed_worktree_connection(&create, &Default::default()).unwrap() {
        tessera_client::ClientInfo::Attach(name, _) => assert_eq!(name, RENAMED_SESSION),
        other => panic!("ready renamed target must attach by its original ID: {other:?}"),
    }
    assert_eq!(
        tessera_client::managed_worktree_endpoint(&record.session_id).unwrap(),
        tessera_utils::consts::session_id_socket_path(&record.session_id)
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
    let index = tessera_utils::session_index::SessionIndex::open_default().unwrap();
    store
        .remove_with(&record.session_id, |record| {
            let _ = std::fs::remove_dir_all(
                tessera_utils::consts::session_info_folder_for_session(&record.session_id),
            );
            index
                .delete_registered_id(&record.session_id)
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .unwrap();
    let result = tessera_client::managed_worktree_connection(&intent, &Default::default());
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
        tessera_client::managed_worktree_connection(&intent, &Default::default()).is_err(),
        "a reused display name cannot override managed intent"
    );
    foreign.quit();
    let cleanup = session.attach_client_by_name("handoff-parent", size);
    cleanup.wait_until("parent alive", |g| g.contains("HANDOFF-SOURCE"));
    cleanup.quit();
}
