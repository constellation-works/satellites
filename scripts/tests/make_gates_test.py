#!/usr/bin/env python3
"""Exercise Make gate command boundaries in isolated temporary checkouts."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class MakeGatesTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="make-gates-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        shutil.copy(ROOT / "Makefile", self.root)
        (self.root / "crates/demo").mkdir(parents=True)
        (self.root / "crates/demo/Cargo.toml").touch()
        (self.root / "deny.toml").write_text("[advisories]\n")
        self.cargo = self.root / "cargo-stub"
        self.cargo.write_text('''#!/usr/bin/env python3
import os, sys
from pathlib import Path
args = sys.argv[1:]
if args == ["deny", "--version"]:
    sys.exit(int(os.environ.get("MISSING", "0")))
if args[:2] == ["nextest", "--version"]:
    sys.exit(1)
if args and args[0] == "deny":
    Path("args").write_text(repr(args))
    if "--locked" not in args:
        Path("Cargo.lock").write_text("rewritten")
        sys.exit(3)
    sys.exit(9 if os.environ.get("STALE") else int(os.environ.get("DENY_STATUS", "0")))
if args and args[0] == "fmt":
    if os.environ.get("FIRST"):
        print("unstable features are only available in nightly", file=sys.stderr, flush=True)
        with open("ready", "w") as pipe: pipe.write("x")
        with open("release") as pipe: pipe.read(1)
    sys.exit(int(os.environ.get("FMT_STATUS", "0")))
if "--list" in args:
    if os.environ.get("SELECTED"): print("test_ancestor_example: test")
    sys.exit(0)
if args and args[0] == "test":
    with open("runs", "a") as out: out.write(repr(args) + "\\n")
''')
        self.cargo.chmod(0o755)
        self.env = os.environ.copy()
        self.env.update(CARGO=str(self.cargo), CARGO_HOME=str(self.root / "home"), CI="")

    def run_make(self, target, **env):
        return subprocess.run(["make", "--no-print-directory", target], cwd=self.root,
                              env={**self.env, **env}, capture_output=True, text=True)

    def test_deny_and_standards(self):
        self.assertNotEqual(self.run_make("deny", MISSING="1").returncode, 0)
        self.assertNotEqual(self.run_make("standards-check").returncode, 0)
        lock = self.root / "Cargo.lock"
        lock.write_text("stale")
        for readonly in (False, True):
            db = self.root / "home/advisory-dbs"
            db.parent.mkdir(parents=True, exist_ok=True)
            if db.is_dir():
                db.rmdir()
            elif db.exists():
                db.unlink()
            if readonly:
                db.write_text("unusable database directory")
            else:
                db.mkdir()
            for status in ("0", "7"):
                done = self.run_make("deny", DENY_STATUS=status)
                self.assertEqual(done.returncode == 0, status == "0", done.stderr)
                args = (self.root / "args").read_text()
                self.assertIn("'--locked'", args)
                self.assertEqual("'--config'" in args, readonly)
                self.assertEqual(lock.read_text(), "stale")
            self.assertNotEqual(self.run_make("deny", STALE="1").returncode, 0)
            self.assertEqual(lock.read_text(), "stale")

    def test_broker_fallback(self):
        scripts = self.root / "scripts/tests"
        scripts.mkdir(parents=True)
        (scripts / "cleanup-branches.sh").write_text("#!/bin/sh\nexit 0\n")
        (scripts / "cleanup-branches.sh").chmod(0o755)
        (scripts / "fresh_project_test.py").write_text("pass\n")
        if os.uname().sysname not in ("Linux", "Darwin"):
            self.skipTest("broker lane is platform-specific")
        self.assertNotEqual(self.run_make("test").returncode, 0)
        done = self.run_make("test", SELECTED="1")
        self.assertEqual(done.returncode, 0, done.stderr)
        runs = (self.root / "runs").read_text()
        self.assertIn("'--workspace', '--all-targets'", runs)
        self.assertIn("'test-support'", runs)
        self.assertIn("'test_ancestor'", runs)

    def test_downstream_argument(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        fake = bindir / "python3"
        fake.write_text("#!/bin/sh\nprintf '%s\\n' \"$@\" > args\n")
        fake.chmod(0o755)
        path = '-a "quote"; $(touch injected) \'single\''
        done = self.run_make("downstream", CHECKOUT=path, PATH=str(bindir) + os.pathsep + self.env["PATH"])
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual((self.root / "args").read_text().splitlines()[-2:], ["--", path])
        self.assertFalse((self.root / "injected").exists())

    def test_formatter_interleaving_and_status(self):
        os.mkfifo(self.root / "ready")
        os.mkfifo(self.root / "release")
        first = subprocess.Popen(["make", "--no-print-directory", "fmt-check"], cwd=self.root,
                                 env={**self.env, "FIRST": "1"}, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        with open(self.root / "ready") as pipe:
            self.assertEqual(pipe.read(1), "x")
        second = self.run_make("fmt-check", FMT_STATUS="7")
        with open(self.root / "release", "w") as pipe:
            pipe.write("x")
        _, error = first.communicate(timeout=15)
        self.assertNotEqual(first.returncode, 0)
        self.assertIn("unstable features are only available", error)
        self.assertIn("unstable on this toolchain", error)
        self.assertNotEqual(second.returncode, 0)
        self.assertIn("Error 7", second.stderr)
        self.assertNotIn("unstable on this toolchain", second.stderr)
        self.assertEqual(self.run_make("fmt-check").returncode, 0)

    def test_help(self):
        help_text = self.run_make("help").stdout
        self.assertIn("downstream-test", help_text)
        self.assertNotIn("everything above", help_text)


if __name__ == "__main__":
    unittest.main()
