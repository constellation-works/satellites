"""Regression tests for the `fresh-project-test` recipe and script CLI."""

import io
import os
import shutil
import signal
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

STUB_PROJECT_CARGO = """\
#!/bin/sh
set -eu
case "$1:${3:-}" in
    add:--path) step=add-path ;;
    add:*) step=add-registry ;;
    check:*) step=check ;;
    *) exit 99 ;;
esac
printf '%s\\n' "$step" >> "$STUB_LOG"
if [ "$step" = "$STUB_FAIL_STEP" ]; then
    if [ -n "$STUB_DIAGNOSTIC" ]; then
        printf '%s\\n' "$STUB_DIAGNOSTIC" >&2
    fi
    if [ "$STUB_TERMINATE" = 1 ]; then
        kill -TERM "$$"
    fi
    exit 42
fi
"""


def write_crate_archive(path, name, version, *, readme=None):
    """Write a minimal `.crate` tarball, with one example when given a README."""
    stem = f"{name}-{version}"
    manifest = (
        f'[package]\nname = "{name}"\nversion = "{version}"\nedition = "2024"\n'
    ).encode("utf-8")
    files = {"Cargo.toml": manifest, "src/lib.rs": b""}
    if readme is not None:
        files["README.md"] = readme.encode("utf-8")
        files["examples/demo.rs"] = b"fn main() {}\n"
    path.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(path, "w:gz") as archive:
        for rel_name, payload in files.items():
            info = tarfile.TarInfo(f"{stem}/{rel_name}")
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

    def run_project(self, *, failure="", diagnostic="", terminate=False):
        with tempfile.TemporaryDirectory(dir=self.root) as scratch:
            project_root = Path(scratch)
            stub = project_root / "cargo"
            stub.write_text(STUB_PROJECT_CARGO, encoding="utf-8")
            stub.chmod(stub.stat().st_mode | stat.S_IXUSR)
            log = project_root / "cargo.log"
            log.touch()
            write_crate_archive(
                project_root / "demo-0.1.0.crate", "demo", "0.1.0",
                readme="cargo add demo registry-dependency\ncargo add later-dependency\n",
            )
            done = subprocess.run(
                [sys.executable, "-I", "-B", str(FRESH_PROJECT), str(project_root)],
                cwd=project_root,
                env={
                    "HOME": str(project_root),
                    "TMPDIR": str(project_root),
                    "PATH": str(project_root),
                    "STUB_LOG": str(log),
                    "STUB_FAIL_STEP": failure,
                    "STUB_DIAGNOSTIC": diagnostic,
                    "STUB_TERMINATE": "1" if terminate else "0",
                },
                capture_output=True,
                text=True,
                check=False,
            )
            return done, log.read_text(encoding="utf-8").splitlines()

    def test_script_rejects_silent_cargo_failures(self):
        steps = ["add-path", "add-registry", "add-registry", "check"]
        for failure, command, attempted in (
            ("add-path", "cargo add --quiet --path", steps[:1]),
            ("add-registry", "cargo add --quiet registry-dependency", steps[:2]),
            ("check", "cargo check --quiet --examples", steps),
        ):
            with self.subTest(failure=failure):
                done, calls = self.run_project(failure=failure)
                self.assertNotEqual(done.returncode, 0, done.stdout)
                self.assertEqual(done.stdout, "")
                self.assertIn(f"demo: {command}", done.stderr)
                self.assertIn("exit status 42", done.stderr)
                self.assertEqual(calls, attempted)

    def test_script_preserves_cargo_diagnostics(self):
        done, _calls = self.run_project(failure="check", diagnostic="example failed to compile")
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(done.stdout, "")
        self.assertIn("demo: cargo check --quiet --examples", done.stderr)
        self.assertIn("exit status 42", done.stderr)
        self.assertIn("example failed to compile", done.stderr)

    def test_script_reports_cargo_signal(self):
        done, _calls = self.run_project(failure="check", terminate=True)
        self.assertNotEqual(done.returncode, 0, done.stdout)
        self.assertEqual(done.stdout, "")
        self.assertIn("demo: cargo check --quiet --examples", done.stderr)
        self.assertIn(f"signal {signal.SIGTERM.value}", done.stderr)

    def test_script_reports_success_after_cargo_check(self):
        done, calls = self.run_project()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stderr, "")
        self.assertEqual(done.stdout, "fresh project: 1 examples of 1 packed crates compile\n")
        self.assertEqual(calls, ["add-path", "add-registry", "add-registry", "check"])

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
