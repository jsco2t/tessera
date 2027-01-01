#![cfg(unix)]
use tessera_integration_tests::{keys, Size, TestClient, TestRunner};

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

#[test]
fn worktree_popup_help_reflects_nested_key_passthrough() {
    use tessera_integration_tests::{CliCaller, NestedHarness};
    use tessera_utils::{cli::CliAction, data::PipePopupPlacement};

    let mut nested = NestedHarness::start_with_host_config(
        Size {
            cols: 140,
            rows: 44,
        },
        r#"
nested_session_handling "descend"
keybinds { normal { bind "F1" { NewTab; }; }; }
"#,
    );
    nested.wait_for_guest_to_announce();
    nested.wait_for_host_to_descend_into_guest();
    nested.guest.wait_for_app_load();

    let _pipe = nested.host.run_cli_pipe(
        CliAction::Pipe {
            name: Some("show-worktrees".to_owned()),
            payload: None,
            args: None,
            plugin: Some("tessera:session-manager".to_owned()),
            plugin_configuration: Some("initial_view=worktrees".parse().unwrap()),
            force_launch_plugin: true,
            skip_plugin_cache: false,
            floating_plugin: None,
            in_place_plugin: None,
            plugin_cwd: None,
            plugin_title: None,
            popup: Some(PipePopupPlacement::Center),
            popup_no_focus: false,
            popup_capture_all_keys: false,
            popup_outside_click: None,
        },
        CliCaller::from_pane(nested.host_pane.terminal_id()),
    );
    nested
        .host
        .wait_until("popup advertises F1 during passthrough", |g| {
            g.contains("Git worktrees") && g.contains("<F1> all keys")
        });
    nested.host.send_stdin(&keys::F1);
    nested.host.wait_until("F1 opens the worktree help", |g| {
        g.contains("Git worktree keys")
    });
    nested.host.send_stdin(&keys::F1);
    nested
        .host
        .wait_until("F1 returns to the worktree list", |g| {
            g.contains("<F1> all keys")
        });
    nested.guest.quit();
    nested
        .host
        .wait_until("popup restores F2 after passthrough ends", |g| {
            g.contains("Git worktrees") && g.contains("<F2> all keys")
        });
    nested.host.send_stdin(b"\x1bOQ");
    nested.host.wait_until("F2 opens the worktree help", |g| {
        g.contains("Git worktree keys")
    });
    nested.host.quit();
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
fn sidebar_creates_a_worktree_session_with_the_hosting_session_as_parent() {
    sidebar_creates_worktree_in(None);
}

#[test]
fn slow_worktree_checkout_leaves_sidebar_responsive_for_another_client() {
    slow_checkout_keeps_peer_responsive(false);
}

#[test]
fn slow_checkout_from_session_manager_keeps_peer_responsive() {
    slow_checkout_keeps_peer_responsive(true);
}

fn slow_checkout_keeps_peer_responsive(from_session_manager: bool) {
    use std::{os::unix::fs::PermissionsExt, time::Duration};
    use tessera_utils::{data::Direction, input::actions::Action};

    let root = tessera_integration_tests::test_env::init();
    let source = root.join("slow-checkout-source");
    init_source_repository(&source);
    let started = root.join("checkout-hook-started");
    let release = root.join("checkout-hook-release");
    let hook = source.join(".git/hooks/post-checkout");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\ntouch '{}'\nfor i in $(seq 1 300); do\n  test -e '{}' && exit 0\n  sleep 0.1\ndone\nexit 1\n",
            started.display(),
            release.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();

    let size = Size {
        cols: 120,
        rows: 44,
    };
    let mut session = TestRunner::new(size)
        .with_config(&format!(
            "default_layout \"sidebar\"\ndefault_cwd \"{}\"",
            source.display()
        ))
        .start();
    session.expect_pty_spawn().output(b"READY FOR CHECKOUT");
    session.wait_until("sidebar is ready", |grid| {
        grid.contains("Status:") && grid.contains("READY FOR CHECKOUT")
    });
    let peer = session.attach_client(size);
    peer.wait_until("peer can see the expanded sidebar", |grid| {
        grid.contains("Status:")
    });
    peer.send_action(Action::MoveFocus {
        direction: Direction::Left,
    });
    peer.wait_until("peer focuses the sidebar", |grid| grid.cursor.is_none());

    if from_session_manager {
        use tessera_utils::session_index::{SessionContext, SessionIndex};
        SessionIndex::open_default()
            .unwrap()
            .write_context(
                session.session_name(),
                &SessionContext {
                    folder: Some(source),
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        session.send_stdin(&[keys::TMUX_PREFIX, keys::ctrl('g')[0]]);
        session.wait_until("worktree controls are open", |grid| {
            grid.contains("new worktree branch")
        });
        session.send_stdin(b"n");
        session.wait_until("manager asks for a branch suffix", |grid| {
            grid.contains("New worktree branch")
        });
        session.send_stdin(b"slow-branch\r");
    } else {
        submit_sidebar_worktree_branch(session.main_client(), "slow-branch");
    }
    tessera_integration_tests::wait_for("Git reaches the checkout hook", || {
        let grid = session.snapshot();
        assert!(!grid.contains("Error:"), "{}", grid.text);
        started.exists()
    });
    if from_session_manager {
        peer.send_action(Action::KeybindPipe {
            name: Some("sidebar_toggle".into()),
            payload: None,
            args: None,
            plugin: Some("tessera:bars".into()),
            configuration: None,
            launch_new: false,
            skip_cache: false,
            floating: None,
            in_place: None,
            cwd: None,
            pane_title: None,
            plugin_id: None,
        });
    } else {
        peer.send_stdin(&keys::SHIFT_TAB);
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut collapsed = false;
    while std::time::Instant::now() < deadline {
        if peer.snapshot().contains("[N]│") {
            collapsed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    // Always release Git before asserting, including on the failing path.
    std::fs::write(release, "").unwrap();
    assert!(
        collapsed,
        "the peer could not collapse the sidebar during checkout\n{}\nRequester:\n{}",
        peer.snapshot().text,
        session.snapshot().text,
    );
    tessera_integration_tests::wait_for("only the requester switches", || {
        session.main_client().has_exited()
    });
    assert!(!peer.has_exited());
    let switch = session.follow_switch();
    assert!(switch.managed_worktree_id.is_some());
    session.expect_pty_spawn();
    session.wait_for_app_load();
    session.quit();
}

#[test]
fn source_session_shutdown_waits_for_a_running_checkout() {
    use std::time::Duration;
    use tessera_utils::{input::actions::Action, worktrees::WorktreeStore};

    let (mut session, started, release) = paused_sidebar_checkout();
    tessera_integration_tests::wait_for("Git reaches its checkout hook", || started.exists());
    let queued = session.attach_client(Size {
        cols: 120,
        rows: 25,
    });
    queued.wait_until("second client attaches", |grid| grid.contains("Status:"));
    submit_sidebar_worktree_branch(&queued, "must-not-start-after-shutdown");
    wait_for_accepted_sidebar_checkout(&queued);
    let socket = session.socket_path();
    session.main_client().send_action(Action::Quit);
    tessera_integration_tests::wait_for("quitting client receives its exit", || {
        session.main_client().has_exited()
    });

    // Give the source server time to reach teardown, with Git still paused.
    let until = std::time::Instant::now() + Duration::from_millis(350);
    while socket.exists() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    let shutdown_waited = socket.exists();
    std::fs::write(&release, "").unwrap();
    session.quit();
    assert!(
        shutdown_waited,
        "the source server drained before Git finished"
    );
    assert!(
        !socket.exists(),
        "the source server did not finish draining"
    );
    let store = WorktreeStore::open_default().unwrap();
    let records = store.list().unwrap();
    assert_eq!(
        records.len(),
        1,
        "a queued checkout started during shutdown"
    );
    assert_eq!(
        records[0].state,
        tessera_utils::worktrees::WorktreeState::Ready
    );
    store.remove(&records[0].session_id).unwrap();
    queued.wait_for_client_to_exit();
}

#[test]
fn source_session_shutdown_cancels_a_checkout_whose_hook_will_not_exit() {
    use tessera_utils::{input::actions::Action, worktrees::WorktreeStore};

    let (mut session, started, release) = paused_sidebar_checkout();
    tessera_integration_tests::wait_for("Git reaches its checkout hook", || started.exists());
    let socket = session.socket_path();
    session.main_client().send_action(Action::Quit);
    session.quit();
    assert!(
        !socket.exists(),
        "shutdown did not drain the checkout worker"
    );

    let store = WorktreeStore::open_default().unwrap();
    let records = store.list().unwrap();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    // Release the hook if an implementation left it behind. It must not be
    // able to produce any new effects once source-session shutdown returns.
    std::fs::write(&release, "").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(250));
    assert!(!release.with_extension("finished").exists());
    assert!(store.ready_for_open(&record.session_id).is_err());
    assert!(store.remove(&record.session_id).is_err());
}

#[test]
fn queued_checkout_keeps_its_directory_after_the_client_detaches_and_config_changes() {
    use tessera_utils::worktrees::WorktreeStore;

    let (mut session, started, release) = paused_sidebar_checkout();
    tessera_integration_tests::wait_for("first checkout reaches its hook", || started.exists());
    let size = Size {
        cols: 120,
        rows: 25,
    };
    let queued = session.attach_client(size);
    let observer = session.attach_client(size);
    queued.wait_until("requesting client attaches", |grid| {
        grid.contains("Status:")
    });
    observer.wait_until("observer attaches", |grid| grid.contains("Status:"));
    submit_sidebar_worktree_branch(&queued, "keep-accepted-directory");
    wait_for_accepted_sidebar_checkout(&queued);
    queued.detach();

    let store = WorktreeStore::open_default().unwrap();
    assert_eq!(
        store.list().unwrap().len(),
        1,
        "queued work started during another checkout"
    );
    let config_path = session.config_file_path().unwrap();
    let original = std::fs::read_to_string(&config_path).unwrap();
    let updated = original.replace("before-queued-reload", "after-queued-reload");
    assert_ne!(updated, original);
    let update_count = || {
        observer
            .received_server_messages()
            .iter()
            .filter(|message| message.as_str() == "ConfigFileUpdated")
            .count()
    };
    let updates_before = update_count();
    let replacement = config_path.with_extension("replacement.kdl");
    std::fs::write(&replacement, updated).unwrap();
    std::fs::rename(replacement, config_path).unwrap();
    tessera_integration_tests::wait_for("observer receives the new configuration", || {
        update_count() > updates_before
    });

    std::fs::write(release, "").unwrap();
    tessera_integration_tests::wait_for("both accepted checkouts become ready", || {
        store
            .list()
            .is_ok_and(|records| records.len() == 2 && records.iter().all(|w| w.state.is_ready()))
    });
    let records = store.list().unwrap();
    let record = records
        .iter()
        .find(|record| record.branch.ends_with("/keep-accepted-directory"))
        .unwrap();
    assert_eq!(
        record.path.parent().unwrap().file_name().unwrap(),
        "before-queued-reload"
    );
    assert!(
        !observer.has_exited(),
        "the checkout switched another client"
    );
    let first = session
        .join_main_client()
        .expect("the first requester switches");
    assert_ne!(
        first.managed_worktree_id.as_deref(),
        Some(record.session_id.as_str())
    );
    session.kill_session();
    for record in records {
        store.remove(&record.session_id).unwrap();
    }
    observer.wait_for_client_to_exit();
}

#[test]
fn queued_manager_checkout_keeps_the_recorded_source_folder_at_acceptance() {
    use tessera_utils::{
        data::{Direction, InputMode},
        input::actions::Action,
        session_index::{SessionContext, SessionIndex},
        worktrees::WorktreeStore,
    };

    let (mut session, started, release) = paused_sidebar_checkout();
    tessera_integration_tests::wait_for("first checkout reaches its hook", || started.exists());
    let root = tessera_integration_tests::test_env::init();
    let original = root.join("queued-manager-original-source");
    let replacement = root.join("queued-manager-replacement-source");
    init_source_repository(&original);
    init_source_repository(&replacement);
    let index = SessionIndex::open_default().unwrap();
    let record_folder = |folder: &std::path::Path| {
        index
            .write_context(
                session.session_name(),
                &SessionContext {
                    folder: Some(folder.to_owned()),
                    ..Default::default()
                },
                0,
            )
            .unwrap();
    };

    let manager = session.attach_client(Size {
        cols: 140,
        rows: 44,
    });
    manager.wait_until("requesting client attaches", |grid| {
        grid.contains("Status:")
    });
    manager.send_action(Action::SwitchToMode {
        input_mode: InputMode::Normal,
    });
    manager.send_action(Action::MoveFocus {
        direction: Direction::Right,
    });
    manager.send_stdin(&[keys::TMUX_PREFIX, keys::ctrl('g')[0]]);
    manager.wait_until("Git worktree controls appear", |grid| {
        grid.contains("new worktree branch")
    });
    manager.send_stdin(b"n");
    manager.wait_until("branch prompt opens", |grid| {
        grid.contains("New worktree branch")
    });
    record_folder(&original);
    manager.send_stdin(b"keep-accepted-source\r");
    manager.wait_until("Session Manager shows the accepted checkout", |grid| {
        grid.contains("Creating worktree…")
    });
    record_folder(&replacement);
    manager.detach();

    let store = WorktreeStore::open_default().unwrap();
    std::fs::write(release, "").unwrap();
    let mut queued = None;
    tessera_integration_tests::wait_for("queued checkout becomes ready", || {
        queued = store.list().unwrap().into_iter().find(|record| {
            record.state.is_ready() && record.branch.ends_with("/keep-accepted-source")
        });
        queued.is_some()
    });
    assert_eq!(
        queued.unwrap().common_dir,
        original.join(".git").canonicalize().unwrap()
    );
    session
        .join_main_client()
        .expect("the first requester switches");
    session.kill_session();
    for record in store.list().unwrap() {
        store.remove(&record.session_id).unwrap();
    }
}

fn wait_for_accepted_sidebar_checkout(client: &TestClient) {
    use tessera_utils::{data::InputMode, input::actions::Action};

    client.wait_until("the branch prompt closes", |grid| {
        !grid.contains("Git branch suffix")
    });
    client.send_action(Action::SwitchToMode {
        input_mode: InputMode::Normal,
    });
    client.wait_until("the sidebar leaves TMUX help", |grid| {
        grid.contains("NORMAL") && !grid.contains("Sidebar shortcuts")
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        client.send_stdin(&keys::ctrl('g'));
        let status = client.wait_until("the sidebar reports checkout progress", |grid| {
            grid.contains("A Git worktree checkout is in progress.")
                || grid.contains("Waiting for the session")
        });
        if status.contains("A Git worktree checkout is in progress.") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the checkout was not accepted"
        );
        // Notices are modeless. Leave focus on the sidebar while its next
        // client timer observes the acceptance update.
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

fn paused_sidebar_checkout() -> (
    tessera_integration_tests::TestSession,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    use std::os::unix::fs::PermissionsExt;

    let root = tessera_integration_tests::test_env::init();
    let source = root.join("shutdown-checkout-source");
    init_source_repository(&source);
    let started = root.join("checkout-hook-started");
    let release = root.join("checkout-hook-release");
    let finished = release.with_extension("finished");
    let hook = source.join(".git/hooks/post-checkout");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\ntouch '{}'\nfor i in $(seq 1 300); do\n  if test -e '{}'; then\n    touch '{}'\n    exit 0\n  fi\n  sleep 0.05\ndone\nexit 1\n",
            started.display(),
            release.display(),
            finished.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();
    let session = TestRunner::new(Size {
        cols: 120,
        rows: 25,
    })
    .with_config(&format!(
        "default_layout \"sidebar\"\ndefault_cwd \"{}\"\nworktree_dir \"before-queued-reload\"",
        source.display()
    ))
    .start();
    session.expect_pty_spawn().output(b"READY FOR CHECKOUT");
    session.wait_until("sidebar is ready", |grid| {
        grid.contains("Status:") && grid.contains("READY FOR CHECKOUT")
    });
    submit_sidebar_worktree_branch(session.main_client(), "shutdown-branch");
    (session, started, release)
}

#[test]
fn sidebar_creates_worktree_in_an_environment_variable_path() {
    let root = tessera_integration_tests::test_env::init();
    sidebar_creates_worktree_in(Some((
        "$HOME/env-worktrees",
        &root.join("home/env-worktrees"),
    )));
}

#[test]
fn sidebar_creates_worktree_in_a_home_relative_path() {
    let root = tessera_integration_tests::test_env::init();
    sidebar_creates_worktree_in(Some((
        "~/tilde-worktrees",
        &root.join("home/tilde-worktrees"),
    )));
}

fn init_source_repository(path: &std::path::Path) {
    tessera_utils::consts::prepare_private_dir(path).unwrap();
    git(path, &["init", "-q"]);
    git(
        path,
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
}

fn sidebar_creates_worktree_in(checkout_parent: Option<(&str, &std::path::Path)>) {
    use tessera_utils::{input::command::TerminalAction, worktrees::WorktreeStore};
    let root = tessera_integration_tests::test_env::init();
    let source = root.join("hosting-project");
    init_source_repository(&source);
    let mut config = format!(
        "default_layout \"sidebar\"\ndefault_shell \"sh\"\ndefault_cwd \"{}\"\nsession_indicator false",
        source.display()
    );
    if let Some((expression, _)) = checkout_parent {
        config.push_str(&format!("\nworktree_dir \"{expression}\""));
    }
    let mut session = TestRunner::new(Size {
        cols: 120,
        rows: 25,
    })
    .with_session_name("project")
    .with_config(&config)
    .start();
    let source_pty = session.expect_pty_spawn();
    source_pty.output(b"SIDEBAR GIT SOURCE");
    session.wait_until("sidebar and Git source are ready", |g| {
        g.contains("Status:") && g.contains("SIDEBAR GIT SOURCE")
    });
    let parent_id = session.session_id();
    submit_sidebar_worktree_branch(session.main_client(), "sidebar-branch");
    session.wait_until("sidebar connects to managed worktree", |_| {
        session.main_client().has_exited()
    });
    let switch = session.follow_switch();
    let store = WorktreeStore::open_default().unwrap();
    let record = store
        .list()
        .unwrap()
        .into_iter()
        .find(|record| Some(&record.session_id) == switch.managed_worktree_id.as_ref())
        .expect("managed worktree registration");
    assert_eq!(record.parent_id, parent_id);
    assert_eq!(record.parent_name, "project");
    assert_eq!(
        record.common_dir,
        source.join(".git").canonicalize().unwrap()
    );
    assert_eq!(
        switch.managed_worktree_id.as_deref(),
        Some(record.session_id.as_str())
    );
    let expected_parent = match checkout_parent {
        Some((_, directory)) => directory.to_path_buf(),
        None => {
            let socket_dir = root.join("sock");
            let index = tessera_utils::session_index::index_file_name(&socket_dir, true);
            tessera_utils::home::xdg_data_dir()
                .join("worktrees")
                .join(std::path::Path::new(&index).file_stem().unwrap())
        },
    };
    assert_eq!(
        record.path,
        expected_parent
            .canonicalize()
            .unwrap()
            .join(&record.session_id)
    );
    assert_eq!(switch.cwd.as_deref(), Some(record.path.as_path()));
    let worktree = session.expect_pty_spawn();
    let Some(TerminalAction::RunCommand(shell)) = worktree.terminal_action() else {
        panic!("expected a shell in the worktree checkout");
    };
    assert_eq!(shell.cwd.as_deref(), Some(record.path.as_path()));
    assert_eq!(
        worktree.env_var("TESSERA_SESSION_ID").as_deref(),
        Some(record.session_id.as_str())
    );
    assert_eq!(
        record.branch,
        format!("tessera/{}/sidebar-branch", record.session_id),
    );
    assert_eq!(
        git(&record.path, &["branch", "--show-current"]),
        record.branch
    );
    session.wait_for_app_load();
    session.quit();
}

fn submit_sidebar_worktree_branch(client: &TestClient, branch: &str) {
    use tessera_utils::{data::Direction, input::actions::Action};

    client.send_action(Action::MoveFocus {
        direction: Direction::Left,
    });
    client.wait_until("sidebar has keyboard focus", |g| g.cursor.is_none());
    client.send_stdin(&[keys::TMUX_PREFIX, keys::ctrl('g')[0]]);
    client.wait_until("sidebar opens a branch name prompt", |g| {
        g.contains("Git branch suffix")
    });
    client.send_stdin(branch.as_bytes());
    client.wait_until("branch text reaches the focused prompt", |g| {
        g.contains(branch)
    });
    client.send_stdin(&keys::ENTER);
}

#[test]
fn changing_worktree_dir_places_new_worktrees_and_retains_earlier_custody() {
    use tessera_utils::worktrees::WorktreeStore;
    let root = tessera_integration_tests::test_env::init();
    let source = root.join("live-config-source");
    init_source_repository(&source);
    let source = source.canonicalize().unwrap();
    let size = Size {
        cols: 120,
        rows: 25,
    };
    let mut session = TestRunner::new(size)
        .with_config(&format!(
            "default_layout \"sidebar\"\ndefault_cwd \"{}\"\nworktree_dir \"original-worktrees\"",
            source.display()
        ))
        .start();
    session.expect_pty_spawn().output(b"LIVE WORKTREE SOURCE");
    session.wait_until("parent session starts", |g| {
        g.contains("LIVE WORKTREE SOURCE")
    });
    let first_client = session.attach_client(size);
    first_client.wait_until("first client attaches", |g| {
        g.contains("LIVE WORKTREE SOURCE")
    });
    let second_client = session.attach_client(size);
    second_client.wait_until("second client sees the original configuration", |g| {
        g.contains("LIVE WORKTREE SOURCE")
    });

    submit_sidebar_worktree_branch(&first_client, "before-reload");
    let first_switch = first_client.expect_session_switch();
    let first_id = first_switch.managed_worktree_id.unwrap();
    assert_eq!(
        first_switch.cwd.unwrap(),
        source.join("original-worktrees").join(&first_id)
    );

    let config_path = session.config_file_path().unwrap();
    let existing = std::fs::read_to_string(&config_path).unwrap();
    let updated = existing.replace(
        "worktree_dir \"original-worktrees\"",
        "worktree_dir \"new-worktrees\"",
    );
    assert_ne!(existing, updated);
    let config_updates = || {
        second_client
            .received_server_messages()
            .iter()
            .filter(|message| message.as_str() == "ConfigFileUpdated")
            .count()
    };
    let updates_before = config_updates();
    let replacement = config_path.with_extension("replacement.kdl");
    std::fs::write(&replacement, updated).unwrap();
    std::fs::rename(replacement, config_path).unwrap();
    tessera_integration_tests::wait_for("the server confirms the live config change", || {
        config_updates() > updates_before
    });
    submit_sidebar_worktree_branch(&second_client, "after-reload");
    let second_switch = second_client.expect_session_switch();
    let second_id = second_switch.managed_worktree_id.unwrap();
    assert_eq!(
        second_switch.cwd.unwrap(),
        source.join("new-worktrees").join(&second_id)
    );

    let store = WorktreeStore::open_default().unwrap();
    let earlier = store.ready_for_open(&first_id).unwrap();
    let later = store.ready_for_open(&second_id).unwrap();
    assert_eq!(earlier.parent_id, session.session_id());
    assert_eq!(later.parent_id, earlier.parent_id);
    store.remove(&first_id).unwrap();
    assert!(!earlier.path.exists());
    assert!(later.path.join(".git").is_file());
    assert_eq!(store.list().unwrap(), [later]);
    session.quit();
}

#[test]
fn session_manager_worktree_uses_its_launch_checkout_when_source_has_no_indexed_folder() {
    use std::os::unix::fs::PermissionsExt;
    use tessera_utils::{
        input::{actions::Action, layout::RunPluginOrAlias},
        worktrees::WorktreeStore,
    };
    let root = tessera_integration_tests::test_env::init();
    let checkout = root.join("manager-launch-checkout");
    let checkout_parent = root.join("literal worktrees");
    std::fs::create_dir(&checkout_parent).unwrap();
    std::fs::set_permissions(&checkout_parent, std::fs::Permissions::from_mode(0o750)).unwrap();
    init_source_repository(&checkout);
    let mut session = TestRunner::new(Size {
        cols: 140,
        rows: 44,
    })
    .with_session_name("project")
    .with_config(&format!("worktree_dir \"{}\"", checkout_parent.display()))
    .start();
    session.expect_pty_spawn().output(b"HOST OUTSIDE CHECKOUT");
    session.wait_until("original session started", |g| {
        g.contains("HOST OUTSIDE CHECKOUT")
    });
    let parent_id = session.session_id();
    let plugin = RunPluginOrAlias::from_url(
        "tessera:session-manager",
        &Some(std::collections::BTreeMap::from([(
            "initial_view".into(),
            "worktrees".into(),
        )])),
        None,
        None,
    )
    .unwrap();
    session.main_client().send_action(Action::LaunchPlugin {
        plugin,
        should_float: true,
        should_open_in_place: false,
        close_replaced_pane: false,
        skip_cache: false,
        cwd: Some(checkout.clone()),
        no_focus: false,
        tab_id: None,
    });
    session.wait_until("manager starts in the worktrees view", |g| {
        g.contains("Git worktrees")
    });
    session.send_stdin(b"n");
    session.wait_until("manager asks for a branch suffix", |g| {
        g.contains("New worktree branch")
    });
    session.send_stdin(b"manager-cwd");
    session.send_stdin(&keys::ENTER);
    tessera_integration_tests::wait_for("manager chooses a checkout", || {
        session.main_client().has_exited() || session.snapshot().contains("not in a Git repository")
    });
    assert!(
        session.main_client().has_exited(),
        "the manager must still create from its launch checkout"
    );
    session.follow_switch();
    let record = WorktreeStore::open_default()
        .unwrap()
        .list()
        .unwrap()
        .remove(0);
    assert_eq!(record.parent_id, parent_id);
    assert_eq!(
        record.path,
        checkout_parent
            .canonicalize()
            .unwrap()
            .join(&record.session_id)
    );
    assert_eq!(
        checkout_parent.metadata().unwrap().permissions().mode() & 0o777,
        0o750
    );
    assert_eq!(
        record.path.metadata().unwrap().permissions().mode() & 0o077,
        0,
        "checkouts under a shared parent must remain private"
    );
    assert_eq!(
        record.common_dir,
        checkout.join(".git").canonicalize().unwrap()
    );
    assert!(record.branch.ends_with("/manager-cwd"));
    session.quit();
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
        g.contains("New worktree branch")
            && g.contains("feature_")
            && !g.contains("Git worktree keys")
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
    session.wait_until("child navigator shows the worktree shortcut", |g| {
        g.contains("<Ctrl g> Git worktrees")
    });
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
    parent.wait_until("parent navigator shows the worktree shortcut", |g| {
        g.contains("<Ctrl g> Git worktrees")
    });
    parent.send_stdin(b"\x1bg");
    parent.wait_until(
        "owned worktree appears with stop and removal guidance",
        |g| {
            g.contains(&record.branch)
                && g.contains("Stop the worktree session in Sessions before removing its checkout")
                && g.contains("remove checkout")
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
                && g.contains("remove checkout")
        },
    );
    parent.send_stdin(&keys::ESC_KEY);
    parent.wait_until("worktree list resumes after help", |g| {
        g.contains(&record.branch) && !g.contains("Git worktree keys")
    });
    parent.send_stdin(&keys::DELETE);
    parent.wait_until("deliberate removal confirmation", |g| {
        g.contains("Removes checkout, branch and session data.")
    });
    parent.send_stdin(&keys::F1);
    parent.wait_until("removal help lists confirm and cancellation keys", |g| {
        g.contains(&record.name)
            && g.contains("<y>")
            && g.contains("remove from prompt")
            && g.contains("<n>")
            && g.contains("cancel removal")
    });
    parent.send_stdin(b"y");
    parent.wait_until("leaving removal help keeps the confirmation active", |g| {
        g.contains("Removes checkout, branch and session data.")
    });
    assert!(record.path.exists());
    parent.send_stdin(b"n");
    parent.wait_until("cancellation retains worktree", |g| {
        g.contains("new worktree branch")
            && !g.contains("Removes checkout, branch and session data.")
    });
    assert!(record.path.exists());
    parent.send_stdin(b"\x1b[3~");
    parent.wait_until("second removal confirmation", |g| {
        g.contains("Removes checkout, branch and session data.")
    });
    let mut completed_history = Vec::new();
    for index in 0..100 {
        let removed = store
            .create(
                &source,
                "history-parent",
                "history",
                &format!("done-{index}"),
            )
            .unwrap();
        store.remove(&removed.session_id).unwrap();
        completed_history.push(removed.session_id);
    }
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
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while store.get(&completed_history[0]).unwrap().is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "a real worktree removal should queue cleanup of oldest completed history"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(store.get(&completed_history[1]).unwrap().is_some());
    assert_eq!(
        store.get(&record.session_id).unwrap().unwrap().state,
        tessera_utils::worktrees::WorktreeState::Removed
    );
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
        g.contains("may still be running") && g.contains("Delete")
    });
    session.send_stdin(b"\x1b[3~");
    session.wait_until("recovery cleanup confirmation", |g| {
        g.contains(&format!("Remove {}?", record.name))
            && g.contains("Removes checkout, branch and session data.")
            && g.contains("<y> remove checkout")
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
    session.wait_until("Session Manager is ready to open worktrees", |g| {
        g.contains("Session Manager") && g.contains("Git worktrees")
    });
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
        tessera_utils::worktrees::WorktreeState::Removed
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
