#!/usr/bin/env python3
"""Verify native worktree controls and real shell cleanup in disposable state.

Run after cargo build --bin tessera:
python3 tests/tessera_worktree_smoke.py target/debug/tessera
The child servers need permission to bind local IPC sockets.
"""
import json
import os
from pathlib import Path
import shlex
import signal
import sqlite3
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from tessera_smoke import TerminalClient, wait_for


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


def main():
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/tessera").resolve()
    with tempfile.TemporaryDirectory(prefix="tessera-worktree-smoke-") as scratch:
        root = Path(scratch)
        env = {key: value for key, value in os.environ.items() if not key.startswith("TESSERA")}
        for key, name in [("HOME", "home"), ("XDG_CONFIG_HOME", "config"),
                          ("XDG_CACHE_HOME", "cache"), ("XDG_DATA_HOME", "data"),
                          ("XDG_RUNTIME_DIR", "runtime"), ("TMPDIR", "tmp")]:
            path = root / name
            path.mkdir(mode=0o700)
            env[key] = str(path)
        env.update(TERM="xterm-256color", SHELL="/bin/sh", TESSERA_HANDOFF_DIR=str(root), TESSERA_SOCKET_DIR=str(root / "sockets"))
        historical = root / "sockets/contract_version_1"
        historical.mkdir(parents=True)
        (historical / "preserve-old-contract").write_text("untouched")
        source = root / "repository"
        source.mkdir()
        subprocess.run(["git", "init", "-q", str(source)], check=True, env=env)
        subprocess.run(["git", "-C", str(source), "-c", "user.name=Test", "-c",
                        "user.email=test@example.invalid", "commit", "--allow-empty", "-m", "base", "-q"], check=True, env=env)
        config = root / "config.kdl"
        config.write_text('''show_startup_tips false
show_release_notes false
show_setup_screen false
default_shell "/bin/sh"
default_layout "sidebar"
session_serialization true
serialization_interval 1
''')
        parent_name = "worktree-source"
        clients = []

        def cli(*args, check=True):
            return subprocess.run([str(binary), "--config", str(config), *args], cwd=source,
                                  env=env, text=True, capture_output=True, check=check, timeout=20)

        def records():
            for db in (root / "data").rglob("custody.sqlite"):
                with sqlite3.connect(db) as connection:
                    try:
                        return [json.loads(row[0]) for row in connection.execute("SELECT record FROM managed_worktrees")]
                    except sqlite3.OperationalError:
                        pass
            return []

        def send(client, data):
            os.write(client.master, data)

        def session_terminal(session):
            def live_terminal():
                result = cli("--session", session, "action", "list-panes", "--json", check=False)
                if result.returncode != 0 or not result.stdout.strip():
                    return None
                return next(
                    (f"terminal_{pane['id']}" for pane in json.loads(result.stdout)
                     if not pane["is_plugin"] and not pane["exited"]),
                    None,
                )
            return wait_for(f"{session} has a running terminal pane", live_terminal)

        def shell_file(session, file, command):
            pane = session_terminal(session)
            cli("--session", session, "action", "write-chars", "--pane-id", pane,
                command + " > " + shlex.quote(str(file)) + "\n")
            return wait_for(str(file.name), lambda: file.exists() and file.read_text().strip())

        def open_sessions(client):
            before = len(client.output)
            send(client, b"\x00o")
            wait_for("session navigator", lambda: b"Sessions (" in client.output[before:])

        def navigator(client):
            open_sessions(client)
            before = len(client.output)
            send(client, b"\x07")
            wait_for("Ctrl+g opens Git worktrees in Sessions",
                     lambda: b"new worktree branch" in client.output[before:])

        def git_registration():
            listing = subprocess.check_output(
                ["git", "-C", str(source), "worktree", "list", "--porcelain"], env=env, text=True
            )
            return {line.removeprefix("worktree ") for line in listing.splitlines()
                    if line.startswith("worktree ")}

        def stop_worktree_session(record):
            stopper = TerminalClient(
                [str(binary), "--config", str(config), "attach", parent_name], env, source
            )
            clients.append(stopper)
            wait_for("stopper attached to parent", lambda: parent_name.encode() in stopper.output)
            open_sessions(stopper)
            child_name = record["name"].encode()
            before = len(stopper.output)
            send(stopper, child_name)
            wait_for("search finds the worktree session", lambda: child_name in stopper.output[before:])
            before = len(stopper.output)
            send(stopper, b"\x1b[B\x1b[3~")  # Down, Delete
            wait_for("confirmation names the selected worktree session",
                     lambda: b"This will stop the session " in stopper.output[before:]
                     and child_name in stopper.output[before:])
            send(stopper, b"y")
            endpoint = root / "sockets/contract_version_2" / record["session_id"]
            wait_for("worktree session stopped through Sessions", lambda: not endpoint.exists())
            assert Path(record["path"]).exists(), "stopping retained the checkout"
            assert record["path"] in git_registration(), "stopping retained the Git registration"
            send(stopper, b"\x03\x1b[27u")  # Clear the search and close Sessions.

        try:
            client = TerminalClient([str(binary), "--config", str(config), "--session", parent_name], env, source)
            clients.append(client)
            wait_for("source session", lambda: parent_name in cli("list-sessions", "--short", check=False).stdout)
            parent_pid = int(shell_file(parent_name, root / "parent.pid", "printf '%s' $$"))
            navigator(client)
            send(client, b"n")
            wait_for("branch prompt", lambda: b"New worktree branch" in client.output)
            # A rebuilt index can associate the live source's display name with
            # another session. The checkout must still come from the live source.
            index = next((root / "cache").rglob("session_index*.sqlite"))
            unrelated = root / "unrelated-folder"
            unrelated.mkdir()
            with sqlite3.connect(index) as connection:
                identity, folder = connection.execute(
                    "SELECT id, folder FROM sessions WHERE name=?", (parent_name,)
                ).fetchone()
                connection.execute("UPDATE sessions SET id=?, folder=? WHERE name=?",
                                   ("other-session", str(unrelated), parent_name))
            try:
                send(client, b"smoke\r")
                record = wait_for("ready worktree", lambda: next((r for r in records() if r["state"] == "ready"), None))
            finally:
                with sqlite3.connect(index) as connection:
                    connection.execute("UPDATE sessions SET id=?, folder=? WHERE name=?",
                                       (identity, folder, parent_name))
            assert record["parent_id"] == identity
            child_name = record["name"]
            wait_for("worktree session", lambda: child_name in cli("list-sessions", "--short", check=False).stdout)
            child_pid = int(shell_file(child_name, root / "child.pid", "printf '%s' $$"))
            cwd = shell_file(child_name, root / "child.cwd", "pwd")
            assert Path(cwd) == Path(record["path"]), (cwd, record)
            assert "-wt-" in child_name
            assert alive(child_pid) and alive(parent_pid)
            saved_tab = "managed-saved-tab"
            cli("--session", child_name, "action", "rename-tab", saved_tab)
            wait_for("managed session layout saved", lambda: any(
                saved_tab in layout.read_text() for layout in
                (root / "cache").rglob(record["session_id"] + "/session-layout.kdl")))
            child_endpoint = root / "sockets/contract_version_2" / record["session_id"]
            stop_worktree_session(record)
            wait_for("child shell process released", lambda: not alive(child_pid))

            reopener = TerminalClient([str(binary), "--config", str(config), "attach", parent_name], env, source)
            clients.append(reopener)
            wait_for("reopener attached to parent", lambda: b"worktree-source" in reopener.output)
            navigator(reopener)
            send(reopener, b"\r")
            wait_for("stopped worktree reopened with its saved tab", lambda: saved_tab in
                     cli("--session", child_name, "action", "list-tabs", "--json", check=False).stdout)
            stop_worktree_session(record)

            lease = Path(record["path"]).parent / "leases" / record["session_id"]
            saved_lease = lease.with_suffix(".fixture")
            lease.rename(saved_lease)
            try:
                retry = TerminalClient([str(binary), "--config", str(config), "attach", parent_name], env, source)
                clients.append(retry)
                wait_for("retry client attached to parent", lambda: b"worktree-source" in retry.output)
                navigator(retry)
                before_retry = len(retry.output)
                send(retry, b"\r")
                assert retry.process.wait(timeout=15) == 1
                wait_for("terminal restored after the managed server refuses startup",
                         lambda: b"\x1b[?1049l" in retry.output[before_retry:])
                detached = cli("attach", "--create-background", child_name, check=False)
                assert detached.returncode == 1, detached
                assert not child_endpoint.exists()
            finally:
                saved_lease.rename(lease)

            parent = TerminalClient([str(binary), "--config", str(config), "attach", parent_name], env, source)
            clients.append(parent)
            wait_for("parent attached", lambda: b"worktree-source" in parent.output)
            navigator(parent)
            before = len(parent.output)
            send(parent, b"\x1b[3~")
            wait_for("removal confirmation", lambda: b"Remove " in parent.output[before:] and b"y: remove n: cancel" in parent.output[before:])
            send(parent, b"y")
            wait_for("removed tombstone", lambda: any(r["state"] == "removed" for r in records()))
            assert not Path(record["path"]).exists()
            assert not Path(record["admin_dir"]).exists()
            assert record["path"] not in git_registration()
            assert alive(parent_pid), "parent process preserved"
            branches = subprocess.check_output(["git", "-C", str(source), "branch", "--list"], env=env, text=True)
            assert record["branch"] not in branches
            assert (root / "sockets/contract_version_2" / record["session_id"]).parent.exists()
            hook = source / ".git/hooks/reference-transaction"
            hook.write_text('''#!/bin/sh
if [ "$1" = prepared ] && [ ! -f "$TESSERA_HANDOFF_DIR/handoff-release" ]; then
    printf prepared > "$TESSERA_HANDOFF_DIR/handoff-prepared"
    while [ ! -f "$TESSERA_HANDOFF_DIR/handoff-release" ]; do sleep 0.01; done
fi
''')
            hook.chmod(0o755)
            creator = TerminalClient([str(binary), "--config", str(config), "attach", parent_name], env, source)
            clients.append(creator)
            wait_for("handoff creator attached", lambda: b"worktree-source" in creator.output)
            navigator(creator)
            send(creator, b"n")
            wait_for("handoff branch prompt", lambda: b"New worktree branch" in creator.output)
            send(creator, b"stale\r")
            wait_for("Git prepared handoff", lambda: (root / "handoff-prepared").exists())
            os.kill(creator.process.pid, signal.SIGSTOP)
            (root / "handoff-release").write_text("resume Git")
            stale = wait_for("ready intent buffered for stopped client", lambda: next((r for r in records() if r["branch"].endswith("/stale") and r["state"] == "ready"), None))
            before = len(parent.output)
            cli("--session", parent_name, "action", "write-chars", "--pane-id",
                session_terminal(parent_name), "printf 'HANDOFF-PARENT-READY\\n'\n")
            wait_for("source manager closed before cleanup", lambda: b"HANDOFF-PARENT-READY" in parent.output[before:])
            navigator(parent)
            before = len(parent.output)
            send(parent, b"\x1b[3~")
            wait_for("stale intent cleanup confirmation", lambda: b"Remove " in parent.output[before:] and b"y: remove n: cancel" in parent.output[before:])
            send(parent, b"y")
            wait_for("cleanup before consuming create handoff", lambda: any(r["session_id"] == stale["session_id"] and r["state"] == "removed" for r in records()))
            before_rejection = len(creator.output)
            os.kill(creator.process.pid, signal.SIGCONT)
            wait_for("real root reconnect rejects retired managed intent", lambda: creator.process.poll() is not None)
            assert creator.process.returncode == 1
            wait_for("managed rejection from actual root reconnect", lambda: b"Cannot open managed worktree" in creator.output[before_rejection:])
            wait_for("terminal restored after rejecting the stale handoff",
                     lambda: b"\x1b[?1049l" in creator.output[before_rejection:])
            assert stale["name"] not in cli("list-sessions", "--short", check=False).stdout
            for db in (root / "cache").rglob("session_index*.sqlite"):
                with sqlite3.connect(db) as connection:
                    assert not connection.execute("SELECT name FROM sessions WHERE id=? OR name=?", (stale["session_id"], stale["name"])).fetchall()
            assert not Path(stale["path"]).exists()
            assert alive(parent_pid)
            assert (historical / "preserve-old-contract").read_text() == "untouched"
            print(
                "PASS: real PTY Sessions shortcut, worktree creation and reopen, keyboard stop, "
                "checkout and Git cleanup, parent preservation, and stale handoff rejection"
            )
        except Exception:
            for client in clients:
                print(bytes(client.output[-4000:]).decode(errors="replace"), file=sys.stderr)
            raise
        finally:
            for record in records():
                cli("kill-session", record["name"], check=False)
            cli("kill-session", parent_name, check=False)
            for client in clients:
                client.close()


if __name__ == "__main__":
    main()
