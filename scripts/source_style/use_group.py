"""R16: a `use` imports from one module. R27: `use` items form four groups, in order."""

import re

from source_style.blank_line import MOD_HEAD, USE_HEAD, units


USE_START = re.compile(r"(?:^|(?<=[;{}\]]))\s*(?:pub(?:\([^)]*\))?\s+)?use\s")
PUBLIC = re.compile(r"^pub\b")
TEST_FEATURE = re.compile(r"\bfeature\s*=\s*\"test-support\"")
INSIDE_ROOTS = ("crate", "super", "self")

# The four groups of R27, in the order they must appear.
GROUPS = ("outside-crate", "inside-crate", "re-export", "test-support re-export")
ORDER = "outside the crate, inside the crate, re-exports, test-support re-exports"


def check_use_groups(path, lines, report):
    check_use_modules(path, lines, report)
    check_use_order(path, lines, 0, len(lines), 0, report)


def check_use_modules(path, lines, report):
    for row, line in enumerate(lines):
        code = line.code_text
        for found in USE_START.finditer(code):
            statement = code[found.end() :]
            cursor = row
            while ";" not in statement and cursor + 1 < len(lines):
                cursor += 1
                statement += " " + lines[cursor].code_text
            statement = statement.split(";", 1)[0]
            brace = statement.find("{")
            if brace != -1 and "::" in statement[brace:]:
                report(path, row + 1, "R16", "a use brace group holds a path; one use per module")


def check_use_order(path, lines, begin, end, depth, report):
    """R27 over the `use` items of one module scope, then of each inline module in it."""
    found = list(units(lines, begin, end, depth))
    children = set()
    for _, _, _, head in found:
        declaration = MOD_HEAD.match(head)
        if declaration:
            children.add(declaration.group(4))
    previous = None  # (group, last row)
    for unit_start, head_row, unit_end, head in found:
        declaration = MOD_HEAD.match(head)
        if declaration and declaration.group(5) == "{":
            for row in range(head_row, unit_end + 1):
                if lines[row].end_depth == depth + 1 and "{" in lines[row].code_text:
                    check_use_order(path, lines, row + 1, unit_end + 1, depth + 1, report)
                    break
            continue
        if not USE_HEAD.match(head):
            continue
        group = classify(lines, unit_start, head_row, head, children)
        if previous is not None:
            check_pair(path, lines, previous, (group, unit_start), report)
        previous = (group, unit_end)


def check_pair(path, lines, previous, current, report):
    before, last = previous
    group, row = current
    separated = any(between.is_blank() for between in lines[last + 1 : row])
    if group < before:
        message = (
            f"{GROUPS[group]} import follows {GROUPS[before]} imports; the groups run {ORDER}"
        )
    elif group > before and not separated:
        message = (
            f"{GROUPS[before]} and {GROUPS[group]} imports share a run; "
            "separate each group with a blank line"
        )
    elif group == before and separated:
        message = f"{GROUPS[group]} imports are split by a blank line; one group is one run"
    else:
        return
    report(path, row + 1, "R27", message)


def classify(lines, unit_start, head_row, head, children):
    """The R27 group index of the `use` item whose head sits on `head_row`."""
    attributes = " ".join(line.text for line in lines[unit_start : head_row + 1])
    if PUBLIC.match(head):
        return 3 if TEST_FEATURE.search(attributes) else 2
    path = USE_HEAD.sub("", head, count=1).strip().lstrip(":")
    first = re.match(r"[A-Za-z_][A-Za-z0-9_]*|r#[A-Za-z_][A-Za-z0-9_]*", path)
    root = first.group(0) if first else ""
    inside = root in INSIDE_ROOTS or root in children
    return 1 if inside and not head.lstrip().startswith("use ::") else 0
