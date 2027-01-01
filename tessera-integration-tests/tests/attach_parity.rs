#![cfg(unix)]

use std::{collections::BTreeMap, fs};

use tessera_client::session_resolution::{self, AttachTarget, ResolutionFailure, Stream};
use tessera_client::ClientInfo;
use tessera_integration_tests::{keys, LayoutInfo, TestRunner, TestSession, PROMPT, TERMINAL_SIZE};
use tessera_utils::consts::session_layout_cache_file_name;
use tessera_utils::input::options::Options;
use tessera_utils::session_index::SessionIndex;

const RESURRECT_LAYOUT: &str = r#"
layout {
    default_tab_template {
        pane size=1 borderless=true {
            plugin location="tab-bar"
        }
        children
    }
    tab name="alpha" {
        pane
    }
}
"#;

fn named(session_name: Option<&str>) -> AttachTarget {
    AttachTarget {
        session_name: session_name.map(|name| name.to_owned()),
        ..AttachTarget::default()
    }
}

fn resolved(target: AttachTarget) -> Result<ClientInfo, ResolutionFailure> {
    tessera_integration_tests::test_env::init();
    session_resolution::resolve_attach(target, Options::default(), None)
        .map(|resolved| resolved.client)
}

fn start_named_session() -> TestSession {
    let zellij = TestRunner::new(TERMINAL_SIZE).with_top_bar().start();
    let terminal = zellij.expect_pty_spawn();
    terminal.output(PROMPT);
    zellij.wait_until("the session is up", |grid_snapshot| {
        grid_snapshot.workspace_interface_appears() && grid_snapshot.tab_bar_appears()
    });
    zellij
}

#[test]
fn a_live_session_named_in_full_resolves_to_an_attach() {
    let mut zellij = start_named_session();
    let session_name = zellij.session_name().to_owned();

    match resolved(named(Some(&session_name))) {
        Ok(ClientInfo::Attach(name, _)) => assert_eq!(name, session_name),
        other => panic!("a live session resolved to {:?}", other.map(described)),
    }

    zellij.quit();
}

#[test]
fn a_live_session_named_by_a_unique_prefix_resolves_to_an_attach_on_its_full_name() {
    let mut zellij = start_named_session();
    let session_name = zellij.session_name().to_owned();
    let prefix = &session_name[..session_name.len() - 1];

    match resolved(named(Some(prefix))) {
        Ok(ClientInfo::Attach(name, _)) => assert_eq!(name, session_name),
        other => panic!("a unique prefix resolved to {:?}", other.map(described)),
    }

    zellij.quit();
}

#[test]
fn a_dead_session_with_a_serialized_layout_resolves_to_a_resurrection_that_opens() {
    let mut zellij = TestRunner::new(TERMINAL_SIZE)
        .with_config("session_serialization true")
        .with_layout(LayoutInfo::Stringified(RESURRECT_LAYOUT.to_string()))
        .start();
    zellij.wait_until("the layout is up", |grid_snapshot| {
        grid_snapshot.contains("alpha") && grid_snapshot.workspace_interface_appears()
    });
    zellij.send_stdin(&[keys::TMUX_PREFIX, b'v']);
    let new_pane = zellij.expect_pty_spawn();
    new_pane.output(PROMPT);
    zellij.wait_until("a second pane exists to be serialized", |grid_snapshot| {
        grid_snapshot.contains("│")
    });
    zellij.save_session();
    zellij.wait_for_serialized_session();
    let session_name = zellij.session_name().to_owned();
    let session_id = zellij.session_id();
    zellij.quit();

    match resolved(named(Some(&session_name))) {
        Ok(ClientInfo::Resurrect(name, layout_path, force_run_commands, cwd)) => {
            assert_eq!(name, session_name);
            assert_eq!(layout_path, session_layout_cache_file_name(&session_id));
            assert!(!force_run_commands);
            assert_eq!(cwd, None);
        },
        other => panic!(
            "a dead resurrectable session resolved to {:?}",
            other.map(described)
        ),
    }

    zellij.resurrect(TERMINAL_SIZE);
    zellij.wait_until("the resurrected session is up", |grid_snapshot| {
        grid_snapshot.contains("alpha") && grid_snapshot.workspace_interface_appears()
    });
    zellij.quit();
}

#[test]
fn a_failed_resurrection_keeps_the_saved_session_available_for_repair() {
    let mut session = TestRunner::new(TERMINAL_SIZE)
        .with_config("session_serialization true\nserialize_pane_viewport true")
        .with_layout(LayoutInfo::Stringified(RESURRECT_LAYOUT.to_owned()))
        .start();
    let terminal = session.expect_pty_spawn();
    terminal.output(b"CACHED VIEWPORT\n");
    session.wait_until("the terminal drew its saved contents", |grid| {
        grid.contains("CACHED VIEWPORT")
    });
    session.save_session();
    session.wait_for_serialized_session_matching(|layout| layout.contains("contents_file="));
    let name = session.session_name().to_owned();
    let id = session.session_id();
    let layout_path = session_layout_cache_file_name(&id);
    session.quit();

    let original_layout = fs::read(&layout_path).unwrap();
    fs::write(&layout_path, "layout { pane incompatible_property=true; }").unwrap();
    let saved_files = || {
        let root = layout_path.parent().unwrap();
        let mut pending = vec![root.to_path_buf()];
        let mut entries = BTreeMap::new();
        // Saved viewports live in generation directories. Compare the entire
        // saved tree, including directories, rather than only its manifest.
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(directory).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let relative = path.strip_prefix(root).unwrap().to_path_buf();
                let kind = entry.file_type().unwrap();
                let contents = if kind.is_dir() {
                    pending.push(path);
                    None
                } else {
                    assert!(kind.is_file(), "unexpected saved entry: {}", path.display());
                    Some(fs::read(path).unwrap())
                };
                entries.insert(relative, contents);
            }
        }
        entries
    };
    let before = saved_files();
    let index = SessionIndex::open_default().unwrap();
    let index_row = index.get(&name).unwrap().unwrap();
    assert_eq!(index.session_id(&name).unwrap(), Some(id.clone()));

    let failure = resolved(named(Some(&name))).expect_err("an invalid saved layout must fail");
    assert_eq!(failure.stream, Stream::Err);
    assert_eq!(failure.exit_code, 2);
    assert!(failure
        .message
        .contains("Unknown pane property: incompatible_property"));
    assert_eq!(saved_files(), before);
    assert_eq!(index.get(&name).unwrap(), Some(index_row));
    assert_eq!(index.session_id(&name).unwrap(), Some(id.clone()));

    fs::write(&layout_path, original_layout).unwrap();
    match resolved(named(Some(&name))) {
        Ok(ClientInfo::Resurrect(resolved_name, resolved_path, ..)) => {
            assert_eq!(resolved_name, name);
            assert_eq!(resolved_path, layout_path);
        },
        other => panic!("a repaired session resolved to {:?}", other.map(described)),
    }
    session.resurrect(TERMINAL_SIZE);
    session.wait_until("the repaired session reopened its saved viewport", |grid| {
        grid.contains("CACHED VIEWPORT")
    });
    assert_eq!(session.session_id(), id);
    session.quit();
}

#[test]
fn an_unknown_name_is_refused_on_stderr_and_created_only_when_asked() {
    let unknown = "attach-parity-no-such-session";

    let failure = resolved(named(Some(unknown))).expect_err("an unknown name to be refused");
    assert_eq!(
        failure.message,
        format!("No session with the name '{}' found!", unknown)
    );
    assert_eq!(failure.stream, Stream::Err);
    assert_eq!(failure.exit_code, 1);

    let mut creating = named(Some(unknown));
    creating.create = true;
    match resolved(creating) {
        Ok(ClientInfo::New(name, layout, _, _)) => {
            assert_eq!(name, unknown);
            assert!(layout.is_none());
        },
        other => panic!("--create resolved to {:?}", other.map(described)),
    }
}

#[test]
fn no_name_at_all_takes_the_only_live_session_and_refuses_when_there_is_none() {
    let failure = resolved(named(None)).expect_err("no session to attach to");
    assert_eq!(failure.message, "No active tessera sessions found.");
    assert_eq!(failure.stream, Stream::Err);

    let mut zellij = start_named_session();
    let session_name = zellij.session_name().to_owned();
    match resolved(named(None)) {
        Ok(ClientInfo::Attach(name, _)) => assert_eq!(name, session_name),
        other => panic!("a lone live session resolved to {:?}", other.map(described)),
    }
    zellij.quit();
}

fn described(client: ClientInfo) -> String {
    match client {
        ClientInfo::Attach(name, _) => format!("Attach({})", name),
        ClientInfo::AttachById { id, name, .. } => format!("AttachById({}, {})", id, name),
        ClientInfo::New(name, layout, _, _) => format!("New({}, {:?})", name, layout),
        ClientInfo::Resurrect(name, path, force, cwd) => {
            format!("Resurrect({}, {:?}, {}, {:?})", name, path, force, cwd)
        },
        ClientInfo::Watch(name, _) => format!("Watch({})", name),
    }
}
