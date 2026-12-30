# Contextual keybinding help

Press **Ctrl+Space** to enter TMUX command mode. The bundled sidebar and top
tab bars show an overlay with the current command bindings. Returning to
application input, entering a text-entry state, or leaving the view dismisses
the overlay. **Ctrl+Shift+Space** toggles help manually, including while a
terminal pane has focus.

Click or tap an actionable row to run its binding. Tessera waits for release
and checks that the binding is still current. Dragging scrolls the overlay.

## Configuration

The bundled `sidebar`, `tab-bar`, and `tab-bar-simple` layouts enable contextual
help. Set `contextual_help true` on the sidebar or tab bar entry used in a
custom layout to show help while a terminal pane has focus.

```kdl
plugins {
    tab-bar location="tessera:bars" {
        role "tab-bar"
        tab_style "simple"
        contextual_help true
        contextual_help_delay_ms 150
    }
}
```

Load this alias in your layout.

```kdl
layout {
    pane size=1 borderless=true {
        plugin location="tab-bar"
    }
    pane
}
```

While contextual help is visible, the free **Alt+PageDown** key advances by one
visible page and **Alt+PageUp** returns by one page. Pressing next on the final
page or paging in a single-page view leaves the page unchanged. Help advertises
available paging keys in the footer, moving a
paging hint into the title on narrow terminals to preserve pointer controls.
Wheel scrolling,
touch dragging, clicking commands, and the existing dismissal shortcut continue
to work between keyboard paging actions.

These built-in keys apply only to the current client's visible help. A key
explicitly bound in the current mode keeps its configured action and is not
advertised as a built-in paging key. In Normal mode, a focused sidebar's
configured width key also takes precedence over built-in paging. When focus
returns to content, the unbound chord is available for paging again. Use a
configured paging binding such as the
examples below if the Alt chords are already assigned. Bare PageDown/PageUp keep
their normal Scroll/Search actions. Closed help, key pass-through, captured live
views, and focused popups leave keyboard handling unchanged.

With a custom keymap, merge these example bindings into your existing
`keybinds` block to use **Ctrl+]** for manual help and optional command-mode
paging keys. The shortcut takes effect in modes where you bind it.

```kdl
keybinds {
    shared {
        bind "Ctrl ]" {
            MessagePlugin "tessera:bars" { name "contextual_help_toggle"; }
        }
    }
    shared_except "normal" "locked" "entersearch" "renametab" "renamepane" "renamesession" "prompt" {
        bind "Ctrl n" {
            MessagePlugin "tessera:bars" { name "contextual_help_next"; }
        }
        bind "Ctrl p" {
            MessagePlugin "tessera:bars" { name "contextual_help_previous"; }
        }
    }
}
```

The Ctrl+n/Ctrl+p paging keys above are optional examples. Choose keys that are
free in the resolved command-mode map. This example adds no paging bindings to
Normal application input. The built-in Alt+PageDown/Alt+PageUp chords still work
in a manually opened Normal reference, without assigning global keys. The overlay
also retains clickable `<`, `>` and `Hide` controls.

| Setting | Default on a custom pane | Meaning |
| --- | --- | --- |
| `contextual_help` | `false` | Enable the contextual overlay for terminal panes on this bar's tab. |
| `contextual_help_delay_ms` | `0` | Automatic show delay, clamped to 0–10000 ms. Invalid values use zero. Manual invocation is immediate. |

Open a new session to load layout and plugin alias changes. Keybinding reloads
are live. Help receives the newly resolved bindings and replaces the old click
targets.

## Reading and using help

Ordinary commands appear in deterministic categories, with navigation and creation first,
then pane/tab management, modes, scroll/search, session, miscellaneous and close
controls. Equivalent aliases share an entry when a bounded fingerprint is available;
oversized or non-JSON-native sequences remain separately visible without losing
shortcuts. Bindings with different action sequences remain distinct. Numbered tab bindings remain explicit. The labels distinguish
fullscreen from fullscreen without UI, floating visibility from embedding, and
detach from quit.

By default, **Shift+Space** opens the available sidebar shortcuts in Normal
or TMUX mode while the sidebar has focus. Use the help toggle described in
[Configuration](#configuration) if your terminal sends **Shift+Space** as
**Space** or your sidebar uses that chord as its Normal-mode width toggle.
In TMUX mode the list follows the sidebar's restricted set of commands,
including compatible custom bindings.
In Normal mode, help also shows physical keys bound to a single `MoveFocus`
action up or down. Sidebar-only hints are read-only when clicked.
With the stock keymap, **j** or **Down** selects the next item, **k** or **Up**
selects the previous item, **l** or **Right** returns to content, and **Enter**
activates the selection. These stock bindings return to Normal mode after
running. Use the physical keys shown in the sidebar list.
Moving focus out of the sidebar restores the ordinary shortcuts in the same
popup when you stay in TMUX mode. See the [sidebar management keys](sidebar.md#manage-sessions-tabs-and-panes).

Wide popups use two columns, preserving priority across the top row. Narrow
popups wrap keys and labels into a single column. Dimensions are clamped by the
host to the workspace viewport, without resizing terminal panes or adding a
permanent row. Existing themed text primitives use the active client theme,
including Nightfox. The popup stays below the top tab bar when the
workspace viewport permits it.

The footer shows the visible line range and total. Use wheel scrolling,
click-and-drag vertically, the clickable `<`/`>` controls, or the explicitly
configured paging bindings. All entries remain reachable. Tiny viewports that
cannot fit the frame show `+ Help`; enlarge the terminal to read the reference.
Paging is usable once there is room for the frame.
No font icons, function keys, Alt/Super remapping or horizontal scrolling are
required.

The overlay receives pointer events inside its rectangle; events outside retain
ordinary routing. Dragging out cancels pending activation. A second click is
ignored while an accepted sequence is executing. Click dispatch is best effort:
a mode/keymap/view change can cause the host to reject a stale request, and a
normal dispatcher error or terminating action can stop a sequence. No action is
replayed automatically.

The manual toggle closes an open or delayed overlay and suppresses automatic reopening for
the rest of that mode visit. A later explicit toggle can reopen it. Changing to
another command mode replaces the contents; Normal and text-entry modes are not
automatically obstructed. Missing metadata displays `Keymap not available yet`;
a known empty mode displays `No bindings in this mode`.

Physical SSH clients must forward mouse tracking for taps and drags to reach
Tessera. Actual ShellFish gesture translation and physical macOS/iOS keyboards
remain unverified until exercised on those clients; a local SGR-mouse integration
test cannot establish device behavior.

## Architecture and trust boundary

The sidebar and tab bar use the same native bars instance for contextual help.
The renderer and pointer state live in that instance. The server places the
overlay and verifies requests to run a shortcut.

The former executable-plugin keymap protocol was lossy: unsupported actions and
keys could be dropped, and some represented actions lost arguments. For example,
a Copy plus Normal transition lost Copy, plugin messages lost their details, and
F20 had no legacy key representation. The feature therefore introduced richer
metadata for complete discovery and accurate clicks.

The separately subscribed `ResolvedKeybinds(Option<KeybindsVec>)` event carries
native Rust metadata to components. Serialized click requests use a private
Serde/JSON adapter to preserve layout-constraint maps and nested action data without
changing ordinary action or persistent serialization. `Some([])` is a legitimate
empty map; `None` clears contextual entries. Existing `InitialKeybinds` behavior
remains intact.

A deliberate click sends a narrow `RunKeybinding` request containing the mode,
key and expected complete sequence. The host checks the acting client, actual
popup slot, active view/mode, and exact current binding, then runs the host's
original sequence through ordinary dispatch. It does not execute arbitrary
replacement actions supplied by the UI. Completion targets the persistent shared
instance so a mode transition closing the popup does not drop later actions.
Ambiguous legacy-action/new-binding payloads and malformed binding requests are
rejected without fallback.

Popup requests carry a mode visit nonce and originating client/tab/mode. The
controller rejects stale slots, including an older visit completing during a
new visit. Delayed help uses a client-scoped timer event; existing shared global
timer semantics are retained. The host rejects changed origins and honors pre-creation close/resize
requests before displaying a popup. Hidden bars do not open a second legacy
mode-hints overlay over opted-in contextual help.

Native components are trusted code linked into the application. They receive explicit
host services and component filesystem locations. Contextual help does not inspect
files, pane contents, scrollback, clipboard, environment, or credentials. The host's
clicked-binding operation requires the current built-in contextual popup and revalidates
its originating client, tab, mode and binding before executing it.

Labels contain safe operation names and selected semantic arguments such as
direction/tab number. Configured commands, paths, environment, bytes, plugin
values and arbitrary text are not displayed. Control/format characters are
sanitized and label work is bounded. Requests redact action arguments in Debug,
and codec errors use static messages. No help history or usage tracking is
persisted. These safeguards are not an audit of Tessera, its component runtime or the OS.

## Building and testing

Native components are linked from the Rust workspace. Build and verify the contextual
help behavior with:

```sh
cargo build --locked --bin tessera --no-default-features --features vendored_curl
cargo test -p bars --locked
cargo test -p tessera-integration-tests --test contextual_help --locked
```

Changing component state, metadata, or rendering code requires rebuilding the host
executable. Start a fresh server session to exercise the current code.
