"""Build libraries and tests against simultaneous direct dependency floors on stable Cargo."""

import argparse
import contextlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import tempfile


def _compatibility_line(parts):
    major, minor, patch = parts + [0] * (3 - len(parts))
    if major > 0:
        return (major,)
    if minor > 0:
        return (0, minor)
    if len(parts) == 3:
        return (0, 0, patch)
    # Cargo treats ^0 and ^0.0 as spanning multiple semver-incompatible lines.
    return None


def _unique_key(name, major, minor, patch, used):
    base = f"{name}-{major}-{minor}-{patch}"
    key = base
    suffix = 2
    while key.replace("-", "_") in used:
        key = f"{base}-{suffix}"
        suffix += 1
    return key


def pins(packages):
    requirements = {}
    for package in packages:
        for dep in package["dependencies"]:
            if dep.get("path"):
                continue
            name = dep["name"]
            req = dep["req"]
            source = dep.get("source") or ""
            match = re.fullmatch(r"\^(\d+(?:\.\d+){0,2})", req)
            if not match or not source.startswith("registry+"):
                raise ValueError(f"Unsupported minimum for {name} {req}")
            parts = list(map(int, match[1].split(".")))
            version = tuple(parts + [0] * (3 - len(parts)))
            line = _compatibility_line(parts)
            entry = requirements.setdefault(
                name, {"source": source, "reqs": [], "lines": {}}
            )
            if entry["source"] != source:
                prev_req = entry["reqs"][0]
                raise ValueError(
                    f"Conflicting registry sources for {name}: "
                    f"{prev_req} ({entry['source']}) and {req} ({source})"
                )
            entry["reqs"].append(req)
            entry["lines"][line] = max(version, entry["lines"].get(line, ()))

    for name, entry in sorted(requirements.items()):
        unique_reqs_list = list(dict.fromkeys(entry["reqs"]))
        if None in entry["lines"]:
            unique_reqs = ", ".join(unique_reqs_list)
            if len(unique_reqs_list) > 1:
                raise ValueError(
                    f"Cannot pin overlapping minimum requirements for {name}: {unique_reqs}"
                )
            raise ValueError(
                f"Unsupported minimum for {name} {unique_reqs}: "
                "a sibling pin cannot span semver-incompatible lines"
            )

    used = {name.replace("-", "_") for name in requirements}
    lines_out = []
    for name, entry in sorted(requirements.items()):
        entries = entry["lines"]
        if len(entries) == 1:
            major, minor, patch = next(iter(entries.values()))
            lines_out.append(
                f'"{name}" = {{ version = "={major}.{minor}.{patch}", default-features = false }}'
            )
        else:
            for major, minor, patch in sorted(entries.values()):
                key = _unique_key(name, major, minor, patch, used)
                used.add(key.replace("-", "_"))
                lines_out.append(
                    f'"{key}" = {{ package = "{name}", version = "={major}.{minor}.{patch}", '
                    "default-features = false }"
                )
    return "\n".join(lines_out)


def _fsync_dir(directory):
    if not hasattr(os, "O_DIRECTORY"):
        return
    dir_fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(dir_fd)
    finally:
        os.close(dir_fd)


def _target_mode(src_file, destination):
    try:
        existing = destination.lstat()
    except FileNotFoundError:
        existing = None
    if existing is not None and stat.S_ISREG(existing.st_mode):
        return stat.S_IMODE(existing.st_mode)
    return stat.S_IMODE(os.fstat(src_file.fileno()).st_mode)


def _replace_file_atomically(source, destination):
    parent = destination.parent
    temp_path = None
    try:
        with source.open("rb") as src_file:
            mode = _target_mode(src_file, destination)
            with tempfile.NamedTemporaryFile(
                mode="wb",
                dir=parent,
                prefix=f".{destination.name}.",
                suffix=".tmp",
                delete=False,
            ) as temp_file:
                temp_path = Path(temp_file.name)
                shutil.copyfileobj(src_file, temp_file)
                if hasattr(os, "fchmod"):
                    os.fchmod(temp_file.fileno(), mode)
                else:
                    os.chmod(temp_path, mode)
                temp_file.flush()
                os.fsync(temp_file.fileno())
        os.replace(temp_path, destination)
        temp_path = None
        _fsync_dir(parent)
    finally:
        if temp_path is not None:
            with contextlib.suppress(OSError):
                temp_path.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--refresh", action="store_true", help="regenerate the minimum lockfile")
    mode.add_argument("--deny", action="store_true", help="check the minimum graph with cargo-deny")
    args = parser.parse_args()
    lock = Path("scripts/minimum.lock")
    command = ["cargo", "metadata", "--no-deps", "--format-version", "1"]
    packages = json.loads(subprocess.check_output(command + ["--locked"]))["packages"]
    constraints = pins(packages)
    # Add a resolver-only member under the workspace's crates/* glob.
    # Keep Cargo.lock and the manifests in the checkout untouched.
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        shutil.copy("Cargo.toml", root)
        shutil.copytree("crates", root / "crates")
        member = root / "crates" / "minimum"
        (member / "src").mkdir(parents=True)
        (member / "src/lib.rs").touch()
        (member / "Cargo.toml").write_text(
            '[package]\nname = "minimum"\nversion = "0.0.0"\nedition = "2024"\n'
            'license.workspace = true\npublish = false\n[dependencies]\n' + constraints + "\n"
        )
        members = json.loads(subprocess.check_output(command, cwd=root))["packages"]
        expected = {package["name"] for package in packages} | {"minimum"}
        if {member["name"] for member in members} != expected:
            raise ValueError("Expected every workspace member and the minimum constraints")
        if args.refresh:
            subprocess.run(["cargo", "generate-lockfile"], cwd=root, check=True)
        else:
            shutil.copy(lock, root / "Cargo.lock")
        if args.deny:
            shutil.copy("deny.toml", root)
            subprocess.run(["cargo", "deny", "--locked", "check"], cwd=root, check=True)
            return
        subprocess.run(
            ["cargo", "build", "--locked", "--workspace", "--tests",
             "--target-dir", str(root / "target")],
            cwd=root, check=True,
        )
        if args.refresh:
            _replace_file_atomically(root / "Cargo.lock", lock)


if __name__ == "__main__":
    main()
