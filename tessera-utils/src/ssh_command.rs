use crate::{
    data::{CommandToRun, PaneId},
    input::command::RunCommand,
    remote::session_url,
    ssh::{alias_from_url, registry_path, validate_session, validate_session_id, RemoteTarget},
};
use std::path::Path;

/// Launch the same Tessera executable that is hosting the workspace.
pub fn ssh_command(
    url: &str,
    session: &str,
    create: bool,
    pane: Option<PaneId>,
) -> Result<CommandToRun, String> {
    attach_command(url, session, create, pane, None)
}

pub fn discovered_ssh_command(
    url: &str,
    session: &str,
    session_id: &str,
    pane: Option<PaneId>,
) -> Result<CommandToRun, String> {
    validate_session_id(session_id).map_err(|error| error.to_string())?;
    attach_command(url, session, false, pane, Some(session_id))
}

fn attach_command(
    url: &str,
    session: &str,
    create: bool,
    pane: Option<PaneId>,
    session_id: Option<&str>,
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
    if let Some(id) = session_id {
        args.extend(["--remote-session-id".to_owned(), id.to_owned()]);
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
    let target = attached_ssh_pane_target(command)?;
    Some((target.host, target.session, target.pane))
}

pub struct AttachedSshPane<'a> {
    pub host: &'a str,
    pub session: String,
    pub session_id: Option<&'a str>,
    pub pane: PaneId,
}

/// Recover the immutable workspace ID as well as the display name.
pub fn attached_ssh_pane_target(command: &RunCommand) -> Option<AttachedSshPane<'_>> {
    let [attach, registry_flag, registry, action @ .., pane_flag, pane, url] =
        command.args.as_slice()
    else {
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
    let session_id = match action {
        [] => None,
        [flag, id] if flag == "--remote-session-id" && validate_session_id(id).is_ok() => {
            Some(id.as_str())
        },
        _ => return None,
    };
    let (host, _) = url.rsplit_once('/')?;
    let target = RemoteTarget::parse(url).ok()?;
    Some(AttachedSshPane {
        host,
        session: target.session,
        session_id,
        pane: pane.parse().ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_attention_can_recognize_both_focused_ssh_command_forms() {
        let url = "ssh://test-host";
        let session = "work bench";
        let pane = PaneId::Plugin(2);
        for (command, expected_id) in [
            (ssh_command(url, session, false, Some(pane)).unwrap(), None),
            (
                discovered_ssh_command(url, session, "0123456789ab", Some(pane)).unwrap(),
                Some("0123456789ab"),
            ),
        ] {
            let command = RunCommand {
                command: command.path,
                args: command.args,
                ..Default::default()
            };
            assert_eq!(
                attached_ssh_pane(&command),
                Some((url, session.to_owned(), pane))
            );
            assert_eq!(
                attached_ssh_pane_target(&command).unwrap().session_id,
                expected_id
            );
        }
    }
}
