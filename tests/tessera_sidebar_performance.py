#!/usr/bin/env python3
"""Measure key-to-display latency for sidebar management on a real terminal.

Run serially with the same build profile and settings for each supplied binary.
The disposable servers need permission to bind local IPC sockets.
"""

import argparse
import codecs
import json
import math
import os
from pathlib import Path
from queue import Empty, Queue
import re
import statistics
import sys
import tempfile
import time
import unicodedata

sys.dont_write_bytecode = True
from tessera_context_menu_rename import HEIGHT, TERMINAL_SEQUENCE, WIDTH
from tessera_sidebar_rename import LOCAL, PEER, SidebarSession
from tessera_smoke import TerminalClient, wait_for


SIDEBAR_COLUMNS = 22
ESCAPE = re.compile(r"\x1b(?![\[\]PX^_])[ -/]*[0-~]")


class Display:
    def __init__(self):
        self.reset()
        self.decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
        self.partial = ""

    def reset(self):
        self.cells = [[" "] * WIDTH for _ in range(HEIGHT)]
        self.backgrounds = [[None] * WIDTH for _ in range(HEIGHT)]
        self.background = None
        self.row = self.column = 0

    def feed(self, chunk):
        text = self.partial + self.decoder.decode(chunk)
        position = 0
        while position < len(text):
            token = TERMINAL_SEQUENCE.match(text, position)
            if token is None:
                escape = ESCAPE.match(text, position)
                if escape is None:
                    break
                position = escape.end()
                continue
            position = token.end()
            command = token["command"]
            parameters = token["parameters"] or ""
            if command in ("H", "f"):
                coordinates = parameters.split(";")
                self.row = int(coordinates[0] or "1") - 1
                self.column = int(coordinates[1] or "1") - 1 if len(coordinates) > 1 else 0
            elif command == "J" and parameters == "2":
                self.reset()
            elif command == "K" and parameters in ("", "0") and 0 <= self.row < HEIGHT:
                self.cells[self.row][self.column:] = [" "] * max(0, WIDTH - self.column)
                self.backgrounds[self.row][self.column:] = [self.background] * max(0, WIDTH - self.column)
            elif command == "m":
                self.change_background(parameters)
            elif token["text"] is not None:
                self.write(token["text"])
        self.partial = text[position:]

    def write(self, text):
        for character in text:
            if character == "\r":
                self.column = 0
            elif character == "\n":
                self.row += 1
            elif (
                character.isprintable() or unicodedata.category(character) == "Co"
            ) and not unicodedata.combining(character):
                if 0 <= self.row < HEIGHT and 0 <= self.column < WIDTH:
                    self.cells[self.row][self.column] = character
                    self.backgrounds[self.row][self.column] = self.background
                self.column += 2 if unicodedata.east_asian_width(character) in ("F", "W") else 1

    def change_background(self, parameters):
        values = parameters.split(";")
        while values:
            value = values.pop(0)
            if value in ("0", "", "49"):
                self.background = None
            elif value.isdecimal() and (40 <= int(value) <= 47 or 100 <= int(value) <= 107):
                self.background = (value,)
            elif value in ("38", "48") and values:
                mode = values.pop(0)
                length = 3 if mode == "2" else 1 if mode == "5" else 0
                if value == "48":
                    self.background = (mode, *values[:length])
                del values[:length]

    def sidebar(self):
        return "\n".join("".join(row[:SIDEBAR_COLUMNS]) for row in self.cells)

    def content(self):
        return "\n".join("".join(row[SIDEBAR_COLUMNS:]) for row in self.cells)


class MeasuredSidebar:
    def __init__(self, session, layout):
        self.display = Display()
        self.frames = Queue()
        self.client = TerminalClient(
            session.command("--session", LOCAL, "--new-session-with-layout", str(layout)),
            session.env,
            session.root,
            on_output=lambda arrival, chunk: self.frames.put((arrival, chunk)),
        )
        session.clients.append(self.client)
        session.sessions.add(LOCAL)

    def ready(self, description, condition):
        if not condition():
            self.observe(description, condition, 0)

    def observe(self, description, condition, start):
        deadline = time.monotonic() + 10
        while (remaining := deadline - time.monotonic()) > 0:
            try:
                arrival, chunk = self.frames.get(timeout=remaining)
            except Empty:
                break
            self.display.feed(chunk)
            if arrival >= start and condition():
                return (arrival - start) / 1_000_000
        raise AssertionError(
            f"{description}\n{self.display.sidebar()}\n{self.display.content()}"
            f"\nUndecoded terminal output: {self.display.partial[:80]!r}"
        )

    def drain(self):
        while True:
            try:
                _, chunk = self.frames.get_nowait()
            except Empty:
                return
            self.display.feed(chunk)

    def send(self, keys):
        os.write(self.client.master, keys)

    def measure(self, keys, description, condition):
        self.drain()
        start = time.monotonic_ns()
        self.send(keys)
        return self.observe(description, condition, start)

    def select(self, label):
        self.send(b"\x1b[H")
        time.sleep(0.05)  # Selection preparation is outside the sample.
        self.drain()
        rows = self.display.sidebar().splitlines()
        status = next(row for row, line in enumerate(rows) if "Status:" in line)
        selected_background = self.display.backgrounds[status][2]
        assert selected_background is not None, self.display.sidebar()

        def selected_rows():
            return {row for row in range(HEIGHT)
                    if self.display.backgrounds[row][2] == selected_background}

        selected = selected_rows()
        for _ in range(len(rows)):
            if any(label in rows[row] for row in selected):
                return
            self.measure(b"j", f"Sidebar selection did not advance to {label}",
                         lambda: selected_rows() != selected)
            rows = self.display.sidebar().splitlines()
            selected = selected_rows()
        raise AssertionError(f"Could not select {label}\n{self.display.sidebar()}")


def benchmark_sample(binary, peer, saved_sessions):
    with tempfile.TemporaryDirectory(prefix="tessera-sidebar-perf-") as scratch:
        root = Path(scratch)
        session = SidebarSession(binary, root)
        local_layout = root / "sidebar.kdl"
        target = PEER if peer else LOCAL
        local_tab, local_pane = ("local-tab", "local-pane") if peer else ("perf-tab", "perf-pane")
        local_layout.write_text(f"""layout {{
    default_tab_template {{
        pane split_direction="vertical" {{
            pane size=22 borderless=true {{
                plugin location="tessera:bars" {{ role "sidebar"; }}
            }}
            children
        }}
    }}
    tab name="{local_tab}" {{ pane name="{local_pane}"; }}
}}
""")
        try:
            if peer:
                peer_layout = root / "peer.kdl"
                peer_layout.write_text('''layout {
    tab name="perf-tab" {
        pane name="perf-pane";
    }
}
''')
                session.start(PEER, str(peer_layout))
                wait_for("peer metadata is published before timing", lambda: any(
                    'name "' + PEER + '"' in path.read_text()
                    for path in (root / "cache").rglob("session-metadata.kdl")
                ))
            view = MeasuredSidebar(session, local_layout)
            view.ready("Initial sidebar must show the target tab and pane", lambda:
                       all(label in view.display.sidebar() for label in (target, "perf-tab", "perf-pane")))
            session.focus_sidebar(view.client)
            cache = root / "cache" / "tessera" / "contract_version_2" / "session_info"
            if saved_sessions:
                assert cache.is_dir(), cache
                for index in range(saved_sessions):
                    saved = cache / f"f{index:011x}"
                    saved.mkdir()
                    (saved / "session-layout.kdl").write_text("layout { pane; }\n")
            tab_item = next(item for item in session.items(target, "tab") if item["name"] == "perf-tab")
            pane_item = next(item for item in session.items(target, "pane") if item["title"] == "perf-pane")
            baseline_tabs = {item["tab_id"] for item in session.items(target, "tab")}
            timings = {}
            for kind, item, id_key, base in (
                ("tab", tab_item, "tab_id", "perf-tab"),
                ("pane", pane_item, "id", "perf-pane"),
            ):
                view.select(base)
                prompt = f"Rename {kind}: {base}"
                timings[f"{kind}_prompt"] = view.measure(
                    b"r", f"{prompt} did not appear", lambda: prompt in view.display.content())
                updated = f"{kind}-update"
                view.send(b"\x7f" * len(base) + updated.encode())
                view.ready("The replacement name did not finish entering", lambda:
                           updated in view.display.content() and updated not in view.display.sidebar())
                timings[f"rename_{kind}"] = view.measure(
                    b"\r", "The renamed row did not appear", lambda:
                    updated in view.display.sidebar() and prompt not in view.display.content())
                title_key = "name" if kind == "tab" else "title"
                assert any(row[id_key] == item[id_key] and row[title_key] == updated
                           for row in session.items(target, kind))

            view.select(target)
            timings["create_tab"] = view.measure(
                b"c", "New tab did not appear in the sidebar", lambda:
                "Tab #" in view.display.sidebar())
            new_tabs = [item["tab_id"] for item in session.items(target, "tab")
                        if item["tab_id"] not in baseline_tabs]
            assert len(new_tabs) == 1, new_tabs
            return timings
        finally:
            session.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--samples", type=int, default=15)
    parser.add_argument("--peer", action="store_true", help="manage an isolated peer session")
    parser.add_argument("--saved-sessions", type=int, default=0, help="populate the isolated saved layouts cache")
    parser.add_argument("--maximum-peer-ms", type=float, help="bound the peer result p95")
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("sample count must be positive")
    if args.saved_sessions < 0:
        parser.error("saved session count cannot be negative")
    if args.maximum_peer_ms is not None and not (args.peer and args.maximum_peer_ms > 0):
        parser.error("a positive peer latency budget requires --peer")
    binary = args.binary.resolve()
    benchmark_sample(binary, args.peer, args.saved_sessions)
    timings = {}
    for _ in range(args.samples):
        for name, duration in benchmark_sample(binary, args.peer, args.saved_sessions).items():
            timings.setdefault(name, []).append(duration)
    results = {
        key: {
            "median_ms": round(statistics.median(values), 2),
            "p95_ms": round(sorted(values)[math.ceil(len(values) * 0.95) - 1], 2),
            "samples_ms": [round(value, 2) for value in values],
        }
        for key, values in timings.items()
    }
    print(json.dumps(results, indent=2))
    if args.maximum_peer_ms is not None:
        over_budget = [key for key in ("create_tab", "rename_tab", "rename_pane")
                       if results[key]["p95_ms"] > args.maximum_peer_ms]
        if over_budget:
            sys.exit("Peer results exceeded the p95 budget: " + ", ".join(over_budget))


if __name__ == "__main__":
    main()
