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
sys.path.insert(0, str(ROOT / "scripts"))
import downstream  # noqa: E402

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
        entries = {}
        for path in sorted(self.checkout.rglob("*")):
            if ".git" in path.parts:
                continue
            rel = path.relative_to(self.checkout)
            if path.is_symlink():
                entries[rel] = ("symlink", os.readlink(path))
            elif path.is_file():
                entries[rel] = ("file", path.read_bytes())
        return (
            git(self.checkout, "rev-parse", "HEAD"),
            git(self.checkout, "status", "--porcelain", "--ignored"),
            entries,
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
        target_manifest = ROOT / "crates" / "cw-base" / "Cargo.toml"
        before_target = target_manifest.read_bytes()
        (other / "Cargo.toml").symlink_to(target_manifest)
        git(self.checkout, "add", "other")
        git(self.checkout, "commit", "--quiet", "--message", "linked manifest")
        done = self.assert_refused("other/Cargo.toml")
        self.assertEqual(target_manifest.read_bytes(), before_target)
        self.assertNotIn(str(target_manifest), done.stderr)

    def test_local_dependencies_refuses_linked_path_package_manifest(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary).resolve()
            other = root / "other"
            other.mkdir()
            linked_manifest = other / "Cargo.toml"
            linked_manifest.symlink_to(ROOT / "crates" / "cw-base" / "Cargo.toml")
            crates = downstream.local_crates()
            version, _ = crates["cw-base"]
            graph = {
                "packages": [
                    {
                        "id": "path+file:///program#0.1.0",
                        "name": "program",
                        "version": "0.1.0",
                        "source": None,
                        "manifest_path": str(root / "Cargo.toml"),
                    },
                    {
                        "id": f"path+file://{other}#cw-base@{version}",
                        "name": "cw-base",
                        "version": version,
                        "source": None,
                        "manifest_path": str(linked_manifest),
                    },
                ],
                "resolve": {
                    "nodes": [
                        {
                            "id": "path+file:///program#0.1.0",
                            "dependencies": [f"path+file://{other}#cw-base@{version}"],
                        }
                    ]
                },
            }
            with self.assertRaises(downstream.PrepareError) as raised:
                downstream.local_dependencies(graph, crates)
            self.assertIn("resolved packages do not match this checkout", str(raised.exception))
            self.assertIn("/other/Cargo.toml", str(raised.exception))

    def test_root_manifest_symlink_to_outside_sentinel_is_refused(self):
        outside = self.checkout.parent / "outside-root.toml"
        sentinel = (
            MANIFEST.format(dependency='cw-base = "=0.1.0"')
            .replace("\n", "\r\n")
            .encode("utf-8")
        )
        outside.write_bytes(sentinel)
        (self.checkout / "src").mkdir(parents=True)
        (self.checkout / "src" / "lib.rs").write_text(WORKS)
        (self.checkout / "Cargo.toml").symlink_to(outside)
        git(self.checkout, "init", "--quiet", ".")
        git(self.checkout, "add", "--all")
        git(self.checkout, "commit", "--quiet", "--message", "root link")
        done = self.assert_refused("Cargo.toml")
        self.assertEqual(outside.read_bytes(), sentinel)
        self.assertNotIn(str(outside), done.stderr)

    def test_nested_manifest_symlink_to_outside_sentinel_is_refused(self):
        self.program('cw-base = "=0.1.0"', WORKS)
        outside = self.checkout.parent / "outside.toml"
        sentinel = (
            MANIFEST.format(dependency='cw-base = "=0.1.0"')
            .replace("\n", "\r\n")
            .encode("utf-8")
        )
        outside.write_bytes(sentinel)
        fixture = self.checkout / "fixture" / "sub"
        fixture.mkdir(parents=True)
        (fixture / "Cargo.toml").symlink_to(outside)
        git(self.checkout, "add", "fixture")
        git(self.checkout, "commit", "--quiet", "--message", "linked fixture")
        done = self.assert_refused("fixture/sub/Cargo.toml")
        self.assertEqual(outside.read_bytes(), sentinel)
        self.assertNotIn(str(outside), done.stderr)

    def test_nested_directory_symlink_to_outside_sentinel_is_refused(self):
        self.program('cw-base = "=0.1.0"', WORKS)
        outside_dir = self.checkout.parent / "outside-member"
        (outside_dir / "src").mkdir(parents=True)
        (outside_dir / "src" / "lib.rs").write_text("")
        sentinel_manifest = outside_dir / "Cargo.toml"
        sentinel = MANIFEST.format(dependency='cw-base = "=0.1.0"').encode("utf-8")
        sentinel_manifest.write_bytes(sentinel)
        nested = self.checkout / "nested"
        nested.mkdir()
        (nested / "member").symlink_to(outside_dir)
        git(self.checkout, "add", "nested")
        git(self.checkout, "commit", "--quiet", "--message", "nested dir link")
        done = self.assert_refused("nested/member")
        self.assertEqual(sentinel_manifest.read_bytes(), sentinel)
        self.assertNotIn(str(outside_dir), done.stderr)

    def test_internal_linked_manifest_is_refused(self):
        self.program('cw-base = "=0.1.0"', WORKS)
        nested = self.checkout / "nested"
        nested.mkdir()
        (nested / "Cargo.toml").symlink_to("../Cargo.toml")
        git(self.checkout, "add", "nested")
        git(self.checkout, "commit", "--quiet", "--message", "internal linked manifest")
        self.assert_refused("nested/Cargo.toml")

    def test_checkout_named_dot_cargo_does_not_alias_scratch_config(self):
        self.checkout = self.checkout.parent / ".cargo"
        self.program('cw-base = "=0.1.0"', WORKS)
        outside = self.checkout.parent / "outside-config.toml"
        sentinel = b"# caller sentinel config\n"
        outside.write_bytes(sentinel)
        (self.checkout / "AGENTS.md").write_text("guide\n")
        (self.checkout / "CLAUDE.md").symlink_to("AGENTS.md")
        git(self.checkout, "add", "AGENTS.md", "CLAUDE.md")
        git(self.checkout, "commit", "--quiet", "--message", "benign internal link")
        before = self.state()
        done = self.run_script(sys.executable, "-c", 'print("downstream command ran")')
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("downstream command ran", done.stdout)
        self.assertEqual(self.state(), before)
        self.assertEqual(outside.read_bytes(), sentinel)

    def test_tracked_dot_cargo_config_symlink_is_refused(self):
        self.program('cw-base = "=0.1.0"', WORKS)
        outside = self.checkout.parent / "outside-cargo-config.toml"
        sentinel = b"# caller sentinel cargo config\n"
        outside.write_bytes(sentinel)
        cargo_dir = self.checkout / ".cargo"
        cargo_dir.mkdir()
        (cargo_dir / "config.toml").symlink_to(outside)
        git(self.checkout, "add", ".cargo")
        git(self.checkout, "commit", "--quiet", "--message", "linked cargo config")
        done = self.assert_refused(".cargo/config.toml")
        self.assertEqual(outside.read_bytes(), sentinel)
        self.assertNotIn(str(outside), done.stderr)

    def test_case_variant_manifest_symlink_is_refused_before_cargo(self):
        (self.checkout / "src").mkdir(parents=True)
        (self.checkout / "src" / "lib.rs").write_text(WORKS)
        real_manifest = self.checkout / "real.toml"
        sentinel = b"not valid toml = [\n"
        real_manifest.write_bytes(sentinel)
        (self.checkout / "CARGO.TOML").symlink_to("real.toml")
        git(self.checkout, "init", "--quiet", ".")
        git(self.checkout, "add", "--all")
        git(self.checkout, "commit", "--quiet", "--message", "case-variant manifest link")
        done = self.assert_refused("CARGO.TOML")
        self.assertEqual(real_manifest.read_bytes(), sentinel)
        self.assertNotIn("cargo metadata", done.stderr)

    def test_case_variant_dot_cargo_config_symlink_is_refused_before_cargo(self):
        self.program('cw-base = "=0.1.0"', WORKS)
        settings = self.checkout / "settings.toml"
        sentinel = b"not valid toml = [\n"
        settings.write_bytes(sentinel)
        cargo_dir = self.checkout / ".CARGO"
        cargo_dir.mkdir()
        (cargo_dir / "CONFIG.TOML").symlink_to("../settings.toml")
        git(self.checkout, "add", "settings.toml", ".CARGO")
        git(self.checkout, "commit", "--quiet", "--message", "case-variant cargo config link")
        done = self.assert_refused(".CARGO/CONFIG.TOML")
        self.assertEqual(settings.read_bytes(), sentinel)
        self.assertNotIn("cargo metadata", done.stderr)

    def test_benign_internal_file_symlink_control_succeeds(self):
        self.program('cw-base = "=0.1.0"', WORKS)
        (self.checkout / "AGENTS.md").write_text("guide\n")
        (self.checkout / "CLAUDE.md").symlink_to("AGENTS.md")
        git(self.checkout, "add", "AGENTS.md", "CLAUDE.md")
        git(self.checkout, "commit", "--quiet", "--message", "benign internal link")
        before = self.state()
        done = self.run_script(sys.executable, "-c", 'print("downstream command ran")')
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("downstream command ran", done.stdout)
        self.assertEqual(self.state(), before)


if __name__ == "__main__":
    unittest.main()
