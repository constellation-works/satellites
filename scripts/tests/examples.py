"""Run the crates' examples as a reader would, under the umasks in common use.

Usage: examples.py <directory of built examples>

Each example has to end well and print the text named here under umask 022 and
under 002, the default on Debian and Ubuntu. An example this file does not name
fails the check, so a new one is either run or left out with a reason.
"""

import json
import os
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from example_inventory import example_targets  # noqa: E402

UMASKS = (0o022, 0o002)
DEADLINE = 60
ROOT = Path(__file__).resolve().parents[2]


def mcp_session(*amounts):
    """Standard input for tool_pair: a handshake, then one tally_add per amount."""
    calls = [
        {
            "id": number,
            "method": "tools/call",
            "params": {"name": "tally_add", "arguments": {"amount": amount}},
        }
        for number, amount in enumerate(amounts, start=2)
    ]
    return "".join(
        json.dumps({"jsonrpc": "2.0", **message}) + "\n"
        for message in (
            {
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": {"name": "examples", "version": "1"},
                },
            },
            {"method": "notifications/initialized"},
            *calls,
        )
    )


MCP_SESSION = mcp_session(2)
# The server runs calls concurrently, so the order of the two adds is not
# fixed. In either order one add reaches the largest tally and the other is
# refused.
MCP_OVERFLOW = mcp_session(2**64 - 1, 2**64 - 1)

# (crate, example) -> (arguments, standard input, text its output holds)
RUN = {
    ("cw-app", "command_pair"): ([], "", "tally: 5"),
    ("cw-app", "itemized"): ([], "", 'record tag Success target=Some("n-3")'),
    ("cw-base", "unit_error"): ([], "", "[queue_full]"),
    ("cw-cli", "note"): (["list"], "", "Groceries for the week"),
    ("cw-fs", "private_store"): ([], "", "config.json: 16 bytes"),
    ("cw-git", "read_commit"): ([str(ROOT)], "", "File Cargo.toml"),
    ("cw-mcp", "tool_pair"): ([], MCP_SESSION, '{\\"tally\\":2}'),
    ("cw-redact", "mask"): ([], "", "before [REDACTED:example] after"),
    ("cw-sqlite", "note_store"): ([], "", "quick_check: ok"),
    ("cw-supervise", "run_with_deadline"): ([], "", "hung: timed out"),
    ("cw-testkit", "isolated_child"): ([], "", "greeting=hello"),
}

# More runs of examples named above, each with variables set:
# (crate, example, variables, text its output holds)
WITH_VARIABLES = (
    # Two below the largest tally: adding 2 reaches it, adding 3 is refused.
    (
        "cw-app",
        "command_pair",
        {"TALLY_START": str(2**64 - 3)},
        f"""\
tally: {2**64 - 1}
error[tally_zero]: cannot add zero
error[tally_overflow]: adding 3 to {2**64 - 1} passes the largest tally
tally: {2**64 - 1}
audited commands:
  tally add Success target=Some("tally") code=None
  tally add Failure target=None code=Some("tally_zero")
  tally add Failure target=None code=Some("tally_overflow")
""",
    ),
)

# More runs of examples named above, each with standard input of its own:
# (crate, example, standard input, texts its output holds; all must appear)
WITH_INPUT = (
    # Two adds of the largest tally: whichever runs first reaches it, and the
    # other is refused with tally_overflow.
    (
        "cw-mcp",
        "tool_pair",
        MCP_OVERFLOW,
        ('{\\"tally\\":18446744073709551615}', "tally_overflow"),
    ),
)

# These start a sandbox, which a host can forbid. cw-sandbox's own tests cover
# the same calls and say when the host cannot confine a child.
LEFT_OUT = {
    ("cw-sandbox", name) for name in ("broker", "bwrap", "read_only", "seatbelt")
}


def failure(program, arguments, stdin, expected, umask, variables):
    """Run one example; return what went wrong, or None.

    `expected` is one text, or a tuple of texts that must all appear.
    """
    # Only a run that names TALLY_START gets one, whatever the caller has set.
    environment = {k: v for k, v in os.environ.items() if k != "TALLY_START"}
    try:
        done = subprocess.run(
            [program, *arguments],
            input=stdin,
            capture_output=True,
            text=True,
            timeout=DEADLINE,
            umask=umask,
            env=environment | variables,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        return str(error)
    wanted = (expected,) if isinstance(expected, str) else expected
    if done.returncode == 0 and all(text in done.stdout for text in wanted):
        return None
    return (
        f"exit {done.returncode}, expected {expected!r}\n{done.stdout}{done.stderr}"
    )


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    built = Path(sys.argv[1])
    try:
        inventory = example_targets(ROOT / "Cargo.toml")
    except RuntimeError as error:
        sys.exit(str(error))
    found = {(crate, target["name"]) for crate, targets in inventory.items() for target in targets}
    problems = [
        f"{crate}: {name} is not named in {Path(__file__).name}"
        for crate, name in sorted(found - RUN.keys() - LEFT_OUT)
    ]
    problems += [
        f"{crate}: no example {name}"
        for crate, name in sorted((RUN.keys() | LEFT_OUT) - found)
    ]
    problems += [
        f"{crate}: WITH_VARIABLES example {name} is not in RUN"
        for crate, name, _variables, _expected in WITH_VARIABLES
        if (crate, name) not in RUN
    ]
    problems += [
        f"{crate}: WITH_INPUT example {name} is not in RUN"
        for crate, name, _stdin, _expected in WITH_INPUT
        if (crate, name) not in RUN
    ]
    # Cargo builds every example into one directory, so the second of two with
    # the same name replaces the first.
    names = [name for _, name in found]
    problems += [
        f"two examples are named {name}"
        for name in sorted(set(names))
        if names.count(name) > 1
    ]
    if not problems:
        runs = [(key, *run, {}) for key, run in RUN.items()]
        runs += [
            ((crate, name), [], "", expected, variables)
            for crate, name, variables, expected in WITH_VARIABLES
        ]
        runs += [
            ((crate, name), [], stdin, expected, {})
            for crate, name, stdin, expected in WITH_INPUT
        ]
        for (crate, name), arguments, stdin, expected, variables in runs:
            for umask in UMASKS:
                wrong = failure(
                    built / name, arguments, stdin, expected, umask, variables
                )
                if wrong:
                    problems.append(f"{crate}: {name} under umask {umask:03o}: {wrong}")
    if problems:
        sys.exit("\n".join(problems))
    print(f"examples: {len(runs)} ran under {len(UMASKS)} umasks")


if __name__ == "__main__":
    main()
