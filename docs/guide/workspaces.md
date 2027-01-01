# Workspaces

[User guide](README.md)

A session holds the tabs and panes for a task. A terminal pane runs a shell or
another program. A tab gives you a separate view of its own panes within the
same session.

## Choose an interface

The default `sidebar` layout puts the session tree at the left. It shows
sessions, their tabs, and the panes in each tab. Two other built-in layouts put
tabs at the top. `tab-bar` draws tabs with angled separators. `tab-bar-simple`
uses plain separators. Both layouts use the same [keyboard shortcuts](keyboard.md)
as the sidebar.

To try the simple top bar in a new session, run this command.

```sh
tessera --new-session-with-layout tab-bar-simple
```

To make a layout your default, see [Configuration](configuration.md#choose-a-layout).

### Use the sidebar

1. Click the sidebar, or focus the pane at the left edge. From that pane, press
   **Ctrl+Space**, then **Left** or **h**, to focus the sidebar.
2. Press **Up** or **Down** to move between entries. Press **Tab** to select the
   next session and skip its tabs and panes.
3. Press **Enter** to open the selected session, tab, pane, or Status view.
   Press **Right** or **l** to return directly to a terminal pane.

While the sidebar has focus in normal mode, **r** renames the selected live
entry. **c** creates a tab in that entry's session. Press **Shift+Tab** to
collapse or expand the sidebar. See the [sidebar reference](../sidebar.md) for
selection, sizing and collapse options.

### Open the session navigator or Status

With a content pane focused, press **Ctrl+Space**, then **o**, to open the
session navigator. Use it to find and switch to another session or open an
entry in its tab and pane list.

Status shows items associated with activity in panes. Tracked events can show
where a command finishes or where a program needs input. From a content pane,
press **Ctrl+Space**, then **i**, to toggle the session manager. When the Status
tab is visible, clear any search and press **Tab** to switch from Sessions to
Status.

The sidebar has a separate Status entry. Select it and press **Enter**, or click
it, to open Status directly. Focus a content pane and press **Ctrl+Space**,
then **Shift+v**, to watch that pane for command completion or quiet output.
Press the same keys again to turn off that watch.

## Arrange the panes in a tab

A **tiled pane** shares space with the other panes. All tiled panes divide the
available area. A **floating pane** opens over the tiled panes. A **stack** puts
panes in the same area with one expanded pane and titles for the other panes.

With a content pane focused, use the following keys after **Ctrl+Space**.

| Then press | To do this |
| --- | --- |
| **v** or **s** | Add a tiled pane to the right or below. |
| **a** | Add a floating pane. |
| **f** | Show or hide floating panes. Tessera creates one if the tab has none. |
| **Shift+f** | Change the focused pane between tiled and floating. |
| **Shift+s** | Add a pane to a stack. |
| **z** | Toggle fullscreen for the focused pane. |
| **Shift+z** | Toggle fullscreen that also hides the interface. |
| **Space** or **Shift+Space** | Select the next or previous swap layout. |

A **swap layout** rearranges the panes in the current tab. Use a swap layout
that fits the number of panes. See
[Configuration](configuration.md#preview-a-layout) to inspect the stock choices.

From a content pane, use **Ctrl+Space**, then **x**, to close that pane. Use
**Ctrl+Space**, then **Shift+x**, to close its entire tab. If you close a
terminal pane, its program stops. If you close the last tab, the session ends.

## Share a live session

A **client** is a view connected to a session. For example, two terminal windows
can connect to the same session. Each shows the same panes and programs. From
a second terminal, use `tessera attach tessera-demo` to connect as another client.
Use `tessera watch tessera-demo` for a read-only view. See
[Command line and remote sessions](command-line.md) for more ways to connect.

## Detach, reconnect, or restore a session

| What you want | What Tessera does |
| --- | --- |
| Leave while programs continue | Focus a content pane and detach with **Ctrl+Space**, then **d**. Use `tessera attach tessera-demo` to return to the live session. |
| Return to a different session after a connection loss | Enable `reconnect_to_previous_session`. If you used another available local session in the same client, Tessera can switch to it. See [Return to a previous session](../session-reconnection.md). |
| Restore a session that ended | Attach to its saved entry. Tessera restores a saved layout and starts new processes. Save work inside your programs before you end the session. |

Tessera closes a tab when its last selectable content pane closes, even after
you detach. A command pane held open at its exit status still counts as content.
The sidebar and automatically opened startup panels do not keep a tab open.
Other tabs continue to run. When the last tab closes, the session stops and
disappears from the running list, even if a watcher is still connected.
Automatically opened startup panels are left out of saved layouts.

To find saved sessions, run `tessera list-sessions`. A saved session that stopped
shows `EXITED`. Run `tessera attach tessera-demo` if that is the saved session
name. Tessera can wait for **Enter** before it runs a saved command. Check the
command first.

Tessera keeps 50 stopped sessions per socket namespace by default.
When that limit is exceeded, background cleanup removes the least recently
used saved layouts and any saved pane contents. Cleanup runs at server startup,
on orderly shutdown, and every 15 minutes while a server stays running.
Attaching to a session or saving it explicitly refreshes its recency.

Set `saved_session_limit` in `config.kdl` to a value from 1 to 250. The most
recently initialized server sets the limit for all sessions in that namespace.
A server that starts without this setting resets the limit to 50. The default
socket configuration has its own namespace. To share a limit when setting
`TESSERA_SOCKET_DIR`, use the same absolute path for each session. Relative paths
resolve from the working directory where you launch Tessera. Records from older
versions that grouped sessions by a relative path stay in their original
namespace because those records lack the launch directory.

Cleanup protects running sessions and older entries whose socket directory
Tessera cannot determine. Tessera can reclaim abandoned session metadata and
index entries once it verifies the session has stopped and has no saved layout.
The 24-hour threshold uses the retention lease timestamp, or the index's
last-use timestamp for older sessions without a lease. Cleanup also preserves
recent index entries.

To stop a running session from another terminal, use `tessera kill-session`
with its exact name. This ends its programs. To remove a stopped session's
saved record, use `tessera delete-session tessera-demo`. This example removes
the record for `tessera-demo` only. Use [Troubleshooting](troubleshooting.md)
if the session you expect does not appear.

## Create a separate workspace for a Git branch

A Git **worktree** is another directory with files from the same Git repository.
Tessera can start a new session in a worktree so you can use a separate branch
while you keep the original workspace.

1. Start the source session in a Git repository with at least one commit.
2. With a content pane focused, press **Ctrl+Space**, then **Ctrl+g**, to open **Git worktrees**.
   Press the displayed help key, **F1** with stock bindings, to see the
   shortcuts for the current list or prompt.
3. Press **n**, enter a branch suffix, and press **Enter**.

Tessera creates a new branch from the source session's current commit and opens
the worktree session. Uncommitted changes stay in the source worktree. When you
stop the session, Tessera keeps its directory and branch. See
[Git worktree sessions](../git-worktrees.md) for safe removal and recovery.
