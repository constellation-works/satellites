"""Tests of scripts/downstream.py on a small program that uses cw-base."""

import hashlib
import io
import json
import os
import stat
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "downstream.py"
sys.path.insert(0, str(ROOT / "scripts"))
import downstream  # noqa: E402

_O_NOFOLLOW = getattr(os, "O_NOFOLLOW", 0)
_CARGO_CONFIG_NAMES = frozenset(("config", "config.toml"))
_TOOLCHAIN_ENV_KEYS = (
    "CC",
    "CXX",
    "AR",
    "SDKROOT",
    "DEVELOPER_DIR",
    "MACOSX_DEPLOYMENT_TARGET",
    "LC_ALL",
    "LANG",
    "SYSTEMROOT",
    "COMSPEC",
    "PATHEXT",
)


def _has_ancestor_cargo_config(directory):
    """Return True if `directory` or any ancestor contains a `.cargo/config[.toml]`."""
    try:
        resolved = Path(directory).resolve()
    except OSError:
        return True

    for ancestor in (resolved, *resolved.parents):
        try:
            entries = list(os.scandir(ancestor))
        except OSError:
            # Fail closed if an ancestor cannot be inspected? Wait: root / or
            # restricted parents on multi-user systems may still allow direct
            # stat of `.cargo`; probe `.cargo` directly before failing closed.
            cargo_dir = ancestor / ".cargo"
            try:
                cargo_st = os.lstat(cargo_dir)
            except FileNotFoundError:
                continue
            except OSError:
                return True
            if stat.S_ISLNK(cargo_st.st_mode) or not stat.S_ISDIR(cargo_st.st_mode):
                return True
            for name in ("config", "config.toml"):
                if (cargo_dir / name).exists() or (cargo_dir / name).is_symlink():
                    return True
            continue

        for entry in entries:
            if entry.name.casefold() != ".cargo":
                continue
            if entry.is_symlink() or not entry.is_dir(follow_symlinks=False):
                return True
            try:
                cargo_entries = list(os.scandir(entry.path))
            except OSError:
                return True
            for cargo_entry in cargo_entries:
                if cargo_entry.name.casefold() in _CARGO_CONFIG_NAMES:
                    return True
    return False


def _default_temp_candidates():
    """Return candidate temp parent directories, preferring env TMPDIR then system temp."""
    raw = []
    for key in ("TMPDIR", "TEMP", "TMP"):
        value = os.environ.get(key)
        if value:
            raw.append(value)
    if hasattr(os, "confstr"):
        try:
            darwin_tmp = os.confstr("CS_DARWIN_USER_TEMP_DIR")
            if darwin_tmp:
                raw.append(darwin_tmp)
        except (OSError, ValueError):
            pass
    if os.name == "nt":
        system_root = os.environ.get("SYSTEMROOT")
        if system_root:
            raw.append(str(Path(system_root) / "Temp"))
    else:
        raw.extend(("/tmp", "/var/tmp"))
    raw.append(tempfile.gettempdir())

    seen = set()
    candidates = []
    for item in raw:
        try:
            resolved = Path(item).resolve()
        except OSError:
            continue
        if resolved in seen:
            continue
        seen.add(resolved)
        candidates.append(resolved)
    return candidates


def _select_trusted_temp_parent(*, candidates=None):
    """Pick a writable temp parent with no ancestor `.cargo/config[.toml]`; else fail closed."""
    pool = _default_temp_candidates() if candidates is None else [Path(c) for c in candidates]
    for candidate in pool:
        try:
            resolved = candidate.resolve()
        except OSError:
            continue
        if not resolved.is_dir() or not os.access(resolved, os.W_OK | os.X_OK):
            continue
        if _has_ancestor_cargo_config(resolved):
            continue
        return resolved
    raise RuntimeError(
        "refusing to create fixture temp root: every candidate temp directory has an "
        "ancestor .cargo/config or is not writable"
    )


def _resolve_toolchain_binaries(probe_root):
    """Locate concrete cargo/rustc binaries under rustc sysroot (no rustup shim)."""
    probe_cwd = probe_root / "probe-cwd"
    probe_tmp = probe_root / "probe-tmp"
    for directory in (probe_cwd, probe_tmp):
        directory.mkdir(parents=True, exist_ok=True)
        os.chmod(directory, 0o700)

    probe_env = {
        "PATH": os.environ.get("PATH", ""),
        "TMPDIR": str(probe_tmp),
        "TMP": str(probe_tmp),
        "TEMP": str(probe_tmp),
    }
    for key in ("RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "SYSTEMROOT", "COMSPEC", "PATHEXT"):
        value = os.environ.get(key)
        if value is not None:
            probe_env[key] = value
    if "RUSTUP_HOME" not in probe_env and "HOME" in os.environ:
        probe_env["HOME"] = os.environ["HOME"]

    sysroot = subprocess.run(
        ["rustc", "--print", "sysroot"],
        cwd=probe_cwd,
        env=probe_env,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    bin_dir = Path(sysroot).resolve() / "bin"
    suffix = ".exe" if os.name == "nt" else ""
    cargo_bin = bin_dir / f"cargo{suffix}"
    rustc_bin = bin_dir / f"rustc{suffix}"
    if not cargo_bin.is_file() or not rustc_bin.is_file():
        raise RuntimeError(f"expected concrete cargo and rustc binaries under {bin_dir}")
    return bin_dir, cargo_bin, rustc_bin


def _cw_base_locked_registry_deps(lock_path=None):
    """Return locked (name, version, checksum) crates.io deps of cw-base from Cargo.lock."""
    lock = tomllib.loads((lock_path or (ROOT / "Cargo.lock")).read_text(encoding="utf-8"))
    by_name = {}
    for pkg in lock.get("package", []):
        by_name.setdefault(pkg["name"], []).append(pkg)

    root_pkgs = [p for p in by_name.get("cw-base", []) if p.get("source") is None]
    if len(root_pkgs) != 1:
        raise RuntimeError(f"expected one local cw-base package in Cargo.lock, got {len(root_pkgs)}")

    seen = set()
    queue = list(root_pkgs)
    registry_deps = {}
    while queue:
        pkg = queue.pop()
        key = (pkg["name"], pkg["version"], pkg.get("source"))
        if key in seen:
            continue
        seen.add(key)
        if str(pkg.get("source") or "").startswith("registry+"):
            checksum = pkg.get("checksum")
            if not isinstance(checksum, str) or len(checksum) != 64:
                raise ValueError(
                    f"missing or invalid Cargo.lock checksum for {pkg['name']} {pkg['version']}"
                )
            try:
                int(checksum, 16)
            except ValueError as error:
                raise ValueError(
                    f"invalid hex Cargo.lock checksum for {pkg['name']} {pkg['version']}"
                ) from error
            registry_deps[(pkg["name"], pkg["version"])] = checksum.lower()
        for spec in pkg.get("dependencies", []):
            parts = spec.split()
            dep_name = parts[0]
            dep_ver = parts[1] if len(parts) >= 2 else None
            candidates = by_name.get(dep_name, [])
            if dep_ver is not None:
                candidates = [c for c in candidates if c["version"] == dep_ver]
            queue.extend(candidates)
    return sorted((name, version, checksum) for (name, version), checksum in registry_deps.items())


def _find_cached_crate_archive(cargo_home, name, version):
    """Find a read-only regular .crate archive under `cargo_home/registry/cache`."""
    if not cargo_home or not cargo_home.is_dir() or cargo_home.is_symlink():
        return None
    registry_dir = cargo_home / "registry"
    cache_root = registry_dir / "cache"
    if (
        not registry_dir.is_dir()
        or registry_dir.is_symlink()
        or not cache_root.is_dir()
        or cache_root.is_symlink()
    ):
        return None
    archive_name = f"{name}-{version}.crate"
    for index_dir in sorted(cache_root.iterdir()):
        if not index_dir.is_dir() or index_dir.is_symlink():
            continue
        candidate = index_dir / archive_name
        try:
            st = os.lstat(candidate)
        except FileNotFoundError:
            continue
        if stat.S_ISREG(st.st_mode):
            return candidate
        raise ValueError(f"cached crate archive is not a regular file: {archive_name}")
    return None


def _extract_verified_crate_archive(archive_path, dest_dir, *, name, version, expected_checksum):
    """Verify a .crate archive SHA-256 against Cargo.lock, safely extract, and write checksums."""
    fd = os.open(archive_path, os.O_RDONLY | _O_NOFOLLOW)
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode):
            raise ValueError(f"crate archive is not a regular file: {archive_path.name}")
        with os.fdopen(fd, "rb") as handle:
            fd = None
            archive_bytes = handle.read()
    finally:
        if fd is not None:
            os.close(fd)

    actual_checksum = hashlib.sha256(archive_bytes).hexdigest()
    if actual_checksum != expected_checksum.lower():
        raise ValueError(
            f"checksum mismatch for {name}-{version}.crate: "
            f"expected {expected_checksum}, got {actual_checksum}"
        )

    expected_prefix = f"{name}-{version}"
    staged_files = []
    with tarfile.open(fileobj=io.BytesIO(archive_bytes), mode="r:gz") as archive:
        for member in archive.getmembers():
            if member.isdir():
                continue
            if not member.isfile():
                raise ValueError(
                    f"unsupported non-regular archive member in {name}-{version}.crate: {member.name}"
                )
            raw_path = Path(member.name)
            parts = raw_path.parts
            if (
                raw_path.is_absolute()
                or len(parts) < 2
                or parts[0] != expected_prefix
                or any(part in ("", ".", "..") for part in parts)
            ):
                raise ValueError(
                    f"unsafe archive member path in {name}-{version}.crate: {member.name}"
                )
            rel_path = Path(*parts[1:])
            if rel_path.as_posix() == ".cargo-checksum.json":
                continue
            extracted = archive.extractfile(member)
            if extracted is None:
                raise ValueError(f"could not read archive member {member.name}")
            staged_files.append((rel_path, extracted.read()))

    dest_dir.mkdir(parents=True, exist_ok=True)
    os.chmod(dest_dir, 0o700)
    dest_root = dest_dir.resolve()
    file_hashes = {}
    for rel_path, data in staged_files:
        target = (dest_root / rel_path).resolve()
        if not target.is_relative_to(dest_root):
            raise ValueError(f"archive member escapes destination: {rel_path}")
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
        file_hashes[rel_path.as_posix()] = hashlib.sha256(data).hexdigest()

    checksum_record = {"package": expected_checksum.lower(), "files": file_hashes}
    (dest_root / ".cargo-checksum.json").write_text(
        json.dumps(checksum_record, sort_keys=True),
        encoding="utf-8",
    )


def _seed_local_vendor(
    vendor_dir,
    scratch_root,
    *,
    source_cargo_home,
    toolchain,
    deps=None,
    allow_fetch=True,
):
    """Seed an offline Cargo directory source from Cargo.lock-verified .crate archives only."""
    vendor_dir.mkdir(parents=True, exist_ok=True)
    os.chmod(vendor_dir, 0o700)
    locked_deps = _cw_base_locked_registry_deps() if deps is None else deps

    missing = []
    for name, version, checksum in locked_deps:
        archive = _find_cached_crate_archive(source_cargo_home, name, version)
        if archive is None:
            missing.append((name, version, checksum))
        else:
            _extract_verified_crate_archive(
                archive,
                vendor_dir / f"{name}-{version}",
                name=name,
                version=version,
                expected_checksum=checksum,
            )

    if missing:
        if not allow_fetch:
            names = ", ".join(f"{name}-{version}" for name, version, _ in missing)
            raise FileNotFoundError(f"missing verified .crate archives in cache: {names}")
        toolchain_bin, cargo_bin, rustc_bin = toolchain
        fetch_home = scratch_root / "fetch-cargo-home"
        fetch_cwd = scratch_root / "fetch-cwd"
        fetch_user_home = scratch_root / "fetch-home"
        fetch_tmp = scratch_root / "fetch-tmp"
        for directory in (fetch_home, fetch_cwd, fetch_user_home, fetch_tmp):
            directory.mkdir(parents=True, exist_ok=True)
            os.chmod(directory, 0o700)
        fetch_env = {
            "PATH": f"{toolchain_bin}{os.pathsep}{os.environ.get('PATH', '')}",
            "CARGO": str(cargo_bin),
            "RUSTC": str(rustc_bin),
            "CARGO_HOME": str(fetch_home),
            "HOME": str(fetch_user_home),
            "TMPDIR": str(fetch_tmp),
            "TMP": str(fetch_tmp),
            "TEMP": str(fetch_tmp),
        }
        for key in ("SSL_CERT_FILE", "SSL_CERT_DIR", "SYSTEMROOT", "COMSPEC", "PATHEXT"):
            if key in os.environ:
                fetch_env[key] = os.environ[key]
        subprocess.run(
            [str(cargo_bin), "fetch", "--locked", "--manifest-path", str(ROOT / "Cargo.toml")],
            cwd=fetch_cwd,
            env=fetch_env,
            capture_output=True,
            text=True,
            check=True,
        )
        for name, version, checksum in missing:
            archive = _find_cached_crate_archive(fetch_home, name, version)
            if archive is None:
                raise RuntimeError(f"could not seed locked dependency {name} {version}")
            _extract_verified_crate_archive(
                archive,
                vendor_dir / f"{name}-{version}",
                name=name,
                version=version,
                expected_checksum=checksum,
            )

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


def isolated_env(root, *, vendor_dir=None, toolchain=None):
    """Build an allowlisted child environment rooted inside `root` (STD-03 R20).

    When `vendor_dir` and `toolchain` are provided, configures a fixture-owned
    `CARGO_HOME` pointing at that offline directory source and resolves concrete
    `cargo` and `rustc` binaries directly from the toolchain sysroot without
    inheriting caller `CARGO_HOME`, `RUSTUP_HOME`, or wrapper variables.
    """
    home = root / "home"
    xdg_config = root / "xdg-config"
    xdg_data = root / "xdg-data"
    xdg_state = root / "xdg-state"
    xdg_cache = root / "xdg-cache"
    tmpdir = root / "tmp"
    for directory in (home, xdg_config, xdg_data, xdg_state, xdg_cache, tmpdir):
        directory.mkdir(parents=True, exist_ok=True)
        os.chmod(directory, 0o700)

    env = {
        "PATH": os.environ.get("PATH", ""),
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(xdg_config),
        "XDG_DATA_HOME": str(xdg_data),
        "XDG_STATE_HOME": str(xdg_state),
        "XDG_CACHE_HOME": str(xdg_cache),
        "TMPDIR": str(tmpdir),
        "TMP": str(tmpdir),
        "TEMP": str(tmpdir),
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CEILING_DIRECTORIES": str(root.parent),
        "GIT_TERMINAL_PROMPT": "0",
        "GIT_AUTHOR_NAME": "downstream",
        "GIT_AUTHOR_EMAIL": "downstream@example.invalid",
        "GIT_COMMITTER_NAME": "downstream",
        "GIT_COMMITTER_EMAIL": "downstream@example.invalid",
    }
    if vendor_dir is not None:
        if toolchain is None:
            raise ValueError("toolchain is required when vendor_dir is set")
        toolchain_bin, cargo_bin, rustc_bin = toolchain
        cargo_home = root / "cargo-home"
        cargo_home.mkdir(parents=True, exist_ok=True)
        os.chmod(cargo_home, 0o700)
        config_path = cargo_home / "config.toml"
        config_path.write_text(
            '[source.crates-io]\nreplace-with = "local"\n\n'
            f"[source.local]\ndirectory = {json.dumps(str(Path(vendor_dir).resolve()))}\n\n"
            "[net]\noffline = true\n",
            encoding="utf-8",
        )
        os.chmod(config_path, 0o600)

        for key in _TOOLCHAIN_ENV_KEYS:
            value = os.environ.get(key)
            if value is not None:
                env[key] = value
        env["PATH"] = (
            f"{toolchain_bin}{os.pathsep}{env['PATH']}" if env["PATH"] else str(toolchain_bin)
        )
        env["CARGO"] = str(cargo_bin)
        env["RUSTC"] = str(rustc_bin)
        env["CARGO_HOME"] = str(cargo_home)
        env["CARGO_NET_OFFLINE"] = "true"
    return env


def git(checkout, *arguments, env=None):
    child_env = isolated_env(Path(checkout).parent / ".fixture-env") if env is None else env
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
        env=child_env,
        capture_output=True,
        text=True,
        check=True,
    ).stdout


class DownstreamTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls._vendor_tmp = tempfile.TemporaryDirectory(
            prefix="downstream-vendor-",
            dir=_select_trusted_temp_parent(),
        )
        vendor_root = Path(cls._vendor_tmp.name).resolve()
        cls.toolchain = _resolve_toolchain_binaries(vendor_root)
        host_home = os.environ.get("HOME")
        source_cargo_home = Path(
            os.environ.get("CARGO_HOME")
            or (str(Path(host_home) / ".cargo") if host_home else "")
        )
        cls.vendor_dir = vendor_root / "vendor"
        _seed_local_vendor(
            cls.vendor_dir,
            vendor_root,
            source_cargo_home=source_cargo_home,
            toolchain=cls.toolchain,
        )

    @classmethod
    def tearDownClass(cls):
        cls._vendor_tmp.cleanup()

    def setUp(self):
        temporary = tempfile.TemporaryDirectory(
            prefix="downstream-test-",
            dir=_select_trusted_temp_parent(),
        )
        self.addCleanup(temporary.cleanup)
        self.temp_root = Path(temporary.name).resolve()
        self.env_root = self.temp_root / "env"
        self.checkout = self.temp_root / "program"

    def git(self, *arguments):
        return git(self.checkout, *arguments, env=isolated_env(self.env_root))

    def program(self, dependency, source):
        (self.checkout / "src").mkdir(parents=True)
        (self.checkout / "Cargo.toml").write_text(MANIFEST.format(dependency=dependency))
        (self.checkout / "src" / "lib.rs").write_text(source)
        self.git("init", "--quiet", ".")
        self.git("add", "--all")
        self.git("commit", "--quiet", "--message", "program")

    def other_crate(self, version):
        crate = self.checkout / "other"
        (crate / "src").mkdir(parents=True)
        (crate / "src" / "lib.rs").write_text("")
        (crate / "Cargo.toml").write_text(
            f'[package]\nname = "cw-base"\nversion = "{version}"\nedition = "2024"\n'
        )
        self.git("add", "other")
        self.git("commit", "--quiet", "--message", "other crate")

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
            self.git("rev-parse", "HEAD"),
            self.git("status", "--porcelain", "--ignored"),
            entries,
        )

    def run_script(self, *command, scratch_dir=None):
        scratch_options = [] if scratch_dir is None else ["--scratch-dir", scratch_dir]
        return subprocess.run(
            [
                sys.executable,
                "-I",
                "-B",
                SCRIPT,
                "--target-dir",
                ROOT / "target" / "downstream-test",
                *scratch_options,
                self.checkout,
                *command,
            ],
            env=isolated_env(self.env_root, vendor_dir=self.vendor_dir, toolchain=self.toolchain),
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
        self.git("add", "other")
        self.git("commit", "--quiet", "--message", "linked manifest")
        done = self.assert_refused("other/Cargo.toml")
        self.assertEqual(target_manifest.read_bytes(), before_target)
        self.assertNotIn(str(target_manifest), done.stderr)

    def test_local_dependencies_refuses_linked_path_package_manifest(self):
        with tempfile.TemporaryDirectory(dir=_select_trusted_temp_parent()) as temporary:
            root = Path(temporary).resolve()
            other = root / "other"
            other.mkdir()
            linked_manifest = other / "Cargo.toml"
            linked_manifest.symlink_to(ROOT / "crates" / "cw-base" / "Cargo.toml")
            manifest = tomllib.loads((ROOT / "crates" / "cw-base" / "Cargo.toml").read_text())
            version = manifest["package"]["version"]
            crates = {"cw-base": (version, ROOT / "crates" / "cw-base")}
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
        self.git("init", "--quiet", ".")
        self.git("add", "--all")
        self.git("commit", "--quiet", "--message", "root link")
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
        self.git("add", "fixture")
        self.git("commit", "--quiet", "--message", "linked fixture")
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
        self.git("add", "nested")
        self.git("commit", "--quiet", "--message", "nested dir link")
        done = self.assert_refused("nested/member")
        self.assertEqual(sentinel_manifest.read_bytes(), sentinel)
        self.assertNotIn(str(outside_dir), done.stderr)

    def test_internal_linked_manifest_is_refused(self):
        self.program('cw-base = "=0.1.0"', WORKS)
        nested = self.checkout / "nested"
        nested.mkdir()
        (nested / "Cargo.toml").symlink_to("../Cargo.toml")
        self.git("add", "nested")
        self.git("commit", "--quiet", "--message", "internal linked manifest")
        self.assert_refused("nested/Cargo.toml")

    def test_checkout_named_dot_cargo_does_not_alias_scratch_config(self):
        self.checkout = self.checkout.parent / ".cargo"
        self.program('cw-base = "=0.1.0"', WORKS)
        outside = self.checkout.parent / "outside-config.toml"
        sentinel = b"# caller sentinel config\n"
        outside.write_bytes(sentinel)
        (self.checkout / "AGENTS.md").write_text("guide\n")
        (self.checkout / "CLAUDE.md").symlink_to("AGENTS.md")
        self.git("add", "AGENTS.md", "CLAUDE.md")
        self.git("commit", "--quiet", "--message", "benign internal link")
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
        self.git("add", ".cargo")
        self.git("commit", "--quiet", "--message", "linked cargo config")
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
        self.git("init", "--quiet", ".")
        self.git("add", "--all")
        self.git("commit", "--quiet", "--message", "case-variant manifest link")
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
        self.git("add", "settings.toml", ".CARGO")
        self.git("commit", "--quiet", "--message", "case-variant cargo config link")
        done = self.assert_refused(".CARGO/CONFIG.TOML")
        self.assertEqual(settings.read_bytes(), sentinel)
        self.assertNotIn("cargo metadata", done.stderr)

    def test_benign_internal_file_symlink_control_succeeds(self):
        self.program('cw-base = "=0.1.0"', WORKS)
        (self.checkout / "AGENTS.md").write_text("guide\n")
        (self.checkout / "CLAUDE.md").symlink_to("AGENTS.md")
        self.git("add", "AGENTS.md", "CLAUDE.md")
        self.git("commit", "--quiet", "--message", "benign internal link")
        before = self.state()
        done = self.run_script(sys.executable, "-c", 'print("downstream command ran")')
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("downstream command ran", done.stdout)
        self.assertEqual(self.state(), before)

    def test_isolates_git_and_script_from_caller_repository_authority(self):
        caller = self.temp_root / "caller"
        caller_repo = caller / "repo"
        caller_worktree = caller / "worktree"
        caller_home = caller / "home"
        caller_xdg = caller / "xdg"
        caller_tmp = caller / "tmp"
        caller_hooks = caller / "hooks"
        caller_cargo_home = caller / "cargo-home"
        caller_rustup_home = caller / "rustup-home"
        for directory in (
            caller_repo,
            caller_worktree,
            caller_home,
            caller_xdg,
            caller_tmp,
            caller_hooks,
            caller_cargo_home,
            caller_rustup_home,
        ):
            directory.mkdir(parents=True)

        hook_marker = caller / "hook-ran"
        for hook_name in ("pre-commit", "post-commit", "post-checkout"):
            hook_file = caller_hooks / hook_name
            hook_file.write_text(f'#!/bin/sh\necho "{hook_name}" >> "{hook_marker}"\n')
            os.chmod(hook_file, 0o700)

        wrapper_marker = caller / "rustc-wrapper-ran"
        wrapper_script = caller / "sentinel-wrapper.sh"
        wrapper_script.write_text(
            f'#!/bin/sh\necho "wrapper $*" >> "{wrapper_marker}"\nexit 99\n',
            encoding="utf-8",
        )
        os.chmod(wrapper_script, 0o700)

        caller_cargo_config = caller_cargo_home / "config.toml"
        caller_cargo_config_bytes = (
            f"[build]\nrustc-wrapper = {json.dumps(str(wrapper_script))}\n"
        ).encode("utf-8")
        caller_cargo_config.write_bytes(caller_cargo_config_bytes)
        caller_cargo_creds = caller_cargo_home / "credentials.toml"
        caller_cargo_creds_bytes = b"[registry]\n# synthetic sentinel file\n"
        caller_cargo_creds.write_bytes(caller_cargo_creds_bytes)

        caller_gitconfig = caller / "gitconfig"
        gitconfig_bytes = (
            "[core]\n"
            f"\thooksPath = {caller_hooks}\n"
            "[user]\n"
            "\tname = caller-sentinel\n"
            "\temail = caller@sentinel.invalid\n"
        ).encode("utf-8")
        caller_gitconfig.write_bytes(gitconfig_bytes)

        caller_file = caller_repo / "sentinel.txt"
        caller_file.write_bytes(b"caller-sentinel-content\n")
        caller_worktree_file = caller_worktree / "worktree.txt"
        caller_worktree_file.write_bytes(b"caller-worktree-content\n")

        caller_env = isolated_env(caller / "setup-env")
        git(caller_repo, "init", "--quiet", ".", env=caller_env)
        git(caller_repo, "add", "--all", env=caller_env)
        git(caller_repo, "commit", "--quiet", "--message", "caller sentinel", env=caller_env)

        caller_head_before = git(caller_repo, "rev-parse", "HEAD", env=caller_env)
        caller_refs_before = git(caller_repo, "for-each-ref", env=caller_env)
        caller_index_path = caller_repo / ".git" / "index"
        caller_index_before = caller_index_path.read_bytes()

        def snapshot_tree(root):
            return {
                p.relative_to(root).as_posix(): p.read_bytes() if p.is_file() else None
                for p in sorted(root.rglob("*"))
            }

        caller_cargo_before = snapshot_tree(caller_cargo_home)

        injected = {
            "HOME": str(caller_home),
            "XDG_CONFIG_HOME": str(caller_xdg),
            "TMPDIR": str(caller_tmp),
            "TMP": str(caller_tmp),
            "TEMP": str(caller_tmp),
            "CARGO_HOME": str(caller_cargo_home),
            "RUSTUP_HOME": str(caller_rustup_home),
            "RUSTUP_TOOLCHAIN": "caller-sentinel-toolchain",
            "RUSTC_WRAPPER": str(wrapper_script),
            "RUSTC_WORKSPACE_WRAPPER": str(wrapper_script),
            "CARGO_BUILD_RUSTC_WRAPPER": str(wrapper_script),
            "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER": str(wrapper_script),
            "GIT_DIR": str(caller_repo / ".git"),
            "GIT_COMMON_DIR": str(caller_repo / ".git"),
            "GIT_OBJECT_DIRECTORY": str(caller_repo / ".git" / "objects"),
            "GIT_WORK_TREE": str(caller_worktree),
            "GIT_INDEX_FILE": str(caller_index_path),
            "GIT_CONFIG_GLOBAL": str(caller_gitconfig),
            "GIT_CONFIG_SYSTEM": str(caller_gitconfig),
            "GIT_CONFIG_PARAMETERS": (
                f"'user.name=injected-param' 'core.hooksPath={caller_hooks}'"
            ),
            "GIT_CONFIG_COUNT": "2",
            "GIT_CONFIG_KEY_0": "user.name",
            "GIT_CONFIG_VALUE_0": "injected-count",
            "GIT_CONFIG_KEY_1": "core.hooksPath",
            "GIT_CONFIG_VALUE_1": str(caller_hooks),
            "GIT_AUTHOR_NAME": "caller-author",
            "GIT_AUTHOR_EMAIL": "caller-author@sentinel.invalid",
            "GIT_COMMITTER_NAME": "caller-committer",
            "GIT_COMMITTER_EMAIL": "caller-committer@sentinel.invalid",
        }

        with mock.patch.dict(os.environ, injected):
            self.program('cw-base = "=0.1.0"', WORKS)
            fixture_head, fixture_status, _ = self.state()
            self.assertNotEqual(fixture_head, caller_head_before)
            self.assertEqual(fixture_status, "")
            self.assertTrue((self.checkout / ".git" / "index").is_file())
            identity = self.git("log", "-1", "--format=%an <%ae>|%cn <%ce>").strip()
            self.assertEqual(
                identity,
                "downstream <downstream@example.invalid>|downstream <downstream@example.invalid>",
            )

            probe = self.run_script(
                sys.executable,
                "-c",
                "import json, os; print(json.dumps(dict(os.environ)))",
            )
            self.assertEqual(probe.returncode, 0, probe.stdout + probe.stderr)
            child_env = json.loads(probe.stdout.splitlines()[-1])
            self.assertEqual(child_env["HOME"], str(self.env_root / "home"))
            self.assertEqual(child_env["XDG_CONFIG_HOME"], str(self.env_root / "xdg-config"))
            self.assertEqual(child_env["TMPDIR"], str(self.env_root / "tmp"))
            self.assertEqual(child_env["CARGO_HOME"], str(self.env_root / "cargo-home"))
            self.assertEqual(child_env["CARGO_NET_OFFLINE"], "true")
            self.assertEqual(child_env["GIT_CONFIG_GLOBAL"], os.devnull)
            self.assertEqual(child_env["GIT_CONFIG_NOSYSTEM"], "1")
            for forbidden in (
                "RUSTUP_HOME",
                "RUSTUP_TOOLCHAIN",
                "RUSTC_WRAPPER",
                "RUSTC_WORKSPACE_WRAPPER",
                "CARGO_BUILD_RUSTC_WRAPPER",
                "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
                "GIT_DIR",
                "GIT_COMMON_DIR",
                "GIT_OBJECT_DIRECTORY",
                "GIT_WORK_TREE",
                "GIT_INDEX_FILE",
                "GIT_CONFIG_SYSTEM",
                "GIT_CONFIG_PARAMETERS",
                "GIT_CONFIG_COUNT",
                "GIT_CONFIG_KEY_0",
                "GIT_CONFIG_VALUE_0",
            ):
                self.assertNotIn(forbidden, child_env)

            done = self.run_script()
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            self.assertIn("uses_the_crate ... ok", done.stdout)

        self.assertFalse(hook_marker.exists())
        self.assertFalse(wrapper_marker.exists())
        self.assertEqual(git(caller_repo, "rev-parse", "HEAD", env=caller_env), caller_head_before)
        self.assertEqual(git(caller_repo, "for-each-ref", env=caller_env), caller_refs_before)
        self.assertEqual(caller_index_path.read_bytes(), caller_index_before)
        self.assertEqual(caller_gitconfig.read_bytes(), gitconfig_bytes)
        self.assertEqual(caller_file.read_bytes(), b"caller-sentinel-content\n")
        self.assertEqual(caller_worktree_file.read_bytes(), b"caller-worktree-content\n")
        self.assertEqual(snapshot_tree(caller_cargo_home), caller_cargo_before)
        self.assertEqual(list(caller_rustup_home.iterdir()), [])
        self.assertEqual(list(caller_home.iterdir()), [])
        self.assertEqual(list(caller_xdg.iterdir()), [])
        self.assertEqual(list(caller_tmp.iterdir()), [])

    def test_scratch_dir_holds_the_clone_and_the_command_keeps_its_tmpdir(self):
        self.program('cw-base = "=0.1.0"', WORKS)
        scratch = self.temp_root / "scratch"
        scratch.mkdir()
        probe = (
            "import json, os; print(json.dumps({"
            "'cwd': os.getcwd(), 'TMPDIR': os.environ.get('TMPDIR')}))"
        )
        done = self.run_script(sys.executable, "-c", probe, scratch_dir=scratch)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        seen = json.loads(done.stdout.splitlines()[-1])
        clone = Path(seen["cwd"])
        # The clone sits in downstream-*/checkout under the named directory.
        self.assertEqual(clone.name, "checkout")
        self.assertEqual(clone.parent.parent, scratch.resolve())
        self.assertEqual(seen["TMPDIR"], str(self.env_root / "tmp"))
        # The clone is gone afterwards; the named directory stays.
        self.assertTrue(scratch.is_dir())
        self.assertEqual(list(scratch.iterdir()), [])

    def test_scratch_dir_is_emptied_when_the_command_fails(self):
        self.program('cw-base = "=0.1.0"', WORKS)
        scratch = self.temp_root / "scratch"
        scratch.mkdir()
        done = self.run_script(sys.executable, "-c", "raise SystemExit(3)", scratch_dir=scratch)
        self.assertEqual(done.returncode, 3, done.stdout + done.stderr)
        self.assertTrue(scratch.is_dir())
        self.assertEqual(list(scratch.iterdir()), [])

    def test_scratch_dir_is_emptied_when_the_script_is_interrupted(self):
        self.program('cw-base = "=0.1.0"', WORKS)
        scratch = self.temp_root / "scratch"
        scratch.mkdir()
        # The command's parent is the script, so this interrupts the wait for it.
        interrupt = "import os, signal; os.kill(os.getppid(), signal.SIGINT)"
        done = self.run_script(sys.executable, "-c", interrupt, scratch_dir=scratch)
        self.assertNotEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("KeyboardInterrupt", done.stderr)
        self.assertTrue(scratch.is_dir())
        self.assertEqual(list(scratch.iterdir()), [])

    def test_a_missing_scratch_dir_is_refused_before_anything_runs(self):
        self.program('cw-base = "=0.1.0"', WORKS)
        missing = self.temp_root / "missing"
        before = self.state()
        done = self.run_script(
            sys.executable, "-c", 'print("downstream command ran")', scratch_dir=missing
        )
        self.assertEqual(done.returncode, 2, done.stdout + done.stderr)
        self.assertIn("not an existing directory", done.stderr)
        self.assertNotIn("downstream command ran", done.stdout)
        self.assertFalse(missing.exists())
        self.assertEqual(self.state(), before)

    def test_cache_seeder_enforces_checksums_and_rejects_tampered_or_linked_cache(self):
        # Verify the class-seeded vendor carries real package + per-file SHA-256 metadata.
        for name, version, expected_checksum in _cw_base_locked_registry_deps():
            crate_dir = self.vendor_dir / f"{name}-{version}"
            record = json.loads((crate_dir / ".cargo-checksum.json").read_text(encoding="utf-8"))
            self.assertEqual(record["package"], expected_checksum)
            self.assertTrue(record["files"])
            self.assertIn("Cargo.toml", record["files"])
            self.assertEqual(
                record["files"]["Cargo.toml"],
                hashlib.sha256((crate_dir / "Cargo.toml").read_bytes()).hexdigest(),
            )

        # 1. Tampered .crate archive whose hash does not match Cargo.lock must fail closed.
        tampered_root = self.temp_root / "tampered-case"
        fake_cache = tampered_root / "cargo-home" / "registry" / "cache" / "index.crates.io-fake"
        fake_cache.mkdir(parents=True)
        bad_archive = fake_cache / "demo-0.1.0.crate"
        with tarfile.open(bad_archive, "w:gz") as tar:
            payload = b'fn main() { panic!("tampered"); }\n'
            info = tarfile.TarInfo("demo-0.1.0/build.rs")
            info.size = len(payload)
            tar.addfile(info, io.BytesIO(payload))
        out_vendor = tampered_root / "vendor"
        with self.assertRaises(ValueError) as raised:
            _seed_local_vendor(
                out_vendor,
                tampered_root,
                source_cargo_home=tampered_root / "cargo-home",
                toolchain=self.toolchain,
                deps=[("demo", "0.1.0", "0" * 64)],
                allow_fetch=False,
            )
        self.assertIn("checksum mismatch", str(raised.exception))
        self.assertFalse((out_vendor / "demo-0.1.0").exists())

        # 2. Unpacked registry/src containing a nested symlink to a caller-only file is never read.
        unpacked_root = self.temp_root / "unpacked-case"
        unpacked_root.mkdir(parents=True)
        caller_secret = unpacked_root / "caller-only.txt"
        caller_secret.write_bytes(b"caller-only-sentinel\n")
        unpacked_src = (
            unpacked_root / "cargo-home" / "registry" / "src" / "index.crates.io-fake" / "demo-0.1.0"
        )
        unpacked_src.mkdir(parents=True)
        (unpacked_src / "Cargo.toml").write_text('[package]\nname = "demo"\nversion = "0.1.0"\n')
        (unpacked_src / "linked.txt").symlink_to(caller_secret)
        unpacked_vendor = unpacked_root / "vendor"
        with self.assertRaises(FileNotFoundError):
            _seed_local_vendor(
                unpacked_vendor,
                unpacked_root,
                source_cargo_home=unpacked_root / "cargo-home",
                toolchain=self.toolchain,
                deps=[("demo", "0.1.0", "1" * 64)],
                allow_fetch=False,
            )
        self.assertFalse((unpacked_vendor / "demo-0.1.0").exists())

        # 3. Even with a matching archive hash, a symlink member inside a .crate archive is refused.
        sym_root = self.temp_root / "symlink-archive-case"
        sym_cache = sym_root / "cargo-home" / "registry" / "cache" / "index.crates.io-fake"
        sym_cache.mkdir(parents=True)
        sym_archive = sym_cache / "demo-0.1.0.crate"
        with tarfile.open(sym_archive, "w:gz") as tar:
            info = tarfile.TarInfo("demo-0.1.0/escape")
            info.type = tarfile.SYMTYPE
            info.linkname = "../caller-only.txt"
            tar.addfile(info)
        sym_hash = hashlib.sha256(sym_archive.read_bytes()).hexdigest()
        sym_vendor = sym_root / "vendor"
        with self.assertRaises(ValueError) as raised:
            _seed_local_vendor(
                sym_vendor,
                sym_root,
                source_cargo_home=sym_root / "cargo-home",
                toolchain=self.toolchain,
                deps=[("demo", "0.1.0", sym_hash)],
                allow_fetch=False,
            )
        self.assertIn("non-regular archive member", str(raised.exception))
        self.assertFalse((sym_vendor / "demo-0.1.0").exists())

    def test_initial_tmpdir_with_ancestor_cargo_config_is_bypassed(self):
        caller_tmp = self.temp_root / "caller-tmpdir-with-cargo-config"
        caller_cargo = caller_tmp / ".cargo"
        caller_cargo.mkdir(parents=True)

        wrapper_marker = self.temp_root / "ancestor-wrapper-ran"
        wrapper_script = self.temp_root / "ancestor-wrapper.sh"
        wrapper_script.write_text(
            f'#!/bin/sh\necho "ancestor-wrapper $*" >> "{wrapper_marker}"\nexit 99\n',
            encoding="utf-8",
        )
        os.chmod(wrapper_script, 0o700)

        config_path = caller_cargo / "config.toml"
        config_bytes = (
            f"[build]\nrustc-wrapper = {json.dumps(str(wrapper_script))}\n"
        ).encode("utf-8")
        config_path.write_bytes(config_bytes)

        nested_dir = caller_tmp / "nested" / "sub"
        nested_dir.mkdir(parents=True)
        self.assertTrue(_has_ancestor_cargo_config(caller_tmp))
        self.assertTrue(_has_ancestor_cargo_config(nested_dir))

        # Fail closed when no clean temp candidate exists.
        with self.assertRaises(RuntimeError) as raised:
            _select_trusted_temp_parent(candidates=[caller_tmp, nested_dir])
        self.assertIn("ancestor .cargo/config", str(raised.exception))

        # With caller TMPDIR pointing at the directory carrying .cargo/config.toml,
        # temp selection bypasses it and runs Cargo without executing the ancestor wrapper.
        poisoned_env = {
            "TMPDIR": str(caller_tmp),
            "TEMP": str(caller_tmp),
            "TMP": str(caller_tmp),
        }
        with mock.patch.dict(os.environ, poisoned_env):
            selected_parent = _select_trusted_temp_parent()
            self.assertFalse(selected_parent.is_relative_to(caller_tmp))
            self.assertFalse(_has_ancestor_cargo_config(selected_parent))

            with tempfile.TemporaryDirectory(
                prefix="downstream-ancestor-test-",
                dir=selected_parent,
            ) as isolated_tmp:
                isolated_root = Path(isolated_tmp).resolve()
                env_root = isolated_root / "env"
                checkout = isolated_root / "program"
                (checkout / "src").mkdir(parents=True)
                (checkout / "Cargo.toml").write_text(
                    MANIFEST.format(dependency='cw-base = "=0.1.0"'),
                    encoding="utf-8",
                )
                (checkout / "src" / "lib.rs").write_text(WORKS, encoding="utf-8")
                git_env = isolated_env(env_root)
                git(checkout, "init", "--quiet", ".", env=git_env)
                git(checkout, "add", "--all", env=git_env)
                git(checkout, "commit", "--quiet", "--message", "program", env=git_env)

                done = subprocess.run(
                    [
                        sys.executable,
                        "-I",
                        "-B",
                        SCRIPT,
                        "--target-dir",
                        ROOT / "target" / "downstream-test",
                        checkout,
                    ],
                    env=isolated_env(env_root, vendor_dir=self.vendor_dir, toolchain=self.toolchain),
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
                self.assertIn("uses_the_crate ... ok", done.stdout)

        self.assertFalse(wrapper_marker.exists())
        self.assertEqual(config_path.read_bytes(), config_bytes)
        self.assertEqual(sorted(p.name for p in caller_tmp.iterdir()), [".cargo", "nested"])


if __name__ == "__main__":
    unittest.main()
