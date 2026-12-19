#!/usr/bin/env python3
"""Deterministic smoke tests for release scripts; no macOS/Windows toolchain needed."""

import hashlib
import importlib.util
import json
import os
import pathlib
import re
import struct
import subprocess
import sys
import tempfile
import unittest

try:
    import tomllib
except ModuleNotFoundError:  # Python < 3.11 (e.g. macOS Xcode CLT python3)
    tomllib = None

ROOT = pathlib.Path(__file__).resolve().parent.parent
SCRIPTS = ROOT / "scripts"


def load_manifest():
    spec = importlib.util.spec_from_file_location("release_manifest", SCRIPTS / "release-manifest.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def make_pe(machine: int) -> bytearray:
    pe = bytearray(256)
    pe[:2] = b"MZ"
    struct.pack_into("<I", pe, 0x3C, 64)
    pe[64:68] = b"PE\0\0"
    struct.pack_into("<H", pe, 68, machine)
    return pe


class PackagingTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.directory = pathlib.Path(self.temporary.name)
        self.manifest = load_manifest()

    def tearDown(self):
        self.temporary.cleanup()

    def run_manifest(self, version="1.2.3-beta.1", extra=()):
        return subprocess.run(
            [
                sys.executable,
                str(SCRIPTS / "release-manifest.py"),
                "--dir",
                str(self.directory),
                "--version",
                version,
                "--repo",
                "example/switchhostslite",
                *extra,
            ],
            text=True,
            capture_output=True,
        )

    def packages(self, version="1.2.3-beta.1"):
        suffixes = [
            "macos-aarch64.zip",
            "macos-aarch64.dmg",
            "macos-x86_64.zip",
            "macos-x86_64.dmg",
            "windows-x86_64-setup.exe",
            "windows-aarch64-setup.exe",
        ]
        for suffix in suffixes:
            (self.directory / f"SwitchHostsLite-{version}-{suffix}").write_bytes(b"package\x00" + suffix.encode())

    def test_manifest_keys_urls_sizes_and_checksums(self):
        self.packages()
        (self.directory / "README.txt").write_text("not an updater package", encoding="utf-8")
        result = self.run_manifest()
        self.assertEqual(result.returncode, 0, result.stderr)
        manifest = json.loads((self.directory / "latest.json").read_text())
        self.assertEqual(set(manifest["assets"]), self.manifest.EXPECTED_KEYS)
        sums = dict(line.split("  ", 1)[::-1] for line in (self.directory / "SHA256SUMS.txt").read_text().splitlines())
        self.assertIn("latest.json", sums)
        self.assertIn("README.txt", sums)
        for asset in manifest["assets"].values():
            name = asset["url"].rsplit("/", 1)[1]
            data = (self.directory / name).read_bytes()
            self.assertEqual(asset["size"], len(data))
            self.assertEqual(asset["sha256"], hashlib.sha256(data).hexdigest())
            self.assertEqual(asset["sha256"], sums[name])
            self.assertTrue(
                asset["url"].startswith("https://github.com/example/switchhostslite/releases/download/v1.2.3-beta.1/")
            )
        self.assertEqual(sums["latest.json"], hashlib.sha256((self.directory / "latest.json").read_bytes()).hexdigest())

    def test_manifest_rejects_missing_duplicate_mismatched_and_empty_assets(self):
        self.assertNotEqual(self.run_manifest().returncode, 0)

        # Partial assets fail by default but succeed with --allow-partial.
        (self.directory / "SwitchHostsLite-1.2.3-beta.1-macos-aarch64.dmg").write_bytes(b"dmg")
        partial_fail = self.run_manifest()
        self.assertNotEqual(partial_fail.returncode, 0)
        self.assertIn("missing release asset keys", partial_fail.stderr)
        partial_ok = self.run_manifest(extra=("--allow-partial",))
        self.assertEqual(partial_ok.returncode, 0, partial_ok.stderr)
        (self.directory / "SwitchHostsLite-1.2.3-beta.1-macos-aarch64.dmg").unlink()

        # Mismatched platform/extension combination is ignored (so missing keys fails).
        self.packages()
        (self.directory / "SwitchHostsLite-1.2.3-beta.1-macos-aarch64-dmg.dmg").write_bytes(b"duplicate")
        result = self.run_manifest()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("duplicate", result.stderr)
        (self.directory / "SwitchHostsLite-1.2.3-beta.1-macos-aarch64-dmg.dmg").unlink()

        (self.directory / "SwitchHostsLite-1.2.3-beta.1-macos-aarch64.zip").write_bytes(b"")
        empty_result = self.run_manifest()
        self.assertNotEqual(empty_result.returncode, 0)
        self.assertIn("empty", empty_result.stderr)

    def test_windows_staging_infers_pe_architecture_and_calls_nsis(self):
        fake_bin = self.directory / "bin"
        fake_bin.mkdir()
        pe = make_pe(0xAA64)
        executable = self.directory / "switch-hosts-lite.exe"
        executable.write_bytes(pe)
        makensis = fake_bin / "makensis"
        args_log = self.directory / "makensis-args.json"
        makensis.write_text(
            "#!/usr/bin/env python3\n"
            "import json, pathlib, sys\n"
            f"pathlib.Path({str(args_log)!r}).write_text(json.dumps(sys.argv[1:]))\n"
            "out = next(arg.split('=', 1)[1] for arg in sys.argv if arg.lstrip('/-').startswith('DOUT_FILE='))\n"
            "pathlib.Path(out).write_bytes(b'MZ installer')\n"
        )
        makensis.chmod(0o755)
        environment = dict(os.environ, PATH=f"{fake_bin}{os.pathsep}{os.environ['PATH']}")
        result = subprocess.run(
            [
                "bash",
                str(SCRIPTS / "bundle-windows.sh"),
                "--bin",
                str(executable),
                "--out",
                str(self.directory / "stage"),
                "--setup-out",
                str(self.directory / "out"),
                "--require-installer",
            ],
            env=environment,
            text=True,
            capture_output=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        nsis_args = json.loads(args_log.read_text())
        self.assertIn("UTF8", nsis_args)
        idx = nsis_args.index("UTF8")
        self.assertGreater(idx, 0)
        self.assertEqual(nsis_args[idx - 1].lstrip("/-"), "INPUTCHARSET")
        self.assertEqual((self.directory / "stage/SwitchHostsLite/switch-hosts-lite.exe").read_bytes(), bytes(pe))
        self.assertTrue((self.directory / "stage/SwitchHostsLite/LICENSE.txt").is_file())
        cargo_text = (ROOT / "Cargo.toml").read_text()
        if tomllib is not None:
            manifest = tomllib.loads(cargo_text)
            package_version = manifest.get("package", manifest.get("workspace", {}).get("package", {}))["version"]
        else:
            match = re.search(r'^version\s*=\s*"([^"]+)"', cargo_text, re.MULTILINE)
            self.assertIsNotNone(match)
            package_version = match.group(1)
        self.assertTrue(
            (self.directory / f"out/SwitchHostsLite-{package_version}-windows-aarch64-setup.exe").is_file()
        )

        # Target mismatch is rejected.
        mismatch = subprocess.run(
            [
                "bash",
                str(SCRIPTS / "bundle-windows.sh"),
                "--bin",
                str(executable),
                "--target",
                "x86_64-pc-windows-msvc",
                "--out",
                str(self.directory / "stage"),
                "--setup-out",
                str(self.directory / "out"),
            ],
            env=environment,
            text=True,
            capture_output=True,
        )
        self.assertNotEqual(mismatch.returncode, 0)
        self.assertIn("does not match", mismatch.stderr)

        makensis.unlink()
        result = subprocess.run(
            [
                "bash",
                str(SCRIPTS / "bundle-windows.sh"),
                "--bin",
                str(executable),
                "--out",
                str(self.directory / "stage"),
                "--setup-out",
                str(self.directory / "out"),
                "--require-installer",
            ],
            env=environment,
            text=True,
            capture_output=True,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("makensis", result.stderr)

    def test_macos_bundle_version_is_three_numeric_segments(self):
        fake_bin = self.directory / "bin"
        fake_bin.mkdir()
        cargo = fake_bin / "cargo"
        cargo.write_text(
            "#!/usr/bin/env python3\n"
            "import json\n"
            'print(json.dumps({"packages": [{"name": "switch-hosts-lite", "version": "9.8.7-beta.1+build.5"}]}))\n'
        )
        cargo.chmod(0o755)
        environment = dict(os.environ, PATH=f"{fake_bin}{os.pathsep}{os.environ['PATH']}")
        result = subprocess.run(
            ["bash", str(SCRIPTS / "bundle-macos.sh"), "--bundle-version"],
            env=environment,
            text=True,
            capture_output=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "9.8.7")

    def test_release_workflow_gates_and_windows_targets(self):
        workflow = (ROOT / ".github" / "workflows" / "release.yml").read_text()
        self.assertIn("needs: [prepare, quality-macos]", workflow)
        self.assertIn("needs: [prepare, quality-windows]", workflow)
        self.assertIn("needs: [prepare, build-macos, build-windows]", workflow)

        build_job = workflow.split("\n  release:", 1)[0]
        build_step = 'run: cargo build --release --locked --target "${{ matrix.target }}"'
        package_step = "- name: Package Windows"
        self.assertIn(build_step, build_job)
        self.assertLess(build_job.index(build_step), build_job.index(package_step))
        self.assertIn('target/${{ matrix.target }}/release/switch-hosts-lite.exe', build_job)
        arm = re.search(
            r"- key: windows-aarch64\n\s+os: ([^\n]+)\n\s+target: ([^\n]+)",
            build_job,
        )
        self.assertIsNotNone(arm)
        self.assertEqual(arm.group(1).strip(), "windows-latest")
        self.assertEqual(arm.group(2).strip(), "aarch64-pc-windows-msvc")

    def test_version_comes_from_cargo_and_failures_propagate(self):
        fake_bin = self.directory / "bin"
        fake_bin.mkdir()
        cargo = fake_bin / "cargo"
        scripts = ["bundle-macos.sh", "package-macos.sh", "bundle-windows.sh"]
        cargo.write_text(
            '#!/usr/bin/env python3\nprint(\'{"packages":[{"name":"switch-hosts-lite","version":"9.8.7-beta.1"}]}\')\n'
        )
        cargo.chmod(0o755)
        environment = dict(os.environ, PATH=f"{fake_bin}{os.pathsep}{os.environ['PATH']}")
        for script in scripts:
            result = subprocess.run(
                ["bash", str(SCRIPTS / script), "--version"], env=environment, text=True, capture_output=True
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), "9.8.7-beta.1")
        cargo.write_text("#!/usr/bin/env python3\nraise SystemExit(42)\n")
        for script in scripts:
            result = subprocess.run(["bash", str(SCRIPTS / script), "--version"], env=environment, capture_output=True)
            self.assertNotEqual(result.returncode, 0, script)
        cargo.write_text('#!/usr/bin/env python3\nprint(\'{"packages":[]}\')\n')
        for script in scripts:
            result = subprocess.run(["bash", str(SCRIPTS / script), "--version"], env=environment, capture_output=True)
            self.assertNotEqual(result.returncode, 0, script)


if __name__ == "__main__":
    unittest.main()
