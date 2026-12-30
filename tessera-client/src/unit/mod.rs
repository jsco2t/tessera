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
