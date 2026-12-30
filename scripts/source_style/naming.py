"""R1: a module, source directory or source file name is singular."""

import os
import re
from bisect import bisect_right

from .lexer import lex


ALLOWED_SINGULARS = {"macos", "process", "status"}
MOD_DECLARATION = re.compile(r"(?<![\w#])mod\s+(?:r#)?([^\s;{]+)\s*[;{]")


def crate_root(path):
    """The directory of the nearest Cargo.toml above `path`, or None."""
    folder = os.path.dirname(path)
    while folder:
        if os.path.exists(os.path.join(folder, "Cargo.toml")):
            return folder
        folder = os.path.dirname(folder)
    return "." if os.path.exists("Cargo.toml") else None


def plural(name):
    return name.endswith("s") and name not in ALLOWED_SINGULARS


def check_names(paths, report):
    seen = set()
    for path in paths:
        root = crate_root(path)
        if root is None:
            continue
        rel = os.path.relpath(path, root)
        parts = rel.split(os.sep)
        for index, part in enumerate(parts):
            is_file = index == len(parts) - 1
            name = part[:-3] if is_file and part.endswith(".rs") else part
            shown = os.path.join(root, *parts[: index + 1]) + ("" if is_file else "/")
            if shown in seen or not plural(name):
                continue
            seen.add(shown)
            if index == 0 and not is_file and name in ("tests", "examples", "benches"):
                continue
            if index > 0 and not is_file and name == "tests" and parts[0] == "src":
                continue
            report(shown, 0, "R1", "name it in the singular")
        with open(path, encoding="utf-8") as handle:
            lines, _ = lex(handle.read())
        code = "\n".join(line.code_text for line in lines)
        starts = [line.start for line in lines]
        for declared in MOD_DECLARATION.finditer(code):
            name = declared.group(1)
            if name.isidentifier() and plural(name) and name != "tests":
                row = bisect_right(starts, declared.start())
                report(path, row, "R1", f"module `{name}`: name it in the singular")
