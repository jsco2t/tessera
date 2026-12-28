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

SSH opens a shell on another machine. If Tessera is available on that
machine, connect over SSH and run Tessera in that shell. For example,
attach to a session named `remote-work`, or create it on the remote machine
if it is new.

```sh
tessera attach --create remote-work
```

An external Tessera server is another way to see remote sessions and
Status in your local session navigator. This requires a server address and a
login token or a connection line from its administrator.

1. Press **Ctrl+Space**, then **o** to open the session navigator.
2. Press **Ctrl+e** to open **Remote machines**.
3. Press **Right** to focus the server list. Select **Add a server…** and
   press **Enter**.
4. Enter the details from the administrator. You can paste a connection
   line into **Address** to fill the form.
5. Select **Save**. If a certificate prompt appears, compare the fingerprint
   with a value that your administrator gives you separately.
6. Choose **Trust** only if the fingerprints match.
   If they differ, choose `Don't trust`.

A fingerprint identifies a server certificate. The login token gives
access to the remote server. Treat it like a password. After you connect,
look for sessions from the server in the navigator. Run `tessera remote list`
to show your registered servers. Run `tessera remote --help` for the other
server commands.

[Guide index](README.md) · [Keyboard shortcuts](keyboard.md) · [Troubleshooting](troubleshooting.md)
