#!/usr/bin/env python3
"""Exercise native component storage cleanup in isolated Tessera servers."""

import fcntl
import os
from pathlib import Path
import sys
import tempfile
import time
import uuid

sys.dont_write_bytecode = True
from tessera_sidebar_rename import SidebarSession
from tessera_smoke import wait_for


LEASE = ".tessera-storage.lease"


def age_lease(directory):
    marker = directory / LEASE
    marker.touch()
    then = time.time() - 45 * 86400
    os.utime(marker, (then, then))


def age_released_lease(directory):
    try:
        marker = (directory / LEASE).open("r+b")
    except FileNotFoundError:
        return not directory.exists()
    with marker:
        try:
            fcntl.flock(marker, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return False
        then = time.time() - 45 * 86400
        os.utime(marker.fileno(), (then, then))
        return True


def plugin_cache_retention(binary, root):
    session = SidebarSession(binary, root)
    with session.config.open("a") as config:
        config.write("load_plugins {}\n")
    cache_root = root / "cache" / "tessera"
    legacy_cache = cache_root / "tessera:bars" / "plugin_cache"
    legacy_cache.mkdir(parents=True)
    (legacy_cache / "older-build").write_text("preserve the unleased cache")
    layout = root / "one-pane.kdl"
    layout.write_text("layout { pane; }\n")
    try:
        session.start("owning-plugin", "sidebar")
        assert not (legacy_cache / LEASE).exists(), "adopted a cache used by pre-retention daemons"
        active_cache = wait_for(
            "native sidebar cache is created",
            lambda: next(
                (cache for cache in cache_root.glob("*/plugin_cache-v2") if cache.parent.name.endswith("bars")),
                None,
            ),
        )
        payload = active_cache / "held-by-sidebar"
        payload.write_text("keep while the owning server is running")
        age_lease(active_cache)

        expired_cache = cache_root / "expired-test-plugin" / "plugin_cache-v2"
        expired_cache.mkdir(parents=True)
        (expired_cache / "expired").write_text("unused")
        age_lease(expired_cache)
        scratch = cache_root / str(uuid.uuid4())
        scratch.mkdir()
        (scratch / "abandoned").write_text("abandoned")
        age_lease(scratch)

        session.start("maintenance", str(layout))
        wait_for(
            "component coordinator reclaims expired plugin cache and scratch data",
            lambda: not expired_cache.exists() and not scratch.exists(),
            timeout=10,
        )
        assert payload.read_text() == "keep while the owning server is running"

        session.cli("kill-session", "owning-plugin")
        wait_for(
            "server holding the plugin lease stops",
            lambda: not session.items("owning-plugin", "pane"),
        )
        wait_for("sidebar plugin releases its cache lease", lambda: age_released_lease(active_cache))
        session.start("maintenance-after-release", str(layout))
        wait_for(
            "prior plugin storage becomes eligible once the server releases it",
            lambda: not active_cache.exists(),
            timeout=10,
        )
        assert (legacy_cache / "older-build").read_text() == "preserve the unleased cache"
    finally:
        session.close()


if __name__ == "__main__":
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else "target/debug/tessera").resolve()
    with tempfile.TemporaryDirectory(prefix="tr-plugin-cache-") as scratch:
        plugin_cache_retention(binary, Path(scratch))
    print("PASS plugin cache retention", flush=True)
