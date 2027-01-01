#!/usr/bin/env python3
"""Check debug log retention after a real PTY produces more than the log cap."""

from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True
from tessera_sidebar_rename import SidebarSession
from tessera_smoke import TerminalClient, wait_for


DEBUG_LOG_LIMIT = 4 * 1024 * 1024
END_MARKER = b"debug-retention-finished"


def terminal_logs(root):
    return list((root / "tmp").rglob("tessera-*.log*"))


def contains_end_marker(path):
    try:
        with path.open("rb") as log:
            size = path.stat().st_size
            log.seek(max(0, size - 4096))
            return END_MARKER in log.read()
    except FileNotFoundError:
        # Rotation can move a file between the directory read and the open.
        return False


def debug_retention(binary, root):
    session = SidebarSession(binary, root)
    name = "debug-retention"
    layout = root / "one-pane.kdl"
    layout.write_text("layout { pane; }\n")
    try:
        client = TerminalClient(
            session.command("--debug", "--session", name, "--new-session-with-layout", str(layout)),
            session.env,
            root,
        )
        session.clients.append(client)
        session.sessions.add(name)
        wait_for("debug session content pane", lambda: session.items(name, "pane"))
        # Pace PTY output so this verifies file retention rather than the
        # bounded diagnostics queue's overload behavior.
        output = "for n in $(seq 1 96); do head -c 65536 /dev/zero | tr '\\000' x; sleep .025; done"
        finish = "printf '\\ndebug-retention-%s\\n' finished"
        session.action(name, "write-chars", output + "; " + finish + "\n")
        wait_for(
            "debug worker records the terminal's final output",
            lambda: any(contains_end_marker(path) for path in terminal_logs(root)),
        )
        sizes = {path.name: path.stat().st_size for path in terminal_logs(root)}
        assert any(name.endswith(".log.old") and size > 0 for name, size in sizes.items()), sizes
        assert max(sizes.values()) <= DEBUG_LOG_LIMIT, sizes
    finally:
        session.close()


if __name__ == "__main__":
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/tessera").resolve()
    with tempfile.TemporaryDirectory(prefix="tr-debug-") as scratch:
        debug_retention(binary, Path(scratch))
    print("PASS terminal debug log retention", flush=True)
