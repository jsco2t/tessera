use dialoguer::Confirm;
use std::{path::PathBuf, process, time::Duration};

use tessera_client::session_resolution::{self, AttachTarget, Resolved};
use tessera_client::{
    exit_after_worktree_handoff_error, os_input_output::get_client_os_input,
    run_worktree_handoff_step, start_client as start_client_impl, ClientInfo,
};

use tessera_utils::sessions::{
    assert_dead_session, assert_session, assert_session_ne, delete_session as delete_session_impl,
    generate_unique_session_name, get_active_session, get_resurrectable_sessions, get_sessions,
    kill_session as kill_session_impl, this_panes_session, ActiveSession, PaneSession,
};

use miette::{Report, Result};
use tessera_server::{os_input_output::get_server_os_input, start_server as start_server_impl};
use tessera_utils::{
    cli::{AttachArgs, CliArgs, Command, Sessions},
    data::{ConnectToSession, PaneId},
    envs,
    input::{
        actions::{initial_panes_from_cli, Action},
        config::{Config, ConfigError},
        options::Options,
    },
    setup::Setup,
    worktrees::WorktreeHandoffDeadline,
};

pub(crate) use tessera_utils::sessions::list_sessions;

pub(crate) fn kill_all_sessions(yes: bool) {
    match get_sessions() {
        Ok(sessions) if sessions.is_empty() => {
            eprintln!("No active tessera sessions found.");
            process::exit(1);
        },
        Ok(sessions) => {
            if !yes {
                println!("WARNING: this action will kill all sessions.");
                if !Confirm::new()
                    .with_prompt("Do you want to continue?")
                    .interact()
                    .unwrap()
                {
                    println!("Abort.");
                    process::exit(1);
                }
            }
            for session in &sessions {
                kill_session_impl(&session.0);
            }
            process::exit(0);
        },
        Err(e) => {
            eprintln!("Error occurred: {:?}", e);
            process::exit(1);
        },
    }
}

pub(crate) fn delete_all_sessions(yes: bool, force: bool) {
    use std::collections::BTreeMap;
    use tessera_server::background_jobs::scan_session_list_default_dirs;

    let active_sessions: Vec<String> = get_sessions()
        .unwrap_or_default()
        .iter()
        .map(|s| s.0.clone())
        .collect();
    let (_live_sessions, resurrectable_map) =
        scan_session_list_default_dirs("", &[], &BTreeMap::new());
    let mut resurrectable_sessions: Vec<(String, Duration)> =
        resurrectable_map.into_iter().collect();
    if force {
        for entry in get_resurrectable_sessions() {
            if !resurrectable_sessions.iter().any(|(n, _)| *n == entry.0) {
                resurrectable_sessions.push(entry);
            }
        }
    }
    let dead_sessions: Vec<_> = if force {
        resurrectable_sessions
    } else {
        resurrectable_sessions
            .into_iter()
            .filter(|(name, _)| !active_sessions.contains(name))
            .collect()
    };
    if !yes {
        println!("WARNING: this action will delete all resurrectable sessions.");
        if !Confirm::new()
            .with_prompt("Do you want to continue?")
            .interact()
            .unwrap()
        {
            println!("Abort.");
            process::exit(1);
        }
    }
    for session in &dead_sessions {
        delete_session_impl(&session.0, force);
    }
    process::exit(0);
}

pub(crate) fn kill_session(target_session: &Option<String>) {
    match target_session {
        Some(target_session) => {
            assert_session(target_session);
            kill_session_impl(target_session);
            process::exit(0);
        },
        None => {
            println!("Please specify the session name to kill.");
            process::exit(1);
        },
    }
}

pub(crate) fn delete_session(target_session: &Option<String>, force: bool) {
    match target_session {
        Some(target_session) => {
            assert_dead_session(target_session, force);
            delete_session_impl(target_session, force);
            process::exit(0);
        },
        None => {
            println!("Please specify the session name to delete.");
            process::exit(1);
        },
    }
}

fn get_os_input<OsInputOutput>(
    fn_get_os_input: fn() -> Result<OsInputOutput, std::io::Error>,
) -> OsInputOutput {
    match fn_get_os_input() {
        Ok(os_input) => os_input,
        Err(e) => {
            eprintln!("failed to open terminal:\n{}", e);
            process::exit(1);
        },
    }
}

pub(crate) fn start_server(path: PathBuf, debug: bool, managed_cutoff_ms: Option<u64>) {
    // Set instance-wide debug mode
    tessera_utils::consts::DEBUG_MODE.set(debug).unwrap();
    let os_input = get_os_input(get_server_os_input);
    match managed_cutoff_ms {
        Some(cutoff) => tessera_server::start_managed_server(
            Box::new(os_input),
            path,
            tessera_utils::worktrees::WorktreeHandoffDeadline(cutoff),
        ),
        None => start_server_impl(Box::new(os_input), path),
    }
}

pub(crate) fn set_keybinding_preset(opts: &CliArgs, preset: &str) -> Result<String, String> {
    let config_file = Config::config_file_path(opts)
        .ok_or_else(|| "There is no config folder to save the keybinding preset in".to_owned())?;
    let keybinds_dir = config_file.parent().map(|dir| dir.join("keybinds"));
    tessera_utils::input::keybind_presets::find_keybind_preset(
        preset,
        keybinds_dir.as_deref(),
        config_file.parent(),
    )?;
    if !config_file.exists() {
        let defaults = Config::try_from(opts).map_err(|e| e.to_string())?;
        Config::write_config_to_disk_if_it_does_not_exist(
            defaults.to_string(true),
            &Some(config_file.clone()),
        );
    }
    tessera_utils::input::config_file_edit::set_keybinding_preset_in(&config_file, preset)?;
    Ok(format!(
        "Keybinding preset \"{}\" saved to {}",
        preset,
        config_file.display()
    ))
}

fn self_attach_refusal(
    client: &ClientInfo,
    is_a_reconnect: bool,
    current_session: Option<&str>,
) -> Option<String> {
    if is_a_reconnect {
        return None;
    }
    session_resolution::refuse_attaching_from(client, current_session)
        .err()
        .map(|failure| failure.message)
}

/// Client entrypoint for all [`tessera_utils::cli::CliAction`]
///
/// Checks session to send the action to and attaches with client
pub(crate) fn send_action_to_session(
    cli_action: tessera_utils::cli::CliAction,
    requested_session_name: Option<String>,
    config: Option<Config>,
) {
    if requested_session_name.is_none() {
        if let Some(session_name) = session_of_this_pane(1) {
            attach_with_cli_client(cli_action, &session_name, config);
            return;
        }
    }
    match get_active_session() {
        ActiveSession::None => {
            eprintln!("There is no active session!");
            std::process::exit(1);
        },
        ActiveSession::One(session_name) => {
            if let Some(requested_session_name) = requested_session_name {
                if requested_session_name != session_name {
                    eprintln!(
                        "Session '{}' not found. The following sessions are active:",
                        requested_session_name
                    );
                    eprintln!("{}", session_name);
                    std::process::exit(1);
                }
            }
            attach_with_cli_client(cli_action, &session_name, config);
        },
        ActiveSession::Many => {
            let existing_sessions: Vec<String> = get_sessions()
                .unwrap_or_default()
                .iter()
                .map(|s| s.0.clone())
                .collect();
            if let Some(session_name) = requested_session_name {
                if existing_sessions.contains(&session_name) {
                    attach_with_cli_client(cli_action, &session_name, config);
                } else {
                    eprintln!(
                        "Session '{}' not found. The following sessions are active:",
                        session_name
                    );
                    list_sessions(false, false, true);
                    std::process::exit(1);
                }
            } else if let Ok(session_name) = envs::get_session_name() {
                attach_with_cli_client(cli_action, &session_name, config);
            } else {
                eprintln!("Please specify the session name to send actions to. The following sessions are active:");
                list_sessions(false, false, true);
                std::process::exit(1);
            }
        },
    };
}
pub(crate) fn subscribe_to_session(
    subscribe_cli: tessera_utils::cli::SubscribeCli,
    requested_session_name: Option<String>,
    _config: Option<Config>,
) {
    let session_name = session_to_subscribe_from_here(requested_session_name);
    let os_input = get_os_input(tessera_client::os_input_output::get_cli_client_os_input);
    tessera_client::cli_client::start_subscribe_client(
        Box::new(os_input),
        &session_name,
        subscribe_cli,
    );
}

pub(crate) fn stream_session_events(
    events_cli: tessera_utils::cli::EventsCli,
    requested_session_name: Option<String>,
) {
    let session_name = session_to_subscribe_from_here(requested_session_name);
    let os_input = get_os_input(tessera_client::os_input_output::get_cli_client_os_input);
    tessera_client::cli_client::start_events_client(Box::new(os_input), &session_name, events_cli);
}

fn session_to_subscribe_from_here(requested_session_name: Option<String>) -> String {
    match requested_session_name
        .is_none()
        .then(|| session_of_this_pane(1))
        .flatten()
    {
        Some(session_name) => session_name,
        None => session_to_subscribe_to(requested_session_name),
    }
}

pub(crate) fn session_of_this_pane(exit_code: i32) -> Option<String> {
    match this_panes_session() {
        PaneSession::Running(session_name) => Some(session_name),
        PaneSession::Ended(session_name) => {
            eprintln!("{}", PaneSession::ended_message(&session_name));
            process::exit(exit_code);
        },
        PaneSession::Unknown => None,
    }
}

fn session_to_subscribe_to(requested_session_name: Option<String>) -> String {
    match get_active_session() {
        ActiveSession::None => {
            eprintln!("There is no active session!");
            std::process::exit(1);
        },
        ActiveSession::One(session_name) => {
            if let Some(ref requested) = requested_session_name {
                if *requested != session_name {
                    eprintln!(
                        "Session '{}' not found. The following sessions are active:",
                        requested
                    );
                    eprintln!("{}", session_name);
                    std::process::exit(1);
                }
            }
            session_name
        },
        ActiveSession::Many => {
            let existing_sessions: Vec<String> = get_sessions()
                .unwrap_or_default()
                .iter()
                .map(|s| s.0.clone())
                .collect();
            if let Some(session_name) = requested_session_name {
                if existing_sessions.contains(&session_name) {
                    session_name
                } else {
                    eprintln!(
                        "Session '{}' not found. The following sessions are active:",
                        session_name
                    );
                    list_sessions(false, false, true);
                    std::process::exit(1);
                }
            } else if let Ok(session_name) = envs::get_session_name() {
                session_name
            } else {
                eprintln!("Please specify the session name to subscribe to. The following sessions are active:");
                list_sessions(false, false, true);
                std::process::exit(1);
            }
        },
    }
}

pub(crate) fn prompt_in_session(
    prompt_cli: tessera_utils::cli::PromptCli,
    requested_session_name: Option<String>,
    config: Option<Config>,
) -> ! {
    let session_name = match requested_session_name
        .or_else(|| session_of_this_pane(tessera_utils::prompt::EXIT_ERROR))
        .or_else(|| envs::get_session_name().ok())
    {
        Some(session_name) => session_name,
        None => {
            eprintln!("tessera prompt must be run inside a Tessera session");
            process::exit(tessera_utils::prompt::EXIT_ERROR);
        },
    };
    let existing_sessions: Vec<String> = get_sessions()
        .unwrap_or_default()
        .iter()
        .map(|s| s.0.clone())
        .collect();
    if !existing_sessions.contains(&session_name) {
        eprintln!("Session '{}' not found", session_name);
        process::exit(tessera_utils::prompt::EXIT_ERROR);
    }
    let plugin_url = match &config {
        Some(config)
            if config
                .plugins
                .aliases
                .contains_key(tessera_utils::prompt::PROMPT_PLUGIN_ALIAS) =>
        {
            tessera_utils::prompt::PROMPT_PLUGIN_ALIAS.to_owned()
        },
        _ => tessera_utils::prompt::PROMPT_PLUGIN_URL.to_owned(),
    };
    let os_input = get_os_input(tessera_client::os_input_output::get_cli_client_os_input);
    let exit_status = tessera_client::cli_client::start_prompt_client(
        Box::new(os_input),
        &session_name,
        prompt_cli,
        plugin_url,
    );
    process::exit(exit_status);
}

fn attach_with_cli_client(
    cli_action: tessera_utils::cli::CliAction,
    session_name: &str,
    config: Option<Config>,
) {
    let os_input = get_os_input(tessera_client::os_input_output::get_cli_client_os_input);
    let get_current_dir = || std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    match Action::actions_from_cli(cli_action, Box::new(get_current_dir), config) {
        Ok(actions) => {
            let exit_status = tessera_client::cli_client::start_cli_client(
                Box::new(os_input),
                session_name,
                actions,
            );
            std::process::exit(exit_status);
        },
        Err(e) => {
            eprintln!("{}", e);
            log::error!("Error sending action: {}", e);
            std::process::exit(2);
        },
    }
}

pub(crate) fn start_client(opts: CliArgs) {
    run_client(opts, None);
}

pub(crate) fn start_ssh_client(
    mut opts: CliArgs,
    session: String,
    id: String,
    pane: Option<PaneId>,
) {
    opts.command = None;
    opts.ssh_session_id = Some(id);
    opts.ssh_client = true;
    run_client(opts, Some((session, pane)));
}

fn run_client(opts: CliArgs, mut ssh_attach: Option<(String, Option<PaneId>)>) {
    use std::io::IsTerminal;
    let terminal_optional = matches!(
        opts.command,
        Some(
            Command::Setup(_)
                | Command::Sessions(Sessions::Attach {
                    create_background: true,
                    ..
                })
        )
    );
    if !terminal_optional && !std::io::stdin().is_terminal() {
        eprintln!("Tessera requires a terminal for an interactive session.");
        process::exit(1);
    }
    let (
        config,
        client_layout_info,
        config_options,
        mut config_without_layout,
        mut config_options_without_layout,
    ) = match Setup::from_cli_args(&opts) {
        Ok(results) => results,
        Err(e) => {
            if let ConfigError::KdlError(error) = e {
                let report: Report = (*error).into();
                eprintln!("{:?}", report);
            } else {
                eprintln!("{}", e);
            }
            process::exit(1);
        },
    };

    let mut reconnect_to_session: Option<ConnectToSession> = None;
    let os_input = get_os_input(get_client_os_input);
    let mut previous_sessions = tessera_client::previous_session::ReconnectHistory::default();
    loop {
        let os_input = os_input.clone();
        let mut config = config.clone();
        let mut config_options = config_options.clone();
        let mut opts = opts.clone();
        let mut is_a_reconnect = false;
        let mut should_create_detached = false;
        let mut layout_info = client_layout_info.clone();
        let mut new_session_cwd = None;

        if let Some((session, pane)) = ssh_attach.take() {
            let pane_id_to_focus = pane.map(|pane| match pane {
                PaneId::Terminal(id) => (id, false),
                PaneId::Plugin(id) => (id, true),
            });
            let client = ClientInfo::Attach(session, config_options.clone());
            reconnect_to_session = tessera_client::start_client_with_history(
                Box::new(os_input),
                opts,
                config,
                config_options,
                client,
                tessera_client::ClientStartup {
                    focus: tessera_client::SessionFocus {
                        tab_position_to_focus: None,
                        pane_id_to_focus,
                        switch_context: None,
                    },
                    is_a_reconnect: false,
                    start_detached_and_exit: false,
                },
                &mut previous_sessions,
            );
            if reconnect_to_session.is_none() {
                break;
            }
            continue;
        }
        opts.ssh_session_id = None;
        opts.managed_worktree_id = reconnect_to_session
            .as_ref()
            .and_then(|target| target.managed_worktree_id.clone());
        let handoff_deadline = opts.managed_worktree_id.as_ref().map(|_| {
            WorktreeHandoffDeadline::start().unwrap_or_else(|error| {
                exit_after_worktree_handoff_error(&os_input, &config_options, error.to_string())
            })
        });
        if let Some(reconnect_to_session) = &reconnect_to_session {
            // this is integration code to make session reconnects work with this existing,
            // untested and pretty involved function
            //
            // ideally, we should write tests for this whole function and refctor it
            let reloaded = if let Some(deadline) = handoff_deadline {
                let reload_args = opts.clone();
                run_worktree_handoff_step(deadline, move || reload_config_from_disk(&reload_args))
                    .unwrap_or_else(|error| {
                        exit_after_worktree_handoff_error(
                            &os_input,
                            &config_options,
                            format!("Could not reload the configuration: {error}"),
                        )
                    })
            } else {
                reload_config_from_disk(&opts)
            };
            if let Some((reloaded_config, reloaded_options)) = reloaded {
                config_without_layout = reloaded_config;
                config_options_without_layout = reloaded_options;
            }
            if reconnect_to_session.name.is_some() {
                opts.command = Some(Command::Sessions(Sessions::Attach {
                    args: AttachArgs {
                        session_name: reconnect_to_session.name.clone(),
                        create: true,
                        ..AttachArgs::default()
                    },
                    create_background: false,
                }));
            } else {
                opts.command = None;
                opts.session = None;
                config_options.attach_to_session = None;
            }

            if let Some(reconnect_layout) = &reconnect_to_session.layout {
                layout_info = Some(reconnect_layout.clone());
            }
            if let Some(cwd) = &reconnect_to_session.cwd {
                new_session_cwd = Some(cwd.clone());
            }
            config = config_without_layout.clone();
            config_options = config_options_without_layout.clone();
            is_a_reconnect = true;
        }
        let switch_context = reconnect_to_session
            .as_ref()
            .and_then(|r| r.switch_context.clone());

        if let (Some(target), Some(deadline)) = (&reconnect_to_session, handoff_deadline) {
            let client = ClientInfo::New(
                target.name.clone().unwrap_or_default(),
                target.layout.clone(),
                target.cwd.clone(),
                None,
            );
            reconnect_to_session = tessera_client::start_client_with_history_and_deadline(
                Box::new(os_input),
                opts,
                config,
                config_options,
                client,
                tessera_client::ClientStartup {
                    focus: tessera_client::SessionFocus {
                        tab_position_to_focus: target.tab_position,
                        pane_id_to_focus: target.pane_id,
                        switch_context: switch_context.clone(),
                    },
                    is_a_reconnect: true,
                    start_detached_and_exit: false,
                },
                (&mut previous_sessions, Some(deadline)),
            );
            if reconnect_to_session.is_none() {
                break;
            }
            continue;
        }

        let start_client_plan = |session_name: std::string::String| {
            assert_session_ne(&session_name);
        };

        if let Some(Command::Sessions(Sessions::Attach {
            args,
            create_background,
        })) = opts.command.clone()
        {
            should_create_detached = create_background;

            let Resolved {
                mut client,
                config_options,
            } = match session_resolution::resolve_attach(
                AttachTarget {
                    create: args.create || should_create_detached,
                    ..AttachTarget::from(&args)
                },
                config_options,
                new_session_cwd.clone(),
            ) {
                Ok(resolved) => resolved,
                Err(failure) => {
                    if opts.ssh_client {
                        tessera_client::restore_terminal_after_ssh_loss(&os_input);
                    }
                    failure.report_and_exit();
                },
            };

            let current_session = std::env::var(envs::SESSION_NAME_ENV_KEY).ok();
            if let Some(refusal) =
                self_attach_refusal(&client, is_a_reconnect, current_session.as_deref())
            {
                panic!("{}", refusal);
            }

            if let Some(layout_info) = layout_info {
                client.set_layout_info(layout_info);
            }

            if let Some(new_session_cwd) = new_session_cwd {
                client.set_cwd(new_session_cwd);
            }

            let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            if let Some(initial_panes) = initial_panes_from_cli(
                args.initial_command.clone(),
                None,
                Some(current_dir.clone()),
                current_dir,
                args.close_on_exit,
                args.start_suspended,
            ) {
                client.set_initial_panes(initial_panes);
            }

            let tab_position_to_focus = reconnect_to_session.as_ref().and_then(|r| r.tab_position);
            let pane_id_to_focus = reconnect_to_session.as_ref().and_then(|r| r.pane_id);
            reconnect_to_session = tessera_client::start_client_with_history(
                Box::new(os_input),
                opts,
                config,
                config_options,
                client,
                tessera_client::ClientStartup {
                    focus: tessera_client::SessionFocus {
                        tab_position_to_focus,
                        pane_id_to_focus,
                        switch_context: switch_context.clone(),
                    },
                    is_a_reconnect,
                    start_detached_and_exit: should_create_detached,
                },
                &mut previous_sessions,
            );
        } else {
            if let Some(session_name) = opts.session.clone() {
                start_client_plan(session_name.clone());
                reconnect_to_session = tessera_client::start_client_with_history(
                    Box::new(os_input),
                    opts,
                    config,
                    config_options,
                    ClientInfo::New(session_name, layout_info, new_session_cwd, None),
                    tessera_client::ClientStartup {
                        focus: tessera_client::SessionFocus {
                            tab_position_to_focus: None,
                            pane_id_to_focus: None,
                            switch_context: switch_context.clone(),
                        },
                        is_a_reconnect,
                        start_detached_and_exit: should_create_detached,
                    },
                    &mut previous_sessions,
                );
            } else {
                if let Some(session_name) = config_options.session_name.as_ref() {
                    if let Ok(val) = envs::get_session_name() {
                        // This prevents the same type of recursion as above, only that here we
                        // don't get the command to "attach", but to start a new session instead.
                        // This occurs for example when declaring the session name inside a layout
                        // file and then, from within this session, trying to open a new tessera
                        // session with the same layout. This causes an infinite recursion in the
                        // `tessera_server::terminal_bytes::listen` task, flooding the server and
                        // clients with infinite `Render` requests.
                        if *session_name == val {
                            eprintln!("You are trying to attach to the current session (\"{}\"). Tessera does not support nesting a session in itself.", session_name);
                            process::exit(1);
                        }
                    }
                    match config_options.attach_to_session {
                        Some(true) => {
                            let client = match session_resolution::attach_by_name(
                                Some(session_name.clone()),
                                config_options.clone(),
                                true,
                            ) {
                                Ok(client) => client,
                                Err(failure) => failure.report_and_exit(),
                            };
                            reconnect_to_session = tessera_client::start_client_with_history(
                                Box::new(os_input),
                                opts,
                                config,
                                config_options,
                                client,
                                tessera_client::ClientStartup {
                                    focus: tessera_client::SessionFocus {
                                        tab_position_to_focus: None,
                                        pane_id_to_focus: None,
                                        switch_context: switch_context.clone(),
                                    },
                                    is_a_reconnect,
                                    start_detached_and_exit: should_create_detached,
                                },
                                &mut previous_sessions,
                            );
                        },
                        _ => {
                            start_client_plan(session_name.clone());
                            reconnect_to_session = tessera_client::start_client_with_history(
                                Box::new(os_input),
                                opts,
                                config,
                                config_options.clone(),
                                ClientInfo::New(
                                    session_name.clone(),
                                    layout_info,
                                    new_session_cwd,
                                    None,
                                ),
                                tessera_client::ClientStartup {
                                    focus: tessera_client::SessionFocus {
                                        tab_position_to_focus: None,
                                        pane_id_to_focus: None,
                                        switch_context: switch_context.clone(),
                                    },
                                    is_a_reconnect,
                                    start_detached_and_exit: should_create_detached,
                                },
                                &mut previous_sessions,
                            );
                        },
                    }
                    if reconnect_to_session.is_some() {
                        continue;
                    }
                    // after we detach, this happens and so we need to exit before the rest of the
                    // function happens
                    process::exit(0);
                }

                let session_name = generate_unique_session_name_or_exit();
                start_client_plan(session_name.clone());
                reconnect_to_session = tessera_client::start_client_with_history(
                    Box::new(os_input),
                    opts,
                    config,
                    config_options,
                    ClientInfo::New(session_name, layout_info, new_session_cwd, None),
                    tessera_client::ClientStartup {
                        focus: tessera_client::SessionFocus {
                            tab_position_to_focus: None,
                            pane_id_to_focus: None,
                            switch_context: switch_context.clone(),
                        },
                        is_a_reconnect,
                        start_detached_and_exit: should_create_detached,
                    },
                    &mut previous_sessions,
                );
            }
        }
        if reconnect_to_session.is_none() {
            break;
        }
    }
}

fn generate_unique_session_name_or_exit() -> String {
    let Some(unique_session_name) = generate_unique_session_name() else {
        eprintln!("Failed to generate a unique session name, giving up");
        process::exit(1);
    };
    unique_session_name
}

pub(crate) fn list_aliases(opts: CliArgs) {
    let (config, _layout, _config_options, _config_without_layout, _config_options_without_layout) =
        match Setup::from_cli_args(&opts) {
            Ok(results) => results,
            Err(e) => {
                if let ConfigError::KdlError(error) = e {
                    let report: Report = (*error).into();
                    eprintln!("{:?}", report);
                } else {
                    eprintln!("{}", e);
                }
                process::exit(1);
            },
        };
    for alias in config.plugins.list() {
        println!("{}", alias);
    }
    process::exit(0);
}

pub(crate) fn watch_session(session_name: Option<String>, opts: CliArgs) {
    let (config, _, config_options, _, _) = match Setup::from_cli_args(&opts) {
        Ok(results) => results,
        Err(e) => {
            if let ConfigError::KdlError(error) = e {
                let report: Report = (*error).into();
                eprintln!("{:?}", report);
            } else {
                eprintln!("{}", e);
            }
            process::exit(1);
        },
    };

    let client_info = match session_resolution::resolve_watch(session_name, config_options.clone())
    {
        Ok(client_info) => client_info,
        Err(failure) => failure.report_and_exit(),
    };

    let mut opts = opts.clone();
    opts.session = Some(client_info.get_session_name().to_string());

    let os_input = get_os_input(get_client_os_input);

    // Start the watcher client
    start_client_impl(
        Box::new(os_input),
        opts,
        config,
        config_options,
        client_info,
        tessera_client::ClientStartup {
            focus: tessera_client::SessionFocus {
                tab_position_to_focus: None,
                pane_id_to_focus: None,
                switch_context: None,
            },
            is_a_reconnect: false,
            start_detached_and_exit: false,
        },
    );
}

fn reload_config_from_disk(opts: &CliArgs) -> Option<(Config, Options)> {
    match Setup::from_cli_args(opts) {
        Ok((_, _, _, reloaded_config_without_layout, reloaded_config_options_without_layout)) => {
            Some((
                reloaded_config_without_layout,
                reloaded_config_options_without_layout,
            ))
        },
        Err(e) => {
            log::error!("Failed to reload config: {}", e);
            None
        },
    }
}

pub fn get_config_options_from_cli_args(opts: &CliArgs) -> Result<Options, String> {
    Setup::from_cli_args(opts)
        .map(|(_, _, config_options, _, _)| config_options)
        .map_err(|e| e.to_string())
}

pub(crate) fn remote_command(command: tessera_utils::cli::RemoteCli) {
    use tessera_utils::{cli::RemoteCli, ssh};
    let result = match command {
        RemoteCli::Add { alias } => {
            ssh::add_remote(&alias).map(|()| println!("Added SSH remote {alias}"))
        },
        RemoteCli::List => ssh::list_remotes().map(|aliases| {
            for alias in aliases {
                println!("{alias}");
            }
        }),
        RemoteCli::Remove { alias } => ssh::remove_remote(&alias).and_then(|removed| {
            if removed {
                Ok(println!("Removed SSH remote {alias}"))
            } else {
                Err(ssh::SshError::Invalid(format!(
                    "Unknown SSH remote '{alias}'."
                )))
            }
        }),
    };
    if let Err(error) = result {
        eprintln!("{error}");
        process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coming_back_to_the_session_a_client_left_is_not_refused_as_attaching_to_itself() {
        let client = ClientInfo::Attach("home-session".to_owned(), Options::default());
        let refusal = self_attach_refusal(&client, false, Some("home-session"));
        assert!(refusal.is_some_and(|text| text.contains("current session")));
        assert_eq!(
            self_attach_refusal(&client, true, Some("home-session")),
            None
        );
        assert_eq!(self_attach_refusal(&client, false, Some("elsewhere")), None);
    }
}
