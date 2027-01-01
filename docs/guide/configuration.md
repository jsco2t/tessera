# Configuration

[User guide](README.md)

Tessera uses `config.kdl` for personal settings. KDL is a text format that
uses names, values, and blocks in braces. You can edit the file with a text
editor or change settings in Tessera.

## Find the active file

Run `tessera setup --check` from your shell. `[CONFIG DIR]` shows the folder.
`[LOOKING FOR CONFIG FILE FROM]` shows the file path. `[CONFIG FILE]` shows
the result of the file check. If there is no configuration folder, the output
lists the folders that Tessera searches. Tessera uses its built-in settings
when there is no configuration file.

On Linux and macOS, Tessera checks `~/.config/tessera` first if it exists. On
Linux, the next user location follows `XDG_CONFIG_HOME`. On macOS, it uses
`~/Library/Application Support/org.tessera.Tessera`. On Windows, the user
location is `%APPDATA%\Tessera\config`. System locations follow the user
locations. Use the paths from your own check before you create files.

The configuration folder holds settings and user layouts. The data and cache
folders serve other purposes. Tessera saves restorable session layouts in its
cache. See the [path reference](../MIGRATION.md#configuration-data-and-cache-paths)
for platform paths and environment overrides.

To inspect the stock file, run `tessera setup --dump-config`. It prints an
example that includes the built-in defaults and comments about available options.

## Change one setting

1. Open the active `config.kdl` in a text editor. If there is no configuration
   folder, choose the user folder for your platform from the search list and
   create it. If there is no `config.kdl` file, create it in that folder.
2. Add or update this option. It makes Tessera show the server
   machine's hostname in its terminal window titles.

   ```kdl
   window_title_hostname true
   ```

3. Save the file. Run `tessera setup --check` again and check its output for
   file errors. Start a new session when a setting requires it.

To change settings inside a session, press **Ctrl+Space**, then **Alt+c**.
Use Settings to change a value, then save it if you want to keep it in the
configuration file. The screen reports settings that require a restart.

You can use a separate file to try a setting. For example, save the line above
as `preview.kdl` in your current directory. Run these commands to check and use
that file.

```sh
tessera --config ./preview.kdl setup --check
tessera --config ./preview.kdl --session tessera-preview
```

Choose an unused session name. `--config` selects a file for that command.
`--config-dir` selects a folder, which usually contains `config.kdl`, `layouts`,
and `themes`. An explicit file takes precedence over `config.kdl` in the folder.

## Diagnostic and plugin storage

Tessera rotates its application log at 16 MiB and keeps one previous file.
With `--debug`, the shared log directory keeps terminal traces for up to 16
pane IDs. Sessions with the same pane ID write to the same trace. Each trace
has a current file and at most one previous file, each capped at 4 MiB. The
debug writer can drop trace data when its queue fills so terminal output can
continue.

Background cleanup reclaims unused native plugin caches whose ownership Tessera
can establish after 30 days. It also reclaims the oldest of these caches when
storage exceeds 64 entries or 128 MiB. A running component keeps its storage
available. Cleanup can remove abandoned temporary component data with an
ownership lease last updated at least seven days ago. Tessera keeps up to 10
release-note display markers, prioritizing the current version and then higher
version numbers.

## Choose a layout

A **layout** describes the placement of panes and interface elements when a
session or tab opens. Set `default_layout` in `config.kdl` to choose a stock
interface for new sessions.

| Value | Interface |
| --- | --- |
| `sidebar` | Sidebar with the session, tab and pane tree. This is the default. |
| `tab-bar` | Top bar with angled tab separators. |
| `tab-bar-simple` | Top bar with plain separators. |

For example, set this value. Open a new session to see it.

```kdl
default_layout "tab-bar-simple"
```

### Preview a layout

Use an option at startup to try a layout for one new session. Omit the option
when you next want to use the default layout again.

```sh
tessera --new-session-with-layout tab-bar
```

To inspect a stock layout or the arrangements it can swap between, run these
commands from your shell.

```sh
tessera setup --dump-layout sidebar
tessera setup --dump-swap-layout sidebar
```

### Write a layout with two panes

Save this example as `two-panes.kdl` in your current directory. The tab template
adds a sidebar to each tab. `children` identifies where the tab's panes go. The
first tab starts with two panes, one above the other.

`split_direction="vertical"` places panes side by side. A horizontal split
places one pane above the other. A fixed `size` counts columns for a vertical
split or rows for a horizontal split. A percentage such as `size="30%"` uses
a share of the available space along that direction.

```kdl
layout {
    default_tab_template {
        pane split_direction="vertical" {
            pane size=22 borderless=true {
                plugin location="sidebar" {
                    contextual_help true
                }
            }
            children
        }
    }
    tab name="Work" {
        pane split_direction="horizontal" {
            pane name="Commands" focus=true
            pane name="Logs"
        }
    }
}
```

Run `tessera --new-session-with-layout ./two-panes.kdl` to open the file in a
new session. To use it as your default, save the file in the `layouts` directory
of your configuration folder. Set this line in `config.kdl`. If the file has a
`default_layout` line, replace it.

```kdl
default_layout "two-panes"
```

Start a new session to use this default. It starts with the **Work** tab and
the two named panes. When you create a new tab with **Ctrl+Space**, then **c**,
the template adds the sidebar to the new tab. The two named panes belong to
the **Work** tab.

To add tabs from a layout file to a session that is active, run
`tessera --layout ./two-panes.kdl` from a terminal pane in that session.
A swap layout rearranges panes in the current tab. Press **Ctrl+Space**, then
**Space** or **Shift+Space**, to change the swap layout when one fits the tab.

An override can replace the session's tabs and close panes or tabs that the
new layout does not use. The `--apply-only-to-active-tab` option restricts the
change to the active tab. Panes can still close unless the retention options
keep them. Save your work before an override. Read the options with
`tessera action override-layout --help`.

### Save the arrangement from a live session

1. Press **Ctrl+Space**, then **Shift+o**, to open the layout manager.
2. Press **Esc** to leave the filter field. If the field has text, the first
   press clears it. Press **Esc** again to leave the filter field.
3. Press **n** to make a layout from the current session.
4. Use **Tab** to choose the current tab or all tabs. Use **r** to change the
   name. Press **Enter** to confirm the name, then **Enter** to save.

This writes a reusable layout. You can use it to start another workspace. A
[saved session](workspaces.md#detach-reconnect-or-restore-a-session) is a separate
record. You can attach to it after that session stops.

## Set a shortcut or theme

A **key binding** connects a key to one or more actions. A **keymap** is the
set of bindings for a mode. Run `tessera setup --dump-keybinds default` to see
the complete stock bindings and the mode for each key. This example
moves the stock new-tab action from **c** to **F8** in command mode.

```kdl
keybinds {
    tmux {
        unbind "c"
        bind "F8" {
            NewTab
            SwitchToMode "Normal"
        }
    }
}
```

If your file already has a `keybinds` block, put these rules in its `tmux`
block. `unbind "c"` removes that key from this mode only. To change the action
on a key and keep that key, add a `bind` for the same key in the same mode.
If an `unbind` for that key exists in that mode, remove it. The other stock
bindings stay available.

Save the file. In a session with these settings, press **Ctrl+Space**, then
**F8**, to create a tab. **Ctrl+Space**, then **c**, no longer creates a tab.
If you try the old chord first, press **Esc** before you try the replacement.
Use [Keyboard shortcuts](keyboard.md) for the stock mode keys. For custom
layouts, see [help on the sidebar or top bar](../contextual-keybinding-help.md#configuration).

Use `theme "classic"` to choose Tessera's built-in Classic colors. If you set
`theme`, it selects one theme for the session. If you omit it, Tessera can
follow the host terminal's light or dark appearance. Use Settings to inspect
the themes available to your session.

## Configure the shell and editor

New terminal panes use your environment's default shell unless you set
`default_shell` to an installed shell. To change the editor that opens your
scrollback, set `scrollback_editor` to an installed editor. Otherwise Tessera
uses the editor from `EDITOR` or `VISUAL` when available.

When Tessera copies text from a pane, it can send the host terminal an OSC 52
clipboard sequence. The host terminal must accept clipboard writes. To use a
local clipboard utility instead, set `copy_command` to a command installed on
the machine where the session runs. That command receives the text on its
standard input. For other clipboard options, inspect `tessera setup --dump-config`.

Prompt navigation uses a separate form of shell integration. See
[prompt markers](keyboard.md#navigate-by-shell-prompt-or-copy-command-output).

## Name the initial pane in a new tab

Set `default_pane_name` in `config.kdl` to name the only content pane in a new
tab. The count excludes the sidebar, top bar, startup tips, release notes, and
setup wizard. A terminal application such as Yazi can supply a title while it
runs. Clearing the application title brings back the generated name. An
explicit or manually chosen pane name takes precedence. Omit the setting to
keep the usual pane names.

```kdl
default_pane_name "shell{n:02}"
```

This produces `shell01`, `shell02`, and so on. Use `{n}` for an unpadded
number or `{n:03}` for a minimum width of three digits. Padded widths from
1 to 64 are supported. The sequence starts at 1 for each running session
and advances when a pane receives a numbered name. Closing a tab or editing
the template does not reset the sequence. When a stopped session is restored,
its panes keep their saved names and numbering starts at 1 again. A new pane
can therefore receive the same name as a restored pane. Applications can supply
a fresh title after restoration.

Saved generated names can still follow names supplied by a reapplied layout.
An explicit layout name applied to such a pane takes precedence over application
titles in the running session. If you save and restore the pane, the saved
layout name becomes the fallback for application titles. Panes created with
explicit names and panes renamed manually retain their names. Tessera v0.3.0 can read
pane names in newly saved layouts from the shared contract-2 cache. See
[saved pane names when rolling back Tessera](../MIGRATION.md#saved-pane-names-when-rolling-back-tessera)
for v0.3.5 cache files and what happens when an older version saves again.

Use `{date}` for the UTC date in `YYYY-MM-DD` format. For example,
`default_pane_name "work-{date}-{n}"` can produce `work-2026-12-29-1`.
Plain text works too, and `{{` and `}}` insert literal braces. An invalid
template falls back to the usual pane name and logs the configuration error.
The setting applies to future tabs, so existing panes keep their names.
