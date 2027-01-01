#!/usr/bin/env python3
"""Verify cross-session sidebar rename and live rows using isolated PTYs.

Run after building Tessera: python3 tests/tessera_sidebar_rename.py target/debug/tessera
The servers need permission to bind local IPC sockets.
"""

import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from tessera_context_menu_rename import wait_for_rename_dismissed, wait_for_rename_prompt
from tessera_smoke import TerminalClient, wait_for, wait_for_server_shutdown


LOCAL = "a-local"
PEER = "z-peer"
CSI = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]")


class SidebarSession:
    def __init__(self, binary, root):
        self.binary = binary
        self.root = root
        self.clients = []
        self.sessions = set()
        self.env = {key: value for key, value in os.environ.items()
                    if not key.startswith(("TESSERA", "ZELLIJ"))}
        for key, name in (("HOME", "home"), ("XDG_CONFIG_HOME", "config"),
                          ("XDG_CACHE_HOME", "cache"), ("XDG_DATA_HOME", "data"),
                          ("XDG_RUNTIME_DIR", "runtime"), ("TMPDIR", "tmp")):
            directory = root / name
            directory.mkdir(mode=0o700)
            self.env[key] = str(directory)
        self.env.update(TERM="xterm-256color", SHELL="/bin/sh")
        self.config = root / "config.kdl"
        self.config.write_text('''show_startup_tips false
show_release_notes false
show_setup_screen false
default_shell "/bin/sh"
''')

    def command(self, *args):
        return [str(self.binary), "--config", str(self.config), *args]

    def cli(self, *args, check=True):
        result = subprocess.run(self.command(*args), env=self.env, cwd=self.root,
                                capture_output=True, text=True, timeout=15)
        if result.returncode != 0:
            assert not check, (args, result.stdout, result.stderr)
            return ""
        return result.stdout

    def action(self, name, *args, check=True):
        return self.cli("--session", name, "action", *args, check=check)

    def items(self, name, kind):
        output = self.action(name, f"list-{kind}s", "--json", check=False)
        # While a new session starts, the CLI can return a status line before
        # the first list response becomes available.
        return json.loads(output) if output.lstrip().startswith("[") else []

    def terminal(self, name, layout):
        client = TerminalClient(
            self.command("--session", name, "--new-session-with-layout", layout),
            self.env,
            self.root,
        )
        self.clients.append(client)
        self.sessions.add(name)
        return client

    def start(self, name, layout):
        client = self.terminal(name, layout)
        wait_for(f"{name} content pane", lambda: any(
            not pane["is_plugin"] for pane in self.items(name, "pane")))
        return client

    def start_peer(self, name=PEER):
        layout = self.root / "peer.kdl"
        layout.write_text('''layout {
    tab name="scratch" { pane; }
    tab name="t-old" { pane name="p-old"; pane name="p-other"; }
    tab name="t-other" { pane name="untouched"; }
}
''')
        self.start(name, str(layout))
        def peer_tabs():
            tabs = {tab["name"]: tab["tab_id"] for tab in self.items(name, "tab")}
            return tabs if {"scratch", "t-old", "t-other"} <= tabs.keys() else None

        tabs = wait_for("peer tabs", peer_tabs)
        self.action(name, "close-tab", "--tab-id", str(tabs.pop("scratch")))
        wait_for("scratch tab closes", lambda: all(
            tab["name"] != "scratch" for tab in self.items(name, "tab")))

        def peer_panes():
            panes = {pane["title"]: pane["id"] for pane in self.items(name, "pane")
                     if not pane["is_plugin"]}
            return panes if {"p-old", "p-other", "untouched"} <= panes.keys() else None

        panes = wait_for("named peer panes", peer_panes)

        def published_peer_metadata():
            for path in (self.root / "cache").rglob("session-metadata.kdl"):
                if path.exists():
                    metadata = path.read_text()
                    if '"scratch"' not in metadata and all(field in metadata for field in
                            (f'name "{name}"', 'runtime_id "', '"t-old"', '"p-old"')):
                        return True
            return False

        wait_for("peer has published a runtime-bound manifest", published_peer_metadata)
        return tabs, panes

    def sidebar(self):
        plugin = next(pane for pane in self.items(LOCAL, "pane")
                      if pane["is_plugin"] and pane["plugin_url"] == "tessera:bars"
                      and not pane["is_suppressed"])
        return CSI.sub("", self.action(LOCAL, "dump-screen", "--ansi",
                                       "--pane-id", f"plugin_{plugin['id']}"))

    def focus_sidebar(self, client):
        offset = len(client.output)
        os.write(client.master, b"\x00")
        wait_for("enter stock TMUX mode", lambda: rendered(client, offset, "TMUX"))
        os.write(client.master, b"\x1b[D")
        wait_for("Left focuses the sidebar", lambda: any(
            pane["is_plugin"] and pane["is_focused"] and pane["plugin_url"] == "tessera:bars"
            for pane in self.items(LOCAL, "pane")))

    def close(self):
        for client in self.clients:
            client.close()
        for name in self.sessions:
            self.cli("kill-session", name, check=False)
        wait_for("disposable sidebar sockets removed", lambda:
                 not any(path.is_socket() for path in (self.root / "runtime").rglob("*")))
        wait_for_server_shutdown(self.root)


def rendered(client, offset, *labels):
    frame = CSI.sub("", bytes(client.output[offset:]).decode(errors="replace"))
    return all(label in frame for label in labels)


def open_rename(client, kind, old):
    offset = len(client.output)
    os.write(client.master, b"r")
    prompt = f"Rename {kind}: {old}"
    changed = "The selected item changed"
    wait_for("rename prompt or stale-selection notice", lambda:
             rendered(client, offset, prompt) or rendered(client, offset, changed), timeout=5)
    return rendered(client, offset, prompt)


def keyboard_rename(session, kind):
    tabs, panes = session.start_peer()
    client = session.start(LOCAL, "sidebar")
    wait_for("initial peer tab and pane rows", lambda:
             rendered(client, 0, PEER, "t-old", "p-old"))
    session.focus_sidebar(client)
    # Move from Status past the local session, tab and pane to the peer.
    os.write(client.master, b"j" * (5 if kind == "tab" else 6))
    old = "t-old" if kind == "tab" else "p-old"
    new = "t-new" if kind == "tab" else "p-new"
    id_key, title_key, identities = (
        ("tab_id", "name", tabs) if kind == "tab" else ("id", "title", panes)
    )

    def peer_titles():
        return {item[id_key]: item[title_key] for item in session.items(PEER, kind)
                if kind == "tab" or not item["is_plugin"]}

    before = {identifier: title for title, identifier in identities.items()}

    def edit_prompt(draft, *, paste=False):
        assert open_rename(client, kind, old), f"stale-selection notice for peer {kind} {old}"
        wait_for_rename_prompt(client, kind, old, old)
        text = draft.encode()
        if paste:
            text = b"\x1b[200~" + text + b"\x1b[201~"
        os.write(client.master, b"\x7f" * len(old) + text)
        wait_for_rename_prompt(client, kind, old, draft)
        assert peer_titles() == before, "draft unexpectedly changed names on the peer"

    edit_prompt(f"cancel-{kind}")
    os.write(client.master, b"\x1b")
    wait_for_rename_dismissed(client, kind, old)
    assert peer_titles() == before

    edit_prompt(new, paste=True)
    os.write(client.master, b"\r")
    wait_for_rename_dismissed(client, kind, old)
    wait_for(f"selected peer {kind} renamed by ID", lambda: any(
        item[id_key] == identities[old] and item[title_key] == new
        for item in session.items(PEER, kind)))
    assert peer_titles() == {**before, identities[old]: new}
    assert all(item[title_key] != new for item in session.items(LOCAL, kind))


def live_changes(session):
    tabs, panes = session.start_peer()
    client = session.start(LOCAL, "sidebar")
    wait_for("initial peer tab and pane rows", lambda:
             rendered(client, 0, PEER, "t-old", "p-old"))

    # Populate the action-time manifest before the idle check. Preview updates
    # alone can keep a sidebar with no authoritative peer rows looking fresh.
    session.focus_sidebar(client)
    os.write(client.master, b"jjjjj")
    open_rename(client, "tab", "t-old")
    os.write(client.master, b"\x1b")

    offset = len(client.output)
    session.action(PEER, "rename-tab", "fresh-tab", "--tab-id", str(tabs["t-old"]))
    session.action(PEER, "rename-pane", "fresh-pane", "--pane-id", f"terminal_{panes['p-old']}")
    wait_for("peer tab and pane changes reach idle sidebar", lambda:
             rendered(client, offset, "fresh-tab", "fresh-pane"), timeout=8)
    sidebar = session.sidebar()
    assert "fresh-tab" in sidebar and "fresh-pane" in sidebar, sidebar
    assert "t-old" not in sidebar and "p-old" not in sidebar, sidebar

    offset = len(client.output)
    session.action(PEER, "rename-session", "z-renamed")
    session.sessions.add("z-renamed")
    wait_for("peer session renamed in idle sidebar", lambda:
             rendered(client, offset, "z-renamed"))
    sidebar = session.sidebar()
    assert "z-renamed" in sidebar and PEER not in sidebar, sidebar

    offset = len(client.output)
    session.start("zz-extra", str(session.root / "peer.kdl"))
    wait_for("new session added to idle sidebar", lambda: rendered(client, offset, "zz-extra"))
    offset = len(client.output)
    session.cli("kill-session", "z-renamed")
    wait_for("stopped session removed from idle sidebar",
             lambda: rendered(client, offset, "Sessions (2)"))
    assert "z-renamed" not in session.sidebar()


def startup_with_nonregular_metadata(session):
    config = session.config
    session.config = session.root / "no-metadata.kdl"
    session.config.write_text(config.read_text() + "disable_session_metadata true\n")
    try:
        session.start(PEER, "default")
    finally:
        session.config = config

    socket_dir = session.root / "runtime/tessera/contract_version_2"
    endpoint, = [path for path in socket_dir.iterdir() if path.is_socket()]
    metadata = session.root / "cache/tessera/contract_version_2/session_info" / endpoint.name
    metadata.mkdir(parents=True)
    manifest = metadata / "session-metadata.kdl"
    os.mkfifo(manifest, 0o600)
    descriptor = os.open(manifest, os.O_RDWR | os.O_NONBLOCK)
    try:
        client = session.terminal(LOCAL, "sidebar")
        wait_for("sidebar starts with unusable peer metadata", lambda:
                 rendered(client, 0, "Sessions", LOCAL), timeout=5)
    finally:
        os.close(descriptor)
        manifest.unlink()


def close_visible_tab_title(session):
    with session.config.open("a") as config:
        config.write('pane_frame_style "titles"\n')
    client = session.start(LOCAL, "sidebar")
    session.action(LOCAL, "rename-pane", "visible-pane")
    wait_for("the tab and pane display the visible title", lambda:
             session.sidebar().count("visible-pane") >= 2)
    session.focus_sidebar(client)
    offset = len(client.output)
    os.write(client.master, b"jjd")
    wait_for("close confirmation appears", lambda: rendered(client, offset, "Close tab"))
    assert rendered(client, offset, "Close tab visible-pane?"), bytes(client.output[offset:])
    os.write(client.master, b"\x1b")


def main():
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/tessera").resolve()
    cases = {"tab": lambda session: keyboard_rename(session, "tab"),
             "pane": lambda session: keyboard_rename(session, "pane"),
             "live": live_changes,
             "startup": startup_with_nonregular_metadata,
             "close-title": close_visible_tab_title}
    names = sys.argv[2:] or cases
    for name in names:
        with tempfile.TemporaryDirectory(prefix="tessera-sidebar-rename-") as scratch:
            session = SidebarSession(binary, Path(scratch))
            try:
                cases[name](session)
                print(f"PASS sidebar {name}")
            finally:
                session.close()


if __name__ == "__main__":
    main()
