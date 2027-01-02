"""Build and test a program that uses these crates against this checkout.

Usage: downstream.py [--target-dir <dir>] [--scratch-dir <dir>] <checkout> [<command> ...]

Shows before a release what a change here breaks in a program that uses the
crates. The program's last commit is cloned into a temporary directory, its
pins on the crates are moved to the versions in this checkout, and <command>
runs there (default: `cargo test --workspace --all-targets`) after Cargo
resolves the intended local crates. The checkout is only read, and the
test uses the committed files.

--scratch-dir makes that temporary directory inside an existing <dir> instead
of the system temporary directory. <command> keeps the caller's environment,
TMPDIR included.

Exits with the command's status, or 2 when the program could not be prepared.
"""

import argparse
import json
import os
import re
import secrets
import stat
import subprocess
import sys
import tempfile
import tomllib
import unicodedata
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT = ["cargo", "test", "--workspace", "--all-targets"]
DEPENDENCY_KINDS = ("dependencies", "dev-dependencies", "build-dependencies")
DECLARATION = re.compile(r"""^[ \t]*(?P<key>[\w-]+|"[\w-]+"|'[\w-]+')[ \t]*=""")
QUOTED_VALUE = re.compile(r'"(?:[^"\\\r\n]|\\.)*"' r"|'[^'\r\n]*'")


class PrepareError(Exception):
    """The program could not be set up; says why."""


def output(arguments, cwd):
    done = subprocess.run(
        arguments, cwd=cwd, capture_output=True, text=True, check=False
    )
    if done.returncode:
        raise PrepareError(f"{' '.join(map(str, arguments))}: {done.stderr.strip()}")
    return done.stdout


def local_crates():
    """This checkout's published crates: name -> (version, directory)."""
    metadata = json.loads(
        output(
            ["cargo", "metadata", "--no-deps", "--locked", "--format-version", "1"],
            ROOT,
        )
    )
    return {
        package["name"]: (package["version"], Path(package["manifest_path"]).parent)
        for package in metadata["packages"]
        if package["publish"] != []
    }


def dependency_tables(manifest):
    """Yield Cargo dependency tables in package, target and workspace scopes."""
    targets = manifest.get("target")
    scopes = [manifest]
    if isinstance(targets, dict):
        scopes.extend(targets.values())
    for scope in scopes:
        if not isinstance(scope, dict):
            continue
        for kind in DEPENDENCY_KINDS:
            table = scope.get(kind)
            if isinstance(table, dict):
                yield table
    workspace = manifest.get("workspace")
    if isinstance(workspace, dict) and isinstance(workspace.get("dependencies"), dict):
        yield workspace["dependencies"]


def move_pins(text, crates):
    """Rewrite single-line short and inline requirements on crates.io crates."""
    # Keep floats comparable across parses, including TOML's NaN values.
    def parse(content):
        return tomllib.loads(content, parse_float=lambda value: (value,))

    manifest = parse(text)
    tables = list(dependency_tables(manifest))
    lines = text.splitlines(keepends=True)
    moved = []
    for index, line in enumerate(lines):
        declaration = DECLARATION.match(line)
        if declaration is None:
            continue
        key = declaration["key"].strip("\"'")
        for table in tables:
            spec = table.get(key)
            if isinstance(spec, str):
                name, old, parent, field = key, spec, table, key
            elif isinstance(spec, dict) and not {
                "path", "git", "registry", "registry-index", "workspace"
            }.intersection(spec):
                name = spec.get("package", key)
                old, parent, field = spec.get("version"), spec, "version"
            else:
                continue
            if not isinstance(name, str) or name not in crates or not isinstance(old, str):
                continue
            version = crates[name][0]
            new = f"={version}"
            if old == new:
                continue

            # A matching string can be in a feature, metadata or multiline
            # value. Accept the edit only if TOML confirms the expected change.
            for quoted in QUOTED_VALUE.finditer(line, declaration.end()):
                literal = quoted[0][1:-1]
                if literal != old and "\\" not in literal:
                    continue
                start, end = quoted.span()
                lines[index] = line[:start + 1] + new + line[end - 1:]
                parent[field] = new
                try:
                    matches = parse("".join(lines)) == manifest
                except tomllib.TOMLDecodeError:
                    matches = False
                if matches:
                    moved.append((name, old, version))
                    break
                lines[index] = line
                parent[field] = old
            else:
                continue
            break
    return "".join(lines), moved


_O_NOFOLLOW = getattr(os, "O_NOFOLLOW", 0)
_O_DIRECTORY = getattr(os, "O_DIRECTORY", 0)
_MAX_SYMLINK_DEPTH = 40
_RESERVED_MANIFEST_NAMES = frozenset(("cargo.toml", "cargo.lock"))


def _fold_segment(segment):
    """Normalize a path segment for case- and Unicode-normalization-insensitive checks."""
    return unicodedata.normalize("NFC", segment).casefold()


def _is_manifest_name(name):
    return _fold_segment(name) == "cargo.toml"


def _is_reserved_manifest_name(name):
    return _fold_segment(name) in _RESERVED_MANIFEST_NAMES


def _has_cargo_config_dir(parts):
    return any(_fold_segment(part) == ".cargo" for part in parts)


def _open_dir_nofollow(path, *, dir_fd=None, label=None):
    """Open an existing directory without following symlinks."""
    name = label or str(path)
    try:
        fd = os.open(
            path,
            os.O_RDONLY | _O_DIRECTORY | _O_NOFOLLOW,
            dir_fd=dir_fd,
        )
    except OSError as error:
        raise PrepareError(f"unsupported directory layout: {name}: {error}") from error
    try:
        st = os.fstat(fd)
        if not stat.S_ISDIR(st.st_mode):
            raise PrepareError(f"expected a directory: {name}")
    except Exception:
        os.close(fd)
        raise
    return fd


def _write_file_atomic_nofollow(dir_fd, filename, content, *, mode, label):
    """Write `content` atomically inside `dir_fd` without following symlinks."""
    try:
        existing = os.lstat(filename, dir_fd=dir_fd)
    except FileNotFoundError:
        existing = None
    except OSError as error:
        raise PrepareError(f"{label}: {error}") from error
    if existing is not None and not stat.S_ISREG(existing.st_mode):
        raise PrepareError(f"target is not a regular file: {label}")

    tmp_name = f".{filename}.tmp.{os.getpid()}.{secrets.token_hex(6)}"
    try:
        tmp_fd = os.open(
            tmp_name,
            os.O_WRONLY | os.O_CREAT | os.O_EXCL | _O_NOFOLLOW,
            mode,
            dir_fd=dir_fd,
        )
    except OSError as error:
        raise PrepareError(f"{label}: {error}") from error
    try:
        with os.fdopen(tmp_fd, "wb") as handle:
            handle.write(content)
            handle.flush()
        os.replace(tmp_name, filename, src_dir_fd=dir_fd, dst_dir_fd=dir_fd)
    except Exception as error:
        try:
            os.unlink(tmp_name, dir_fd=dir_fd)
        except OSError:
            pass
        if isinstance(error, PrepareError):
            raise
        raise PrepareError(f"{label}: {error}") from error


def _reject_symlink_layout(clone_root, link_path, rel_path):
    """Refuse symlinks that escape the clone or target manifests, config, or dirs."""
    rel_text = rel_path.as_posix()
    if _is_reserved_manifest_name(rel_path.name) or _has_cargo_config_dir(rel_path.parts):
        raise PrepareError(f"unsupported symlink in checkout: {rel_text}")

    current = link_path
    for _ in range(_MAX_SYMLINK_DEPTH):
        try:
            target = os.readlink(current)
        except OSError as error:
            raise PrepareError(f"unreadable symlink in checkout: {rel_text}: {error}") from error
        if os.path.isabs(target):
            raise PrepareError(f"unsupported symlink outside clone: {rel_text}")
        candidate = Path(os.path.normpath(current.parent / target))
        if not candidate.is_relative_to(clone_root):
            raise PrepareError(f"unsupported symlink outside clone: {rel_text}")
        candidate_rel = candidate.relative_to(clone_root)
        if (
            candidate_rel == Path(".")
            or _is_reserved_manifest_name(candidate_rel.name)
            or _has_cargo_config_dir(candidate_rel.parts)
        ):
            raise PrepareError(f"unsupported symlink layout in checkout: {rel_text}")
        prefix = clone_root
        for segment in candidate_rel.parts[:-1]:
            prefix = prefix / segment
            try:
                prefix_st = os.lstat(prefix)
            except FileNotFoundError:
                return
            except OSError as error:
                raise PrepareError(f"unreadable symlink target in checkout: {rel_text}: {error}") from error
            if stat.S_ISLNK(prefix_st.st_mode):
                raise PrepareError(f"unsupported symlink layout in checkout: {rel_text}")
        try:
            st = os.lstat(candidate)
        except FileNotFoundError:
            return
        except OSError as error:
            raise PrepareError(f"unreadable symlink target in checkout: {rel_text}: {error}") from error
        if stat.S_ISDIR(st.st_mode):
            raise PrepareError(f"unsupported directory symlink in checkout: {rel_text}")
        if not stat.S_ISLNK(st.st_mode):
            return
        current = candidate
    raise PrepareError(f"unsupported symlink loop in checkout: {rel_text}")


def _validate_clone_tree(clone):
    """Reject unsupported link layouts before reading, editing, or running Cargo.

    Returns the tracked regular manifest paths inside `clone` (matching
    `Cargo.toml` case-insensitively).
    """
    clone_root = clone.resolve()
    manifests = []
    staged = output(["git", "ls-files", "--stage", "-z"], clone)
    for record in staged.split("\0"):
        if not record:
            continue
        meta, _, rel_text = record.partition("\t")
        if not rel_text:
            continue
        mode = meta.split(" ", 1)[0]
        rel = Path(rel_text)
        if rel.is_absolute() or ".." in rel.parts:
            raise PrepareError(f"unsupported path in checkout: {rel_text}")
        if _is_reserved_manifest_name(rel.name) and mode not in ("100644", "100755"):
            raise PrepareError(f"unsupported linked or non-regular manifest: {rel_text}")
        if _has_cargo_config_dir(rel.parts) and mode == "120000":
            raise PrepareError(f"unsupported symlink in checkout: {rel_text}")
        if _is_manifest_name(rel.name):
            manifests.append(rel_text)

    stack = [clone_root]
    while stack:
        directory = stack.pop()
        try:
            entries = list(os.scandir(directory))
        except OSError as error:
            raise PrepareError(f"failed to inspect clone directory: {error}") from error
        for entry in entries:
            entry_path = Path(entry.path)
            rel = entry_path.relative_to(clone_root)
            if rel.parts == (".git",):
                continue
            if entry.is_symlink():
                _reject_symlink_layout(clone_root, entry_path, rel)
            elif entry.is_dir(follow_symlinks=False):
                stack.append(entry_path)
            elif _is_reserved_manifest_name(rel.name) and not entry.is_file(follow_symlinks=False):
                raise PrepareError(f"manifest is not a regular file: {rel.as_posix()}")
    return manifests


def _rewrite_clone_manifest(clone_root, manifest_rel, crates):
    """Read and rewrite a regular manifest inside `clone_root` via dir_fd + O_NOFOLLOW."""
    rel = Path(manifest_rel)
    if rel.is_absolute() or ".." in rel.parts or not rel.parts or not _is_manifest_name(rel.name):
        raise PrepareError(f"unsupported manifest path: {manifest_rel}")

    opened_dirs = []
    try:
        current_fd = _open_dir_nofollow(clone_root, label="clone")
        opened_dirs.append(current_fd)
        for segment in rel.parts[:-1]:
            current_fd = _open_dir_nofollow(segment, dir_fd=current_fd, label=manifest_rel)
            opened_dirs.append(current_fd)
        parent_fd = current_fd

        try:
            fd = os.open(rel.name, os.O_RDONLY | _O_NOFOLLOW, dir_fd=parent_fd)
        except OSError as error:
            raise PrepareError(f"{manifest_rel}: {error}") from error
        try:
            st = os.fstat(fd)
            if not stat.S_ISREG(st.st_mode):
                raise PrepareError(f"manifest is not a regular file: {manifest_rel}")
            with os.fdopen(fd, "rb") as handle:
                fd = None
                raw = handle.read()
        finally:
            if fd is not None:
                os.close(fd)

        try:
            original = raw.decode("utf-8")
            text, found = move_pins(original, crates)
        except (UnicodeDecodeError, tomllib.TOMLDecodeError):
            # Tracked fixtures can contain invalid TOML. Cargo diagnoses invalid
            # manifests that participate in the downstream graph.
            return []

        if text != original:
            _write_file_atomic_nofollow(
                parent_fd,
                rel.name,
                text.encode("utf-8"),
                mode=stat.S_IMODE(st.st_mode),
                label=manifest_rel,
            )
        return found
    finally:
        for fd in reversed(opened_dirs):
            os.close(fd)


def patch(scratch, crates, target_dir=None):
    """Put `crates` in place of the published ones for a program below `scratch`.

    Cargo also reads the settings of the directories above a project, so the
    program's own files stay out of this.
    """
    scratch_root = Path(scratch).resolve()
    scratch_fd = _open_dir_nofollow(scratch_root, label="scratch")
    settings_fd = None
    try:
        try:
            os.mkdir(".cargo", 0o700, dir_fd=scratch_fd)
        except FileExistsError:
            pass
        except OSError as error:
            raise PrepareError(f"scratch/.cargo: {error}") from error
        settings_fd = _open_dir_nofollow(".cargo", dir_fd=scratch_fd, label="scratch/.cargo")
        body = (
            "[patch.crates-io]\n"
            + "".join(
                f"{name} = {{ path = {json.dumps(str(directory))} }}\n"
                for name, (_, directory) in sorted(crates.items())
            )
        )
        if target_dir is not None:
            target = json.dumps(str(Path(target_dir).resolve()))
            body += f"\n[build]\ntarget-dir = {target}\n"
        _write_file_atomic_nofollow(
            settings_fd,
            "config.toml",
            body.encode("utf-8"),
            mode=0o600,
            label="scratch/.cargo/config.toml",
        )
    finally:
        if settings_fd is not None:
            os.close(settings_fd)
        os.close(scratch_fd)


def resolve(clone):
    """Bring the program's lock file up to date; return the resolved graph."""
    text = output(["cargo", "metadata", "--format-version", "1"], clone)
    return json.loads(text)


def local_dependencies(graph, crates):
    """Require every matching package to come from its intended crate directory."""
    dependencies = {
        dependency
        for node in graph["resolve"]["nodes"]
        for dependency in node["dependencies"]
    }
    used = set()
    mismatches = []
    for package in graph["packages"]:
        name = package["name"]
        if name not in crates:
            continue
        version, directory = crates[name]
        manifest = Path(package["manifest_path"])
        # Cargo loads sources relative to the package directory, even when
        # its Cargo.toml is a symlink to a manifest in another directory.
        actual = manifest.parent.resolve() / manifest.name
        expected = directory.resolve() / "Cargo.toml"
        source = package["source"]
        if source is not None or actual != expected or package["version"] != version:
            mismatches.append(
                f"{name} {package['version']} from {source or actual}; "
                f"expected {version} at {expected}"
            )
        elif package["id"] in dependencies:
            used.add(name)
    if mismatches:
        raise PrepareError(
            "resolved packages do not match this checkout:\n"
            + "\n".join(sorted(mismatches))
        )
    if not used:
        raise PrepareError("the resolved graph contains no dependency from this checkout")
    return used


def prepare(checkout, scratch, crates, *, target_dir=None):
    """Clone the program's last commit and point it at the local crates."""
    scratch_root = Path(scratch).resolve()
    clone = scratch_root / "checkout"
    output(["git", "clone", "--quiet", "--no-hardlinks", checkout, clone], scratch_root)
    manifests = _validate_clone_tree(clone)
    moved = {}
    for manifest in manifests:
        found = _rewrite_clone_manifest(clone, manifest, crates)
        moved.update({name: (old, new) for name, old, new in found})
    patch(scratch_root, crates, target_dir=target_dir)
    used = local_dependencies(resolve(clone), crates)
    # Cargo warns of each patch it does not use, on every later call.
    if used != crates.keys():
        patch(scratch_root, {name: crates[name] for name in used}, target_dir=target_dir)
        local_dependencies(resolve(clone), crates)
    for name, (old, new) in sorted(moved.items()):
        print(f"{name}: {old} -> {new}", flush=True)
    return clone


def main():
    parser = argparse.ArgumentParser(description=__doc__.partition("\n")[0])
    parser.add_argument("--target-dir", type=Path, help="keep the build here")
    parser.add_argument(
        "--scratch-dir",
        type=Path,
        help="make the clone's temporary directory inside this existing directory",
    )
    parser.add_argument("checkout", type=Path, help="a Git checkout of the program")
    parser.add_argument("command", nargs=argparse.REMAINDER, help="what to run in it")
    options = parser.parse_args()
    target_dir = options.target_dir.resolve() if options.target_dir else None
    scratch_parent = options.scratch_dir.resolve() if options.scratch_dir else None
    if scratch_parent is not None and not scratch_parent.is_dir():
        print(f"error: not an existing directory: {scratch_parent}", file=sys.stderr)
        return 2
    try:
        # Only the clone's directory moves; the command inherits the caller's
        # environment, TMPDIR included.
        scratch_context = tempfile.TemporaryDirectory(prefix="downstream-", dir=scratch_parent)
    except OSError as error:
        print(f"error: cannot create a temporary directory: {error}", file=sys.stderr)
        return 2
    with scratch_context as scratch:
        scratch = Path(scratch).resolve()
        try:
            clone = prepare(
                options.checkout.resolve(),
                scratch,
                local_crates(),
                target_dir=target_dir,
            )
        except PrepareError as error:
            print(f"error: {error}", file=sys.stderr)
            return 2
        return subprocess.run(
            options.command or DEFAULT, cwd=clone, check=False
        ).returncode


if __name__ == "__main__":
    sys.exit(main())
