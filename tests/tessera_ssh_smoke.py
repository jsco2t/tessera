#!/usr/bin/env python3
"""Exercise Tessera over real SSH using isolated local and peer workspaces.

Run after cargo build --bin tessera:
    python3 tests/tessera_ssh_smoke.py target/debug/tessera

The full check needs OpenSSH client and server binaries, ss, Linux PTYs,
and permission to bind disposable loopback and local IPC sockets.
"""
import argparse
import base64
import contextlib
import errno
import getpass
import json
import os
from pathlib import Path
import re
import select
import shlex
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import quote

sys.dont_write_bytecode = True
from tessera_smoke import TerminalClient, wait_for


HOST = "dev-server"
LOOPBACK = "127.0.0.1"
LOCAL_SESSION = "local-workspace"
FIXTURE_PASSPHRASE = "test-identity-phrase"
STARTUP_TIMEOUT = 30
TERMINAL_CONTROL = re.compile(
    rb"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|"
    rb"P[^\x1b]*\x1b\\|[()][A-Za-z0-9]|[@-_])"
)


class Workspace:
    def __init__(self, root, binary, *, remote_peer=False):
        self.root = root
        self.binary = binary
        self.env = {key: value for key, value in os.environ.items()
                    if not key.startswith(("TESSERA", "ZELLIJ", "SSH_"))}
        for variable, name in [("HOME", "home"), ("XDG_CONFIG_HOME", "config"),
                               ("XDG_CACHE_HOME", "cache"), ("XDG_DATA_HOME", "data"),
                               ("XDG_RUNTIME_DIR", "run"), ("TMPDIR", "tmp")]:
            directory = root / name
            directory.mkdir(mode=0o700, parents=True)
            self.env[variable] = str(directory)
        config = root / "config.kdl"
        config.write_text('''show_startup_tips false
show_release_notes false
show_setup_screen false
default_shell "/bin/sh"
default_layout "sidebar"
''' + ('''
on_force_close "quit"
on_quit "quit"
keybinds {
    normal {
        bind "Ctrl d" { Detach; }
    }
}
''' if remote_peer else ""))
        self.socket_dir = root / "sock"
        self.env.update(TERM="xterm-256color", SHELL="/bin/sh",
                        TESSERA_CONFIG_FILE=str(config),
                        TESSERA_SOCKET_DIR=str(self.socket_dir))

    def cli(self, *args, check=True, timeout=20):
        result = subprocess.run(
            [str(self.binary), *args], cwd=self.root, env=self.env,
            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=timeout,
        )
        if check:
            assert result.returncode == 0, (args, result.returncode, result.stdout, result.stderr)
        return result

    def terminal(self, stack, *args):
        client = TerminalClient([str(self.binary), *args], self.env, self.root)
        stack.callback(client.close)
        return client

    def action(self, session, *args, check=True, timeout=20):
        return self.cli("--session", session, "action", *args, check=check, timeout=timeout)

    def panes(self, session, timeout=3):
        try:
            result = self.action(session, "list-panes", "--json", check=False, timeout=timeout)
        except subprocess.TimeoutExpired:
            return []
        if result.returncode == 0 and result.stdout.lstrip().startswith("["):
            return json.loads(result.stdout)
        return []

    def tabs(self, session):
        result = self.action(session, "list-tabs", "--json", check=False)
        if result.returncode == 0 and result.stdout.lstrip().startswith("["):
            return json.loads(result.stdout)
        return []

    def sessions(self):
        result = self.cli("list-sessions", "--short", check=False)
        return result.stdout.splitlines()

    def registered_ids(self, name):
        ids = []
        for index in (self.root / "cache").rglob("session_index*.sqlite*"):
            if index.name.endswith(("-shm", "-wal")):
                continue
            with sqlite3.connect(f"file:{index}?mode=ro", uri=True, timeout=0.2) as database:
                ids.extend(row[0] for row in database.execute(
                    "SELECT id FROM sessions WHERE name = ?", (name,)
                ))
        return ids

    def live_socket(self, identity):
        return next((path for path in self.socket_dir.rglob(identity)
                     if path.is_socket()), None)

    def stop(self):
        self.cli("kill-all-sessions", "--yes", check=False)


class Relay:
    """An ordinary TCP relay that can hold replies and break live SSH connections."""

    def __init__(self, upstream_port):
        self.listener = socket.socket()
        self.listener.bind((LOOPBACK, 0))
        self.listener.listen()
        self.listener.settimeout(0.2)
        self.port = self.listener.getsockname()[1]
        self.upstream_port = upstream_port
        self.connections = set()
        self.lock = threading.Lock()
        self.hold_replies = threading.Event()
        self.stopping = threading.Event()
        self.worker = threading.Thread(target=self._accept, daemon=True)
        self.worker.start()

    def _accept(self):
        while not self.stopping.is_set():
            try:
                local, _ = self.listener.accept()
            except TimeoutError:
                continue
            except OSError:
                return
            try:
                upstream = socket.create_connection((LOOPBACK, self.upstream_port), timeout=2)
            except OSError:
                local.close()
                continue
            connection = local, upstream
            with self.lock:
                self.connections.add(connection)
            threading.Thread(target=self._copy, args=(connection,), daemon=True).start()

    def _copy(self, connection):
        local, upstream = connection
        try:
            while not self.stopping.is_set():
                readable = [local] if self.hold_replies.is_set() else [local, upstream]
                for source in select.select(readable, [], [], 0.1)[0]:
                    if source is upstream and self.hold_replies.is_set():
                        continue
                    data = source.recv(65536)
                    if not data:
                        return
                    (upstream if source is local else local).sendall(data)
        except OSError:
            pass
        finally:
            for stream in connection:
                stream.close()
            with self.lock:
                self.connections.discard(connection)

    def disconnect(self):
        with self.lock:
            connections = list(self.connections)
        for connection in connections:
            for stream in connection:
                with contextlib.suppress(OSError):
                    stream.shutdown(socket.SHUT_RDWR)

    def close(self):
        self.stopping.set()
        self.listener.close()
        self.worker.join(timeout=3)
        self.disconnect()


def finish_process(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)


def executable(name, fallback=None):
    found = shutil.which(name) or fallback
    assert found and os.access(found, os.X_OK), f"Required fixture command missing: {name}"
    return found


class SshFixture:
    def __init__(self, stack, root, local, peer, legacy_binary=None):
        self.root = root
        root.mkdir(mode=0o700)
        ssh = executable("ssh")
        sshd = executable("sshd", "/usr/sbin/sshd")
        ssh_keygen = executable("ssh-keygen")
        for name in ("host", "client", "rejected", "locked"):
            passphrase = FIXTURE_PASSPHRASE if name == "locked" else ""
            subprocess.run([ssh_keygen, "-q", "-t", "ed25519", "-N", passphrase,
                            "-f", str(root / name)], check=True, timeout=10)
        keys = root / "authorized_keys"
        keys.write_text((root / "client.pub").read_text() + (root / "locked.pub").read_text())
        keys.chmod(0o600)

        # Keep the remote configuration and command fixtures off the caller's SSH
        # files. ForceCommand restores the usual remote shell execution semantics
        # after selecting this test workspace and its Tessera binary.
        self._write_remote_command(peer, legacy_binary)
        with socket.socket() as reservation:
            reservation.bind((LOOPBACK, 0))
            self.port = reservation.getsockname()[1]
        config = root / "sshd_config"
        config.write_text(f"""Port {self.port}
ListenAddress {LOOPBACK}
HostKey {root / "host"}
PidFile {root / "sshd.pid"}
AuthorizedKeysFile {keys}
PubkeyAuthentication yes
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
PrintMotd no
PermitUserEnvironment no
StrictModes no
AllowUsers {getpass.getuser()}
AcceptEnv TESSERA_SSH_TEST_CASE
ForceCommand {root / "remote-command"}
""")
        subprocess.run([sshd, "-t", "-f", str(config)], check=True, timeout=10)
        log = stack.enter_context((root / "sshd.log").open("w+"))
        daemon = subprocess.Popen([sshd, "-D", "-e", "-f", str(config)],
                                  stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                                  start_new_session=True)
        stack.callback(finish_process, daemon)

        def listening():
            assert daemon.poll() is None, (root / "sshd.log").read_text()
            return "Server listening" in (root / "sshd.log").read_text()

        wait_for("disposable sshd listening on loopback", listening)
        self.relay = Relay(self.port)
        stack.callback(self.relay.close)
        refused = stack.enter_context(socket.socket())
        refused.bind((LOOPBACK, 0))
        self.refused_port = refused.getsockname()[1]
        self._write_client_config(ssh, local)
        self.ssh = ssh

    def _write_remote_command(self, peer, legacy_binary):
        environment = {variable: peer.env[variable] for variable in
                       ("HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME",
                        "XDG_RUNTIME_DIR", "TMPDIR", "TESSERA_CONFIG_FILE",
                        "TESSERA_SOCKET_DIR")}
        bindir = self.root / "peer-bin"
        bindir.mkdir()
        (bindir / "tessera").symlink_to(peer.binary)
        legacy_bindir = self.root / "legacy-peer-bin"
        if legacy_binary:
            legacy_bindir.mkdir()
            (legacy_bindir / "tessera").symlink_to(legacy_binary)
        empty_bin = self.root / "empty-bin"
        empty_bin.mkdir()
        broken_config = self.root / "bad-config.kdl"
        broken_config.write_text('invalid-setting {\n')
        self.gated_config = self.root / "startup-config.kdl"
        command = self.root / "remote-command"
        command.write_text(f"""#!{sys.executable}
import base64
import os
from pathlib import Path
import shlex
import time

root = Path({str(self.root)!r})
env = {{key: os.environ[key] for key in ("TERM", "SSH_CONNECTION", "SSH_TTY")
       if key in os.environ}}
env.update({environment!r})
env.update(SHELL="/bin/sh", PATH={str(bindir) + ":/usr/bin:/bin"!r})
case = os.environ.get("TESSERA_SSH_TEST_CASE", "")
if case == "bad-start":
    env["TESSERA_CONFIG_FILE"] = {str(broken_config)!r}
elif case == "mid-start":
    env["TESSERA_CONFIG_FILE"] = {str(self.gated_config)!r}
elif case == "no-tessera":
    env["PATH"] = {str(empty_bin)!r}
if case == "lost-reply":
    try:
        (root / "arm-peer-start").unlink()
    except FileNotFoundError:
        pass
    else:
        (root / "peer-start-entered").touch()
        expires = time.monotonic() + 25
        while not (root / "allow-peer-start").exists():
            if time.monotonic() >= expires:
                raise SystemExit("test fixture start gate timed out")
            time.sleep(0.03)
if "SSH_TTY" in env and (root / "track-identity-attach").exists():
    request = shlex.split(os.environ["SSH_ORIGINAL_COMMAND"])[-1]
    with (root / "identity-attaches").open("ab") as requests:
        requests.write(base64.urlsafe_b64decode(request + "=" * (-len(request) % 4)) + b"\\n")
    if (root / "hold-identity-attach").exists():
        (root / "identity-attach-entered").touch()
        expires = time.monotonic() + 25
        while (root / "hold-identity-attach").exists():
            if time.monotonic() >= expires:
                raise SystemExit("test fixture attach gate timed out")
            time.sleep(0.03)
if (root / "use-legacy-peer").exists():
    env["PATH"] = {str(legacy_bindir) + ":/usr/bin:/bin"!r}
os.chdir({str(peer.root)!r})
os.execve("/bin/sh", ["/bin/sh", "-c", os.environ["SSH_ORIGINAL_COMMAND"]], env)
""")
        command.chmod(0o700)

    def _write_client_config(self, ssh, local):
        root = self.root
        known = root / "known_hosts"
        host_key = " ".join((root / "host.pub").read_text().split()[:2])
        known.write_text(f"[{LOOPBACK}]:{self.relay.port} {host_key}\n")
        wrong = root / "wrong_known_hosts"
        wrong_key = " ".join((root / "client.pub").read_text().split()[:2])
        wrong.write_text(f"[{LOOPBACK}]:{self.relay.port} {wrong_key}\n")
        unknown = root / "empty_known_hosts"
        unknown.touch()
        config = root / "ssh_config"
        with config.open("w") as opened:
            opened.write("IgnoreUnknown SessionType,StdinNull,ForkAfterAuthentication,TesseraTestFutureOption\n"
                         "TesseraTestFutureOption yes\n")
            variants = [
                (HOST, known, "client", self.relay.port),
                ("background-alias", known, "client", self.relay.port),
                ("agent-key", known, "locked", self.relay.port),
                ("mid-start", known, "client", self.relay.port),
                ("lost-reply", known, "client", self.relay.port),
                ("bad-start", known, "client", self.relay.port),
                ("no-tessera", known, "client", self.relay.port),
                ("bad-auth", known, "rejected", self.relay.port),
                ("wrong-host", wrong, "client", self.relay.port),
                ("unknown-host", unknown, "client", self.relay.port),
                ("refused", known, "client", self.refused_port),
            ]
            for alias, host_file, identity, port in variants:
                opened.write(f"""Host {alias}
    HostName {LOOPBACK}
    Port {port}
    User {getpass.getuser()}
    IdentityFile {root / identity}
    UserKnownHostsFile {host_file}
    SetEnv TESSERA_SSH_TEST_CASE={alias}
""")
                if alias in ("wrong-host", "unknown-host"):
                    opened.write("    NoHostAuthenticationForLocalhost yes\n")
                if alias == "background-alias":
                    opened.write("    SessionType none\n    StdinNull yes\n"
                                 "    ForkAfterAuthentication yes\n")
            opened.write("""Host *
    IdentityAgent none
    IdentitiesOnly yes
    GlobalKnownHostsFile none
""")
        bindir = root / "bin"
        bindir.mkdir()
        wrapper = bindir / "ssh"
        wrapper.write_text(f"#!/bin/sh\nexec {shlex.quote(ssh)} -F {shlex.quote(str(config))} \"$@\"\n")
        wrapper.chmod(0o700)
        local.env["PATH"] = str(bindir) + os.pathsep + local.env.get("PATH", os.defpath)
        self.client_config = config

    def verify(self):
        probe = subprocess.run(
            [self.ssh, "-F", str(self.client_config), "-o", "BatchMode=yes",
             "-o", "StrictHostKeyChecking=yes", "-T", HOST, "printf ssh-fixture-ready"],
            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=10,
        )
        assert probe.returncode == 0 and probe.stdout == "ssh-fixture-ready", probe


def verify_registry(local):
    result = local.cli("remote", "add", HOST, check=False)
    assert result.returncode == 0, (
        "registering an SSH alias must succeed without an HTTP URL or token",
        result.returncode, result.stdout, result.stderr,
    )
    listed = local.cli("remote", "list").stdout
    assert HOST in listed, listed


def session_url(session, alias=HOST):
    return f"ssh://{alias}/{quote(session, safe='')}"


def send(client, data):
    os.write(client.master, data)


def identity_command(marker):
    return "printf '%s %s' \"$TESSERA_SESSION_ID\" \"$$\" > " + shlex.quote(str(marker))


def shell_identity(client, marker, after=0):
    expect_text(client, "$ ", after=after)
    send(client, identity_command(marker).encode() + b"\r")
    return wait_for(marker.name, lambda: marker.read_text() if marker.exists() else None)


def session_shell_identity(peer, session, marker):
    def live_pane():
        return next((f"terminal_{pane['id']}" for pane in peer.panes(session)
                     if not pane["is_plugin"] and not pane["exited"]), None)

    pane = wait_for(f"{session} has a running shell", live_pane)
    peer.action(session, "write-chars", "--pane-id", pane, identity_command(marker) + "\n")
    return wait_for(marker.name, lambda: marker.read_text() if marker.exists() else None)


def exited(client, description, timeout=STARTUP_TIMEOUT):
    status = client.process.wait(timeout=timeout)
    client.reader.join(timeout=2)
    output = bytes(client.output).decode(errors="replace")
    assert status != 0, (description, status, output[-5000:])
    return output


def detached(client):
    send(client, b"\x04")
    status = client.process.wait(timeout=STARTUP_TIMEOUT)
    assert status == 0, (status, bytes(client.output[-5000:]))


def await_workspace(peer, session):
    wait_for(f"{session} has initialized its panes", lambda: peer.panes(session), STARTUP_TIMEOUT)
    identities = peer.registered_ids(session)
    assert len(identities) == 1, (session, identities)
    identity = identities[0]
    assert peer.live_socket(identity), (session, identity)
    assert peer.sessions().count(session) == 1, peer.sessions()
    return identity


def verify_cli(stack, local, peer, fixture):
    peer.terminal(stack, "--session", "work-long")
    await_workspace(peer, "work-long")
    with contextlib.ExitStack() as attempt:
        missing = local.terminal(attempt, "attach", session_url("work"))
        output = exited(missing, "attach by a nonexistent exact name")
        assert "work" in output and any(word in output.lower() for word in
                                        ("not found", "no session", "lookup")), output
        assert peer.sessions() == ["work-long"], peer.sessions()

    created = local.terminal(stack, "attach", "--create", session_url("work"))
    identity = await_workspace(peer, "work")
    first_shell = shell_identity(created, fixture.root / "first-shell")
    assert first_shell.split()[0] == identity, first_shell
    detached(created)
    attached = local.terminal(stack, "attach", session_url("work"))
    assert shell_identity(attached, fixture.root / "second-shell") == first_shell
    fixture.relay.disconnect()
    dropped = exited(attached, "unexpected transport disconnect")
    assert any(term in dropped.lower() for term in ("connection", "disconnect", "ssh")), dropped
    assert await_workspace(peer, "work") == identity
    retry = local.terminal(stack, "attach", session_url("work"))
    assert shell_identity(retry, fixture.root / "retry-shell") == first_shell
    detached(retry)

    literal = "work space;literal"
    named = local.terminal(stack, "attach", "--create", session_url(literal))
    name_id = await_workspace(peer, literal)
    assert shell_identity(named, fixture.root / "literal-shell").split()[0] == name_id
    detached(named)


def verify_session_switch(stack, local, peer, fixture):
    origin = await_workspace(peer, "work")
    destination = session_shell_identity(peer, "work-long", fixture.root / "switch-destination")
    peer.action("work-long", "write-chars", "printf '\\nSWITCH-DESTINATION-READY\\n'\n")
    client = local.terminal(stack, "attach", session_url("work"))
    assert shell_identity(client, fixture.root / "switch-origin").split()[0] == origin
    before = len(client.output)
    peer.action("work", "switch-session", "work-long")
    expect_text(client, "SWITCH-DESTINATION-READY", after=before)
    assert shell_identity(client, fixture.root / "after-switch", after=before) == destination
    fixture.relay.disconnect()
    exited(client, "SSH transport loss after switching sessions")
    assert await_workspace(peer, "work") == origin
    assert await_workspace(peer, "work-long") == destination.split()[0]
    retry = local.terminal(stack, "attach", session_url("work-long"))
    assert shell_identity(retry, fixture.root / "retry-after-switch") == destination
    detached(retry)


def verify_foreground_alias(stack, local, peer, fixture):
    alias = "background-alias"
    local.cli("remote", "add", alias)
    identity = await_workspace(peer, "work-long")
    client = local.terminal(stack, "attach", session_url("work-long", alias))
    assert shell_identity(client, fixture.root / "foreground-input").split()[0] == identity
    detached(client)
    local.cli("remote", "remove", alias)


def verify_lost_start_reply(stack, local, peer, fixture):
    local.cli("remote", "add", "lost-reply")
    (fixture.root / "arm-peer-start").touch()
    session = "start-retry"
    address = session_url(session, "lost-reply")
    interrupted = local.terminal(stack, "attach", "--create", address)
    try:
        wait_for("authenticated SSH peer received the start command",
                 (fixture.root / "peer-start-entered").exists)
        fixture.relay.hold_replies.set()
        (fixture.root / "allow-peer-start").touch()
        identity = await_workspace(peer, session)
        initial_shell = session_shell_identity(peer, session, fixture.root / "start-before-reply")
        assert interrupted.process.poll() is None
        assert b"\x1b[?1049h" not in interrupted.output, bytes(interrupted.output[-5000:])
        fixture.relay.disconnect()
        exited(interrupted, "connection loss before the start reply")
    finally:
        fixture.relay.hold_replies.clear()
        (fixture.root / "allow-peer-start").touch()
    retry = local.terminal(stack, "attach", "--create", address)
    assert shell_identity(retry, fixture.root / "recovered-start-id") == initial_shell
    assert initial_shell.split()[0] == identity
    assert peer.sessions().count(session) == 1
    detached(retry)

    race = session_url("concurrent-starts")
    left = local.terminal(stack, "attach", "--create", race)
    right = local.terminal(stack, "attach", "--create", race)
    identity = await_workspace(peer, "concurrent-starts")
    left_shell = shell_identity(left, fixture.root / "concurrent-left")
    right_shell = shell_identity(right, fixture.root / "concurrent-right")
    assert left_shell == right_shell and left_shell.split()[0] == identity
    detached(left)
    detached(right)


def feed_config(path, config):
    try:
        writer = os.open(path, os.O_WRONLY | os.O_NONBLOCK)
    except OSError as error:
        if error.errno == errno.ENXIO:
            return False
        raise
    with os.fdopen(writer, "wb") as stream:
        stream.write(config)
    return True


@contextlib.contextmanager
def gate_peer_config(peer, fixture, suffix):
    config = Path(peer.env["TESSERA_CONFIG_FILE"]).read_bytes()
    fifo = fixture.gated_config
    fifo.unlink(missing_ok=True)
    os.mkfifo(fifo, mode=0o600)
    try:
        yield fifo, config
    finally:
        pending = fifo.with_suffix(f".pending-{suffix}")
        fifo.rename(pending)
        fifo.write_bytes(config)
        # A process may already have a pending open on the original inode,
        # whereas all later configuration reads should see the regular file.
        feed_config(pending, config)


def verify_drop_after_bind(stack, local, peer, fixture):
    local.cli("remote", "add", "mid-start")
    bound = "during-initialization"
    address = session_url(bound, "mid-start")
    with gate_peer_config(peer, fixture, bound) as (fifo, config):
        interrupted = local.terminal(stack, "attach", "--create", address)

        def bound_identity():
            identities = peer.registered_ids(bound)
            if len(identities) == 1 and peer.live_socket(identities[0]):
                return identities[0]
            # Let the worker read config. Once the daemon binds, withhold its
            # first-client config read so the connection drops before readiness.
            feed_config(fifo, config)

        identity = wait_for("startup bound the indexed socket", bound_identity, STARTUP_TIMEOUT)
        assert not peer.panes(bound, timeout=0.6), "startup was already ready before the cut"
        assert interrupted.process.poll() is None
        fixture.relay.disconnect()
        exited(interrupted, "disconnect after socket binding before initialization", timeout=10)
    retry = local.terminal(stack, "attach", "--create", address)
    assert await_workspace(peer, bound) == identity
    assert shell_identity(retry, fixture.root / "bound-start-id").split()[0] == identity
    detached(retry)


def verify_start_deadline(stack, local, peer, fixture):
    local.cli("remote", "add", "mid-start")
    session = "startup-deadline"
    address = session_url(session, "mid-start")
    with gate_peer_config(peer, fixture, session):
        pending = local.terminal(stack, "attach", "--create", address)
        identities = wait_for("detached initializer registered the name",
                              lambda: peer.registered_ids(session))
        assert len(identities) == 1, identities
        identity = identities[0]
        output = exited(pending, "foreground SSH startup deadline", timeout=25)
        lower = output.lower()
        assert "retry" in lower and any(word in lower for word in
                                        ("timeout", "timed out", "unfinished", "still")), output
        assert not peer.live_socket(identity), "the blocked initializer already bound its socket"
    # The foreground request has already exited. The original worker must
    # finish without a competing request or a new indexed identity.
    assert await_workspace(peer, session) == identity
    retry = local.terminal(stack, "attach", "--create", address)
    assert shell_identity(retry, fixture.root / "deadline-retry-id").split()[0] == identity
    detached(retry)


def expect_text(client, text, after=0):
    data = text.encode() if isinstance(text, str) else text
    try:
        wait_for(f"{text!r} on the terminal",
                 lambda: data in TERMINAL_CONTROL.sub(b"", client.output[after:]))
    except AssertionError as error:
        tail = TERMINAL_CONTROL.sub(b"", client.output[-7500:]).decode(errors="replace")
        raise AssertionError((text, tail)) from error


def open_manager_remote(client, name, create, alias=HOST, discovery_failed=False):
    before = len(client.output)
    send(client, b"\x00i")
    expect_text(client, "Ctrl e", after=before)
    before = len(client.output)
    send(client, b"\x05")
    expect_text(client, alias, after=before)
    if discovery_failed:
        expect_text(client, "login needed", after=before)
    send(client, b"\x1b[C")
    before = len(client.output)
    send(client, b"\r")
    expect_text(client, "Session name", after=before)
    expect_text(client, "Attach", after=before)
    expect_text(client, "Start", after=before)
    before = len(client.output)
    send(client, name.encode())
    expect_text(client, name, after=before)
    send(client, b"\r")
    if create:
        send(client, b"\t")
    send(client, b"\r")


def focus_remote_guest(client, after):
    expect_text(client, "Nested Tessera session detected", after=after)
    expect_text(client, "Control this session on focus", after=after)
    send(client, b"2")


def wait_for_held_pane(local, tab):
    return wait_for(
        f"{tab} holds an exited SSH command",
        lambda: next((pane for pane in local.panes(LOCAL_SESSION)
                      if pane["tab_name"] == tab and not pane["is_plugin"] and pane["exited"]),
                     None),
    )


def select_tab(client, local, name):
    tab = wait_for(
        f"{name} tab",
        lambda: next((tab for tab in local.tabs(LOCAL_SESSION) if tab["name"] == name), None),
    )
    key = str(tab["position"] + 1).encode()
    assert len(key) == 1, tab
    send(client, b"\x00" + key)
    wait_for(f"{name} becomes the active tab",
             lambda: any(tab["name"] == name and tab["active"]
                         for tab in local.tabs(LOCAL_SESSION)))


def select_discovered_workspace(client, label, tab=None, pane=None):
    before = len(client.output)
    send(client, b"\x00o")
    expect_text(client, "<F1> all keys", after=before)
    expect_text(client, label, after=before)
    send(client, label.encode())
    expect_text(client, "attach in a new SSH tab", after=before)
    send(client, b"\x1b[B")
    if tab:
        before = len(client.output)
        send(client, b"\x1b[C")
        expect_text(client, tab, after=before)
        send(client, b"\x1b[C")
    if pane:
        before = len(client.output)
        send(client, b"\x1b[C")
        expect_text(client, pane, after=before)
        send(client, b"\x1b[C")


def verify_discovered_identity(stack, local, peer, fixture, legacy_binary):
    client = local.terminal(stack, "--session", LOCAL_SESSION)
    await_workspace(local, LOCAL_SESSION)
    local.action(LOCAL_SESSION, "rename-tab", "Original workspace")
    (fixture.root / "track-identity-attach").touch()
    recorded = fixture.root / "identity-attaches"
    last_request_count = 0

    def assert_attach(identity, pane):
        nonlocal last_request_count
        def observed():
            requests = recorded.read_text().splitlines() if recorded.exists() else []
            return requests if len(requests) > last_request_count else None
        requests = wait_for("one new SSH attach request", observed)
        assert len(requests) == last_request_count + 1, requests
        assert json.loads(requests[-1]) == {"AttachById": {"session_id": identity, "pane": pane}}, requests
        last_request_count += 1

    def return_to_origin(label):
        select_tab(client, local, "Original workspace")
        tab = next(tab for tab in local.tabs(LOCAL_SESSION) if tab["name"] == label)
        local.action(LOCAL_SESSION, "close-tab", "--tab-id", str(tab["tab_id"]))

    for stop_before_attach in (False, True):
        name = "stopped-selection" if stop_before_attach else "renamed-selection"
        renamed = f"original-{name}"
        label = f"{HOST}/{name}"
        focused_tab = f"focus-{name}"
        focused_pane = f"pane-{name}"
        peer.terminal(stack, "--session", name)
        original_id = await_workspace(peer, name)
        peer.action(name, "rename-tab", focused_tab)
        pane = next(pane for pane in peer.panes(name) if not pane["is_plugin"])
        peer.action(name, "rename-pane", focused_pane,
                    "--pane-id", f"terminal_{pane['id']}")

        select_discovered_workspace(client, label, focused_tab,
                                    focused_pane if stop_before_attach else None)
        gate = fixture.root / "hold-identity-attach"
        entered = fixture.root / "identity-attach-entered"
        entered.unlink(missing_ok=True)
        gate.touch()
        before = len(client.output)
        try:
            send(client, b"\r")
            wait_for("selected Sessions command reaches the gated SSH peer", entered.exists)
            peer.action(name, "rename-session", renamed)
            assert await_workspace(peer, renamed) == original_id
            if stop_before_attach:
                peer.cli("kill-session", renamed)
                wait_for("the selected workspace socket disappears", lambda: not peer.live_socket(original_id))
            peer.terminal(stack, "--session", name)
            replacement_id = await_workspace(peer, name)
            assert original_id != replacement_id, original_id
        finally:
            gate.unlink(missing_ok=True)

        if not stop_before_attach:
            focus_remote_guest(client, after=before)
            attached = shell_identity(client, fixture.root / "renamed-attach", after=before)
            assert attached.split()[0] == original_id, (original_id, replacement_id, attached)
            assert_attach(original_id, {"Terminal": pane["id"]})
            fixture.relay.disconnect()
            assert wait_for_held_pane(local, label)["exit_status"] not in (None, 0)
            if legacy_binary:
                downgrade = fixture.root / "use-legacy-peer"
                downgrade.touch()
                try:
                    before = len(client.output)
                    send(client, b"\r")
                    expect_text(client, "update Tessera on the host", after=before)
                    assert wait_for_held_pane(local, label)["exit_status"] not in (None, 0)
                    assert_attach(original_id, {"Terminal": pane["id"]})
                finally:
                    downgrade.unlink()
            peer.cli("kill-session", renamed)
            wait_for("the originally attached workspace stops", lambda: not peer.live_socket(original_id))
        else:
            assert wait_for_held_pane(local, label)["exit_status"] not in (None, 0)
            expect_text(client, "SSH selection is stale", after=before)
            assert_attach(original_id, {"Terminal": pane["id"]})

        before = len(client.output)
        send(client, b"\r")
        expect_text(client, "SSH selection is stale", after=before)
        expect_text(client, "refresh", after=before)
        assert wait_for_held_pane(local, label)["exit_status"] not in (None, 0)
        assert_attach(original_id, {"Terminal": pane["id"]})

        return_to_origin(label)
        select_discovered_workspace(client, label)
        before = len(client.output)
        send(client, b"\r")
        focus_remote_guest(client, after=before)
        attached = shell_identity(client, fixture.root / f"replacement-{name}", after=before)
        assert attached.split()[0] == replacement_id, (original_id, replacement_id, attached)
        assert_attach(replacement_id, None)
        send(client, b"\x04")
        assert wait_for_held_pane(local, label)["exit_status"] == 0
        return_to_origin(label)

    request = base64.urlsafe_b64encode(b'"Inventory"').decode().rstrip("=")
    old_inventory = subprocess.run(
        [fixture.ssh, "-F", str(fixture.client_config), "-o", "BatchMode=yes", "-T",
         HOST, "tessera", "ssh-peer", request],
        stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True, timeout=10,
    )
    inventory = json.loads(old_inventory.stdout)["Inventory"]
    assert not inventory["sessions"], inventory
    assert any(entry[0] == name for entry in inventory["attention"]), inventory

    if legacy_binary:
        downgrade = fixture.root / "use-legacy-peer"
        downgrade.touch()
        try:
            before = len(client.output)
            send(client, b"\x00o")
            expect_text(client, "<F1> all keys", after=before)
            send(client, b"\x05")
            expect_text(client, "updated Tessera", after=before)
            send(client, b"\x05")
            before = len(client.output)
            send(client, label.encode())
            expect_text(client, "attach in a new SSH tab", after=before)
            before = len(client.output)
            send(client, b"\r")
            expect_text(client, "SSH attach needs an ID", after=before)
            assert all(tab["name"] != label for tab in local.tabs(LOCAL_SESSION))
            assert len(recorded.read_text().splitlines()) == last_request_count

            manual = local.terminal(stack, "attach", session_url(name))
            attached = shell_identity(manual, fixture.root / "legacy-manual-attach")
            assert attached.split()[0] == replacement_id, (replacement_id, attached)
            detached(manual)
        finally:
            downgrade.unlink()


def verify_manager(stack, local, peer, fixture):
    client = local.terminal(stack, "--session", LOCAL_SESSION)
    await_workspace(local, LOCAL_SESSION)
    original = shell_identity(client, fixture.root / "original-shell")
    local.action(LOCAL_SESSION, "rename-tab", "Original workspace")

    before = len(client.output)
    open_manager_remote(client, "work", create=False)
    attach_tab = f"{HOST}/work"
    wait_for("Session Manager's attach tab",
             lambda: any(tab["name"] == attach_tab and tab["active"]
                         for tab in local.tabs(LOCAL_SESSION)))
    focus_remote_guest(client, after=before)
    existing = shell_identity(client, fixture.root / "manager-attach", after=before)
    assert existing == (fixture.root / "first-shell").read_text(), existing
    send(client, b"\x04")
    assert wait_for_held_pane(local, attach_tab)["exit_status"] == 0
    assert client.process.poll() is None
    before = len(client.output)
    select_tab(client, local, "Original workspace")
    assert shell_identity(client, fixture.root / "original-after-detach", after=before) == original

    created = "manager-start"
    before = len(client.output)
    open_manager_remote(client, created, create=True)
    start_tab = f"{HOST}/{created}"
    wait_for("Session Manager's start tab",
             lambda: any(tab["name"] == start_tab and tab["active"]
                         for tab in local.tabs(LOCAL_SESSION)))
    identity = await_workspace(peer, created)
    focus_remote_guest(client, after=before)
    new_shell = shell_identity(client, fixture.root / "manager-created", after=before)
    assert new_shell.split()[0] == identity, new_shell

    before = len(client.output)
    fixture.relay.disconnect()
    assert wait_for_held_pane(local, start_tab)["exit_status"] not in (None, 0)
    expect_text(client, "SSH connection failed", after=before)
    expect_text(client, "Press Enter to retry", after=before)
    assert await_workspace(peer, created) == identity
    assert client.process.poll() is None
    before = len(client.output)
    select_tab(client, local, "Original workspace")
    assert shell_identity(client, fixture.root / "original-after-drop", after=before) == original
    select_tab(client, local, start_tab)
    before = len(client.output)
    send(client, b"\r")
    focus_remote_guest(client, after=before)
    assert shell_identity(client, fixture.root / "manager-reconnected", after=before) == new_shell
    assert peer.sessions().count(created) == 1

    # The encrypted test key has no agent. Background discovery cannot unlock
    # it, but manual exact-name attach can prompt in the command pane.
    send(client, b"\x04")
    assert wait_for_held_pane(local, start_tab)["exit_status"] == 0
    select_tab(client, local, "Original workspace")
    local.cli("remote", "add", "agent-key")
    before = len(client.output)
    open_manager_remote(client, "work", create=False,
                        alias="agent-key", discovery_failed=True)
    expect_text(client, "Enter passphrase", after=before)
    before = len(client.output)
    send(client, FIXTURE_PASSPHRASE.encode() + b"\r")
    focus_remote_guest(client, after=before)
    assert shell_identity(client, fixture.root / "manager-manual-auth", after=before) == existing


def verify_failures(local, peer, fixture):
    cases = [
        ("wrong-host", False, ("host key", "host identification")),
        ("unknown-host", False, ("host key", "host authenticity")),
        ("no-tessera", False, ("not found", "not installed", "unavailable")),
        ("bad-start", True, ("startup", "configuration", "config")),
        ("bad-auth", False, ("auth", "permission denied")),
        ("refused", False, ("connection refused", "connection failed", "connect")),
    ]
    trusted_hosts = (fixture.root / "known_hosts").read_bytes()
    unknown_hosts = (fixture.root / "empty_known_hosts").read_bytes()
    for alias, create, expected in cases:
        local.cli("remote", "add", alias)
        with contextlib.ExitStack() as attempt:
            flags = ["--create"] if create else []
            client = local.terminal(attempt, "attach", *flags, session_url("failure", alias))
            output = exited(client, alias)
            assert any(category in output.lower() for category in expected), (alias, output)
        assert not peer.panes("failure"), alias
    assert (fixture.root / "known_hosts").read_bytes() == trusted_hosts
    assert (fixture.root / "empty_known_hosts").read_bytes() == unknown_hosts


def verify_no_http(local, peer):
    attach_help = local.cli("attach", "--help").stdout
    add_help = local.cli("remote", "add", "--help").stdout
    for flag in ("--token", "--remember", "--forget", "--ca-cert", "--insecure"):
        assert flag not in attach_help + add_help, flag
    for retired in (("web", "--help"), ("remote", "login", "--help"),
                    ("attach", "--token", "removed"), ("attach", "--insecure")):
        assert local.cli(*retired, check=False).returncode != 0, retired
    with contextlib.ExitStack() as attempt:
        old_url = local.terminal(attempt, "attach", "http://127.0.0.1:1/old")
        exited(old_url, "retired HTTP remote URL")
        assert "old" not in local.sessions()

    sockets = subprocess.run([executable("ss"), "-H", "-a", "-t", "-u", "-n", "-p"],
                             capture_output=True, text=True, check=True, timeout=10).stdout
    owned = [str(workspace.socket_dir).encode() for workspace in (local, peer)]
    for row in sockets.splitlines():
        if '"tessera",' not in row:
            continue
        for match in re.finditer(r'"tessera",pid=(\d+)', row):
            try:
                environment = Path("/proc", match.group(1), "environ").read_bytes().split(b"\0")
            except OSError:
                continue
            assert not any(b"TESSERA_SOCKET_DIR=" + directory in environment for directory in owned), row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", default="target/debug/tessera", type=Path)
    parser.add_argument("--legacy-binary", type=Path,
                        help="test held retries against a peer predating identity-aware discovery")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--registry-only", action="store_true",
                       help="exercise alias registration without starting an SSH server")
    modes.add_argument("--fixture-only", action="store_true",
                       help="exercise the isolated SSH server and transport without Tessera's remote CLI")
    modes.add_argument("--identity-only", action="store_true",
                       help="exercise discovered Sessions attach and held retry over disposable SSH")
    args = parser.parse_args()
    binary = args.binary.resolve()
    with tempfile.TemporaryDirectory(prefix="tessera-ssh-") as scratch:
        root = Path(scratch)
        local = Workspace(root / "local", binary)
        if not args.fixture_only:
            verify_registry(local)
            print("PASS: persisted SSH alias registration and listing")
            invalid_local_attach = local.cli(
                "attach", "local-only",
                "--remote-session-id", "0123456789ab", check=False,
            )
            assert invalid_local_attach.returncode == 2, invalid_local_attach
            assert "Remote attach options require an SSH target." in invalid_local_attach.stderr
        if args.registry_only:
            return
        peer = Workspace(root / "peer", binary, remote_peer=True)
        with contextlib.ExitStack() as stack:
            legacy_binary = args.legacy_binary.resolve() if args.legacy_binary else None
            fixture = SshFixture(stack, root / "ssh", local, peer, legacy_binary)
            fixture.verify()
            print("PASS: isolated loopback OpenSSH with verified host and user keys", flush=True)
            if args.fixture_only:
                return
            stack.callback(local.stop)
            stack.callback(peer.stop)
            if args.identity_only:
                verify_discovered_identity(stack, local, peer, fixture, legacy_binary)
                print("PASS: discovered SSH attach, stale held retry and deliberate reselection", flush=True)
                return
            verify_cli(stack, local, peer, fixture)
            print("PASS: exact SSH attach, create, forced disconnect and same-pane retry", flush=True)
            verify_session_switch(stack, local, peer, fixture)
            print("PASS: native session switch and transport loss preserve both sessions", flush=True)
            verify_foreground_alias(stack, local, peer, fixture)
            print("PASS: Tessera runs an interactive command with a background SSH alias", flush=True)
            verify_lost_start_reply(stack, local, peer, fixture)
            print("PASS: lost start reply and concurrent starts preserve one session identity", flush=True)
            verify_drop_after_bind(stack, local, peer, fixture)
            print("PASS: disconnect before readiness and retry retain the original bound identity",
                  flush=True)
            verify_start_deadline(stack, local, peer, fixture)
            print("PASS: startup wait is bounded and its detached owner completes at the original ID",
                  flush=True)
            verify_manager(stack, local, peer, fixture)
            print("PASS: Session Manager attach, start, local tab and held-pane SSH retry", flush=True)
            verify_failures(local, peer, fixture)
            verify_no_http(local, peer)
            print("PASS: distinct SSH failures, no Tessera network sockets or retired HTTP flags",
                  flush=True)


if __name__ == "__main__":
    main()
