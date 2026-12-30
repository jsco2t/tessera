#!/usr/bin/env python3
"""Exercise previous-session recovery through the real client, server and PTY.

Run after building tessera: python3 tests/previous_session_reconnect.py target/debug/tessera
Local socket/process permission is required. All sessions use disposable state.
"""
import errno
import json
import os
from pathlib import Path
import select
import shutil
import signal
import socket
import sqlite3
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

sys.dont_write_bytecode = True
from tessera_smoke import TerminalClient, wait_for


class Scenario:
    def __init__(self, binary, root, setting="true"):
        self.binary, self.root = binary, root
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("TESSERA")}
        for key, relative in [("HOME", "home"), ("XDG_CONFIG_HOME", "config"),
                              ("XDG_DATA_HOME", "data"), ("XDG_CACHE_HOME", "cache"),
                              ("XDG_RUNTIME_DIR", "runtime"), ("TMPDIR", "tmp")]:
            path = root / relative
            path.mkdir(parents=True)
            path.chmod(0o700)
            self.env[key] = str(path)
        self.env.update(TERM="xterm-256color", SHELL="/bin/sh")
        config = root / "config/tessera"
        config.mkdir()
        self.config = config / "config.kdl"
        self.config.write_text('''show_startup_tips false
show_release_notes false
show_setup_screen false
on_quit "quit"
default_shell "/bin/sh"
session_serialization false
keybinds clear-defaults=true {
    normal {
        bind "Ctrl d" { Detach; }
        bind "Ctrl q" { Quit; }
        bind "Ctrl a" { SwitchSession name="a"; }
        bind "Ctrl b" { SwitchSession name="b"; }
        bind "Ctrl c" { SwitchSession name="c"; }
        bind "Ctrl o" { LaunchOrFocusPlugin "session-manager" { floating true; }; }
        bind "Ctrl x" { CloseFocus; }
    }
}
''' + (f"reconnect_to_previous_session {setting}\n" if setting else ""))
        self.layout = root / "layout.kdl"
        self.layout.write_text("layout {\n    pane\n}\n")
        self.client = None
        self.counter = 0
        self.proxies = []
        self.peers = []
        self.host_closed = False

    def cli(self, *args, check=True):
        result = subprocess.run([str(self.binary), "--config", str(self.config), *args], env=self.env, cwd=self.root,
                                capture_output=True, text=True, timeout=15)
        if check:
            assert result.returncode == 0, (args, result.stdout, result.stderr)
        return result

    def action(self, session, *args):
        return self.cli("--session", session, "action", *args)

    def start(self, session="a"):
        self.client = TerminalClient([str(self.binary), "--config", str(self.config), "--session", session,
                                      "--new-session-with-layout", str(self.layout)],
                                     self.env, self.root)
        wait_for("client startup", lambda: self.client.output)
        if self.client.process.poll() is not None:
            raise AssertionError(bytes(self.client.output))
        self.attached(session)

    def attached(self, session):
        wait_for("session " + session, lambda: session in self.cli("list-sessions", "--short",
                 "--no-formatting", check=False).stdout.splitlines())
        self.counter += 1
        marker = f"RECOVERED_{session}_{self.counter}"
        offset = len(self.client.output)
        wait_for("shell pane in " + session, lambda: "terminal" in
                 self.action(session, "list-panes").stdout.lower())
        self.action(session, "write-chars", "--pane-id", "terminal_0", f"printf '{marker}\\n'\n")
        try:
            wait_for("client render from " + session,
                     lambda: marker.encode() in self.client.output[offset:] or
                     self.client.process.poll() is not None)
        except AssertionError:
            raise AssertionError(("no rendered marker", bytes(self.client.output[-2500:])))
        assert self.client.process.poll() is None, (
            "client returned to terminal instead of attaching to " + session,
            self.client.process.returncode, bytes(self.client.output[-1200:]))
        assert marker.encode() in self.client.output[offset:]

    def switch(self, source, destination):
        os.write(self.client.master, bytes([ord(destination) - ord("a") + 1]))
        self.attached(destination)

    def close_focused_pane(self):
        # Use the interactive binding since closing the last pane can shut down
        # the server before a separate CLI action receives its reply.
        os.write(self.client.master, b"\x18")

    def endpoint(self, session):
        identity = self.root / (session + ".id")
        identity.unlink(missing_ok=True)
        self.action(session, "write-chars", "--pane-id", "terminal_0",
                    f'printf "%s" "$TESSERA_SESSION_ID" > "{identity}"\n')
        wait_for("immutable identity for " + session, lambda: identity.exists() and identity.read_text())
        return self.root / "runtime/tessera/contract_version_2" / identity.read_text()

    def input(self):
        self.counter += 1
        marker = f"USER_INPUT_{self.counter}"
        offset = len(self.client.output)
        os.write(self.client.master, f"printf '{marker}\\n'\r".encode())
        wait_for("user input after attachment", lambda: marker.encode() in self.client.output[offset:])

    def exited(self, timeout=10):
        self.client.process.wait(timeout=timeout)
        # The controlling terminal must be restored even after failed recovery.
        if not self.host_closed:
            wait_for("alternate screen teardown", lambda: b"\x1b[?1049l" in self.client.output)

    def recovery_expired(self, started):
        limit = started + 7
        try:
            self.exited(timeout=max(0, limit - time.monotonic()))
        except subprocess.TimeoutExpired as error:
            raise AssertionError("automatic recovery did not return to the terminal within its deadline") from error
        assert time.monotonic() < limit, "terminal teardown exceeded the recovery deadline"
        mode = termios.tcgetattr(self.client.master)[3]
        assert mode & termios.ICANON and mode & termios.ECHO, "terminal modes were not restored"

    def proxy(self, session):
        proxy = SocketProxy(self.endpoint(session), self.root)
        self.proxies.append(proxy)
        return proxy

    def close(self):
        if self.client:
            if self.host_closed:
                if self.client.process.poll() is None:
                    self.client.process.kill()
                    self.client.process.wait(timeout=5)
                self.client.reader.join(timeout=2)
            else:
                self.client.close()
        for peer in self.peers:
            peer.close()
        self.cli("kill-all-sessions", "--yes", check=False)
        for proxy in self.proxies:
            proxy.close()


def read_exact(stream, size):
    data = bytearray()
    while len(data) < size:
        chunk = stream.recv(size - len(data))
        if not chunk:
            raise EOFError()
        data.extend(chunk)
    return bytes(data)


class SocketProxy:
    """Forward real production IPC; fault only an attached interactive client."""
    def __init__(self, endpoint, root):
        self.upstream = root / (endpoint.name + ".upstream")
        endpoint.rename(self.upstream)
        self.listener = socket.socket(socket.AF_UNIX)
        self.listener.bind(str(endpoint))
        self.listener.listen()
        self.stopped = threading.Event()
        self.silent_attachment = threading.Event()
        self.suppress_attachment = False
        self.resume_attachment = None
        self.current = None
        self.send_lock = threading.Lock()
        threading.Thread(target=self.accept, daemon=True).start()

    def accept(self):
        while not self.stopped.is_set():
            try:
                if not select.select([self.listener], [], [], .1)[0]:
                    continue
                client, _ = self.listener.accept()
                server = socket.socket(socket.AF_UNIX)
                server.connect(str(self.upstream))
                threading.Thread(target=self.forward, args=(client, server, True), daemon=True).start()
                threading.Thread(target=self.forward, args=(server, client, False), daemon=True).start()
            except OSError:
                return

    def forward(self, source, destination, from_client):
        try:
            while True:
                header = read_exact(source, 4)
                body = read_exact(source, struct.unpack("<I", header)[0])
                # ClientToServerMsg.AttachClient is field 8, length-delimited.
                if from_client and body[:1] == b"\x42":
                    self.current = (source, destination)
                    if self.resume_attachment is not None:
                        self.resume_attachment.wait()
                    if self.suppress_attachment:
                        self.silent_attachment.set()
                        self.stopped.wait()
                        return
                with self.send_lock:
                    destination.sendall(header + body)
        except (OSError, EOFError):
            for stream in (source, destination):
                try:
                    stream.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
                stream.close()

    def disconnect(self, reason=None):
        wait_for("interactive attachment through proxy", lambda: self.current)
        client, server = self.current
        self.current = None
        if reason is not None:
            # ServerToClientMsg.Exit(field3), ExitMsg.exit_reason(field1).
            body = bytes([0x1a, 2, 8, reason])
            with self.send_lock:
                client.sendall(struct.pack("<I", len(body)) + body)
        for stream in (client, server):
            try:
                stream.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def close(self):
        self.stopped.set()
        if self.resume_attachment is not None:
            self.resume_attachment.set()
        self.listener.close()


def closure(s, expected=True):
    s.start()
    s.switch("a", "b")
    s.close_focused_pane()
    if expected:
        s.attached("a")
        os.write(s.client.master, b"\x04")
    s.exited()
    assert s.client.process.returncode == 0


def repeated_disconnects(s, expected=True, intentional=b"\x04"):
    if intentional == "confirm":
        s.config.write_text(s.config.read_text().replace('on_quit "quit"', 'on_quit "ask_quit"'))
    s.start()
    a = s.proxy("a")
    s.switch("a", "b")
    b = s.proxy("b")
    s.switch("b", "a")
    s.switch("a", "b")
    b.disconnect()  # Actual socket EOF, while both genuine servers remain live.
    if not expected:
        s.exited()
        assert s.client.process.returncode == 1
        wait_for(
            "transport error notice",
            lambda: b"Lost connection to the Tessera server" in s.client.output,
        )
        return
    s.attached("a")
    s.input()
    a.disconnect(reason=3)  # Existing ForceDetached protocol reason.
    s.attached("b")
    s.input()
    b.disconnect()
    s.attached("a")
    offset = len(s.client.output)
    if intentional == "signal":
        if sys.platform.startswith("linux"):
            tasks = Path(f"/proc/{s.client.process.pid}/task")
            listeners = []
            for thread in tasks.glob("*/comm"):
                try:
                    if thread.read_text().strip() == "signal_listener":
                        listeners.append(thread)
                except FileNotFoundError:
                    continue
            assert len(listeners) == 1, ("signal listeners survived a session switch", listeners)
        s.client.process.send_signal(signal.SIGTERM)
    elif intentional == "confirm":
        os.write(s.client.master, b"\x11")
        wait_for("intentional Quit confirmation", lambda: b"Leave this session?" in s.client.output[offset:])
        os.write(s.client.master, b"\r")
    else:
        os.write(s.client.master, intentional)
    s.exited()
    assert s.client.process.returncode == 0, (
        intentional,
        s.client.process.returncode,
        bytes(s.client.output[offset:])[-1200:],
    )
    if intentional in ("confirm", b"\x11"):
        wait_for("Quit goodbye", lambda: b"Bye from Tessera!" in s.client.output[offset:])


def mru_and_stale(s):
    s.start()
    s.switch("a", "b")
    s.switch("b", "c")
    s.switch("c", "a")
    s.switch("a", "b")
    s.close_focused_pane()
    s.attached("a")  # A is newer than C, despite its earlier creation.
    s.close_focused_pane()
    s.attached("c")  # Closed B cannot be selected again.
    os.write(s.client.master, b"\x04")
    s.exited()


def no_prior(s):
    s.start()
    s.close_focused_pane()
    s.exited()


def stopped_current(s):
    s.start()
    s.switch("a", "b")
    s.cli("kill-session", "b")
    s.attached("a")
    os.write(s.client.master, b"\x04")
    s.exited()


def usable_attachment_disarms_deadline(s):
    s.start()
    s.switch("a", "b")
    s.close_focused_pane()
    s.attached("a")
    try:
        s.client.process.wait(timeout=6)
    except subprocess.TimeoutExpired:
        pass
    else:
        raise AssertionError("usable automatic attachment was timed out")
    s.input()
    os.write(s.client.master, b"\x04")
    s.exited()


def skip_stale_mru(s):
    s.start()
    s.switch("a", "b")
    stale = s.endpoint("b")
    s.switch("b", "c")
    s.cli("kill-session", "b")
    wait_for("prior session socket removal", lambda: not stale.exists())
    marker = "OLDER_LIVE_SESSION"
    s.action("a", "write-chars", "--pane-id", "terminal_0", f"printf '{marker}\\n'\n")
    # A process that exits abruptly can leave its socket file behind.
    with socket.socket(socket.AF_UNIX) as abandoned:
        abandoned.bind(str(stale))
    try:
        offset = len(s.client.output)
        s.close_focused_pane()
        wait_for(
            "render from the older live session",
            lambda: marker.encode() in s.client.output[offset:]
            or s.client.process.poll() is not None,
        )
        assert marker.encode() in s.client.output[offset:], bytes(s.client.output[-1600:])
    finally:
        stale.unlink(missing_ok=True)
    os.write(s.client.master, b"\x04")
    s.exited()


def managed_history_destination(s, older=False):
    subprocess.run(["git", "init", "-q", str(s.root)], env=s.env, check=True)
    subprocess.run(["git", "-C", str(s.root), "-c", "user.name=Test", "-c",
                    "user.email=test@example.invalid", "commit", "--allow-empty", "-qm", "base"],
                   env=s.env, check=True)
    s.start()
    if older:
        s.switch("a", "b")
    offset = len(s.client.output)
    os.write(s.client.master, b"\x0f")
    wait_for("native session navigator", lambda: b"Sessions (" in s.client.output[offset:])
    offset = len(s.client.output)
    os.write(s.client.master, b"\x1bg")
    wait_for("native Git worktree controls", lambda: b"Git worktrees" in s.client.output[offset:])
    os.write(s.client.master, b"n")
    wait_for("new worktree prompt", lambda: b"New worktree branch" in s.client.output)
    os.write(s.client.master, b"history\r")

    def record():
        for db in (s.root / "data").rglob("custody.sqlite"):
            with sqlite3.connect(db) as connection:
                records = [json.loads(row[0]) for row in connection.execute("SELECT record FROM managed_worktrees")]
            for item in records:
                if item["state"] == "ready":
                    return item
    worktree = wait_for("ready managed history destination", record)
    s.attached(worktree["name"])
    assert s.endpoint(worktree["name"]).name == worktree["session_id"]
    return worktree


def managed_history(s):
    worktree = managed_history_destination(s)
    child = worktree["name"]
    marks = s.root / "shell-pid"
    command = f'printf "%s" "$$" > "{marks}"\n'
    s.action(child, "write-chars", "--pane-id", "terminal_0", command)
    shell_pid = wait_for("original managed pane shell", lambda: marks.exists() and marks.read_text())
    s.switch(child, "a")
    s.close_focused_pane()
    s.attached(child)
    assert s.endpoint(child).name == worktree["session_id"], "automatic recovery weakened the managed identity"
    marks.unlink()
    s.action(child, "write-chars", "--pane-id", "terminal_0", command)
    assert wait_for("recovered managed pane shell", lambda: marks.exists() and marks.read_text()) == shell_pid
    os.write(s.client.master, b"\x04")
    s.exited()


def managed_history_unavailable(s, condition):
    worktree = managed_history_destination(s, older=True)
    checkout = Path(worktree["path"])
    s.switch(worktree["name"], "b")
    original_sockets = {p.name for p in s.endpoint("a").parent.iterdir()}
    if condition == "renamed":
        subprocess.run(["git", "worktree", "move", str(checkout), str(s.root / "moved")],
                       cwd=s.root, env=s.env, check=True)
    elif condition == "removed":
        subprocess.run(["git", "worktree", "remove", "--force", str(checkout)],
                       cwd=s.root, env=s.env, check=True)
    else:
        checkout.chmod(0)
    try:
        s.close_focused_pane()
        s.attached("a")
        assert {p.name for p in s.endpoint("a").parent.iterdir()} <= original_sockets, (
            "automatic recovery allocated a session")
        os.write(s.client.master, b"\x04")
        s.exited()
    finally:
        if condition == "inaccessible":
            checkout.chmod(0o700)


class GitValidationGate:
    def __init__(self, scenario):
        self.root = scenario.root / "git-gate"
        self.root.mkdir()
        git = shutil.which("git", path=scenario.env["PATH"])
        assert git, "Git is required for the managed history tests"
        wrapper = self.root / "git"
        wrapper.write_text(f"""#!{sys.executable}
import json
import os
from pathlib import Path
import sys
import time

root = Path({str(self.root)!r})
arguments = sys.argv[1:]
if arguments[:1] == ["-C"]:
    checkout, query = Path(arguments[1]), arguments[2:]
else:
    checkout, query = Path.cwd(), arguments
if query[:1] == ["rev-parse"] and (root / "target").exists():
    owner, path, ordinal = json.loads((root / "target").read_text())
    if owner == os.getppid() and checkout == Path(path):
        count_file = root / "count"
        count = int(count_file.read_text()) + 1 if count_file.exists() else 1
        count_file.write_text(str(count))
        if count == ordinal:
            (root / "starting").write_text(str(os.getpid()))
            (root / "starting").rename(root / "started")
            while not (root / "release").exists():
                time.sleep(0.02)
os.execv({git!r}, [{git!r}, *arguments])
""")
        wrapper.chmod(0o700)
        scenario.env["PATH"] = f"{self.root}{os.pathsep}{scenario.env['PATH']}"

    def arm(self, scenario, worktree, ordinal):
        (self.root / "target").write_text(
            json.dumps([scenario.client.process.pid, worktree["path"], ordinal]))

    def wait(self):
        started = self.root / "started"
        return wait_for("Git validation to reach the gate",
                        lambda: started.exists() and int(started.read_text()), timeout=6)

    def release(self):
        (self.root / "release").touch()


def stalled_worktree_recovery(s, ordinal):
    gate = GitValidationGate(s)
    worktree = managed_history_destination(s)
    s.switch(worktree["name"], "a")
    gate.arm(s, worktree, ordinal)
    started = time.monotonic()
    try:
        s.close_focused_pane()
        git_pid = gate.wait()
        s.recovery_expired(started)
        try:
            os.kill(git_pid, 0)
        except ProcessLookupError:
            pass
        else:
            raise AssertionError("stalled Git validation survived automatic recovery")
    finally:
        gate.release()


def delayed_worktree_attachment(s):
    gate = GitValidationGate(s)
    worktree = managed_history_destination(s)
    child = worktree["name"]
    s.switch(child, "a")
    proxy = s.proxy(child)
    proxy.suppress_attachment = True
    gate.arm(s, worktree, 1)
    started = time.monotonic()
    try:
        s.close_focused_pane()
        gate.wait()
        time.sleep(max(0, started + 3.5 - time.monotonic()))
        gate.release()
        wait_for("automatic attach reached the silent peer", proxy.silent_attachment.is_set, timeout=3)
        s.recovery_expired(started)
    finally:
        gate.release()


def worktree_render_with_busy_index(s):
    gate = GitValidationGate(s)
    worktree = managed_history_destination(s)
    child = worktree["name"]
    marker = "MANAGED_RECOVERY_RENDER"
    offset = len(s.client.output)
    s.action(child, "write-chars", "--pane-id", "terminal_0", f"printf '{marker}\\n'\n")
    wait_for("marker in the managed pane", lambda: marker.encode() in s.client.output[offset:])
    s.switch(child, "a")
    proxy = s.proxy(child)
    proxy.resume_attachment = threading.Event()
    gate.arm(s, worktree, 1)
    index, = s.root.rglob("session_index.sqlite")
    backup = index.with_name("saved-session-index.sqlite")
    locked = index.with_name("locked-session-index.sqlite")
    connection = sqlite3.connect(locked)
    try:
        connection.execute("CREATE TABLE sessions (id TEXT PRIMARY KEY, name TEXT)")
        connection.execute("BEGIN EXCLUSIVE")
        started = time.monotonic()
        offset = len(s.client.output)
        s.close_focused_pane()
        gate.wait()
        time.sleep(max(0, started + 3.8 - time.monotonic()))
        gate.release()
        wait_for("attach validated before making the session index busy", lambda: proxy.current, timeout=2)
        index.rename(backup)
        locked.rename(index)
        proxy.resume_attachment.set()
        wait_for("managed pane rendered without waiting for the busy index",
                 lambda: marker.encode() in s.client.output[offset:],
                 timeout=max(0, started + 5.5 - time.monotonic()))
        assert s.client.process.poll() is None, "recovery exited before rendering the managed pane"
    finally:
        gate.release()
        proxy.resume_attachment.set()
        connection.close()
        if backup.exists():
            index.unlink(missing_ok=True)
            backup.rename(index)
    os.write(s.client.master, b"\x04")
    s.exited()


def blocked_worktree_metadata(s):
    worktree = managed_history_destination(s)
    s.switch(worktree["name"], "a")
    registration = Path(worktree["admin_dir"]) / "gitdir"
    backup = registration.with_name("gitdir.backup")
    registration.rename(backup)
    os.mkfifo(registration)
    try:
        started = time.monotonic()
        s.close_focused_pane()
        s.recovery_expired(started)
    finally:
        registration.unlink()
        backup.rename(registration)


def unavailable(s, reused=False):
    s.start()
    original = s.endpoint("a")
    s.switch("a", "b")
    s.cli("kill-session", "a")
    wait_for("prior session socket removal", lambda: not original.exists())
    if reused:
        # Deletion removes the registered identity before checking saved layout
        # storage. With serialization off it reports absent cache (exit 2).
        removed = s.cli("delete-session", "a", "--force", check=False)
        assert removed.returncode in (0, 2), removed.stderr
        replacement_client = TerminalClient(
            [str(s.binary), "--config", str(s.config), "--session", "a",
             "--new-session-with-layout", str(s.layout)], s.env, s.root)
        s.peers.append(replacement_client)
        wait_for("replacement session", lambda: b"\x1b]0;a\x07" in replacement_client.output)
        replacement = s.endpoint("a")
        assert replacement != original
    s.close_focused_pane()
    s.exited()
    if reused:
        assert s.action("a", "list-clients").stdout.count("terminal_") == 1


def legacy_name_reuse(s):
    s.cli("attach", "--create-background", "bootstrap")
    index = next((s.root / "cache").rglob("session_index.sqlite"))

    with sqlite3.connect(index) as connection:
        connection.execute(
            "INSERT INTO sessions (name,id,facts,created_at,last_used_at) VALUES ('a','a','{}',0,0)")
    original = s.root / "runtime/tessera/contract_version_2/a"
    s.start()
    assert s.endpoint("a") == original
    s.switch("a", "b")
    s.cli("kill-session", "a")
    wait_for("legacy session socket removal", lambda: not original.exists())
    # A new process can listen at the old pathname. Recovery must never open it.
    try:
        with socket.socket(socket.AF_UNIX) as replacement:
            replacement.bind(str(original))
            replacement.listen()
            s.close_focused_pane()
            s.exited()
            assert not select.select([replacement], [], [], 0)[0], "recovery used the legacy socket"
    finally:
        original.unlink(missing_ok=True)


def failed_destination(s, mode):
    if mode == "nonreading":
        # A valid, large Options payload exceeds an unread local socket buffer.
        s.config.write_text(s.config.read_text() + '\ncopy_command "' + "x" * 2_000_000 + '"\n')
    s.start()
    original = s.endpoint("a")
    s.switch("a", "b")
    s.cli("kill-session", "a")
    wait_for("prior session socket removal", lambda: not original.exists())
    listener = socket.socket(socket.AF_UNIX)
    listener.bind(str(original))
    accepted = threading.Event()
    release = threading.Event()
    attempts = []
    accepted_at = []

    def peer():
        while not release.is_set():
            try:
                if not select.select([listener], [], [], .1)[0]:
                    continue
                client, _ = listener.accept()
                client.settimeout(2)
                if mode == "nonreading":
                    # Read framing and message kind only. Leave the 2MB attach
                    # payload unread so write_all blocks, while still answering
                    # ordinary discovery probes without counting them as retries.
                    header = read_exact(client, 4)
                    first = read_exact(client, 1)
                    if first != b"\x42":
                        read_exact(client, struct.unpack("<I", header)[0] - 1)
                        if first == b"\x6a":
                            client.sendall(b"\x02\x00\x00\x00\x22\x00")
                        client.close()
                        continue
                    attempts.append(client)
                    accepted_at.append(time.monotonic())
                    accepted.set()
                    continue
                header = read_exact(client, 4)
                first = read_exact(client, struct.unpack("<I", header)[0])
            except (OSError, ValueError):
                continue
            except EOFError:
                client.close()
                continue
            if first[:1] != b"\x42":
                # Session discovery probes are not attachment attempts.
                if first[:1] == b"\x6a":
                    client.sendall(b"\x02\x00\x00\x00\x22\x00")
                client.close()
                continue
            attempts.append(client)
            accepted_at.append(time.monotonic())
            accepted.set()
            if mode == "reject":
                client.sendall(b"\x04\x00\x00\x00\x1a\x02\x08\x04")
            elif mode == "render-drop":
                # Render(content="x") followed by EOF, with no user input.
                client.sendall(b"\x05\x00\x00\x00\x0a\x03\x0a\x01x")
                client.close()

    if mode != "refuse":
        listener.listen()
        threading.Thread(target=peer, daemon=True).start()
    before = {p.name for p in original.parent.iterdir()}
    started = time.monotonic()
    try:
        s.close_focused_pane()
        if mode == "host-eof":
            wait_for("pending automatic attachment before host EOF", accepted.is_set)
            os.close(s.client.master)
            s.host_closed = True
        s.exited(timeout=12)
        # Measure the attachment deadline from the actual accepted connection.
        assert time.monotonic() - started < 18, "failed recovery never returned"
        if mode != "refuse":
            assert accepted.is_set(), "the actual automatic attach never reached the peer"
            assert len(attempts) == 1, ("failed destination was retried", len(attempts))
            assert time.monotonic() - accepted_at[0] < 8, "attachment exceeded its five-second deadline and teardown budget"
        assert {p.name for p in original.parent.iterdir()} <= before, "recovery allocated a new session"
    finally:
        release.set()
        for client in attempts:
            client.close()
        listener.close()
        original.unlink(missing_ok=True)


def main():
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/tessera").resolve()
    cases = [("closure-enabled", "true", closure),
             ("closure-disabled", "false", lambda s: closure(s, False)),
             ("closure-unset", "", lambda s: closure(s, False)),
             ("disconnect-enabled-detach", "true", repeated_disconnects),
             ("disconnect-enabled-quit", "true", lambda s: repeated_disconnects(s, intentional=b"\x11")),
             ("disconnect-enabled-signal", "true", lambda s: repeated_disconnects(s, intentional="signal")),
             ("disconnect-enabled-confirm-quit", "true", lambda s: repeated_disconnects(s, intentional="confirm")),
             ("disconnect-disabled", "false", lambda s: repeated_disconnects(s, False)),
             ("disconnect-unset", "", lambda s: repeated_disconnects(s, False)),
             ("mru-repeated-closures", "true", mru_and_stale),
             ("no-prior", "true", no_prior),
             ("stop-current-session", "true", stopped_current),
             ("usable-attachment-disarms-deadline", "true", usable_attachment_disarms_deadline),
             ("skip-stale-mru", "true", skip_stale_mru),
             ("managed-history", "true", managed_history),
             ("managed-history-git-stall-lookup", "true", lambda s: stalled_worktree_recovery(s, 1)),
             ("managed-history-git-stall-recheck", "true", lambda s: stalled_worktree_recovery(s, 3)),
             ("managed-history-shared-deadline", "true", delayed_worktree_attachment),
             ("managed-history-busy-index-render", "true", worktree_render_with_busy_index),
             ("managed-history-blocked-metadata", "true", blocked_worktree_metadata),
             ("unavailable", "true", unavailable),
             ("legacy-name-reuse", "true", legacy_name_reuse),
             ("reused-name", "true", lambda s: unavailable(s, True))]
    cases += [("managed-history-" + condition, "true",
               lambda s, condition=condition: managed_history_unavailable(s, condition))
              for condition in ["renamed", "removed", "inaccessible"]]
    cases += [("attach-" + mode, "true", lambda s, mode=mode: failed_destination(s, mode))
              for mode in ["refuse", "reject", "silent", "render-drop", "nonreading", "host-eof"]]
    for name, setting, check in cases:
        if len(sys.argv) > 2 and sys.argv[2] != name:
            continue
        scratch = tempfile.TemporaryDirectory(prefix="tessera-reconnect-")

        def clean_scratch():
            try:
                scratch.cleanup()
                return True
            except OSError as error:
                # A stopping server can recreate SQLite's shared memory file.
                if error.errno != errno.ENOTEMPTY:
                    raise
                return False

        try:
            scenario = Scenario(binary, Path(scratch.name), setting)
            try:
                check(scenario)
            finally:
                scenario.close()
        finally:
            wait_for("disposable session files to be removed", clean_scratch)
        print("PASS", name, flush=True)


if __name__ == "__main__":
    main()
