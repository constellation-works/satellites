"""Read Cargo's example targets for the build and runtime checks."""

import json
import subprocess


def example_targets(manifest):
    """Return the example targets grouped by Cargo package name."""
    command = [
        "cargo", "metadata", "--offline", "--no-deps", "--format-version", "1",
        "--manifest-path", str(manifest),
    ]
    try:
        done = subprocess.run(
            command, cwd=manifest.parent, capture_output=True, text=True, check=True
        )
    except OSError as error:
        raise RuntimeError(f"{manifest}: cannot run cargo metadata: {error}") from error
    except subprocess.CalledProcessError as error:
        detail = f"\n{error.stderr.rstrip()}" if error.stderr else ""
        raise RuntimeError(
            f"{manifest}: cargo metadata failed with status {error.returncode}{detail}"
        ) from error
    return {
        package["name"]: [target for target in package["targets"] if "example" in target["kind"]]
        for package in json.loads(done.stdout)["packages"]
    }
