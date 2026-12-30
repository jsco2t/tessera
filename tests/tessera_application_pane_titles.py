#!/usr/bin/env python3
"""Verify live Yazi titles in an isolated Tessera Sidebar session on Linux.

Run with a built Tessera and Yazi 26.5.6 or later:
python3 tests/tessera_application_pane_titles.py target/debug/tessera /path/to/yazi
The fixture also uses util-linux script to capture Yazi's terminal output.
"""

import os
from pathlib import Path
import re
import shlex
import shutil
import sys
import tempfile

sys.dont_write_bytecode = True
from tessera_context_menu_rename import screen_text
from tessera_sidebar_rename import LOCAL, SidebarSession
from tessera_smoke import wait_for


SIDEBAR_WIDTH = 28
DEFAULT_PANE = "fallback-01"
TAB_NAME = "configured-tab"
OSC_TITLE = re.compile(rb"\x1b\]([02]);([^\x07\x1b]*)(?:\x07|\x1b\\)")


def visible_sidebar(session, name, client):
    sidebar_pane = wait_for("visible tiled Sidebar", lambda: next(
        (pane for pane in session.items(name, "pane")
         if pane["is_plugin"] and pane["plugin_url"] == "tessera:bars"
         and not pane["is_floating"] and not pane["is_suppressed"]
         and pane["pane_x"] == 0), None))
    right = sidebar_pane["pane_columns"]
    return (lambda: "\n".join(row[:right].rstrip() for row in screen_text(client))), right


def check_application_titles(session, yazi, script):
    session.config.write_text(session.config.read_text() + '''default_pane_name "fallback-{n:02}"
session_serialization true
serialization_interval 1
''')
    layout = session.root / "layout.kdl"
    layout.write_text(f'''layout {{
    default_tab_template {{
        pane split_direction="vertical" {{
            pane size={SIDEBAR_WIDTH} borderless=true {{ plugin location="sidebar"; }}
            children
        }}
    }}
    tab name="{TAB_NAME}" {{ pane; }}
}}
''')

    # Yazi owns title generation. Give it a short directory-based title that
    # fits the Sidebar. See https://github.com/sxyazi/yazi/pull/3684.
    yazi_config = session.root / "yazi-config"
    yazi_config.mkdir()
    (yazi_config / "init.lua").write_text('''ps.sub("ind-app-title", function(args)
    args.value = "yazi-" .. tostring(cx.active.current.cwd):match("([^/]+)$")
    return args
end)
''')
    session.env = {key: value for key, value in session.env.items()
                   if not key.startswith("YAZI_")}
    session.env["YAZI_CONFIG_HOME"] = str(yazi_config)
    yazi_runtime = session.root / "yazi-runtime"
    yazi_runtime.mkdir(mode=0o700)
    start = session.root / "start"
    (start / "first" / "second").mkdir(parents=True)
    log = session.root / "yazi-pty.log"
    client = session.start(LOCAL, str(layout))
    sidebar, _ = visible_sidebar(session, LOCAL, client)
    terminal_id = next(pane["id"] for pane in session.items(LOCAL, "pane")
                       if not pane["is_plugin"])
    tab_id = next(tab["tab_id"] for tab in session.items(LOCAL, "tab")
                  if tab["name"] == TAB_NAME)

    def pane_title():
        return next(pane["title"] for pane in session.items(LOCAL, "pane")
                    if pane["id"] == terminal_id and not pane["is_plugin"])

    def tab_title():
        return next(tab["name"] for tab in session.items(LOCAL, "tab")
                    if tab["tab_id"] == tab_id)

    def expect_title(title):
        def shown():
            rows = sidebar()
            return (title in rows and TAB_NAME in rows and pane_title() == title
                    and tab_title() == TAB_NAME)

        try:
            wait_for(f"{title!r} in the pane metadata and visible Sidebar", shown, timeout=4)
        except AssertionError as error:
            raise AssertionError(
                f"{error}\nPane {pane_title()!r}, tab {tab_title()!r}:\n{sidebar()}"
            ) from error

    expect_title(DEFAULT_PANE)
    app = shlex.join(["exec", "env", f"XDG_RUNTIME_DIR={yazi_runtime}", str(yazi), str(start)])
    command = shlex.join([script, "-qef", "-c", app, str(log)])
    session.action(LOCAL, "write-chars", command + "\n", "--pane-id", f"terminal_{terminal_id}")

    mismatches = []
    for index, directory in enumerate(("start", "first", "second")):
        if index:
            # There is exactly one child directory, so the normal `l` action
            # enters it without needing a fixture-specific Yazi key binding.
            os.write(client.master, b"l")
        title = "yazi-" + directory

        def emitted_title():
            if log.exists():
                return next((code.decode() for code, value in OSC_TITLE.findall(log.read_bytes())
                             if value == title.encode()), None)

        osc_code = wait_for(f"Yazi's OSC title {title!r}", emitted_title, timeout=12)
        try:
            expect_title(title)
        except AssertionError:
            mismatches.append(f"Yazi emitted {title!r}, pane metadata was {pane_title()!r}"
                              f" and tab metadata was {tab_title()!r}\n{sidebar()}")
        print(f"Yazi emitted OSC {osc_code} title {title!r}", flush=True)

    saved = session.action(LOCAL, "dump-layout")
    assert f'name="{DEFAULT_PANE}"' in saved, saved
    assert "yazi-second" not in saved, saved

    os.write(client.master, b"q")
    wait_for("Yazi to exit", lambda: b"Script done on" in log.read_bytes())
    assert not mismatches, "\n".join(mismatches)

    session.action(LOCAL, "write-chars", "printf '\\033]2;pre-save\\007'\n",
                   "--pane-id", f"terminal_{terminal_id}")
    expect_title("pre-save")
    saved = session.action(LOCAL, "dump-layout")
    session.action(LOCAL, "write-chars", "printf '\\033]2;\\007'\n",
                   "--pane-id", f"terminal_{terminal_id}")
    expect_title(DEFAULT_PANE)
    check_restored_title(session, saved)


def check_restored_title(session, saved):
    assert f'(tessera-name-follows-layout)pane name="{DEFAULT_PANE}"' in saved, saved
    assert "pre-save" not in saved, saved
    layout = session.root / "saved-layout.kdl"
    layout.write_text(saved)
    restored = "restored"
    client = session.start(restored, str(layout))
    sidebar, sidebar_right = visible_sidebar(session, restored, client)
    terminal_id = next(pane["id"] for pane in session.items(restored, "pane")
                       if not pane["is_plugin"])

    def shows_title(title, check_frame=False):
        pane = next(item for item in session.items(restored, "pane")
                    if item["id"] == terminal_id and not item["is_plugin"])
        if pane["title"] != title or title not in sidebar():
            return False
        if not check_frame:
            return True
        left = pane["pane_x"]
        right = left + pane["pane_columns"]
        return title in screen_text(client)[pane["pane_y"]][left:right]

    wait_for("restored generated pane name", lambda: shows_title(DEFAULT_PANE))
    session.action(restored, "new-pane", "--direction", "right", "--name", "fixture-peer")
    wait_for("second content pane exposes both terminal frames", lambda: any(
        "fixture-peer" in row[sidebar_right:] for row in screen_text(client)))
    session.action(restored, "write-chars", "printf '\\033]2;after-osc\\007'\n",
                   "--pane-id", f"terminal_{terminal_id}")
    try:
        wait_for("application title in restored pane frame and Sidebar",
                 lambda: shows_title("after-osc", check_frame=True), timeout=6)
    except AssertionError as error:
        raise AssertionError(f"{error}\nSaved layout:\n{saved}\n"
                             f"Sidebar:\n{sidebar()}\n"
                             f"Pane states: {session.items(restored, 'pane')}") from error
    assert TAB_NAME in sidebar()
    assert any(tab["name"] == TAB_NAME for tab in session.items(restored, "tab"))


def main():
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/tessera").resolve()
    yazi = Path(sys.argv[2] if len(sys.argv) > 2 else (shutil.which("yazi") or "yazi")).resolve()
    script = shutil.which("script")
    assert binary.is_file() and yazi.is_file() and script, (binary, yazi, script)
    with tempfile.TemporaryDirectory(prefix="tessera-title-") as scratch:
        session = SidebarSession(binary, Path(scratch))
        try:
            check_application_titles(session, yazi, script)
        finally:
            session.close()
    print("PASS Yazi updates the pane title without changing the configured tab or saved pane name.")


if __name__ == "__main__":
    main()
