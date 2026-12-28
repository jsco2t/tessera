# Get started with Tessera

[User guide](README.md)

This exercise creates a session, adds panes and a tab, and returns to the same
session after you leave it.

## Install Tessera from this repository

You need a terminal, Rust with `rustup` and Cargo, and the native build tools for
your operating system. Cargo uses the Rust version in `rust-toolchain.toml`.
You also need Git if you want to clone the repository or use Git worktrees.

1. Open a terminal at the root of the Tessera source checkout that contains
   this guide. If you obtain the source from a repository, select the revision
   that contains this guide before you install.

2. Build and install Tessera from the root of the checkout.

   ```sh
   cargo install --path . --locked
   ```

3. Make sure that your shell can find the installed application.

   ```sh
   tessera --version
   ```

   The output starts with `tessera`. If the shell cannot find it, see
   [Fix a missing command](troubleshooting.md#fix-a-missing-command).

See the [installation details](../THIRD_PARTY_INSTALL.md) for package guidance.

## Start a session

1. Open a terminal outside any active Tessera session.
2. Run the command below. If the name is in use, choose a different name and
   use it throughout this exercise.

   ```sh
   tessera --session tessera-demo
   ```

3. If a first-run setup screen appears, use the controls on the screen to
   finish or close it.

The default layout shows a sidebar on the left and a terminal pane beside it.
The sidebar lists the current session, tab, and pane. Type a shell command in
the pane. In normal mode, your application receives the keys you type.

## Add a pane and a tab

Each command below starts with **Ctrl+Space**, which opens command mode and
shows its keybindings. After most commands, Tessera returns to normal mode.

1. Press **Ctrl+Space**, then **v**, to add a pane to the right. Each pane can run its own program.
2. Press **Ctrl+Space**, then **h**, to return to the pane on the left.
3. Press **Ctrl+Space**, then **c**, to create a tab.
4. Press **Ctrl+Space**, then **p**, to return to the previous tab.

Press **Esc** to cancel command mode. Press
**Ctrl+Space** twice to send one **Ctrl+Space** keystroke to your application.
See [Keyboard shortcuts](keyboard.md) for more commands.

## Leave and return

1. Press **Ctrl+Space**, then **d**, to detach. The session remains active
   and its programs continue to run.
2. In your shell, list sessions and attach to the same one.

   ```sh
   tessera list-sessions
   tessera attach tessera-demo
   ```

3. To end the practice session, press **Ctrl+Space**, then **q**.
4. Choose **Quit** in the stock confirmation screen. This closes the session
   and stops its programs. Choose **Detach** if you want them to continue.

Continue with [Workspaces](workspaces.md) to learn about the session navigator,
Status, pane layouts, and saved sessions.
