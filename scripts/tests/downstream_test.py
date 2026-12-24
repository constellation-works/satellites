"""Tests of scripts/downstream.py on a small program that uses cw-base."""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "downstream.py"

MANIFEST = """\
[package]
name = "program"
version = "0.1.0"
edition = "2024"

[dependencies]
{dependency}
"""

WORKS = """\
#[test]
fn uses_the_crate() {
    assert!(cw_base::Kind::Usage != cw_base::Kind::Io);
}
"""


def git(checkout, *arguments):
    return subprocess.run(
        [
            "git",
            "-c",
            "user.name=downstream",
            "-c",
            "user.email=downstream@example.invalid",
            *arguments,
        ],
        cwd=checkout,
        env={**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"},
        capture_output=True,
        text=True,
        check=True,
    ).stdout


class DownstreamTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.checkout = Path(temporary.name).resolve() / "program"

    def program(self, dependency, source):
        (self.checkout / "src").mkdir(parents=True)
        (self.checkout / "Cargo.toml").write_text(MANIFEST.format(dependency=dependency))
        (self.checkout / "src" / "lib.rs").write_text(source)
        git(self.checkout, "init", "--quiet", ".")
        git(self.checkout, "add", "--all")
        git(self.checkout, "commit", "--quiet", "--message", "program")

    def state(self):
        files = {
            path.relative_to(self.checkout): path.read_bytes()
            for path in self.checkout.rglob("*")
            if path.is_file() and ".git" not in path.parts
        }
        return (
            git(self.checkout, "rev-parse", "HEAD"),
            git(self.checkout, "status", "--porcelain", "--ignored"),
            files,
        )

    def run_script(self, *command):
        return subprocess.run(
            [
                sys.executable,
                "-I",
                "-B",
                SCRIPT,
                "--target-dir",
                ROOT / "target" / "downstream-test",
                self.checkout,
                *command,
            ],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_moves_an_old_pin_runs_the_tests_and_leaves_the_checkout_alone(self):
        self.program('cw-base = "=0.1.0"', WORKS)
        # Uncommitted work is neither tested nor touched.
        (self.checkout / "src" / "lib.rs").write_text("not Rust")
        before = self.state()
        done = self.run_script()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertRegex(done.stdout, r"cw-base: =0\.1\.0 -> \d+\.\d+\.\d+")
        self.assertIn("uses_the_crate ... ok", done.stdout)
        self.assertNotIn("was not used in the crate graph", done.stderr)
        self.assertEqual(self.state(), before)

    def test_a_program_the_crates_break_fails_with_the_status_of_its_tests(self):
        self.program('cw-base = { version = "0.1" }', "use cw_base::NoSuchItem;\n")
        done = self.run_script()
        self.assertNotIn(done.returncode, (0, 2), done.stderr)
        self.assertIn("NoSuchItem", done.stderr)

    def test_runs_another_command_in_the_copy_with_a_settled_lock_file(self):
        self.program('cw-base = "0.1"', WORKS)
        done = self.run_script("cargo", "metadata", "--locked", "--format-version", "1")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn(str(ROOT / "crates" / "cw-base"), done.stdout)

    def test_a_program_without_the_crates_cannot_be_prepared(self):
        self.program("", "")
        done = self.run_script()
        self.assertEqual(done.returncode, 2)
        self.assertIn("names none of these crates", done.stderr)


if __name__ == "__main__":
    unittest.main()
