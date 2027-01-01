#!/usr/bin/env python3
"""Exercise the installed command and real PTYs in disposable, isolated state.

Run after `cargo build --bins`: python3 tests/tessera_smoke.py target/debug/tessera
The child server needs permission to bind local IPC sockets.
"""
import fcntl
import json
import os
from pathlib import Path
import select
import shlex
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time


class TerminalClient:
    def __init__(self, command, env, cwd, on_output=None):
        self.output = bytearray()
        self.on_output = on_output
        self.master, slave = os.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 120, 0, 0))

        def controlling_terminal():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        self.process = subprocess.Popen(
            command, stdin=slave, stdout=slave, stderr=slave, env=env, cwd=cwd,
            preexec_fn=controlling_terminal,
        )
        os.close(slave)
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self):
        try:
            while select.select([self.master], [], [], 0.1)[0] or self.process.poll() is None:
                if not select.select([self.master], [], [], 0.1)[0]:
                    continue
                chunk = os.read(self.master, 65536)
                if not chunk:
                    break
                if self.on_output is not None:
                    self.on_output(time.monotonic_ns(), chunk)
                self.output.extend(chunk)
                if b"\x1b[c" in chunk:
                    os.write(self.master, b"\x1b[?1;2c")
                if b"\x1b[6n" in chunk:
                    os.write(self.master, b"\x1b[1;1R")
                if b"\x1b]10;?" in chunk:
                    os.write(self.master, b"\x1b]10;rgb:ffff/ffff/ffff\x1b\\")
                if b"\x1b]11;?" in chunk:
                    os.write(self.master, b"\x1b]11;rgb:0000/0000/0000\x1b\\")
        except OSError:
            pass

    def close(self):
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(timeout=5)
        self.reader.join(timeout=2)
        os.close(self.master)


def wait_for(description, check, timeout=20):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        result = check()
        if result:
            return result
        time.sleep(0.1)
    raise AssertionError("Timed out waiting for " + description)


def wait_for_server_shutdown(root):
    # The server removes its socket before its last retention pass. Keep the
    # disposable files available until that detached process has exited.
    prefix = str(root) + os.sep

    def stopped():
        commands = subprocess.check_output(["ps", "-A", "-ww", "-o", "command="], text=True)
        return not any(line.partition(" --server ")[2].startswith(prefix)
                       for line in commands.splitlines())

    wait_for("disposable Tessera servers to finish shutdown", stopped)


def check_terminal_only_launch(binary, env, cwd):
    env = {**env, "DISPLAY": ":54321"}
    env.pop("SSH_CONNECTION", None)
    result = subprocess.run(
        [str(binary)], env=env, cwd=cwd, stdin=subprocess.DEVNULL,
        capture_output=True, text=True, timeout=10, start_new_session=True,
    )
    assert result.returncode != 0 and "requires a terminal" in result.stderr, result
    assert not any(path.is_socket() for path in Path(env["XDG_RUNTIME_DIR"]).rglob("*"))
    for args in [("terminal", "--help"), ("action", "toggle-tray-icon", "--help"),
                 ("setup", "--install-desktop-entry")]:
        result = subprocess.run(
            [str(binary), *args], env=env, cwd=cwd, stdin=subprocess.DEVNULL,
            capture_output=True, text=True, timeout=10, start_new_session=True,
        )
        assert result.returncode == 2, result


def main():
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/tessera").resolve()
    assert binary.name == "tessera", binary
    with tempfile.TemporaryDirectory(prefix="tessera-smoke-") as scratch:
        root = Path(scratch)
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(("TESSERA", "ZELLIJ"))}
        for name, relative in [("HOME", "home"), ("XDG_CONFIG_HOME", "home/.config"),
                               ("XDG_CACHE_HOME", "cache"), ("XDG_DATA_HOME", "data"),
                               ("XDG_RUNTIME_DIR", "runtime"), ("TMPDIR", "tmp")]:
            path = root / relative
            path.mkdir(parents=True, exist_ok=True)
            path.chmod(0o700)
            env[name] = str(path)
        check_terminal_only_launch(binary, env, root)
        env.update(TERM="xterm-256color", SHELL="/bin/sh")
        old_config = root / "home/.config/zellij"
        old_config.mkdir()
        (old_config / "config.kdl").write_text('an_unknown_option "upstream config marker"\n')
        original = (old_config / "config.kdl").read_bytes()
        new_config = root / "tessera-config"
        new_config.mkdir()
        (new_config / "config.kdl").write_text('''show_startup_tips false
show_release_notes false
show_setup_screen false
default_shell "/bin/sh"
session_serialization true
serialization_interval 1
terminal { font_size "unused"; }
attention { tray_icon true; }
keybinds {
    normal {
        bind "Ctrl d" { ToggleTrayIcon; Detach; }
    }
}
plugins {
    workspace-bar location="tessera:bars" {
        role "tab-bar"
    }
}
''')
        socket_dir = root / "tessera-sockets"
        env.update(TESSERA_CONFIG_DIR=str(new_config), TESSERA_SOCKET_DIR=str(socket_dir))
        old_runtime = root / "runtime/zellij/contract_version_1"
        old_runtime.mkdir(parents=True)
        (old_runtime / "upstream-marker").write_text("leave upstream state alone")
        layout = root / "layout.kdl"
        layout.write_text('''layout {
    pane
    pane size=1 borderless=true {
        plugin location="workspace-bar"
    }
}
''')
        session = "tessera-smoke"
        clients = []

        def cli(*args, check=True):
            result = subprocess.run([str(binary), *args], env=env, cwd=root,
                                    capture_output=True, text=True, timeout=15)
            if check:
                assert result.returncode == 0, (args, result.stdout, result.stderr)
            return result

        def action(*args):
            return cli("--session", session, "action", *args)

        def panes():
            result = cli("--session", session, "action", "list-panes", "--json", check=False)
            return json.loads(result.stdout) if result.returncode == 0 and result.stdout.strip() else None

        def panes_with_native_bar():
            entries = panes()
            return entries if entries and any(pane["is_plugin"] for pane in entries) else None

        def tabs():
            result = cli("--session", session, "action", "list-tabs", "--json", check=False)
            return json.loads(result.stdout) if result.returncode == 0 and result.stdout.strip() else []

        try:
            assert cli("--version").stdout.startswith("tessera ")
            help_text = cli("--help").stdout
            assert "Usage: tessera" in help_text
            assert "TESSERA_CONFIG_DIR" in help_text and "ZELLIJ_CONFIG_DIR" not in help_text
            old_env = {**env, "ZELLIJ_CONFIG_DIR": str(old_config),
                       "ZELLIJ_SOCKET_DIR": str(old_runtime)}
            setup_with_old_env = subprocess.run(
                [str(binary), "setup", "--check"], env=old_env, cwd=root,
                capture_output=True, text=True, timeout=15, check=True,
            )
            assert str(new_config) in setup_with_old_env.stdout, setup_with_old_env.stdout
            default_config = root / "home/.config/tessera"
            default_config.mkdir()
            (default_config / "config.kdl").write_text('show_startup_tips false\n')
            old_only_env = {key: value for key, value in old_env.items()
                            if not key.startswith("TESSERA")}
            setup_with_old_only = subprocess.run(
                [str(binary), "setup", "--check"], env=old_only_env, cwd=root,
                capture_output=True, text=True, timeout=15, check=True,
            )
            assert str(default_config) in setup_with_old_only.stdout, setup_with_old_only.stdout
            assert str(old_config) not in setup_with_old_only.stdout, setup_with_old_only.stdout
            setup = cli("setup", "--check").stdout
            assert str(new_config) in setup, setup
            assert "/cache/tessera" in setup, setup
            for shell in ["bash", "fish", "zsh", "powershell", "elvish"]:
                completion = cli("setup", "--generate-completion", shell).stdout
                assert "tessera" in completion and "zellij " not in completion, shell
            for shell in ["bash", "fish", "zsh"]:
                startup = cli("setup", "--generate-auto-start", shell).stdout
                assert "tessera" in startup and "zellij " not in startup, shell
            clients.append(TerminalClient([str(binary), "--session", session, "--new-session-with-layout", str(layout)], env, root))
            before = wait_for("session and native component", panes_with_native_bar)
            print("Initial panes:", len(before), flush=True)
            identity_file = root / "session-id"
            action("write-chars", "--pane-id", "terminal_0",
                   'test -z "${ZELLIJ_SESSION_ID+x}" && printf "%s" "$TESSERA_SESSION_ID" > '
                   + shlex.quote(str(identity_file)) + "\n")
            wait_for("shell session identity", lambda: identity_file.exists() and identity_file.read_text())
            identity = identity_file.read_text()
            assert len(identity) == 12, identity
            socket = socket_dir / "contract_version_2" / identity
            assert socket.is_socket()
            created = action("new-pane", "--direction", "right", "--name", "Rebrand smoke pane").stdout.strip()
            assert "terminal_" in created, created
            wait_for("new pane", lambda: len(panes() or []) > len(before))
            config_path = new_config / "config.kdl"
            config_path.write_text(config_path.read_text().replace(
                'bind "Ctrl d" { ToggleTrayIcon; Detach; }',
                'bind "Ctrl e" { OpenSessionInTerminal; Detach; }',
            ))

            def try_reloaded_detach():
                if clients[0].process.poll() is not None:
                    return True
                os.write(clients[0].master, b"\x05")
                return False

            wait_for("the surviving terminal binding after config reload", try_reloaded_detach)
            assert clients[0].process.wait(timeout=10) == 0
            assert session in cli("list-sessions", "--short", "--no-formatting").stdout
            clients.append(TerminalClient([str(binary), "attach", session], env, root))
            wait_for("reattached workspace", lambda: b"Rebrand smoke pane" in clients[-1].output)
            same_identity = root / "session-id-after"
            action("write-chars", '\x15printf "%s" "$TESSERA_SESSION_ID" > '
                   + shlex.quote(str(same_identity)) + "\n")
            wait_for("reattached shell identity", lambda: same_identity.exists() and same_identity.read_text())
            assert same_identity.read_text() == identity
            assert any(b"Tessera" in c.output for c in clients), "Tessera brand was not rendered"
            action("rename-tab", "Saved workspace")
            action("save-session")
            saved_layout = (root / "cache/tessera/contract_version_2/session_info"
                            / identity / "session-layout.kdl")

            def saved_workspace():
                if saved_layout.exists():
                    content = saved_layout.read_text()
                    if "tessera:bars" in content and "Saved workspace" in content:
                        return content

            current_layout = wait_for("saved layout with a Tessera component", saved_workspace)
            cli("kill-session", session)
            wait_for("server stopped", lambda: not socket.exists())
            old_layout = current_layout.replace("tessera:", "zellij:")
            saved_layout.write_text(old_layout)
            clients.append(TerminalClient([str(binary), "attach", "--create", session], env, root))
            assert clients[-1].process.wait(timeout=15) == 2
            wait_for("old component location error", lambda: b"zellij:bars" in clients[-1].output)
            assert saved_layout.read_text() == old_layout
            assert not socket.exists()
            assert not any(path.is_socket() for path in socket.parent.iterdir())
            saved_layout.write_text(current_layout)
            clients.append(TerminalClient([str(binary), "attach", session], env, root))
            wait_for("resurrected workspace using the original identity",
                     lambda: socket.is_socket()
                     and any(tab["name"] == "Saved workspace" for tab in tabs()))
            assert (old_config / "config.kdl").read_bytes() == original
            assert [p.name for p in old_runtime.iterdir()] == ["upstream-marker"]
            print("PASS: Tessera environment and component names, old namespace isolation, "
                  "shell generation, detach/reattach, and saved layout recovery with the original session ID")
        except BaseException:
            for client in clients:
                print("Terminal exit:", client.process.poll(), "output:", bytes(client.output[-6000:]).decode(errors="replace"), file=sys.stderr)
            print("Sessions:", cli("list-sessions", check=False), file=sys.stderr)
            raise
        finally:
            cli("kill-session", session, check=False)
            for client in clients:
                client.close()
            wait_for_server_shutdown(root)


if __name__ == "__main__":
    main()
