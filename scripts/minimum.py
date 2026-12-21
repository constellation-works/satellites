"""Build libraries and tests against simultaneous direct dependency floors on stable Cargo."""

import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


def pins(packages):
    versions = {}
    for package in packages:
        for dep in package["dependencies"]:
            if dep.get("path"):
                continue
            match = re.fullmatch(r"\^(\d+(?:\.\d+){0,2})", dep["req"])
            if not match or not dep["source"].startswith("registry+"):
                raise ValueError(f"Unsupported minimum for {dep['name']} {dep['req']}")
            parts = list(map(int, match[1].split(".")))
            version = tuple(parts + [0] * (3 - len(parts)))
            name = dep["name"]
            versions[name] = max(version, versions.get(name, ()))
    return "\n".join(
        f'"{name}" = {{ version = "={major}.{minor}.{patch}", default-features = false }}'
        for name, (major, minor, patch) in sorted(versions.items())
    )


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
            shutil.copy(root / "Cargo.lock", lock)


if __name__ == "__main__":
    main()
