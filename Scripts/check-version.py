"""Check release identifiers across the Apple and Windows packages (Python 3.11+)."""

import plistlib
import re
import tomllib
from pathlib import Path

root = Path(__file__).resolve().parent.parent


def require(condition, file):
    if not condition:
        raise SystemExit(f"Inconsistent release version in {file}")


def read(file):
    return (root / file).read_text(encoding="utf-8")


def check():
    plist = "Resources/Info.plist"
    info = plistlib.loads((root / plist).read_bytes())
    short = info["CFBundleShortVersionString"]
    preview = info.get("DickTatorPreview")
    require(preview is None or type(preview) is int and preview > 0, plist)
    require(re.fullmatch(r"[0-9]+\.[0-9]+(?:\.[0-9]+)?", short), plist)
    require(int(info["CFBundleVersion"]) > 0, plist)
    base = short if short.count(".") == 2 else short + ".0"
    version = f"{base}-preview.{preview}" if preview else base
    numeric = f"{base}.{preview or 0}"
    require(all(int(n) <= 65535 for n in numeric.split(".")), plist)

    for directory in ["Shared", "Windows"]:
        manifest = f"{directory}/Cargo.toml"
        require(tomllib.loads(read(manifest))["package"]["version"] == version, manifest)
        lock = f"{directory}/Cargo.lock"
        packages = tomllib.loads(read(lock))["package"]
        names = ["dicktator-core"] + (["dicktator-windows"] if directory == "Windows" else [])
        for name in names:
            require([p["version"] for p in packages if p["name"] == name] == [version], lock)

    manifest = "Windows/app.manifest"
    require(f'assemblyIdentity name="DickTator" version="{numeric}"' in read(manifest), manifest)
    rc = "Windows/app.rc"
    lines = [line.strip() for line in read(rc).splitlines()]
    for key in ["FileVersion", "ProductVersion"]:
        require(f"{key.upper()} {numeric.replace('.', ',')}" in lines, rc)
        require(f'VALUE "{key}", "{version}"' in lines, rc)
    require(("FILEFLAGS VS_FF_PRERELEASE" in lines) == bool(preview), rc)
    for file in ["Resources/Licenses/NOTICE.txt", "Windows/README.txt"]:
        require(read(file).splitlines()[0].endswith(" " + version), file)
    if preview:
        # Keep stable Mac links intact while checking the Studio downloads.
        for file in ["README.md", "README.en.md"]:
            guide = read(file)
            tags = re.findall(r"/DickTator/releases/tag/v([^)\s/#?]+)", guide)
            require({tag for tag in tags if "-preview." in tag} == {version}, file)
    print(f"DickTator {version} · macOS build {info['CFBundleVersion']} · Windows {numeric}")


if __name__ == "__main__":
    check()
