"""Build and test a program that uses these crates against this checkout.

Usage: downstream.py [--target-dir <dir>] <checkout> [<command> ...]

Shows before a release what a change here breaks in a program that uses the
crates. The program's last commit is cloned into a temporary directory, its
pins on the crates are moved to the versions in this checkout, and <command>
runs there (default: `cargo test --workspace --all-targets`) after Cargo
resolves the intended local crates. The checkout is only read, and the
test uses the committed files.

Exits with the command's status, or 2 when the program could not be prepared.
"""

import argparse
import json
import re
import subprocess
import sys
import tempfile
import tomllib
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


def patch(scratch, crates):
    """Put `crates` in place of the published ones for a program below `scratch`.

    Cargo also reads the settings of the directories above a project, so the
    program's own files stay out of this.
    """
    settings = scratch / ".cargo"
    settings.mkdir(exist_ok=True)
    (settings / "config.toml").write_text(
        "[patch.crates-io]\n"
        + "".join(
            f"{name} = {{ path = {json.dumps(str(directory))} }}\n"
            for name, (_, directory) in sorted(crates.items())
        ),
        encoding="utf-8",
    )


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


def prepare(checkout, scratch, crates):
    """Clone the program's last commit and point it at the local crates."""
    clone = scratch / checkout.name
    output(["git", "clone", "--quiet", "--no-hardlinks", checkout, clone], scratch)
    moved = {}
    for manifest in output(
        ["git", "ls-files", "-z", "--", "Cargo.toml", "**/Cargo.toml"], clone
    ).split("\0"):
        if not manifest:
            continue
        path = clone / manifest
        # Write only regular manifests in the clone.
        if path.is_symlink():
            continue
        try:
            original = path.read_bytes().decode("utf-8")
            text, found = move_pins(original, crates)
        except (UnicodeDecodeError, tomllib.TOMLDecodeError):
            # Tracked fixtures can contain invalid TOML. Cargo diagnoses invalid
            # manifests that participate in the downstream graph.
            continue
        except OSError as error:
            raise PrepareError(f"{manifest}: {error}") from error
        if text != original:
            try:
                path.write_text(text, encoding="utf-8", newline="")
            except OSError as error:
                raise PrepareError(f"{manifest}: {error}") from error
        moved.update({name: (old, new) for name, old, new in found})
    patch(scratch, crates)
    used = local_dependencies(resolve(clone), crates)
    # Cargo warns of each patch it does not use, on every later call.
    if used != crates.keys():
        patch(scratch, {name: crates[name] for name in used})
        local_dependencies(resolve(clone), crates)
    for name, (old, new) in sorted(moved.items()):
        print(f"{name}: {old} -> {new}", flush=True)
    return clone


def main():
    parser = argparse.ArgumentParser(description=__doc__.partition("\n")[0])
    parser.add_argument("--target-dir", type=Path, help="keep the build here")
    parser.add_argument("checkout", type=Path, help="a Git checkout of the program")
    parser.add_argument("command", nargs=argparse.REMAINDER, help="what to run in it")
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="downstream-") as scratch:
        scratch = Path(scratch).resolve()
        try:
            clone = prepare(options.checkout.resolve(), scratch, local_crates())
        except PrepareError as error:
            print(f"error: {error}", file=sys.stderr)
            return 2
        if options.target_dir:
            settings = scratch / ".cargo" / "config.toml"
            target = json.dumps(str(options.target_dir.resolve()))
            with settings.open("a", encoding="utf-8") as file:
                file.write(f"\n[build]\ntarget-dir = {target}\n")
        return subprocess.run(
            options.command or DEFAULT, cwd=clone, check=False
        ).returncode


if __name__ == "__main__":
    sys.exit(main())
