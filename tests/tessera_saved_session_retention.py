#!/usr/bin/env python3
"""Exercise saved-session eviction through the real server and CLI.

Run with a Tessera binary. Each case uses disposable Unix sockets and state.
"""

import fcntl
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from tessera_sidebar_rename import SidebarSession
from tessera_smoke import TerminalClient, wait_for, wait_for_server_shutdown


def saved_layouts(cache):
    return {path.parent.name for path in cache.glob("*/session-layout.kdl")}


def start_session(session, name, layout, *, restore=False):
    if restore:
        client = TerminalClient(
            session.command("attach", name), session.env, session.root
        )
        session.clients.append(client)
        session.sessions.add(name)
        wait_for(f"{name} restores a content pane", lambda: session.items(name, "pane"))
    else:
        session.start(name, str(layout))
    return wait_for(
        f"{name} is the only listening session in its namespace",
        lambda: only_socket(session),
    )


def only_socket(session):
    runtime = Path(session.env.get("TESSERA_SOCKET_DIR", session.env["XDG_RUNTIME_DIR"]))
    sockets = [path for path in runtime.rglob("*") if path.is_socket()]
    return sockets[0] if len(sockets) == 1 else None


def startup_processes(socket_prefix):
    commands = subprocess.check_output(["ps", "-A", "-ww", "-o", "command="], text=True)
    return sum(f" --server {socket_prefix}" in line for line in commands.splitlines())


def save_and_stop(session, name, socket, cache):
    session.action(name, "save-session")
    wait_for(f"{name} writes its layout", lambda: socket.name in saved_layouts(cache))
    session.cli("kill-session", name)
    wait_for(f"{name} releases its socket", lambda: not socket.exists())
    return socket.name


def default_limit(binary, root):
    session = SidebarSession(binary, root)
    cache = root / "cache" / "tessera" / "contract_version_2" / "session_info"
    cache.mkdir(parents=True)
    layout = root / "one-pane.kdl"
    layout.write_text("layout { pane; }\n")
    old_ids = ["w-remote-log", *(f"f{index:011x}" for index in range(1, 50))]
    start = int(time.time()) - 3600
    for index, identity in enumerate(old_ids):
        folder = cache / identity
        folder.mkdir()
        saved = folder / "session-layout.kdl"
        saved.write_text(layout.read_text())
        os.utime(saved, (start + index, start + index))
    try:
        restored = start_session(session, old_ids[0], layout, restore=True)
        assert restored.name == old_ids[0], restored
        save_and_stop(session, old_ids[0], restored, cache)
        assert saved_layouts(cache) == set(old_ids)
        # Reading the saved inventory cannot promote the next oldest session.
        assert old_ids[1] in session.cli("list-sessions", "--no-formatting")

        fresh = start_session(session, "last-server", layout)
        assert set(old_ids) <= saved_layouts(cache), "A running session displaced a saved layout"
        fresh_id = save_and_stop(session, "last-server", fresh, cache)
        expected = set(old_ids) - {old_ids[1]} | {fresh_id}

        # Read disk directly. A subsequent Tessera command could perform another
        # startup pass and hide a missing final-server cleanup trigger.
        try:
            wait_for(
                "the final server evicts the least recently used layout",
                lambda: saved_layouts(cache) == expected,
                timeout=12,
            )
        except AssertionError as error:
            actual = saved_layouts(cache)
            raise AssertionError(
                f"Expected 50 layouts, found {len(actual)}. "
                f"Unexpected {sorted(actual - expected)}, missing {sorted(expected - actual)}"
            ) from error
    finally:
        session.close()


def namespace_limits(binary, root):
    scopes = []
    shared_cache = root / "shared-cache"
    shared_cache.mkdir()
    cache = shared_cache / "tessera" / "contract_version_2" / "session_info"
    layout = root / "one-pane.kdl"
    layout.write_text("layout { pane; }\n")
    try:
        for name, limit in [("a", 1), ("b", 2)]:
            scope_root = root / name
            scope_root.mkdir()
            session = SidebarSession(binary, scope_root)
            session.env["XDG_CACHE_HOME"] = str(shared_cache)
            session.env["TESSERA_SOCKET_DIR"] = str(scope_root / "sock")
            with session.config.open("a") as config:
                config.write(f"saved_session_limit {limit}\n")
            scopes.append(session)
        a, b = scopes
        b_first = save_and_stop(b, "b-first", start_session(b, "b-first", layout), cache)
        b_socket = start_session(b, "b-second", layout)
        b.action("b-second", "save-session")
        b_second = b_socket.name
        wait_for(
            "the other namespace has a live saved layout",
            lambda: b_second in saved_layouts(cache),
        )
        a_first = save_and_stop(a, "a-first", start_session(a, "a-first", layout), cache)
        a_second = save_and_stop(a, "a-second", start_session(a, "a-second", layout), cache)
        expected = {a_second, b_first, b_second}
        try:
            wait_for(
                "each namespace applies its own cap",
                lambda: saved_layouts(cache) == expected,
                timeout=12,
            )
        except AssertionError as error:
            actual = saved_layouts(cache)
            raise AssertionError(
                f"Expected to evict only {a_first}, found {len(actual)} layouts "
                f"with missing {sorted(expected - actual)} and unexpected {sorted(actual - expected)}"
            ) from error
        assert b.items("b-second", "pane"), "The other namespace lost its live session"
        save_and_stop(b, "b-second", b_socket, cache)
        assert saved_layouts(cache) == expected
        listed = a.cli("list-sessions", "--no-formatting")
        assert "a-second" in listed, listed
        assert all(foreign not in listed for foreign in (b_first, b_second)), listed
        a.cli("delete-all-sessions", "--yes")
        assert saved_layouts(cache) == {b_first, b_second}
    finally:
        for session in scopes:
            session.close()


def relative_socket_paths_are_isolated(binary, root):
    cache_root = root / "shared-cache"
    cache_root.mkdir()
    cache = cache_root / "tessera" / "contract_version_2" / "session_info"
    scopes = []
    identities = set()
    try:
        for name in ("first", "second"):
            cwd = root / name
            cwd.mkdir()
            session = SidebarSession(binary, cwd)
            scopes.append(session)
            session.env["XDG_CACHE_HOME"] = str(cache_root)
            session.env["TESSERA_SOCKET_DIR"] = "socket"
            with session.config.open("a") as config:
                config.write("saved_session_limit 1\n")
            layout = cwd / "one-pane.kdl"
            layout.write_text("layout { pane; }\n")
            session.start(name, str(layout))
            socket = wait_for(
                f"{name} listens in its own working directory",
                lambda: next((path for path in (cwd / "socket").rglob("*") if path.is_socket()), None),
            )
            identities.add(save_and_stop(session, name, socket, cache))
            wait_for(
                f"{name} finishes shutdown with a relative server path",
                lambda: startup_processes(f"socket/contract_version_2/{socket.name}") == 0,
            )
            wait_for_server_shutdown(cwd)
        assert saved_layouts(cache) == identities
    finally:
        for session in scopes:
            session.close()


def supported_limits(binary, root):
    session = SidebarSession(binary, root)
    config = session.config.read_text()
    for limit in (1, 50, 250, 0, 251):
        session.config.write_text(config + f"saved_session_limit {limit}\n")
        result = subprocess.run(
            session.command("setup", "--check"),
            env=session.env,
            cwd=root,
            capture_output=True,
            text=True,
            timeout=10,
        )
        if 1 <= limit <= 250:
            assert result.returncode == 0, result.stderr
        else:
            assert result.returncode != 0 and "saved_session_limit" in result.stderr, (
                f"Expected the config check to reject saved_session_limit {limit}. "
                f"Exit {result.returncode}, stderr {result.stderr!r}"
            )


def transient_index_error(binary, root):
    session = SidebarSession(binary, root)
    with session.config.open("a") as config:
        config.write("saved_session_limit 1\n")
    cache = root / "cache" / "tessera" / "contract_version_2" / "session_info"
    layout = root / "one-pane.kdl"
    layout.write_text("layout { pane; }\n")
    try:
        old = save_and_stop(session, "old", start_session(session, "old", layout), cache)
        fresh = start_session(session, "fresh", layout)
        session.action("fresh", "save-session")
        wait_for("fresh writes its layout", lambda: fresh.name in saved_layouts(cache))
        index = cache.parent / "session_index.sqlite"
        staged = cache.parent / ".saved-session-retention" / index.name / "retired" / old
        with sqlite3.connect(index, isolation_level=None) as db:
            db.execute("BEGIN IMMEDIATE")
            session.cli("kill-session", "fresh")
            wait_for("the exit worker stages the oldest layout", staged.is_dir)
            wait_for("the index write hits the held lock", lambda: any(
                "Saved session maintenance failed: database is locked" in log.read_text()
                for log in (root / "tmp").rglob("tessera.log")
            ))
            db.execute("ROLLBACK")
        wait_for("maintenance retries without another Tessera command", lambda: not staged.exists())
        with sqlite3.connect(index) as db:
            assert db.execute("SELECT id FROM sessions WHERE id = ?", (old,)).fetchone() is None
        assert saved_layouts(cache) == {fresh.name}
    finally:
        session.close()


def explicit_save_recency(binary, root):
    session = SidebarSession(binary, root)
    cache = root / "cache" / "tessera" / "contract_version_2"
    layout = root / "one-pane.kdl"
    layout.write_text("layout { pane; }\n")
    try:
        active = start_session(session, "active", layout)
        session.action("active", "save-session")
        saved = cache / "session_info" / active.name / "session-layout.kdl"
        wait_for("the first save persists the layout", saved.is_file)
        contents = saved.read_bytes()
        marker = cache / ".saved-session-retention" / "leases" / active.name
        os.utime(marker, (1, 1))

        session.action("active", "save-session")

        assert marker.stat().st_mtime > 1, "recency should refresh before save-session succeeds"
        assert saved.read_bytes() == contents
    finally:
        session.close()


def failed_save_preserves_recency(binary, root):
    session = SidebarSession(binary, root)
    cache = root / "cache" / "tessera" / "contract_version_2"
    layout = root / "one-pane.kdl"
    layout.write_text("layout { pane; }\n")
    try:
        active = start_session(session, "active", layout)
        session.action("active", "save-session")
        saved = cache / "session_info" / active.name / "session-layout.kdl"
        wait_for("the first save persists the layout", saved.is_file)
        marker = cache / ".saved-session-retention" / "leases" / active.name
        saved.unlink()
        saved.mkdir()
        os.utime(marker, (1, 1))

        save = subprocess.run(
            session.command("--session", "active", "action", "save-session"),
            env=session.env, cwd=root, capture_output=True, text=True, timeout=10,
        )

        assert save.returncode != 0 and "Could not save session" in save.stderr, save
        assert marker.stat().st_mtime == 1
    finally:
        session.close()


def policy_publish_failure_keeps_cleanup_running(binary, root):
    session = SidebarSession(binary, root)
    cache = root / "cache" / "tessera" / "contract_version_2"
    namespace = cache / ".saved-session-retention" / "session_index.sqlite"
    (namespace / "retired").mkdir(parents=True)
    (namespace / "maintenance.lock").touch()
    policy = namespace / "limit"
    policy.write_text("1\n")
    layout = root / "one-pane.kdl"
    layout.write_text("layout { pane; }\n")
    for index, name in enumerate(["oldest", "newest"], 1):
        saved = cache / "session_info" / name / "session-layout.kdl"
        saved.parent.mkdir(parents=True)
        saved.write_text(layout.read_text())
        os.utime(saved, (index, index))
    with session.config.open("a") as config:
        config.write("saved_session_limit 2\n")
    namespace.chmod(0o500)
    try:
        start_session(session, "active", layout)
        wait_for(
            "retention uses the previous limit after publication fails",
            lambda: saved_layouts(cache / "session_info") == {"newest"},
            timeout=5,
        )
        assert policy.read_text() == "1\n"
    finally:
        namespace.chmod(0o700)
        session.close()


def bulk_delete_race(binary, root):
    session = SidebarSession(binary, root)
    cache = root / "cache" / "tessera" / "contract_version_2" / "session_info"
    layout = root / "one-pane.kdl"
    layout.write_text("layout { pane; }\n")
    try:
        first = save_and_stop(session, "first", start_session(session, "first", layout), cache)
        save_and_stop(session, "second", start_session(session, "second", layout), cache)
        bulk = TerminalClient(session.command("delete-all-sessions"), session.env, root)
        try:
            wait_for("bulk deletion takes its inventory", lambda: b"Do you want to continue?" in bulk.output)
            session.cli("delete-session", "first")
            replacement = save_and_stop(session, "first", start_session(session, "first", layout), cache)
            assert replacement != first, (first, replacement)
            os.write(bulk.master, b"y\n")
            assert bulk.process.wait(timeout=10) == 0, bytes(bulk.output)
            assert saved_layouts(cache) == {replacement}, (saved_layouts(cache), bytes(bulk.output))
        finally:
            bulk.close()
    finally:
        session.close()


def explicit_saved_layout_template(binary, root):
    session = SidebarSession(binary, root)
    cache = root / "cache" / "tessera" / "contract_version_2" / "session_info"
    layout = root / "one-pane.kdl"
    layout.write_text('layout { tab name="from-template" { pane; }; }\n')
    try:
        source = start_session(session, "source", layout)
        save_and_stop(session, "source", source, cache)
        saved = cache / source.name / "session-layout.kdl"

        clone = start_session(session, "clone", saved)

        assert clone.name != source.name
        assert session.items("clone", "tab")[0]["name"] == "from-template"
        assert saved.is_file()
    finally:
        session.close()


def bulk_delete_skips_resumed_session(binary, root):
    session = SidebarSession(binary, root)
    cache = root / "cache" / "tessera" / "contract_version_2" / "session_info"
    layout = root / "one-pane.kdl"
    layout.write_text("layout { pane; }\n")
    try:
        first = save_and_stop(session, "first", start_session(session, "first", layout), cache)
        save_and_stop(session, "second", start_session(session, "second", layout), cache)
        bulk = TerminalClient(session.command("delete-all-sessions"), session.env, root)
        try:
            wait_for("bulk deletion takes its inventory", lambda: b"Do you want to continue?" in bulk.output)
            resumed = start_session(session, "first", layout, restore=True)
            assert resumed.name == first
            os.write(bulk.master, b"y\n")
            assert bulk.process.wait(timeout=10) == 0, bytes(bulk.output)
            assert saved_layouts(cache) == {first}
            assert session.items("first", "pane")
        finally:
            bulk.close()
    finally:
        session.close()


def unavailable_retention(binary, root):
    session = SidebarSession(binary, root)
    cache = root / "cache" / "tessera" / "contract_version_2"
    cache.mkdir(parents=True)
    (cache / ".saved-session-retention").write_text("not a directory")
    with session.config.open("a") as config:
        config.write("session_serialization false\n")
    layout = root / "one-pane.kdl"
    layout.write_text("layout { pane; }\n")
    try:
        session.start("fresh", str(layout))
        assert session.items("fresh", "pane")
        save = subprocess.run(
            session.command("--session", "fresh", "action", "save-session"),
            env=session.env, cwd=root, capture_output=True, text=True, timeout=10,
        )
        assert save.returncode != 0 and "retention lease is unavailable" in save.stderr, save
        assert saved_layouts(cache / "session_info") == set()
    finally:
        session.close()


def competing_startup(binary, root):
    session = SidebarSession(binary, root)
    identity = "fedcba123456"
    cache = root / "cache" / "tessera" / "contract_version_2"
    marker = cache / ".saved-session-retention" / "leases" / identity
    marker.parent.mkdir(parents=True)
    marker.write_text("session_index.sqlite")
    socket_dir = root / "runtime" / "tessera" / "contract_version_2"
    socket_dir.mkdir(parents=True)
    socket = socket_dir / identity
    with marker.open("r+b") as held:
        fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
        contender = subprocess.Popen(
            session.command("--server", str(socket)), env=session.env, cwd=root,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        try:
            try:
                contender.wait(timeout=0.4)
            except subprocess.TimeoutExpired:
                pass
            assert not socket.exists(), "the contender bound the lease holder's socket"
        finally:
            if contender.poll() is None:
                contender.terminate()
            contender.wait(timeout=5)


def startup_after_lease_release(binary, root):
    session = SidebarSession(binary, root)
    retention = root / "cache" / "tessera" / "contract_version_2" / ".saved-session-retention"
    retention.mkdir(parents=True)
    layout = root / "one-pane.kdl"
    layout.write_text('layout { tab name="ready" { pane; }; }\n')
    try:
        with (retention / "lifecycle.lock").open("w") as catalog:
            fcntl.flock(catalog, fcntl.LOCK_EX)
            client = session.terminal("fresh", str(layout))
            index = retention.parent / "session_index.sqlite"

            def registered_id():
                if not index.is_file():
                    return None
                with sqlite3.connect(index) as db:
                    try:
                        row = db.execute("SELECT id FROM sessions WHERE name = 'fresh'").fetchone()
                    except sqlite3.OperationalError:
                        return None
                return row[0] if row else None

            identity = wait_for("client registers before its server claims the lease", registered_id)
            marker = retention / "leases" / identity
            marker.parent.mkdir()
            marker.write_text("session_index.sqlite")
            with marker.open("r+b") as lease:
                fcntl.flock(lease, fcntl.LOCK_EX)
                endpoint = root / "runtime" / "tessera" / "contract_version_2" / identity
                wait_for("the server process starts", lambda: startup_processes(endpoint) == 1)
                fcntl.flock(catalog, fcntl.LOCK_UN)
                # The socket stays absent until the earlier holder releases its lease.
                time.sleep(0.25)
        wait_for("the original client opens after lease release", lambda:
                 any(tab["name"] == "ready" for tab in session.items("fresh", "tab")), timeout=6)
        assert client.process.poll() is None, bytes(client.output)
    finally:
        session.close()


def duplicate_startup(binary, root):
    session = SidebarSession(binary, root)
    retention = root / "cache" / "tessera" / "contract_version_2" / ".saved-session-retention"
    retention.mkdir(parents=True)
    clients = []
    contents = {name: f"{name}-content" for name in ("first", "second")}
    try:
        with (retention / "lifecycle.lock").open("w") as catalog:
            fcntl.flock(catalog, fcntl.LOCK_EX)
            for name, content in contents.items():
                layout = root / f"{name}.kdl"
                layout.write_text(f'layout {{ tab name="{name}" {{ pane name="{content}"; }}; }}\n')
                clients.append(session.terminal("shared", str(layout)))

            wait_for("both clients request startup before either server can bind",
                     lambda: startup_processes(f"{root}/runtime/") == 2)
        wait_for("both clients receive session content", lambda: all(
            any(content.encode() in client.output for content in contents.values())
            for client in clients))
        tabs = session.items("shared", "tab")
        assert len(tabs) == 1, tabs
        winner = contents[tabs[0]["name"]].encode()
        assert all(winner in client.output and client.process.poll() is None for client in clients), tabs
    finally:
        session.close()


if __name__ == "__main__":
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/tessera").resolve()
    cases = {
        "default": default_limit,
        "namespaces": namespace_limits,
        "relative-namespaces": relative_socket_paths_are_isolated,
        "settings": supported_limits,
        "retry": transient_index_error,
        "recency": explicit_save_recency,
        "failed-save": failed_save_preserves_recency,
        "publish-failure": policy_publish_failure_keeps_cleanup_running,
        "bulk-race": bulk_delete_race,
        "layout-template": explicit_saved_layout_template,
        "bulk-resume-race": bulk_delete_skips_resumed_session,
        "unavailable": unavailable_retention,
        "contender": competing_startup,
        "released-lease": startup_after_lease_release,
        "duplicate-startup": duplicate_startup,
    }
    for name in sys.argv[2:] or cases:
        if name == "publish-failure" and os.geteuid() == 0:
            print("SKIP saved-session retention publish-failure requires a non-root user", flush=True)
            continue
        with tempfile.TemporaryDirectory(prefix="tr-retention-") as scratch:
            cases[name](binary, Path(scratch))
        print(f"PASS saved-session retention {name}", flush=True)
