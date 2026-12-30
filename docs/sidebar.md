# Sidebar

The sidebar is the default interface for running sessions, tabs, and panes. Start
it explicitly from the command line.

```sh
tessera --new-session-with-layout sidebar
```

The bundled layout keeps the sidebar when you create a tab. To select the sidebar
explicitly in your configuration, use `default_layout "sidebar"`.

## Navigation

With the stock TMUX bindings, press **Ctrl+Space**, then **h** or **Left** to focus
the sidebar. Up/Down pane movements, including custom bindings, move
through its entries. The Normal-mode shortcut popup shows physical keys bound
to a single `MoveFocus` action up or down. Right moves focus back into the
content panes. In normal or
locked mode, Up/Down and `j`/`k` move through entries. The hierarchy stays expanded;
Left or `h` leaves it unchanged. Right or `l` returns to content. Home/End and PageUp/PageDown navigate longer lists.

In normal or locked mode, Tab selects the next session in the displayed order,
skipping tab and pane children, including in the compact rail. From a child entry it
advances past that entry's owning session. Repeated presses wrap from the last
session to the first. From Status, or after the selected session disappears, Tab
selects the first session. With one session it stays on that session; with none it
stays on Status. Tab changes only your selection: press Enter to activate it.
Each attached client keeps its own selection.

These local navigation keys apply when the key reaches the focused sidebar.
Configured Normal and Locked bindings take precedence. Tab in a terminal pane
retains its application behavior. Rename prompts, text-entry modes and modal
dialogs keep their existing input handling.

Enter on a session, tab, or pane moves focus to that destination. Enter on the
Status action opens the full session manager on its Status tab, including when
Status is empty or attention is disabled. This also works in the compact
sidebar. Navigating alone does not open a tooltip.

The `initial_view "inbox"` configuration value opens Status directly, even
when attention tracking is disabled.

## Manage sessions, tabs, and panes

These stock shortcuts apply with sidebar focus in Normal or TMUX mode.

| Key | Action |
| --- | --- |
| **n** | Start a new session in the hosting session's startup directory with an automatically generated name. |
| **o** | Open the Session Manager on its Sessions tab. |
| **Ctrl+g** | Enter a branch suffix and start a Git worktree session under the session hosting the sidebar. |
| **c** | Create a tab in the session that owns the selected row. |
| **p** | Create a tiled content pane in the selected tab or the tab that owns the selected pane. |
| **r** | Rename the selected live session, tab, or pane. |
| **d** | Ask to close the selected live session, tab, or pane. |
| **Shift+Space** | Show the available shortcuts in the current mode. |

Worktree creation requires Git and a hosting session started in a non-bare
repository with at least one commit. See the [Git worktree guide](git-worktrees.md).
By default, **Shift+Space** opens help even if your Normal keymap binds it.
Custom Normal bindings take precedence over the other management shortcuts.
A custom `toggle_key` takes precedence over sidebar-local shortcuts in Normal
mode, including **Shift+Space** when you assign it to the width toggle.
If you assign an otherwise unbound **Alt+PageDown** or **Alt+PageUp** to the
width toggle, that key still changes width while sidebar help is open. It
returns to paging when a content pane has focus and help is shown there.

Creating a tab or pane keeps keyboard focus in the sidebar. You can target a tab
in another live session from the same sidebar. Rename opens with the target's
current name. Press Enter to confirm a rename or close, or Esc to cancel.
Status and unavailable entries cannot receive selection-based commands. A session
must publish its stable identity. Creating a pane, renaming, and closing also
require a current session manifest. If a session restarts while a prompt is open,
select the item again.

The sidebar tracks each command's result. If you start another command for the
same session while a change is pending, Tessera can still show an error from
the earlier command. Reopen sidebar help if Tessera cannot show the updated
session information. If Tessera cannot tell whether a command completed, check
for the change before trying again.

In TMUX mode, **j** or **Down** selects the next item, **k** or **Up** selects
the previous item, **l** or **Right** returns to content, and **Enter** activates
the selection. These stock bindings return to Normal mode after running.
Press **Esc** to return to Normal mode without running a sidebar action.
Custom bindings for these approved actions take precedence over an overlapping
sidebar key. The ordinary TMUX shortcuts for pane splits and other terminal
commands resume when focus returns to a content pane.

Help keeps keyboard focus in the sidebar. If your terminal sends **Shift+Space**
as **Space**, use the stock **Ctrl+Shift+Space** toggle or
[configure a different help key](contextual-keybinding-help.md#configuration).

The sidebar **r** action and the stock content shortcuts open the same tab and
pane rename dialog. In the dialog, press **Enter** to save or **Esc** or
**Ctrl+c** to cancel. The selected tab or pane keeps its name while you edit.
Sidebar **r** requires a name. To clear a custom name, open the dialog from
content, clear the field, and press **Enter**. Adding custom actions to a rename
mode or remapping its save or cancel keys keeps the content shortcut in the
inline editor.

When you rename a session from content, a small cue shows the proposed name
even when the sidebar is collapsed or pane frames are hidden. **Enter** saves
the name. The stock **Esc** and **Ctrl+c** bindings cancel the session rename.

## Status and row indicators

The framed panel has a full-width mode header using the same mode colors as the
horizontal bars. Its `‹` control collapses the sidebar. The Status action has a `›`
marker and separate counts below it:

```text
Status:
  1 working
  5 running
```

Working counts unmuted panes actively working, including remote panes. Running
counts local sessions, including the current session and detached sessions.
A separate warning reports items needing input. Working shows `-` while attention
tracking is disabled or its first update is pending. Running stays available.
Clicking the Status label or either count opens the full Status view. The Sessions
heading shows the number of running local sessions. These controls stay pinned while
the hierarchy scrolls. Below them, the tree lists running sessions, including detached
sessions, with tabs and content panes underneath. UI
bars themselves are omitted from the pane list. `*` marks the current session,
active tabs, and their focused panes; inactive tabs’ remembered pane focus is not
marked. Panes needing input use `!`. A full-row background marks the navigation
selection; active locations and urgency remain visible through `*` and `!`.
The frame accent indicates keyboard focus.

The sidebar and full session manager use the same session-tree, navigation-target,
and attention rules. An entry whose attention state is Working has an animated
marker beside its name. The animation continues without new pane-title or terminal
output updates, including after switching or attaching to a session. It stops when
the entry stops working or becomes muted; entries needing input retain their urgency.

## Collapse and configuration

While the sidebar is focused in normal or locked mode, Shift-Tab toggles between the default
22 columns and a 4-column rail. You can also click the expanded header’s `‹` or the
compact mode indicator to toggle. Compact mode shows a bracketed mode letter such as
`[N]│`, followed by the same counts:

```text
s:
1w
5r
```

Counts above 99 use `+w` or `+r`; expand the sidebar for exact values. Disabled or
pending attention tracking shows `-w`. Session and tab initials with one-based indices
follow the Status block. Pane entries are hidden,
and gaps separate sessions. Three cells hold each label; the fourth draws the right
boundary. Enter keeps the same activation behavior.

Working entries use a spare label cell for the animation. When the label fills all
three cells, its underline animates instead, preserving the session or tab identity.
Simplified UI uses ASCII spinner frames. Hidden views and views with no visible
working entries do not run an animation timer.

Mouse controls follow the pane click preference: with the default
`mouse_click_through false`, first click to focus the sidebar, then click the control.
With `mouse_click_through true`, a control also acts on the click that focuses it.

The pane width is shared by attached clients. Each client keeps its own selection and
scroll position. A width request that cannot fit preserves the existing layout.

The `sidebar` alias can be configured in your `plugins` block:

```kdl
plugins {
    sidebar location="tessera:bars" {
        role "sidebar"
        width "30"
        collapsed_width "4" // default; 3 keeps the legacy rail without a boundary
        toggle_key "Shift Tab"
    }
}
```

`width` is the default expanded width in terminal columns. It defaults to `22`
and accepts values of at least `5`; missing, invalid, or smaller values use `22`.
The sidebar applies it when its pane opens, including in newly created tabs,
and uses it again when expanding from the collapsed rail.

`toggle_key` changes the local collapse shortcut. Plain Tab is reserved for session
selection, so an older `toggle_key "Tab"` setting uses Shift-Tab for collapse.
Other configured collapse keys, the header controls and the `sidebar_toggle` plugin
message continue to work. Shift-Tab does not navigate backward between sessions.

With the bundled `sidebar` layout, the configuration above is enough to use
30 columns. Its initial layout size of 22 does not need to be edited. This sets
the opening and expansion target; live configuration resizing is not guaranteed.
Terminal size changes and automatic relayout can apply the layout's initial width
again. Collapse and expand the sidebar to reapply the configured target.

To compose your own layout, place the sidebar at the left of a vertical split. Keep it
borderless (the plugin draws its own frame) so fullscreen content and floating panes
respect the space it reserves:

```kdl
layout {
    default_tab_template {
        pane split_direction="vertical" {
            pane size=22 borderless=true {
                plugin location="sidebar"
            }
            children
        }
    }
    tab {
        pane focus=true
    }
}
```

The sidebar applies the configured width after opening even if the layout's initial
size differs. Use the area beside it for tiled, stacked, or floating content panes.

## Automatic collapsed opening

To open the sidebar collapsed on narrow terminals, add an optional column threshold:

```kdl
plugins {
    sidebar location="tessera:bars" {
        role "sidebar"
        auto_collapse_below "80"
    }
}
```

This example opens the compact rail below 80 columns. At exactly 80 columns or above,
it preserves the existing opening state. The threshold uses the full terminal area,
including the sidebar, rather than only the columns left for content. It depends on
available columns, so it also works when connecting over SSH from a phone.

The option is off by default. Omit it or set it to `"0"` to disable it; invalid values
are ignored. The rule is evaluated when a sidebar first opens for a client, including
new sessions, new tabs, and newly attached clients. It waits until terminal dimensions
are available. Later resizes and metadata updates do not undo a manual keyboard,
mouse, or pipe toggle. A new opening or reattachment can evaluate the rule again.

Sidebar widths and collapse state are shared within a session. The effective full
terminal area follows the smallest participating attached client, so a narrow phone
attachment can collapse the sidebars for wider clients too. A wide attachment does
not force an already collapsed sidebar to expand.

## Testing a development build

For a debug build of the application and bundled components, run:

```sh
cargo build --bin tessera
```

Then start a fresh server session with `target/debug/tessera --new-session-with-layout sidebar`.
Existing servers keep the plugins they loaded at startup.

The sidebar is linked into the executable as a native Rust component. Cargo rebuilds
it together with the application when its source changes.

The development profile also optimizes the KDL dependency: parsing the bundled
themes and configuration otherwise adds seconds to debug-build startup.

Run the sidebar integration checks serially because their inventories include all
sessions created by the test process:

```sh
TESSERA_TEST_SERIAL=1 cargo test -p tessera-integration-tests --test sidebar \
    --test sidebar_dynamic \
    --test sidebar_peer_inventory \
    -- --test-threads=1
```

The performance checks require startup within 1.5 seconds and the final selection
after a 33-key burst through a 12-tab, 36-pane hierarchy within 500 milliseconds.
They also measure 64 individual arrow-key movements at 256×66 across periodic
refreshes, requiring 95% of the visible selection updates within 50 milliseconds.
That check parses each incoming frame incrementally so terminal history replay
does not inflate the input-to-display measurement.

The dynamic checks also exercise those individual-arrow timings while an agent is
working in a long hierarchy. They verify that markers keep advancing without new
status updates and that switching preserves the source session and agent.

The peer-inventory check enables saved metadata and background plugins. It verifies
that internal UI plugins stay out of the tree after activating a sidebar entry.

Run the native animation checks separately:

```sh
cargo test -p bars animation_
cargo test -p session-manager
```

These check cached-frame reuse, timer lifecycle, and the absence of inventory,
preview, focus, or geometry requests during sidebar animation ticks.

## Git worktrees

The sidebar groups running worktree sessions beneath their parent session. The
expanded sidebar marks them with a `[wt]` indicator. The relationship survives
parent renaming. If the parent is unavailable, the expanded sidebar shows its
recorded name next to the worktree session. In the Session Manager’s **Sessions**
tab, press **Ctrl+g** to create, open or remove worktrees. Closing a live worktree
session from the sidebar stops the session and preserves its managed worktree and
branch.
[Learn more about worktree sessions](git-worktrees.md).
