"""Run the five detectors on the same source tree and normalize their locations."""

import json
import os
import subprocess
from pathlib import Path

from score import Span

BETTERLEAKS = (
    "dir", "--validation=false", "--max-decode-depth=0", "--max-archive-depth=0",
    "--redact=100", "--no-banner", "--no-color", "--log-level=warn",
    "--exit-code=0", "--report-format=json",
)
KINGFISHER = (
    "scan", "--jobs=2", "--no-validate", "--no-update-check", "--git-history=none",
    "--no-dedup", "--no-base64", "--no-extract-archives", "--no-rule-cache",
    "--redact", "--format=sarif",
)


def text_files(root):
    for path in sorted(root.rglob("*")):
        if path.is_symlink() or not path.is_file():
            continue
        data = path.read_bytes()
        if b"\0" in data:
            continue
        try:
            data.decode("utf-8")
        except UnicodeDecodeError:
            continue
        yield path.relative_to(root).as_posix()


def scan_project(binary, root, paths, env):
    stdout = subprocess.check_output(
        [binary], env=env, cwd=root, input=b"".join(os.fsencode(path) + b"\0" for path in paths),
    )
    for row in stdout.decode().splitlines():
        file, start, end, rule = row.split("\t")
        yield paths[int(file)], Span(int(start), int(end)), rule


def kingfisher_locations(document):
    for run in document["runs"]:
        for item in run["results"]:
            for entry in item["locations"]:
                location = entry["physicalLocation"]
                region = location["region"]
                yield (location["artifactLocation"]["uri"], region["startLine"], region["startColumn"] - 1,
                       region["endLine"], region["endColumn"] - 1, item["ruleId"], "utf16")


def scan_reference(name, binary, root, paths, source_for, scratch, env, coverage):
    report = scratch / f"{name}.json"
    log_path = scratch / f"{name}.log"
    if name == "betterleaks":
        ignore = scratch / "empty.betterleaksignore"
        ignore.touch()
        command = [binary, *BETTERLEAKS, "--gitleaks-ignore-path", ignore, "--report-path", report, "."]
        allowed_codes = (0,)
    else:
        command = [binary, *KINGFISHER, "--output", report, "."]
        allowed_codes = (0, 200)  # Kingfisher uses 200 to signal findings.
    with log_path.open("wb") as log:
        result = subprocess.run(command, cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT)
    if result.returncode not in allowed_codes:
        raise RuntimeError(f"{name} exited {result.returncode}; see {log_path}")
    document = json.loads(report.read_bytes())
    path_set = set(paths)
    if name == "betterleaks":
        locations = (
            (d["File"], d["StartLine"], d["StartColumn"] - 1,
             d["EndLine"], d["EndColumn"], d["RuleID"], "byte")
            for d in document
        )
    else:
        audits = [run["properties"]["repository_audit"] for run in document["runs"]]
        issues = ("fetch_failed", "scan_partial", "scan_failed", "pending")
        if not audits or any(audit["summary"][key] for audit in audits for key in issues):
            raise RuntimeError(f"incomplete Kingfisher scan; see {log_path}")
        coverage[name] = sum(repo["stats"]["blobs_scanned"] for audit in audits
                             for repo in audit["repositories"])
        locations = kingfisher_locations(document)
    for reported, line, col, end_line, end_col, rule, unit in locations:
        path = Path(reported)
        if path.is_absolute():
            path = path.relative_to(root)
        name = path.as_posix()
        if name not in path_set:
            raise ValueError(f"scanner reported a path outside the prepared corpus: {name}")
        source = source_for(name)
        start = source.position(line, col, unit)
        end = source.position(end_line, end_col, unit)
        # The final reported column may include the newline boundary.
        if not 0 <= start < end <= len(source.data) + 1 or start >= len(source.data):
            raise ValueError(f"invalid scanner location in {name}: {line}:{col}-{end_line}:{end_col}")
        yield name, Span(start, min(len(source.data), end)), rule
