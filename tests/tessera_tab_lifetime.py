#!/usr/bin/env python3
"""Exercise tab shutdown and retained content with disposable real PTY sessions.

Run after building tessera: python3 tests/tessera_tab_lifetime.py target/debug/tessera
Local socket and process permissions are required.
"""

import errno
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from tessera_smoke import TerminalClient, wait_for


class Session:
    name = "tab-lifetime"

    def __init__(self, binary, root):
        self.binary = binary
        self.root = root
        self.clients = []
        self.env = {
            key: value for key, value in os.environ.items()
            if not key.startswith(("TESSERA", "ZELLIJ"))
        }
        for name, directory in [
            ("HOME", "home"), ("XDG_CONFIG_HOME", "config"),
            ("XDG_CACHE_HOME", "cache"), ("XDG_DATA_HOME", "data"),
            ("XDG_RUNTIME_DIR", "runtime"), ("TMPDIR", "tmp"),
        ]:
            path = root / directory
            path.mkdir(mode=0o700)
            self.env[name] = str(path)
        self.env.update(TERM="xterm-256color", SHELL="/bin/sh")
        self.config = root / "config.kdl"

    def command(self, *args):
        return [str(self.binary), "--config", str(self.config), *args]

    def cli(self, *args, check=True):
        result = subprocess.run(self.command(*args), env=self.env, cwd=self.root,
                                capture_output=True, text=True, timeout=15)
        if check:
            assert result.returncode == 0, (args, result.stdout, result.stderr)
        return result

    def action(self, *args, check=True):
        return self.cli("--session", self.name, "action", *args, check=check)

    def terminal(self, *args):
        client = TerminalClient(self.command(*args), self.env, self.root)
        self.clients.append(client)
        return client

    def start(self, layout="bare", onboarding=False):
        self.config.write_text(f'''show_startup_tips {str(onboarding).lower()}
show_release_notes false
show_setup_screen false
default_shell "/bin/sh"
session_serialization true
serialization_interval 1
''')
        if layout != "sidebar":
            file = self.root / "layout.kdl"
            file.write_text({
                "bare": 'layout { pane name="original"; }',
                "two": 'layout { tab name="First" { pane name="original"; }; '
                       'tab name="Second" { pane name="survivor"; }; }',
                "stacked": 'layout { pane name="original"; pane stacked=true { '
                           'pane name="stack-first"; pane name="stack-second"; }; }',
            }[layout])
            layout = str(file)
        client = self.terminal("--session", self.name, "--new-session-with-layout", layout)
        wait_for("running test session", self.running)
        wait_for("initial shell", lambda: any(not p["is_plugin"] for p in self.panes()))
        return client

    def running(self):
        listed = self.cli("list-sessions", "--no-formatting", check=False).stdout.splitlines()
        return any(line.startswith(self.name + " ") and "(EXITED" not in line for line in listed)

    def client_kinds(self):
        report = self.action("dump-diagnostics", "--sections", "clients", "--json")
        return {client["kind"] for client in json.loads(report.stdout)["report"]["clients"]}

    def panes(self):
        result = self.action("list-panes", "--json", check=False)
        return json.loads(result.stdout) if result.returncode == 0 and result.stdout.strip() else []

    def shell(self):
        return next(p for p in self.panes() if not p["is_plugin"] and p["tab_position"] == 0)

    def write(self, pane, command):
        self.action("write-chars", "--pane-id", f"terminal_{pane['id']}", command + "\n")

    def arm_shell_exit(self, pane):
        self.write(pane, "touch armed; while ! test -e release; do sleep 0.05; done; exit")
        wait_for("shell waiting for exit signal", (self.root / "armed").exists)

    def release_shell(self):
        (self.root / "release").touch()

    def detach(self, client):
        os.write(client.master, b"\x00d")
        assert client.process.wait(timeout=5) == 0
        wait_for("terminal client detached", lambda: "terminal" not in self.client_kinds())

    def close(self):
        for client in self.clients:
            client.close()
        if self.config.exists() and self.running():
            self.cli("kill-session", self.name, check=False)
            wait_for("disposable server stopped", lambda: not self.running())


def ends_after_shell_exit(session, layout="bare", *, detached=True, watcher=False, onboarding=False):
    client = session.start(layout, onboarding)
    if layout == "sidebar":
        wait_for("sidebar present", lambda: any(
            p["is_plugin"] and p["plugin_url"] == "tessera:bars" for p in session.panes()))
    if onboarding:
        wait_for("host startup tip present", lambda: any(
            p["is_floating"] and p["plugin_url"] == "tessera:about" for p in session.panes()))
    if watcher:
        watching = session.terminal("watch", session.name)
        wait_for("watcher connected", lambda: "watcher" in session.client_kinds())
    session.arm_shell_exit(session.shell())
    if detached:
        session.detach(client)
    if watcher:
        assert "watcher" in session.client_kinds()
    session.release_shell()
    wait_for("empty workspace leaves running inventory", lambda: not session.running(), timeout=5)
    if watcher:
        assert watching.process.wait(timeout=5) == 0
    if not detached:
        assert client.process.wait(timeout=5) == 0


def only_empty_tab_closes(session):
    client = session.start("two")
    wait_for("both shells exist", lambda: sum(not p["is_plugin"] for p in session.panes()) == 2)
    session.arm_shell_exit(session.shell())
    session.detach(client)
    session.release_shell()

    def tab_names():
        return session.action("query-tab-names").stdout.splitlines()

    wait_for("only the surviving tab before reattachment", lambda: tab_names() == ["Second"], timeout=5)
    assert session.running()
    reattached = session.terminal("attach", session.name)
    wait_for("reattached to surviving tab", lambda: "terminal" in session.client_kinds())
    survivor = next(p for p in session.panes() if not p["is_plugin"] and p["tab_name"] == "Second")
    session.write(survivor, "printf '%s%s\\n' SURVIVING _SHELL")
    wait_for("output from surviving shell", lambda: b"SURVIVING_SHELL" in reattached.output)


def content_keeps_tab_open(session, content):
    client = session.start("stacked" if content == "stacked" else "bare")
    original = session.shell()
    if content == "plugin":
        pane_id = session.action("launch-plugin", "--floating", "--configuration",
                                 "is_startup_tip=true", "tessera:about").stdout.strip()
    elif content == "floating":
        pane_id = session.action("new-pane", "--floating").stdout.strip()
    elif content == "held":
        pane_id = session.action("new-pane", "--", "/bin/sh", "-c", "exit 7").stdout.strip()
    else:
        pane_id = None

    def retained(panes):
        if content == "stacked":
            return {p["title"] for p in panes if not p["is_plugin"]} >= {"stack-first", "stack-second"}
        for pane in panes:
            kind = "plugin" if pane["is_plugin"] else "terminal"
            if f"{kind}_{pane['id']}" == pane_id:
                return {
                    "plugin": pane["plugin_url"] == "tessera:about" and pane["is_selectable"],
                    "floating": pane["is_floating"] and not pane["exited"],
                    "held": pane["is_held"] and pane["exit_status"] == 7,
                }[content]
        return False

    wait_for(f"{content} content present", lambda: retained(session.panes()))
    session.arm_shell_exit(original)
    session.detach(client)
    session.release_shell()

    def original_closed():
        panes = session.panes()
        return bool(panes) and not any(
            not p["is_plugin"] and p["id"] == original["id"] for p in panes)

    wait_for("original shell exits while content remains", original_closed)
    assert session.running() and retained(session.panes())
    reattached = session.terminal("attach", session.name)
    wait_for("attachment to retained content", lambda: "terminal" in session.client_kinds())
    assert reattached.process.poll() is None and retained(session.panes())


def saved_layout_excludes_only_injected_onboarding(session, explicit=False):
    session.start("sidebar", onboarding=True)

    def about_panes():
        return [pane for pane in session.panes() if pane["plugin_url"] == "tessera:about"]

    wait_for("injected startup tip", lambda: len(about_panes()) == 1)
    if explicit:
        session.action("launch-plugin", "--floating", "--configuration",
                       "is_startup_tip=true", "tessera:about")
        wait_for("injected and user-launched startup tips", lambda: len(about_panes()) == 2)
    session.action("rename-tab", "Saved lifetime")
    session.action("save-session")

    def saved_layout():
        for path in (session.root / "cache").rglob("session-layout.kdl"):
            contents = path.read_text()
            if "Saved lifetime" in contents:
                return contents

    contents = wait_for("saved layout", saved_layout)
    assert contents.count('location="tessera:about"') == int(explicit), contents
    session.cli("kill-session", session.name)
    wait_for("saved session stopped", lambda: not session.running())
    client = session.terminal("attach", session.name)
    wait_for("restored shell", lambda: any(not p["is_plugin"] for p in session.panes()))
    assert len(about_panes()) == int(explicit)
    session.arm_shell_exit(session.shell())
    session.detach(client)
    session.release_shell()
    if explicit:
        wait_for("restored plugin is the remaining content", lambda: (
            about_panes() and all(p["is_plugin"] for p in session.panes())))
        assert session.running()
    else:
        wait_for("restored workspace stops when the shell exits", lambda: not session.running())


def final_pane_notifies_subscriber(session):
    client = session.start()
    pane = session.shell()
    pane_id = f"terminal_{pane['id']}"
    session.arm_shell_exit(pane)
    subscriber = subprocess.Popen(
        session.command("--session", session.name, "subscribe", "--format", "json",
                        "--pane-id", pane_id),
        cwd=session.root, env=session.env, stdout=subprocess.PIPE, text=True,
    )
    try:
        wait_for("subscriber receives initial pane output",
                 lambda: select.select([subscriber.stdout], [], [], 0)[0])
        assert json.loads(subscriber.stdout.readline())["is_initial"]
        session.detach(client)
        session.release_shell()
        stdout, _ = subscriber.communicate(timeout=10)
        assert subscriber.returncode == 0
        events = [json.loads(line) for line in stdout.splitlines()]
        assert {"event": "pane_closed", "pane_id": pane_id} in events, events
        wait_for("last pane's session stops", lambda: not session.running())
    finally:
        if subscriber.poll() is None:
            subscriber.kill()
            subscriber.wait(timeout=5)


def main():
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/tessera").resolve()
    cases = {
        "detached-sidebar": lambda s: ends_after_shell_exit(s, "sidebar"),
        "detached-bare": ends_after_shell_exit,
        "watcher-only": lambda s: ends_after_shell_exit(s, watcher=True),
        "detached-two-tabs": only_empty_tab_closes,
        "detached-onboarding": lambda s: ends_after_shell_exit(s, "sidebar", onboarding=True),
        "attached-onboarding": lambda s: ends_after_shell_exit(s, "sidebar", detached=False,
                                                               onboarding=True),
        "attached-sidebar": lambda s: ends_after_shell_exit(s, "sidebar", detached=False),
        "explicit-plugin": lambda s: content_keeps_tab_open(s, "plugin"),
        "floating": lambda s: content_keeps_tab_open(s, "floating"),
        "stacked": lambda s: content_keeps_tab_open(s, "stacked"),
        "held": lambda s: content_keeps_tab_open(s, "held"),
        "saved-onboarding": saved_layout_excludes_only_injected_onboarding,
        "saved-explicit-plugin": lambda s: saved_layout_excludes_only_injected_onboarding(s, True),
        "final-pane-subscriber": final_pane_notifies_subscriber,
    }
    for name in sys.argv[2:] or cases:
        scratch = tempfile.TemporaryDirectory(prefix="tessera-lifetime-")
        session = Session(binary, Path(scratch.name))
        try:
            cases[name](session)
        finally:
            session.close()

            def clean_scratch():
                try:
                    scratch.cleanup()
                except OSError as error:
                    if error.errno != errno.ENOTEMPTY:
                        raise
                    return False
                return True

            wait_for("disposable session files removed", clean_scratch)
        print(f"PASS {name}", flush=True)


if __name__ == "__main__":
    main()
