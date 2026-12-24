#!/usr/bin/env python3
"""Builds release/next/RHenTai-<version>-<system>-<arch> for the machine it runs on.

    scripts/package.py            build and package
    scripts/package.py --smoke    also start the packaged application once (needs a display)

Only the Python standard library is used. Nothing is signed or published.
"""
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUTPUT = ROOT / "release" / "next"
LEGAL = re.compile(r"^(licen[sc]es?|copying|notice|copyright|unlicense|authors)([._-]|$)", re.I)
SOURCES = [
    "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "LICENSE", "NOTICE", "README.md",
    "core", "desktop", "login", "licenses", "packaging", "scripts", ".github",
]


def run(*command, **options):
    return subprocess.run(command, cwd=ROOT, check=True, **options)


def shipped_packages(metadata):
    """Third-party crates linked into the programs; build- and test-only ones are left out."""
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    seen, queue = set(), list(metadata["workspace_members"])
    while queue:
        current = queue.pop()
        if current in seen:
            continue
        seen.add(current)
        for dependency in nodes[current]["deps"]:
            if any(kind["kind"] is None for kind in dependency["dep_kinds"]):
                queue.append(dependency["pkg"])
    packages = [p for p in metadata["packages"] if p["id"] in seen and p["source"]]
    return sorted(packages, key=lambda p: (p["name"], p["version"]))


def has_text(files, terms):
    """Whether the files contain a license the crate is offered under, not just some notice."""
    marks = [mark for name, mark in [("MIT", "Permission is hereby granted"),
                                     ("Apache-2.0", "Apache License")] if name in terms]
    if not marks:
        return bool(files)
    texts = [part.read_text(encoding="utf-8", errors="replace")
             for file in files for part in ([file] if file.is_file() else file.rglob("*"))
             if part.is_file()]
    return any(mark in text for mark in marks for text in texts)


def write_standard_library(destination):
    """The Rust standard library is linked into every program as well."""
    root = Path(run("rustc", "--print", "sysroot", capture_output=True, text=True).stdout.strip())
    documents = root / "share/doc/rust"
    destination.mkdir()
    shutil.copy2(documents / "COPYRIGHT-library.html", destination)
    shutil.copytree(documents / "licenses", destination / "licenses")


def write_notices(metadata, destination):
    destination.mkdir(parents=True)
    for name in ["LICENSE", "NOTICE"]:
        shutil.copy2(ROOT / name, destination / name)
    texts = ROOT / "licenses"
    inventory = []
    for package in shipped_packages(metadata):
        name, version, terms = package["name"], package["version"], package["license"]
        if not terms:
            raise SystemExit(f"{name} {version} declares no license")
        source = Path(package["manifest_path"]).parent
        folder = destination / f"{name}-{version}"
        folder.mkdir()
        found = [entry for entry in source.iterdir() if LEGAL.match(entry.name)]
        for entry in found:
            copy = shutil.copytree if entry.is_dir() else shutil.copy2
            copy(entry, folder / entry.name)
        if "MPL-2.0" in terms:
            # The MPL asks that recipients can get the covered source.
            shutil.copy2(texts / "MPL-2.0.txt", folder)
            shutil.copytree(source, folder / "source")
        elif not has_text(found, terms) and "MIT" in terms:
            authors = ", ".join(package["authors"]) or f"the {name} contributors"
            text = f"{name} {version}\nCopyright (c) {authors}\n\n" + (texts / "MIT.txt").read_text()
            (folder / "LICENSE-MIT.txt").write_text(text, encoding="utf-8")
        elif not has_text(found, terms) and "Apache-2.0" in terms:
            shutil.copy2(texts / "Apache-2.0.txt", folder)
        elif not found:
            raise SystemExit(f"{name} {version} ({terms}) ships no license text")
        inventory.append({
            "name": name, "version": version, "license": terms,
            "source": f"https://crates.io/crates/{name}/{version}",
        })
    write_standard_library(destination / "rust-standard-library")
    (destination / "inventory.json").write_text(json.dumps(inventory, indent=1) + "\n")
    print(f"Collected notices for {len(inventory)} crates")


def mac_icon(destination):
    with tempfile.TemporaryDirectory(suffix=".iconset") as iconset:
        for size in [16, 32, 128, 256, 512]:
            for scale, suffix in [(1, ""), (2, "@2x")]:
                pixels = str(size * scale)
                target = f"{iconset}/icon_{size}x{size}{suffix}.png"
                run("sips", "-z", pixels, pixels, "desktop/assets/rhentai.png", "--out", target,
                    stdout=subprocess.DEVNULL)
        run("iconutil", "-c", "icns", iconset, "-o", destination)


def assemble(system, version, folder, programs):
    """Lays out the package and returns (program to start, directory for notices)."""
    if system == "darwin":
        contents = folder / "RHenTai.app" / "Contents"
        binaries, resources = contents / "MacOS", contents / "Resources"
        resources.mkdir(parents=True)
        plist = (ROOT / "packaging/Info.plist").read_text().replace("@VERSION@", version)
        (contents / "Info.plist").write_text(plist)
        mac_icon(resources / "rhentai.icns")
        notices = resources / "THIRD-PARTY-NOTICES"
    elif system == "windows":
        binaries, notices = folder, folder / "THIRD-PARTY-NOTICES"
    else:
        binaries = folder / "bin"
        applications = folder / "share/applications"
        icons = folder / "share/icons/hicolor/scalable/apps"
        applications.mkdir(parents=True)
        icons.mkdir(parents=True)
        shutil.copy2(ROOT / "packaging/rhentai.desktop", applications)
        shutil.copy2(ROOT / "desktop/assets/rhentai.svg", icons)
        notices = folder / "share/doc/rhentai/THIRD-PARTY-NOTICES"
    binaries.mkdir(parents=True, exist_ok=True)
    for program in programs:
        shutil.copy2(program, binaries)
    return binaries / programs[0].name, notices


def smoke(program):
    """The packaged program must open its window, create its library, and keep running."""
    with tempfile.TemporaryDirectory() as profile:
        process = subprocess.Popen([program], env={**os.environ, "RHENTAI_DATA_DIR": profile})
        try:
            time.sleep(8)
            if process.poll() is not None:
                raise SystemExit(f"The packaged application stopped with {process.returncode}")
            if not (Path(profile) / "library" / "rhentai.sqlite3").is_file():
                raise SystemExit("The packaged application did not open its library")
        finally:
            process.terminate()
            process.wait(10)
    print("Packaged application started")


def clean(info):
    skip = {"target", "__pycache__", ".DS_Store"}
    if skip & set(Path(info.name).parts):
        return None
    # The builder's account name is nobody's business.
    info.uid = info.gid = 0
    info.uname = info.gname = "root"
    return info


def main():
    # Exactly the published feature set: never the test driver or fixture access.
    # Panic messages contain source paths; keep the builder's home directory out of them.
    cargo_home = os.environ.get("CARGO_HOME", str(Path.home() / ".cargo"))
    flags = [f"--remap-path-prefix={cargo_home}=/cargo", f"--remap-path-prefix={ROOT}=/rhentai"]
    run("cargo", "build", "--release", "--locked", "-p", "rhentai", "-p", "rhentai-login",
        env={**os.environ, "CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags)})
    triple = re.search(r"host: (\S+)", run("rustc", "-vV", capture_output=True, text=True).stdout)
    metadata = json.loads(run(
        "cargo", "metadata", "--locked", "--format-version", "1",
        "--filter-platform", triple.group(1), capture_output=True).stdout)
    version = next(p["version"] for p in metadata["packages"] if p["name"] == "rhentai")
    system = platform.system().lower()
    suffix = ".exe" if system == "windows" else ""
    target = Path(metadata["target_directory"]) / "release"
    programs = [target / f"rhentai{suffix}", target / f"rhentai-login{suffix}"]

    OUTPUT.mkdir(parents=True, exist_ok=True)
    label = {"darwin": "macos"}.get(system, system)
    name = f"RHenTai-{version}-{label}-{platform.machine().lower()}"
    folder = OUTPUT / name
    shutil.rmtree(folder, ignore_errors=True)
    program, notices = assemble(system, version, folder, programs)
    write_notices(metadata, notices)
    if "--smoke" in sys.argv:
        smoke(program)

    if system == "darwin":
        # ditto keeps the permissions and links an application bundle needs.
        archive = f"{folder}.zip"
        run("ditto", "-c", "-k", "--keepParent", folder / "RHenTai.app", archive)
    elif system == "windows":
        archive = f"{folder}.zip"
        # Some crates carry file dates older than the ZIP format can express.
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, strict_timestamps=False) as bundle:
            for entry in sorted(folder.rglob("*")):
                bundle.write(entry, entry.relative_to(OUTPUT))
    else:
        archive = f"{folder}.tar.gz"
        with tarfile.open(archive, "w:gz") as bundle:
            bundle.add(folder, name, filter=clean)
    source = OUTPUT / f"RHenTai-{version}-source.tar.gz"
    with tarfile.open(source, "w:gz") as bundle:
        for entry in SOURCES:
            bundle.add(ROOT / entry, f"RHenTai-{version}/{entry}", filter=clean)
    print(f"Packages:\n  {archive}\n  {source}")


if __name__ == "__main__":
    main()
