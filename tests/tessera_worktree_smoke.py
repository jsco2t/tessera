#!/usr/bin/env python3
"""Verify native worktree controls and real shell cleanup in disposable state.

Run after cargo build --bin tessera:
python3 tests/tessera_worktree_smoke.py target/debug/tessera
The child servers need permission to bind local IPC sockets.
"""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import select
import shlex
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import termios
import time

sys.dont_write_bytecode = True
from tessera_smoke import TerminalClient, wait_for


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


def install_handoff_gate(root, env):
    gate = root / "handoff-gate"
    gate.mkdir()
    wrapper = gate / "git"
    git = shutil.which("git")
    assert git, "Git is required for the worktree handoff test"
    wrapper.write_text(f"""#!{sys.executable}
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import time

root = Path({str(root)!r})
gate = Path({str(gate)!r})
arguments = sys.argv[1:]
if arguments[:1] == ["-C"]:
    checkout, query = Path(arguments[1]), arguments[2:]
else:
    checkout, query = Path.cwd(), arguments
operation = gate / "operation"
if operation.exists() and not (gate / "started").exists():
    target, prefix, outcome = json.loads(operation.read_text())
    if checkout == Path(target) and query[:len(prefix)] == prefix:
        if outcome == "interrupted":
            subprocess.run([{git!r}, *arguments], check=True)
        (gate / "starting").write_text(json.dumps([os.getpid(), os.getppid()]))
        (gate / "starting").rename(gate / "started")
        while not (gate / "release").exists():
            time.sleep(0.01)
        if outcome == "interrupted":
            sys.exit(0)
        if outcome == "failed":
            print("injected worktree validation failure", file=sys.stderr)
            sys.exit(41)
arm = gate / "arm"
if query[:1] == ["rev-parse"] and arm.exists():
    branch, phase, client = json.loads(arm.read_text())
    for db in (root / "data").rglob("custody.sqlite"):
        with sqlite3.connect(db) as connection:
            records = [json.loads(row[0]) for row in connection.execute(
                "SELECT record FROM managed_worktrees")]
        for record in records:
            if (record["state"] != "ready" or Path(record["path"]) != checkout
                    or not record["branch"].endswith("/" + branch)):
                continue
            parent = os.getppid()
            if parent == client and not (gate / "admitted").exists():
                (gate / "admitting").write_text(str(time.monotonic()))
                (gate / "admitting").rename(gate / "admitted")
            if phase == "shared" and parent == client and not (gate / "delayed").exists():
                (gate / "delayed").touch()
                time.sleep(3)
            if (phase == "client" and parent == client
                  or phase in ("server", "shared", "paused", "config")
                    and os.getenv("TESSERA_SESSION_ID") == record["session_id"]):
                (gate / "starting").write_text(json.dumps([os.getpid(), parent]))
                (gate / "starting").rename(gate / "started")
                while not (gate / "release").exists():
                    time.sleep(0.01)
os.execv({git!r}, [{git!r}, *arguments])
""")
    wrapper.chmod(0o700)
    env["PATH"] = f"{gate}{os.pathsep}{env['PATH']}"
    return gate


def main():
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/tessera").resolve()
    case = sys.argv[2] if len(sys.argv) > 2 else None
    with tempfile.TemporaryDirectory(prefix="tw-") as scratch:
        root = Path(scratch)
        env = {key: value for key, value in os.environ.items() if not key.startswith("TESSERA")}
        for key, name in [("HOME", "home"), ("XDG_CONFIG_HOME", "config"),
                          ("XDG_CACHE_HOME", "cache"), ("XDG_DATA_HOME", "data"),
                          ("XDG_RUNTIME_DIR", "runtime"), ("TMPDIR", "tmp")]:
            path = root / name
            path.mkdir(mode=0o700)
            env[key] = str(path)
        env.update(TERM="xterm-256color", SHELL="/bin/sh", TESSERA_HANDOFF_DIR=str(root), TESSERA_SOCKET_DIR=str(root / "sockets"))
        handoff_gate = install_handoff_gate(root, env)
        historical = root / "sockets/contract_version_1"
        historical.mkdir(parents=True)
        (historical / "preserve-old-contract").write_text("untouched")
        source = root / "repository"
        source.mkdir()
        subprocess.run(["git", "init", "-q", str(source)], check=True, env=env)
        subprocess.run(["git", "-C", str(source), "-c", "user.name=Test", "-c",
                        "user.email=test@example.invalid", "commit", "--allow-empty", "-m", "base", "-q"], check=True, env=env)
        config = root / "config.kdl"
        stock_config = '''show_startup_tips false
show_release_notes false
show_setup_screen false
default_shell "/bin/sh"
default_layout "sidebar"
session_serialization true
serialization_interval 1
'''

        def configure_normal(bindings):
            config.write_text(stock_config + "keybinds {\n    normal {\n" + bindings + "    }\n}\n")

        config.write_text(stock_config)
        if case == "key-conflicts":
            configure_normal('bind "F1" "F2" "n" "Esc" "Ctrl g" { NewTab; }\n')
        elif case == "worktree-noop":
            configure_normal('bind "n" { NoOp; }\n')
        elif case in ("popup-key-routing", "captured-popup-key-routing"):
            n_action = (
                'ToggleFocusFullscreen; WriteChars "x"; WriteChars "z";'
                if case == "popup-key-routing" else 'NoOp;'
            )
            configure_normal('bind "F1" { NewTab; }\n'
                             'bind "Esc" "Enter" { NoOp; }\n'
                             f'bind "n" {{ {n_action} }}\n')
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

        def printed_lines(client, before):
            lines = re.split(rb"\x1b\[\d+;\d+H", client.output[before:])
            return [re.sub(rb"\x1b\[[0-?]*[ -/]*[@-~]", b"", line) for line in lines]

        def wait_for_lines(client, before, description, *fragments):
            def matching_lines():
                lines = printed_lines(client, before)
                if all(any(fragment in line for line in lines) for fragment in fragments):
                    return lines

            return wait_for(description, matching_lines)

        def tab_count():
            tabs = cli("--session", parent_name, "action", "list-tabs", "--json")
            return len(json.loads(tabs.stdout))

        def session_terminal(session):
            def live_terminal():
                result = cli("--session", session, "action", "list-panes", "--json", check=False)
                if result.returncode != 0 or not result.stdout.lstrip().startswith("["):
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
                     lambda: b"new worktree branch" in client.output[before:]
                     and b"back to Session Manager" in client.output[before:])

        def direct_worktrees(client, footer_text=b"close worktrees"):
            before = len(client.output)
            send(client, b"\x00\x07")
            wait_for("Ctrl+Space Ctrl+g opens Git worktrees",
                     lambda: b"Git worktrees" in client.output[before:]
                     and footer_text in client.output[before:])
            return before

        def removal_prompt(client):
            before = len(client.output)
            send(client, b"\x1b[3~")
            wait_for("removal confirmation and controls",
                     lambda: b"Remove " in client.output[before:]
                     and b"Removes checkout, branch and session data." in client.output[before:]
                     and b"cancel removal" in client.output[before:])
            return before

        def worktree_key_conflicts(client):
            before = len(client.output)
            open_sessions(client)
            wait_for_lines(client, before, "Sessions suggests the Alt+g fallback", b"<Alt g> Git worktrees")
            count = tab_count()
            send(client, b"\x07")
            wait_for("configured Ctrl+g creates a tab", lambda: tab_count() == count + 1)

            client = attach_source()
            before = len(client.output)
            open_sessions(client)
            wait_for_lines(client, before, "new Sessions view shows Alt+g", b"<Alt g> Git worktrees")
            before = len(client.output)
            send(client, b"\x1b[103;3u")  # Alt+g
            wait_for_lines(client, before, "Alt+g opens Git worktrees in Sessions",
                           b"Git worktrees", b"<F3> all keys")
            assert tab_count() == count + 1
            before = len(client.output)
            send(client, b"\x1bOR")
            help_lines = wait_for_lines(client, before, "F3 opens worktree help",
                                        b"Git worktree keys", b"<F3> back")
            assert not any(b"<n>" in line or b"<Esc>" in line for line in help_lines)
            before = len(client.output)
            send(client, b"\x1bOR")
            footer = wait_for_lines(client, before, "F3 returns to the worktree list", b"<F3> all keys")
            assert not any(b"<n>" in line or b"<Esc>" in line or b"<F1>" in line or b"<F2>" in line
                           for line in footer)

            send(client, b"\x1bOP")
            wait_for("bound F1 creates a tab", lambda: tab_count() == count + 2)

            other_client = attach_source()
            direct_worktrees(other_client, b"all keys")
            before = len(other_client.output)
            send(other_client, b"n")
            wait_for("bound n creates a tab", lambda: tab_count() == count + 3)
            assert b"New worktree branch" not in other_client.output[before:]
            escape_client = attach_source()
            direct_worktrees(escape_client, b"all keys")
            send(escape_client, b"\x1b[27u")
            wait_for("bound Escape creates a tab", lambda: tab_count() == count + 4)
            print("PASS: Sessions Alt+g and F3 fallbacks, and Normal Ctrl+g, F1, n and Esc global actions")

        @contextmanager
        def worktree_popup(capture_all=False):
            capture_options = ["--popup-capture-all-keys"] if capture_all else []
            with subprocess.Popen(
                [str(binary), "--config", str(config), "--session", parent_name, "action", "pipe",
                 "--plugin", "tessera:session-manager", "--plugin-configuration",
                 "initial_view=worktrees", "--popup", "center", *capture_options, "--", "worktree-smoke"],
                cwd=source, env=env, stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
            ) as popup:
                try:
                    yield
                finally:
                    if popup.poll() is None:
                        popup.terminate()
                        try:
                            popup.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            popup.kill()
                            popup.wait(timeout=5)
                    elif popup.returncode:
                        raise AssertionError(popup.stderr.read().decode(errors="replace"))

        def worktree_popup_key_routing(client, capture_all):
            count = tab_count()
            help_number = b"F1" if capture_all else b"F2"
            help_input = b"\x1bOP" if capture_all else b"\x1bOQ"
            help_hint = b"<" + help_number + b"> all keys"
            before = len(client.output)
            with worktree_popup(capture_all):
                wait_for_lines(client, before, "worktrees popup", b"This session has no worktree.", help_hint)
                if capture_all:
                    before = len(client.output)
                    cli("--session", parent_name, "action", "start-or-reload-plugin",
                        "tessera:session-manager", "--configuration", "initial_view=worktrees")
                    wait_for_lines(client, before, "reloaded capture-all popup keeps its physical F1 hint",
                                   b"This session has no worktree.", help_hint)
                before = len(client.output)
                send(client, b"n")
                wait_for_lines(client, before, "popup receives physical n", b"New worktree branch", help_hint)
                before = len(client.output)
                send(client, b"draft")
                wait_for_lines(client, before, "popup shows branch text and reachable prompt keys",
                               b"draft_", b"<Enter>", b"<Esc> cancel", help_hint)
                before = len(client.output)
                send(client, b"\x1b[27u")
                wait_for_lines(client, before, "popup Escape returns to the reachable list controls",
                               b"This session has no worktree.", help_hint, b"<n> new branch")
                before = len(client.output)
                send(client, help_input)
                help_lines = wait_for_lines(client, before, "popup help describes physical n",
                                            b"Git worktree keys", b"<n>")
                assert any(b"new branch" in line for line in help_lines)
                assert tab_count() == count, "popup help must not trigger the Normal F1 action"
                before = len(client.output)
                send(client, help_input)
                wait_for_lines(client, before, "leave popup help", b"This session has no worktree.")
                if capture_all:
                    before = len(client.output)
                    send(client, b"\x1b[27u")
                    wait_for("modal popup Escape restores the shell cursor",
                             lambda: b"\x1b[?25h" in client.output[before:])
                else:
                    send(client, b"\x1bOP")
                    wait_for("nonmodal popup preserves global F1", lambda: tab_count() == count + 1)
            if not capture_all:
                before = len(client.output)
                with worktree_popup():
                    wait_for_lines(client, before, "reopened nonmodal worktrees popup", help_hint)
                    send(client, b"nreserved-enter\r")
                    wait_for("nonmodal popup Enter submits the branch despite its Normal binding",
                             lambda: any(record["state"] == "ready" and record["branch"].endswith("/reserved-enter")
                                         for record in records()))
            print(f"PASS: {'capture-all' if capture_all else 'nonmodal'} popup hints and physical key routing")

        def worktree_noop(client):
            def check_noop_n():
                before = len(client.output)
                send(client, b"n\x1bOP")  # F1 acknowledges input sent after n.
                help_lines = wait_for_lines(client, before, "F1 opens list help after NoOp n",
                                            b"Git worktree keys", b"<F1> back", b"new branch unavailable")
                assert not any(b"<n>" in line or b"New worktree branch" in line for line in help_lines)
                before = len(client.output)
                send(client, b"\x1bOP")
                footer = wait_for_lines(client, before, "F1 returns to the empty list",
                                        b"<F1> all keys", b"new branch unavailable")
                assert not any(b"<n>" in line for line in footer)
                assert not records()

            direct_worktrees(client)
            check_noop_n()
            before = len(client.output)
            send(client, b"\x1b[27u")
            wait_for("floating worktrees closes before opening the popup",
                     lambda: b"\x1b[?25h" in client.output[before:])
            before = len(client.output)
            with worktree_popup():
                wait_for_lines(client, before, "nonmodal worktrees popup", b"<F1> all keys")
                check_noop_n()
            print("PASS: Normal NoOp n stays unavailable in floating panes and nonmodal popups")

        def worktree_keymap_reload(client):
            direct_worktrees(client)
            before = len(client.output)
            send(client, b"ndraft")
            wait_for_lines(client, before, "stock branch submission and cancellation",
                           b"draft_", b"<Enter> create worktree", b"<Esc> cancel")
            before = len(client.output)
            configure_normal('bind "Esc" "Enter" "F1" "F2" { NoOp; }\n')
            wait_for_lines(client, before, "open branch prompt adopts the new keymap", b"<F3> all keys")
            before = len(client.output)
            send(client, b"\x1b[27u\r\x1bOR")  # Remapped Escape, Enter, then working F3.
            blocked_help = wait_for_lines(client, before, "F3 still opens branch help",
                                          b"Git worktree keys", b"<F3> back",
                                          b"create worktree unavailable", b"cancel branch entry unavailable")
            assert not any(b"<Esc>" in line or b"<Enter>" in line for line in blocked_help)
            before = len(client.output)
            send(client, b"\x1bOR")
            blocked = wait_for_lines(client, before, "blocked Escape and Enter leave the draft active",
                                     b"draft_", b"<F3> all keys")
            assert not any(b"<Esc>" in line or b"<Enter>" in line for line in blocked)
            assert not records()

            before = len(client.output)
            config.write_text(stock_config)
            wait_for_lines(client, before, "open branch prompt restores stock controls", b"<F1> all keys",
                           b"<Enter> create worktree", b"<Esc> cancel")
            before = len(client.output)
            send(client, b"\x1bOP")
            wait_for_lines(client, before, "stock help confirms restored branch controls",
                           b"Git worktree keys", b"<Enter>", b"<Esc>")
            before = len(client.output)
            send(client, b"\x1b[27u")
            wait_for_lines(client, before, "Escape cancels the branch while help is open",
                           b"This session has no worktree.")
            assert not records()

            send(client, b"nreload-removal\r")
            record = wait_for("created checkout for removal confirmation", lambda: next((
                row for row in records() if row["state"] == "ready"), None))
            session_terminal(record["name"])
            cli("kill-session", record["name"])
            endpoint = root / "sockets/contract_version_2" / record["session_id"]
            wait_for("checkout session stopped", lambda: not endpoint.exists())
            client = attach_source()
            direct_worktrees(client)
            removal_prompt(client)
            before = len(client.output)
            configure_normal('bind "y" "n" "F1" "F2" { NoOp; }\n')
            wait_for_lines(client, before, "removal confirmation adopts new keymap", b"<F3> all keys")
            before = len(client.output)
            send(client, b"yn\x1bOR")
            help_lines = wait_for_lines(client, before, "blocked confirmation and n leave removal help active",
                                        b"Remove ", b"<Esc>", b"<F3> back", b"remove checkout unavailable")
            assert not any(b"<y>" in line or b"<n>" in line for line in help_lines)
            before = len(client.output)
            send(client, b"\x1bOR")
            blocked = wait_for_lines(client, before, "fresh removal footer uses the new keymap",
                                     b"Removes checkout", b"<F3> all keys")
            assert not any(b"<y>" in line or b"<n>" in line for line in blocked)
            before = len(client.output)
            send(client, b"\x1b[27u")
            wait_for_lines(client, before, "Escape still cancels removal", b"open selected worktree")
            removal_prompt(client)
            before = len(client.output)
            config.write_text(stock_config)
            wait_for_lines(client, before, "removal controls restored in the still-open prompt", b"<F1> all keys",
                           b"<y>", b"<n>")
            before = len(client.output)
            send(client, b"n")
            wait_for_lines(client, before, "restored n cancels removal", b"open selected worktree")
            assert Path(record["path"]).is_dir()
            assert record["path"] in git_registration()
            assert branch_exists(record["branch"])
            assert any(row["session_id"] == record["session_id"] and row["state"] == "ready"
                       for row in records())
            print("PASS: live keymap reload updates branch and removal hints and preserves the draft and checkout")

        def git_registration():
            listing = subprocess.check_output(
                ["git", "-C", str(source), "worktree", "list", "--porcelain"], env=env, text=True
            )
            return {line.removeprefix("worktree ") for line in listing.splitlines()
                    if line.startswith("worktree ")}

        def branch_exists(branch):
            return subprocess.run(["git", "-C", str(source), "show-ref", "--verify", "--quiet",
                                   f"refs/heads/{branch}"], check=False, env=env).returncode == 0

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
            assert branch_exists(record["branch"]), "stopping retained the branch"
            send(stopper, b"\x03\x1b[27u")  # Clear the search and close Sessions.

        def handoff_timeout(client, surface, phase, opener_config=None):
            suffix = f"{surface}-{phase}"
            prompt_offset = len(client.output)
            if surface == "sidebar":
                send(client, b"\x00h\x07")
                prompt = b"Git branch suffix"
            else:
                navigator(client)
                send(client, b"n")
                prompt = b"New worktree branch"
            wait_for(f"{surface} branch prompt", lambda: prompt in client.output[prompt_offset:])
            arm = handoff_gate / "arm"
            query = handoff_gate / "started"
            admitted = handoff_gate / "admitted"
            release = handoff_gate / "release"
            query.unlink(missing_ok=True)
            admitted.unlink(missing_ok=True)
            (handoff_gate / "delayed").unlink(missing_ok=True)
            release.unlink(missing_ok=True)
            arm.write_text(json.dumps([suffix, phase, client.process.pid]))
            offset = len(client.output)
            git_pid = worker_pid = None
            backup_config = None
            config_endpoint = None
            try:
                send(client, suffix.encode() + b"\r")
                git_pid, worker_pid = wait_for(f"{phase} validation of a ready checkout",
                    lambda: query.exists() and json.loads(query.read_text()))
                started = float(admitted.read_text())
                if phase == "paused":
                    os.kill(worker_pid, signal.SIGSTOP)
                if opener_config is not None:
                    ready = next(r for r in records() if r["branch"].endswith("/" + suffix))
                    config_endpoint = root / "sockets/contract_version_2" / ready["session_id"]
                    backup_config = opener_config.rename(opener_config.with_suffix(".backup"))
                    os.mkfifo(opener_config)
                    release.touch()
                    wait_for("destination listens before reading the stalled config", config_endpoint.is_socket)
                try:
                    assert client.process.wait(timeout=max(0, started + 7 - time.monotonic())) == 1
                except subprocess.TimeoutExpired as error:
                    raise AssertionError("managed handoff did not return to the shell within seven seconds") from error
                wait_for("alternate screen restored",
                         lambda: b"\x1b[?1049l" in client.output[offset:])
                assert time.monotonic() < started + 7, "terminal restoration exceeded the deadline"
                mode = termios.tcgetattr(client.master)[3]
                assert mode & termios.ICANON and mode & termios.ECHO
                exit_output = client.output[offset:]
                assert b"Cannot open managed worktree" in exit_output
                assert b"press Enter on the worktree to retry" in exit_output
                if phase == "paused" and alive(git_pid):
                    process = subprocess.run(["ps", "-o", "stat=", "-p", str(git_pid)],
                                             text=True, capture_output=True)
                    assert process.returncode != 0 or process.stdout.lstrip().startswith("Z"), (
                        "Git query survived after cancelling the paused server")
                else:
                    assert not alive(git_pid), "Git query survived the managed handoff"
                if config_endpoint is not None:
                    wait_for("stalled destination releases its socket",
                             lambda: not config_endpoint.exists(), timeout=2)
                elif phase != "client":
                    assert not alive(worker_pid), "destination server survived the managed handoff"
                if phase == "shared":
                    assert (handoff_gate / "delayed").exists(), "client validation did not consume the shared budget"
            finally:
                arm.unlink(missing_ok=True)
                if backup_config is not None:
                    backup_config.replace(opener_config)
                    if config_endpoint.is_socket() and alive(worker_pid):
                        os.kill(worker_pid, signal.SIGKILL)
                        config_endpoint.unlink(missing_ok=True)
                if phase == "paused" and worker_pid is not None and alive(worker_pid):
                    os.kill(worker_pid, signal.SIGKILL)
                if git_pid is not None and alive(git_pid):
                    # Keep a known-bad baseline from completing the handoff during cleanup.
                    if worker_pid is not None and alive(worker_pid):
                        os.kill(worker_pid, signal.SIGKILL)
                    if alive(git_pid):
                        os.kill(git_pid, signal.SIGKILL)
                release.touch()

            ready = [r for r in records() if r["branch"].endswith("/" + suffix)]
            assert len(ready) == 1 and ready[0]["state"] == "ready", ready
            record = ready[0]
            checkout = Path(record["path"])
            endpoint = root / "sockets/contract_version_2" / record["session_id"]
            assert checkout.is_dir() and not endpoint.exists()
            assert git_registration() == {str(source), str(checkout)}
            session_terminal(parent_name)

            child = record["name"]
            replacement = None
            if surface == "manager" and phase == "client":
                replacement = child
                child = "managed-reopen-by-id"
                index = next((root / "cache").rglob("session_index*.sqlite"))
                with sqlite3.connect(index) as connection:
                    assert connection.execute("UPDATE sessions SET name=? WHERE id=?",
                                              (child, record["session_id"])).rowcount == 1
                peer = TerminalClient([str(binary), "--config", str(config), "--session", replacement], env, source)
                clients.append(peer)
                unrelated_id = shell_file(replacement, root / "unrelated.id", "printf '%s' \"$TESSERA_SESSION_ID\"")
                assert unrelated_id != record["session_id"]

            reopener = attach_source()
            if surface == "sidebar":
                # The parent remembered sidebar focus. Use the stock TMUX
                # key to return to content before opening Git worktrees.
                send(reopener, b"\x00l")
                def content_focused():
                    panes = cli("--session", parent_name, "action", "list-panes", "--json", check=False)
                    return panes.stdout.lstrip().startswith("[") and any(
                        pane["is_focused"] and not pane["is_plugin"] for pane in json.loads(panes.stdout))
                wait_for("focus returned to the source terminal", content_focused)
                before = len(reopener.output)
                send(reopener, b"\x00\x07")
                wait_for("direct worktree retry opener",
                         lambda: b"new worktree branch" in reopener.output[before:])
            else:
                navigator(reopener)
            before_open = len(reopener.output)
            send(reopener, b"\r")
            assert shell_file(child, root / "handoff-reopened.id", "printf '%s' \"$TESSERA_SESSION_ID\"") == record["session_id"]
            (root / "handoff-reopened.id").unlink()
            assert Path(shell_file(child, root / "handoff-reopened.cwd", "pwd")) == checkout
            (root / "handoff-reopened.cwd").unlink()
            assert subprocess.check_output(
                ["git", "-C", str(checkout), "branch", "--show-current"], env=env, text=True
            ).strip() == record["branch"]
            reopened = [r for r in records() if r["session_id"] == record["session_id"]]
            assert len(reopened) == 1, reopened
            for field in ("session_id", "path", "branch", "parent_id", "state"):
                assert reopened[0][field] == record[field], (field, record, reopened)
            assert git_registration() == {str(source), str(checkout)}
            cli("--session", child, "action", "write-chars", "--pane-id", session_terminal(child),
                "printf 'REOPENED-MANAGED-PANE\\n'\n")
            wait_for("reopen rendered the managed pane",
                     lambda: b"REOPENED-MANAGED-PANE" in reopener.output[before_open:])
            if replacement is not None:
                assert shell_file(replacement, root / "unrelated-after.id",
                                  "printf '%s' \"$TESSERA_SESSION_ID\"") == unrelated_id
                cli("kill-session", replacement)
            print(f"PASS: {surface} worktree handoff stopped stalled {phase} validation and reopened the ready checkout")

        def attach_source(config_path=config):
            client = TerminalClient([str(binary), "--config", str(config_path), "attach", parent_name], env, source)
            clients.append(client)
            wait_for("attached to running source session", lambda: parent_name.encode() in client.output)
            return client

        def install_checkout_gate():
            hook = source / ".git/hooks/reference-transaction"
            hook.write_text('''#!/bin/sh
if [ "$1" = prepared ] && [ ! -f "$TESSERA_HANDOFF_DIR/handoff-release" ]; then
    printf prepared > "$TESSERA_HANDOFF_DIR/handoff-prepared"
    while [ ! -f "$TESSERA_HANDOFF_DIR/handoff-release" ]; do sleep 0.01; done
fi
''')
            hook.chmod(0o755)
            return root / "handoff-prepared", root / "handoff-release"

        def opener_config_reload():
            opener_config = root / "opener.kdl"
            opener_config.write_text(stock_config)
            opener = attach_source(opener_config)
            navigator(opener)
            send(opener, b"n")
            wait_for("opener branch prompt", lambda: b"New worktree branch" in opener.output)
            prepared, release = install_checkout_gate()
            backup = opener_config.with_suffix(".backup")
            before = len(opener.output)
            try:
                send(opener, b"reload\r")
                wait_for("Git checkout is waiting before handoff", prepared.exists)
                opener_config.rename(backup)
                os.mkfifo(opener_config)
                release.touch()
                ready = wait_for("checkout finishes while the opener config is blocked", lambda: next((
                    r for r in records() if r["state"] == "ready" and r["branch"].endswith("/reload")
                ), None))
                assert opener.process.wait(timeout=7) == 1
                wait_for("alternate screen restored after stalled reload",
                         lambda: b"\x1b[?1049l" in opener.output[before:])
                assert b"Worktree handoff timed out" in opener.output[before:]
                mode = termios.tcgetattr(opener.master)[3]
                assert mode & termios.ICANON and mode & termios.ECHO
            finally:
                release.touch()
                if backup.exists():
                    backup.replace(opener_config)
                if opener.process.poll() is None:
                    opener.process.kill()
                    opener.process.wait(timeout=5)
            reopener = attach_source()
            navigator(reopener)
            send(reopener, b"\r")
            assert shell_file(ready["name"], root / "reload-reopened.id",
                              "printf '%s' \"$TESSERA_SESSION_ID\"") == ready["session_id"]
            print("PASS: stalled opener configuration times out and the worktree can reopen")

        def checkout_continues_after_escape(parent):
            direct_worktrees(parent)
            before = len(parent.output)
            send(parent, b"\x1bOP")
            wait_for("worktree F1 popup describes creation",
                     lambda: b"Git worktree keys" in parent.output[before:] and b"new worktree branch" in parent.output[before:])
            send(parent, b"\x1b[27un")
            wait_for("background checkout prompt", lambda: b"New worktree branch" in parent.output[before:])

            prepared, release = install_checkout_gate()
            try:
                send(parent, b"background\r")
                wait_for("checkout accepted before Esc", prepared.exists)
                before_escape = len(parent.output)
                send(parent, b"\x1b[27u")
                cli("--session", parent_name, "action", "write-chars", "--pane-id",
                    session_terminal(parent_name), "printf 'BACKGROUND-SOURCE\\n'\n")
                wait_for("Esc restored the source view during checkout",
                         lambda: b"BACKGROUND-SOURCE" in parent.output[before_escape:])
            finally:
                release.touch()
            ready = wait_for("Esc checkout finished in background", lambda: next((
                record for record in records()
                if record["branch"].endswith("/background") and record["state"] == "ready"), None))
            assert ready["name"] not in cli("list-sessions", "--short", check=False).stdout.splitlines()
            assert Path(ready["path"]).is_dir()
            navigator(parent)
            send(parent, b"\r")
            assert shell_file(ready["name"], root / "esc-reopen.id",
                              "printf '%s' \"$TESSERA_SESSION_ID\"") == ready["session_id"]
            print("PASS: direct TMUX shortcut and F1 help, Esc leaves checkout running, and ready worktree opens")

        def manager_operation(client, case):
            navigator(client)
            send(client, b"n")
            wait_for("manager worktree branch prompt", lambda: b"New worktree branch" in client.output)
            send(client, b"ops\r")
            record = wait_for("ready managed checkout", lambda: next((
                item for item in records() if item["state"] == "ready"), None))
            managed_id = record["session_id"]
            child_name = record["name"]
            checkout = Path(record["path"])
            endpoint = root / "sockets/contract_version_2" / managed_id
            assert shell_file(child_name, root / "initial.id",
                              "printf '%s' \"$TESSERA_SESSION_ID\"") == managed_id
            cli("--session", child_name, "action", "rename-tab", "saved-before-removal")
            saved = wait_for("managed session cache saved", lambda: next((
                path for path in (root / "cache").rglob(managed_id + "/session-layout.kdl")
                if b"saved-before-removal" in path.read_bytes()), None))
            if case == "remove-guards":
                requester = attach_source()
                navigator(requester)

                def removal_refuses(reason):
                    before = removal_prompt(requester)
                    send(requester, b"y")
                    wait_for("manager explains why removal was refused",
                             lambda: reason in requester.output[before:])
                    assert any(item["session_id"] == managed_id and item["state"] == "ready"
                               for item in records())
                    assert checkout.is_dir() and saved.is_file()

                removal_refuses(b"still running or busy")
                assert endpoint.exists()
                cli("kill-session", child_name)
                wait_for("guard fixture worktree is stopped", lambda: not endpoint.exists())
                dirty = checkout / "untracked"
                dirty.write_text("preserve this work")
                removal_refuses(b"Worktree contains changed, untracked or ignored files")
                assert dirty.read_text() == "preserve this work"
                dirty.unlink()
                original = checkout.with_name("original-checkout")
                checkout.rename(original)
                checkout.mkdir()
                subprocess.run(["git", "init", "-q", str(checkout)], env=env, check=True)
                removal_refuses(b"Worktree Git identity changed")
                assert (checkout / ".git").is_dir() and (original / ".git").is_file()
                print("PASS: Manager removal preserves active, dirty and foreign worktrees")
                return
            cli("kill-session", child_name)
            wait_for("fixture worktree is stopped", lambda: not endpoint.exists())
            index = next((root / "cache").rglob("session_index*.sqlite"))

            def registered():
                with sqlite3.connect(index) as conn:
                    return conn.execute("SELECT name, folder FROM sessions WHERE id=?",
                                        (managed_id,)).fetchone()

            def custody():
                return next(item for item in records() if item["session_id"] == managed_id)

            identity = registered()
            assert identity and identity[0] == child_name
            if case == "open-unclaimed":
                cutoff = time.clock_gettime_ns(time.CLOCK_MONOTONIC) // 1_000_000 + 3_000
                args = [str(binary), "--server", str(endpoint), "--managed-startup-cutoff-ms", str(cutoff)]
                with subprocess.Popen(args, cwd=checkout, env=env, stdout=subprocess.PIPE) as server:
                    try:
                        readable, _, _ = select.select([server.stdout], [], [], 3)
                        assert readable and server.stdout.readline() == b"ready\n"
                        assert endpoint.exists()
                        server.wait(timeout=5)
                        assert not endpoint.exists()
                    finally:
                        if server.poll() is None:
                            server.kill()
                cli("attach", "--create-background", child_name)
                assert shell_file(child_name, root / "reopened.id",
                                  "printf '%s' \"$TESSERA_SESSION_ID\"") == managed_id
                print("PASS: an unclaimed worktree server times out and the session can reopen")
                return
            if case == "open-stale":
                with sqlite3.connect(index) as conn:
                    conn.execute("DELETE FROM sessions WHERE id=?", (managed_id,))
                assert registered() is None

            requester = attach_source()
            navigator(requester)
            if case == "open-silent":
                try:
                    with socket.socket(socket.AF_UNIX) as listener:
                        listener.bind(str(endpoint))
                        listener.listen()
                        before = len(requester.output)
                        limit = time.monotonic() + 7
                        send(requester, b"\r")
                        while True:
                            listener.settimeout(max(0, limit - time.monotonic()))
                            peer, _ = listener.accept()
                            with peer:
                                peer.settimeout(max(0, limit - time.monotonic()))
                                if peer.recv(1):
                                    # Keep the initial attach alive without sending a render.
                                    assert requester.process.wait(timeout=max(0, limit - time.monotonic())) == 1
                                    break
                        wait_for("silent attach restores alternate screen",
                                 lambda: b"\x1b[?1049l" in requester.output[before:])
                        assert b"Worktree handoff timed out" in requester.output[before:]
                        assert termios.tcgetattr(requester.master)[3] & termios.ICANON
                        assert endpoint.exists()
                finally:
                    endpoint.unlink(missing_ok=True)
                assert custody()["state"] == "ready" and registered() == identity
                print("PASS: silent worktree attach times out and restores the terminal")
                return
            removing = case in ("remove", "remove-shutdown")
            if removing:
                removal_prompt(requester)
            if case == "remove-shutdown":
                operation = [record["common_dir"], ["worktree", "remove"], "interrupted"]
            elif removing:
                operation = [str(checkout), ["status"], "success"]
            else:
                operation = [str(checkout), ["rev-parse"], "failed" if case == "open-failed" else "success"]
            (handoff_gate / "operation").write_text(json.dumps(operation))
            release = handoff_gate / "release"
            started = handoff_gate / "started"
            before = len(requester.output)
            try:
                send(requester, b"y" if removing else b"\r")
                wait_for("accepted action reached the Git gate", started.exists)
                git_pid, _ = json.loads(started.read_text())
                pending = b"Removing worktree" if removing else b"Opening worktree"
                if case in ("open-stale", "remove"):
                    try:
                        wait_for("requester renders pending feedback", lambda: pending in requester.output[before:], timeout=2)
                        saw_pending = True
                    except AssertionError:
                        saw_pending = False
                    before_escape = len(requester.output)
                    send(requester, b"\x1b[27u")
                    try:
                        wait_for("requester processes Esc", lambda: b"Sessions (" in requester.output[before_escape:], timeout=2)
                        processed_escape = True
                    except AssertionError:
                        processed_escape = False
                    assert not release.exists() and alive(git_pid)
                    assert saw_pending and processed_escape, (
                        f"While Git was gated, pending feedback={saw_pending}, Esc processed={processed_escape}")
                else:
                    wait_for("requester renders pending feedback while Git is still gated",
                             lambda: pending in requester.output[before:], timeout=2)
                    assert not release.exists() and alive(git_pid)
                if case == "remove-shutdown":
                    assert not checkout.exists(), "Git's deletion must land before interruption"
                    assert custody()["state"] == "removing-git"
                    assert registered() == identity and saved.is_file()
                    parent_socket = root / "sockets/contract_version_2" / record["parent_id"]
                    cli("kill-session", parent_name)
                    wait_for("shutdown drains the interrupted removal", lambda: not parent_socket.exists())
                    assert not alive(git_pid), "shutdown must reap its interrupted Git process"
            finally:
                release.touch()

            if case == "open":
                assert shell_file(child_name, root / "reopened.id",
                                  "printf '%s' \"$TESSERA_SESSION_ID\"") == managed_id
                before_reopen = len(requester.output)
                shell_file(child_name, root / "reopened.cwd", "printf 'MANAGED-REOPEN\\n' >&2; pwd")
                wait_for("requesting terminal shows the opened checkout",
                         lambda: b"MANAGED-REOPEN" in requester.output[before_reopen:])
            elif case == "open-stale":
                wait_for("abandoned Open restores the exact identity", registered)
                assert registered() == identity and not endpoint.exists()
                send(requester, b"\x1b[27u")
                before_source = len(requester.output)
                shell_file(parent_name, root / "stale-source.id",
                           "printf 'STILL-IN-SOURCE\\n' >&2; printf '%s' \"$TESSERA_SESSION_ID\"")
                wait_for("stale result keeps the requester in its source session",
                         lambda: b"STILL-IN-SOURCE" in requester.output[before_source:])
            elif case == "open-failed":
                wait_for("view reports the Git failure", lambda: b"injected worktree validation failure" in requester.output[before:])
                assert custody()["state"] == "ready" and checkout.is_dir()
                assert registered() == identity and saved.is_file() and not endpoint.exists()
            elif case == "remove":
                wait_for("accepted removal completes after Esc", lambda: custody()["state"] == "removed")
                assert not checkout.exists() and not saved.exists() and registered() is None
                assert git_registration() == {str(source)}
            else:
                assert custody()["state"] == "removing-git" and not checkout.exists()
                assert registered() == identity and saved.is_file()
                assert subprocess.run(["git", "-C", str(source), "show-ref", "--verify",
                                       "refs/heads/" + record["branch"]], env=env, check=False).returncode == 0
                retry = TerminalClient([str(binary), "--config", str(config), "attach", parent_name], env, source)
                clients.append(retry)
                assert shell_file(parent_name, root / "restarted.id",
                                  "printf '%s' \"$TESSERA_SESSION_ID\"") == record["parent_id"]
                navigator(retry)
                before = removal_prompt(retry)
                send(retry, b"y")
                wait_for("retry refuses uncertain Git effects",
                         lambda: b"Git effects are uncertain" in retry.output[before:])
                assert custody()["state"] == "removing-git" and registered() == identity and saved.is_file()
            print(f"PASS: responsive Manager worktree operation {case}")

        try:
            client = TerminalClient([str(binary), "--config", str(config), "--session", parent_name], env, source)
            clients.append(client)
            wait_for("source session", lambda: parent_name in cli("list-sessions", "--short", check=False).stdout)
            parent_pid = int(shell_file(parent_name, root / "parent.pid", "printf '%s' $$"))
            if case:
                if case == "background":
                    checkout_continues_after_escape(client)
                elif case == "key-conflicts":
                    worktree_key_conflicts(client)
                elif case in ("popup-key-routing", "captured-popup-key-routing"):
                    worktree_popup_key_routing(client, capture_all=case == "captured-popup-key-routing")
                elif case == "worktree-noop":
                    worktree_noop(client)
                elif case == "worktree-keymap-reload":
                    worktree_keymap_reload(client)
                elif case == "opener-config-reload":
                    opener_config_reload()
                elif case.startswith("operation-"):
                    manager_operation(client, case.removeprefix("operation-"))
                else:
                    _, surface, phase = case.split("-")
                    if phase == "config":
                        opener_config = root / "opener.kdl"
                        opener_config.write_text(stock_config)
                        handoff_timeout(attach_source(opener_config), surface, phase, opener_config)
                    else:
                        handoff_timeout(client, surface, phase)
                return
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
            before = direct_worktrees(parent)
            wait_for("direct entry highlights the ready worktree",
                     lambda: any(b"> " + child_name.encode() in line for line in printed_lines(parent, before))
                     and b"open selected worktree" in parent.output[before:])
            before = len(parent.output)
            send(parent, b"\x1b[27u")
            wait_for("direct Esc restores the source shell cursor",
                     lambda: b"\x1b[?25h" in parent.output[before:])
            before = len(parent.output)
            send(parent, b"printf '%s%s\\n' 'DIRECT-' 'RETURN'\r")
            wait_for("direct Esc returns to source shell",
                     lambda: b"DIRECT-RETURN" in parent.output[before:])
            navigator(parent)
            before = len(parent.output)
            send(parent, b"\x1b[27u")
            wait_for("worktree Esc returns to Sessions", lambda: b"Sessions (" in parent.output[before:])
            before = len(parent.output)
            send(parent, b"\x07")
            wait_for("Sessions entry highlights the ready worktree",
                     lambda: any(b"> " + child_name.encode() in line for line in printed_lines(parent, before))
                     and b"back to Session Manager" in parent.output[before:])
            for cancel in [b"n", b"\x1b[27u"]:
                before = removal_prompt(parent)
                assert child_name.encode() in parent.output[before:]
                before = len(parent.output)
                send(parent, cancel)
                wait_for("cancel returns to the ready worktree",
                         lambda: b"open selected worktree" in parent.output[before:])
                assert Path(record["path"]).is_dir()
                assert record["path"] in git_registration()
                assert branch_exists(record["branch"])
            removal_prompt(parent)
            send(parent, b"y")
            wait_for("removed tombstone", lambda: any(r["state"] == "removed" for r in records()))
            assert not Path(record["path"]).exists()
            assert not Path(record["admin_dir"]).exists()
            assert record["path"] not in git_registration()
            assert alive(parent_pid), "parent process preserved"
            assert not branch_exists(record["branch"])
            assert not any((root / "cache").rglob(record["session_id"] + "/session-layout.kdl"))
            with sqlite3.connect(index) as connection:
                assert connection.execute("SELECT 1 FROM sessions WHERE id=?",
                                          (record["session_id"],)).fetchone() is None
            assert (root / "sockets/contract_version_2" / record["session_id"]).parent.exists()
            prepared, release = install_checkout_gate()
            creator = TerminalClient([str(binary), "--config", str(config), "attach", parent_name], env, source)
            clients.append(creator)
            wait_for("handoff creator attached", lambda: b"worktree-source" in creator.output)
            navigator(creator)
            send(creator, b"n")
            wait_for("handoff branch prompt", lambda: b"New worktree branch" in creator.output)
            send(creator, b"stale\r")
            wait_for("Git prepared handoff", prepared.exists)
            os.kill(creator.process.pid, signal.SIGSTOP)
            release.touch()
            stale = wait_for("ready intent buffered for stopped client", lambda: next((r for r in records() if r["branch"].endswith("/stale") and r["state"] == "ready"), None))
            before = len(parent.output)
            cli("--session", parent_name, "action", "write-chars", "--pane-id",
                session_terminal(parent_name), "printf 'HANDOFF-PARENT-READY\\n'\n")
            wait_for("source manager closed before cleanup", lambda: b"HANDOFF-PARENT-READY" in parent.output[before:])
            navigator(parent)
            removal_prompt(parent)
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
                "PASS: direct and Sessions entry and return, worktree creation and reopen, "
                "keyboard stop and cancellation, Git and session cleanup, and stale handoff rejection"
            )
        except Exception:
            for client in clients:
                print(bytes(client.output[-4000:]).decode(errors="replace"), file=sys.stderr)
            raise
        finally:
            live = cli("list-sessions", "--short", "--no-formatting", check=False).stdout.splitlines()
            for session in live:
                cli("kill-session", session, check=False)
            for client in clients:
                client.close()
            wait_for("worktree smoke servers finish shutting down", lambda: not any(
                path.is_socket() for path in (root / "sockets").glob("contract_version_2/*")
            ))

    for scenario in ("handoff-manager-client", "handoff-sidebar-client", "handoff-manager-shared",
                     "handoff-manager-paused", "handoff-manager-config", "opener-config-reload",
                     "background", "key-conflicts",
                     "worktree-noop",
                     "popup-key-routing", "captured-popup-key-routing", "worktree-keymap-reload",
                     "operation-open", "operation-open-stale", "operation-open-unclaimed",
                     "operation-open-silent",
                     "operation-open-failed", "operation-remove", "operation-remove-shutdown",
                     "operation-remove-guards"):
        subprocess.run([sys.executable, __file__, str(binary), scenario], check=True)


if __name__ == "__main__":
    main()
