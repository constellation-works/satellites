"""Offline contract and Cargo resolver tests for scripts/minimum.py."""

import contextlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import tomllib
import unittest
from unittest import mock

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


def _locked_registry_versions(lock):
    versions = {}
    for pkg in lock.get("package", []):
        if pkg.get("source", "").startswith("registry+"):
            versions.setdefault(pkg["name"], set()).add(pkg["version"])
    return versions


def _assert_workspace_floors(case, parsed, lock, *, lock_label):
    """Each pin's exact floor is in `lock`.

    One pin for a package is a bare single-line pin. Several pins for one
    package are incompatible lines and name that package in `package`.
    """
    locked_versions = _locked_registry_versions(lock)
    case.assertTrue(parsed)
    grouped = {}
    for key, spec in parsed.items():
        grouped.setdefault(spec.get("package", key), []).append((key, spec))
    for package_name, pins in grouped.items():
        single_line = len(pins) == 1
        for key, spec in pins:
            if single_line:
                case.assertNotIn("package", spec, f"expected bare single-line pin for {key}")
                lookup = key
            else:
                case.assertEqual(
                    spec.get("package"),
                    package_name,
                    f"expected aliased pin for {package_name}, got {key}",
                )
                lookup = package_name
            expected_version = spec["version"].removeprefix("=")
            case.assertIn(
                expected_version,
                locked_versions.get(lookup, set()),
                f"{lookup} floor {expected_version} missing from {lock_label}",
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

    def test_single_and_repeated_zero_caret_requirements_fail(self):
        for req in ("^0", "^0.0", "^00", "^0.00"):
            for packages in (
                [_pkg("a", _dep("foo", req))],
                [_pkg("a", _dep("foo", req)), _pkg("b", _dep("foo", req))],
            ):
                with self.subTest(req=req, members=len(packages)):
                    with self.assertRaises(ValueError) as ctx:
                        minimum.pins(packages)
                    message = str(ctx.exception)
                    self.assertIn("Unsupported minimum", message)
                    self.assertIn("foo", message)
                    self.assertIn(req, message)
                    self.assertIn("semver-incompatible", message)
        self.assertEqual(
            _parse_pins(minimum.pins([_pkg("a", _dep("foo", "^0.0.0"))])),
            {"foo": {"version": "=0.0.0", "default-features": False}},
        )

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
        _assert_workspace_floors(self, parsed, lock, lock_label="scripts/minimum.lock")

    def test_aliased_floors_match_lock_and_a_missing_floor_fails(self):
        packages = [
            _pkg("a", _dep("syn", "^2.0.117")),
            _pkg("b", _dep("syn", "^3.0.10")),
        ]
        parsed = _parse_pins(minimum.pins(packages))
        self.assertEqual(
            sorted((entry.get("package", key), entry["version"]) for key, entry in parsed.items()),
            [("syn", "=2.0.117"), ("syn", "=3.0.10")],
        )
        self.assertTrue(all("package" in spec for spec in parsed.values()))
        lock = {
            "package": [
                {"name": "syn", "version": "2.0.117", "source": CRATES_IO},
                {"name": "syn", "version": "3.0.10", "source": CRATES_IO},
            ]
        }
        _assert_workspace_floors(self, parsed, lock, lock_label="both floors")
        for missing in ("2.0.117", "3.0.10"):
            with self.subTest(missing=missing):
                incomplete = {
                    "package": [pkg for pkg in lock["package"] if pkg["version"] != missing]
                }
                with self.assertRaises(AssertionError) as ctx:
                    _assert_workspace_floors(self, parsed, incomplete, lock_label="incomplete lock")
                message = str(ctx.exception)
                self.assertIn(missing, message)
                self.assertIn("missing from incomplete lock", message)

    def test_single_line_floor_stays_bare_and_must_be_locked(self):
        parsed = _parse_pins(minimum.pins([_pkg("app", _dep("syn", "^2.0.117"))]))
        lock = {
            "package": [
                {"name": "syn", "version": "2.0.117", "source": CRATES_IO},
            ]
        }
        _assert_workspace_floors(self, parsed, lock, lock_label="scripts/minimum.lock")
        self.assertNotIn("package", next(iter(parsed.values())))
        aliased = {
            "syn-2-0-117": {
                "package": "syn",
                "version": "=2.0.117",
                "default-features": False,
            }
        }
        with self.assertRaises(AssertionError) as ctx:
            _assert_workspace_floors(self, aliased, lock, lock_label="scripts/minimum.lock")
        self.assertIn("expected bare single-line pin for syn-2-0-117", str(ctx.exception))
        with self.assertRaises(AssertionError) as ctx:
            _assert_workspace_floors(
                self, parsed, {"package": []}, lock_label="scripts/minimum.lock"
            )
        self.assertIn(
            "syn floor 2.0.117 missing from scripts/minimum.lock",
            str(ctx.exception),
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
            metadata = json.loads(
                subprocess.check_output(
                    ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"],
                    cwd=workspace,
                    env=env,
                    text=True,
                )
            )
            parsed = _parse_pins(minimum.pins(metadata["packages"]))
            refreshed = tomllib.loads(lock_path.read_text())
            _assert_workspace_floors(self, parsed, refreshed, lock_label="scripts/minimum.lock")
            for missing in ("2.0.117", "3.0.10"):
                with self.subTest(missing=missing):
                    incomplete = {
                        "package": [
                            pkg
                            for pkg in refreshed["package"]
                            if not (pkg.get("name") == "syn" and pkg.get("version") == missing)
                        ]
                    }
                    with self.assertRaises(AssertionError) as ctx:
                        _assert_workspace_floors(
                            self, parsed, incomplete, lock_label="incomplete lock"
                        )
                    message = str(ctx.exception)
                    self.assertIn(f"syn floor {missing} missing from incomplete lock", message)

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

    def test_cli_rejects_single_and_repeated_zero_caret(self):
        cases = [
            ("0.0", "^0.0", ["0.0.0", "0.0.1"], "0.0.1", {"app": 'foo = "0.0"\n'}),
            (
                "0.0",
                "^0.0",
                ["0.0.0", "0.0.1"],
                "0.0.1",
                {"app": 'foo = "0.0"\n', "other": 'foo = "0.0"\n'},
            ),
            ("0", "^0", ["0.0.0", "0.2.0"], "0.2.0", {"app": 'foo = "0"\n'}),
            (
                "0",
                "^0",
                ["0.0.0", "0.2.0"],
                "0.2.0",
                {"app": 'foo = "0"\n', "other": 'foo = "0"\n'},
            ),
        ]
        for declared, expected_req, versions, higher, member_deps in cases:
            with self.subTest(declared=declared, members=len(member_deps)):
                with tempfile.TemporaryDirectory() as temp:
                    root = Path(temp)
                    registry = root / "registry"
                    _write_local_registry(registry, {"foo": versions})
                    env = _isolated_cargo_env(root / "cargo-home", registry)
                    workspace = root / "workspace"
                    _write_workspace(workspace, member_deps)
                    subprocess.run(
                        ["cargo", "generate-lockfile"],
                        cwd=workspace,
                        env=env,
                        check=True,
                        capture_output=True,
                        text=True,
                    )
                    self.assertEqual(
                        _resolved_registry_versions(workspace / "Cargo.lock"),
                        [("foo", higher)],
                    )
                    (workspace / "scripts").mkdir()
                    lock_path = workspace / "scripts" / "minimum.lock"
                    refresh_new = subprocess.run(
                        [sys.executable, "-I", str(SCRIPT_PATH), "--refresh"],
                        cwd=workspace,
                        env=env,
                        capture_output=True,
                        text=True,
                    )
                    self.assertNotEqual(
                        refresh_new.returncode,
                        0,
                        f"{declared} ({len(member_deps)} member(s)) refresh exited 0",
                    )
                    for token in ("Unsupported minimum", "foo", expected_req, "semver-incompatible"):
                        self.assertIn(token, refresh_new.stderr)
                    self.assertFalse(lock_path.exists())

                    shutil.copy(workspace / "Cargo.lock", lock_path)
                    prior_bytes = lock_path.read_bytes()
                    check = subprocess.run(
                        [sys.executable, "-I", str(SCRIPT_PATH)],
                        cwd=workspace,
                        env=env,
                        capture_output=True,
                        text=True,
                    )
                    self.assertNotEqual(
                        check.returncode,
                        0,
                        f"{declared} ({len(member_deps)} member(s)) check exited 0",
                    )
                    for token in ("Unsupported minimum", "foo", expected_req, "semver-incompatible"):
                        self.assertIn(token, check.stderr)

                    refresh_existing = subprocess.run(
                        [sys.executable, "-I", str(SCRIPT_PATH), "--refresh"],
                        cwd=workspace,
                        env=env,
                        capture_output=True,
                        text=True,
                    )
                    self.assertNotEqual(
                        refresh_existing.returncode,
                        0,
                        f"{declared} ({len(member_deps)} member(s)) refresh overwrote lockfile",
                    )
                    for token in ("Unsupported minimum", "foo", expected_req, "semver-incompatible"):
                        self.assertIn(token, refresh_existing.stderr)
                    self.assertEqual(lock_path.read_bytes(), prior_bytes)

    def _prepare_refresh_fixture(self, root, prior_bytes=b"# prior reviewed lockfile\n"):
        registry = root / "registry"
        _write_local_registry(registry, {"syn": ["2.0.117", "2.0.119"]})
        env = _isolated_cargo_env(root / "cargo-home", registry)
        workspace = root / "workspace"
        _write_workspace(workspace, {"app": 'syn = "2.0.117"\n'})
        subprocess.run(
            ["cargo", "generate-lockfile"],
            cwd=workspace,
            env=env,
            check=True,
            capture_output=True,
            text=True,
        )
        scripts_dir = workspace / "scripts"
        scripts_dir.mkdir()
        lock_path = scripts_dir / "minimum.lock"
        lock_path.write_bytes(prior_bytes)
        os.chmod(lock_path, 0o644)
        return workspace, lock_path, env

    def test_refresh_partial_write_failure_preserves_existing_lockfile(self):
        prior = b"# prior reviewed lockfile\n"
        with tempfile.TemporaryDirectory() as temp:
            workspace, lock_path, env = self._prepare_refresh_fixture(Path(temp), prior)
            prior_stat = lock_path.stat()
            staged = {}

            def fail_after_partial_write(fsrc, fdst, length=0):
                del length
                temp_path = Path(fdst.name)
                staged["path"] = temp_path
                chunk = fsrc.read(11)
                fdst.write(chunk)
                fdst.flush()
                staged["written"] = len(chunk)
                raise OSError("injected write failure after 11 bytes")

            with (
                contextlib.chdir(workspace),
                mock.patch.dict(os.environ, env, clear=True),
                mock.patch.object(sys, "argv", ["minimum.py", "--refresh"]),
                mock.patch.object(minimum.shutil, "copyfileobj", fail_after_partial_write),
            ):
                with self.assertRaisesRegex(OSError, "injected write failure after 11 bytes"):
                    minimum.main()

            self.assertIn("path", staged)
            self.assertEqual(staged["written"], 11)
            self.assertEqual(staged["path"].parent.resolve(), lock_path.parent.resolve())
            self.assertNotEqual(staged["path"], lock_path)
            self.assertEqual(lock_path.read_bytes(), prior)
            after_stat = lock_path.stat()
            self.assertEqual(after_stat.st_ino, prior_stat.st_ino)
            self.assertEqual(stat.S_IMODE(after_stat.st_mode), stat.S_IMODE(prior_stat.st_mode))
            self.assertEqual([p.name for p in lock_path.parent.iterdir()], ["minimum.lock"])

    def test_refresh_fsync_and_replace_failures_preserve_existing_lockfile(self):
        prior = b"# prior reviewed lockfile\n"
        real_fsync = os.fsync
        real_replace = os.replace
        for stage in ("fsync", "replace"):
            with self.subTest(stage=stage):
                with tempfile.TemporaryDirectory() as temp:
                    workspace, lock_path, env = self._prepare_refresh_fixture(Path(temp), prior)
                    prior_stat = lock_path.stat()
                    injected = {}

                    def fail_fsync(fd):
                        if stage == "fsync":
                            injected["called"] = True
                            raise OSError("injected fsync failure")
                        real_fsync(fd)

                    def fail_replace(src, dst):
                        src_path = Path(src)
                        self.assertEqual(src_path.parent.resolve(), lock_path.parent.resolve())
                        self.assertNotEqual(src_path, lock_path)
                        self.assertEqual(Path(dst).resolve(), lock_path.resolve())
                        self.assertEqual(
                            _resolved_registry_versions(src_path),
                            [("syn", "2.0.117")],
                        )
                        if stage == "replace":
                            injected["called"] = True
                            raise OSError("injected replace failure")
                        real_replace(src, dst)

                    with (
                        contextlib.chdir(workspace),
                        mock.patch.dict(os.environ, env, clear=True),
                        mock.patch.object(sys, "argv", ["minimum.py", "--refresh"]),
                        mock.patch.object(minimum.os, "fsync", fail_fsync),
                        mock.patch.object(minimum.os, "replace", fail_replace),
                    ):
                        with self.assertRaisesRegex(OSError, f"injected {stage} failure"):
                            minimum.main()

                    self.assertTrue(injected.get("called"))
                    self.assertEqual(lock_path.read_bytes(), prior)
                    self.assertEqual(lock_path.stat().st_ino, prior_stat.st_ino)
                    self.assertEqual([p.name for p in lock_path.parent.iterdir()], ["minimum.lock"])

    def test_refresh_replaces_lockfile_atomically_and_preserves_mode(self):
        prior = b"# prior reviewed lockfile\n"
        with tempfile.TemporaryDirectory() as temp:
            workspace, lock_path, env = self._prepare_refresh_fixture(Path(temp), prior)
            prior_ino = lock_path.stat().st_ino
            parent_ino = lock_path.parent.stat().st_ino
            events = []
            observed = {}
            real_fsync = os.fsync
            real_replace = os.replace

            def record_fsync(fd):
                events.append(("fsync", os.fstat(fd).st_ino))
                real_fsync(fd)

            def record_replace(src, dst):
                src_path = Path(src)
                dst_path = Path(dst)
                self.assertEqual(src_path.parent.resolve(), lock_path.parent.resolve())
                self.assertNotEqual(src_path, lock_path)
                self.assertEqual(dst_path.resolve(), lock_path.resolve())
                observed["staged_ino"] = src_path.stat().st_ino
                observed["staged_bytes"] = src_path.read_bytes()
                observed["staged_mode"] = stat.S_IMODE(src_path.stat().st_mode)
                events.append(("replace", observed["staged_ino"], dst_path.name))
                real_replace(src, dst)

            with (
                contextlib.chdir(workspace),
                mock.patch.dict(os.environ, env, clear=True),
                mock.patch.object(sys, "argv", ["minimum.py", "--refresh"]),
                mock.patch.object(minimum.os, "fsync", record_fsync),
                mock.patch.object(minimum.os, "replace", record_replace),
            ):
                minimum.main()

            staged_ino = observed["staged_ino"]
            replace_index = events.index(("replace", staged_ino, "minimum.lock"))
            self.assertIn(("fsync", staged_ino), events[:replace_index])
            self.assertIn(("fsync", parent_ino), events[replace_index + 1 :])

            after_stat = lock_path.stat()
            self.assertEqual(observed["staged_mode"], 0o644)
            self.assertEqual(lock_path.read_bytes(), observed["staged_bytes"])
            self.assertEqual(after_stat.st_ino, staged_ino)
            self.assertNotEqual(after_stat.st_ino, prior_ino)
            self.assertEqual(stat.S_IMODE(after_stat.st_mode), 0o644)
            self.assertEqual(_resolved_registry_versions(lock_path), [("syn", "2.0.117")])
            self.assertEqual([p.name for p in lock_path.parent.iterdir()], ["minimum.lock"])


if __name__ == "__main__":
    unittest.main()
