#!/bin/sh
set -eu

default_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
repo_root=${1:-$default_root}

python3 - "$repo_root" <<'PY'
import re
import sys
from pathlib import Path

try:
    import tomllib
except ModuleNotFoundError:
    raise SystemExit("check-readme-releases requires Python 3.11+ (tomllib)")

root = Path(sys.argv[1])
crate = "cw-cli"
readme = root / "README.md"
manifest = root / "crates" / crate / "Cargo.toml"

try:
    with manifest.open("rb") as handle:
        manifest_data = tomllib.load(handle)
except FileNotFoundError:
    raise SystemExit(f"{manifest}: manifest not found")
except tomllib.TOMLDecodeError as exc:
    raise SystemExit(f"{manifest}: invalid TOML: {exc}") from exc

package = manifest_data.get("package", {})
if not isinstance(package, dict):
    raise SystemExit(f"{manifest}: expected a [package] table")
package_name = package.get("name")
package_version = package.get("version")

if package_name != crate:
    raise SystemExit(f"{manifest}: expected package name {crate!r}")
if not isinstance(package_version, str):
    raise SystemExit(f"{manifest}: expected an explicit package version")

rows = [
    line.strip()
    for line in readme.read_text(encoding="utf-8").splitlines()
    if line.strip().startswith(f"| [{crate}](crates/{crate}) |")
]
if len(rows) != 1:
    raise SystemExit(f"{readme}: expected exactly one {crate} row, found {len(rows)}")

cells = [cell.strip() for cell in rows[0].strip("|").split("|")]
if len(cells) != 3:
    raise SystemExit(f"{readme}: expected three cells in the {crate} row")
release = re.fullmatch(
    r"\[(?P<label>[^\]]+)\]\(https://crates\.io/crates/cw-cli/(?P<destination>[^/)]+)\)",
    cells[2],
)
if release is None:
    raise SystemExit(f"{readme}: {crate} release must link to its versioned crates.io page")

label = release.group("label")
destination = release.group("destination")
if label != destination:
    raise SystemExit(f"{readme}: {crate} release label {label!r} differs from URL {destination!r}")

lag_notes = re.findall(
    r"Workspace package is ([^;|]+); published release is ([^;|]+)\.", cells[1]
)
if package_version != label:
    expected = (package_version, label)
    if expected not in lag_notes:
        raise SystemExit(
            f"{readme}: {crate} package is {package_version}, published release is {label}; "
            f"document 'Workspace package is {package_version}; published release is {label}.' "
            "in the row"
        )
if any(note != (package_version, label) for note in lag_notes):
    raise SystemExit(f"{readme}: {crate} release-lag note does not match package and linked versions")

print(f"{crate} README release row matches package {package_version} and crates.io {label}")
PY
