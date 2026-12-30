#!/usr/bin/env python3
"""Write latest.json and SHA256SUMS.txt for the release assets in a directory.

Asset contract (all eight keys are required unless --allow-partial is passed):
  macos-aarch64 / macos-x86_64         -> ZIP fallback
  macos-aarch64-dmg / macos-x86_64-dmg -> preferred macOS disk image
  windows-x86_64 / windows-aarch64     -> NSIS setup.exe
  linux-x86_64 / linux-aarch64         -> Debian .deb package

Usage:
  scripts/release-manifest.py --dir DIR --version 1.2.3 --repo owner/name \
      [--tag v1.2.3] [--notes-file notes.md] [--base-url URL] [--allow-partial]
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import pathlib
import re
import sys

PACKAGE = re.compile(
    r"^SwitchHostsLite-{version}-"
    r"(?P<platform>macos-(?:aarch64|x86_64)|windows-(?:x86_64|aarch64))"
    r"(?P<suffix>-setup|-dmg)?\.(?P<ext>zip|exe|dmg)$"
)
LINUX_DEB = re.compile(
    r"^switchhost-lite_{version}_linux_(?P<deb_arch>amd64|arm64)\.deb$"
)
EXPECTED_KEYS = {
    "macos-aarch64",
    "macos-aarch64-dmg",
    "macos-x86_64",
    "macos-x86_64-dmg",
    "windows-x86_64",
    "windows-aarch64",
    "linux-x86_64",
    "linux-aarch64",
}


def asset_key(
    name: str,
    pattern: re.Pattern[str],
    linux_pattern: re.Pattern[str] | None = None,
) -> str | None:
    if linux_pattern is not None:
        deb = linux_pattern.match(name)
        if deb is not None:
            return {"amd64": "linux-x86_64", "arm64": "linux-aarch64"}[deb["deb_arch"]]
    match = pattern.match(name)
    if match is None:
        return None
    platform = match["platform"]
    suffix, extension = match["suffix"], match["ext"]
    if platform.startswith("macos-"):
        if suffix == "-dmg" or extension == "dmg":
            return f"{platform}-dmg" if extension == "dmg" else None
        return platform if extension == "zip" and suffix is None else None
    return platform if suffix == "-setup" and extension == "exe" else None


def sha256(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dir", required=True, type=pathlib.Path)
    parser.add_argument("--version", required=True)
    parser.add_argument("--repo", required=True, help="GitHub owner/repository")
    parser.add_argument("--tag")
    parser.add_argument("--notes-file", type=pathlib.Path)
    parser.add_argument("--base-url", help="Override download URL, e.g. for a local test server")
    parser.add_argument("--allow-partial", action="store_true", help="Allow fewer than all 8 release keys (for local testing)")
    args = parser.parse_args()

    tag = args.tag or f"v{args.version}"
    base_url = (args.base_url or f"https://github.com/{args.repo}/releases/download/{tag}").rstrip("/")
    notes = args.notes_file.read_text(encoding="utf-8").strip() if args.notes_file else ""
    escaped_version = re.escape(args.version)
    pattern = re.compile(PACKAGE.pattern.format(version=escaped_version))
    linux_pattern = re.compile(LINUX_DEB.pattern.format(version=escaped_version))

    files = sorted(
        p for p in args.dir.iterdir() if p.is_file() and p.name not in ("latest.json", "SHA256SUMS.txt")
    )
    assets: dict[str, dict[str, object]] = {}
    for path in files:
        key = asset_key(path.name, pattern, linux_pattern)
        if key is None:
            continue
        if key in assets:
            print(f"error: duplicate updater asset key {key}: {assets[key]['url']} and {path.name}", file=sys.stderr)
            return 1
        assets[key] = {
            "url": f"{base_url}/{path.name}",
            "sha256": sha256(path),
            "size": path.stat().st_size,
        }
    if not assets:
        print(f"error: no SwitchHostsLite-{args.version}-* or switchhost-lite_{args.version}_* packages in {args.dir}", file=sys.stderr)
        return 1
    if not args.allow_partial:
        missing = EXPECTED_KEYS - assets.keys()
        if missing:
            print(f"error: missing release asset keys: {', '.join(sorted(missing))}", file=sys.stderr)
            return 1
    empty = [path.name for path in files if path.stat().st_size == 0]
    if empty:
        print(f"error: empty release files: {', '.join(empty)}", file=sys.stderr)
        return 1

    manifest = {
        "version": args.version,
        "notes": notes,
        "pub_date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "assets": dict(sorted(assets.items())),
    }
    manifest_path = args.dir / "latest.json"
    manifest_path.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")

    sums = [f"{sha256(p)}  {p.name}" for p in files + [manifest_path]]
    (args.dir / "SHA256SUMS.txt").write_text("\n".join(sums) + "\n", encoding="utf-8")

    for key, asset in manifest["assets"].items():
        print(f"{key}: {asset['url']} ({asset['size']} bytes)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
