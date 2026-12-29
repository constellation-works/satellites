#!/usr/bin/env python3
"""STD-12 R1 singular-name check entry point.

The Rust layout checks (R12, R13, R16, R19, R21, R22, R26, R27) run through
the vendored shared checker at
docs/standards/STD-12-source-style/checks/source_style.py (invoked by
sh docs/standards/check.sh). This entry point keeps only R1 (`names` mode),
run through scripts/check-singular-names.sh, using helpers in
scripts/source_style/. Every tracked or new `.rs` file is read, apart from a
file whose leading comment block says `@generated`, which STD-12 exempts. Each
breach is printed as file:line: rule: message, and any breach exits 1.

- R1 (`names`): a module, source directory or source file name ending in `s`
  fails unless it is allowed. `examples` and `benches` are allowed only as a
  crate-root directory, where Cargo fixes them. `tests` is allowed as the
  crate-root directory and as a module's unit-test directory and module,
  which STD-02 R19 fixes (`<module>/tests/`, `mod tests;`). Module names are
  read from `mod` declarations, inline or with `#[path]`, as well as from
  paths. ALLOWED_SINGULARS holds singulars that end in `s`.

Known limits, left to review:
- R1 reads names, so it cannot tell an irregular plural (`children`) from a
  singular, nor a plural from a singular ending in `s` outside the allow-list.
"""

import os
import subprocess
import sys
from pathlib import Path

# `python3 -I` leaves the script's directory off sys.path, so add it for the package,
# and write no bytecode cache into the repository.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from source_style.lexer import lex, leading_comments_say_generated  # noqa: E402
from source_style.naming import check_names  # noqa: E402


def tracked_sources():
    listing = subprocess.run(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", "*.rs"],
        check=True,
        capture_output=True,
    ).stdout.decode()
    return sorted(
        path for path in set(listing.split("\0"))
        if path and not path.startswith("target/") and os.path.exists(path)
    )


def main():
    mode = sys.argv[1] if len(sys.argv) > 1 else None
    if len(sys.argv) != 2 or mode != "names":
        print(
            "usage: check-source-style.py names "
            "(layout checks moved to docs/standards/STD-12-source-style/checks/source_style.py)",
            file=sys.stderr,
        )
        return 2

    breaches = []

    def report(path, row, rule, message):
        where = f"{path}:{row}" if row else path
        breaches.append(f"{where}: {rule}: {message}")

    sources = []
    for path in tracked_sources():
        with open(path, encoding="utf-8") as handle:
            text = handle.read()
        lines, _ = lex(text[:-1] if text.endswith("\n") else text)
        if leading_comments_say_generated(lines):
            continue
        sources.append(path)

    check_names(sources, report)

    if breaches:
        print("\n".join(breaches), file=sys.stderr)
        print(f"singular-names: {len(breaches)} breach(es) of STD-12 (R1)", file=sys.stderr)
        return 1
    print(f"singular-names: ok ({len(sources)} files)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
