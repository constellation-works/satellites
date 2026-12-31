"""Build each crate's examples the way a reader of its README does.

Usage: fresh_project.py <directory with the archives `cargo package` wrote>

For every crate with examples, start an empty project outside this workspace,
run the `cargo add` line of the crate's README, copy the examples in and check
that they compile. The kit crates come from the packed archives and everything
else from the registry, so a dependency the README leaves out, or a file the
archive lacks, fails here and not at a reader's.
Use Cargo's target names and keep each source at its original path under
examples/. Targets outside examples/ need a layout the reader check cannot
recreate, so report them as errors.
If a Cargo command fails, skip the rest of that project and report the command
and its exit status or signal, even if Cargo prints no diagnostics.
"""

import json
import os
import re
import shlex
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from example_inventory import example_targets  # noqa: E402

ADD = re.compile(r"^cargo add (.+)$", re.MULTILINE)
VERSION = re.compile(r"-\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$")


def cargo(project, *arguments, target=None):
    """Run Cargo in `project`, raising CalledProcessError if it fails."""
    # A workspace setting of the caller's must not reach the reader's project.
    environment = {
        name: value
        for name, value in os.environ.items()
        if name not in ("CARGO_TARGET_DIR", "RUSTFLAGS")
    }
    if target:
        environment["CARGO_TARGET_DIR"] = str(target)
    subprocess.run(
        ["cargo", *arguments],
        cwd=project,
        env=environment,
        capture_output=True,
        text=True,
        check=True,
    )


def copy_example_tree(crate, project, example_root):
    """Copy every file under examples/ to its original path in `project`.

    A nested example needs the module files beside its entry point, and a
    shared module under examples/ must arrive at its original path too, or
    the reader's build cannot recreate the crate's. A file or directory
    that resolves outside examples/, including through a symlink, is an
    error.
    """
    root = example_root.resolve()
    if not root.is_relative_to(Path(crate).resolve()):
        raise RuntimeError(
            f"examples/ resolves outside the crate: {os.path.relpath(example_root, crate)}"
        )
    pending = [(example_root, frozenset())]
    while pending:
        directory, ancestors = pending.pop()
        resolved = directory.resolve()
        if resolved in ancestors:
            continue
        if not resolved.is_relative_to(root):
            raise RuntimeError(
                "example file resolves outside examples/: "
                f"{os.path.relpath(directory, crate)}"
            )
        for entry in sorted(directory.iterdir(), key=lambda path: path.name):
            if entry.is_dir():
                pending.append((entry, ancestors | {resolved}))
            elif entry.is_file() or entry.is_symlink():
                if not entry.resolve().is_relative_to(root):
                    raise RuntimeError(
                        "example file resolves outside examples/: "
                        f"{os.path.relpath(entry, crate)}"
                    )
                output = project / os.path.relpath(entry, crate)
                output.parent.mkdir(parents=True, exist_ok=True)
                output.write_bytes(entry.read_bytes())


def write_examples(crate, project, targets):
    """Copy the target sources and declare them under their Cargo names."""
    declarations = []
    example_root = crate / "examples"
    validated = []
    for target in targets:
        source = Path(os.path.normpath(target["src_path"]))
        relative = os.path.relpath(source, crate)
        if not (
            source.is_relative_to(example_root) and source.resolve().is_relative_to(example_root)
        ):
            raise RuntimeError(
                f'example {target["name"]} has a source outside examples/: {relative}'
            )
        validated.append((target, relative))
    # Copy the whole examples/ tree, not only each entry point, so the
    # companion files a nested example's modules need travel with it.
    if example_root.is_dir():
        copy_example_tree(crate, project, example_root)
    else:
        for _target, relative in validated:
            output = project / relative
            output.parent.mkdir(parents=True, exist_ok=True)
            output.write_bytes((crate / relative).read_bytes())
    for target, relative in validated:
        declarations.append(
            f'\n[[example]]\nname = {json.dumps(target["name"])}\n'
            f'path = {json.dumps(relative)}\n'
            f'crate-type = {json.dumps(target["crate_types"])}\n'
        )
    return "".join(declarations)


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    archives = sorted(Path(sys.argv[1]).glob("*.crate"))
    if not archives:
        sys.exit(f"no packed crate in {sys.argv[1]}")

    problems = []
    built = 0
    with tempfile.TemporaryDirectory() as scratch:
        scratch = Path(scratch).resolve()
        packed_root = scratch / "packed"
        packed = {}
        for archive in archives:
            with tarfile.open(archive) as crate:
                crate.extractall(packed_root, filter="data")
            name = VERSION.sub("", archive.stem)
            if name in packed:
                sys.exit(f"two versions of {name} in {sys.argv[1]}")
            packed[name] = packed_root / archive.stem
        # Give Cargo a workspace for target discovery even if TMPDIR is
        # itself inside another Cargo workspace.
        members = json.dumps([path.name for path in packed.values()])
        manifest = packed_root / "Cargo.toml"
        manifest.write_text(f'[workspace]\nresolver = "3"\nmembers = {members}\n')
        try:
            inventory = example_targets(manifest)
        except RuntimeError as error:
            sys.exit(str(error))
        patch = "[patch.crates-io]\n" + "".join(
            f"{name} = {{ path = {json.dumps(str(path))} }}\n"
            for name, path in packed.items()
        )
        for name, crate in sorted(packed.items()):
            if name not in inventory:
                problems.append(f"{name}: Cargo metadata did not list the packed crate")
                continue
            examples = inventory[name]
            if not examples:
                continue
            lines = ADD.findall((crate / "README.md").read_text(encoding="utf-8"))
            if not lines:
                problems.append(f"{name}: the README has no `cargo add` line")
                continue
            project = scratch / name
            (project / "src").mkdir(parents=True)
            (project / "src" / "main.rs").write_text("fn main() {}\n")
            try:
                declarations = write_examples(crate, project, examples)
            except (OSError, RuntimeError) as error:
                problems.append(f"{name}: {error}")
                continue
            (project / "Cargo.toml").write_text(
                '[package]\nname = "reader"\nversion = "0.1.0"\nedition = "2024"\n'
                "autoexamples = false\n"
                f"{declarations}\n[workspace]\n\n[dependencies]\n\n{patch}"
            )
            try:
                for line in lines:
                    words = line.split()
                    # `cargo add` looks a name up in the registry, which does not
                    # have an unreleased version: a kit crate is added by its path.
                    kit = [word for word in words if word in packed]
                    rest = [word for word in words if word not in packed]
                    for word in kit:
                        cargo(project, "add", "--quiet", "--path", str(packed[word]))
                    if rest:
                        cargo(project, "add", "--quiet", *rest)
                cargo(project, "check", "--quiet", "--examples", target=scratch / "target")
            except subprocess.CalledProcessError as error:
                if error.returncode < 0:
                    status = f"signal {-error.returncode}"
                else:
                    status = f"exit status {error.returncode}"
                problem = f"{name}: {shlex.join(error.cmd)} failed with {status}"
                if error.stderr:
                    problem += f"\n{error.stderr.rstrip()}"
                problems.append(problem)
                continue
            built += len(examples)
    if problems:
        sys.exit("\n".join(problems))
    print(f"fresh project: {built} examples of {len(packed)} packed crates compile")


if __name__ == "__main__":
    main()
