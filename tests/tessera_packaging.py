#!/usr/bin/env python3
"""Check release identities and stage a Linux package without publishing.

Run after building: python3 tests/tessera_packaging.py target/debug/tessera
Uses Python 3.11+ and dpkg-deb when available; never installs the package.
"""
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import xml.etree.ElementTree as ET


def guide_files(repo):
    """Find the files reachable through the user guide's relative links."""
    pending = [Path("docs/guide/README.md")]
    visited = set()
    while pending:
        path = pending.pop()
        if path in visited:
            continue
        visited.add(path)
        for link in re.findall(r"\]\(([^)#]+\.md)(?:#[^)]*)?\)", (repo / path).read_text()):
            if "://" not in link:
                pending.append((repo / path.parent / link).resolve().relative_to(repo))
    return visited


def main():
    repo = Path(__file__).resolve().parents[1]
    binary = Path(sys.argv[1] if len(sys.argv) > 1 else repo / "target/debug/tessera").resolve()
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked", "--offline"], cwd=repo))
    package = next(p for p in metadata["packages"] if p["name"] == "tessera")
    guide = guide_files(repo)
    cargo_files = subprocess.check_output(
        ["cargo", "package", "--list", "--allow-dirty", "--locked", "--offline", "-p", "tessera"],
        cwd=repo, text=True)
    missing_guide_files = guide - {Path(path) for path in cargo_files.splitlines()}
    assert not missing_guide_files, ("Cargo package is missing guide files", missing_guide_files)
    targets = {t["name"] for t in package["targets"] if "bin" in t["kind"]}
    assert targets == {"tessera"}, targets
    manifest = tomllib.loads((repo / "Cargo.toml").read_text())
    assert manifest["package"]["default-run"] == "tessera"
    installer = ET.parse(repo / "wix/main.wxs").getroot()
    ns = {"w": "http://wixtoolset.org/schemas/v4/wxs"}
    wix_package = installer.find("w:Package", ns)
    assert wix_package.get("Name") == "Tessera"
    # Retain MSI upgrade identity so an upgrade can uninstall old launcher components.
    assert wix_package.get("UpgradeCode") == "E26CE643-2945-55C5-9324-B1444AAB95CF"
    assert wix_package.find("w:MajorUpgrade", ns) is not None
    notices = {"LICENSE.md", "THIRD_PARTY_LICENSES.md"}
    assert {file.get("Source") for file in installer.findall(".//w:File", ns)} == {
        r"target\release\tessera.exe", *notices
    }
    release = (repo / ".github/workflows/release.yml").read_text()
    for archive_command in ("tar cvzf", "Compress-Archive"):
        command = next(line for line in release.splitlines() if archive_command in line and "tessera" in line)
        assert all(notice in command for notice in notices), command
    assert not installer.findall(".//w:Shortcut", ns)
    license_file, skip_lines = package["metadata"]["deb"]["license-file"]
    # cargo-deb applies this skip count before writing the license section.
    packaged_license = b"".join((repo / license_file).read_bytes().splitlines(keepends=True)[int(skip_lines):])
    assert b"Copyright (c) 2020 Zellij contributors" in packaged_license, "Debian license metadata drops upstream copyright"
    with tempfile.TemporaryDirectory(prefix="tessera-packaging-") as scratch:
        root = Path(scratch)
        stage = root / "deb"
        for asset in package["metadata"]["deb"]["assets"]:
            assert len(asset) == 3, ("Debian asset must have source, destination and mode", asset)
            source, destination, mode = asset
            relative = Path(destination)
            assert not relative.is_absolute() and ".." not in relative.parts
            source = binary if source == "target/release/tessera" else repo / source
            assert source.is_file(), source
            output = stage / relative
            output.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, output)
            output.chmod(int(mode, 8))
        debian = stage / "DEBIAN"
        debian.mkdir()
        (debian / "control").write_text(
            f"Package: tessera\nVersion: {package['version']}\nArchitecture: {subprocess.check_output(['dpkg', '--print-architecture'], text=True).strip()}\n"
            "Maintainer: Tessera contributors\nDescription: Local Tessera packaging smoke test\n")
        (stage / "usr/share/doc/tessera/copyright").write_bytes(packaged_license)
        if shutil.which("dpkg-deb"):
            deb = root / "tessera-smoke.deb"
            subprocess.run(["dpkg-deb", "--root-owner-group", "--build", str(stage), str(deb)], check=True, capture_output=True)
            listing = subprocess.check_output(["dpkg-deb", "--contents", str(deb)], text=True)
            assert "./usr/bin/tessera" in listing and "./usr/share/doc/tessera/MIGRATION.md" in listing
            unpacked = root / "unpacked"
            subprocess.run(["dpkg-deb", "--extract", str(deb), str(unpacked)], check=True)
            assert [path.name for path in (unpacked / "usr/bin").iterdir()] == ["tessera"]
            assert {path.name for path in (unpacked / "usr/share").iterdir()} == {"doc"}
            assert (unpacked / "usr/share/doc/tessera/copyright").read_bytes() == (repo / "LICENSE.md").read_bytes()
            for path in sorted(guide):
                assert (unpacked / "usr/share/doc/tessera" / path).is_file(), path
            assert (unpacked / "usr/bin/tessera").stat().st_mode & 0o111
        else:
            raise RuntimeError("dpkg-deb is required to verify the Linux package round trip")
    print("PASS: CLI executable and Windows installer manifest, Debian package round trip, licensing")


if __name__ == "__main__":
    main()
