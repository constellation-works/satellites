"""Offline contract and Cargo resolver tests for scripts/minimum.py."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT_PATH = REPO_ROOT / "scripts" / "minimum.py"
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"

sys.path.insert(0, str(REPO_ROOT / "scripts"))
import minimum  # noqa: E402


def _pkg(name, *deps):
    return {
        "name": name,
        "dependencies": list(deps),
    }


def _dep(name, req, *, source=CRATES_IO, path=None, rename=None):
    item = {"name": name, "req": req, "source": source}
    if path is not None:
        item["path"] = path
    if rename is not None:
        item["rename"] = rename
    return item


def _parse_pins(text):
    return tomllib.loads(text) if text.strip() else {}


def _write_local_registry(registry_dir, crates):
    registry_dir.mkdir(parents=True, exist_ok=True)
    for name, versions in crates.items():
        for version in versions:
            crate_dir = registry_dir / f"{name}-{version}"
            (crate_dir / "src").mkdir(parents=True)
            (crate_dir / "src" / "lib.rs").write_text("")
            (crate_dir / "Cargo.toml").write_text(
                f'[package]\nname = "{name}"\nversion = "{version}"\nedition = "2021"\n'
            )
            (crate_dir / ".cargo-checksum.json").write_text('{"files":{}}')


def _isolated_cargo_env(cargo_home, registry_dir):
    cargo_home.mkdir(parents=True, exist_ok=True)
    (cargo_home / "config.toml").write_text(
        '[source.crates-io]\nreplace-with = "local"\n'
        f'[source.local]\ndirectory = "{registry_dir.as_posix()}"\n'
    )
    env = {
        "PATH": os.environ.get("PATH", ""),
        "CARGO_HOME": str(cargo_home),
        "CARGO_NET_OFFLINE": "true",
    }
    for key in ("RUSTUP_HOME", "HOME", "TMPDIR"):
        if key in os.environ:
            env[key] = os.environ[key]
    return env


def _write_workspace(workspace_dir, member_deps):
    workspace_dir.mkdir(parents=True, exist_ok=True)
    (workspace_dir / "Cargo.toml").write_text(
        '[workspace]\nresolver = "3"\nmembers = ["crates/*"]\n'
        '[workspace.package]\nlicense = "MIT"\n'
    )
    for member_name, deps_toml in member_deps.items():
        member_dir = workspace_dir / "crates" / member_name
        (member_dir / "src").mkdir(parents=True)
        (member_dir / "src" / "lib.rs").write_text("")
        (member_dir / "Cargo.toml").write_text(
            f'[package]\nname = "{member_name}"\nversion = "0.1.0"\n'
            'edition = "2024"\nlicense.workspace = true\n'
            f"[dependencies]\n{deps_toml}\n"
        )


def _resolved_registry_versions(lock_path):
    lock = tomllib.loads(lock_path.read_text())
    return sorted(
        (pkg["name"], pkg["version"])
        for pkg in lock.get("package", [])
        if pkg.get("source", "").startswith("registry+")
    )


class MinimumPinsTest(unittest.TestCase):
    def test_single_line_format_and_partial_versions(self):
        packages = [
            _pkg(
                "app",
                _dep("alpha", "^1"),
                _dep("beta", "^1.2"),
                _dep("gamma", "^0.4"),
                _dep("delta", "^0.0.3"),
                _dep("local", "^0.1.0", source=None, path="/repo/crates/local"),
            )
        ]
        rendered = minimum.pins(packages)
        self.assertEqual(
            rendered,
            "\n".join(
                [
                    '"alpha" = { version = "=1.0.0", default-features = false }',
                    '"beta" = { version = "=1.2.0", default-features = false }',
                    '"delta" = { version = "=0.0.3", default-features = false }',
                    '"gamma" = { version = "=0.4.0", default-features = false }',
                ]
            ),
        )

    def test_compatible_duplicates_collapse_to_max_floor(self):
        packages = [
            _pkg("first", _dep("serde", "^1.0"), _dep("syn", "^2.0.117"), _dep("small", "^0.2")),
            _pkg("second", _dep("serde", "^1.0.228"), _dep("syn", "^2.1.0"), _dep("small", "^0.2.5")),
        ]
        parsed = _parse_pins(minimum.pins(packages))
        self.assertEqual(
            parsed,
            {
                "serde": {"version": "=1.0.228", "default-features": False},
                "small": {"version": "=0.2.5", "default-features": False},
                "syn": {"version": "=2.1.0", "default-features": False},
            },
        )

    def test_incompatible_major_lines_both_pinned_order_independent(self):
        forward = [_pkg("a", _dep("syn", "^2.0.117")), _pkg("b", _dep("syn", "^3.0.10"))]
        reverse = [_pkg("b", _dep("syn", "^3.0.10")), _pkg("a", _dep("syn", "^2.0.117"))]
        first = _parse_pins(minimum.pins(forward))
        second = _parse_pins(minimum.pins(reverse))
        self.assertEqual(first, second)
        self.assertEqual(
            sorted((entry.get("package", key), entry["version"]) for key, entry in first.items()),
            [("syn", "=2.0.117"), ("syn", "=3.0.10")],
        )
        self.assertTrue(all(entry["default-features"] is False for entry in first.values()))

    def test_incompatible_lines_collapse_within_each_line(self):
        packages = [
            _pkg(
                "app",
                _dep("syn", "^3.0.10"),
                _dep("syn", "^2.0.117", rename="syn_old"),
                _dep("syn", "^3.0.12", rename="syn_alt"),
            )
        ]
        parsed = _parse_pins(minimum.pins(packages))
        self.assertEqual(
            sorted((entry.get("package", key), entry["version"]) for key, entry in parsed.items()),
            [("syn", "=2.0.117"), ("syn", "=3.0.12")],
        )

    def test_incompatible_zero_minor_and_zero_patch_lines_both_pinned(self):
        packages = [
            _pkg("a", _dep("minor", "^0.2.1"), _dep("tiny", "^0.0.3")),
            _pkg("b", _dep("minor", "^0.3.0"), _dep("tiny", "^0.0.4")),
        ]
        parsed = _parse_pins(minimum.pins(packages))
        self.assertEqual(
            sorted((entry.get("package", key), entry["version"]) for key, entry in parsed.items()),
            [
                ("minor", "=0.2.1"),
                ("minor", "=0.3.0"),
                ("tiny", "=0.0.3"),
                ("tiny", "=0.0.4"),
            ],
        )

    def test_alias_generation_avoids_normalized_name_collisions(self):
        packages = [
            _pkg(
                "app",
                _dep("syn", "^2.0.117"),
                _dep("syn", "^3.0.10", rename="syn_new"),
                _dep("syn-2-0-117", "^1.0.0"),
                _dep("syn_3_0_10", "^1.0.0"),
            )
        ]
        parsed = _parse_pins(minimum.pins(packages))
        normalized = [key.replace("-", "_") for key in parsed]
        self.assertEqual(len(normalized), len(set(normalized)))
        self.assertEqual(
            sorted((entry.get("package", key), entry["version"]) for key, entry in parsed.items()),
            [
                ("syn", "=2.0.117"),
                ("syn", "=3.0.10"),
                ("syn-2-0-117", "=1.0.0"),
                ("syn_3_0_10", "=1.0.0"),
            ],
        )

    def test_overlapping_wildcard_zero_lines_fail_naming_both_requirements(self):
        cases = [
            ("^0", "^0.2.0"),
            ("^0.2.0", "^0"),
            ("^0.0", "^0.0.3"),
            ("^0.0.3", "^0.0"),
            ("^0", "^1.0.0"),
            ("^0", "^0.0"),
        ]
        for first_req, second_req in cases:
            with self.subTest(first_req=first_req, second_req=second_req):
                packages = [_pkg("a", _dep("foo", first_req)), _pkg("b", _dep("foo", second_req))]
                with self.assertRaises(ValueError) as ctx:
                    minimum.pins(packages)
                message = str(ctx.exception)
                self.assertIn("foo", message)
                self.assertIn(first_req, message)
                self.assertIn(second_req, message)

    def test_conflicting_registry_sources_fail_naming_both(self):
        alt_registry = "registry+https://example.invalid/index"
        packages = [
            _pkg("a", _dep("foo", "^1.0.0", source=CRATES_IO)),
            _pkg("b", _dep("foo", "^1.2.0", source=alt_registry)),
        ]
        with self.assertRaises(ValueError) as ctx:
            minimum.pins(packages)
        message = str(ctx.exception)
        self.assertIn("foo", message)
        self.assertIn("^1.0.0", message)
        self.assertIn("^1.2.0", message)
        self.assertIn(CRATES_IO, message)
        self.assertIn(alt_registry, message)

    def test_unsupported_requirements_and_sources_fail(self):
        for dep in (
            _dep("foo", ">=1.0.0"),
            _dep("foo", "~1.2.0"),
            _dep("foo", "^1.0.0", source="git+https://example.invalid/foo.git"),
            _dep("foo", "^1.0.0", source=None),
        ):
            with self.subTest(dep=dep):
                with self.assertRaises(ValueError):
                    minimum.pins([_pkg("a", dep)])

    def test_repo_workspace_single_line_floors_match_minimum_lock(self):
        metadata = json.loads(
            subprocess.check_output(
                ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"],
                cwd=REPO_ROOT,
                text=True,
            )
        )
        parsed = _parse_pins(minimum.pins(metadata["packages"]))
        lock = tomllib.loads((REPO_ROOT / "scripts" / "minimum.lock").read_text())
        locked_versions = {}
        for pkg in lock["package"]:
            if pkg.get("source", "").startswith("registry+"):
                locked_versions.setdefault(pkg["name"], set()).add(pkg["version"])

        self.assertTrue(parsed)
        for key, spec in parsed.items():
            self.assertNotIn("package", spec, f"expected bare single-line pin for {key}")
            expected_version = spec["version"].removeprefix("=")
            self.assertIn(
                expected_version,
                locked_versions.get(key, set()),
                f"{key} floor {expected_version} missing from scripts/minimum.lock",
            )


class MinimumCliIntegrationTest(unittest.TestCase):
    def test_cli_pins_both_incompatible_syn_lines_and_rejects_stale_lockfile(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            registry = root / "registry"
            _write_local_registry(registry, {"syn": ["2.0.117", "2.0.119", "3.0.10", "3.0.11"]})
            env = _isolated_cargo_env(root / "cargo-home", registry)
            workspace = root / "workspace"
            _write_workspace(
                workspace,
                {
                    "app": (
                        'syn = "3.0.10"\n'
                        'syn_old = { package = "syn", version = "2.0.117" }\n'
                    )
                },
            )
            subprocess.run(
                ["cargo", "generate-lockfile"],
                cwd=workspace,
                env=env,
                check=True,
                capture_output=True,
                text=True,
            )

            # Save the pre-fix lockfile outcome where syn 2.0.119 was selected alongside 3.0.10.
            stale_dir = root / "stale"
            shutil.copytree(workspace, stale_dir)
            mini = stale_dir / "crates" / "minimum"
            (mini / "src").mkdir(parents=True)
            (mini / "src" / "lib.rs").write_text("")
            (mini / "Cargo.toml").write_text(
                '[package]\nname = "minimum"\nversion = "0.0.0"\nedition = "2024"\n'
                'license.workspace = true\n[dependencies]\n'
                '"syn" = { version = "=3.0.10", default-features = false }\n'
            )
            subprocess.run(
                ["cargo", "generate-lockfile"],
                cwd=stale_dir,
                env=env,
                check=True,
                capture_output=True,
                text=True,
            )
            self.assertEqual(
                _resolved_registry_versions(stale_dir / "Cargo.lock"),
                [("syn", "2.0.119"), ("syn", "3.0.10")],
            )

            # Refresh via the real CLI and verify both incompatible floors are pinned.
            (workspace / "scripts").mkdir()
            refresh = subprocess.run(
                [sys.executable, "-I", str(SCRIPT_PATH), "--refresh"],
                cwd=workspace,
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(refresh.returncode, 0, refresh.stderr)
            lock_path = workspace / "scripts" / "minimum.lock"
            self.assertEqual(
                _resolved_registry_versions(lock_path),
                [("syn", "2.0.117"), ("syn", "3.0.10")],
            )

            # Checking mode must accept the refreshed dual-pinned lockfile.
            check_ok = subprocess.run(
                [sys.executable, "-I", str(SCRIPT_PATH)],
                cwd=workspace,
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(check_ok.returncode, 0, check_ok.stderr)

            # Checking mode must reject the stale lockfile with 2.0.119.
            shutil.copy(stale_dir / "Cargo.lock", lock_path)
            check_stale = subprocess.run(
                [sys.executable, "-I", str(SCRIPT_PATH)],
                cwd=workspace,
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(check_stale.returncode, 0, "stale 2.0.119 lockfile was accepted")

    def test_cli_rejects_overlapping_zero_caret_before_accepting_lockfile(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            registry = root / "registry"
            _write_local_registry(registry, {"foo": ["0.0.0", "0.2.0", "0.2.1"]})
            env = _isolated_cargo_env(root / "cargo-home", registry)
            workspace = root / "workspace"
            _write_workspace(
                workspace,
                {
                    "app": (
                        'foo = "0"\n'
                        'foo_sub = { package = "foo", version = "0.2.0" }\n'
                    )
                },
            )
            subprocess.run(
                ["cargo", "generate-lockfile"],
                cwd=workspace,
                env=env,
                check=True,
                capture_output=True,
                text=True,
            )
            (workspace / "scripts").mkdir()
            shutil.copy(workspace / "Cargo.lock", workspace / "scripts" / "minimum.lock")

            result = subprocess.run(
                [sys.executable, "-I", str(SCRIPT_PATH)],
                cwd=workspace,
                env=env,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(result.returncode, 0, "overlapping ^0/^0.2.0 lockfile was accepted")
            self.assertIn("^0", result.stderr)
            self.assertIn("^0.2.0", result.stderr)


if __name__ == "__main__":
    unittest.main()
