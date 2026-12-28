use crate::{
    data::{CommandToRun, PaneId},
    input::command::RunCommand,
    remote::session_url,
    ssh::{alias_from_url, registry_path, validate_session, RemoteTarget},
};
use std::path::Path;

/// Launch the same Tessera executable that is hosting the workspace.
pub fn ssh_command(
    url: &str,
    session: &str,
    create: bool,
    pane: Option<PaneId>,
) -> Result<CommandToRun, String> {
    alias_from_url(url).map_err(|error| error.to_string())?;
    validate_session(session).map_err(|error| error.to_string())?;
    let executable = std::env::current_exe()
        .map_err(|error| format!("Could not locate the running Tessera executable: {error}"))?;
    let registry = registry_path()
        .into_os_string()
        .into_string()
        .map_err(|_| "The SSH registry path cannot be passed to the command pane.".to_owned())?;
    // A pane can override XDG_DATA_HOME. The command must use the registry that listed the alias.
    let mut args = vec![
        "attach".to_owned(),
        "--remote-registry".to_owned(),
        registry,
    ];
    if create {
        args.push("--create".to_owned());
    }
    if let Some(pane) = pane {
        args.push("--remote-pane".to_owned());
        args.push(pane.to_string());
    }
    args.push(session_url(url, session));
    Ok(CommandToRun::new_with_args(executable, args))
}

/// Recover the target from a Tessera SSH command pane opened at a specific pane.
pub fn attached_ssh_pane(command: &RunCommand) -> Option<(&str, String, PaneId)> {
    let [attach, registry_flag, registry, pane_flag, pane, url] = command.args.as_slice() else {
        return None;
    };
    if attach != "attach"
        || registry_flag != "--remote-registry"
        || pane_flag != "--remote-pane"
        || Path::new(registry) != registry_path()
        || command.command != std::env::current_exe().ok()?
    {
        return None;
    }
    let (host, _) = url.rsplit_once('/')?;
    let target = RemoteTarget::parse(url).ok()?;
    Some((host, target.session, pane.parse().ok()?))
}
