#!/usr/bin/env python3
"""Regenerate the offline distribution's Rust notices from the locked crates."""
from collections import defaultdict
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
packages = {}
for manifest, target in [
    ("Shared", "aarch64-apple-darwin"),
    ("Windows", "x86_64-pc-windows-msvc"),
]:
    command = [
        "cargo", "metadata", "--locked", "--format-version", "1",
        "--manifest-path", f"{manifest}/Cargo.toml", "--filter-platform", target,
    ]
    if manifest == "Shared":
        command.extend(["--features", "c-api"])
    data = subprocess.check_output(command, cwd=ROOT)
    for package in json.loads(data)["packages"]:
        if package["source"]:
            packages[package["id"]] = package

groups = defaultdict(list)
texts = defaultdict(list)
for key, package in sorted(packages.items()):
    name, version = package["name"], package["version"]
    license_id = package["license"]
    folder = Path(package["manifest_path"]).parent
    label = f"{name} {version}"
    if "Apache-2.0" in license_id:
        groups["Apache-2.0"].append(label)
    elif license_id == "MPL-2.0":
        groups["MPL-2.0"].append(f"{label}  https://crates.io/crates/{name}/{version}")
    elif license_id in ("MIT", "Unlicense OR MIT", "BSD-2-Clause", "BSD-3-Clause"):
        choices = ["LICENSE-MIT", "LICENSE", "LICENSE.txt", "license"]
        source = next(folder / f for f in choices if (folder / f).is_file())
        texts[source.read_text(encoding="utf-8")].append(label)
    else:
        raise ValueError(f"Check the license of {label} ({license_id})")
    if "Unicode-3.0" in license_id:
        texts[(folder / "LICENSE-UNICODE").read_text(encoding="utf-8")].append(label)
    for path in sorted(folder.glob("NOTICE*")):
        if path.is_file():
            texts[path.read_text(encoding="utf-8")].append(label)

sections = [
    "Third-party Rust packages used for the app and its build",
    "Apache License 2.0  ·  see TinyASR-Apache-2.0.txt\n"
    + "\n".join(groups["Apache-2.0"]),
    "Mozilla Public License 2.0  ·  see Mozilla-MPL-2.0.txt\n"
    "Unmodified source for the packaged components is available at these links.\n"
    + "\n".join(groups["MPL-2.0"]),
]
for text, labels in texts.items():
    sections.append(", ".join(labels) + "\n\n" + text.strip())
content = "\n\n".join(sections)
(ROOT / "Resources/Licenses/Rust-NOTICES.txt").write_text(
    "\n".join(s.rstrip() for s in content.splitlines()) + "\n", encoding="utf-8"
)
