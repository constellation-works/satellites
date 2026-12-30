"""Tests of scripts/downstream.py on a small program that uses cw-base."""

import json
import os
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "downstream.py"

MANIFEST = """\
[package]
name = "program"
version = "0.1.0"
edition = "2024"

[workspace]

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

    def other_crate(self, version):
        crate = self.checkout / "other"
        (crate / "src").mkdir(parents=True)
        (crate / "src" / "lib.rs").write_text("")
        (crate / "Cargo.toml").write_text(
            f'[package]\nname = "cw-base"\nversion = "{version}"\nedition = "2024"\n'
        )
        git(self.checkout, "add", "other")
        git(self.checkout, "commit", "--quiet", "--message", "other crate")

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

    def assert_refused(self, diagnosis):
        before = self.state()
        done = self.run_script(sys.executable, "-c", 'print("downstream command ran")')
        self.assertEqual(done.returncode, 2, done.stdout + done.stderr)
        self.assertIn(diagnosis, done.stderr)
        self.assertNotIn("downstream command ran", done.stdout)
        self.assertEqual(self.state(), before)
        return done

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
        self.program(
            'cw-base = { workspace = true }\n\n'
            '[workspace.dependencies]\ncw-base = "=0.1.0"\n\n'
            '[package.metadata]\ncw-base = "=0.1.0"\n'
            "example = '''\n[dependencies]\ncw-base = \"=0.1.0\"\n'''",
            WORKS,
        )
        done = self.run_script("cargo", "metadata", "--locked", "--format-version", "1")
        self.assertEqual(done.returncode, 0, done.stderr)
        graph = json.loads(done.stdout.splitlines()[-1])
        crate = next(package for package in graph["packages"] if package["name"] == "cw-base")
        self.assertIsNone(crate["source"])
        self.assertEqual(Path(crate["manifest_path"]), ROOT / "crates" / "cw-base" / "Cargo.toml")
        program = next(package for package in graph["packages"] if package["name"] == "program")
        node = next(node for node in graph["resolve"]["nodes"] if node["id"] == program["id"])
        self.assertIn(crate["id"], node["dependencies"])
        self.assertEqual(program["metadata"]["cw-base"], "=0.1.0")
        self.assertEqual(
            program["metadata"]["example"], '[dependencies]\ncw-base = "=0.1.0"\n'
        )

    def test_moves_an_escaped_pin_on_a_renamed_target_dev_dependency(self):
        self.program(
            "\n[target.'cfg(all())'.dev-dependencies]\n"
            r"""'local-base' = { package = "cw-base", version = "=\u0030.1.0" }""",
            WORKS.replace("cw_base::", "local_base::"),
        )
        done = self.run_script()
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertRegex(done.stdout, r"cw-base: =0\.1\.0 -> \d+\.\d+\.\d+")
        self.assertIn("uses_the_crate ... ok", done.stdout)

    def test_a_program_without_the_crates_cannot_be_prepared(self):
        self.program("", "")
        self.assert_refused("the resolved graph contains no dependency from this checkout")

    def test_an_unused_workspace_pin_cannot_be_prepared(self):
        self.program('\n[workspace.dependencies]\ncw-base = "=0.1.0"', "")
        self.assert_refused("the resolved graph contains no dependency from this checkout")

    def test_matching_metadata_is_not_a_dependency(self):
        self.program('\n[package.metadata]\ncw-base = "=0.1.0"', "")
        self.assert_refused("the resolved graph contains no dependency from this checkout")

    def test_a_different_path_package_with_the_same_version_is_refused(self):
        manifest = tomllib.loads((ROOT / "crates" / "cw-base" / "Cargo.toml").read_text())
        version = manifest["package"]["version"]
        self.program(f'cw-base = {{ path = "other", version = "={version}" }}', "")
        self.other_crate(version)
        done = self.assert_refused(f"cw-base {version} from ")
        self.assertIn("/other/Cargo.toml", done.stderr)
        self.assertIn(f"expected {version} at {ROOT / 'crates/cw-base/Cargo.toml'}", done.stderr)

    def test_a_local_patch_cannot_mask_a_different_path_package(self):
        self.program(
            'cw-base = "=0.1.0"\nother-base = { package = "cw-base", path = "other" }',
            "",
        )
        self.other_crate("0.0.1")
        done = self.assert_refused("cw-base 0.0.1 from ")
        self.assertIn("/other/Cargo.toml", done.stderr)

    def test_a_path_package_with_a_link_to_the_local_manifest_is_refused(self):
        self.program(
            'cw-base = { path = "other" }\n'
            '[workspace.package]\nedition = "2024"\nrust-version = "1.89"\n'
            'license = "MIT"\nrepository = "https://example.invalid/program"\n'
            '[workspace.dependencies]\nthiserror = "2"\ntime = "0.3"\n'
            '[workspace.lints.rust]',
            "",
        )
        other = self.checkout / "other"
        (other / "src").mkdir(parents=True)
        (other / "src" / "lib.rs").write_text("")
        (other / "Cargo.toml").symlink_to(ROOT / "crates" / "cw-base" / "Cargo.toml")
        git(self.checkout, "add", "other")
        git(self.checkout, "commit", "--quiet", "--message", "linked manifest")
        done = self.assert_refused("resolved packages do not match this checkout")
        self.assertIn("/other/Cargo.toml", done.stderr)

    def test_a_linked_manifest_outside_the_clone_is_left_alone(self):
        self.program('cw-base = "=0.1.0"', WORKS)
        outside = self.checkout.parent / "outside.toml"
        original = MANIFEST.format(dependency='cw-base = "=0.1.0"')
        outside.write_text(original)
        fixture = self.checkout / "fixture"
        fixture.mkdir()
        (fixture / "Cargo.toml").symlink_to(outside)
        git(self.checkout, "add", "fixture")
        git(self.checkout, "commit", "--quiet", "--message", "linked fixture")
        done = self.run_script()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("uses_the_crate ... ok", done.stdout)
        self.assertEqual(outside.read_text(), original)


if __name__ == "__main__":
    unittest.main()
