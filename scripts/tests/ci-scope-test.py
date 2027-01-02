"""Offline regression tests for .github/workflows/ci.yml scope classification and gating."""

from contextlib import contextmanager
from copy import deepcopy
from functools import wraps
import errno
import fcntl
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import re
import selectors
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import urllib.parse

REPO_ROOT = Path(__file__).resolve().parents[2]
WORKFLOW_PATH = REPO_ROOT / ".github" / "workflows" / "ci.yml"
GUIDE_PATH = REPO_ROOT / "AGENTS.md"
README_PATH = REPO_ROOT / "README.md"

PRIOR_RUN_SCOPE_CLAIM = (
    "the prior-run prerequisite applies only to agent-main pushes, not pull requests"
)
NATIVE_MACOS_SCOPE_CLAIM = (
    "Native macOS runs only on mac-ci PRs and manual dispatches."
)
SCOPE_SUMMARY_BEGIN = "<!-- ci-scope-summary:begin -->"
SCOPE_SUMMARY_END = "<!-- ci-scope-summary:end -->"
CANON_BEGIN = "<!-- canon:begin -->"
CANON_END = "<!-- canon:end -->"
HELP_SCOPE_HEADER = "CI scope:"
_SCOPE_MARKER_RE = re.compile(
    rf"(?P<begin>{re.escape(SCOPE_SUMMARY_BEGIN)})"
    rf"|(?P<end>{re.escape(SCOPE_SUMMARY_END)})"
)
_HELP_SCOPE_HEADER_RE = re.compile(
    rf"^(?P<indent>[ \t]*){re.escape(HELP_SCOPE_HEADER)}(?P<rest>.*)$"
)
_MD_LINK_RE = re.compile(r"\[([^\]]+)\]\([^)\s]+(?:\s+\"[^\"]*\")?\)")
_MD_CODE_RE = re.compile(r"(`+)(.+?)\1", re.S)


def check_ci_scope_summary_parity(guide_text, readme_text, help_text):
    """Compare bounded CI scope summaries across AGENTS.md, README.md and make help."""
    summaries = {
        "AGENTS.md": normalize_scope_summary(
            extract_markdown_scope_summary(
                guide_text, "AGENTS.md", exclude_canon_block=True
            )
        ),
        "README.md": normalize_scope_summary(
            extract_markdown_scope_summary(
                readme_text, "README.md", exclude_canon_block=False
            )
        ),
        "make help": normalize_scope_summary(
            extract_help_scope_summary(help_text, "make help")
        ),
    }

    grouped = {}
    for surface, summary in summaries.items():
        grouped.setdefault(summary, []).append(surface)

    if len(grouped) > 1:
        outliers = [
            (surfaces[0], summary)
            for summary, surfaces in grouped.items()
            if len(surfaces) == 1
        ]
        majority = [
            (surfaces, summary)
            for summary, surfaces in grouped.items()
            if len(surfaces) == 2
        ]
        if len(outliers) == 1 and len(majority) == 1:
            divergent_surface, divergent_text = outliers[0]
            aligned_surfaces, aligned_text = majority[0]
            raise AssertionError(
                f"divergent CI scope summary in {divergent_surface} "
                f"(does not match {', '.join(aligned_surfaces)}): "
                f"got {divergent_text!r}, expected {aligned_text!r} (STD-04 §R13)"
            )
        details = "; ".join(
            f"{surface}={summary!r}" for surface, summary in summaries.items()
        )
        raise AssertionError(
            "divergent CI scope summaries across AGENTS.md, README.md, make help: "
            f"{details} (STD-04 §R13)"
        )

    canonical = next(iter(grouped))
    if PRIOR_RUN_SCOPE_CLAIM not in canonical:
        raise AssertionError(
            "aligned CI scope summary across AGENTS.md, README.md, make help must "
            f"preserve the prior-run scope claim {PRIOR_RUN_SCOPE_CLAIM!r} (STD-04 §R13)"
        )
    if NATIVE_MACOS_SCOPE_CLAIM not in canonical:
        raise AssertionError(
            "aligned CI scope summary across AGENTS.md, README.md, make help must "
            f"preserve the native macOS claim {NATIVE_MACOS_SCOPE_CLAIM!r} (STD-04 §R13)"
        )
    return canonical


def extract_markdown_scope_summary(text, surface, *, exclude_canon_block=False):
    """Extract the single bounded CI scope summary from a Markdown document."""
    searchable = _strip_canon_managed_block(text) if exclude_canon_block else text
    blocks = []
    open_end = None
    for match in _SCOPE_MARKER_RE.finditer(searchable):
        if match.group("begin") is not None:
            if open_end is not None:
                raise AssertionError(
                    f"{surface}: repeated {SCOPE_SUMMARY_BEGIN} before "
                    f"{SCOPE_SUMMARY_END} (STD-04 §R13)"
                )
            open_end = match.end()
        else:
            if open_end is None:
                raise AssertionError(
                    f"{surface}: unexpected {SCOPE_SUMMARY_END} without "
                    f"matching {SCOPE_SUMMARY_BEGIN} (STD-04 §R13)"
                )
            blocks.append(searchable[open_end : match.start()])
            open_end = None

    if open_end is not None:
        raise AssertionError(
            f"{surface}: unclosed {SCOPE_SUMMARY_BEGIN} (STD-04 §R13)"
        )
    if not blocks:
        scope_note = " outside the canon managed block" if exclude_canon_block else ""
        raise AssertionError(
            f"{surface}: missing bounded CI scope summary{scope_note} "
            f"({SCOPE_SUMMARY_BEGIN} ... {SCOPE_SUMMARY_END}) (STD-04 §R13)"
        )
    if len(blocks) > 1:
        raise AssertionError(
            f"{surface}: repeated bounded CI scope summary "
            f"(found {len(blocks)}) (STD-04 §R13)"
        )
    if not blocks[0].strip():
        raise AssertionError(
            f"{surface}: empty bounded CI scope summary (STD-04 §R13)"
        )
    return blocks[0]


def _strip_canon_managed_block(text):
    """Remove the read-only canon managed block from AGENTS.md before scanning."""
    kept_lines = []
    in_canon = False
    for line in text.splitlines(keepends=True):
        stripped = line.strip()
        if not in_canon and stripped == CANON_BEGIN:
            in_canon = True
            continue
        if in_canon:
            if stripped == CANON_END:
                in_canon = False
            continue
        kept_lines.append(line)
    return "".join(kept_lines)


def extract_help_scope_summary(help_text, surface="make help"):
    """Extract the single bounded CI scope summary from rendered `make help`."""
    lines = help_text.splitlines()
    blocks = []
    index = 0
    while index < len(lines):
        match = _HELP_SCOPE_HEADER_RE.match(lines[index])
        if match is None or (match.group("rest") and not match.group("rest")[0].isspace()):
            index += 1
            continue
        header_indent = len(match.group("indent").expandtabs(8))
        parts = []
        inline_rest = match.group("rest").strip()
        if inline_rest:
            parts.append(inline_rest)
        index += 1
        while index < len(lines):
            candidate = lines[index]
            if not candidate.strip():
                break
            next_header = _HELP_SCOPE_HEADER_RE.match(candidate)
            if next_header is not None and (
                not next_header.group("rest") or next_header.group("rest")[0].isspace()
            ):
                break
            leading = candidate[: len(candidate) - len(candidate.lstrip(" \t"))]
            if len(leading.expandtabs(8)) <= header_indent:
                break
            parts.append(candidate.strip())
            index += 1
        blocks.append("\n".join(parts))

    if not blocks:
        raise AssertionError(
            f"{surface}: missing bounded CI scope summary ({HELP_SCOPE_HEADER}) (STD-04 §R13)"
        )
    if len(blocks) > 1:
        raise AssertionError(
            f"{surface}: repeated bounded CI scope summary "
            f"({HELP_SCOPE_HEADER} found {len(blocks)} times) (STD-04 §R13)"
        )
    if not blocks[0].strip():
        raise AssertionError(
            f"{surface}: empty bounded CI scope summary under {HELP_SCOPE_HEADER} (STD-04 §R13)"
        )
    return blocks[0]


def normalize_scope_summary(raw_text):
    """Normalize line wrapping and Markdown presentation without altering wording."""
    text = re.sub(r"(?m)^\s*>\s?", "", raw_text)
    text = re.sub(r"^\s*[-*]\s+", "", text.strip())
    text = _MD_LINK_RE.sub(r"\1", text)
    text = _MD_CODE_RE.sub(_strip_code_span, text)
    text = re.sub(r"(?<!\w)\*\*([^*]+)\*\*(?!\w)", r"\1", text)
    text = re.sub(r"(?<!\w)\*([^*]+)\*(?!\w)", r"\1", text)
    text = re.sub(r"(?<!\w)__([^_]+)__(?!\w)", r"\1", text)
    text = re.sub(r"(?<!\w)_([^_]+)_(?!\w)", r"\1", text)
    return " ".join(text.split())


def _strip_code_span(match):
    inner = match.group(2)
    if inner.startswith(" ") and inner.endswith(" ") and inner.strip(" "):
        return inner[1:-1]
    return inner


def _strip_comment(line):
    in_single = False
    in_double = False
    escaped = False
    for idx, ch in enumerate(line):
        if in_single:
            if ch == "'":
                in_single = False
        elif in_double:
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                in_double = False
        else:
            if ch == "'":
                in_single = True
            elif ch == '"':
                in_double = True
            elif ch == "#" and (idx == 0 or line[idx - 1].isspace()):
                return line[:idx].rstrip()
    return line.rstrip()


def _split_flow(text):
    parts = []
    buf = []
    depth = 0
    in_single = False
    in_double = False
    escaped = False
    for ch in text:
        if in_single:
            buf.append(ch)
            if ch == "'":
                in_single = False
            continue
        if in_double:
            buf.append(ch)
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                in_double = False
            continue
        if ch == "'":
            in_single = True
            buf.append(ch)
        elif ch == '"':
            in_double = True
            buf.append(ch)
        elif ch in "[{":
            depth += 1
            buf.append(ch)
        elif ch in "]}":
            depth -= 1
            buf.append(ch)
        elif ch == "," and depth == 0:
            parts.append("".join(buf).strip())
            buf = []
        else:
            buf.append(ch)
    tail = "".join(buf).strip()
    if tail:
        parts.append(tail)
    return parts


def _split_kv(text):
    in_single = False
    in_double = False
    escaped = False
    depth = 0
    for idx, ch in enumerate(text):
        if in_single:
            if ch == "'":
                in_single = False
        elif in_double:
            if escaped:
                escaped = False
            elif ch == "\\":
                escaped = True
            elif ch == '"':
                in_double = False
        else:
            if ch == "'":
                in_single = True
            elif ch == '"':
                in_double = True
            elif ch in "[{":
                depth += 1
            elif ch in "]}":
                depth -= 1
            elif ch == ":" and depth == 0:
                if idx + 1 == len(text) or text[idx + 1].isspace():
                    return text[:idx].strip(), text[idx + 1 :].strip()
    return None, None


def _parse_scalar(text, anchors):
    if text.startswith("*"):
        name = text[1:].strip()
        return deepcopy(anchors[name])
    if text.startswith("[") and text.endswith("]"):
        inner = text[1:-1].strip()
        if not inner:
            return []
        return [_parse_scalar(part, anchors) for part in _split_flow(inner)]
    if text.startswith("{") and text.endswith("}"):
        inner = text[1:-1].strip()
        if not inner:
            return {}
        out = {}
        for part in _split_flow(inner):
            key, val = _split_kv(part)
            if key is None:
                raise ValueError(f"invalid flow mapping entry: {part!r}")
            out[_parse_scalar(key, anchors)] = _parse_scalar(val, anchors)
        return out
    if len(text) >= 2 and text[0] == '"' and text[-1] == '"':
        return json.loads(text)
    if len(text) >= 2 and text[0] == "'" and text[-1] == "'":
        return text[1:-1].replace("''", "'")
    if text == "true":
        return True
    if text == "false":
        return False
    if text in ("null", "~", ""):
        return None
    if re.fullmatch(r"-?[0-9]+", text):
        return int(text)
    return text


def parse_workflow_yaml(text):
    """Minimal stdlib YAML parser supporting the subset used by .github/workflows/ci.yml."""
    raw_lines = text.splitlines()
    anchors = {}

    def next_nonempty(idx):
        while idx < len(raw_lines):
            stripped = _strip_comment(raw_lines[idx])
            if stripped.strip():
                return idx
            idx += 1
        return idx

    def parse_block_scalar(idx, parent_indent, indicator):
        folded = indicator.startswith(">")
        chomp = "strip" if indicator.endswith("-") else "clip"
        block_lines = []
        block_indent = None
        while idx < len(raw_lines):
            line = raw_lines[idx]
            if not line.strip():
                block_lines.append("")
                idx += 1
                continue
            indent = len(line) - len(line.lstrip(" "))
            if indent <= parent_indent:
                break
            if block_indent is None:
                block_indent = indent
            block_lines.append(line[block_indent:] if len(line) >= block_indent else "")
            idx += 1
        while block_lines and block_lines[-1] == "" and chomp == "strip":
            block_lines.pop()
        if folded:
            paragraphs = []
            current = []
            for line in block_lines:
                if line == "":
                    if current:
                        paragraphs.append(" ".join(current))
                        current = []
                    paragraphs.append("")
                else:
                    current.append(line.strip())
            if current:
                paragraphs.append(" ".join(current))
            result = "\n".join(paragraphs)
        else:
            result = "\n".join(block_lines)
        if chomp == "clip" and block_lines:
            result += "\n"
        return result, idx

    def parse_node(idx, min_indent):
        idx = next_nonempty(idx)
        if idx >= len(raw_lines):
            return None, idx
        line = _strip_comment(raw_lines[idx])
        indent = len(line) - len(line.lstrip(" "))
        if indent < min_indent:
            return None, idx
        content = line[indent:]
        if content == "-" or content.startswith("- "):
            return parse_seq(idx, indent)
        return parse_map(idx, indent)

    def parse_seq(idx, seq_indent):
        items = []
        while True:
            idx = next_nonempty(idx)
            if idx >= len(raw_lines):
                break
            line = _strip_comment(raw_lines[idx])
            indent = len(line) - len(line.lstrip(" "))
            if indent < seq_indent:
                break
            if indent != seq_indent:
                raise ValueError(f"unexpected sequence indent at line {idx + 1}: {raw_lines[idx]!r}")
            content = line[indent:]
            if not (content == "-" or content.startswith("- ")):
                break
            rest = content[2:].strip() if content.startswith("- ") else ""
            if not rest:
                val, idx = parse_node(idx + 1, seq_indent + 1)
                items.append(val)
                continue
            key, val_text = _split_kv(rest)
            if key is not None:
                item = {}
                key_name = _parse_scalar(key, anchors)
                val, idx = parse_value(val_text, idx, seq_indent + 2)
                item[key_name] = val
                nxt = next_nonempty(idx)
                if nxt < len(raw_lines):
                    nxt_line = _strip_comment(raw_lines[nxt])
                    nxt_indent = len(nxt_line) - len(nxt_line.lstrip(" "))
                    if nxt_indent > seq_indent and not nxt_line[nxt_indent:].startswith("- "):
                        extra, idx = parse_map(nxt, nxt_indent)
                        item.update(extra)
                items.append(item)
            else:
                items.append(_parse_scalar(rest, anchors))
                idx += 1
        return items, idx

    def parse_value(val_text, line_idx, parent_indent):
        anchor = None
        if val_text.startswith("&"):
            parts = val_text.split(None, 1)
            anchor = parts[0][1:]
            val_text = parts[1].strip() if len(parts) > 1 else ""
        if val_text in ("|", "|-", ">", ">-"):
            val, next_idx = parse_block_scalar(line_idx + 1, parent_indent, val_text)
        elif val_text == "":
            val, next_idx = parse_node(line_idx + 1, parent_indent + 1)
        else:
            val = _parse_scalar(val_text, anchors)
            next_idx = line_idx + 1
        if anchor is not None:
            anchors[anchor] = deepcopy(val)
        return val, next_idx

    def parse_map(idx, map_indent):
        mapping = {}
        while True:
            idx = next_nonempty(idx)
            if idx >= len(raw_lines):
                break
            line = _strip_comment(raw_lines[idx])
            indent = len(line) - len(line.lstrip(" "))
            if indent < map_indent:
                break
            if indent != map_indent:
                raise ValueError(f"unexpected mapping indent at line {idx + 1}: {raw_lines[idx]!r}")
            content = line[indent:]
            if content == "-" or content.startswith("- "):
                break
            key, val_text = _split_kv(content)
            if key is None:
                raise ValueError(f"expected key: value at line {idx + 1}: {raw_lines[idx]!r}")
            key_name = _parse_scalar(key, anchors)
            val, idx = parse_value(val_text, idx, map_indent)
            mapping[key_name] = val
        return mapping, idx

    doc, _ = parse_node(0, 0)
    return doc


_TOKEN_RE = re.compile(
    r"\s*(?:"
    r"(?P<op>&&|\|\||==|!=|!|\(|\))"
    r"|'(?P<str>(?:[^']|'')*)'"
    r"|(?P<ident>[A-Za-z_][A-Za-z0-9_.-]*(?:\(\))?)"
    r")"
)
_STATUS_FUNCS = ("always()", "success()", "failure()", "cancelled()")


def _resolve_path(ctx, path):
    cur = ctx
    for part in path.split("."):
        if isinstance(cur, dict) and part in cur:
            cur = cur[part]
        else:
            return ""
    return "" if cur is None else cur


def eval_gha_expr(expr, ctx):
    """Evaluate the GitHub Actions expression subset used by ci.yml."""
    expr = expr.strip()
    if expr.startswith("${{") and expr.endswith("}}"):
        expr = expr[3:-2].strip()
    # Model the one array projection the workflow uses, with exact label
    # membership rather than substring matching.
    membership = "contains(github.event.pull_request.labels.*.name, 'mac-ci')"
    if membership in expr:
        labels = _resolve_path(ctx, "github.event.pull_request.labels")
        selected = any(label["name"].casefold() == "mac-ci" for label in labels)
        expr = expr.replace(membership, "true" if selected else "false")
    tokens = []
    pos = 0
    while pos < len(expr):
        match = _TOKEN_RE.match(expr, pos)
        if match is None:
            raise ValueError(f"unsupported token in GHA expression at {pos}: {expr!r}")
        if match.group("op"):
            tokens.append(("OP", match.group("op")))
        elif match.group("str") is not None:
            tokens.append(("STR", match.group("str").replace("''", "'")))
        else:
            tokens.append(("IDENT", match.group("ident")))
        pos = match.end()
    idx = 0

    def peek():
        return tokens[idx] if idx < len(tokens) else None

    def take(expected=None):
        nonlocal idx
        tok = tokens[idx]
        if expected is not None and tok != expected:
            raise ValueError(f"expected {expected}, got {tok} in {expr!r}")
        idx += 1
        return tok

    def parse_or():
        left = parse_and()
        while peek() == ("OP", "||"):
            take()
            right = parse_and()
            left = left or right
        return left

    def parse_and():
        left = parse_eq()
        while peek() == ("OP", "&&"):
            take()
            right = parse_eq()
            left = left and right
        return left

    def parse_eq():
        left = parse_unary()
        while peek() in (("OP", "=="), ("OP", "!=")):
            _, op = take()
            right = parse_unary()
            left = (left == right) if op == "==" else (left != right)
        return left

    def parse_unary():
        if peek() == ("OP", "!"):
            take()
            return not bool(parse_unary())
        return parse_primary()

    def parse_primary():
        tok = peek()
        if tok is None:
            raise ValueError(f"unexpected end of expression: {expr!r}")
        if tok == ("OP", "("):
            take()
            val = parse_or()
            take(("OP", ")"))
            return val
        if tok[0] == "STR":
            take()
            return tok[1]
        if tok[0] == "IDENT":
            _, ident = take()
            if ident == "true":
                return True
            if ident == "false":
                return False
            if ident == "cancelled()":
                return bool(ctx.get("_cancelled", False))
            if ident == "success()":
                return bool(ctx.get("_success", True))
            if ident == "failure()":
                return not bool(ctx.get("_success", True)) and not bool(ctx.get("_cancelled", False))
            if ident == "always()":
                return True
            return _resolve_path(ctx, ident)
        raise ValueError(f"unexpected token {tok} in {expr!r}")

    result = parse_or()
    if idx != len(tokens):
        raise ValueError(f"trailing tokens {tokens[idx:]} in {expr!r}")
    return result


def eval_condition(raw_if, ctx):
    """Evaluate a job or step `if:` with GitHub Actions' implicit success() semantics."""
    if raw_if is None:
        return bool(ctx.get("_success", True)) and not bool(ctx.get("_cancelled", False))
    expr = str(raw_if)
    has_status_fn = any(fn in expr for fn in _STATUS_FUNCS)
    if not has_status_fn and (not bool(ctx.get("_success", True)) or bool(ctx.get("_cancelled", False))):
        return False
    return bool(eval_gha_expr(expr, ctx))


def extract_detect_script(workflow):
    steps = workflow["jobs"]["changes"]["steps"]
    detect = next(step for step in steps if step.get("id") == "detect")
    run_text = detect["run"]
    match = re.search(r"python3 -I - <<'PY'\n(.*?)\nPY\s*$", run_text, re.S)
    if match is None:
        raise AssertionError("could not extract inline Python script from changes.steps[id=detect]")
    return match.group(1)


def is_release_step(step):
    uses = step.get("uses", "")
    run = step.get("run", "")
    with_map = step.get("with", {})
    if "cargo-semver-checks" in str(with_map.get("tool", "")) and "install-action" in uses:
        return True
    return any(
        needle in run
        for needle in (
            "scripts/semver.sh",
            "cargo package --workspace",
            "scripts/minimum.py",
            "rustup toolchain install 1.89.0",
        )
    )


def _eval_linux_runs_prose_only(steps):
    return any(step.get("run", "").strip() == "make ci-prose" for step in steps)


def _eval_linux_runs_full_ci(steps):
    return any(step.get("run", "").strip() == "make ci" for step in steps)


def _is_full_ci_setup_step(step):
    uses = step.get("uses", "")
    run = step.get("run", "")
    return (
        "Swatinem/rust-cache" in uses
        or ("install-action" in uses and "cargo-nextest" in str(step.get("with", {}).get("tool", "")))
        or "apparmor_restrict_unprivileged_userns" in run
        or "/usr/bin/bwrap --version" in run
    )


def _git_env(root):
    return {
        "PATH": os.environ["PATH"],
        "HOME": str(root),
        "LANG": "C.UTF-8",
        "LC_ALL": "C.UTF-8",
        "GIT_CEILING_DIRECTORIES": str(root.parent),
        "GIT_CONFIG_GLOBAL": "/dev/null",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_AUTHOR_NAME": "Test",
        "GIT_AUTHOR_EMAIL": "test@example.com",
        "GIT_COMMITTER_NAME": "Test",
        "GIT_COMMITTER_EMAIL": "test@example.com",
    }


class MockGitHubAPI:
    def __init__(self, handler_fn):
        self._handler_fn = handler_fn
        self.requests = []
        parent = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                parent.requests.append(
                    {
                        "path": self.path,
                        "auth": self.headers.get("Authorization"),
                    }
                )
                status, body = parent._handler_fn(self.path, self.headers)
                payload = body.encode("utf-8") if isinstance(body, str) else body
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

            def log_message(self, format, *args):
                pass

        self.server = HTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)


class CiScopeWorkflowTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workflow = parse_workflow_yaml(WORKFLOW_PATH.read_text(encoding="utf-8"))
        cls.detect_script = extract_detect_script(cls.workflow)

    def _eval_concurrency_group(self, job, github_ctx):
        group_expr = job["concurrency"]["group"]
        prefix = "native-ci-"
        self.assertTrue(group_expr.startswith(prefix), f"unexpected concurrency group: {group_expr!r}")
        value = eval_gha_expr(group_expr[len(prefix) :], {"github": github_ctx})
        return f"{prefix}{value}"

    def _eval_workflow_concurrency_group(self, github_ctx):
        group_expr = self.workflow["concurrency"]["group"]
        return re.sub(
            r"\$\{\{(.*?)\}\}",
            lambda match: str(eval_gha_expr(match.group(1), {"github": github_ctx})),
            group_expr,
        )

    def _init_temp_push_repo(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name) / "repo"
        root.mkdir()
        env = _git_env(root)
        subprocess.run(["git", "init", "-q", "-b", "agent-main"], cwd=root, env=env, check=True)
        (root / "Cargo.toml").write_text(
            '[workspace]\nmembers = ["crates/*"]\n[workspace.package]\nversion = "0.1.0"\n',
            encoding="utf-8",
        )
        (root / "docs" / "design").mkdir(parents=True)
        doc = root / "docs" / "design" / "note.md"
        doc.write_text("# base\n", encoding="utf-8")
        subprocess.run(["git", "add", "-A"], cwd=root, env=env, check=True)
        subprocess.run(["git", "commit", "-q", "-m", "base"], cwd=root, env=env, check=True)
        base_sha = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, env=env, text=True).strip()
        doc.write_text("# push1\n", encoding="utf-8")
        subprocess.run(["git", "add", "-A"], cwd=root, env=env, check=True)
        subprocess.run(["git", "commit", "-q", "-m", "push1"], cwd=root, env=env, check=True)
        head_sha = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, env=env, text=True).strip()
        return root, env, base_sha, head_sha

    def _run_detect_in_repo(self, root, git_env, extra_env):
        out_file = root.parent / "github_output.txt"
        if out_file.exists():
            out_file.unlink()
        env = dict(git_env)
        env["GITHUB_OUTPUT"] = str(out_file)
        env.update(extra_env)
        proc = subprocess.run(
            [sys.executable, "-I", "-B", "-c", self.detect_script],
            cwd=root,
            env=env,
            capture_output=True,
            text=True,
        )
        self.assertEqual(
            proc.returncode,
            0,
            f"detect exited {proc.returncode}\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}",
        )
        outputs = {}
        if out_file.exists():
            for line in out_file.read_text(encoding="utf-8").splitlines():
                if "=" in line:
                    key, val = line.split("=", 1)
                    outputs[key] = val
        return outputs

    def _simulate(
        self,
        event_name,
        *,
        action="",
        labels=(),
        ref="",
        ref_type="",
        base_ref="",
        run_id=1,
        changes_outputs=None,
        changes_failed=False,
        cancelled=False,
        macos_direct_result=None,
        macos_scoped_result=None,
    ):
        jobs = self.workflow["jobs"]
        base_github = {
            "event_name": event_name,
            "ref": ref,
            "ref_type": ref_type,
            "base_ref": base_ref,
            "run_id": run_id,
            "event": {
                "action": action,
                "pull_request": {"labels": [{"name": name} for name in labels]},
            },
        }
        changes_ctx = {
            "github": base_github,
            "_success": True,
            "_cancelled": cancelled,
        }
        changes_runs = eval_condition(jobs["changes"].get("if"), changes_ctx)
        if cancelled:
            changes_result = "cancelled"
        elif not changes_runs:
            changes_result = "skipped"
        elif changes_failed:
            changes_result = "failure"
        else:
            changes_result = "success"

        needs_ctx = {
            "changes": {
                "result": changes_result,
                "outputs": changes_outputs if (changes_result == "success" and changes_outputs) else {},
            }
        }

        def eval_job(job_name, runner_os):
            job = jobs[job_name]
            needs = job.get("needs", [])
            if isinstance(needs, str):
                needs = [needs]
            deps_ok = all(needs_ctx[dep]["result"] == "success" for dep in needs)
            job_ctx = {
                "github": base_github,
                "needs": needs_ctx,
                "_success": deps_ok,
                "_cancelled": cancelled,
            }
            job_runs = eval_condition(job.get("if"), job_ctx)
            executed_steps = []
            if job_runs:
                step_ctx = {
                    "github": base_github,
                    "needs": needs_ctx,
                    "runner": {"os": runner_os},
                    "_success": True,
                    "_cancelled": cancelled,
                }
                for step in job["steps"]:
                    if eval_condition(step.get("if"), step_ctx):
                        executed_steps.append(step)
            return job_runs, executed_steps

        linux_runs, linux_steps = eval_job("linux", "Linux")
        macos_direct_runs, macos_direct_steps = eval_job("macos-direct", "macOS")
        macos_scoped_runs, macos_scoped_steps = eval_job("macos-scoped", "macOS")

        if macos_direct_result is None:
            macos_direct_result = "cancelled" if (cancelled and macos_direct_runs) else ("success" if macos_direct_runs else "skipped")
        if macos_scoped_result is None:
            macos_scoped_result = "cancelled" if (cancelled and macos_scoped_runs) else ("success" if macos_scoped_runs else "skipped")
        needs_ctx["macos-direct"] = {"result": macos_direct_result, "outputs": {}}
        needs_ctx["macos-scoped"] = {"result": macos_scoped_result, "outputs": {}}
        macos_gate_runs, macos_gate_steps = eval_job("macos", "Linux")

        return {
            "changes_runs": changes_runs,
            "changes_result": changes_result,
            "linux_runs": linux_runs,
            "linux_steps": linux_steps,
            "macos_direct_runs": macos_direct_runs,
            "macos_direct_steps": macos_direct_steps,
            "macos_scoped_runs": macos_scoped_runs,
            "macos_scoped_steps": macos_scoped_steps,
            "macos_gate_runs": macos_gate_runs,
            "macos_gate_steps": macos_gate_steps,
            "macos_runs": macos_direct_runs or macos_scoped_runs,
            "macos_steps": macos_direct_steps + macos_scoped_steps,
        }

    def test_linux_job_depends_on_changes_and_preserves_required_name(self):
        jobs = self.workflow["jobs"]
        self.assertEqual(jobs["linux"]["name"], "ci (ubuntu-latest)")
        self.assertEqual(jobs["linux"].get("needs"), "changes")
        self.assertIn("prose_only", jobs["changes"].get("outputs", {}))
        self.assertIn("superseded", jobs["changes"].get("outputs", {}))
        self.assertEqual(self.workflow.get("permissions"), {"contents": "read"})
        self.assertEqual(
            jobs["changes"].get("permissions"),
            {"contents": "read", "actions": "read"},
        )

    def test_macos_job_graph_and_required_name_uniqueness(self):
        jobs = self.workflow["jobs"]
        self.assertNotIn("needs", jobs["macos-direct"])
        self.assertEqual(jobs["macos-direct"]["runs-on"], "macos-latest")
        self.assertIs(jobs["macos-direct"]["concurrency"]["cancel-in-progress"], False)

        self.assertEqual(jobs["macos-scoped"]["needs"], "changes")
        self.assertEqual(jobs["macos-scoped"]["runs-on"], "macos-latest")
        self.assertIs(jobs["macos-scoped"]["concurrency"]["cancel-in-progress"], False)

        self.assertEqual(jobs["macos"]["name"], "ci (macos-latest)")
        self.assertEqual(jobs["macos"]["needs"], ["changes", "macos-direct", "macos-scoped"])
        self.assertEqual(jobs["macos"]["runs-on"], "ubuntu-latest")

        macos_named = [job_id for job_id, job in jobs.items() if job.get("name") == "ci (macos-latest)"]
        self.assertEqual(
            macos_named,
            ["macos"],
            "only the gate job may report the required ci (macos-latest) check name",
        )
        self.assertEqual(jobs["macos-direct"]["env"], jobs["macos-scoped"]["env"])
        self.assertEqual(jobs["macos-direct"]["steps"], jobs["macos-scoped"]["steps"])
        self.assertEqual(jobs["macos-direct"]["steps"], jobs["linux"]["steps"])

    def test_requested_macos_gate_rejects_failure_cancellation_and_missing_native_result(self):
        step = self.workflow["jobs"]["macos"]["steps"][0]
        script = step["run"]

        # Gate job must evaluate to running whenever either macOS job fails or is cancelled
        # (including job-level concurrency cancellation when the workflow itself is not cancelled).
        for direct_res, scoped_res in (
            ("failure", "skipped"),
            ("skipped", "failure"),
            ("cancelled", "skipped"),
            ("skipped", "cancelled"),
        ):
            with self.subTest(gate_if_direct=direct_res, gate_if_scoped=scoped_res):
                sim = self._simulate(
                    event_name="workflow_dispatch" if scoped_res == "skipped" else "pull_request",
                    action="synchronize",
                    labels=("mac-ci",),
                    macos_direct_result=direct_res,
                    macos_scoped_result=scoped_res,
                )
                self.assertTrue(sim["macos_gate_runs"])

        missing = self._simulate("workflow_dispatch", macos_direct_result="skipped")
        self.assertTrue(missing["macos_gate_runs"])

        shell_cases = [
            ("success", "skipped", 0),
            ("skipped", "success", 0),
            ("failure", "skipped", 1),
            ("skipped", "failure", 1),
            ("cancelled", "skipped", 1),
            ("skipped", "cancelled", 1),
            ("skipped", "skipped", 1),
        ]
        for direct_res, scoped_res, expected_rc in shell_cases:
            with self.subTest(direct_res=direct_res, scoped_res=scoped_res):
                env = {
                    "PATH": os.environ["PATH"],
                    "DIRECT_RESULT": direct_res,
                    "SCOPED_RESULT": scoped_res,
                }
                proc = subprocess.run(
                    ["bash", "-eu", "-c", script],
                    env=env,
                    capture_output=True,
                    text=True,
                )
                if expected_rc == 0:
                    self.assertEqual(proc.returncode, 0, f"stderr: {proc.stderr}")
                else:
                    self.assertNotEqual(proc.returncode, 0, f"expected failure for {direct_res}/{scoped_res}")

    def test_macos_label_is_explicit_and_unrelated_labels_are_inert(self):
        activities = self.workflow["on"]["pull_request"]["types"]
        self.assertNotIn("labeled", activities)
        self.assertNotIn("unlabeled", activities)
        for action in ("opened", "synchronize", "reopened"):
            self.assertIn(action, activities)
            for base in ("main", "agent-main"):
                with self.subTest(action=action, base=base):
                    result = self._simulate(
                        "pull_request", action=action, base_ref=base,
                        labels=("feature", "mac-ci"), changes_outputs={"prose_only": "true"},
                    )
                    self.assertTrue(result["macos_scoped_runs"])
                    self.assertTrue(_eval_linux_runs_full_ci(result["macos_steps"]))
                    self.assertTrue(result["macos_gate_runs"])
                    self.assertTrue(result["linux_runs"])
        for action, labels in (("closed", ("mac-ci",)), ("opened", ("no-mac-ci",))):
            result = self._simulate("pull_request", action=action, labels=labels)
            self.assertFalse(result["macos_runs"])
            self.assertFalse(result["macos_gate_runs"])

    def test_branch_workflow_concurrency(self):
        def push_ctx(run_id, ref="refs/heads/agent-main"):
            return {
                "workflow": self.workflow["name"],
                "event_name": "push",
                "ref": ref,
                "ref_type": "branch",
                "run_id": run_id,
            }

        # Workflow-level concurrency coalesces agent-main pushes in dispatch order while
        # isolating main pushes and manual runs and cancelling superseded PR runs.
        self.assertEqual(
            self._eval_workflow_concurrency_group(push_ctx(204, "refs/heads/agent-main")),
            "ci-refs/heads/agent-main",
        )
        self.assertIs(
            eval_gha_expr(str(self.workflow["concurrency"]["cancel-in-progress"]), {"github": push_ctx(204, "refs/heads/agent-main")}),
            False,
        )
        self.assertEqual(
            self._eval_workflow_concurrency_group(push_ctx(200, "refs/heads/main")),
            "ci-200",
        )
        self.assertIs(
            eval_gha_expr(str(self.workflow["concurrency"]["cancel-in-progress"]), {"github": push_ctx(200, "refs/heads/main")}),
            False,
        )
        self.assertEqual(
            self._eval_workflow_concurrency_group(
                {"workflow": self.workflow["name"], "event_name": "pull_request", "ref": "refs/pull/9/merge", "ref_type": "branch", "base_ref": "main", "run_id": 201, "event": {"action": "opened", "pull_request": {"number": 9}}}
            ),
            "ci-9",
        )
        self.assertIs(
            eval_gha_expr(str(self.workflow["concurrency"]["cancel-in-progress"]), {"github": {"event_name": "pull_request"}}),
            True,
        )
        self.assertEqual(
            self._eval_workflow_concurrency_group(
                {"workflow": self.workflow["name"], "event_name": "workflow_dispatch", "ref": "refs/heads/agent-main", "ref_type": "branch", "base_ref": "", "run_id": 202, "event": {"action": ""}}
            ),
            "ci-202",
        )

    def test_delayed_agent_main_classifier_cannot_start_native_ci_or_displace_newer_push(self):
        """A delayed classifier must not start a native job or displace a newer pending workflow."""
        jobs = self.workflow["jobs"]
        macos_job_ids = ("macos-direct", "macos-scoped")
        root, git_env, base_sha, push1_sha = self._init_temp_push_repo()
        runs_path = "/repos/constellation-works/satellites/actions/workflows/ci.yml/runs"
        ref_path = "/repos/constellation-works/satellites/git/ref/heads/agent-main"

        def push_ctx(run_id, ref="refs/heads/agent-main"):
            return {
                "workflow": self.workflow["name"],
                "event_name": "push",
                "ref": ref,
                "ref_type": "branch",
                "base_ref": "",
                "run_id": run_id,
                "event": {"action": ""},
            }

        def run_detect_for_ref(ref_status, ref_payload):
            def handler(path, _headers):
                parsed = urllib.parse.urlsplit(path)
                if parsed.path == runs_path:
                    return 200, json.dumps({"workflow_runs": []})
                if parsed.path == ref_path:
                    return ref_status, json.dumps(ref_payload)
                return 404, json.dumps({"message": "not found"})

            api = MockGitHubAPI(handler)
            self.addCleanup(api.close)
            return self._run_detect_in_repo(
                root,
                git_env,
                {
                    "EVENT_NAME": "push",
                    "REF": "refs/heads/agent-main",
                    "PUSH_BEFORE": base_sha,
                    "PUSH_FORCED": "false",
                    "GITHUB_REPOSITORY": "constellation-works/satellites",
                    "GITHUB_API_URL": api.url,
                    "GITHUB_TOKEN": "test-token",
                },
            )

        def new_slot_queue():
            running = {}
            pending = {}
            cancelled = []

            def enter(group, key, cancel_in_progress):
                if group not in running:
                    running[group] = key
                    return
                if cancel_in_progress:
                    cancelled.append(running[group])
                    running[group] = key
                    return
                if group in pending:
                    cancelled.append(pending[group])
                pending[group] = key

            return running, pending, cancelled, enter

        def maybe_enqueue_macos(push_label, github_ctx, needs_ctx, enter_job):
            for job_id in macos_job_ids:
                job = jobs[job_id]
                needs = job.get("needs", [])
                if isinstance(needs, str):
                    needs = [needs]
                deps_ok = all(needs_ctx[dep]["result"] == "success" for dep in needs)
                ctx = {
                    "github": github_ctx,
                    "needs": needs_ctx,
                    "_success": deps_ok,
                    "_cancelled": False,
                }
                if eval_condition(job.get("if"), ctx):
                    group = self._eval_concurrency_group(job, github_ctx)
                    cancel_in_progress = bool(job["concurrency"]["cancel-in-progress"])
                    enter_job(group, f"{push_label}:{job_id}", cancel_in_progress)

        cases = [
            (
                "ref API failure leaves superseded=false",
                500,
                {"message": "unavailable"},
            ),
            (
                "stale ref response matching older push leaves superseded=false",
                200,
                {"ref": "refs/heads/agent-main", "object": {"sha": push1_sha}},
            ),
        ]

        for label, ref_status, ref_payload in cases:
            with self.subTest(label=label):
                push1_outputs = run_detect_for_ref(ref_status, ref_payload)
                self.assertEqual(push1_outputs.get("prose_only"), "false")
                self.assertEqual(push1_outputs.get("superseded"), "false")

                # 1. Direct job-level late-completion replay: Push 0 running, Push 2 queues first,
                #    then Push 1 finishes `changes` late with `superseded=false`.
                running, pending, cancelled, enter_job = new_slot_queue()
                uncovered_changes = {"changes": {"result": "success", "outputs": {"portable": "false", "prose_only": "false", "superseded": "false"}}}
                maybe_enqueue_macos("push0", push_ctx(100), uncovered_changes, enter_job)
                maybe_enqueue_macos("push2", push_ctx(102), uncovered_changes, enter_job)
                maybe_enqueue_macos("push1", push_ctx(101), {"changes": {"result": "success", "outputs": push1_outputs}}, enter_job)

                self.assertEqual((running, pending, cancelled), ({}, {}, []))

                # 2. Combined workflow-level dispatch replay: Push 0 running, Push 1 dispatched then Push 2
                #    dispatched before Push 0 ends. Push 2 replaces pending Push 1 before Push 1's classifier runs.
                wf_running, wf_pending, wf_cancelled, enter_wf = new_slot_queue()
                wf_cancel = bool(eval_gha_expr(str(self.workflow["concurrency"]["cancel-in-progress"]), {"github": push_ctx(100)}))
                enter_wf(self._eval_workflow_concurrency_group(push_ctx(100)), "push0", wf_cancel)
                enter_wf(self._eval_workflow_concurrency_group(push_ctx(101)), "push1", wf_cancel)
                enter_wf(self._eval_workflow_concurrency_group(push_ctx(102)), "push2", wf_cancel)
                wf_group = "ci-refs/heads/agent-main"
                self.assertEqual(wf_running.get(wf_group), "push0", "already running agent-main workflow must finish")
                self.assertEqual(wf_pending.get(wf_group), "push2", "newer agent-main push must replace pending older push at dispatch")
                self.assertEqual(wf_cancelled, ["push1"])

                # 3. Push 1 already running its classifier when Push 2 arrives: Push 1's late `superseded=false`
                #    must not cancel pending Push 2 at workflow or job level.
                wf_running2, wf_pending2, wf_cancelled2, enter_wf2 = new_slot_queue()
                job_running2, job_pending2, job_cancelled2, enter_job2 = new_slot_queue()
                enter_wf2(self._eval_workflow_concurrency_group(push_ctx(101)), "push1", wf_cancel)
                enter_wf2(self._eval_workflow_concurrency_group(push_ctx(102)), "push2", wf_cancel)
                maybe_enqueue_macos("push1", push_ctx(101), {"changes": {"result": "success", "outputs": push1_outputs}}, enter_job2)
                self.assertEqual(wf_running2.get(wf_group), "push1")
                self.assertEqual(wf_pending2.get(wf_group), "push2")
                self.assertEqual(wf_cancelled2, [])
                self.assertEqual(job_cancelled2, [])
                self.assertEqual(job_running2, {})
                self.assertEqual(job_pending2, {})

    def test_ci_prose_excludes_builds_and_tests_and_help_documents_it(self):
        # STD-04 §R32 structural guard: prose-only runs must execute documentation and policy
        # checks without Rust builds, test suites or minimum-test fixture compiles.
        makefile_text = (REPO_ROOT / "Makefile").read_text(encoding="utf-8")
        match = re.search(r"^ci-prose:\s*(.+)$", makefile_text, re.M)
        self.assertIsNotNone(match, "Makefile must define a ci-prose target for proven prose-only CI")
        prose_targets = match.group(1).split()
        for required in (
            "standards-check",
            "architecture-map",
            "readme-releases-test",
            "advisor-gate-test",
            "ci-scope-test",
        ):
            self.assertIn(required, prose_targets)
        for forbidden in ("minimum-test", "ci-lint", "test", "hostile-env-test", "build", "clippy", "doc", "deny"):
            self.assertNotIn(
                forbidden,
                prose_targets,
                f"ci-prose must exclude build/test target {forbidden!r} (STD-04 §R32)",
            )
        help_text = subprocess.run(
            ["make", "help"],
            cwd=REPO_ROOT,
            check=True,
            capture_output=True,
            text=True,
            encoding="utf-8",
        ).stdout
        self.assertIn("make ci-prose", help_text)
        # STD-04 §R13: help text is a contract claim and must match the live
        # ci-prose prerequisites, not merely mention the target.
        ci_prose_help_line = next(
            line for line in help_text.splitlines() if "make ci-prose" in line
        )
        self.assertIn(
            "no Rust builds or Rust test suites",
            ci_prose_help_line,
            "make help ci-prose line must state (no Rust builds or Rust test suites) "
            "to match Makefile:245 and README.md:39 (STD-04 §R13)",
        )
        self.assertIn(
            "):",
            ci_prose_help_line,
            "make help ci-prose line must enumerate its targets after '):'",
        )
        listed_text = ci_prose_help_line.partition("):")[2]
        listed_targets = [
            target.strip() for target in listed_text.split(",") if target.strip()
        ]
        self.assertEqual(
            listed_targets,
            prose_targets,
            "make help ci-prose line must list exactly the ci-prose prerequisites "
            "in Makefile (STD-04 §R13)",
        )
        normalized_help = " ".join(help_text.split())
        self.assertIn(
            PRIOR_RUN_SCOPE_CLAIM,
            normalized_help,
            "make help must scope the prior-CI-run prerequisite to agent-main pushes (STD-04 §R13)",
        )
        self.assertIn(
            NATIVE_MACOS_SCOPE_CLAIM,
            normalized_help,
            "make help must state that native macOS runs only on mac-ci PRs and manual dispatches (STD-04 §R13)",
        )

    def _assert_help_identifies_command(self, help_text, command):
        # Match at an argument boundary: an occurrence followed by an
        # attached word character or hyphen, or by a space-separated flag,
        # is a different invocation. Without this, the bare
        # `python3 -I scripts/minimum.py` is satisfied by the prefix of
        # `python3 -I scripts/minimum.py --deny` (STD-04 §R10, §R13).
        pattern = re.escape(command) + r"(?![\w-])(?![ \t]+-[\w-])"
        self.assertIsNotNone(
            re.search(pattern, help_text),
            f"make help must identify the Linux CI minimum-graph command {command!r} "
            "at an argument boundary so a reader can reproduce it; this protects the STD-04 §R13 help-text claim",
        )

    def test_make_help_identifies_both_minimum_graph_checks(self):
        # STD-04 §R13 structural guard: the `make ci` help claim must name
        # every distinct minimum-graph command the Linux workflow runs.
        workflow_commands = []
        for step in self.workflow["jobs"]["linux"]["steps"]:
            for line in str(step.get("run", "")).splitlines():
                command = line.strip()
                if "scripts/minimum.py" in command:
                    workflow_commands.append(command)
        self.assertIn(
            "python3 -I scripts/minimum.py --deny",
            workflow_commands,
            "expected the Linux workflow to run the minimum-graph advisory check",
        )
        self.assertIn(
            "python3 -I scripts/minimum.py",
            workflow_commands,
            "expected the Linux workflow to run the minimum-dependency build",
        )
        help_text = subprocess.run(
            ["make", "help"],
            cwd=REPO_ROOT,
            check=True,
            capture_output=True,
            text=True,
            encoding="utf-8",
        ).stdout
        for command in workflow_commands:
            self._assert_help_identifies_command(help_text, command)

    def test_make_help_guard_rejects_help_missing_one_minimum_command(self):
        # STD-04 §R10/R13 negative coverage: the guard above must fail when
        # either distinct minimum-graph command is omitted from help text.
        deny_command = "python3 -I scripts/minimum.py --deny"
        bare_command = "python3 -I scripts/minimum.py"
        deny_help = f"{deny_command} (minimum-graph advisory check),\n"
        bare_help = f"{bare_command} (minimum-dependency build)\n"

        # Positive controls: each command on its own, and both together in
        # the order `make help` lists them, must pass.
        self._assert_help_identifies_command(deny_help, deny_command)
        self._assert_help_identifies_command(bare_help, bare_command)
        self._assert_help_identifies_command(deny_help + bare_help, deny_command)
        self._assert_help_identifies_command(deny_help + bare_help, bare_command)
        self._assert_help_identifies_command(bare_help + deny_help, bare_command)
        self._assert_help_identifies_command(bare_help + deny_help, deny_command)

        # The --deny invocation must not satisfy the bare command, and the
        # bare command must not satisfy --deny.
        with self.assertRaises(AssertionError):
            self._assert_help_identifies_command(deny_help, bare_command)
        with self.assertRaises(AssertionError):
            self._assert_help_identifies_command(bare_help, deny_command)

    def test_workflow_event_and_gating_matrix(self):
        all_steps = self.workflow["jobs"]["linux"]["steps"]
        release_steps = [step for step in all_steps if is_release_step(step)]
        self.assertEqual(
            len(release_steps),
            5,
            "expected all five Linux release steps (semver install, semver, package, minimum, MSRV 1.89)",
        )

        cases = [
            (
                "prose-only PR to agent-main runs ci-prose only, skips builds/tests/release steps/macOS, keeps skip report",
                dict(
                    event_name="pull_request",
                    action="synchronize",
                    base_ref="agent-main",
                    changes_outputs={"portable": "true", "prose_only": "true", "superseded": "false"},
                ),
                dict(
                    changes_runs=True,
                    linux_runs=True,
                    linux_prose_only=True,
                    release_count=0,
                    skip_notice=True,
                    macos_runs=False,
                    macos_path=None,
                    macos_gate_runs=False,
                ),
            ),
            (
                "proven prose-only integration push to agent-main runs ci-prose only, skips builds/tests/release steps/macOS, keeps skip report",
                dict(
                    event_name="push",
                    ref="refs/heads/agent-main",
                    ref_type="branch",
                    changes_outputs={"portable": "false", "prose_only": "true", "superseded": "false"},
                ),
                dict(
                    changes_runs=True,
                    linux_runs=True,
                    linux_prose_only=True,
                    release_count=0,
                    skip_notice=True,
                    macos_runs=False,
                    macos_path=None,
                    macos_gate_runs=False,
                ),
            ),
            (
                "superseded uncovered integration push to agent-main runs full Linux, skips native checks",
                dict(
                    event_name="push",
                    ref="refs/heads/agent-main",
                    ref_type="branch",
                    changes_outputs={"portable": "false", "prose_only": "false", "superseded": "true"},
                ),
                dict(
                    changes_runs=True,
                    linux_runs=True,
                    linux_prose_only=False,
                    release_count=5,
                    skip_notice=False,
                    macos_runs=False,
                    macos_path=None,
                    macos_gate_runs=False,
                ),
            ),
            (
                "portable Rust PR to agent-main keeps full Linux make ci and release steps while skipping macOS",
                dict(
                    event_name="pull_request",
                    action="opened",
                    base_ref="agent-main",
                    changes_outputs={"portable": "true", "prose_only": "false", "superseded": "false"},
                ),
                dict(
                    changes_runs=True,
                    linux_runs=True,
                    linux_prose_only=False,
                    release_count=5,
                    skip_notice=False,
                    macos_runs=False,
                    macos_path=None,
                    macos_gate_runs=False,
                ),
            ),
            (
                "non-prose PR to agent-main keeps full Linux checks without macOS",
                dict(
                    event_name="pull_request",
                    action="opened",
                    base_ref="agent-main",
                    changes_outputs={"portable": "false", "prose_only": "false", "superseded": "false"},
                ),
                dict(
                    changes_runs=True,
                    linux_runs=True,
                    linux_prose_only=False,
                    release_count=5,
                    skip_notice=False,
                    macos_runs=False,
                    macos_path=None,
                    macos_gate_runs=False,
                ),
            ),
            (
                "uncovered integration push to agent-main keeps full Linux checks without macOS",
                dict(
                    event_name="push",
                    ref="refs/heads/agent-main",
                    ref_type="branch",
                    changes_outputs={"portable": "false", "prose_only": "false", "superseded": "false"},
                ),
                dict(
                    changes_runs=True,
                    linux_runs=True,
                    linux_prose_only=False,
                    release_count=5,
                    skip_notice=False,
                    macos_runs=False,
                    macos_path=None,
                    macos_gate_runs=False,
                ),
            ),
            (
                "changes job failure on integration push keeps full Linux checks without macOS",
                dict(
                    event_name="push",
                    ref="refs/heads/agent-main",
                    ref_type="branch",
                    changes_failed=True,
                ),
                dict(
                    changes_runs=True,
                    linux_runs=True,
                    linux_prose_only=False,
                    release_count=5,
                    skip_notice=False,
                    macos_runs=False,
                    macos_path=None,
                    macos_gate_runs=False,
                ),
            ),
            (
                "release PR targeting main bypasses narrowing and runs full Linux without macOS",
                dict(
                    event_name="pull_request",
                    action="opened",
                    base_ref="main",
                ),
                dict(
                    changes_runs=False,
                    linux_runs=True,
                    linux_prose_only=False,
                    release_count=5,
                    skip_notice=False,
                    macos_runs=False,
                    macos_path=None,
                    macos_gate_runs=False,
                ),
            ),
            (
                "release push to main bypasses narrowing and runs full Linux without macOS",
                dict(
                    event_name="push",
                    ref="refs/heads/main",
                    ref_type="branch",
                ),
                dict(
                    changes_runs=False,
                    linux_runs=True,
                    linux_prose_only=False,
                    release_count=5,
                    skip_notice=False,
                    macos_runs=False,
                    macos_path=None,
                    macos_gate_runs=False,
                ),
            ),
            (
                "manual workflow_dispatch bypasses narrowing and runs full Linux and direct macOS checks",
                dict(
                    event_name="workflow_dispatch",
                    ref="refs/heads/agent-main",
                    ref_type="branch",
                ),
                dict(
                    changes_runs=False,
                    linux_runs=True,
                    linux_prose_only=False,
                    release_count=5,
                    skip_notice=False,
                    macos_runs=True,
                    macos_path="direct",
                    macos_gate_runs=True,
                ),
            ),
            (
                "changes job failure on PR falls back to full Linux without macOS checks",
                dict(
                    event_name="pull_request",
                    action="synchronize",
                    base_ref="agent-main",
                    changes_failed=True,
                ),
                dict(
                    changes_runs=True,
                    linux_runs=True,
                    linux_prose_only=False,
                    release_count=5,
                    skip_notice=False,
                    macos_runs=False,
                    macos_path=None,
                    macos_gate_runs=False,
                ),
            ),
            (
                "PR with missing base_ref keeps Linux without macOS",
                dict(
                    event_name="pull_request",
                    action="opened",
                    base_ref="",
                    changes_outputs={"portable": "false", "prose_only": "false", "superseded": "false"},
                ),
                dict(
                    changes_runs=True,
                    linux_runs=True,
                    linux_prose_only=False,
                    release_count=5,
                    skip_notice=False,
                    macos_runs=False,
                    macos_path=None,
                    macos_gate_runs=False,
                ),
            ),
            (
                "closed PR skips changes, linux and macOS",
                dict(
                    event_name="pull_request",
                    action="closed",
                    base_ref="agent-main",
                ),
                dict(
                    changes_runs=False,
                    linux_runs=False,
                    linux_prose_only=False,
                    release_count=0,
                    skip_notice=False,
                    macos_runs=False,
                    macos_path=None,
                    macos_gate_runs=False,
                ),
            ),
            (
                "cancelled workflow does not run linux or macOS",
                dict(
                    event_name="pull_request",
                    action="synchronize",
                    base_ref="agent-main",
                    cancelled=True,
                ),
                dict(
                    changes_runs=False,
                    linux_runs=False,
                    linux_prose_only=False,
                    release_count=0,
                    skip_notice=False,
                    macos_runs=False,
                    macos_path=None,
                    macos_gate_runs=False,
                ),
            ),
        ]

        for label, kwargs, expected in cases:
            with self.subTest(label=label):
                sim = self._simulate(**kwargs)
                self.assertEqual(sim["changes_runs"], expected["changes_runs"])
                self.assertEqual(sim["linux_runs"], expected["linux_runs"])
                self.assertEqual(sim["macos_runs"], expected["macos_runs"])
                self.assertEqual(sim["macos_direct_runs"], expected["macos_path"] == "direct")
                self.assertEqual(sim["macos_scoped_runs"], expected["macos_path"] == "scoped")
                self.assertEqual(sim["macos_gate_runs"], expected["macos_gate_runs"])
                if sim["linux_runs"]:
                    self.assertEqual(_eval_linux_runs_prose_only(sim["linux_steps"]), expected["linux_prose_only"])
                    self.assertEqual(_eval_linux_runs_full_ci(sim["linux_steps"]), not expected["linux_prose_only"])
                    setup_steps = [s for s in sim["linux_steps"] if _is_full_ci_setup_step(s)]
                    if expected["linux_prose_only"]:
                        self.assertEqual(setup_steps, [], "prose-only Linux job must skip Rust cache, test/deny tool installs, sysctl and bwrap checks")
                    else:
                        self.assertEqual(len(setup_steps), 4, "full Linux job must run Rust cache, tool installs, sysctl and bwrap checks")
                linux_release = [s for s in sim["linux_steps"] if is_release_step(s)]
                self.assertEqual(len(linux_release), expected["release_count"])
                has_skip_notice = any(
                    "skipping" in step.get("run", "").lower() and "native macos" in step.get("run", "").lower()
                    for step in sim["linux_steps"]
                )
                self.assertEqual(has_skip_notice, expected["skip_notice"])
                # Linux-only prose/release steps and skip notices must never leak into macOS via *checks.
                if sim["macos_runs"]:
                    self.assertTrue(_eval_linux_runs_full_ci(sim["macos_steps"]))
                    self.assertFalse(_eval_linux_runs_prose_only(sim["macos_steps"]))
                macos_release = [s for s in sim["macos_steps"] if is_release_step(s)]
                self.assertEqual(macos_release, [])
                self.assertFalse(
                    any(
                        "skipping" in step.get("run", "").lower() and "native macos" in step.get("run", "").lower()
                        for step in sim["macos_steps"]
                    )
                )


class CiScopeClassifierTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workflow = parse_workflow_yaml(WORKFLOW_PATH.read_text(encoding="utf-8"))
        cls.detect_script = extract_detect_script(cls.workflow)

    def _init_repo(self, initial_files):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name) / "repo"
        root.mkdir()
        env = _git_env(root)
        subprocess.run(["git", "init", "-q", "-b", "agent-main"], cwd=root, env=env, check=True)
        self._write_files(root, initial_files)
        subprocess.run(["git", "add", "-A"], cwd=root, env=env, check=True)
        subprocess.run(["git", "commit", "-q", "-m", "base"], cwd=root, env=env, check=True)
        base_sha = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, env=env, text=True).strip()
        return root, env, base_sha

    def _write_files(self, root, files):
        for rel, value in files.items():
            target = root / rel
            if value is None:
                if target.exists() or target.is_symlink():
                    target.unlink()
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            if isinstance(value, tuple) and value[0] == "symlink":
                if target.exists() or target.is_symlink():
                    target.unlink()
                target.symlink_to(value[1])
            elif isinstance(value, tuple) and value[0] == "exec":
                target.write_text(value[1], encoding="utf-8")
                target.chmod(0o755)
            elif isinstance(value, bytes):
                target.write_bytes(value)
            else:
                target.write_text(value, encoding="utf-8")

    def _commit(self, root, env, changes, message="change"):
        self._write_files(root, changes)
        subprocess.run(["git", "add", "-A"], cwd=root, env=env, check=True)
        subprocess.run(["git", "commit", "-q", "--allow-empty", "-m", message], cwd=root, env=env, check=True)
        return subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, env=env, text=True).strip()

    def _run_detect(self, root, git_env, extra_env):
        out_file = root.parent / "github_output.txt"
        if out_file.exists():
            out_file.unlink()
        env = dict(git_env)
        env["GITHUB_OUTPUT"] = str(out_file)
        env.update(extra_env)
        proc = subprocess.run(
            [sys.executable, "-I", "-B", "-c", self.detect_script],
            cwd=root,
            env=env,
            capture_output=True,
            text=True,
        )
        self.assertEqual(
            proc.returncode,
            0,
            f"detect exited {proc.returncode}\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}",
        )
        outputs = {}
        if out_file.exists():
            for line in out_file.read_text(encoding="utf-8").splitlines():
                if "=" in line:
                    key, val = line.split("=", 1)
                    outputs[key] = val
        return outputs, proc.stdout

    def _base_workspace_files(self):
        return {
            "Cargo.toml": '[workspace]\nmembers = ["crates/*"]\n[workspace.package]\nversion = "0.1.0"\n',
            "README.md": "# satellites\n",
            "ARCHITECTURE.md": "# architecture\n",
            "AGENTS.md": "# agents\n",
            "docs/design/cw-kit/1_overview.md": "# overview\n",
            "docs/advisor-review.md": "# advisor\n",
            "docs/shared.md": "# shared\n",
            "crates/cw-base/Cargo.toml": '[package]\nname = "cw-base"\nversion = "0.1.0"\nreadme = "README.md"\n',
            "crates/cw-base/README.md": "# cw-base\n",
            "crates/cw-base/src/lib.rs": "pub fn answer() -> u32 { 42 }\n",
            "crates/cw-base/tests/error.rs": "#[test]\nfn ok() { assert_eq!(1, 1); }\n",
            "crates/cw-sandbox/Cargo.toml": '[package]\nname = "cw-sandbox"\nversion = "0.1.0"\nreadme = "README.md"\n',
            "crates/cw-sandbox/README.md": "# cw-sandbox\n",
            "crates/cw-sandbox/src/lib.rs": '#[doc = include_str!("../README.md")]\npub fn check() {}\n',
            "crates/cw-supervise/Cargo.toml": '[package]\nname = "cw-supervise"\nversion = "0.1.0"\nreadme = "README.md"\n',
            "crates/cw-supervise/CHANGELOG.md": "# changelog\n",
            "crates/cw-supervise/src/lib.rs": "pub fn run() {}\n",
        }

    def test_pr_classification_matrix(self):
        cases = [
            (
                "design doc outside crates is proven prose-only and portable",
                {"docs/design/cw-kit/1_overview.md": "# overview\nupdated\n"},
                dict(portable="true", prose_only="true"),
            ),
            (
                "root prose docs are proven prose-only and portable",
                {"README.md": "# satellites\nclarified\n", "ARCHITECTURE.md": "# architecture\nclarified\n"},
                dict(portable="true", prose_only="true"),
            ),
            (
                "move within docs is proven prose-only",
                {"docs/advisor-review.md": None, "docs/advisor-review-renamed.md": "# advisor\n"},
                dict(portable="true", prose_only="true"),
            ),
            (
                "portable pure Rust in cw-base is portable but NOT prose-only",
                {"crates/cw-base/src/lib.rs": "pub fn answer() -> u32 { 43 }\n"},
                dict(portable="true", prose_only="false"),
            ),
            (
                "portable Rust test is portable but NOT prose-only",
                {"crates/cw-base/tests/error.rs": "#[test]\nfn ok() { assert_eq!(2, 2); }\n"},
                dict(portable="true", prose_only="false"),
            ),
            (
                "shipped crate README is neither portable nor prose-only",
                {"crates/cw-base/README.md": "# cw-base\nupdated\n"},
                dict(portable="false", prose_only="false"),
            ),
            (
                "include_str! crate README is neither portable nor prose-only",
                {"crates/cw-sandbox/README.md": "# cw-sandbox\nupdated\n"},
                dict(portable="false", prose_only="false"),
            ),
            (
                "shipped crate CHANGELOG is neither portable nor prose-only",
                {"crates/cw-supervise/CHANGELOG.md": "# changelog\n- entry\n"},
                dict(portable="false", prose_only="false"),
            ),
            (
                "move from shipped crate README into docs inspects removed side and stays full",
                {"crates/cw-base/README.md": None, "docs/moved-readme.md": "# cw-base\n"},
                dict(portable="false", prose_only="false"),
            ),
            (
                "move from docs into shipped crate README inspects added side and stays full",
                {"docs/advisor-review.md": None, "crates/cw-base/moved.md": "# advisor\n"},
                dict(portable="false", prose_only="false"),
            ),
            (
                "build input Cargo.toml alongside prose doc stays full",
                {"docs/design/cw-kit/1_overview.md": "# updated\n", "Cargo.toml": '[workspace]\nmembers = ["crates/*"]\n# comment\n'},
                dict(portable="false", prose_only="false"),
            ),
            (
                "workflow file change stays full",
                {".github/workflows/ci.yml": "name: ci\n"},
                dict(portable="false", prose_only="false"),
            ),
            (
                "script README outside docs and root stays full",
                {"scripts/redact-bench/README.md": "# bench\n"},
                dict(portable="false", prose_only="false"),
            ),
            (
                "non-Markdown asset under docs stays full",
                {"docs/assets/logo.svg": "<svg/>\n"},
                dict(portable="false", prose_only="false"),
            ),
            (
                "symlink Markdown file is uncertain and stays full",
                {"docs/link.md": ("symlink", "advisor-review.md")},
                dict(portable="false", prose_only="false"),
            ),
            (
                "executable Markdown file is uncertain and stays full",
                {"docs/exec.md": ("exec", "# exec\n")},
                dict(portable="false", prose_only="false"),
            ),
            (
                "binary NUL byte in Markdown is uncertain and stays full",
                {"docs/design/cw-kit/1_overview.md": b"# binary\x00doc\n"},
                dict(portable="false", prose_only="false"),
            ),
            (
                "invalid UTF-8 in Markdown is uncertain and stays full",
                {"docs/design/cw-kit/1_overview.md": b"\xff\xfeinvalid\n"},
                dict(portable="false", prose_only="false"),
            ),
            (
                "empty diff is uncertain and stays full",
                {},
                dict(portable="false", prose_only="false"),
            ),
        ]

        for label, changes, expected in cases:
            with self.subTest(label=label):
                root, env, base_sha = self._init_repo(self._base_workspace_files())
                self._commit(root, env, changes)
                outputs, _ = self._run_detect(
                    root,
                    env,
                    {
                        "EVENT_NAME": "pull_request",
                        "BASE_REF": "agent-main",
                        "PR_BASE": base_sha,
                    },
                )
                self.assertEqual(outputs.get("portable"), expected["portable"])
                self.assertEqual(outputs.get("prose_only"), expected["prose_only"])

    def test_markdown_referenced_as_build_input_retains_full_coverage(self):
        cases = [
            (
                "docs markdown loaded via relative include_str! in Rust",
                {"crates/cw-base/src/lib.rs": '#[doc = include_str!("../../../docs/shared.md")]\npub fn a() {}\n'},
                {"docs/shared.md": "# shared changed\n"},
            ),
            (
                "docs markdown loaded via concat!(env!(CARGO_MANIFEST_DIR), ...) in Rust",
                {
                    "crates/cw-base/src/lib.rs": (
                        '#[doc = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/shared.md"))]\n'
                        "pub fn a() {}\n"
                    )
                },
                {"docs/shared.md": "# shared changed\n"},
            ),
            (
                "root README referenced by crate readme = ../../README.md",
                {"crates/cw-base/Cargo.toml": '[package]\nname = "cw-base"\nversion = "0.1.0"\nreadme = "../../README.md"\n'},
                {"README.md": "# root readme changed\n"},
            ),
            (
                "root README inherited via workspace.package readme",
                {
                    "Cargo.toml": '[workspace]\nmembers = ["crates/*"]\n[workspace.package]\nversion = "0.1.0"\nreadme = "README.md"\n',
                    "crates/cw-base/Cargo.toml": '[package]\nname = "cw-base"\nversion = "0.1.0"\nreadme.workspace = true\n',
                },
                {"README.md": "# root readme changed\n"},
            ),
            (
                "docs markdown matched by crate package.include glob",
                {
                    "crates/cw-base/Cargo.toml": (
                        '[package]\nname = "cw-base"\nversion = "0.1.0"\n'
                        'include = ["src/**", "../../docs/*.md"]\n'
                    )
                },
                {"docs/shared.md": "# included by package\n"},
            ),
            (
                "docs markdown matched by crate package.include directory entry",
                {
                    "crates/cw-base/Cargo.toml": (
                        '[package]\nname = "cw-base"\nversion = "0.1.0"\n'
                        'include = ["src/**", "../../docs"]\n'
                    )
                },
                {"docs/shared.md": "# included by directory\n"},
            ),
            (
                "docs markdown loaded via bracketed include_str![...] macro",
                {"crates/cw-base/src/lib.rs": 'pub const DOC: &str = include_str!["../../../docs/shared.md"];\n'},
                {"docs/shared.md": "# bracket include\n"},
            ),
            (
                "root README implicitly shipped by root [package] omitting readme key",
                {
                    "Cargo.toml": (
                        '[package]\nname = "root-pkg"\nversion = "0.1.0"\n'
                        '[workspace]\nmembers = ["crates/*"]\n'
                    )
                },
                {"README.md": "# implicit root readme\n"},
            ),
        ]

        for label, extra_base, changes in cases:
            with self.subTest(label=label):
                files = self._base_workspace_files()
                files.update(extra_base)
                root, env, base_sha = self._init_repo(files)
                self._commit(root, env, changes)
                outputs, _ = self._run_detect(
                    root,
                    env,
                    {
                        "EVENT_NAME": "pull_request",
                        "BASE_REF": "agent-main",
                        "PR_BASE": base_sha,
                    },
                )
                self.assertEqual(outputs.get("prose_only"), "false")
                self.assertEqual(outputs.get("portable"), "false")

    def test_custom_build_scripts_mark_build_inputs_uncertain(self):
        root_build_rs = (
            'use std::{env, fs, path::Path};\n'
            'fn main() {\n'
            '    let help = fs::read_to_string("docs/help.md").unwrap();\n'
            '    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("help.rs");\n'
            '    fs::write(out, format!("pub const HELP: &str = {help:?};\\n")).unwrap();\n'
            '}\n'
        )
        uncertain_pr_cases = [
            (
                "root package auto-discovered build.rs reading docs/help.md",
                {
                    "Cargo.toml": '[package]\nname = "root-pkg"\nversion = "0.1.0"\nedition = "2021"\nreadme = false\n',
                    "build.rs": root_build_rs,
                    "src/lib.rs": 'include!(concat!(env!("OUT_DIR"), "/help.rs"));\n',
                    "docs/help.md": "# help\n",
                },
                {"docs/help.md": "# help updated\n"},
            ),
            (
                "root package explicit build = custom_build.rs",
                {
                    "Cargo.toml": (
                        '[package]\nname = "root-pkg"\nversion = "0.1.0"\n'
                        'readme = false\nbuild = "custom_build.rs"\n'
                    ),
                    "custom_build.rs": root_build_rs,
                    "src/lib.rs": "pub fn ok() {}\n",
                    "docs/help.md": "# help\n",
                },
                {"docs/help.md": "# help updated\n"},
            ),
            (
                "member crate auto-discovered build.rs",
                {"crates/cw-base/build.rs": "fn main() {}\n"},
                {"docs/shared.md": "# shared updated\n"},
            ),
            (
                "member crate explicit build script path present",
                {
                    "crates/cw-base/Cargo.toml": (
                        '[package]\nname = "cw-base"\nversion = "0.1.0"\n'
                        'readme = "README.md"\nbuild = "scripts/gen.rs"\n'
                    ),
                    "crates/cw-base/scripts/gen.rs": "fn main() {}\n",
                },
                {"docs/shared.md": "# shared updated\n"},
            ),
            (
                "member crate explicit build script path absent fails closed",
                {
                    "crates/cw-base/Cargo.toml": (
                        '[package]\nname = "cw-base"\nversion = "0.1.0"\n'
                        'readme = "README.md"\nbuild = "scripts/missing.rs"\n'
                    ),
                },
                {"docs/shared.md": "# shared updated\n"},
            ),
            (
                "member crate build = true fails closed",
                {
                    "crates/cw-base/Cargo.toml": (
                        '[package]\nname = "cw-base"\nversion = "0.1.0"\n'
                        'readme = "README.md"\nbuild = true\n'
                    ),
                },
                {"docs/shared.md": "# shared updated\n"},
            ),
            (
                "member crate build list value fails closed",
                {
                    "crates/cw-base/Cargo.toml": (
                        '[package]\nname = "cw-base"\nversion = "0.1.0"\n'
                        'readme = "README.md"\nbuild = ["a.rs"]\n'
                    ),
                },
                {"docs/shared.md": "# shared updated\n"},
            ),
            (
                "member crate build table value fails closed",
                {
                    "crates/cw-base/Cargo.toml": (
                        '[package]\nname = "cw-base"\nversion = "0.1.0"\n'
                        'readme = "README.md"\nbuild = { workspace = true }\n'
                    ),
                },
                {"docs/shared.md": "# shared updated\n"},
            ),
            (
                "member crate falsy non-bool build = 0 fails closed",
                {
                    "crates/cw-base/Cargo.toml": (
                        '[package]\nname = "cw-base"\nversion = "0.1.0"\n'
                        'readme = "README.md"\nbuild = 0\n'
                    ),
                },
                {"docs/shared.md": "# shared updated\n"},
            ),
            (
                "case-variant BUILD.RS at package root fails closed",
                {"crates/cw-base/BUILD.RS": "fn main() {}\n"},
                {"docs/shared.md": "# shared updated\n"},
            ),
            (
                "portable Rust plus Markdown PR with auto-discovered build.rs stays full",
                {"crates/cw-base/build.rs": "fn main() {}\n"},
                {
                    "crates/cw-base/src/lib.rs": "pub fn answer() -> u32 { 43 }\n",
                    "docs/shared.md": "# shared updated\n",
                },
            ),
        ]

        for label, extra_base, changes in uncertain_pr_cases:
            with self.subTest(label=label):
                files = self._base_workspace_files()
                files.update(extra_base)
                root, env, base_sha = self._init_repo(files)
                self._commit(root, env, changes)
                outputs, _ = self._run_detect(
                    root,
                    env,
                    {
                        "EVENT_NAME": "pull_request",
                        "BASE_REF": "agent-main",
                        "PR_BASE": base_sha,
                    },
                )
                self.assertEqual(outputs.get("portable"), "false")
                self.assertEqual(outputs.get("prose_only"), "false")
                self.assertEqual(outputs.get("prose_reason"), "uncertain-build-inputs")

        # Integration push to agent-main must also fail closed when a build script is present.
        files = self._base_workspace_files()
        files["crates/cw-base/build.rs"] = "fn main() {}\n"
        root, env, base_sha = self._init_repo(files)
        self._commit(root, env, {"docs/shared.md": "# shared updated\n"})
        api = MockGitHubAPI(
            lambda _path, _headers: (
                200,
                json.dumps(
                    {
                        "workflow_runs": [
                            {
                                "head_sha": base_sha,
                                "head_branch": "agent-main",
                                "event": "push",
                                "status": "completed",
                                "conclusion": "success",
                            }
                        ]
                    }
                ),
            )
        )
        self.addCleanup(api.close)
        outputs, _ = self._run_detect(
            root,
            env,
            {
                "EVENT_NAME": "push",
                "REF": "refs/heads/agent-main",
                "PUSH_BEFORE": base_sha,
                "PUSH_FORCED": "false",
                "GITHUB_REPOSITORY": "constellation-works/satellites",
                "GITHUB_API_URL": api.url,
                "GITHUB_TOKEN": "test-token",
            },
        )
        self.assertEqual(outputs.get("portable"), "false")
        self.assertEqual(outputs.get("prose_only"), "false")
        self.assertEqual(outputs.get("prose_reason"), "uncertain-build-inputs")

        # Non-active or non-build-script files must still allow prose-only narrowing.
        narrow_cases = [
            (
                "build = false disables unused build.rs discovery",
                {
                    "crates/cw-base/Cargo.toml": (
                        '[package]\nname = "cw-base"\nversion = "0.1.0"\n'
                        'readme = "README.md"\nbuild = false\n'
                    ),
                    "crates/cw-base/build.rs": "fn main() {}\n",
                },
                {"docs/design/cw-kit/1_overview.md": "# overview updated\n"},
            ),
            (
                "integration test named tests/build.rs is not a Cargo build script",
                {
                    "crates/cw-mcp/Cargo.toml": (
                        '[package]\nname = "cw-mcp"\nversion = "0.1.0"\nreadme = "README.md"\n'
                    ),
                    "crates/cw-mcp/tests/build.rs": "#[test]\nfn ok() {}\n",
                },
                {"docs/design/cw-kit/1_overview.md": "# overview updated\n"},
            ),
            (
                "virtual workspace root build.rs without root [package] is not auto-discovered",
                {"build.rs": "fn main() {}\n"},
                {"docs/design/cw-kit/1_overview.md": "# overview updated\n"},
            ),
        ]

        for label, extra_base, changes in narrow_cases:
            with self.subTest(label=label):
                files = self._base_workspace_files()
                files.update(extra_base)
                root, env, base_sha = self._init_repo(files)
                self._commit(root, env, changes)
                outputs, _ = self._run_detect(
                    root,
                    env,
                    {
                        "EVENT_NAME": "pull_request",
                        "BASE_REF": "agent-main",
                        "PR_BASE": base_sha,
                    },
                )
                self.assertEqual(outputs.get("portable"), "true")
                self.assertEqual(outputs.get("prose_only"), "true")
                self.assertEqual(outputs.get("prose_reason"), "proven-prose-only")

        # Even with build = false, include_str! inside build.rs still marks its target as a build input.
        files = self._base_workspace_files()
        files.update(
            {
                "crates/cw-base/Cargo.toml": (
                    '[package]\nname = "cw-base"\nversion = "0.1.0"\n'
                    'readme = "README.md"\nbuild = false\n'
                ),
                "crates/cw-base/build.rs": 'const DOC: &str = include_str!("../../docs/shared.md");\n',
            }
        )
        root, env, base_sha = self._init_repo(files)
        self._commit(root, env, {"docs/shared.md": "# shared updated\n"})
        outputs, _ = self._run_detect(
            root,
            env,
            {
                "EVENT_NAME": "pull_request",
                "BASE_REF": "agent-main",
                "PR_BASE": base_sha,
            },
        )
        self.assertEqual(outputs.get("portable"), "false")
        self.assertEqual(outputs.get("prose_only"), "false")
        self.assertEqual(outputs.get("prose_reason"), "build-input-markdown")

    def test_integration_push_coverage_and_fallbacks(self):
        root, env, base_sha = self._init_repo(self._base_workspace_files())
        self._commit(root, env, {"docs/design/cw-kit/1_overview.md": "# updated prose\n"})

        def run_push_with_api(status_code, payload_obj, *, extra_env=None):
            api = MockGitHubAPI(lambda _path, _headers: (status_code, json.dumps(payload_obj)))
            self.addCleanup(api.close)
            call_env = {
                "EVENT_NAME": "push",
                "REF": "refs/heads/agent-main",
                "PUSH_BEFORE": base_sha,
                "PUSH_FORCED": "false",
                "GITHUB_REPOSITORY": "constellation-works/satellites",
                "GITHUB_API_URL": api.url,
                "GITHUB_TOKEN": "test-token",
            }
            if extra_env:
                call_env.update(extra_env)
            return self._run_detect(root, env, call_env), api.requests

        # 1. Covered previous push on agent-main -> prose_only=true, portable=false (macOS skips on a covered prose-only push).
        (outputs, _), reqs = run_push_with_api(
            200,
            {
                "workflow_runs": [
                    {
                        "head_sha": base_sha,
                        "head_branch": "agent-main",
                        "event": "push",
                        "status": "completed",
                        "conclusion": "success",
                    }
                ]
            },
        )
        self.assertEqual(outputs.get("prose_only"), "true")
        self.assertEqual(outputs.get("portable"), "false")
        self.assertEqual(len(reqs), 1)
        self.assertEqual(reqs[0]["auth"], "Bearer test-token")

        # 2. Covered by successful manual workflow_dispatch on agent-main -> prose_only=true.
        (outputs, _), _ = run_push_with_api(
            200,
            {
                "workflow_runs": [
                    {
                        "head_sha": base_sha,
                        "head_branch": "agent-main",
                        "event": "workflow_dispatch",
                        "status": "completed",
                        "conclusion": "success",
                    }
                ]
            },
        )
        self.assertEqual(outputs.get("prose_only"), "true")
        self.assertEqual(outputs.get("portable"), "false")

        # 3. Uncovered previous pushes fail closed to full coverage.
        uncovered_cases = [
            ("failed previous push", 200, {"workflow_runs": [{"id": 1, "created_at": "2026-12-20T00:00:00Z", "head_sha": base_sha, "head_branch": "agent-main", "event": "push", "status": "completed", "conclusion": "failure"}]}, {}),
            ("newer failed run supersedes earlier success", 200, {"workflow_runs": [{"id": 1, "created_at": "2026-12-20T00:00:00Z", "head_sha": base_sha, "head_branch": "agent-main", "event": "push", "status": "completed", "conclusion": "success"}, {"id": 2, "created_at": "2026-12-20T01:00:00Z", "head_sha": base_sha, "head_branch": "agent-main", "event": "workflow_dispatch", "status": "completed", "conclusion": "failure"}]}, {}),
            ("cancelled previous push", 200, {"workflow_runs": [{"id": 1, "created_at": "2026-12-20T00:00:00Z", "head_sha": base_sha, "head_branch": "agent-main", "event": "push", "status": "completed", "conclusion": "cancelled"}]}, {}),
            ("in-progress previous push", 200, {"workflow_runs": [{"head_sha": base_sha, "head_branch": "agent-main", "event": "push", "status": "in_progress", "conclusion": None}]}, {}),
            ("only pull_request run on base sha", 200, {"workflow_runs": [{"head_sha": base_sha, "head_branch": "agent-main", "event": "pull_request", "status": "completed", "conclusion": "success"}]}, {}),
            ("empty workflow_runs", 200, {"workflow_runs": []}, {}),
            ("API 500 error", 500, {"message": "error"}, {}),
            ("API 403 error", 403, {"message": "forbidden"}, {}),
            ("missing token", 200, {"workflow_runs": [{"head_sha": base_sha, "head_branch": "agent-main", "event": "push", "status": "completed", "conclusion": "success"}]}, {"GITHUB_TOKEN": ""}),
            ("forced push", 200, {"workflow_runs": [{"head_sha": base_sha, "head_branch": "agent-main", "event": "push", "status": "completed", "conclusion": "success"}]}, {"PUSH_FORCED": "true"}),
            ("zero before SHA (new branch)", 200, {"workflow_runs": []}, {"PUSH_BEFORE": "0" * 40}),
            ("release branch push to main", 200, {"workflow_runs": [{"head_sha": base_sha, "head_branch": "main", "event": "push", "status": "completed", "conclusion": "success"}]}, {"REF": "refs/heads/main"}),
        ]
        for label, code, payload, extra in uncovered_cases:
            with self.subTest(label=label):
                (outputs, _), _ = run_push_with_api(code, payload, extra_env=extra)
                self.assertEqual(outputs.get("prose_only"), "false")
                self.assertEqual(outputs.get("portable"), "false")

    def test_integration_push_superseded_detection(self):
        root, env, base_sha = self._init_repo(self._base_workspace_files())
        head_sha = self._commit(root, env, {"docs/design/cw-kit/1_overview.md": "# updated prose\n"})
        newer_sha = "f" * 40

        def run_push_with_routes(routes, *, extra_env=None):
            def handler(path, _headers):
                parsed = urllib.parse.urlsplit(path)
                if parsed.path in routes:
                    status_code, payload_obj = routes[parsed.path]
                    return status_code, json.dumps(payload_obj)
                return 404, json.dumps({"message": "not found"})

            api = MockGitHubAPI(handler)
            self.addCleanup(api.close)
            call_env = {
                "EVENT_NAME": "push",
                "REF": "refs/heads/agent-main",
                "PUSH_BEFORE": base_sha,
                "PUSH_FORCED": "false",
                "GITHUB_REPOSITORY": "constellation-works/satellites",
                "GITHUB_API_URL": api.url,
                "GITHUB_TOKEN": "test-token",
            }
            if extra_env:
                call_env.update(extra_env)
            return self._run_detect(root, env, call_env)

        runs_path = "/repos/constellation-works/satellites/actions/workflows/ci.yml/runs"
        ref_path = "/repos/constellation-works/satellites/git/ref/heads/agent-main"
        cases = [
            (
                "uncovered push superseded by newer agent-main tip sets superseded=true",
                {
                    runs_path: (200, {"workflow_runs": []}),
                    ref_path: (200, {"ref": "refs/heads/agent-main", "object": {"sha": newer_sha}}),
                },
                {},
                dict(prose_only="false", superseded="true"),
            ),
            (
                "uncovered push still at agent-main tip sets superseded=false",
                {
                    runs_path: (200, {"workflow_runs": []}),
                    ref_path: (200, {"ref": "refs/heads/agent-main", "object": {"sha": head_sha}}),
                },
                {},
                dict(prose_only="false", superseded="false"),
            ),
            (
                "proven prose-only push does not set superseded even if tip moved",
                {
                    runs_path: (
                        200,
                        {
                            "workflow_runs": [
                                {
                                    "head_sha": base_sha,
                                    "head_branch": "agent-main",
                                    "event": "push",
                                    "status": "completed",
                                    "conclusion": "success",
                                }
                            ]
                        },
                    ),
                    ref_path: (200, {"ref": "refs/heads/agent-main", "object": {"sha": newer_sha}}),
                },
                {},
                dict(prose_only="true", superseded="false"),
            ),
            (
                "ref API failure fails closed to superseded=false",
                {
                    runs_path: (200, {"workflow_runs": []}),
                    ref_path: (500, {"message": "error"}),
                },
                {},
                dict(prose_only="false", superseded="false"),
            ),
            (
                "missing token fails closed to superseded=false",
                {
                    runs_path: (200, {"workflow_runs": []}),
                    ref_path: (200, {"ref": "refs/heads/agent-main", "object": {"sha": newer_sha}}),
                },
                {"GITHUB_TOKEN": ""},
                dict(prose_only="false", superseded="false"),
            ),
            (
                "malformed ref SHA fails closed to superseded=false",
                {
                    runs_path: (200, {"workflow_runs": []}),
                    ref_path: (200, {"ref": "refs/heads/agent-main", "object": {"sha": "not-a-sha"}}),
                },
                {},
                dict(prose_only="false", superseded="false"),
            ),
        ]
        for label, routes, extra, expected in cases:
            with self.subTest(label=label):
                outputs, _ = run_push_with_routes(routes, extra_env=extra)
                self.assertEqual(outputs.get("prose_only"), expected["prose_only"])
                self.assertEqual(outputs.get("superseded"), expected["superseded"])

    def test_manual_release_and_uncertain_event_bypasses(self):
        root, env, base_sha = self._init_repo(self._base_workspace_files())
        self._commit(root, env, {"docs/design/cw-kit/1_overview.md": "# updated\n"})
        cases = [
            ("workflow_dispatch bypasses narrowing", {"EVENT_NAME": "workflow_dispatch", "REF": "refs/heads/agent-main"}),
            ("release PR to main bypasses narrowing", {"EVENT_NAME": "pull_request", "BASE_REF": "main", "PR_BASE": base_sha}),
            ("PR with missing BASE_REF fails closed", {"EVENT_NAME": "pull_request", "BASE_REF": "", "PR_BASE": base_sha}),
            ("PR with missing PR_BASE fails closed", {"EVENT_NAME": "pull_request", "BASE_REF": "agent-main", "PR_BASE": ""}),
            ("PR with unknown non-ancestor SHA fails closed", {"EVENT_NAME": "pull_request", "BASE_REF": "agent-main", "PR_BASE": "a" * 40}),
        ]
        for label, extra in cases:
            with self.subTest(label=label):
                outputs, _ = self._run_detect(root, env, extra)
                self.assertEqual(outputs.get("prose_only"), "false")
                self.assertEqual(outputs.get("portable"), "false")

    def test_real_workspace_manifests_and_include_str(self):
        """Copy live workspace Cargo.toml and cw-sandbox lib.rs into a temp repo and verify classification."""
        files = {
            "Cargo.toml": (REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8"),
            "README.md": (REPO_ROOT / "README.md").read_text(encoding="utf-8"),
            "docs/design/cw-kit/1_overview.md": (REPO_ROOT / "docs/design/cw-kit/1_overview.md").read_text(encoding="utf-8"),
            "crates/cw-sandbox/src/lib.rs": (REPO_ROOT / "crates/cw-sandbox/src/lib.rs").read_text(encoding="utf-8"),
            "crates/cw-sandbox/README.md": (REPO_ROOT / "crates/cw-sandbox/README.md").read_text(encoding="utf-8"),
            "crates/cw-mcp/tests/build.rs": (REPO_ROOT / "crates/cw-mcp/tests/build.rs").read_text(encoding="utf-8"),
        }
        for manifest in sorted((REPO_ROOT / "crates").glob("*/Cargo.toml")):
            rel = manifest.relative_to(REPO_ROOT).as_posix()
            files[rel] = manifest.read_text(encoding="utf-8")

        root, env, base_sha = self._init_repo(files)
        self._commit(root, env, {"docs/design/cw-kit/1_overview.md": files["docs/design/cw-kit/1_overview.md"] + "\nNote.\n"})
        outputs, _ = self._run_detect(
            root,
            env,
            {"EVENT_NAME": "pull_request", "BASE_REF": "agent-main", "PR_BASE": base_sha},
        )
        self.assertEqual(outputs.get("prose_only"), "true")

        root2, env2, base_sha2 = self._init_repo(files)
        self._commit(root2, env2, {"crates/cw-sandbox/README.md": files["crates/cw-sandbox/README.md"] + "\nNote.\n"})
        outputs2, _ = self._run_detect(
            root2,
            env2,
            {"EVENT_NAME": "pull_request", "BASE_REF": "agent-main", "PR_BASE": base_sha2},
        )
        self.assertEqual(outputs2.get("prose_only"), "false")


class CiScopeSummaryParityTest(unittest.TestCase):
    CANONICAL_SUMMARY = (
        "CI runs full Linux checks except on changes outside main proven to touch only "
        "unshipped prose Markdown, where Linux runs make ci-prose and skips builds, tests "
        "and packaging with an explicit notice. For scope selection, the prior-run "
        "prerequisite applies only to agent-main pushes, not pull requests: an agent-main "
        "push needs the latest completed push or workflow_dispatch CI run on agent-main "
        "for its base commit to have succeeded. Native macOS runs only on mac-ci PRs and "
        "manual dispatches. Linux scope never selects native runs."
    )

    def _build_aligned_fixtures(self):
        guide = (
            "# satellites — agent guide\n\n"
            "## Gates\n\n"
            "- Check selection (see [README.md](README.md#development)):\n"
            f"  {SCOPE_SUMMARY_BEGIN}\n"
            "  [CI](.github/workflows/ci.yml) runs full Linux checks except on changes\n"
            "  outside `main` proven to touch only unshipped prose Markdown, where Linux\n"
            "  runs `make ci-prose` and skips builds, tests and packaging with an explicit\n"
            "  notice. For scope selection, the prior-run prerequisite applies **only** to\n"
            "  `agent-main` pushes, not pull requests: an `agent-main` push needs the\n"
            "  latest completed `push` or `workflow_dispatch` CI run on `agent-main` for\n"
            "  its base commit to have succeeded. Native macOS runs only on `mac-ci` PRs\n"
            "  and manual dispatches. Linux scope never selects native runs.\n"
            f"  {SCOPE_SUMMARY_END}\n\n"
            f"{CANON_BEGIN}\n"
            "## Standards from the constellation canon\n"
            f"{CANON_END}\n"
        )
        readme = (
            "## Development\n\n"
            f"{SCOPE_SUMMARY_BEGIN}\n"
            "[CI](.github/workflows/ci.yml) runs full Linux checks except on changes outside `main` proven to touch only unshipped prose Markdown,\n"
            "where Linux runs `make ci-prose` and skips builds, tests and packaging with an explicit notice. For scope selection,\n"
            "the prior-run prerequisite applies only to `agent-main` pushes, not pull requests: an `agent-main` push needs the latest completed `push` or `workflow_dispatch` CI run on `agent-main` for its base commit to have succeeded.\n"
            "Native macOS runs only on `mac-ci` PRs and manual dispatches. Linux scope never selects native runs.\n"
            f"{SCOPE_SUMMARY_END}\n\n"
            "Before tagging, dispatch `ci.yml` on the release branch.\n"
        )
        help_text = (
            "satellites make targets\n\n"
            "  make ci               Shared check suite\n"
            "                        Linux CI runs more after make ci (.github/workflows/ci.yml).\n"
            "                        CI scope:\n"
            "                          CI runs full Linux checks except on changes outside main proven\n"
            "                          to touch only unshipped prose Markdown, where Linux runs\n"
            "                          make ci-prose and skips builds, tests and packaging with an\n"
            "                          explicit notice. For scope selection, the prior-run\n"
            "                          prerequisite applies only to agent-main pushes, not pull\n"
            "                          requests: an agent-main push needs the latest completed push\n"
            "                          or workflow_dispatch CI run on agent-main for its base\n"
            "                          commit to have succeeded. Native macOS runs only on mac-ci\n"
            "                          PRs and manual dispatches. Linux scope never selects native\n"
            "                          runs.\n"
            "                        Before tagging, verify native success on the exact release commit.\n"
        )
        return {"guide": guide, "readme": readme, "help": help_text}

    def test_live_guide_readme_and_make_help_scope_summaries_match(self):
        # STD-04 §R13 structural guard: keep the bounded CI selection summary aligned
        # across AGENTS.md (outside the canon managed block), README.md and rendered make help.
        guide_text = GUIDE_PATH.read_text(encoding="utf-8")
        readme_text = README_PATH.read_text(encoding="utf-8")
        help_text = subprocess.run(
            ["make", "help"],
            cwd=REPO_ROOT,
            check=True,
            capture_output=True,
            text=True,
            encoding="utf-8",
        ).stdout
        canonical = check_ci_scope_summary_parity(guide_text, readme_text, help_text)
        self.assertIn(PRIOR_RUN_SCOPE_CLAIM, canonical)
        self.assertIn(NATIVE_MACOS_SCOPE_CLAIM, canonical)

    def test_fixtures_accept_matching_summaries_with_different_wrapping_and_markdown(self):
        fixtures = self._build_aligned_fixtures()
        canonical = check_ci_scope_summary_parity(
            fixtures["guide"], fixtures["readme"], fixtures["help"]
        )
        self.assertEqual(canonical, self.CANONICAL_SUMMARY)

        # Also accept bulleted Markdown wrapping and single-line inline `CI scope:` help text.
        bulleted_guide = (
            f"{SCOPE_SUMMARY_BEGIN}\n"
            "- [CI](.github/workflows/ci.yml) runs *full* Linux checks except on changes outside\n"
            "  `main` proven to touch only unshipped prose Markdown, where Linux runs `make ci-prose`\n"
            "  and skips builds, tests and packaging with an explicit notice. For scope selection,\n"
            "  the prior-run prerequisite applies only to `agent-main` pushes, not pull requests:\n"
            "  an `agent-main` push needs the latest completed `push` or `workflow_dispatch` CI run\n"
            "  on `agent-main` for its base commit to have succeeded. Native macOS runs only on\n"
            "  `mac-ci` PRs and manual dispatches. Linux scope never selects native runs.\n"
            f"{SCOPE_SUMMARY_END}\n"
        )
        inline_help = (
            "  make ci               Shared check suite\n"
            f"                        CI scope: {self.CANONICAL_SUMMARY}\n"
            "                        Before tagging, verify native success.\n"
        )
        self.assertEqual(
            check_ci_scope_summary_parity(bulleted_guide, fixtures["readme"], inline_help),
            self.CANONICAL_SUMMARY,
        )

    def test_fixtures_reject_missing_and_repeated_summaries_identifying_surface(self):
        fixtures = self._build_aligned_fixtures()
        guide = fixtures["guide"]
        readme = fixtures["readme"]
        help_text = fixtures["help"]
        guide_in_canon_only = (
            "# satellites — agent guide\n\n"
            f"{CANON_BEGIN}\n"
            f"{SCOPE_SUMMARY_BEGIN}\n"
            f"{self.CANONICAL_SUMMARY}\n"
            f"{SCOPE_SUMMARY_END}\n"
            f"{CANON_END}\n"
        )
        repeated_block = (
            f"\n{SCOPE_SUMMARY_BEGIN}\n{self.CANONICAL_SUMMARY}\n{SCOPE_SUMMARY_END}\n"
        )
        cases = [
            ("missing summary in AGENTS.md", "# guide only\n", readme, help_text, "AGENTS.md", "missing"),
            ("summary only inside AGENTS.md canon block", guide_in_canon_only, readme, help_text, "AGENTS.md", "missing"),
            ("unclosed summary marker in AGENTS.md", f"{SCOPE_SUMMARY_BEGIN}\n{self.CANONICAL_SUMMARY}\n", readme, help_text, "AGENTS.md", "unclosed"),
            ("repeated summary in AGENTS.md", guide + repeated_block, readme, help_text, "AGENTS.md", "repeated"),
            ("missing summary in README.md", guide, "# readme only\n", help_text, "README.md", "missing"),
            ("orphan end marker in README.md", guide, f"{self.CANONICAL_SUMMARY}\n{SCOPE_SUMMARY_END}\n", help_text, "README.md", "unexpected"),
            ("empty summary in README.md", guide, f"{SCOPE_SUMMARY_BEGIN}\n   \n{SCOPE_SUMMARY_END}\n", help_text, "README.md", "empty"),
            ("repeated summary in README.md", guide, readme + repeated_block, help_text, "README.md", "repeated"),
            ("missing summary in make help", guide, readme, "  make ci   Shared check suite\n", "make help", "missing"),
            (
                "empty summary under CI scope in make help",
                guide,
                readme,
                "  make ci   Shared check suite\n            CI scope:\n            Before tagging.\n",
                "make help",
                "empty",
            ),
            (
                "repeated summary in make help",
                guide,
                readme,
                help_text + f"                        CI scope:\n                          {self.CANONICAL_SUMMARY}\n",
                "make help",
                "repeated",
            ),
        ]
        for label, bad_guide, bad_readme, bad_help, expected_surface, expected_kind in cases:
            with self.subTest(label=label):
                with self.assertRaises(AssertionError) as raised:
                    check_ci_scope_summary_parity(bad_guide, bad_readme, bad_help)
                message = str(raised.exception)
                self.assertIn(expected_surface, message)
                self.assertIn(expected_kind, message)

    def _replace_wrapped_phrase(self, text, pattern, replacement):
        updated, count = re.subn(pattern, replacement, text, count=1)
        self.assertEqual(
            count,
            1,
            f"fixture mutation pattern {pattern!r} must match exactly once",
        )
        return updated

    def test_fixtures_reject_isolated_surface_divergence_and_policy_drift(self):
        fixtures = self._build_aligned_fixtures()
        guide = fixtures["guide"]
        readme = fixtures["readme"]
        help_text = fixtures["help"]
        mutations = [
            (
                "extend prior-run rule to PRs",
                r"not\s+pull\s+requests",
                "and pull requests",
            ),
            (
                "claim native selection by path",
                r"Native\s+macOS\s+runs\s+only\s+on",
                "Native macOS runs by changed path and on",
            ),
        ]
        for mutation_label, pattern, replacement in mutations:
            mutated_guide = self._replace_wrapped_phrase(guide, pattern, replacement)
            mutated_readme = self._replace_wrapped_phrase(readme, pattern, replacement)
            mutated_help = self._replace_wrapped_phrase(help_text, pattern, replacement)
            surface_cases = [
                ("AGENTS.md", mutated_guide, readme, help_text),
                ("README.md", guide, mutated_readme, help_text),
                ("make help", guide, readme, mutated_help),
            ]
            for affected_surface, bad_guide, bad_readme, bad_help in surface_cases:
                with self.subTest(mutation=mutation_label, surface=affected_surface):
                    with self.assertRaises(AssertionError) as raised:
                        check_ci_scope_summary_parity(bad_guide, bad_readme, bad_help)
                    message = str(raised.exception)
                    self.assertIn(f"divergent CI scope summary in {affected_surface}", message)

            # Even if all three surfaces drift together, the reused help claims reject both regressions.
            with self.subTest(mutation=f"all surfaces {mutation_label}"):
                with self.assertRaises(AssertionError) as raised:
                    check_ci_scope_summary_parity(
                        mutated_guide,
                        mutated_readme,
                        mutated_help,
                    )
                self.assertIn("preserve", str(raised.exception))

        # Three-way divergence reports all three surfaces.
        with self.subTest(mutation="three-way divergence"):
            with self.assertRaises(AssertionError) as raised:
                check_ci_scope_summary_parity(
                    self._replace_wrapped_phrase(guide, r"not\s+pull\s+requests", "and pull requests"),
                    self._replace_wrapped_phrase(readme, r"Native\s+macOS\s+runs\s+only\s+on", "Native macOS runs by path on"),
                    help_text,
                )
            message = str(raised.exception)
            for surface in ("AGENTS.md", "README.md", "make help"):
                self.assertIn(surface, message)


CHECKOUT_REQUIRED_JOBS = ("changes", "linux", "macos-direct", "macos-scoped")
PINNED_CHECKOUT_ACTION = "actions/checkout@11d5960a326750d5838078e36cf38b85af677262"


def _is_checkout_action(uses):
    if not isinstance(uses, str):
        return False
    action = uses.strip().split("@", 1)[0].casefold()
    return action == "actions/checkout" or action.startswith("actions/checkout/")


def check_workflow_checkout_persist_credentials(
    workflow, required_jobs=CHECKOUT_REQUIRED_JOBS
):
    """Verify every effective actions/checkout step explicitly sets persist-credentials: false."""
    if not isinstance(workflow, dict):
        raise AssertionError("workflow root must be a mapping")
    jobs = workflow.get("jobs")
    if not isinstance(jobs, dict) or not jobs:
        raise AssertionError("workflow must define a non-empty jobs mapping")

    checked_jobs = {}
    for job_name, job in jobs.items():
        if not isinstance(job, dict):
            raise AssertionError(f"workflow job {job_name!r} must be a mapping")
        steps = job.get("steps")
        if steps is None:
            continue
        if not isinstance(steps, list):
            raise AssertionError(f"workflow job {job_name!r} steps must be a list")
        for idx, step in enumerate(steps):
            if not isinstance(step, dict):
                continue
            uses = step.get("uses")
            if not _is_checkout_action(uses):
                continue
            with_map = step.get("with")
            if (
                not isinstance(with_map, dict)
                or "persist-credentials" not in with_map
                or with_map["persist-credentials"] is not False
            ):
                raise AssertionError(
                    f"job {job_name!r} step {idx} ({uses!r}) must explicitly set "
                    f"with.persist-credentials to boolean false, got {with_map!r}"
                )
            checked_jobs[job_name] = checked_jobs.get(job_name, 0) + 1

    for req_job in required_jobs:
        if req_job not in jobs:
            raise AssertionError(f"required workflow job {req_job!r} is missing")
        if checked_jobs.get(req_job, 0) < 1:
            raise AssertionError(
                f"required workflow job {req_job!r} has no actions/checkout step"
            )
    return checked_jobs


class CheckoutCredentialPersistenceTest(unittest.TestCase):
    BASE_FIXTURE = (
        "name: ci\n"
        "permissions:\n"
        "  contents: read\n"
        "jobs:\n"
        "  changes:\n"
        "    runs-on: ubuntu-latest\n"
        "    steps:\n"
        f"      - uses: {PINNED_CHECKOUT_ACTION}\n"
        "        with: { fetch-depth: 0, persist-credentials: false }\n"
        "  linux:\n"
        "    runs-on: ubuntu-latest\n"
        "    steps: &checks\n"
        f"      - uses: {PINNED_CHECKOUT_ACTION}\n"
        "        with: { persist-credentials: false }\n"
        "  macos-direct:\n"
        "    runs-on: macos-latest\n"
        "    steps: *checks\n"
        "  macos-scoped:\n"
        "    runs-on: macos-latest\n"
        "    steps: *checks\n"
    )

    def test_live_workflow_disables_checkout_credential_persistence(self):
        workflow = parse_workflow_yaml(WORKFLOW_PATH.read_text(encoding="utf-8"))
        checked = check_workflow_checkout_persist_credentials(workflow)
        for job_name in CHECKOUT_REQUIRED_JOBS:
            self.assertGreaterEqual(checked.get(job_name, 0), 1)

        self.assertEqual(workflow.get("permissions"), {"contents": "read"})
        changes_checkout = workflow["jobs"]["changes"]["steps"][0]
        self.assertEqual(changes_checkout["uses"], PINNED_CHECKOUT_ACTION)
        self.assertEqual(changes_checkout["with"]["fetch-depth"], 0)
        self.assertIs(changes_checkout["with"]["persist-credentials"], False)

        for job_name in ("linux", "macos-direct", "macos-scoped"):
            checkout_step = workflow["jobs"][job_name]["steps"][0]
            self.assertEqual(checkout_step["uses"], PINNED_CHECKOUT_ACTION)
            self.assertIs(checkout_step["with"]["persist-credentials"], False)

    def test_fixtures_accept_flow_and_block_mappings(self):
        workflow = parse_workflow_yaml(self.BASE_FIXTURE)
        checked = check_workflow_checkout_persist_credentials(workflow)
        self.assertEqual(
            checked,
            {"changes": 1, "linux": 1, "macos-direct": 1, "macos-scoped": 1},
        )

        block_fixture = self.BASE_FIXTURE.replace(
            "        with: { persist-credentials: false }\n",
            "        with:\n          persist-credentials: false\n",
        )
        block_workflow = parse_workflow_yaml(block_fixture)
        self.assertEqual(
            check_workflow_checkout_persist_credentials(block_workflow),
            {"changes": 1, "linux": 1, "macos-direct": 1, "macos-scoped": 1},
        )

    def test_fixtures_reject_omitted_enabled_or_non_boolean_persistence(self):
        cases = [
            (
                "changes omits persist-credentials",
                self.BASE_FIXTURE.replace(
                    "with: { fetch-depth: 0, persist-credentials: false }",
                    "with: { fetch-depth: 0 }",
                ),
                "changes",
            ),
            (
                "changes enables persist-credentials",
                self.BASE_FIXTURE.replace(
                    "with: { fetch-depth: 0, persist-credentials: false }",
                    "with: { fetch-depth: 0, persist-credentials: true }",
                ),
                "changes",
            ),
            (
                "changes sets string false",
                self.BASE_FIXTURE.replace(
                    "with: { fetch-depth: 0, persist-credentials: false }",
                    'with: { fetch-depth: 0, persist-credentials: "false" }',
                ),
                "changes",
            ),
            (
                "shared checks omits with block",
                self.BASE_FIXTURE.replace(
                    "        with: { persist-credentials: false }\n",
                    "",
                ),
                "linux",
            ),
            (
                "shared checks enables persist-credentials",
                self.BASE_FIXTURE.replace(
                    "        with: { persist-credentials: false }\n",
                    "        with: { persist-credentials: true }\n",
                ),
                "linux",
            ),
            (
                "shared checks sets string false",
                self.BASE_FIXTURE.replace(
                    "        with: { persist-credentials: false }\n",
                    '        with: { persist-credentials: "false" }\n',
                ),
                "linux",
            ),
            (
                "macos-scoped diverges and omits persist-credentials",
                self.BASE_FIXTURE.replace(
                    "  macos-scoped:\n    runs-on: macos-latest\n    steps: *checks\n",
                    (
                        "  macos-scoped:\n"
                        "    runs-on: macos-latest\n"
                        "    steps:\n"
                        f"      - uses: {PINNED_CHECKOUT_ACTION}\n"
                    ),
                ),
                "macos-scoped",
            ),
            (
                "macos-direct diverges and enables persist-credentials",
                self.BASE_FIXTURE.replace(
                    "  macos-direct:\n    runs-on: macos-latest\n    steps: *checks\n",
                    (
                        "  macos-direct:\n"
                        "    runs-on: macos-latest\n"
                        "    steps:\n"
                        f"      - uses: {PINNED_CHECKOUT_ACTION}\n"
                        "        with: { persist-credentials: true }\n"
                    ),
                ),
                "macos-direct",
            ),
            (
                "extra job with mixed-case actions/checkout omits persist-credentials",
                self.BASE_FIXTURE
                + (
                    "  extra-job:\n"
                    "    runs-on: ubuntu-latest\n"
                    "    steps:\n"
                    f"      - uses: Actions/Checkout@{PINNED_CHECKOUT_ACTION.split('@', 1)[1]}\n"
                ),
                "extra-job",
            ),
            (
                "missing required job cannot pass vacuously",
                self.BASE_FIXTURE.replace(
                    "  macos-scoped:\n    runs-on: macos-latest\n    steps: *checks\n",
                    "",
                ),
                "macos-scoped",
            ),
            (
                "required job without checkout step cannot pass vacuously",
                self.BASE_FIXTURE.replace(
                    "  macos-direct:\n    runs-on: macos-latest\n    steps: *checks\n",
                    (
                        "  macos-direct:\n"
                        "    runs-on: macos-latest\n"
                        "    steps:\n"
                        "      - run: echo ok\n"
                    ),
                ),
                "macos-direct",
            ),
        ]
        for label, yaml_text, expected_job in cases:
            with self.subTest(case=label):
                workflow = parse_workflow_yaml(yaml_text)
                with self.assertRaises(AssertionError) as raised:
                    check_workflow_checkout_persist_credentials(workflow)
                self.assertIn(expected_job, str(raised.exception))


MAKEFILE_PATH = REPO_ROOT / "Makefile"
REQUIRED_CI_GATE_TOOLS = ("cargo-deny", "cargo-nextest")
CI_TOOL_PIN_JOBS = ("linux", "macos-direct", "macos-scoped")
_PINNED_TOOL_RE = re.compile(r"^([A-Za-z0-9_.-]+)@([0-9]+\.[0-9]+\.[0-9]+(?:[-+][A-Za-z0-9.-]+)?)$")
_UNVERIFIED_INSTALL_RE = re.compile(
    r"\bcargo\s+b?install\b|\bcurl\b|\bwget\b|\bbrew\s+install\b",
    re.IGNORECASE,
)


def extract_ci_tool_pins(
    workflow,
    required_tools=REQUIRED_CI_GATE_TOOLS,
    required_jobs=CI_TOOL_PIN_JOBS,
):
    """Extract pinned taiki-e/install-action tool versions across CI check jobs."""
    if not isinstance(workflow, dict):
        raise AssertionError("workflow root must be a mapping")
    jobs = workflow.get("jobs")
    if not isinstance(jobs, dict) or not jobs:
        raise AssertionError("workflow must define a non-empty jobs mapping")

    pins = {}
    job_pins = {}
    for job_name in required_jobs:
        job = jobs.get(job_name)
        if not isinstance(job, dict):
            raise AssertionError(f"required workflow job {job_name!r} is missing")
        steps = job.get("steps")
        if not isinstance(steps, list):
            raise AssertionError(f"workflow job {job_name!r} steps must be a list")
        current = {}
        for idx, step in enumerate(steps):
            if not isinstance(step, dict):
                continue
            uses = step.get("uses")
            if not isinstance(uses, str):
                continue
            if uses.strip().split("@", 1)[0].casefold() != "taiki-e/install-action":
                continue
            with_map = step.get("with")
            tool_spec = with_map.get("tool") if isinstance(with_map, dict) else None
            if not isinstance(tool_spec, str) or not tool_spec.strip():
                raise AssertionError(
                    f"job {job_name!r} step {idx} install-action must specify a non-empty tool string"
                )
            for raw_entry in tool_spec.split(","):
                entry = raw_entry.strip()
                match = _PINNED_TOOL_RE.fullmatch(entry)
                if match is None:
                    raise AssertionError(
                        f"job {job_name!r} step {idx} install-action entry must pin tool@version: {entry!r}"
                    )
                tool_name, version = match.groups()
                if tool_name in current and current[tool_name] != version:
                    raise AssertionError(
                        f"job {job_name!r} pins conflicting versions for {tool_name}: "
                        f"{current[tool_name]!r} vs {version!r}"
                    )
                current[tool_name] = version
        job_pins[job_name] = current

    for tool_name in required_tools:
        for job_name in required_jobs:
            if tool_name not in job_pins[job_name]:
                raise AssertionError(
                    f"required CI gate tool {tool_name!r} is not pinned in job {job_name!r}"
                )
            version = job_pins[job_name][tool_name]
            if tool_name in pins and pins[tool_name] != version:
                raise AssertionError(
                    f"CI gate tool {tool_name!r} pin mismatch across jobs: "
                    f"{pins[tool_name]!r} vs {version!r} in {job_name!r}"
                )
            pins[tool_name] = version
    return pins


def check_missing_tool_guidance(output, tool, expected_version):
    """Verify local missing-tool warning pins the exact CI version and avoids unverified installs."""
    if "warning:" not in output.lower():
        raise AssertionError(
            f"local missing-tool output for {tool} must preserve a warning message: {output!r}"
        )
    if _UNVERIFIED_INSTALL_RE.search(output) is not None:
        raise AssertionError(
            f"local missing-tool output for {tool} must not recommend unverified installation: {output!r}"
        )
    exact_pattern = re.compile(
        rf"\b{re.escape(tool)}(?:@|\s+v?){re.escape(expected_version)}(?![0-9A-Za-z._-])"
    )
    if exact_pattern.search(output) is None:
        raise AssertionError(
            f"local missing-tool output for {tool} must name exact CI version "
            f"{expected_version!r}: {output!r}"
        )
    mentioned_versions = re.findall(
        rf"\b{re.escape(tool)}(?:@|\s+v?)([0-9]+\.[0-9]+\.[0-9]+(?:[-+][A-Za-z0-9.-]+)?)",
        output,
    )
    mismatched = [ver for ver in mentioned_versions if ver != expected_version]
    if mismatched:
        raise AssertionError(
            f"local missing-tool output for {tool} mentions version(s) {mismatched!r} "
            f"different from CI pin {expected_version!r}: {output!r}"
        )


def _write_executable(path, content):
    path.write_text(content, encoding="utf-8")
    os.chmod(path, 0o700)


MAKE_TIMEOUT_SECONDS = 30.0
MAKE_GRACE_SECONDS = 0.5
MAKE_REAP_WAIT_SECONDS = 2.0
MAKE_DRAIN_WAIT_SECONDS = 2.0
MAKE_MAX_STDOUT_BYTES = 64 * 1024
MAKE_MAX_STDERR_BYTES = 64 * 1024
MAKE_READ_CHUNK_BYTES = 8 * 1024
MAKE_POLL_MIN_SECONDS = 0.001
MAKE_POLL_MAX_SECONDS = 0.02
MAKE_SELECT_POLL_SECONDS = 0.05
_WAITID_ATTRS = ("waitid", "P_PID", "WEXITED", "WNOHANG", "WNOWAIT")
_WAITID_CAPABILITY_ATTRS = ("waitid", "P_PID", "WEXITED", "WNOWAIT")
REQUIRE_WAITID_ENV = "CI_SCOPE_REQUIRE_WAITID"


class CommandOutputLimitError(RuntimeError):
    """Raised when a supervised child exceeds its stdout or stderr byte cap (STD-03 §R15)."""


def _require_waitid(label):
    missing = _missing_waitid_attrs()
    if missing:
        names = ", ".join(f"os.{name}" for name in missing)
        raise RuntimeError(
            f"{label} requires {names} for pre-reap process-group supervision (STD-03 §R13-R14)"
        )


def _missing_waitid_attrs():
    return [name for name in _WAITID_ATTRS if not hasattr(os, name)]


def _requires_waitid(method):
    @wraps(method)
    def wrapper(self, *args, **kwargs):
        missing = _missing_waitid_attrs()
        if missing:
            names = ", ".join(f"os.{name}" for name in missing)
            reason = f"requires {names} for pre-reap process-group supervision"
            if os.environ.get(REQUIRE_WAITID_ENV) == "1":
                self.fail(
                    f"{REQUIRE_WAITID_ENV}=1 requires waitid capabilities, "
                    f"but test cannot run: {reason}"
                )
            self.skipTest(reason)
        return method(self, *args, **kwargs)

    return wrapper


def _only_exited_leader(pgid):
    """Match advisor_gate/cw-supervise Darwin check while the zombie leader pins its PGID."""
    import ctypes

    try:
        list_group = ctypes.CDLL("/usr/lib/libproc.dylib").proc_listpgrppids
        list_group.argtypes = (ctypes.c_int, ctypes.c_void_p, ctypes.c_int)
        list_group.restype = ctypes.c_int
        members = (ctypes.c_int * 2)()
        count = list_group(pgid, members, ctypes.sizeof(members))
    except (AttributeError, OSError):
        return False
    return count == 1 and members[0] == pgid


class _SupervisedProcessGroup:
    """Supervise a spawned child leading its own process group (STD-03 §R11-R14)."""

    def __init__(self, proc):
        self.proc = proc
        self.pgid = proc.pid
        self.leader_had_exited = False
        self.reaped_elsewhere = False
        self.reaped = False

    def leader_exited(self):
        if self.reaped or self.reaped_elsewhere or self.leader_had_exited:
            return True
        try:
            info = os.waitid(
                os.P_PID, self.proc.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT
            )
        except ChildProcessError:
            self.reaped_elsewhere = True
            self.leader_had_exited = True
            return True
        except (InterruptedError, OSError):
            return False
        if info is None:
            return False
        if getattr(info, "si_code", None) == getattr(os, "CLD_STOPPED", object()):
            return False
        self.leader_had_exited = True
        return True

    def signal_group(self, sig):
        if self.reaped or self.reaped_elsewhere:
            return errno.ECHILD
        try:
            os.killpg(self.pgid, sig)
        except OSError as exc:
            return exc.errno if exc.errno is not None else -1
        return 0

    def group_alive(self):
        if self.reaped or self.reaped_elsewhere:
            return False
        # ESRCH proves no member remains; any other error counts as survival (STD-03 §R12).
        return self.signal_group(0) != errno.ESRCH

    def polite_stop(self):
        self.signal_group(signal.SIGTERM)
        self.signal_group(signal.SIGCONT)

    def wait_for_leader(self, deadline):
        poll = MAKE_POLL_MIN_SECONDS
        while not self.leader_exited():
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return False
            time.sleep(min(poll, remaining))
            poll = min(poll * 2, MAKE_POLL_MAX_SECONDS)
        return True

    def sweep(self):
        if self.reaped or self.reaped_elsewhere:
            return False
        leader_had_exited = self.leader_exited()
        err = self.signal_group(signal.SIGKILL)
        if err == 0:
            swept = True
        elif err == errno.ESRCH:
            swept = leader_had_exited
        elif err == errno.EPERM and sys.platform == "darwin" and leader_had_exited:
            # Darwin may refuse SIGKILL when the group contains only the zombie leader.
            swept = _only_exited_leader(self.pgid)
        else:
            swept = False
        if not self.reaped and not self.reaped_elsewhere:
            try:
                os.kill(self.proc.pid, signal.SIGKILL)
            except OSError:
                pass
        return swept

    def reap(self, reap_wait):
        if self.reaped:
            return (self.proc.returncode, False)
        swept = self.sweep()
        self.wait_for_leader(time.monotonic() + reap_wait)
        if self.reaped_elsewhere:
            self.reaped = True
            return (None, False)
        try:
            status = self.proc.poll()
        except ChildProcessError:
            self.reaped_elsewhere = True
            self.reaped = True
            return (None, False)
        if status is not None:
            self.reaped = True
            return (status, swept)
        return (None, False)


def _close_selected_stream(sel, stream):
    if stream is None:
        return
    try:
        sel.unregister(stream)
    except (KeyError, ValueError, OSError):
        pass
    try:
        stream.close()
    except OSError:
        pass


def _drain_pipe_chunk(sel, stream, buf, limit, *, discard_overflow=False):
    """Read one bounded non-blocking chunk. Returns (eof, overflowed)."""
    read_size = (
        MAKE_READ_CHUNK_BYTES
        if discard_overflow
        else min(MAKE_READ_CHUNK_BYTES, limit - len(buf) + 1)
    )
    try:
        chunk = os.read(stream.fileno(), read_size)
    except BlockingIOError:
        return (False, False)
    except OSError as exc:
        _close_selected_stream(sel, stream)
        raise RuntimeError(f"pipe read failed: {exc}") from exc
    if not chunk:
        _close_selected_stream(sel, stream)
        return (True, False)
    if len(buf) + len(chunk) > limit:
        if discard_overflow:
            remaining = max(0, limit - len(buf))
            if remaining:
                buf.extend(chunk[:remaining])
            return (False, True)
        return (False, True)
    buf.extend(chunk)
    return (False, False)


def _wait_group_grace(group, grace, drain):
    deadline = time.monotonic() + grace
    while group.group_alive():
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        drain(min(MAKE_SELECT_POLL_SECONDS, remaining))


def _drain_pipes_after_reap(
    sel,
    streams,
    stdout_buf,
    stderr_buf,
    max_stdout_bytes,
    max_stderr_bytes,
    drain_wait,
):
    """Drain remaining pipe bytes after sweep/reap up to drain_wait. Returns overflow stream or None."""
    deadline = time.monotonic() + drain_wait
    while streams["stdout"] is not None or streams["stderr"] is not None:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not sel.get_map():
            pending = ", ".join(
                name for name in ("stdout", "stderr") if streams[name] is not None
            )
            raise RuntimeError(f"missing EOF on {pending} after process-group sweep")
        for key, _ in sel.select(timeout=min(MAKE_SELECT_POLL_SECONDS, remaining)):
            name = key.data
            buf, limit = (
                (stdout_buf, max_stdout_bytes)
                if name == "stdout"
                else (stderr_buf, max_stderr_bytes)
            )
            eof, overflowed = _drain_pipe_chunk(sel, streams[name], buf, limit)
            if eof:
                streams[name] = None
            elif overflowed:
                return name
    return None


def _run_bounded_command(
    cmd,
    *,
    cwd,
    env,
    timeout=MAKE_TIMEOUT_SECONDS,
    grace=MAKE_GRACE_SECONDS,
    reap_wait=MAKE_REAP_WAIT_SECONDS,
    drain_wait=MAKE_DRAIN_WAIT_SECONDS,
    max_stdout_bytes=MAKE_MAX_STDOUT_BYTES,
    max_stderr_bytes=MAKE_MAX_STDERR_BYTES,
):
    """Run a command in its own process group with bounded wait, output caps and pre-reap sweep (STD-03 §R11-R15, §R22)."""
    if max_stdout_bytes < 0 or max_stderr_bytes < 0:
        raise ValueError("output byte limits must be non-negative")
    _require_waitid("_run_bounded_command")

    sel = selectors.DefaultSelector()
    group = None
    stdout_buf = bytearray()
    stderr_buf = bytearray()
    streams = {"stdout": None, "stderr": None}
    reap_done = False
    try:
        proc = subprocess.Popen(
            cmd,
            cwd=cwd,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            start_new_session=True,
            close_fds=True,
        )
        group = _SupervisedProcessGroup(proc)
        streams["stdout"] = proc.stdout
        streams["stderr"] = proc.stderr
        os.set_blocking(proc.stdout.fileno(), False)
        os.set_blocking(proc.stderr.fileno(), False)
        sel.register(proc.stdout, selectors.EVENT_READ, "stdout")
        sel.register(proc.stderr, selectors.EVENT_READ, "stderr")

        deadline = time.monotonic() + timeout
        stop_reason = None
        overflow_stream = None
        while True:
            if group.leader_exited():
                stop_reason = "exited"
                break
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                stop_reason = "timeout"
                break
            if sel.get_map():
                events = sel.select(timeout=min(MAKE_SELECT_POLL_SECONDS, remaining))
            else:
                time.sleep(min(MAKE_SELECT_POLL_SECONDS, remaining))
                events = ()
            for key, _ in events:
                name = key.data
                buf, limit = (
                    (stdout_buf, max_stdout_bytes)
                    if name == "stdout"
                    else (stderr_buf, max_stderr_bytes)
                )
                eof, overflowed = _drain_pipe_chunk(sel, streams[name], buf, limit)
                if eof:
                    streams[name] = None
                elif overflowed:
                    stop_reason = "output_limit"
                    overflow_stream = name
                    break
            if stop_reason is not None:
                break

        if stop_reason in ("timeout", "output_limit"):
            group.polite_stop()

            def _drain_during_grace(delay):
                if not sel.get_map():
                    time.sleep(delay)
                    return
                for key, _ in sel.select(timeout=delay):
                    name = key.data
                    buf, limit = (
                        (stdout_buf, max_stdout_bytes)
                        if name == "stdout"
                        else (stderr_buf, max_stderr_bytes)
                    )
                    eof, _ = _drain_pipe_chunk(
                        sel, streams[name], buf, limit, discard_overflow=True
                    )
                    if eof:
                        streams[name] = None

            _wait_group_grace(group, grace, _drain_during_grace)

        # STD-03 §R13-R14: sweep the process group before reaping on EVERY exit path.
        returncode, swept = group.reap(reap_wait)
        reap_done = True
        if returncode is None or not swept:
            raise RuntimeError(
                f"failed to sweep/reap process group {group.pgid} after {stop_reason} "
                f"(returncode={returncode!r}, swept={swept!r})"
            )

        if stop_reason == "exited":
            drain_overflow = _drain_pipes_after_reap(
                sel,
                streams,
                stdout_buf,
                stderr_buf,
                max_stdout_bytes,
                max_stderr_bytes,
                drain_wait,
            )
            if drain_overflow is not None:
                stop_reason = "output_limit"
                overflow_stream = drain_overflow

        if stop_reason == "timeout":
            raise subprocess.TimeoutExpired(
                cmd,
                timeout,
                output=bytes(stdout_buf).decode("utf-8", errors="replace"),
                stderr=bytes(stderr_buf).decode("utf-8", errors="replace"),
            )
        if stop_reason == "output_limit":
            limit = (
                max_stdout_bytes if overflow_stream == "stdout" else max_stderr_bytes
            )
            raise CommandOutputLimitError(
                f"command exceeded {overflow_stream} output limit of {limit} bytes"
            )
        return subprocess.CompletedProcess(
            cmd,
            returncode,
            bytes(stdout_buf).decode("utf-8", errors="replace"),
            bytes(stderr_buf).decode("utf-8", errors="replace"),
        )
    except BaseException as exc:
        if group is not None and not reap_done and not group.reaped:
            exc_rc = None
            exc_swept = False
            try:
                group.polite_stop()
                _wait_group_grace(group, grace, time.sleep)
            finally:
                exc_rc, exc_swept = group.reap(reap_wait)
            if exc_rc is None or not exc_swept:
                raise RuntimeError(
                    f"failed to sweep/reap process group {group.pgid} during exception cleanup "
                    f"(returncode={exc_rc!r}, swept={exc_swept!r})"
                ) from exc
        raise
    finally:
        for name in ("stdout", "stderr"):
            _close_selected_stream(sel, streams[name])
            streams[name] = None
        sel.close()


def _assert_fixture_lock_released(testcase, lock_path, label, timeout=1.0):
    """Verify a fixture-owned flock lock is released (kernel-backed liveness proof, no bare PID probe)."""
    deadline = time.monotonic() + timeout
    while True:
        with open(lock_path, "a+", encoding="utf-8") as handle:
            try:
                fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    testcase.fail(
                        f"{label} still holds fixture lock {lock_path} after cleanup"
                    )
            else:
                fcntl.flock(handle.fileno(), fcntl.LOCK_UN)
                return
        time.sleep(0.02)


FIXTURE_READY_LIMIT_SECONDS = 30.0


@contextmanager
def _clock_held_until_ready(testcase, ready_path, limit=FIXTURE_READY_LIMIT_SECONDS):
    """Stop the clock _run_bounded_command reads until the fixture writes ready_path.

    A timeout or output limit then counts only from readiness, so fixture startup
    (interpreter start, make, shells) is charged to none of it (as in advisor_gate_test.py).
    Yields a list that receives the monotonic time ready_path was first seen. After
    `limit` seconds the clock is released anyway and the test fails once the run
    returns. The leader's exit still ends the supervision loop, so a fixture that
    dies before it is ready returns promptly and the test reports it.
    """
    real_monotonic = time.monotonic
    start = real_monotonic()
    ready_at = []
    released_at = []

    def held_clock():
        now = real_monotonic()
        if not released_at:
            if ready_path.exists():
                ready_at.append(now)
                released_at.append(now)
            elif now - start >= limit:
                released_at.append(now)
            else:
                return start
        return start + (now - released_at[0])

    held = SimpleNamespace(monotonic=held_clock, sleep=time.sleep)
    module_globals = globals()
    saved = module_globals["time"]
    module_globals["time"] = held
    try:
        yield ready_at
    finally:
        module_globals["time"] = saved
    if not ready_at:
        testcase.fail(f"the fixture never reported ready by writing {ready_path}")


class MissingToolGuidanceTest(unittest.TestCase):
    WAITID_DEPENDENT_CASES = (
        "test_missing_tool_clean_make_exit_sweeps_detached_stdio_descendant",
        "test_missing_tool_make_timeout_terminates_process_group_and_reaps_child",
        "test_missing_tool_make_output_limit_terminates_and_sweeps_child",
        "test_bounded_command_setup_and_cleanup_failures_leave_no_leaked_child",
        "test_local_missing_tool_paths_match_ci_pins_without_unverified_install",
        "test_ci_missing_tool_paths_still_fail_closed",
    )
    WAITID_INDEPENDENT_CASES = (
        "test_guidance_checker_rejects_unpinned_install_and_version_drift",
        "test_ci_tool_pin_extractor_rejects_unpinned_or_drifted_workflow",
    )

    @classmethod
    def setUpClass(cls):
        cls.workflow = parse_workflow_yaml(WORKFLOW_PATH.read_text(encoding="utf-8"))
        cls.ci_pins = extract_ci_tool_pins(cls.workflow)

    def _run_without_waitid(self, case_names, *, require_waitid=False):
        test_path = str(Path(__file__).resolve())
        case_args = [f"MissingToolGuidanceTest.{name}" for name in case_names]
        driver = (
            "import os, runpy, sys\n"
            f"for name in {_WAITID_CAPABILITY_ATTRS!r}:\n"
            "    if hasattr(os, name):\n"
            "        delattr(os, name)\n"
            f"sys.argv = [{test_path!r}, '-v', *{case_args!r}]\n"
            f"runpy.run_path({test_path!r}, run_name='__main__')\n"
        )
        with tempfile.TemporaryDirectory(prefix="ci-scope-no-waitid-") as root:
            root_path = Path(root)
            home_dir = root_path / "home"
            tmp_dir = root_path / "tmp"
            home_dir.mkdir()
            tmp_dir.mkdir()
            env = {
                "PATH": os.environ.get("PATH", ""),
                "HOME": str(home_dir),
                "TMPDIR": str(tmp_dir),
                "LANG": "C.UTF-8",
                "LC_ALL": "C.UTF-8",
            }
            if require_waitid:
                env[REQUIRE_WAITID_ENV] = "1"
            return subprocess.run(
                [sys.executable, "-I", "-B", "-c", driver],
                cwd=REPO_ROOT,
                env=env,
                capture_output=True,
                text=True,
                timeout=15,
                check=False,
            )

    def test_missing_waitid_skips_supervision_cases_and_runs_independent_checks(self):
        cases = (*self.WAITID_DEPENDENT_CASES, *self.WAITID_INDEPENDENT_CASES)
        result = self._run_without_waitid(cases)
        output = result.stdout + result.stderr
        self.assertEqual(result.returncode, 0, output)
        self.assertIn(f"OK (skipped={len(self.WAITID_DEPENDENT_CASES)})", output)
        for name in self.WAITID_DEPENDENT_CASES:
            self.assertRegex(
                output,
                rf"(?m)^{re.escape(name)} .* skipped .*os\.waitid",
                f"missing visible waitid skip for {name}: {output}",
            )
        for name in self.WAITID_INDEPENDENT_CASES:
            self.assertRegex(
                output,
                rf"(?m)^{re.escape(name)} .* \.\.\. ok$",
                f"independent test did not run for {name}: {output}",
            )

    def test_require_waitid_fails_instead_of_skipping_supervision_cases(self):
        result = self._run_without_waitid(
            self.WAITID_DEPENDENT_CASES,
            require_waitid=True,
        )
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0, output)
        self.assertIn(f"{REQUIRE_WAITID_ENV}=1", output)
        self.assertIn("os.waitid", output)
        self.assertIn(f"FAILED (failures={len(self.WAITID_DEPENDENT_CASES)})", output)
        self.assertNotIn("skipped=", output)

    def _run_make_missing_tool(
        self,
        target,
        *,
        ci,
        timeout=MAKE_TIMEOUT_SECONDS,
        grace=MAKE_GRACE_SECONDS,
        max_stdout_bytes=MAKE_MAX_STDOUT_BYTES,
        max_stderr_bytes=MAKE_MAX_STDERR_BYTES,
        cargo_stub_script=None,
        extra_env=None,
        python3_start_delay=0.0,
    ):
        make_path = shutil.which("make")
        if make_path is None:
            self.fail("make executable not found on PATH")

        tmp = tempfile.TemporaryDirectory(prefix="satellites-missing-tool-")
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        os.chmod(root, 0o700)

        ws_dir = root / "ws"
        bin_dir = root / "bin"
        home_dir = root / "home"
        tmp_dir = root / "tmp"
        xdg_config = root / "xdg_config"
        xdg_cache = root / "xdg_cache"
        xdg_data = root / "xdg_data"
        xdg_state = root / "xdg_state"
        for directory in (
            ws_dir,
            ws_dir / "crates" / "stub",
            ws_dir / "scripts" / "tests",
            bin_dir,
            home_dir,
            tmp_dir,
            xdg_config,
            xdg_cache,
            xdg_data,
            xdg_state,
        ):
            directory.mkdir(parents=True, exist_ok=True)
            os.chmod(directory, 0o700)

        # Populate a minimal member crate so Makefile does not replace CARGO with `true`.
        (ws_dir / "crates" / "stub" / "Cargo.toml").write_text(
            '[package]\nname = "stub"\nversion = "0.1.0"\nedition = "2021"\n',
            encoding="utf-8",
        )
        # Stub script hooks invoked before `cargo nextest` in `make test`.
        _write_executable(
            ws_dir / "scripts" / "tests" / "cleanup-branches.sh",
            "#!/bin/sh\nexit 0\n",
        )
        (ws_dir / "scripts" / "tests" / "fresh_project_test.py").write_text(
            "raise SystemExit(0)\n",
            encoding="utf-8",
        )

        # Pin `python3` in our isolated PATH to the running interpreter. A start
        # delay, when given, models a slow host before the interpreter runs.
        start_delay = f"sleep {python3_start_delay:g}\n" if python3_start_delay else ""
        _write_executable(
            bin_dir / "python3",
            f"#!/bin/sh\n{start_delay}exec {shlex.quote(sys.executable)} \"$@\"\n",
        )

        log_path = root / "cargo-stub.log"
        cargo_stub = bin_dir / "cargo"
        default_stub = (
            "#!/bin/sh\n"
            'printf "%s\\n" "$*" >> "$STUB_LOG"\n'
            'case "$1" in\n'
            "  deny|nextest) exit 1 ;;\n"
            '  test) case "$*" in *--list*) echo "test_ancestor_fixture: test" ;; esac; exit 0 ;;\n'
            '  *) printf "unexpected cargo stub call: %s\\n" "$*" >&2; exit 99 ;;\n'
            "esac\n"
        )
        _write_executable(
            cargo_stub,
            cargo_stub_script if cargo_stub_script is not None else default_stub,
        )

        path_dirs = []
        for candidate in (
            str(bin_dir),
            str(Path(make_path).resolve().parent),
            "/usr/bin",
            "/bin",
        ):
            if candidate not in path_dirs:
                path_dirs.append(candidate)

        # Allowlisted child environment (STD-03 R20 / STD-05 R10): no caller
        # CARGO_HOME, RUSTUP_HOME, MAKEFLAGS, proxies or host config paths leak.
        env = {
            "PATH": os.pathsep.join(path_dirs),
            "HOME": str(home_dir),
            "TMPDIR": str(tmp_dir),
            "XDG_CONFIG_HOME": str(xdg_config),
            "XDG_CACHE_HOME": str(xdg_cache),
            "XDG_DATA_HOME": str(xdg_data),
            "XDG_STATE_HOME": str(xdg_state),
            "CARGO_HOME": str(home_dir / ".cargo"),
            "LANG": "C.UTF-8",
            "LC_ALL": "C.UTF-8",
            "STUB_LOG": str(log_path),
            "CI": "true" if ci else "",
        }
        if extra_env:
            env.update(extra_env)
        proc = _run_bounded_command(
            [make_path, "-f", str(MAKEFILE_PATH), f"CARGO={cargo_stub}", target],
            cwd=ws_dir,
            env=env,
            timeout=timeout,
            grace=grace,
            max_stdout_bytes=max_stdout_bytes,
            max_stderr_bytes=max_stderr_bytes,
        )
        calls = (
            log_path.read_text(encoding="utf-8").splitlines()
            if log_path.exists()
            else []
        )
        return proc, calls

    @_requires_waitid
    def test_missing_tool_clean_make_exit_sweeps_detached_stdio_descendant(self):
        state_tmp = tempfile.TemporaryDirectory(prefix="satellites-clean-sweep-")
        self.addCleanup(state_tmp.cleanup)
        state_dir = Path(state_tmp.name)
        os.chmod(state_dir, 0o700)
        lock_file = state_dir / "descendant.lock"
        ready_file = state_dir / "descendant.ready"
        release_file = state_dir / "descendant.release"

        def _release_descendant():
            release_file.write_text("release\n", encoding="utf-8")
            # Keep the release file until the descendant has seen it and exited; the
            # state directory is removed by a later cleanup, which would race the poll.
            _assert_fixture_lock_released(
                self, lock_file, "detached-stdio descendant (released at cleanup)", timeout=5.0
            )

        # Cleanups run LIFO: this runs before the state directory is removed.
        self.addCleanup(_release_descendant)

        # The descendant keeps its flock for as long as it lives, so a free lock
        # after the run proves it is gone. It exits only on release (bounded wait).
        descendant_code = (
            "import fcntl, os, pathlib, time; "
            "fh = open(os.environ['DESCENDANT_LOCK'], 'a+', encoding='utf-8'); "
            "fcntl.flock(fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB); "
            "pathlib.Path(os.environ['DESCENDANT_READY']).write_text('ready\\n', encoding='utf-8'); "
            "release = pathlib.Path(os.environ['DESCENDANT_RELEASE']); "
            "deadline = time.monotonic() + 30.0\n"
            "while not release.exists() and time.monotonic() < deadline:\n"
            "    time.sleep(0.01)\n"
        )
        parent_code = (
            "import os, pathlib, subprocess, sys, time; "
            f"child = subprocess.Popen([sys.executable, '-I', '-c', {descendant_code!r}], "
            "stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, close_fds=True); "
            "ready = pathlib.Path(os.environ['DESCENDANT_READY']); "
            "deadline = time.monotonic() + 5.0; "
            "found = False\n"
            "while time.monotonic() < deadline:\n"
            "    if ready.exists():\n"
            "        found = True\n"
            "        break\n"
            "    if child.poll() is not None:\n"
            "        raise SystemExit(98)\n"
            "    time.sleep(0.01)\n"
            "if found:\n"
            "    time.sleep(2.0)\n"
            "raise SystemExit(1 if found else 97)\n"
        )
        stub_with_detached_descendant = (
            f"#!/bin/sh\nexec python3 -I -c {shlex.quote(parent_code)}\n"
        )
        proc, _ = self._run_make_missing_tool(
            "deny",
            ci=False,
            cargo_stub_script=stub_with_detached_descendant,
            extra_env={
                "DESCENDANT_LOCK": str(lock_file),
                "DESCENDANT_READY": str(ready_file),
                "DESCENDANT_RELEASE": str(release_file),
            },
        )
        self.assertNotEqual(proc.returncode, 0, proc.stderr)
        self.assertTrue(ready_file.exists(), "detached-stdio descendant did not start before make exited")
        # The sweep on clean exit must have killed the descendant before the run
        # returned; a still-held flock is the kernel-backed proof that it survived.
        _assert_fixture_lock_released(self, lock_file, "detached-stdio descendant")

    @_requires_waitid
    def test_missing_tool_make_timeout_terminates_process_group_and_reaps_child(self):
        state_tmp = tempfile.TemporaryDirectory(prefix="satellites-timeout-locks-")
        self.addCleanup(state_tmp.cleanup)
        state_dir = Path(state_tmp.name)
        os.chmod(state_dir, 0o700)
        child_lock = state_dir / "child.lock"
        child_ready = state_dir / "child.ready"
        grandchild_lock = state_dir / "grandchild.lock"
        grandchild_ready = state_dir / "grandchild.ready"

        grandchild_code = (
            "import fcntl, os, pathlib, signal, time; "
            "signal.signal(signal.SIGTERM, signal.SIG_IGN); "
            "fh = open(os.environ['GRANDCHILD_LOCK'], 'a+', encoding='utf-8'); "
            "fcntl.flock(fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB); "
            "pathlib.Path(os.environ['GRANDCHILD_READY']).write_text('ready\\n', encoding='utf-8'); "
            "time.sleep(30)"
        )
        child_code = (
            "import fcntl, os, pathlib, subprocess, sys, time; "
            "fh = open(os.environ['CHILD_LOCK'], 'a+', encoding='utf-8'); "
            "fcntl.flock(fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB); "
            "pathlib.Path(os.environ['CHILD_READY']).write_text('ready\\n', encoding='utf-8'); "
            f"subprocess.Popen([sys.executable, '-I', '-c', {grandchild_code!r}], close_fds=True); "
            "time.sleep(30)"
        )
        stalling_stub = f"#!/bin/sh\nexec python3 -I -c {shlex.quote(child_code)}\n"
        # The 1.5 s timeout counts only from grandchild readiness (the child writes
        # its ready file first), so the fixture's slow python3 start is not charged to it.
        with _clock_held_until_ready(self, grandchild_ready) as ready_at:
            with self.assertRaises(subprocess.TimeoutExpired):
                self._run_make_missing_tool(
                    "deny",
                    ci=False,
                    timeout=1.5,
                    grace=0.2,
                    python3_start_delay=3.0,
                    cargo_stub_script=stalling_stub,
                    extra_env={
                        "CHILD_LOCK": str(child_lock),
                        "CHILD_READY": str(child_ready),
                        "GRANDCHILD_LOCK": str(grandchild_lock),
                        "GRANDCHILD_READY": str(grandchild_ready),
                    },
                )
        elapsed = time.monotonic() - ready_at[0]
        self.assertLess(elapsed, 10.0, f"timeout cleanup took too long after readiness: {elapsed:.2f}s")
        self.assertTrue(child_ready.exists(), "stalling cargo stub never published its ready file")
        self.assertTrue(
            grandchild_ready.exists(),
            "SIGTERM-ignoring grandchild did not register before timeout",
        )
        _assert_fixture_lock_released(self, child_lock, "cargo stub child")
        _assert_fixture_lock_released(self, grandchild_lock, "SIGTERM-ignoring grandchild")

    @_requires_waitid
    def test_missing_tool_make_output_limit_terminates_and_sweeps_child(self):
        limit = 4096
        for stream_name in ("stdout", "stderr"):
            for mode in ("streaming", "finite"):
                with self.subTest(stream=stream_name, mode=mode):
                    state_tmp = tempfile.TemporaryDirectory(prefix="satellites-output-cap-")
                    self.addCleanup(state_tmp.cleanup)
                    state_dir = Path(state_tmp.name)
                    os.chmod(state_dir, 0o700)
                    lock_file = state_dir / "noisy.lock"
                    ready_file = state_dir / "noisy.ready"

                    stream_expr = "sys.stdout" if stream_name == "stdout" else "sys.stderr"
                    tail_action = "time.sleep(30)" if mode == "streaming" else ""
                    noisy_code = (
                        "import fcntl, os, pathlib, sys, time; "
                        "fh = open(os.environ['NOISY_LOCK'], 'a+', encoding='utf-8'); "
                        "fcntl.flock(fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB); "
                        "pathlib.Path(os.environ['NOISY_READY']).write_text('ready\\n', encoding='utf-8'); "
                        f"{stream_expr}.write('x' * 16384); "
                        f"{stream_expr}.flush(); "
                        f"{tail_action}"
                    )
                    noisy_stub = (
                        "#!/bin/sh\n"
                        'if [ "$1" = "nextest" ]; then exit 1; fi\n'
                        f"exec python3 -I -c {shlex.quote(noisy_code)}\n"
                    )
                    with _clock_held_until_ready(self, ready_file) as ready_at:
                        with self.assertRaises(CommandOutputLimitError) as raised:
                            self._run_make_missing_tool(
                                "test",
                                ci=False,
                                timeout=5.0,
                                grace=0.2,
                                max_stdout_bytes=limit,
                                max_stderr_bytes=limit,
                                cargo_stub_script=noisy_stub,
                                extra_env={
                                    "NOISY_LOCK": str(lock_file),
                                    "NOISY_READY": str(ready_file),
                                },
                            )
                    elapsed = time.monotonic() - ready_at[0]
                    self.assertLess(
                        elapsed,
                        4.0,
                        f"output-limit handling took too long after readiness: {elapsed:.2f}s",
                    )
                    self.assertIn(stream_name, str(raised.exception))
                    self.assertIn(str(limit), str(raised.exception))
                    self.assertTrue(ready_file.exists(), "noisy cargo stub did not run")
                    _assert_fixture_lock_released(self, lock_file, f"{mode} {stream_name} child")

    @_requires_waitid
    def test_bounded_command_setup_and_cleanup_failures_leave_no_leaked_child(self):
        tmp = tempfile.TemporaryDirectory(prefix="satellites-setup-fail-")
        self.addCleanup(tmp.cleanup)
        tmp_dir = Path(tmp.name)
        os.chmod(tmp_dir, 0o700)
        child_env = {
            "PATH": "/usr/bin:/bin",
            "HOME": str(tmp_dir),
            "TMPDIR": str(tmp_dir),
            "LANG": "C.UTF-8",
            "LC_ALL": "C.UTF-8",
        }

        with self.subTest(case="DefaultSelector ENOMEM before Popen"):
            with (
                patch.object(
                    selectors,
                    "DefaultSelector",
                    side_effect=OSError(errno.ENOMEM, "Out of memory"),
                ),
                patch.object(subprocess, "Popen") as mock_popen,
            ):
                with self.assertRaises(OSError) as raised:
                    _run_bounded_command(
                        [sys.executable, "-I", "-c", "pass"],
                        cwd=tmp_dir,
                        env=child_env,
                    )
                self.assertEqual(raised.exception.errno, errno.ENOMEM)
                mock_popen.assert_not_called()

        with self.subTest(case="selector register ENOMEM after Popen reaps child"):
            spawned = []
            real_popen = subprocess.Popen

            def _tracking_popen(*args, **kwargs):
                proc = real_popen(*args, **kwargs)
                spawned.append(proc)
                return proc

            real_selector_cls = selectors.DefaultSelector

            class _FailingRegisterSelector(real_selector_cls):
                def register(self, fileobj, events, data=None):
                    raise OSError(errno.ENOMEM, "Out of memory")

            with (
                patch.object(selectors, "DefaultSelector", _FailingRegisterSelector),
                patch.object(subprocess, "Popen", side_effect=_tracking_popen),
            ):
                with self.assertRaises(OSError) as raised:
                    _run_bounded_command(
                        [sys.executable, "-I", "-c", "import time; time.sleep(30)"],
                        cwd=tmp_dir,
                        env=child_env,
                        timeout=5.0,
                        grace=0.1,
                    )
                self.assertEqual(raised.exception.errno, errno.ENOMEM)
                self.assertEqual(len(spawned), 1)
                self.assertIsNotNone(
                    spawned[0].returncode,
                    "spawned child was not reaped after selector setup failure",
                )

        with self.subTest(case="exceptional reap failure is surfaced"):
            real_reap = _SupervisedProcessGroup.reap

            def _reap_but_report_failure(self_group, reap_wait):
                # Clean up the real child so the test leaks nothing, then simulate
                # an unconfirmed sweep/reap outcome.
                real_reap(self_group, reap_wait)
                return (None, False)

            real_selector_cls = selectors.DefaultSelector

            class _FailingRegisterSelector(real_selector_cls):
                def register(self, fileobj, events, data=None):
                    raise OSError(errno.ENOMEM, "Out of memory")

            with (
                patch.object(selectors, "DefaultSelector", _FailingRegisterSelector),
                patch.object(_SupervisedProcessGroup, "reap", _reap_but_report_failure),
            ):
                with self.assertRaises(RuntimeError) as raised:
                    _run_bounded_command(
                        [sys.executable, "-I", "-c", "import time; time.sleep(30)"],
                        cwd=tmp_dir,
                        env=child_env,
                        timeout=5.0,
                        grace=0.1,
                    )
                self.assertIn("failed to sweep/reap", str(raised.exception))
                self.assertIsInstance(raised.exception.__cause__, OSError)
                self.assertEqual(raised.exception.__cause__.errno, errno.ENOMEM)

    @_requires_waitid
    def test_local_missing_tool_paths_match_ci_pins_without_unverified_install(self):
        proc_deny, deny_calls = self._run_make_missing_tool("deny", ci=False)
        self.assertNotEqual(proc_deny.returncode, 0, proc_deny.stderr)
        self.assertIn("error:", proc_deny.stderr)
        self.assertIn("cargo-deny " + self.ci_pins["cargo-deny"], proc_deny.stderr)
        self.assertIsNone(_UNVERIFIED_INSTALL_RE.search(proc_deny.stderr))
        self.assertEqual(deny_calls, ["deny --version"])

        proc_test, test_calls = self._run_make_missing_tool("test", ci=False)
        self.assertEqual(proc_test.returncode, 0, proc_test.stderr)
        check_missing_tool_guidance(
            proc_test.stderr, "cargo-nextest", self.ci_pins["cargo-nextest"]
        )
        self.assertIn("nextest --version", test_calls)
        self.assertIn("test --workspace --all-targets --locked", test_calls)
        self.assertIn("test --workspace --doc --locked", test_calls)
        self.assertFalse(any(call.startswith("install") for call in test_calls))

    @_requires_waitid
    def test_ci_missing_tool_paths_still_fail_closed(self):
        for target, tool, probe in (
            ("deny", "cargo-deny", "deny --version"),
            ("test", "cargo-nextest", "nextest --version"),
        ):
            with self.subTest(target=target):
                proc, calls = self._run_make_missing_tool(target, ci=True)
                self.assertIn(proc.returncode, (1, 2), proc.stderr)
                self.assertIn("error:", proc.stderr.lower())
                self.assertNotIn("warning:", proc.stderr.lower())
                self.assertIn(tool, proc.stderr)
                self.assertIn(self.ci_pins[tool], proc.stderr)
                self.assertIsNone(_UNVERIFIED_INSTALL_RE.search(proc.stderr))
                self.assertEqual(calls, [probe])

    def test_guidance_checker_rejects_unpinned_install_and_version_drift(self):
        cases = [
            (
                "legacy unpinned cargo install",
                (
                    "warning: cargo-deny not installed; continuing without the supply-chain check.\n"
                    "         install: cargo install cargo-deny --locked\n"
                ),
                "cargo-deny",
                "0.19.9",
            ),
            (
                "pinned cargo install without verification",
                (
                    "warning: cargo-deny not installed (CI requires cargo-deny 0.19.9).\n"
                    "         install: cargo install cargo-deny --version 0.19.9 --locked\n"
                ),
                "cargo-deny",
                "0.19.9",
            ),
            (
                "cargo binstall recommendation",
                (
                    "warning: cargo-nextest not installed (CI requires cargo-nextest 0.9.136).\n"
                    "         install: cargo binstall cargo-nextest@0.9.136\n"
                ),
                "cargo-nextest",
                "0.9.136",
            ),
            (
                "stale tool version",
                "warning: cargo-deny not installed; required tool: cargo-deny 0.19.8\n",
                "cargo-deny",
                "0.19.9",
            ),
            (
                "version prefix collision",
                "warning: cargo-deny not installed; required tool: cargo-deny 0.19.90\n",
                "cargo-deny",
                "0.19.9",
            ),
            (
                "missing version",
                "warning: cargo-nextest not installed; continuing without per-test timeouts.\n",
                "cargo-nextest",
                "0.9.136",
            ),
            (
                "missing warning prefix",
                "required tool: cargo-deny 0.19.9\n",
                "cargo-deny",
                "0.19.9",
            ),
        ]
        for label, sample, tool, version in cases:
            with self.subTest(case=label):
                with self.assertRaises(AssertionError):
                    check_missing_tool_guidance(sample, tool, version)

    def test_ci_tool_pin_extractor_rejects_unpinned_or_drifted_workflow(self):
        base = (
            "name: ci\n"
            "jobs:\n"
            "  linux:\n"
            "    steps: &checks\n"
            "      - uses: taiki-e/install-action@9983c65e42da123ff25d1f78505eb6de315aa172\n"
            '        with: { tool: "cargo-nextest@0.9.136,cargo-deny@0.19.9" }\n'
            "  macos-direct:\n"
            "    steps: *checks\n"
            "  macos-scoped:\n"
            "    steps: *checks\n"
        )
        self.assertEqual(
            extract_ci_tool_pins(parse_workflow_yaml(base)),
            {"cargo-deny": "0.19.9", "cargo-nextest": "0.9.136"},
        )

        bad_cases = [
            (
                "unpinned tool entry",
                base.replace("cargo-nextest@0.9.136", "cargo-nextest"),
            ),
            (
                "missing cargo-deny pin",
                base.replace(",cargo-deny@0.19.9", ""),
            ),
            (
                "cross-job version drift",
                base.replace(
                    "  macos-direct:\n    steps: *checks\n",
                    (
                        "  macos-direct:\n"
                        "    steps:\n"
                        "      - uses: taiki-e/install-action@9983c65e42da123ff25d1f78505eb6de315aa172\n"
                        '        with: { tool: "cargo-nextest@0.9.136,cargo-deny@0.19.8" }\n'
                    ),
                ),
            ),
        ]
        for label, yaml_text in bad_cases:
            with self.subTest(case=label):
                with self.assertRaises(AssertionError):
                    extract_ci_tool_pins(parse_workflow_yaml(yaml_text))


class _SkipSummaryResult(unittest.TextTestResult):
    def printErrors(self):
        super().printErrors()
        if self.skipped and not self.showAll:
            self.stream.writeln("Skipped tests:")
            for test, reason in self.skipped:
                self.stream.writeln(f"SKIP: {self.getDescription(test)} ({reason})")


class _SkipSummaryRunner(unittest.TextTestRunner):
    resultclass = _SkipSummaryResult


if __name__ == "__main__":
    unittest.main(testRunner=_SkipSummaryRunner)
