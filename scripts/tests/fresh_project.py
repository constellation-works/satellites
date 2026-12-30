"""Build each crate's examples the way a reader of its README does.

Usage: fresh_project.py <directory with the archives `cargo package` wrote>

For every crate with examples, start an empty project outside this workspace,
run the `cargo add` line of the crate's README, copy the examples in and check
that they compile. The kit crates come from the packed archives and everything
else from the registry, so a dependency the README leaves out, or a file the
archive lacks, fails here and not at a reader's.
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
        packed = {}
        for archive in archives:
            with tarfile.open(archive) as crate:
                crate.extractall(scratch / "packed", filter="data")
            name = VERSION.sub("", archive.stem)
            if name in packed:
                sys.exit(f"two versions of {name} in {sys.argv[1]}")
            packed[name] = scratch / "packed" / archive.stem
        patch = "[patch.crates-io]\n" + "".join(
            f"{name} = {{ path = {json.dumps(str(path))} }}\n"
            for name, path in packed.items()
        )
        for name, crate in sorted(packed.items()):
            examples = sorted((crate / "examples").glob("*.rs"))
            if not examples:
                continue
            lines = ADD.findall((crate / "README.md").read_text(encoding="utf-8"))
            if not lines:
                problems.append(f"{name}: the README has no `cargo add` line")
                continue
            project = scratch / name
            (project / "src").mkdir(parents=True)
            (project / "src" / "main.rs").write_text("fn main() {}\n")
            (project / "Cargo.toml").write_text(
                '[package]\nname = "reader"\nversion = "0.1.0"\nedition = "2024"\n\n'
                f"[dependencies]\n\n{patch}"
            )
            (project / "examples").mkdir()
            for example in examples:
                (project / "examples" / example.name).write_bytes(example.read_bytes())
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
