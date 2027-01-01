use std::path::{Path, PathBuf};
use std::time::Duration;
use tessera_utils::consts::TESSERA_SOCK_DIR;
use tessera_utils::data::{SavedPanePreview, SavedSessionPreview, SavedTabPreview, SessionPreview};
use tessera_utils::input::layout::{FloatingPaneLayout, Layout, Run, TiledPaneLayout};
use tessera_utils::ipc::{
    ClientToServerMsg, IpcReceiverWithContext, IpcSenderWithContext, ServerToClientMsg,
};
use tessera_utils::session_index::layout_cwd;
use tessera_utils::sessions::{
    session_endpoint_stamp, validate_session_folder_name, validate_session_name,
};

pub const REMOTE_PREVIEW_TIMEOUT: Duration = Duration::from_millis(1000);
pub const LOCAL_PREVIEW_ANSWER_TIMEOUT: Duration = Duration::from_millis(800);

fn preview_error(session_name: &str, tab_index: Option<usize>, error: String) -> SessionPreview {
    SessionPreview {
        session_name: session_name.to_owned(),
        tab_index,
        error: Some(error),
        ..Default::default()
    }
}

fn checked_session_id(session_name: &str) -> Result<String, String> {
    validate_session_name(session_name)?;
    validate_session_folder_name(session_name)?;
    let session_id = tessera_utils::sessions::resolve_session_id(session_name)
        .unwrap_or_else(|| session_name.to_owned());
    validate_session_folder_name(&session_id)?;
    Ok(session_id)
}

pub fn running_session_preview(
    session_name: &str,
    session_id: Option<String>,
    expected_endpoint_stamp: Option<&str>,
    tab_index: Option<usize>,
    pane_id: Option<(u32, bool)>,
    anchor: Option<tessera_utils::data::PreviewAnchor>,
) -> SessionPreview {
    let requested_id = match session_id {
        Some(id) => validate_session_folder_name(&id).map(|()| id),
        None => checked_session_id(session_name),
    };
    let session_id = match requested_id {
        Ok(session_id) => session_id,
        Err(e) => return preview_error(session_name, tab_index, e),
    };
    let socket_path = TESSERA_SOCK_DIR.join(session_id);
    running_session_preview_at(
        &socket_path,
        session_name,
        expected_endpoint_stamp,
        tab_index,
        pane_id,
        anchor,
    )
}

fn running_session_preview_at(
    socket_path: &Path,
    session_name: &str,
    expected_endpoint_stamp: Option<&str>,
    tab_index: Option<usize>,
    pane_id: Option<(u32, bool)>,
    anchor: Option<tessera_utils::data::PreviewAnchor>,
) -> SessionPreview {
    #[cfg(windows)]
    let (stream, reply_stream) = match tessera_utils::pipe_pairs::connect_pair(socket_path) {
        Ok(pipes) => pipes,
        Err(e) => return preview_error(session_name, tab_index, e.to_string()),
    };
    #[cfg(not(windows))]
    let stream = match tessera_utils::consts::ipc_connect(socket_path) {
        Ok(stream) => stream,
        Err(e) => return preview_error(session_name, tab_index, e.to_string()),
    };
    if expected_endpoint_stamp
        .is_some_and(|stamp| session_endpoint_stamp(socket_path).as_deref() != Some(stamp))
    {
        return preview_error(
            session_name,
            tab_index,
            "The selected session endpoint has changed".to_owned(),
        );
    }
    let mut sender = IpcSenderWithContext::<ClientToServerMsg>::new(stream);
    if let Err(e) = sender.send_client_msg(ClientToServerMsg::RequestSessionPreview {
        tab_index: tab_index.map(|t| t as u32),
        pane_id,
        anchor,
    }) {
        return preview_error(session_name, tab_index, e.to_string());
    }
    #[cfg(windows)]
    let mut receiver: IpcReceiverWithContext<ServerToClientMsg> =
        IpcReceiverWithContext::new(reply_stream);
    #[cfg(not(windows))]
    let mut receiver: IpcReceiverWithContext<ServerToClientMsg> = sender.get_receiver();
    let _ = receiver.set_read_timeout(Some(REMOTE_PREVIEW_TIMEOUT));
    let reply = receiver.try_recv_server_msg();
    match reply {
        Ok((ServerToClientMsg::SessionPreview { preview }, _)) => match preview {
            Some(mut preview) => {
                preview.session_name = session_name.to_owned();
                preview
            },
            None => preview_error(
                session_name,
                tab_index,
                "The session could not make a preview in time".to_owned(),
            ),
        },
        Ok(_) => preview_error(
            session_name,
            tab_index,
            "The session did not send a preview".to_owned(),
        ),
        Err(e) => preview_error(session_name, tab_index, e.to_string()),
    }
}

pub fn current_session_preview(
    senders: &crate::thread_bus::ThreadSenders,
    session_name: &str,
    tab_index: Option<usize>,
    pane_id: Option<(u32, bool)>,
    anchor: Option<tessera_utils::data::PreviewAnchor>,
) -> SessionPreview {
    let (response_sender, response_receiver) = crossbeam::channel::bounded(1);
    let sent = senders.send_to_screen(crate::screen::ScreenInstruction::GetSessionPreview {
        tab_index,
        pane_id,
        anchor,
        response_channel: response_sender,
    });
    if sent.is_err() {
        return preview_error(session_name, tab_index, "The session is closing".to_owned());
    }
    match response_receiver.recv_timeout(REMOTE_PREVIEW_TIMEOUT) {
        Ok(mut preview) => {
            preview.session_name = session_name.to_owned();
            preview
        },
        Err(e) => preview_error(session_name, tab_index, e.to_string()),
    }
}

pub fn answer_preview_request(
    senders: Option<&crate::thread_bus::ThreadSenders>,
    tab_index: Option<u32>,
    pane_id: Option<(u32, bool)>,
    anchor: Option<tessera_utils::data::PreviewAnchor>,
) -> Option<SessionPreview> {
    let senders = senders?;
    let (response_sender, response_receiver) = crossbeam::channel::bounded(1);
    let sent = senders.send_to_screen(crate::screen::ScreenInstruction::GetSessionPreview {
        tab_index: tab_index.map(|t| t as usize),
        pane_id,
        anchor,
        response_channel: response_sender,
    });
    if sent.is_err() {
        return None;
    }
    response_receiver
        .recv_timeout(LOCAL_PREVIEW_ANSWER_TIMEOUT)
        .ok()
}

fn command_text(run: &Option<Run>) -> Option<String> {
    match run {
        Some(Run::Command(run_command)) => {
            let mut parts = vec![run_command.command.display().to_string()];
            parts.extend(run_command.args.iter().cloned());
            Some(parts.join(" "))
        },
        Some(Run::EditFile(path, _, _)) => Some(format!("edit {}", path.display())),
        _ => None,
    }
}

fn command_cwd(run: &Option<Run>) -> Option<String> {
    match run {
        Some(Run::Command(run_command)) => run_command
            .cwd
            .as_ref()
            .map(|cwd| cwd.display().to_string()),
        Some(Run::Cwd(cwd)) => Some(cwd.display().to_string()),
        Some(Run::EditFile(_, _, cwd)) => cwd.as_ref().map(|cwd| cwd.display().to_string()),
        _ => None,
    }
}

fn is_plugin(run: &Option<Run>) -> bool {
    matches!(run, Some(Run::Plugin(_)))
}

fn collect_tiled_panes(layout: &TiledPaneLayout, panes: &mut Vec<SavedPanePreview>) {
    if layout.children.is_empty() {
        if is_plugin(&layout.run) {
            return;
        }
        panes.push(SavedPanePreview {
            title: layout.name.clone(),
            command: command_text(&layout.run),
            cwd: command_cwd(&layout.run),
            contents: layout.pane_initial_contents.clone(),
            focused: layout.focus.unwrap_or(false),
        });
    } else {
        for child in &layout.children {
            collect_tiled_panes(child, panes);
        }
    }
}

fn collect_floating_panes(layouts: &[FloatingPaneLayout], panes: &mut Vec<SavedPanePreview>) {
    for layout in layouts {
        if is_plugin(&layout.run) {
            continue;
        }
        panes.push(SavedPanePreview {
            title: layout.name.clone(),
            command: command_text(&layout.run),
            cwd: command_cwd(&layout.run),
            contents: layout.pane_initial_contents.clone(),
            focused: layout.focus.unwrap_or(false),
        });
    }
}

pub fn saved_session_preview_from_layout(
    session_name: &str,
    raw_layout: &str,
    layout_path: Option<PathBuf>,
) -> SavedSessionPreview {
    let folder = layout_cwd(raw_layout).map(|cwd| cwd.display().to_string());
    match Layout::from_kdl(
        raw_layout,
        layout_path.map(|path| path.display().to_string()),
        None,
        None,
    ) {
        Ok(layout) => {
            let focused_tab = layout.focused_tab_index();
            let tabs = layout
                .tabs()
                .into_iter()
                .enumerate()
                .map(|(index, (name, tiled, floating))| {
                    let mut panes = vec![];
                    collect_tiled_panes(&tiled, &mut panes);
                    collect_floating_panes(&floating, &mut panes);
                    SavedTabPreview {
                        name: name.unwrap_or_else(|| format!("Tab #{}", index + 1)),
                        focused: focused_tab == Some(index),
                        panes,
                    }
                })
                .collect();
            SavedSessionPreview {
                session_name: session_name.to_owned(),
                folder,
                tabs,
                error: None,
            }
        },
        Err(e) => SavedSessionPreview {
            session_name: session_name.to_owned(),
            folder,
            tabs: vec![],
            error: Some(format!("{}", e)),
        },
    }
}

pub fn saved_session_preview(session_name: &str) -> SavedSessionPreview {
    let session_id = match checked_session_id(session_name) {
        Ok(session_id) => session_id,
        Err(e) => {
            return SavedSessionPreview {
                session_name: session_name.to_owned(),
                error: Some(e),
                ..Default::default()
            }
        },
    };
    let Some(layout_path) =
        tessera_utils::saved_sessions::SavedSessions::default().discover_layout(&session_id)
    else {
        return SavedSessionPreview {
            session_name: session_name.to_owned(),
            error: Some("The saved session layout is unavailable".into()),
            ..Default::default()
        };
    };
    match std::fs::read_to_string(&layout_path) {
        Ok(raw_layout) => {
            saved_session_preview_from_layout(session_name, &raw_layout, Some(layout_path))
        },
        Err(e) => SavedSessionPreview {
            session_name: session_name.to_owned(),
            error: Some(e.to_string()),
            ..Default::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_layout_lists_tabs_panes_and_commands() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("initial_contents_1"), "$ ls\nfile\n").unwrap();
        let raw = r#"
layout {
    cwd "/home/me/project"
    tab name="editor" focus=true {
        pane command="htop" cwd="/tmp"
        pane contents_file="initial_contents_1" focus=true
    }
    tab name="logs" {
        pane command="tail" {
            args "-f" "log.txt"
        }
    }
}
"#;
        let layout_path = folder.path().join("session-layout.kdl");
        let preview = saved_session_preview_from_layout("saved", raw, Some(layout_path));
        assert_eq!(preview.error, None);
        assert_eq!(preview.folder, Some("/home/me/project".to_owned()));
        assert_eq!(preview.tabs.len(), 2);
        assert_eq!(preview.tabs[0].name, "editor");
        assert!(preview.tabs[0].focused);
        assert_eq!(preview.tabs[0].panes[0].command, Some("htop".to_owned()));
        assert_eq!(
            preview.tabs[0].panes[1].contents,
            Some("$ ls\nfile\n".to_owned())
        );
        assert_eq!(
            preview.tabs[1].panes[0].command,
            Some("tail -f log.txt".to_owned())
        );
    }

    #[test]
    fn unreadable_layouts_report_an_error() {
        let preview = saved_session_preview_from_layout("broken", "layout {", None);
        assert!(preview.error.is_some());
    }

    #[test]
    fn saved_previews_refuse_names_that_leave_the_cache_folder() {
        for name in [
            "/tmp/tessera-preview-test",
            "../../etc",
            "..",
            ".",
            "a/b",
            "",
        ] {
            let preview = saved_session_preview(name);
            assert!(
                preview
                    .error
                    .as_deref()
                    .map(|e| e.contains("ession name"))
                    .unwrap_or(false),
                "{:?} gave {:?}",
                name,
                preview.error
            );
            assert!(preview.tabs.is_empty());
        }
    }

    #[test]
    fn running_previews_refuse_names_that_leave_the_socket_folder() {
        for name in ["/tmp/tessera-preview-test", "../x", "a/b"] {
            let preview = running_session_preview(name, None, None, None, None, None);
            assert!(
                preview
                    .error
                    .as_deref()
                    .map(|e| e.contains("ession name"))
                    .unwrap_or(false),
                "{:?} gave {:?}",
                name,
                preview.error
            );
        }
    }

    #[test]
    fn a_missing_session_reports_an_error() {
        let preview = running_session_preview(
            "no-such-session-for-preview-test",
            None,
            None,
            None,
            None,
            None,
        );
        assert!(preview.error.is_some());
    }

    #[test]
    fn an_explicit_preview_id_must_be_a_socket_filename() {
        let preview =
            running_session_preview("dev", Some("../outside".into()), None, None, None, None);
        assert_eq!(preview.session_name, "dev");
        assert!(preview
            .error
            .unwrap()
            .contains("Invalid session name or id"));
    }

    #[cfg(unix)]
    #[test]
    fn an_exact_preview_does_not_query_a_replacement_peer() {
        use interprocess::local_socket::prelude::*;
        use interprocess::local_socket::ListenerNonblockingMode;

        let sockets = tempfile::tempdir().unwrap();
        let path = sockets.path().join("peer");
        let _original = tessera_utils::consts::ipc_bind(&path).unwrap();
        let stamp = session_endpoint_stamp(&path).unwrap();
        std::fs::rename(&path, sockets.path().join("original")).unwrap();
        let replacement = tessera_utils::consts::ipc_bind(&path).unwrap();
        replacement
            .set_nonblocking(ListenerNonblockingMode::Both)
            .unwrap();

        let preview = running_session_preview_at(&path, "peer", Some(&stamp), None, None, None);
        assert_eq!(preview.session_name, "peer");
        assert_eq!(
            preview.error.as_deref(),
            Some("The selected session endpoint has changed"),
        );
        match replacement.accept() {
            Ok(stream) => {
                let mut receiver = IpcReceiverWithContext::<ClientToServerMsg>::new(stream);
                assert!(receiver.try_recv_client_msg().is_err());
            },
            Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock),
        }
    }
}
