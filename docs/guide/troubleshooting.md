# Troubleshooting

Identify the symptom first. Work through the checks for that symptom.

## Fix a missing command

Run `tessera --version`. If your shell cannot find the executable, check the
output from `cargo install` for the installation directory. Cargo usually puts
executables in `$HOME/.cargo/bin` on Unix or `%USERPROFILE%\.cargo\bin` on
Windows. If `CARGO_HOME` is set, check its `bin` directory.

Add that directory to your shell's `PATH`, the list of folders where it looks
for commands. Open a new terminal and run `tessera --version` again. If Cargo
reported an installation error, correct that error and repeat the command in
[Get started](get-started.md#install-tessera-from-this-repository).

## Tessera uses a different configuration file

Run the setup check.

```sh
tessera setup --check
```

Read **CONFIG DIR** and **LOOKING FOR CONFIG FILE FROM**. The first shows
the configuration directory. The second shows the path Tessera checks for
a configuration file. If there is no configuration directory, the output
shows the locations Tessera searches. See the [configuration paths](configuration.md)
for the normal locations.

If a command supplies `--config` or `--config-dir`, repeat the check with
that option. The environment variables `ZELLIJ_CONFIG_FILE` and
`ZELLIJ_CONFIG_DIR` can also set the paths. These names remain valid in
Tessera.

### Check an edited file

If an error names a file and a line, inspect the option and the nearest
quotes or braces. To check a file before you replace your configuration,
pass its full path in place of the example path.

```sh
tessera --config /path/to/config.kdl setup --check
```

Look for **CONFIG FILE** with **Well defined**. If the check reports an
error, correct it and repeat the check. Keep a copy of the known good
configuration while you make changes.

## A keyboard shortcut does not work

- In a terminal pane, press **Esc** to leave command mode if it is active.
  Then press **Ctrl+Space**. With a stock layout and keybindings, the help
  list shows the commands for that mode.
- If the shortcut opens a tool in your system or terminal, change that
  tool's shortcut in its settings. This lets Tessera receive the key.
- If **Ctrl+Shift+Space** arrives as a different key, check your terminal's
  keyboard settings. Your terminal must send a key event that distinguishes
  **Ctrl+Shift+Space** from **Ctrl+Space**.
- If a custom keymap is active, use its help to find the current shortcut.
  Use this command to see the bundled keymap for comparison.

  ```sh
  tessera setup --dump-keybinds default
  ```

See [Keyboard shortcuts](keyboard.md) for command mode, contextual help,
and application input.

## The sidebar or top tab bar is missing

If you used the full-screen view that hides the interface, press
**Ctrl+Space**, then **Shift+z** to leave that view.
If the bars are hidden, press **Ctrl+Space**, then **Alt+b**, or select
**Show bars** from the right-click menu.

From another terminal, you can show the bars for a named session. Replace
`tessera-demo` with the session name.

```sh
tessera --session tessera-demo action show-bars
```

If the sidebar appears as a narrow strip, select its expand control. It is
still part of the layout. If neither bar appears in a new session, check
the selected layout in [Configuration](configuration.md).

## A session or its output is missing

Run `tessera list-sessions` in the same environment and on the same
machine where you started the session. If you opened it over SSH, list
sessions over that SSH connection. An override such as `ZELLIJ_SOCKET_DIR`
can also change which local sessions Tessera sees.

- If the session is active, run `tessera attach` with its name.
- If Tessera marks the session **EXITED**, it has a saved layout.
  An attach can restore that layout with new processes. Save any work in
  your applications before you quit a session. A saved layout cannot restore
  the state of a terminated process.
- If the session is absent, check the correct machine, user account,
  and socket directory first. A session with no saved layout cannot be
  restored through Tessera.

See [Workspaces](workspaces.md) for the difference between detach,
reconnect, and restoration.

## A configuration comes from Zellij

Start with the [migration guide](../MIGRATION.md). Tessera uses its own
configuration and runtime paths. Some environment variable and component
names retain their previous spelling. Verify the active paths before you
copy settings.

[Guide index](README.md) · [Configuration](configuration.md)
