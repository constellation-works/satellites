"""Regression tests for the Makefile `fresh-project-test` recipe."""

import io
import os
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FRESH_PROJECT = ROOT / "scripts" / "tests" / "fresh_project.py"
MAKEFILE = ROOT / "Makefile"

STUB_CARGO = """\
#!/bin/sh
set -eu
if [ -n "${STUB_ARGS_FILE:-}" ]; then
    printf '%s\\n' "$@" > "$STUB_ARGS_FILE"
fi
if [ -n "${STUB_EXIT_CODE:-}" ]; then
    exit "$STUB_EXIT_CODE"
fi
target_dir=""
while [ "$#" -gt 0 ]; do
    if [ "$1" = "--target-dir" ]; then
        shift
        target_dir="$1"
    fi
    shift
done
test -n "$target_dir"
mkdir -p "$target_dir/package"
cp "$STUB_CRATE" "$target_dir/package/"
"""


def write_crate_archive(path, name, version):
    """Write a minimal valid `.crate` tarball with no examples."""
    stem = f"{name}-{version}"
    manifest = (
        f'[package]\nname = "{name}"\nversion = "{version}"\nedition = "2024"\n'
    ).encode("utf-8")
    source = b""
    path.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(path, "w:gz") as archive:
        for rel_name, payload in (
            (f"{stem}/Cargo.toml", manifest),
            (f"{stem}/src/lib.rs", source),
        ):
            info = tarfile.TarInfo(rel_name)
            info.size = len(payload)
            archive.addfile(info, io.BytesIO(payload))


class FreshProjectTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.workspace = self.root / "workspace"
        (self.workspace / "scripts" / "tests").mkdir(parents=True)
        (self.workspace / "crates" / "demo").mkdir(parents=True)
        (self.workspace / "crates" / "demo" / "Cargo.toml").write_text(
            '[package]\nname = "demo"\nversion = "0.2.0"\nedition = "2024"\n',
            encoding="utf-8",
        )
        shutil.copy2(MAKEFILE, self.workspace / "Makefile")
        shutil.copy2(FRESH_PROJECT, self.workspace / "scripts" / "tests" / "fresh_project.py")

        self.stub = self.root / "stub-cargo"
        self.stub.write_text(STUB_CARGO, encoding="utf-8")
        self.stub.chmod(self.stub.stat().st_mode | stat.S_IXUSR)

        self.crates = self.root / "crates"
        self.args_file = self.root / "cargo-args.txt"

    def run_make(self, crate_path, extra_env=None):
        env = {**os.environ, "STUB_CRATE": str(crate_path), "STUB_ARGS_FILE": str(self.args_file)}
        if extra_env:
            env.update(extra_env)
        return subprocess.run(
            ["make", "-C", str(self.workspace), "fresh-project-test", f"CARGO={self.stub}"],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )

    def test_fresh_project_script_rejects_duplicate_versions(self):
        package_dir = self.root / "dup"
        write_crate_archive(package_dir / "demo-0.1.0.crate", "demo", "0.1.0")
        write_crate_archive(package_dir / "demo-0.2.0.crate", "demo", "0.2.0")
        done = subprocess.run(
            [sys.executable, "-I", "-B", str(FRESH_PROJECT), str(package_dir)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("two versions of demo", done.stderr)

    def test_succeeds_with_stale_archive_in_target_packages(self):
        stale = self.workspace / "target" / "packages" / "package" / "demo-0.1.0.crate"
        write_crate_archive(stale, "demo", "0.1.0")
        stale_bytes = stale.read_bytes()

        for version in ("0.2.0", "0.3.0"):
            new_crate = self.crates / f"demo-{version}.crate"
            write_crate_archive(new_crate, "demo", version)
            done = self.run_make(new_crate)
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertIn("fresh project: 0 examples of 1 packed crates compile", done.stdout)

            args = self.args_file.read_text(encoding="utf-8").splitlines()
            self.assertEqual(
                args[:5],
                ["package", "--workspace", "--locked", "--no-verify", "--allow-dirty"],
            )
            self.assertEqual(args[5], "--target-dir")
            self.assertTrue(args[6].startswith("target/packages/run."))
            self.assertEqual(list((self.workspace / "target" / "packages").glob("run.*")), [])

        self.assertEqual(stale.read_bytes(), stale_bytes)
        self.assertFalse((stale.parent / "demo-0.2.0.crate").exists())
        self.assertFalse((stale.parent / "demo-0.3.0.crate").exists())

    def test_cleans_up_run_directory_when_cargo_fails(self):
        new_crate = self.crates / "demo-0.2.0.crate"
        write_crate_archive(new_crate, "demo", "0.2.0")
        done = self.run_make(new_crate, extra_env={"STUB_EXIT_CODE": "42"})
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(list((self.workspace / "target" / "packages").glob("run.*")), [])


if __name__ == "__main__":
    unittest.main()
