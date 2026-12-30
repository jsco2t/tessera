# Command line and remote sessions

Use the Tessera command line from your terminal to send actions to local
sessions, watch a session, or connect to a remote workspace.

## Send a command to one session

Run this exercise from a terminal outside the sample session. The
`--session` option before `action` selects the destination. An action is an
operation that Tessera performs on a workspace.

1. In a separate terminal, open a session with a new name.

   ```sh
   tessera --session guide-automation
   ```

2. In your other terminal, list sessions. Confirm that the list contains
   `guide-automation`.

   ```sh
   tessera list-sessions
   ```

3. Open a pane on the right of that session. Tessera prints a pane ID such
   as `terminal_2`. A pane ID identifies the pane inside its session.

   ```sh
   tessera --session guide-automation action new-pane --direction right --name notes
   ```

4. List that session's panes. JSON is structured text that a script can read.

   ```sh
   tessera --session guide-automation action list-panes --json
   ```

Run `tessera action --help` to see the available actions. Run
`tessera action new-pane --help` to see the options for one action.

## Watch a session without sending input

Keep a client attached to the sample session. In another terminal, run the
watch command. A watcher follows the first client's view. Tessera ignores
application input from a watcher.

```sh
tessera watch guide-automation
```

Press **Esc** to leave the watch view. The session stays active.
When you finish the exercise, use the [session controls](workspaces.md) in
the sample session.

## Use a workspace on another machine

Install OpenSSH locally and a Tessera build with SSH remote support on both
machines. Make `tessera` available to noninteractive SSH commands on the host.
Use your OpenSSH configuration to set the host, login, port, identity or jump
host. Verify the destination host key against a trusted source before
recording it in `known_hosts`. If you use a jump host, configure its host
verification in OpenSSH as well.

Register the OpenSSH alias and use the exact remote session name.

```sh
tessera remote add dev-server
tessera remote list
tessera attach ssh://dev-server/work
tessera attach --create ssh://dev-server/new-work
```

Plain `attach` needs a running workspace. The final command starts the named
workspace, restores it if saved, or attaches if already running. Use percent
encoding for characters such as spaces in the session part of the URL.

Open the Session Manager with **Ctrl+Space**, then **o**. If **Status** appears,
press **Tab** to switch to **Sessions**. Tessera updates **Sessions** and
**Status** as each SSH host's discovery request finishes, even while requests
to other hosts are pending. Select a discovered remote session and press
**Enter** to attach at its usual focus.
Press **Right** on the session or a tab to show its children. Select a pane
and press **Enter** to open it in a new SSH tab. Opening a tab uses one of
its listed panes. If the tab has no panes listed, refresh **Remote machines**
with **Ctrl+e** or select the workspace to attach at its usual focus.
Press **F1** for the Session Manager key list.

Sessions attaches to the discovered workspace even if it has been renamed.
If Tessera reports a stale selection, close the failed SSH tab if one opened.
Open Session Manager, then press **Ctrl+e** to open **Remote machines** and
refresh the list, then press **Esc** to return and select the workspace again
in **Sessions**. You can select a different workspace using the original name
once it appears in the refreshed list.
Sessions attach needs identity-aware discovery on both machines and a remote
workspace with an immutable ID. Update Tessera on both machines if needed.
Close any older SSH tabs created from discovery before the update and select
their workspaces again to use identity-aware attach.

To enter a name manually, press **Ctrl+e** for **Remote machines**, then
**Right** to focus the host list. Select a host with **Enter**, type the
exact session name, then press **Enter** to focus
**Attach**. Press **Enter** again to attach, or press **Tab**, then **Enter**,
to choose **Start**. **Attach**, **Start**, and explicit CLI attach use the
exact name you enter, including when another workspace has taken that name.
**Start** works like `attach --create`. Manual entry also works if discovery
needs interactive authentication or cannot supply workspace identities.

Use **Test connection** in a host's form to check background SSH discovery.
If you close the form and run the test again, the new form waits for its own
result. Closing the add-alias form also dismisses its pending feedback. An
alias that was saved still appears in the shared host list.

Attaching to or starting a remote session from Session Manager opens it in a
new tab. When the nested session prompt appears, press **2** for
**Control this session on focus** to send input to the remote pane.
With the default bindings, **Ctrl+Space**, then **Alt+]** returns control to
the local Tessera session so you can switch tabs.

If the connection drops, the remote workspace stays on the SSH host. In a
tab opened from Session Manager, the command pane keeps the error visible.
Press **Enter** to retry, or close the tab to return to your workspace.
Retrying in an SSH tab opened from **Sessions** keeps the original workspace
identity and requires a peer version that supports it. To attach by exact name, use
**Remote machines** or run an explicit CLI attach command.
Explicit CLI attach runs in the invoking terminal. To retry, rerun the command.
If a start was interrupted, use the same name to resume or attach to that
workspace.

[Guide index](README.md) · [Keyboard shortcuts](keyboard.md) · [Troubleshooting](troubleshooting.md)
