"""Build and test a program that uses these crates against this checkout.

Usage: downstream.py [--target-dir <dir>] <checkout> [<command> ...]

Shows before a release what a change here breaks in a program that uses the
crates. The program's last commit is cloned into a temporary directory, its
pins on the crates are moved to the versions in this checkout, and <command>
runs there (default: `cargo test --workspace --all-targets`). The checkout
itself is only read: uncommitted work in it is not tested, and nothing in it
changes.

Exits with the command's status, or 2 when the program could not be prepared.
"""

import argparse
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT = ["cargo", "test", "--workspace", "--all-targets"]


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


def move_pins(text, crates):
    """Set each requirement on a local crate to its local version.

    Returns the new manifest text and the (name, old, new) of each one. Only a
    requirement written on one line is known: `name = "<req>"`, or a table
    with `version = "<req>"`.
    """
    moved = []

    def replace(match):
        name = match["name"]
        if name not in crates:
            return match[0]
        version = crates[name][0]
        moved.append((name, match["req"], version))
        return f"{match['head']}={version}{match['tail']}"

    pattern = re.compile(
        r'^(?P<head>(?P<name>[A-Za-z0-9_-]+)\s*=\s*(?:\{.*?\bversion\s*=\s*)?")'
        r'(?P<req>[^"\n]*)(?P<tail>")',
        re.MULTILINE,
    )
    return pattern.sub(replace, text), moved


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
    """Bring the program's lock file up to date; return its packages."""
    text = output(["cargo", "metadata", "--format-version", "1"], clone)
    return json.loads(text)["packages"]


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
        text, found = move_pins(path.read_text(encoding="utf-8"), crates)
        path.write_text(text, encoding="utf-8")
        moved.update({name: (old, new) for name, old, new in found})
    if not moved:
        raise PrepareError(f"{checkout} names none of these crates in a Cargo.toml")
    patch(scratch, crates)
    packages = resolve(clone)
    fetched = sorted(
        package["name"]
        for package in packages
        if package["name"] in crates and package["source"] is not None
    )
    if fetched:
        raise PrepareError(
            f"still taken from the registry: {', '.join(fetched)}. The program, or a "
            "crate it uses, asks for a version this checkout does not have"
        )
    # Cargo warns of each patch it does not use, on every later call.
    used = {package["name"] for package in packages}
    patch(scratch, {name: crates[name] for name in crates.keys() & used})
    resolve(clone)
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
