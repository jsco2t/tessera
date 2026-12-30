# Keyboard shortcuts

[User guide](README.md)

These are the stock Tessera shortcuts. In **normal mode**, most keys go to
the program in your pane. **Ctrl+Space** enters **command mode**, also called
**TMUX mode**. Release the keys, then press the key for the action. This mode
is part of Tessera and requires no separate tmux application.

A plus sign between key names means to press those keys together. When a
shortcut says **then**, release the first keys before you press the next ones.

With a content pane focused, press **Ctrl+Space** twice to send **Ctrl+Space**
to the program. Press **Esc** to cancel command mode. The built-in layouts
show the available commands when you enter this mode.

## Help for the current mode

Press **Ctrl+Shift+Space** to show or hide the shortcut list. The list shows
the keys for the current mode and your current keymap. Use **Alt+PageDown** or
**Alt+PageUp** to move between pages when those keys are free. In Normal mode,
if either unbound key is assigned to the focused sidebar’s width toggle, it
changes the width while help is open. You can also use the page controls in the
list. Click an actionable shortcut to run it.
If your terminal distinguishes **Shift+Space** from **Space**, press
**Shift+Space** with sidebar focus to show its available shortcuts in Normal or
TMUX mode. Use the manual help toggle above if you assigned **Shift+Space** to
the sidebar's Normal-mode width toggle. Use the listed keys to manage or
activate the selected item.
Focus a content pane before using the pane, tab, and session commands below. See the
[sidebar management keys](../sidebar.md#manage-sessions-tabs-and-panes) for
commands that act on the sidebar selection.

Help does not take focus from your pane. If the shortcut does not arrive, see
[Troubleshooting](troubleshooting.md) and [contextual help settings](../contextual-keybinding-help.md).

## Pane commands

First press **Ctrl+Space**. Then use a key from the table.

| Then press | Action |
| --- | --- |
| **h**, **j**, **k**, **l**, or an arrow key | Move focus left, down, up, or right. |
| **Alt+h** or **Alt+l** | Move left or right. At an edge, move to the adjacent tab when available. |
| **w**, **Shift+w**, or `;` | Cycle focus, focus the next pane, or return to the last focused pane. |
| **v**, `\|`, or **%** | Add a pane to the right. |
| **s**, **-**, or **"** | Add a pane below. |
| **Alt+n** | Add a pane without an explicit direction. |
| **a**, **f**, or **Shift+f** | Add a floating pane, show or hide floating panes, or change the focused pane between tiled and floating. |
| **Shift+s** | Add a pane to a stack. |
| **Shift+g** or **Shift+i** | Change how stack titles appear, or pin and unpin a floating pane. |
| **z** or **Shift+z** | Toggle fullscreen or fullscreen without the interface. |
| **Alt+z** or **Alt+b** | Show or hide pane frames, or show or hide the sidebar or top bar. |
| **x** | Close the focused pane. |
| **.** | Enter a name for the focused pane. |
| **u**, **g**, or **Shift+v** | Mute the pane, ignore its output for attention, or watch its activity. |
| **Alt+p** or **Alt+Shift+p** | Toggle the pane in a group or toggle group marking. |

## Tab commands

First press **Ctrl+Space**.

| Then press | Action |
| --- | --- |
| **c** | Create a tab. |
| **n**, **p**, or **Tab** | Open the next tab, previous tab, or last active tab. |
| **1** through **9** | Open a tab by number. |
| **Shift+h** or **Shift+l** | Move the active tab left or right. |
| **Space** or **Shift+Space** | Select the next or previous swap layout. |
| **,** | Enter a name for the current tab. |
| **b**, **{**, or **}** | Move the focused pane into a new tab, the tab to the left, or the tab to the right. |
| **Shift+j** | Toggle input to all panes in the active tab. |
| **Shift+u** | Mute or unmute the active tab. |
| **Shift+x** | Close the current tab. |

The next and previous tab actions wrap at the two ends of the tab list. The
brace keys also wrap and need at least two tabs. **b** needs another selectable
pane in the current tab unless the focused pane belongs to a stack.

## Resize and move panes

Press **Ctrl+Space**, then **r**, to enter resize mode. Use the arrow keys or
**h**, **j**, **k**, and **l** to extend an edge. Hold **Shift** with the letter
to shrink toward that edge. Use **+** or **-** to change the overall size.

Press **Ctrl+Space**, then **m**, to enter move mode. Use the arrow keys or
**h**, **j**, **k**, and **l** to move the pane in that direction. Press **Esc**
or **Enter** to leave resize or move mode.

## Read and search terminal output

**Scrollback** is older output that a terminal pane keeps after it moves out
of view. Press **Ctrl+Space**, then **[**, to enter scroll mode. Use the arrow
keys to move by a line. Use **PageUp** or **PageDown** to move by a page.
From scroll mode, **q** or **Esc** returns to live output and normal mode.

In scroll mode, **Ctrl+u** and **Ctrl+d** move up and down by half a page.
**Ctrl+b** and **Ctrl+f** move by a full page. **g** and **Shift+g** move to the
start and end of the available output.

1. Press **Ctrl+Space**, then **/**, to enter search text.
2. Type the search text and press **Enter**.
3. Press **n** for the next result or **p** for the previous result.
4. Press **Esc** to return to scroll mode. Press **q** to return to live output.

While you search, **c** changes case sensitivity, **w** changes wrap behavior,
and **o** changes whole-word matching. To open the scrollback in an editor,
press **Ctrl+Space**, then **e**. See [Configure the shell and editor](configuration.md#configure-the-shell-and-editor).

### Navigate by shell prompt or copy command output

Your shell can emit **prompt markers**, special terminal sequences that
identify a prompt and the boundaries of a command's output. These actions need
shell integration that emits the markers in the pane. Tessera supports OSC 133
markers. Ordinary scrollback and text search work without these markers.

- In scroll mode, press **[** or **]** to go to the previous or next prompt.
- In scroll mode, press **m** to select the command output at the scroll position.
- In scroll mode, press **c** or **y** to copy the last command's output. Both
  return to normal mode. **y** also returns the view to live output. The copy
  action uses Tessera's clipboard configuration.

If the prompt or output action has no effect, check whether your shell emits
prompt markers in that pane. For a shell over SSH, check the shell on the
remote machine. See [the clipboard and shell settings](configuration.md#configure-the-shell-and-editor).

### Copy a text selection

Drag over text in a terminal pane to select it. When Tessera handles the
selection and `copy_on_select` is enabled, releasing the mouse copies the
text. To copy a Tessera selection from the keyboard, press **Ctrl+Space**,
then **Shift+c**.

After automatic mouse copying, **Clipboard write sent** means Tessera sent an
OSC 52 clipboard request to the host terminal. For a configured copy command,
**Copied to clipboard** can appear if Tessera writes the selection to the
helper's input and the helper exits successfully within two seconds of accepting
the copy on mouse release. The copy can still finish after that window.
Tessera allows up to five seconds for the write after the helper starts. The
helper can stay running to own the clipboard after the write finishes.

## Session and utility commands

First press **Ctrl+Space**. Then use a key from the table.

| Then press | Action |
| --- | --- |
| **o** | Open the session navigator. |
| **i** | Toggle the session manager. When the Status tab is visible, clear any search and press **Tab** to switch tabs. |
| **Ctrl+g** | Open Git worktrees. From Session Manager’s **Sessions** tab, press **Ctrl+g** directly. |
| **Alt+a** | Go to the next pane that needs attention. |
| **Shift+v** | Toggle the activity watch for the focused pane. |
| **Shift+r** | Enter a new session name. |
| **Shift+Tab** | Switch to the previous session or the next running session if there is no previous one. |
| **Ctrl+Left** or **Ctrl+Right** | Move back or forward in the client's session history. |
| **Alt+u** | Mute or unmute the session. |
| **Alt+c** | Open Settings. |
| **Shift+o**, **Shift+p**, or **Shift+a** | Open the layout manager, plugin manager, or About. |
| **Ctrl+Shift+i** | Open the developer tools. |
| **d** | Detach and leave the session running. |
| **q** | Quit or open the quit confirmation, according to your settings. |

The stock tab and pane rename shortcuts open a dialog with the current name.
Press **Enter** to save, or **Esc** or **Ctrl+c** to cancel. From the content
area, clear the field and press **Enter** to remove a custom name. Adding
custom actions to a rename mode or remapping its save or cancel keys keeps
the shortcut in the inline editor. In session rename mode, **Enter** keeps
the new name and **Esc** restores the previous name.

If you run Tessera inside a pane of another Tessera session, focus the pane
that contains the inner session. Press **Ctrl+Space**, then
**Alt+[**, to enter the inner session. From that session, press **Ctrl+Space**,
then **Alt+]**, to return to the outer session. Press **Ctrl+Space**, then
**Alt+f**, from the inner session to toggle fullscreen for its outer pane.

### Git worktrees

Use **Up** and **Down** to select a checkout. Press **Enter** to open or retry
opening a ready worktree. Press **n** for **New worktree branch**, type the
suffix, and press **Enter**. Use **Backspace** to edit the suffix or **Esc** to
cancel the prompt.

From the parent session or another session in the same worktree family,
select the running worktree in **Sessions** and press **Delete**, then **y**,
to stop it and keep the checkout and branch. In **Git worktrees**, select the
stopped worktree and press **Delete** for **remove checkout**. Check the target
at the confirmation, then press **y** to remove the checkout, branch and saved
session data, or **n** or **Esc** to cancel.

The worktree footer and help reflect the current view, input mode and keymap,
including changes after a config reload. If a control is marked **unavailable**,
return to your usual input mode. If a binding still blocks the control,
remove the conflict.

Press **F1** for the worktree shortcuts, or use the first usable function key
shown beside **all keys**. Press that same key to return from help. The displayed
cancel keys also cancel their prompts from help.

From the list, **Esc** returns to the previous Session Manager tab or closes
the view if you opened it with **Ctrl+Space**, then **Ctrl+g**. In **Sessions**,
use the displayed **Alt+g** fallback when a binding takes **Ctrl+g**.
See [Git worktree sessions](../git-worktrees.md).

### Remote sessions in the Session Manager

From a content pane, press **Ctrl+Space**, then **o**, to open the full Session
Manager. Press **F1** to see its keys. From **Sessions** or **Status**, press
**Ctrl+e** to open **Remote machines**. Press **Right** to focus the host list. Use **Up**
and **Down** to select a host and **Enter** to open it. Press **Esc**,
**Ctrl+c**, or **Ctrl+e** to close the host list.

Enter the exact session name and press **Enter** to focus **Attach**. Use
**Tab** and **Shift+Tab** to move between actions, then press **Enter** to
activate one. In the form, **Esc** or **Ctrl+c** clears a focused text field
with contents or goes back to the host list.

Press **Tab** to switch from **Status** to **Sessions**. Select or type the full
listed remote session name and press **Enter** to attach at its usual focus.
To show a session's tabs, select its row and press **Right**. To show a tab's
panes, select that tab and press **Right** again. Use **Up** or **Down** to
select a pane, then press **Enter** to open it in an SSH tab. You can also
press **Enter** on a tab that has a listed pane. If the tab has no panes
listed, refresh **Remote machines** with **Ctrl+e** or select the workspace
to attach at its usual focus. In **Status**, press **Enter** on a remote pane
to open it in an SSH tab.
See [the SSH workflow](command-line.md#use-a-workspace-on-another-machine).

For the full stock keymap, run `tessera setup --dump-keybinds default`.
To replace a stock chord, see [Set a shortcut or theme](configuration.md#set-a-shortcut-or-theme).
