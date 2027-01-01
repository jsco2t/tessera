#!/usr/bin/env python3
"""Verify shared tab and pane rename prompts in isolated Tessera sessions.

Run after building Tessera: python3 tests/tessera_context_menu_rename.py target/debug/tessera
The servers need permission to bind local IPC sockets.
"""

import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tempfile
import unicodedata

sys.dont_write_bytecode = True
from tessera_smoke import TerminalClient, wait_for


WIDTH = 120
HEIGHT = 32
TERMINAL_SEQUENCE = re.compile(
    r"\x1b\[(?P<parameters>[0-?]*)(?P<intermediate>[ -/]*)(?P<command>[@-~])"
    r"|\x1b\].*?(?:\x07|\x1b\\)"
    r"|\x1b[PX^_].*?\x1b\\"
    r"|\x1b[@-Z\\-\x5f]"
    r"|(?P<text>[^\x1b]+)",
    re.DOTALL,
)


def screen_text(client):
    """Replay Tessera's absolute-position display writes into the PTY's cells."""
    cells = [[" "] * WIDTH for _ in range(HEIGHT)]
    row = column = 0
    for token in TERMINAL_SEQUENCE.finditer(bytes(client.output).decode(errors="replace")):
        parameters = token["parameters"]
        command = token["command"]
        if command in ("H", "f"):
            coordinates = (parameters or "").split(";")
            row = int(coordinates[0] or "1") - 1
            column = int(coordinates[1] or "1") - 1 if len(coordinates) > 1 else 0
        elif command == "J" and parameters == "2":
            cells = [[" "] * WIDTH for _ in range(HEIGHT)]
        elif command == "K" and parameters in ("", "0") and 0 <= row < HEIGHT:
            cells[row][column:] = [" "] * max(0, WIDTH - column)
        elif token["text"] is not None:
            for character in token["text"]:
                if character == "\r":
                    column = 0
                elif character == "\n":
                    row += 1
                elif (
                    character.isprintable() or unicodedata.category(character) == "Co"
                ) and not unicodedata.combining(character):
                    if 0 <= row < HEIGHT and 0 <= column < WIDTH:
                        cells[row][column] = character
                    column += 2 if unicodedata.east_asian_width(character) in ("F", "W") else 1
    return ["".join(line) for line in cells]


def label_position(client, label, first_row=1, last_row=HEIGHT):
    for row, line in enumerate(screen_text(client), 1):
        if first_row <= row <= last_row and label in line:
            return line.index(label) + 1, row
    return None


def click(client, position, button):
    x, y = position
    os.write(client.master, f"\x1b[<{button};{x};{y}M\x1b[<{button};{x};{y}m".encode())


def rename_prompt(client, kind, old_name):
    """Find the Sidebar prompt's frame, input, and footer on the live screen."""
    rows = screen_text(client)
    heading = f"╭─ Rename {kind}: {old_name} "
    for index, row in enumerate(rows[:-4]):
        column = row.find(heading)
        if column < 0:
            continue
        frame = [line[column:] for line in rows[index:index + 5]]
        if (frame[1].startswith(f"│ New {kind} name [ ")
                and "<Enter> - accept, <Esc> - cancel" in frame[3]
                and frame[4].startswith("╰─") and "╯" in frame[4]):
            bottom_right = (column + frame[4].index("╯") + 1, index + len(frame))
            return frame, bottom_right
    return None


def wait_for_rename_prompt(client, kind, old_name, draft):
    corner = (WIDTH, HEIGHT)

    def matching_prompt():
        found = rename_prompt(client, kind, old_name)
        if found:
            frame, bottom_right = found
            return f"[ {draft} " in frame[1] and bottom_right == corner

    try:
        wait_for(f"framed rename {kind} prompt in the bottom-right corner {corner}",
                 matching_prompt, timeout=5)
    except AssertionError as error:
        found = rename_prompt(client, kind, old_name)
        bottom_right = found[1] if found else None
        frame = "\n".join(row.rstrip() for row in screen_text(client) if row.strip())
        raise AssertionError(
            f"{error}\nObserved prompt bottom-right: {bottom_right}\nObserved terminal frame:\n{frame}"
        ) from error


def wait_for_rename_dismissed(client, kind, old_name):
    heading = f"╭─ Rename {kind}: {old_name} "
    wait_for(f"rename {kind} dialog closes", lambda: not label_position(client, heading))


def read_session_id(action, pane_id, path):
    result = action(
        "write-chars", f'printf "%s:%s" "$TESSERA_SESSION_ID" "$$" > {shlex.quote(str(path))}\n',
        "--pane-id", f"terminal_{pane_id}",
    )
    assert result.returncode == 0, result.stderr
    return wait_for("live session and shell identity", lambda: path.exists() and path.read_text())


def check_rename(binary, root, kind, reattach, sidebar=False, entry="context-menu",
                 close_target=False):
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("TESSERA", "ZELLIJ"))}
    for key, name in (("HOME", "home"), ("XDG_CONFIG_HOME", "config"),
                      ("XDG_CACHE_HOME", "cache"), ("XDG_DATA_HOME", "data"),
                      ("XDG_RUNTIME_DIR", "runtime"), ("TMPDIR", "tmp")):
        directory = root / name
        directory.mkdir(mode=0o700)
        env[key] = str(directory)
    env.update(TERM="xterm-256color", SHELL="/bin/sh")
    clients = []
    config = root / "config.kdl"
    keybinds = ""
    kind_name = kind.capitalize()
    if entry == "help":
        keybinds = f'''keybinds clear-defaults=true {{
    normal {{
        bind "Ctrl Space" {{ SwitchToMode "Tmux"; }}
    }}
    tmux {{
        bind "y" {{ SwitchToMode "Rename{kind_name}"; {kind_name}NameInput 0; }}
    }}
}}
'''
    elif entry == "remapped":
        stock_key = "," if kind == "tab" else "."
        keybinds = f'''keybinds {{
    tmux {{
        unbind "{stock_key}"
        bind "y" {{ SwitchToMode "Rename{kind_name}"; {kind_name}NameInput 0; }}
    }}
}}
'''
    elif entry == "paste-from-prefix":
        keybinds = '''default_mode "tmux"
keybinds {
    tmux {
        bind "F12" { SwitchToMode "Locked"; }
    }
}
'''
    config.write_text('''show_startup_tips false
show_release_notes false
show_setup_screen false
default_shell "/bin/sh"
''' + keybinds)
    if entry.startswith("wrong-prompt-"):
        with config.open("a") as writer:
            writer.write('plugins { prompt location="tessera:bars" { role "tab-bar"; }; }\n')
    layout = root / "rename.kdl"
    help_setting = "contextual_help true;" if entry == "help" else ""
    template = f'''default_tab_template {{
        pane size=1 borderless=true {{
            plugin location="tab-bar" {{ tab_style "powerline"; {help_setting} }}
        }}
        children
    }}'''
    if sidebar:
        template = f'''default_tab_template {{
        pane split_direction="vertical" {{
            pane size=22 borderless=true {{
                plugin location="sidebar" {{ {help_setting} }}
            }}
            children
        }}
    }}'''
    layout.write_text("layout {\n" + template + '''
    tab name="active-tab" focus=true {
        pane split_direction="vertical" {
            pane name="active-pane" focus=true
            pane name="clicked-pane"
        }
    }
    tab name="clicked-tab" { pane name="other-shell"; }
}
''')
    session = "context-rename"
    command = [str(binary), "--config", str(config)]

    def cli(*args):
        return subprocess.run([*command, *args], cwd=root, env=env,
                              capture_output=True, text=True, timeout=10)

    def action(*args):
        return cli("--session", session, "action", *args)

    def items(item_kind):
        result = action(f"list-{item_kind}s", "--json")
        try:
            return json.loads(result.stdout) if result.returncode == 0 else []
        except json.JSONDecodeError:
            return []

    def titles():
        if kind == "tab":
            return {item["tab_id"]: item["name"] for item in items("tab")}
        return {item["id"]: item["title"] for item in items("pane") if not item["is_plugin"]}

    def initial_titles():
        names = titles()
        if {f"active-{kind}", f"clicked-{kind}"}.issubset(names.values()):
            return names

    try:
        client = TerminalClient([*command, "--session", session,
                                 "--new-session-with-layout", str(layout)], env, root)
        clients.append(client)
        wait_for("tab bar and pane frames", lambda:
                 label_position(client, "clicked-tab") and label_position(client, "clicked-pane"))
        if entry.startswith("wrong-prompt-"):
            before = titles()
            cancel = b"\x1b" if entry == "wrong-prompt-escape" else b"\x03"
            marker = root / "rename-cancel-reached-shell"

            def popup_visible():
                return label_position(client, "active-tab", first_row=3)

            os.write(client.master, b"\x00,")
            wait_for("the non-prompt component is visible in the rename popup", popup_visible)
            os.write(client.master, cancel)
            wait_for("the misconfigured rename popup closes", lambda: not popup_visible())
            os.write(client.master, b"printf ready > rename-cancel-reached-shell\r")
            wait_for("shell input after cancelling a misconfigured rename prompt", marker.exists)
            assert marker.read_text() == "ready"
            assert titles() == before
            return
        if reattach:
            shell_id = next(item["id"] for item in items("pane") if item["title"] == "active-pane")
            identity = read_session_id(action, shell_id, root / "before")
            # Stock TMUX detach action.
            os.write(client.master, b"\x00d")
            assert client.process.wait(timeout=10) == 0
            client = TerminalClient([*command, "attach", session], env, root)
            clients.append(client)
            wait_for("reattached tab bar and pane frames", lambda:
                     label_position(client, "clicked-tab") and label_position(client, "clicked-pane"))
            assert read_session_id(action, shell_id, root / "after") == identity

        uses_active_target = entry in ("keyboard", "remapped", "help", "typeahead")
        old_name = f"{'active' if uses_active_target else 'clicked'}-{kind}"
        new_name = f"updated-{kind}"
        before = wait_for("exact selected and sibling identities", initial_titles)
        selected_id = next(item_id for item_id, name in before.items() if name == old_name)
        if kind == "tab":
            selected = next(tab for tab in items("tab") if tab["tab_id"] == selected_id)
            assert selected["active"] == uses_active_target
            title_row, first_column, last_column = 1, 0, WIDTH
        else:
            selected = next(pane for pane in items("pane")
                            if pane["id"] == selected_id and not pane["is_plugin"])
            assert selected["is_focused"] == uses_active_target
            title_row = selected["pane_y"] + 1
            first_column = selected["pane_x"]
            last_column = first_column + selected["pane_columns"]
        if not (sidebar and kind == "tab"):
            assert old_name in screen_text(client)[title_row - 1][first_column:last_column]

        def open_prompt():
            if entry == "help":
                os.write(client.master, b"\x00")
                help_label = f"Rename {kind}"
                key_prefix = "│ y  "
                try:
                    x, y = wait_for(f"{help_label} command in contextual help", lambda:
                                    label_position(client, key_prefix + help_label), timeout=5)
                except AssertionError as error:
                    frame = "\n".join(row.rstrip() for row in screen_text(client) if row.strip())
                    raise AssertionError(f"{error}\nObserved terminal frame:\n{frame}") from error
                click(client, (x + len(key_prefix), y), 0)
            elif entry in ("keyboard", "remapped"):
                key = b"y" if entry == "remapped" else (b"," if kind == "tab" else b".")
                os.write(client.master, b"\x00" + key)
            else:
                if kind == "tab":
                    position = label_position(client, old_name, last_row=1)
                else:
                    position = selected["pane_content_x"] + 2, title_row
                assert position is not None
                if entry == "double-click":
                    click(client, position, 0)
                    click(client, position, 0)
                else:
                    click(client, position, 2)
                    menu_label = f"Rename {kind}…"
                    menu_position = wait_for("real right-click Rename menu item",
                                             lambda: label_position(client, menu_label))
                    click(client, menu_position, 0)
            wait_for_rename_prompt(client, kind, old_name, old_name)

        def type_draft(draft):
            text = draft.encode()
            if entry == "paste-from-prefix":
                text = b"\x1b[200~" + text + b"\x1b[201~"
            os.write(client.master, b"\x7f" * len(old_name) + text)
            wait_for_rename_prompt(client, kind, old_name, draft)
            assert titles() == before, "typing in the dialog changed committed titles"
            if entry == "paste-from-prefix":
                assert not label_position(client, draft, last_row=HEIGHT - 5), (
                    "paste reached the shell under the rename dialog"
                )

        if close_target:
            open_prompt()
            type_draft(new_name)
            result = action("close-pane", "--pane-id", f"terminal_{selected_id}")
            assert result.returncode == 0, result.stderr
            remaining = {pane_id: name for pane_id, name in before.items()
                         if pane_id != selected_id}
            wait_for("clicked pane closes with rename pending", lambda: titles() == remaining)
            os.write(client.master, b"\r")
            wait_for_rename_dismissed(client, kind, old_name)
            assert titles() == remaining, "submitting for a closed pane renamed another pane"
            return

        if entry == "typeahead":
            # Send the shortcut and edit in one read from the terminal. Waiting
            # on the frame would miss keys leaking while the popup opens or closes.
            key = b"," if kind == "tab" else b"."
            os.write(client.master, b"\x00" + key + b"\x7f" * len(old_name)
                     + new_name.encode() + b"\rprintf '%s%s\\n' 'rename-' 'typeahead'\r")
            wait_for("ordinary input after Enter reaches the pane",
                     lambda: label_position(client, "rename-typeahead"), timeout=5)
        else:
            for cancel in (b"\x1b", b"\x03"):
                open_prompt()
                type_draft(f"discarded-{kind}")
                os.write(client.master, cancel)
                wait_for_rename_dismissed(client, kind, old_name)
                assert titles() == before, "cancelling the dialog changed committed titles"

            open_prompt()
            type_draft(new_name)
            os.write(client.master, b"\r")
        wait_for_rename_dismissed(client, kind, old_name)
        expected = {**before, selected_id: new_name}

        def renamed():
            if sidebar and kind == "tab":
                return titles() == expected and label_position(client, new_name, first_row=2)
            title_line = screen_text(client)[title_row - 1]
            return titles() == expected and new_name in title_line[first_column:last_column]

        try:
            wait_for(f"displayed {kind} title changes on the selected ID only", renamed, timeout=5)
        except AssertionError as error:
            raise AssertionError(f"{error}: expected {expected}, observed {titles()}") from error

        if entry == "double-click":
            assert any(tab["tab_id"] == selected_id and tab["active"] for tab in items("tab"))
        if entry == "typeahead":
            os.write(client.master, b"\x00" + key + b"discarded\x03"
                     b"printf '%s%s\\n' 'cancel-' 'typeahead'\r")
            wait_for("ordinary input after Ctrl+c reaches the pane",
                     lambda: label_position(client, "cancel-typeahead"), timeout=5)
            assert titles() == expected, "typeahead after cancelling changed committed titles"
        shell_command = b"printf '%s%s\\n' 'rename-' 'normal'"
        if entry == "paste-from-prefix":
            os.write(client.master, b"\x1b[24~")
            shell_command = b"\x1b[200~" + shell_command + b"\x1b[201~"
        os.write(client.master, shell_command + b"\r")
        wait_for("pane receives ordinary input after submitting a rename",
                 lambda: label_position(client, "rename-normal"))
        if entry == "keyboard":
            before = expected
            old_name = new_name
            second_name = f"second-{kind}"
            open_prompt()
            type_draft(second_name)
            os.write(client.master, b"\r")
            wait_for_rename_dismissed(client, kind, old_name)
            wait_for(f"second rename commits to the same {kind} ID",
                     lambda: titles() == {**expected, selected_id: second_name}, timeout=5)
            target_flag = "--tab-id" if kind == "tab" else "--pane-id"
            target_id = str(selected_id) if kind == "tab" else f"terminal_{selected_id}"
            result = action(f"undo-rename-{kind}", target_flag, target_id)
            assert result.returncode == 0, result.stderr
            wait_for(f"undo restores the prior {kind} name", lambda: titles() == expected, timeout=5)

            cleared_name = ""
            if kind == "pane":
                cleared_name = "application-pane-title"
                os.write(client.master, b"printf '\\033]2;application-pane-title\\007'; "
                         b"printf '%s%s\\n' 'osc-' 'ready'\r")
                wait_for("shell supplies an application title", lambda: label_position(client, "osc-ready"))
                assert titles() == expected, "the explicit name should still have priority"
            open_prompt()
            os.write(client.master, b"\x7f" * len(old_name) + b"\r")
            wait_for_rename_dismissed(client, kind, old_name)
            wait_for(f"clearing the dialog resets only the selected {kind} name",
                     lambda: titles() == {**expected, selected_id: cleared_name}, timeout=5)
    finally:
        for client in clients:
            client.close()
        cli("kill-session", session)
        wait_for("disposable rename server exits", lambda:
                 not any(path.is_socket() for path in (root / "runtime").rglob("*")))


def main():
    if len(sys.argv) > 3:
        raise SystemExit("Usage: tessera_context_menu_rename.py [binary] [case]")
    selection = sys.argv[2] if len(sys.argv) > 2 else None
    cases = {
        f"{'existing' if reattach else 'new'}-{kind}{'-sidebar' if sidebar else ''}":
        (kind, reattach, sidebar)
        for reattach in (False, True)
        for kind, sidebar in (("tab", False), ("pane", False), ("pane", True))
    }
    cases.update({f"keyboard-{kind}{'-sidebar' if sidebar else ''}":
                  (kind, False, sidebar, "keyboard")
                  for kind in ("tab", "pane") for sidebar in (False, True)})
    cases["remapped-tab"] = ("tab", False, False, "remapped")
    cases["remapped-pane-sidebar"] = ("pane", False, True, "remapped")
    cases.update({f"help-{kind}{'-sidebar' if sidebar else ''}":
                  (kind, False, sidebar, "help")
                  for kind in ("tab", "pane") for sidebar in (False, True)})
    cases["double-click-tab"] = ("tab", False, False, "double-click")
    cases["paste-tab-from-prefix"] = ("tab", False, False, "paste-from-prefix")
    cases["paste-pane-from-prefix"] = ("pane", False, False, "paste-from-prefix")
    cases["closed-target-pane"] = ("pane", False, False, "context-menu", True)
    cases["typeahead-tab"] = ("tab", False, False, "typeahead")
    cases["typeahead-pane-sidebar"] = ("pane", False, True, "typeahead")
    cases["wrong-prompt-escape"] = ("tab", False, False, "wrong-prompt-escape")
    cases["wrong-prompt-ctrl-c"] = ("tab", False, False, "wrong-prompt-ctrl-c")
    if selection is not None and selection not in cases:
        raise SystemExit(f"Unknown case {selection!r}. Choose from {', '.join(cases)}.")
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/tessera").resolve()
    for case, arguments in cases.items():
        if selection is not None and selection != case:
            continue
        with tempfile.TemporaryDirectory(prefix="tessera-context-rename-") as scratch:
            check_rename(binary, Path(scratch), *arguments)
        print(f"PASS {case} rename dialog")


if __name__ == "__main__":
    main()
