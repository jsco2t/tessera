#!/usr/bin/env python3
"""Check complete sidebar frames across local session switches and renames.

Run with a Tessera binary and permission to bind the disposable IPC sockets.
"""

from contextlib import contextmanager
import os
from pathlib import Path
from queue import Empty, Queue
import shlex
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from tessera_sidebar_performance import Display
from tessera_sidebar_rename import SidebarSession
from tessera_smoke import TerminalClient, wait_for


DEV = "dev"
PEER = "peer"
RENAMED = "renamed"
SYNC_START = b"\x1bP=1s\x1b"
SYNC_END = b"\x1bP=2s\x1b"


class SidebarFrames:
    def __init__(self, session, name):
        self.display = Display()
        self.chunks = Queue()
        self.pending = b""
        self.frames = []
        # The client brackets each render with DCS synchronization for this TERM.
        self.client = TerminalClient(
            session.command("--session", name, "--new-session-with-layout", "sidebar"),
            {**session.env, "TERM": "alacritty"}, session.root,
            on_output=lambda _, chunk: self.chunks.put(chunk),
        )
        session.clients.append(self.client)
        session.sessions.add(name)

    def next_chunk(self, timeout):
        self.pending += self.chunks.get(timeout=timeout)
        while SYNC_END in self.pending:
            render, self.pending = self.pending.split(SYNC_END, 1)
            self.display.feed(render.replace(SYNC_START, b""))
            self.frames.append(self.display.sidebar())

    def wait(self, description, predicate):
        deadline = time.monotonic() + 12
        while (remaining := deadline - time.monotonic()) > 0:
            if self.frames and predicate(self.frames[-1]):
                return self.frames[-1]
            try:
                self.next_chunk(remaining)
            except Empty:
                break
        raise AssertionError(f"{description}\n{self.display.sidebar()}")

    def collect(self, duration):
        deadline = time.monotonic() + duration
        while (remaining := deadline - time.monotonic()) > 0:
            try:
                self.next_chunk(remaining)
            except Empty:
                break

    def click_session(self, frame, name):
        for row, line in enumerate(frame.splitlines(), 1):
            if line[1:-1].strip().lstrip("*").strip() == name:
                col = line.index(name) + 1
                os.write(self.client.master, f"\x1b[<0;{col};{row}M\x1b[<0;{col};{row}m".encode())
                return
        raise AssertionError(f"Missing session {name}\n{frame}")


def tree(frame):
    """Keep names, their indentation and selection marks from completed frames."""
    lines = frame.splitlines()
    head = next((index for index, line in enumerate(lines) if "Sessions (" in line), None)
    if head is None:
        return []
    rows = []
    for line in lines[head + 1:]:
        if not line.startswith("│") or not line.endswith("│"):
            continue
        line = line[1:-1]
        if not line.strip():
            continue
        marker = line.find("*")
        if marker >= 0:
            rows.append((marker, True, line[marker + 1:].strip()))
        else:
            indentation = len(line) - len(line.lstrip())
            depth = max(0, indentation - (3 if indentation >= 7 else 2))
            rows.append((depth, False, line.strip()))
    return rows


def active_session(frame):
    return next((name for depth, marked, name in tree(frame) if depth == 0 and marked), None)


def descendants(frame, name):
    children = None
    for depth, marked, title in tree(frame):
        if depth == 0:
            if children is not None:
                break
            if title == name:
                children = []
        elif children is not None:
            children.append((depth, marked, title))
    return children


def set_title(session, name, title):
    pane = wait_for(f"{name} terminal pane", lambda: next((row for row in session.items(name, "pane")
                                                           if not row["is_plugin"]), None))
    session.action(name, "write-chars", f"printf '\\033]0;%s\\007' {shlex.quote(title)}\n",
                   "--pane-id", f"terminal_{pane['id']}")
    return pane["id"]


def check_identity(session, name, path):
    target = session.root / path
    pane = next(item for item in session.items(name, "pane") if not item["is_plugin"])
    session.action(name, "write-chars", f'printf "%s" "$TESSERA_SESSION_ID" > {shlex.quote(str(target))}\n',
                   "--pane-id", f"terminal_{pane['id']}")
    return wait_for(f"identity of {name}", lambda: target.exists() and target.read_text())


def check_switch(session):
    with session.config.open("a") as config:
        config.write('mouse_click_through true\nkeybinds { normal { bind "Ctrl d" { Detach; }; }; }\n')
    dev = SidebarFrames(session, DEV)
    set_title(session, DEV, "dev-shell")
    dev.wait("dev local pane and display tab title", lambda frame:
             active_session(frame) == DEV and frame.count("dev-shell") == 2)
    peer = SidebarFrames(session, PEER)
    peer.wait("peer sidebar and dev subtree are ready", lambda frame:
              active_session(frame) == PEER and DEV in frame and "dev-shell" in frame)
    peer_id = check_identity(session, PEER, "peer-id")
    # Detach the starter so the navigation client is the only focused client.
    os.write(peer.client.master, b"\x04")
    wait_for("peer starter detaches", lambda: peer.client.process.poll() is not None)
    before = dev.wait("dev local pane and display tab title", lambda frame:
                      active_session(frame) == DEV and frame.count("dev-shell") == 2 and PEER in frame)
    dev_id = check_identity(session, DEV, "dev-id")
    assert dev_id != peer_id
    assert [tab["name"] for tab in session.items(DEV, "tab")] == ["Tab #1"]

    offset = len(dev.frames)
    started = time.monotonic()
    dev.click_session(before, PEER)
    dev.wait("sidebar belongs to peer after click", lambda frame: active_session(frame) == PEER)
    away_time = time.monotonic() - started
    assert check_identity(session, PEER, "away-id") == peer_id
    dev.collect(1.1)
    away = dev.frames[-1]
    started = time.monotonic()
    dev.click_session(away, DEV)
    dev.wait("sidebar belongs to dev after return click", lambda frame: active_session(frame) == DEV)
    return_time = time.monotonic() - started
    assert check_identity(session, DEV, "returned-id") == dev_id
    dev.collect(1.1)
    frames = [before, *dev.frames[offset:]]
    assert any(active_session(frame) == PEER for frame in frames)
    for frame in frames:
        rows = tree(frame)
        active_roots = [name for depth, marked, name in rows if depth == 0 and marked]
        assert active_roots in ([DEV], [PEER]), frame
        children = descendants(frame, DEV)
        assert children is not None and [(depth, title) for depth, _, title in children] == [
            (2, "dev-shell"), (4, "dev-shell")], frame
    assert all(marked for _, marked, _ in descendants(before, DEV)), before
    assert not any(marked for _, marked, _ in descendants(away, DEV)), away
    assert all(marked for _, marked, _ in descendants(dev.frames[-1], DEV)), dev.frames[-1]
    print(f"Switch renders in {away_time * 1000:.0f} ms out and {return_time * 1000:.0f} ms back")


def check_rename(session, metadata_disabled=False):
    peer = SidebarFrames(session, PEER)
    config = session.config
    if metadata_disabled:
        session.config = session.root / "no-metadata.kdl"
        session.config.write_text(config.read_text() + "disable_session_metadata true\n")
    try:
        dev = SidebarFrames(session, DEV)
    finally:
        session.config = config
    set_title(session, DEV, "dev-shell")
    dev_id = check_identity(session, DEV, "old-id")
    for view in (dev, peer):
        view.wait("dev rows visible before rename", lambda frame:
                  DEV in frame and PEER in frame and frame.count("dev-shell") == 2)
    offsets = [len(dev.frames), len(peer.frames)]
    session.action(DEV, "rename-session", RENAMED)
    session.sessions.add(RENAMED)
    assert check_identity(session, RENAMED, "new-id") == dev_id
    for view, offset in zip((dev, peer), offsets):
        view.wait("renamed row in sidebar", lambda frame: RENAMED in frame)
        view.collect(1.1)
        for frame in view.frames[offset - 1:]:
            roots = [name for depth, _, name in tree(frame) if depth == 0]
            names = [name for name in roots if name in (DEV, RENAMED)]
            assert len(roots) == 2 and len(names) == 1 and PEER in roots, frame
            children = descendants(frame, names[0])
            assert children is not None and [(depth, title) for depth, _, title in children] == [
                (2, "dev-shell"), (4, "dev-shell")], frame
        assert DEV not in [name for depth, _, name in tree(view.frames[-1]) if depth == 0]


@contextmanager
def unavailable_registry(session):
    registry = wait_for("session index", lambda: next(session.root.rglob("session_index.sqlite"), None))
    backup = registry.with_suffix(".backup")
    registry.rename(backup)
    registry.mkdir()
    try:
        yield
    finally:
        registry.rmdir()
        backup.rename(registry)


def check_switch_without_registry(session):
    with session.config.open("a") as config:
        config.write('mouse_click_through true\nkeybinds { normal { bind "Ctrl d" { Detach; }; }; }\n')
    dev = SidebarFrames(session, DEV)
    peer = SidebarFrames(session, PEER)
    set_title(session, PEER, "peer-shell")
    peer_id = check_identity(session, PEER, "peer-id")
    wait_for("saved peer metadata", lambda: any(
        path.parent.name == peer_id and "peer-shell" in path.read_text()
        for path in session.root.rglob("session-metadata.kdl")))
    dev.wait("peer sidebar tree is ready", lambda frame:
             active_session(frame) == DEV and descendants(frame, PEER))
    os.write(peer.client.master, b"\x04")
    wait_for("peer starter detaches", lambda: peer.client.process.poll() is not None)

    with unavailable_registry(session):
        frame = dev.wait("peer is listed by its socket ID", lambda frame:
                         descendants(frame, peer_id) is not None)
        dev.click_session(frame, peer_id)
        dev.wait("sidebar belongs to the original peer", lambda frame: active_session(frame) == PEER)
        assert check_identity(session, peer_id, "switched-id") == peer_id


def check_registry_failure(session):
    dev = SidebarFrames(session, DEV)
    dev.wait("dev sidebar ready", lambda frame: active_session(frame) == DEV)
    dev_id = check_identity(session, DEV, "old-id")
    with unavailable_registry(session):
        result = subprocess.run(
            session.command("--session", dev_id, "action", "rename-session", RENAMED),
            env=session.env, cwd=session.root, capture_output=True, text=True, timeout=15,
        )
        dev.collect(0.5)
    session.sessions.add(RENAMED)
    assert active_session(dev.frames[-1]) == DEV, dev.frames[-1]
    assert "Could not record the new session name" in result.stderr, result
    assert check_identity(session, DEV, "same-id") == dev_id


def main():
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/tessera").resolve()
    cases = {"switch": check_switch, "rename": check_rename,
             "switch-registry-unavailable": check_switch_without_registry,
             "rename-no-metadata": lambda session: check_rename(session, metadata_disabled=True),
             "rename-registry-unavailable": check_registry_failure}
    for name in sys.argv[2:] or cases:
        with tempfile.TemporaryDirectory(prefix="tessera-sidebar-state-") as scratch:
            session = SidebarSession(binary, Path(scratch))
            try:
                cases[name](session)
                print(f"PASS sidebar session state {name}")
            finally:
                session.close()


if __name__ == "__main__":
    main()
