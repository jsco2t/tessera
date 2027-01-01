#[cfg(test)]
#[cfg(test)]
mod teardown_tests;

#[cfg(test)]
mod ipc_pipe_length_tests;

#[cfg(test)]
mod cli_client_tests;

#[cfg(test)]
mod input_handler_tests;

#[test]
fn attaching_does_not_load_startup_layout_metadata() {
    use crate::{first_message, ClientInfo, SessionFocus};
    use tessera_utils::cli::CliArgs;
    use tessera_utils::input::options::Options;
    use tessera_utils::ipc::ClientToServerMsg;

    let dir = tempfile::tempdir().unwrap();
    let layout = dir.path().join("startup.kdl");
    std::fs::write(&layout, "layout { pane; }").unwrap();
    let options = Options {
        layout_dir: Some(dir.path().to_owned()),
        default_layout: Some(layout),
        ..Default::default()
    };
    let message = first_message(
        &ClientInfo::Attach("previous-session".into(), options.clone()),
        &CliArgs::default(),
        &options,
        Default::default(),
        Default::default(),
        SessionFocus {
            tab_position_to_focus: None,
            pane_id_to_focus: None,
            switch_context: None,
        },
    )
    .message;
    assert!(matches!(
        message,
        ClientToServerMsg::AttachClient { cli_assets, .. } if cli_assets.layout.is_none()
    ));
}

#[test]
fn live_switch_remains_attach_only_if_the_selected_socket_no_longer_exists() {
    use crate::{
        first_message, requires_running_server, session_resolution::resolve_live_attach,
        ClientInfo, SessionFocus,
    };
    use tessera_utils::{cli::CliArgs, ipc::ClientToServerMsg};

    let id = "missing-live-switch-endpoint";
    assert!(!tessera_utils::consts::session_id_socket_path(id).exists());
    let resolved = resolve_live_attach(id, None, Default::default()).unwrap();
    assert!(
        matches!(&resolved.client, ClientInfo::AttachById { id: selected, .. } if selected == id)
    );

    let handshake = first_message(
        &resolved.client,
        &CliArgs::default(),
        &resolved.config_options,
        Default::default(),
        Default::default(),
        SessionFocus {
            tab_position_to_focus: Some(2),
            pane_id_to_focus: None,
            switch_context: None,
        },
    );
    assert!(!handshake.starts_server);
    assert!(requires_running_server(&CliArgs::default(), Some(id)));
    assert!(matches!(
        handshake.message,
        ClientToServerMsg::AttachClient {
            tab_position_to_focus: Some(2),
            ..
        }
    ));
}

#[cfg(unix)]
#[test]
fn live_switch_rejects_a_socket_that_replaced_the_selected_endpoint() {
    use crate::{connect_to_session_endpoint, os_input_output::get_client_os_input};
    use tessera_utils::{consts::ipc_bind, sessions::session_endpoint_stamp};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("peer");
    let _original = ipc_bind(&path).unwrap();
    let original_stamp = session_endpoint_stamp(&path).unwrap();
    std::fs::rename(&path, directory.path().join("original-peer")).unwrap();
    let _replacement = ipc_bind(&path).unwrap();
    let os_input = get_client_os_input().unwrap();

    let result = connect_to_session_endpoint(&os_input, &path, Some(&original_stamp));
    assert_eq!(
        result.unwrap_err().kind(),
        std::io::ErrorKind::ConnectionAborted
    );
    let replacement_stamp = session_endpoint_stamp(&path).unwrap();
    connect_to_session_endpoint(&os_input, &path, Some(&replacement_stamp)).unwrap();
}
