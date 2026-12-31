"""Offline contract tests. No GitHub credentials or access required."""

import ast
import glob
import inspect
import io
import os
import shlex
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import contextmanager
from copy import deepcopy
from functools import wraps
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import advisor_gate as gate  # noqa: E402

REQUIRE_WAITID_ENV = "ADVISOR_GATE_REQUIRE_WAITID"
_REQUIRED_ISOLATED_ENV_KEYS = ("HOME", "TMPDIR", "PYTHONDONTWRITEBYTECODE")
_ALLOWED_ISOLATED_ENV_KEYS = frozenset(
    (*_REQUIRED_ISOLATED_ENV_KEYS, "PATH", REQUIRE_WAITID_ENV)
)
_CALLER_ENV_SENTINELS = {
    "HOME": "/caller-home-sentinel",
    "GH_CONFIG_DIR": "/caller-gh-config-sentinel",
    "GH_TOKEN": "caller-gh-token-sentinel",
    "GITHUB_TOKEN": "caller-github-token-sentinel",
    "GH_HOST": "caller-gh-host-sentinel",
    "GH_ENTERPRISE_TOKEN": "caller-gh-enterprise-token-sentinel",
    "XDG_CONFIG_HOME": "/caller-xdg-config-sentinel",
    "TEMP": "/caller-temp-sentinel",
    "TMP": "/caller-tmp-sentinel",
}
_DISALLOWED_SUBPROCESS_LAUNCHES = frozenset(
    {"Popen", "run", "call", "check_call", "check_output"}
)
_DISALLOWED_GATE_LAUNCHES = frozenset(
    {
        "run_cli",
        "api",
        "verify_examples",
        "main",
        "reconcile",
        "verify_head",
        "trusted_team",
    }
)
_GUARDED_TEST_CLASSES = frozenset(
    {"SubprocessContractTest", "WaitidCapabilitySelectionTest"}
)
_SUBPROCESS_TEST_GATE_HELPERS = {
    "run_isolated_cli": "run_cli",
    "run_isolated_api": "api",
    "run_isolated_verify_examples": "verify_examples",
    "run_isolated_main": "main",
}


def _validate_isolated_env(
    env,
    *,
    fixture_root,
    require_path=False,
    allow_require_waitid=False,
):
    """Validate that a child env is an explicit allowlist confined to fixture_root."""
    if not isinstance(env, dict):
        raise AssertionError(
            f"isolated child env must be a dict, got {type(env).__name__}"
        )
    allowed = set(_ALLOWED_ISOLATED_ENV_KEYS)
    if not allow_require_waitid:
        allowed.discard(REQUIRE_WAITID_ENV)
    disallowed = sorted(set(env) - allowed)
    if disallowed:
        raise AssertionError(
            f"disallowed keys in isolated child env: {', '.join(disallowed)}"
        )
    required = list(_REQUIRED_ISOLATED_ENV_KEYS)
    if require_path:
        required.append("PATH")
    missing = [
        key for key in required if not isinstance(env.get(key), str) or not env[key]
    ]
    if missing:
        raise AssertionError(
            f"missing required keys in isolated child env: {', '.join(missing)}"
        )
    if env["PYTHONDONTWRITEBYTECODE"] != "1":
        raise AssertionError(
            "isolated child env must set PYTHONDONTWRITEBYTECODE='1'"
        )
    if REQUIRE_WAITID_ENV in env and env[REQUIRE_WAITID_ENV] != "1":
        raise AssertionError(
            f"isolated child env must only set {REQUIRE_WAITID_ENV}='1' when enabled"
        )
    root = Path(fixture_root).resolve()
    home = Path(env["HOME"])
    tmpdir = Path(env["TMPDIR"])
    for key, path in (("HOME", home), ("TMPDIR", tmpdir)):
        if not path.is_absolute():
            raise AssertionError(f"isolated child {key} must be absolute: {path}")
        resolved = path.resolve()
        if not resolved.is_dir():
            raise AssertionError(
                f"isolated child {key} must be an existing directory: {path}"
            )
        if not resolved.is_relative_to(root):
            raise AssertionError(
                f"isolated child {key} escapes fixture root {root}: {resolved}"
            )
    if home.resolve() == tmpdir.resolve():
        raise AssertionError(
            "isolated child HOME and TMPDIR must be distinct directories"
        )
    if "PATH" in env:
        path_dir = Path(env["PATH"])
        if not path_dir.is_absolute() or not path_dir.resolve().is_dir():
            raise AssertionError(
                f"isolated child PATH must be an existing directory: {path_dir}"
            )
        if not path_dir.resolve().is_relative_to(root):
            raise AssertionError(
                f"isolated child PATH escapes fixture root {root}: {path_dir.resolve()}"
            )
    return dict(env)


def _build_isolated_env(
    *,
    home_dir,
    tmp_dir,
    fixture_root,
    bin_dir=None,
    require_waitid=False,
):
    """Construct and validate an explicit allowlisted child environment."""
    env = {
        "HOME": str(home_dir),
        "TMPDIR": str(tmp_dir),
        "PYTHONDONTWRITEBYTECODE": "1",
    }
    if bin_dir is not None:
        env["PATH"] = str(bin_dir)
    if require_waitid:
        env[REQUIRE_WAITID_ENV] = "1"
    return _validate_isolated_env(
        env,
        fixture_root=fixture_root,
        require_path=bin_dir is not None,
        allow_require_waitid=require_waitid,
    )


def _popen_isolated(
    args,
    *,
    env,
    fixture_root,
    require_path=True,
    allow_require_waitid=False,
    **kwargs,
):
    """Spawn a subprocess with a validated allowlisted fixture environment."""
    validated = _validate_isolated_env(
        env,
        fixture_root=fixture_root,
        require_path=require_path,
        allow_require_waitid=allow_require_waitid,
    )
    return subprocess.Popen(args, env=validated, **kwargs)


def _run_isolated(
    args,
    *,
    env,
    fixture_root,
    require_path=False,
    allow_require_waitid=False,
    **kwargs,
):
    """Run a subprocess with a validated allowlisted fixture environment."""
    validated = _validate_isolated_env(
        env,
        fixture_root=fixture_root,
        require_path=require_path,
        allow_require_waitid=allow_require_waitid,
    )
    return subprocess.run(args, env=validated, **kwargs)


def _is_disallowed_os_launch(name):
    return (
        name in ("system", "popen")
        or name.startswith("exec")
        or name.startswith("spawn")
    )


def _call_attr_target(call_node):
    func = call_node.func
    if isinstance(func, ast.Attribute) and isinstance(func.value, ast.Name):
        return (func.value.id, func.attr)
    return None


def _call_has_keyword(call_node, name):
    return any(kw.arg == name for kw in call_node.keywords)


def _is_self_isolated_environ_call(node):
    return (
        isinstance(node, ast.Call)
        and isinstance(node.func, ast.Attribute)
        and isinstance(node.func.value, ast.Name)
        and node.func.value.id == "self"
        and node.func.attr == "isolated_environ"
    )


def _find_unisolated_fixture_launches(source, *, filename="<source>"):
    """Return structural violations for fixture launches bypassing isolation helpers."""
    tree = ast.parse(source, filename=filename)
    violations = []

    subprocess_aliases = {"subprocess"}
    gate_aliases = {"gate"}
    os_aliases = {"os"}
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                bound = alias.asname or alias.name.split(".")[0]
                if alias.name == "subprocess":
                    subprocess_aliases.add(bound)
                elif alias.name == "advisor_gate":
                    gate_aliases.add(bound)
                elif alias.name == "os":
                    os_aliases.add(bound)
        elif isinstance(node, ast.ImportFrom):
            for alias in node.names:
                if (
                    node.module == "subprocess"
                    and alias.name in _DISALLOWED_SUBPROCESS_LAUNCHES
                ) or (
                    node.module == "advisor_gate"
                    and alias.name in _DISALLOWED_GATE_LAUNCHES
                ) or (
                    node.module == "os"
                    and _is_disallowed_os_launch(alias.name)
                ):
                    violations.append(
                        f"{filename}:{node.lineno}: disallowed import "
                        f"`from {node.module} import {alias.name}`"
                    )

    top_funcs = {
        node.name: node
        for node in tree.body
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef))
    }
    for helper_name, expected_subprocess_attr in (
        ("_popen_isolated", "Popen"),
        ("_run_isolated", "run"),
    ):
        helper = top_funcs.get(helper_name)
        if helper is None:
            violations.append(f"{filename}: missing sanctioned helper `{helper_name}`")
            continue
        calls = [node for node in ast.walk(helper) if isinstance(node, ast.Call)]
        validates = any(
            isinstance(call.func, ast.Name) and call.func.id == "_validate_isolated_env"
            for call in calls
        )
        if not validates:
            violations.append(
                f"{filename}:{helper.lineno}: `{helper_name}` must call `_validate_isolated_env`"
            )
        matching_calls = [
            call
            for call in calls
            if (target := _call_attr_target(call)) is not None
            and target[0] in subprocess_aliases
            and target[1] == expected_subprocess_attr
        ]
        if len(matching_calls) != 1 or not _call_has_keyword(matching_calls[0], "env"):
            violations.append(
                f"{filename}:{helper.lineno}: `{helper_name}` must pass explicit `env=` to `subprocess.{expected_subprocess_attr}`"
            )

    classes = {
        node.name: node for node in tree.body if isinstance(node, ast.ClassDef)
    }
    for class_name in sorted(_GUARDED_TEST_CLASSES):
        cls = classes.get(class_name)
        if cls is None:
            violations.append(f"{filename}: missing guarded test class `{class_name}`")
            continue
        methods = {
            node.name: node
            for node in cls.body
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef))
        }
        if class_name == "SubprocessContractTest":
            for helper_name in (*_SUBPROCESS_TEST_GATE_HELPERS, "popen_isolated"):
                if helper_name not in methods:
                    violations.append(
                        f"{filename}:{cls.lineno}: `{class_name}` missing sanctioned helper `{helper_name}`"
                    )

        for method_name, method in methods.items():
            allowed_gate_attr = (
                _SUBPROCESS_TEST_GATE_HELPERS.get(method_name)
                if class_name == "SubprocessContractTest"
                else None
            )
            if class_name == "SubprocessContractTest" and method_name == "popen_isolated":
                calls = [node for node in ast.walk(method) if isinstance(node, ast.Call)]
                if not any(
                    isinstance(call.func, ast.Name) and call.func.id == "_popen_isolated"
                    for call in calls
                ):
                    violations.append(
                        f"{filename}:{method.lineno}: `SubprocessContractTest.popen_isolated` must delegate to `_popen_isolated`"
                    )

            def visit(node, in_isolated_with):
                if isinstance(node, (ast.With, ast.AsyncWith)):
                    enters_isolated = any(
                        _is_self_isolated_environ_call(item.context_expr)
                        for item in node.items
                    )
                    for item in node.items:
                        visit(item, in_isolated_with)
                    for stmt in node.body:
                        visit(stmt, in_isolated_with or enters_isolated)
                    return
                if isinstance(node, ast.Call):
                    target = _call_attr_target(node)
                    if target is not None:
                        mod, attr = target
                        if mod in subprocess_aliases and attr in _DISALLOWED_SUBPROCESS_LAUNCHES:
                            violations.append(
                                f"{filename}:{node.lineno}: {class_name}.{method_name} "
                                f"bypasses fixture helpers via `{mod}.{attr}`"
                            )
                        elif mod in os_aliases and _is_disallowed_os_launch(attr):
                            violations.append(
                                f"{filename}:{node.lineno}: {class_name}.{method_name} "
                                f"bypasses fixture helpers via `{mod}.{attr}`"
                            )
                        elif mod in gate_aliases and attr in _DISALLOWED_GATE_LAUNCHES:
                            if attr != allowed_gate_attr or not in_isolated_with:
                                violations.append(
                                    f"{filename}:{node.lineno}: {class_name}.{method_name} "
                                    f"bypasses isolated_environ via `{mod}.{attr}`"
                                )
                for child in ast.iter_child_nodes(node):
                    visit(child, in_isolated_with)

            visit(method, False)

    return violations


def _waitid_skip_reason():
    missing = gate._missing_waitid_attrs()
    if not missing:
        return None
    names = ", ".join(f"os.{name}" for name in missing)
    return f"requires {names} (Python 3.13+ on macOS)"


def _requires_waitid(method):
    @wraps(method)
    def wrapper(self, *args, **kwargs):
        reason = _waitid_skip_reason()
        if reason is not None:
            if os.environ.get(REQUIRE_WAITID_ENV) == "1":
                self.fail(
                    f"{REQUIRE_WAITID_ENV}=1 requires waitid capabilities, "
                    f"but test cannot run: {reason}"
                )
            self.skipTest(reason)
        return method(self, *args, **kwargs)

    return wrapper


def _wait_for_linger_pid_file(
    pid_file_exists, poll_grandchild, monotonic, sleep, deadline, what="pid"
):
    # Re-check existence after exit/deadline: the grandchild may publish
    # atomically and exit between the first check and the poll/deadline test.
    while True:
        if pid_file_exists():
            return
        returncode = poll_grandchild()
        if returncode is not None:
            if pid_file_exists():
                return
            raise RuntimeError(
                f"grandchild exited with status {returncode} before publishing its {what} file"
            )
        if monotonic() >= deadline:
            if pid_file_exists():
                return
            raise TimeoutError(f"grandchild did not publish its {what} file")
        sleep(0.01)


class AdvisorGateTest(unittest.TestCase):
    def setUp(self):
        self.ruleset = gate.policy(71)
        self.params = self.ruleset["rules"][0]["parameters"]
        self.members = {51}
        self.listing = [{"id": 9, "name": gate.NAME}]
        self.created = []
        self.effective = 9
        api = patch.object(gate, "api", self.request)
        api.start()
        self.addCleanup(api.stop)

    def request(self, path, *, create=None, pages=False):
        if create is not None:
            self.assertEqual(path, gate.RULESETS)
            self.assertEqual(create, gate.policy(71))
            self.created.append(deepcopy(create))
            self.listing.append({"id": 9, "name": gate.NAME})
            return {"id": 9}
        if path == "user":
            return {"id": 1}
        if path == f"{gate.RULESETS}/9":
            return self.ruleset
        self.assertTrue(pages)
        if path == gate.RULESETS:
            return self.listing
        if path == f"{gate.REPO}/teams":
            return [{"slug": gate.TEAM, "permission": "push", "id": 71}]
        if path.endswith("/members"):
            return [{"id": member_id} for member_id in self.members]
        if path.endswith("/collaborators?permission=admin"):
            return [{"id": 2}]
        if path.startswith(f"{gate.REPO}/rules/branches/"):
            return [{"ruleset_id": self.effective, "type": "pull_request"}]
        self.fail(path)

    def test_absent_gate_requires_explicit_install_and_never_replaces_ci(self):
        self.listing = [{"id": 8, "name": "agent-main"}]
        with self.assertRaises(gate.GateError):
            gate.reconcile(71, {51})
        self.assertFalse(self.created)
        with self.assertRaises(gate.GateError):
            gate.reconcile(71, {51}, install=True)
        self.assertFalse(self.created)
        with patch.object(gate, "verify_examples") as verify_examples:
            for _ in range(2):
                self.assertEqual(gate.reconcile(71, {51}, install=True, examples=("a", "b")), 9)
            verify_examples.assert_called_once_with(71, {51}, ("a", "b"))
        self.assertEqual(len(self.created), 1)

    def test_distinct_pinned_team_and_roster_before_any_write(self):
        examples = ("example-ci", "example-nested")
        with patch.object(gate, "verify_examples") as verify_examples:
            for team, members, approved, reason in [
                (72, {51}, {51}, "Expected write permission for team .* with ID 72"),
                (71, set(), set(), "does not match the approved roster"),
                (71, {51, 99}, {51}, "does not match the approved roster"),
                (71, {1}, {1}, "Installer and repository admins cannot be advisor identities"),
                (71, {2}, {2}, "Installer and repository admins cannot be advisor identities"),
            ]:
                self.listing = []
                self.created.clear()
                verify_examples.reset_mock()
                self.members = members
                with self.subTest(team=team, members=members):
                    with self.assertRaisesRegex(gate.GateError, reason):
                        gate.reconcile(team, approved, install=True, examples=examples)
                    verify_examples.assert_not_called()
                    self.assertFalse(self.created)

            self.listing = []
            self.created.clear()
            verify_examples.reset_mock()
            self.members = {51}
            self.assertEqual(gate.reconcile(71, {51}, install=True, examples=examples), 9)
            verify_examples.assert_called_once_with(71, {51}, examples)
            self.assertEqual(self.created, [gate.policy(71)])

    def test_untagged_changes_require_the_advisor_across_both_branches(self):
        refs = self.ruleset["conditions"]["ref_name"]
        self.assertEqual(set(refs["include"]), {"refs/heads/agent-main", "refs/heads/main"})
        self.assertEqual(refs["exclude"], [])
        self.assertEqual(self.ruleset["bypass_actors"], [])
        self.assertEqual(self.params["required_reviewers"], [{
            "reviewer": {"type": "Team", "id": 71}, "minimum_approvals": 1,
            "file_patterns": [
                "*", "**/*", ".*", "**/.*",
                ".*/**/*", "**/.*/**/*", ".*/**/.*", "**/.*/**/.*",
            ],
        }])
        self.assertTrue(self.params["dismiss_stale_reviews_on_push"])
        self.assertTrue(self.params["require_last_push_approval"])
        self.assertEqual(self.params["required_approving_review_count"], 1)

    def test_patterns_cover_hidden_directories_without_implicit_dot_matching(self):
        # A conservative local check. GitHub evidence is still mandatory.
        files = {".github/workflows/ci.yml", ".cargo/config.toml", ".config/a",
                 "src/.settings/inner/policy", "lib/x/.local/file", ".gitignore",
                 "crates/cw-sandbox/src/lib.rs", "README.md"}
        with tempfile.TemporaryDirectory() as tmp:
            for name in files:
                path = Path(tmp) / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.touch()
            patterns = self.params["required_reviewers"][0]["file_patterns"]
            matches = {str(Path(matched_path).relative_to(tmp)) for pattern in patterns
                       for matched_path in glob.glob(f"{tmp}/{pattern}", recursive=True)}
            self.assertFalse(files - matches)

    def test_weakened_or_inactive_rule_fails_readback_without_mutating_existing_rules(self):
        reviewer = self.params["required_reviewers"][0]
        for obj, key, value in [
            (self.ruleset, "bypass_actors", [{"actor_type": "OrganizationAdmin"}]),
            (self.ruleset, "enforcement", "evaluate"),
            (self.ruleset["conditions"]["ref_name"], "exclude", ["refs/heads/main"]),
            (self.params, "require_last_push_approval", False),
            (self.params, "dismiss_stale_reviews_on_push", False),
            (self.params, "required_reviewers", []),
            (reviewer, "file_patterns", ["crates/cw-sandbox/**"]),
            (reviewer, "minimum_approvals", 0),
            (reviewer, "reviewer", {"type": "Team", "id": 99}),
        ]:
            with self.subTest(key=key), patch.dict(obj, {key: value}), self.assertRaises(gate.GateError):
                gate.reconcile(71, {51}, install=True)
        self.effective = 8
        with self.assertRaises(gate.GateError):
            gate.reconcile(71, {51}, install=True)
        self.assertFalse(self.created)


class CoverageEvidenceTest(unittest.TestCase):
    urls = ("https://github.com/constellation-works/example/pull/1",
            "https://github.com/constellation-works/example/pull/2")

    def setUp(self):
        self.paths = [".github/workflows/ci.yml", "src/.config/policy"]
        self.pr = {
            "state": "open", "draft": False, "labels": [], "changed_files": 1,
            "base": {
                "ref": "agent-main",
                "sha": "c" * 40,
                "repo": {"full_name": "constellation-works/example"},
            },
            "requested_teams": [{"id": 71}],
            "head": {"sha": "a" * 40}, "user": {"id": 1},
        }
        self.pr_after = None
        self.pr_reads = {}
        self.reviews = [{"state": "APPROVED", "commit_id": "a" * 40, "user": {"id": 50}}]
        self.review = self.reviews[0]
        self.collaborators = [
            {"id": 50, "permissions": {"push": True, "admin": False}},
            {"id": 52, "permissions": {"push": True, "admin": False}},
        ]
        self.result = {
            "state": "OPEN", "isDraft": False, "labels": [], "changedFiles": 1,
            "baseRefName": "agent-main", "headRefOid": "a" * 40,
            "reviewDecision": "REVIEW_REQUIRED",
        }

    def request(self, path, *, pages=False):
        if path.endswith("/files"):
            return [{"filename": self.paths[int(path.split("/")[-2]) - 1], "status": "modified"}]
        if path.endswith("/reviews"):
            return self.reviews
        if path.endswith("/collaborators"):
            return self.collaborators
        if path.endswith("/rules/branches/agent-main"):
            return [{"type": "pull_request", "ruleset_id": 7}]
        if path.endswith("/rulesets/7"):
            return gate.policy(71)
        if path.endswith(("/pulls/1", "/pulls/2")):
            count = self.pr_reads.get(path, 0)
            self.pr_reads[path] = count + 1
            if count > 0 and self.pr_after is not None:
                return self.pr_after
            return self.pr
        self.fail(path)

    def gh_view(self, cmd, *, label):
        self.assertEqual(cmd[:3], ["gh", "pr", "view"])
        self.assertIn(cmd[3], self.urls)
        self.assertEqual(label, f"gh pr view {cmd[3]}")
        fields = set(cmd[cmd.index("--json") + 1].split(","))
        return gate.json.dumps({key: value for key, value in self.result.items() if key in fields}).encode()

    def check(self):
        self.pr_reads = {}
        with patch.object(gate, "api", self.request), patch.object(
                gate, "run_cli", side_effect=self.gh_view):
            gate.verify_examples(71, {51}, self.urls)

    def test_both_distinct_single_file_examples_are_required(self):
        self.check()
        for index, name in enumerate(self.paths):
            with self.subTest(index=index), self.assertRaises(gate.GateError):
                self.paths[index] = "src/file"
                self.check()
            self.paths[index] = name

    def test_missing_or_stale_github_evidence_stops_installation(self):
        for obj, key, value in [
            (self.pr, "requested_teams", []), (self.pr, "changed_files", 2),
            (self.pr, "changed_files", True),
            (self.pr, "labels", ["security"]), (self.pr, "draft", True),
            (self.pr, "draft", None), (self.pr, "state", "closed"),
            (self.pr, "base", {"ref": "main", "sha": "c" * 40,
                               "repo": {"full_name": "constellation-works/example"}}),
            (self.pr, "base", {"ref": "agent-main", "sha": "",
                               "repo": {"full_name": "constellation-works/example"}}),
            (self.pr, "base", {"ref": "agent-main", "sha": "c" * 40,
                               "repo": {"full_name": "constellation-works/other"}}),
            (self.pr, "head", {"sha": ""}),
            (self.review, "commit_id", "b" * 40), (self.review, "user", {"id": 51}),
            (self.result, "state", "CLOSED"), (self.result, "isDraft", True),
            (self.result, "isDraft", None), (self.result, "labels", [{"name": "security"}]),
            (self.result, "changedFiles", 2), (self.result, "changedFiles", True),
            (self.result, "baseRefName", "main"),
            (self.result, "headRefOid", "b" * 40), (self.result, "reviewDecision", "APPROVED"),
        ]:
            with self.subTest(key=key, value=value), patch.dict(obj, {key: value}), \
                    self.assertRaises(gate.GateError):
                self.check()

    def test_changed_target_or_revision_during_reads_stops_installation(self):
        base = self.pr["base"]
        for key, value in [
            ("base", dict(base, ref="main")),
            ("base", dict(base, sha="d" * 40)),
            ("base", dict(base, repo={"full_name": "constellation-works/other"})),
            ("head", {"sha": "b" * 40}),
            ("state", "closed"),
            ("draft", True),
            ("labels", ["security"]),
            ("changed_files", 2),
            ("requested_teams", []),
            ("user", {"id": 99}),
        ]:
            self.pr_after = deepcopy(self.pr)
            self.pr_after[key] = value
            with self.subTest(key=key, value=value), self.assertRaises(gate.GateError):
                self.check()

    def test_superseded_ordinary_review_stops_installation(self):
        approval = self.review
        for reviews in [
            [approval, {"state": "DISMISSED", "commit_id": "a" * 40, "user": {"id": 50}}],
            [approval, {"state": "CHANGES_REQUESTED", "commit_id": "a" * 40, "user": {"id": 50}}],
            [approval, {"state": "APPROVED", "commit_id": "b" * 40, "user": {"id": 50}}],
            [approval, {"state": "CHANGES_REQUESTED", "commit_id": "a" * 40, "user": {"id": 52}}],
            [approval, {"state": "UNKNOWN", "commit_id": "a" * 40, "user": {"id": 50}}],
        ]:
            self.reviews = reviews
            with self.subTest(reviews=reviews), self.assertRaises(gate.GateError):
                self.check()
        for reviews in [
            [approval, {"state": "COMMENTED", "commit_id": "a" * 40, "user": {"id": 50}}],
            [approval, {"state": "PENDING", "commit_id": "a" * 40, "user": {"id": 50}}],
            [dict(approval, state="CHANGES_REQUESTED"), approval],
            [dict(approval, state="DISMISSED"), approval],
            [approval, {"state": "DISMISSED", "commit_id": "a" * 40, "user": {"id": 52}}],
            [approval, {"state": "CHANGES_REQUESTED", "commit_id": "a" * 40, "user": {"id": 52}},
             {"state": "DISMISSED", "commit_id": "a" * 40, "user": {"id": 52}}],
        ]:
            self.reviews = reviews
            with self.subTest(reviews=reviews):
                self.check()


class ApprovalTest(unittest.TestCase):
    def setUp(self):
        self.pr = {"state": "open", "head": {"sha": "a" * 40}, "user": {"id": 1},
                   "base": {"ref": "agent-main", "repo": {"full_name": "constellation-works/satellites"}}}
        self.approval = {"state": "APPROVED", "commit_id": "a" * 40, "user": {"id": 51}}

    def check(self, reviews):
        with patch.object(gate, "api", side_effect=[reviews, self.pr]):
            gate.verify_head(196, "a" * 40, {51, 52})

    def test_exact_revision_and_independent_approval(self):
        self.check([self.approval])
        for reviews in [
            [], [dict(self.approval, commit_id="b" * 40)],
            [dict(self.approval, user={"id": 90})],
            [self.approval, dict(self.approval, state="DISMISSED")],
            [self.approval, dict(self.approval, state="CHANGES_REQUESTED", user={"id": 52})],
        ]:
            with self.subTest(reviews=reviews), self.assertRaises(gate.GateError):
                self.check(reviews)
        self.pr["user"]["id"] = 51
        with self.assertRaises(gate.GateError):
            self.check([self.approval])

    def test_head_moves_during_read(self):
        self.pr["head"]["sha"] = "b" * 40
        with self.assertRaises(gate.GateError):
            self.check([self.approval])


class LingerWaitTest(unittest.TestCase):
    """Deterministic interleavings for the linger fixture wait loop."""

    def wait(self, exists, poll, monotonic, deadline=10.0):
        sleep = Mock()
        _wait_for_linger_pid_file(
            Mock(side_effect=exists),
            Mock(side_effect=poll),
            Mock(side_effect=monotonic),
            sleep,
            deadline,
        )
        return sleep

    def test_pid_published_before_exit_is_accepted_after_first_miss(self):
        sleep = self.wait([False, True], [0], [])
        sleep.assert_not_called()

    def test_pid_published_before_deadline_is_accepted_after_first_miss(self):
        sleep = self.wait([False, True], [None], [10.0])
        sleep.assert_not_called()

    def test_exit_without_publication_still_reports_status(self):
        with self.assertRaisesRegex(
            RuntimeError, "grandchild exited with status 17 before publishing its pid file"
        ):
            self.wait([False, False], [17], [])

    def test_alive_past_deadline_without_publication_still_times_out(self):
        with self.assertRaisesRegex(
            TimeoutError, "grandchild did not publish its pid file"
        ):
            self.wait([False, False], [None], [10.0])

    def run_generated_leader(
        self, script_path, *, popen, monotonic, sleep, stdout=None, stderr=None
    ):
        fake_subprocess = SimpleNamespace(Popen=popen)
        fake_time = SimpleNamespace(monotonic=monotonic, sleep=sleep)
        fake_sys = SimpleNamespace(
            executable=sys.executable,
            stdout=stdout if stdout is not None else io.StringIO(),
            stderr=stderr if stderr is not None else io.StringIO(),
        )
        with patch.dict(
            sys.modules,
            {"subprocess": fake_subprocess, "sys": fake_sys, "time": fake_time},
        ):
            exec(
                compile(script_path.read_text(encoding="utf-8"), str(script_path), "exec"),
                {"__name__": "__main__"},
            )

    def test_deadline_waits_for_cleanup_pid_after_old_startup_window(self):
        fixture = SubprocessContractTest()
        fixture.setUp()
        self.addCleanup(fixture.doCleanups)
        clock = [0.0]
        monotonic_calls = []
        sleeps = []
        grandchild = Mock()
        grandchild.poll.return_value = None
        popen = Mock(return_value=grandchild)
        stdout = io.StringIO()
        cleanup_pid_file = fixture.tmp / "linger-timeout-grand.pid"
        leader_path = fixture.tmp / "linger-grandchild.py"

        def fake_monotonic():
            monotonic_calls.append(clock[0])
            return clock[0]

        def fake_sleep(seconds):
            sleeps.append(seconds)
            if len(sleeps) == 1:
                # Past the old 1.0s startup window before grandchild runs.
                clock[0] = 1.5
            elif len(sleeps) == 2:
                cleanup_pid_file.write_text("424242", encoding="utf-8")
                clock[0] = 2.0
            elif len(sleeps) == 3:
                # Still inside the 1.0s window measured from cleanup publication.
                clock[0] = 2.5
            elif len(sleeps) == 4:
                clock[0] = 3.0
            else:
                self.fail(f"unexpected sleep #{len(sleeps)} at t={clock[0]}")

        def fake_run_cli(cmd, *, label, timeout, grace):
            self.assertEqual(cmd, [str(fixture.bin_dir / "linger-grandchild")])
            self.assertEqual(label, "gh api linger")
            stderr = io.StringIO()
            try:
                self.run_generated_leader(
                    leader_path,
                    popen=popen,
                    monotonic=fake_monotonic,
                    sleep=fake_sleep,
                    stdout=stdout,
                    stderr=stderr,
                )
            except SystemExit as exc:
                self.assertEqual(exc.code, 1)
                detail = gate._format_stderr(stderr.getvalue().encode("utf-8"))
                raise gate.GateError(f"{label} failed with exit code {exc.code}{detail}") from exc
            self.fail("generated leader unexpectedly returned before deadline")

        # Exercise the test method itself even on platforms without os.waitid.
        # The mocked grandchild cannot write an env report; the direct
        # linger test asserts leader and grandchild isolation.
        # Mock register_pid_cleanup too: there is no live grandchild behind
        # the fake pid written above, so the real cleanup callback would
        # probe /proc/<fake pid>/cmdline on the host (STD-03 section R20).
        # The real subprocess test keeps the real registration and asserts
        # cleanup of its owned fixture process; here we only assert that
        # registration was requested, never executed against the fake pid.
        with patch.object(gate, "run_cli", side_effect=fake_run_cli), \
                patch.object(fixture, "wait_gone") as wait_gone, \
                patch.object(fixture, "register_pid_cleanup") as register_pid_cleanup, \
                patch.object(fixture, "assert_linger_env_reports"):
            SubprocessContractTest.test_linger_reports_deadline_without_pid_publication.__wrapped__(
                fixture
            )

        register_pid_cleanup.assert_called_once_with(cleanup_pid_file, str(fixture.tmp))
        popen.assert_called_once()
        # 0.0 arms the 5s ready deadline and the ready wait reads the clock at 0.0 and
        # 1.5. The ready pid lands at 2.0, inside that deadline. Then 2.0 arms the pid
        # window, which runs its full 1.0s: checks at 2.0, 2.5 and 3.0.
        self.assertEqual(monotonic_calls, [0.0, 0.0, 1.5, 2.0, 2.0, 2.5, 3.0])
        self.assertEqual(len(sleeps), 4)
        self.assertEqual(stdout.getvalue(), "")
        wait_gone.assert_called_once_with(424242)

    def test_generated_leader_reports_exit_before_ready_pid_publication(self):
        fixture = SubprocessContractTest()
        fixture.setUp()
        self.addCleanup(fixture.doCleanups)
        grand_pid_file = fixture.tmp / "linger-grand.pid"
        cleanup_pid_file = fixture.tmp / "linger-timeout-grand.pid"
        fixture.make_linger_fixture(
            grand_pid_file,
            "raise SystemExit(17)",
            deadline_seconds=1.0,
            ready_pid_file=cleanup_pid_file,
        )
        grandchild = Mock()
        grandchild.poll.return_value = 17
        monotonic = Mock(return_value=0.0)
        sleep = Mock(side_effect=AssertionError("should fail immediately on exited grandchild"))

        stderr = io.StringIO()
        with self.assertRaises(SystemExit) as ctx:
            self.run_generated_leader(
                fixture.tmp / "linger-grandchild.py",
                popen=Mock(return_value=grandchild),
                monotonic=monotonic,
                sleep=sleep,
                stderr=stderr,
            )
        self.assertEqual(ctx.exception.code, 1)
        self.assertEqual(
            stderr.getvalue(),
            "RuntimeError: grandchild exited with status 17 before publishing its ready pid file\n",
        )
        # Only the ready deadline arms; the pid window never starts before ready.
        monotonic.assert_called_once_with()
        sleep.assert_not_called()

    def test_generated_leader_reports_ready_pid_deadline_for_silent_grandchild(self):
        fixture = SubprocessContractTest()
        fixture.setUp()
        self.addCleanup(fixture.doCleanups)
        fixture.make_linger_fixture(
            fixture.tmp / "linger-grand.pid",
            "raise SystemExit(0)",
            deadline_seconds=5,
            ready_deadline_seconds=1.0,
            ready_pid_file=fixture.tmp / "linger-ready.pid",
        )
        clock = [0.0]
        sleeps = []
        grandchild = Mock()
        # Alive and silent: the grandchild never publishes the ready pid file.
        grandchild.poll.return_value = None

        def fake_monotonic():
            return clock[0]

        def fake_sleep(seconds):
            sleeps.append(seconds)
            clock[0] += seconds
            if len(sleeps) > 1000:
                self.fail(f"ready wait never reached its deadline by t={clock[0]:.2f}")

        stderr = io.StringIO()
        with self.assertRaises(SystemExit) as ctx:
            self.run_generated_leader(
                fixture.tmp / "linger-grandchild.py",
                popen=Mock(return_value=grandchild),
                monotonic=fake_monotonic,
                sleep=fake_sleep,
                stderr=stderr,
            )
        self.assertEqual(ctx.exception.code, 1)
        self.assertEqual(
            stderr.getvalue(),
            "TimeoutError: grandchild did not publish its ready pid file\n",
        )
        # Fails at the 1.0s readiness deadline, well before the 5s pid window.
        self.assertGreaterEqual(clock[0], 1.0)
        self.assertLess(clock[0], 1.02)

    def test_silent_grandchild_reports_ready_timeout_when_unscheduled(self):
        fixture = SubprocessContractTest()
        fixture.setUp()
        self.addCleanup(fixture.doCleanups)
        clock = [0.0]
        sleeps = []
        cleanup_pid_file = fixture.tmp / "linger-silent-grand.pid"
        leader_path = fixture.tmp / "linger-grandchild.py"
        grandchild = Mock(pid=424242)
        # Alive and unscheduled: the grandchild never runs Python or creates a file.
        grandchild.poll.return_value = None

        def fake_popen(*args, **kwargs):
            self.assertFalse(cleanup_pid_file.exists())
            return grandchild

        popen = Mock(side_effect=fake_popen)
        stdout = io.StringIO()

        def fake_monotonic():
            return clock[0]

        def fake_sleep(seconds):
            sleeps.append(seconds)
            clock[0] += seconds
            if len(sleeps) > 1000:
                self.fail(f"ready wait never reached its deadline by t={clock[0]:.2f}")

        def fake_run_cli(cmd, *, label, timeout, grace):
            self.assertEqual(cmd, [str(fixture.bin_dir / "linger-grandchild")])
            self.assertEqual(label, "gh api linger")
            stderr = io.StringIO()
            try:
                self.run_generated_leader(
                    leader_path,
                    popen=popen,
                    monotonic=fake_monotonic,
                    sleep=fake_sleep,
                    stdout=stdout,
                    stderr=stderr,
                )
            except SystemExit as exc:
                self.assertEqual(exc.code, 1)
                detail = gate._format_stderr(stderr.getvalue().encode("utf-8"))
                raise gate.GateError(f"{label} failed with exit code {exc.code}{detail}") from exc
            self.fail("generated leader unexpectedly returned before ready deadline")

        # Mock register_pid_cleanup so the fake pid is never probed under /proc
        # (STD-03 section R20); the real subprocess test exercises live cleanup.
        with patch.object(gate, "run_cli", side_effect=fake_run_cli), \
                patch.object(fixture, "wait_gone") as wait_gone, \
                patch.object(fixture, "register_pid_cleanup") as register_pid_cleanup:
            SubprocessContractTest.test_linger_reports_ready_pid_deadline_for_silent_grandchild.__wrapped__(
                fixture
            )

        register_pid_cleanup.assert_called_once_with(cleanup_pid_file, str(fixture.tmp))
        popen.assert_called_once()
        self.assertEqual(cleanup_pid_file.read_text(encoding="utf-8").strip(), "424242")
        self.assertGreaterEqual(clock[0], 1.0)
        self.assertLess(clock[0], 1.02)
        self.assertEqual(stdout.getvalue(), "")
        wait_gone.assert_called_once_with(424242)


class SubprocessContractTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self._fixture_root = self.tmp.resolve()
        self.bin_dir = self.tmp / "bin"
        self.bin_dir.mkdir()
        self.home_dir = self.tmp / "home"
        self.home_dir.mkdir()

    def make_script(self, name, body):
        script = self.tmp / f"{name}.py"
        script.write_text(body, encoding="utf-8")
        wrapper = self.bin_dir / name
        wrapper.write_text(
            f"#!/bin/sh\nexec {shlex.quote(sys.executable)} -I -B {shlex.quote(str(script))} \"$@\"\n",
            encoding="utf-8",
        )
        wrapper.chmod(0o755)
        return wrapper

    def isolated_env(self):
        return _build_isolated_env(
            home_dir=self.home_dir,
            tmp_dir=self.tmp,
            fixture_root=self._fixture_root,
            bin_dir=self.bin_dir,
        )

    def caller_env_sentinels(self):
        return dict(_CALLER_ENV_SENTINELS)

    @contextmanager
    def isolated_environ(self, *, inject_sentinels=False):
        env = self.isolated_env()
        if inject_sentinels:
            with patch.dict(os.environ, self.caller_env_sentinels()):
                with patch.dict(os.environ, env, clear=True):
                    yield env
        else:
            with patch.dict(os.environ, env, clear=True):
                yield env

    def run_isolated_cli(self, args, *, inject_sentinels=False, **kwargs):
        with self.isolated_environ(inject_sentinels=inject_sentinels):
            return gate.run_cli(args, **kwargs)

    def run_isolated_api(self, path, *, inject_sentinels=False, **kwargs):
        with self.isolated_environ(inject_sentinels=inject_sentinels):
            return gate.api(path, **kwargs)

    def run_isolated_verify_examples(self, team_id, advisor_ids, examples):
        with self.isolated_environ():
            return gate.verify_examples(team_id, advisor_ids, examples)

    def run_isolated_main(self):
        with self.isolated_environ():
            return gate.main()

    def popen_isolated(self, args, **kwargs):
        if "env" in kwargs:
            raise AssertionError("popen_isolated owns the child environment")
        return _popen_isolated(
            args,
            env=self.isolated_env(),
            fixture_root=self._fixture_root,
            **kwargs,
        )

    def assert_isolated_env_report(self, report_file):
        report = gate.json.loads(report_file.read_text(encoding="utf-8"))
        self.assertEqual(report.get("HOME"), str(self.home_dir))
        self.assertEqual(report.get("PATH"), str(self.bin_dir))
        self.assertEqual(report.get("TMPDIR"), str(self.tmp))
        self.assertEqual(report.get("PYTHONDONTWRITEBYTECODE"), "1")
        for key in ("HOME", "PATH", "TMPDIR"):
            observed_path = Path(report[key])
            self.assertTrue(observed_path.is_dir())
            self.assertTrue(observed_path.resolve().is_relative_to(self._fixture_root))
        self.assertNotEqual(Path(report["HOME"]).resolve(), Path(report["TMPDIR"]).resolve())
        for name in self.caller_env_sentinels():
            if name != "HOME":
                self.assertNotIn(name, report)
        for sentinel in self.caller_env_sentinels().values():
            self.assertNotIn(sentinel, report.values())

    def assert_linger_env_reports(self, leader_env_file, grandchild_env_file):
        self.assert_isolated_env_report(leader_env_file)
        self.assert_isolated_env_report(grandchild_env_file)

    @contextmanager
    def timeout_held_until(self, ready, limit=30.0):
        """Stop ``run_cli``'s clock until the child has written ``ready``.

        The clock then runs on from where it stood, so all of a timeout passes
        after the child is ready and its startup counts for none of it. Yields
        a list that receives the time ``ready`` was first seen. After ``limit``
        seconds the clock is released anyway and the test fails once
        ``run_cli`` returns; the release does not interrupt a blocked call.
        """
        real = time.monotonic
        start = real()
        ready_at = []
        released_at = []

        def clock():
            now = real()
            if not released_at:
                if ready.exists():
                    ready_at.append(now)
                    released_at.append(now)
                elif now - start >= limit:
                    released_at.append(now)
                else:
                    return start
            return start + (now - released_at[0])

        held = SimpleNamespace(monotonic=clock, sleep=time.sleep)
        with patch.object(gate, "time", held):
            yield ready_at
        if not ready_at:
            self.fail(f"the child never reported ready by writing {ready}")

    def wait_for_file(self, path, timeout=3.0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if path.exists():
                return path.read_text(encoding="utf-8").strip()
            time.sleep(0.01)
        self.fail(f"Timed out waiting for {path}")

    def wait_gone(self, pid, timeout=3.0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return
            except PermissionError:
                pass
            time.sleep(0.02)
        self.fail(f"Process {pid} still alive after {timeout}s")

    def run_in_escaped_tmp_roots(self, run_fixture):
        # Literal backslash+n and both quote styles must survive every
        # level of generated-program interpolation to reach the files.
        roots = (
            "weird\\nroot",
            "weird'both\"quotes",
            "weird\\n'both\"quotes",
        )
        original_tmp = self.tmp
        for root_name in roots:
            escaped_root = original_tmp / root_name
            escaped_root.mkdir()
            self.tmp = escaped_root
            try:
                with self.subTest(tmp_root=root_name):
                    run_fixture()
            finally:
                self.tmp = original_tmp

    def register_pid_cleanup(self, pid_file, marker):
        def _cleanup():
            if not pid_file.exists():
                return
            try:
                pid = int(pid_file.read_text(encoding="utf-8").strip())
            except ValueError:
                return
            cmdline = Path(f"/proc/{pid}/cmdline")
            if cmdline.exists():
                try:
                    raw = cmdline.read_bytes()
                except OSError:
                    return
                if marker.encode() not in raw:
                    return
            else:
                return
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass

        self.addCleanup(_cleanup)

    @_requires_waitid
    def test_normal_api_and_paginated_response_via_fake_gh(self):
        args_log = self.tmp / "args.jsonl"
        self.make_script(
            "gh",
            f"""
import json, sys
with open({str(args_log)!r}, "a", encoding="utf-8") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
if "--paginate" in sys.argv:
    sys.stdout.write(json.dumps([[{{"id": 1}}], [{{"id": 2}}]]))
else:
    sys.stdout.write(json.dumps({{"id": 42}}))
""",
        )
        self.assertEqual(self.run_isolated_api("user"), {"id": 42})
        self.assertEqual(
            self.run_isolated_api(gate.RULESETS, pages=True), [{"id": 1}, {"id": 2}]
        )
        recorded = [gate.json.loads(line) for line in args_log.read_text(encoding="utf-8").splitlines()]
        self.assertEqual(recorded[0], ["api", "--hostname", "github.com", "user"])
        self.assertEqual(
            recorded[1],
            ["api", "--hostname", "github.com", gate.RULESETS, "--paginate", "--slurp"],
        )

    @_requires_waitid
    def test_stdout_limit_exceeding_pipe_buffer_terminates_group_and_names_check(self):
        child_pid_file = self.tmp / "child.pid"
        grand_pid_file = self.tmp / "grand.pid"
        ready_file = self.tmp / "ready"
        self.register_pid_cleanup(child_pid_file, str(self.tmp))
        self.register_pid_cleanup(grand_pid_file, str(self.tmp))
        cmd = self.make_script(
            "flood-stdout",
            f"""
import os, subprocess, sys, time
def atomic_write(path, data):
    tmp = path + ".tmp." + str(os.getpid())
    with open(tmp, "w", encoding="utf-8") as fh:
        fh.write(data)
        fh.flush()
    os.replace(tmp, path)
atomic_write({str(child_pid_file)!r}, str(os.getpid()))
grand = subprocess.Popen(
    [sys.executable, "-I", "-B", "-c", "import time; time.sleep(30)", {str(self.tmp)!r}],
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
)
atomic_write({str(grand_pid_file)!r}, str(grand.pid))
atomic_write({str(ready_file)!r}, "ready")
chunk = b"x" * 32768
for _ in range(16):
    os.write(1, chunk)
time.sleep(30)
""",
        )
        start = time.monotonic()
        with self.assertRaises(gate.GateError) as ctx:
            self.run_isolated_cli(
                [str(cmd)],
                label="gh api flood-stdout",
                timeout=10,
                grace=2,
                max_stdout_bytes=16384,
            )
        elapsed = time.monotonic() - start
        self.assertLess(elapsed, 5.0)
        message = str(ctx.exception)
        self.assertIn("gh api flood-stdout", message)
        self.assertIn("stdout", message)
        self.assertIn("16384", message)
        self.wait_gone(int(child_pid_file.read_text(encoding="utf-8").strip()))
        self.wait_gone(int(grand_pid_file.read_text(encoding="utf-8").strip()))

    @_requires_waitid
    def test_stderr_limit_exceeding_pipe_buffer_terminates_group_and_names_check(self):
        child_pid_file = self.tmp / "child-err.pid"
        self.register_pid_cleanup(child_pid_file, str(self.tmp))
        cmd = self.make_script(
            "flood-stderr",
            f"""
import os, time
def atomic_write(path, data):
    tmp = path + ".tmp." + str(os.getpid())
    with open(tmp, "w", encoding="utf-8") as fh:
        fh.write(data)
        fh.flush()
    os.replace(tmp, path)
atomic_write({str(child_pid_file)!r}, str(os.getpid()))
chunk = b"e" * 32768
for _ in range(16):
    os.write(2, chunk)
time.sleep(30)
""",
        )
        start = time.monotonic()
        with self.assertRaises(gate.GateError) as ctx:
            self.run_isolated_cli(
                [str(cmd)],
                label="gh api flood-stderr",
                timeout=10,
                grace=2,
                max_stderr_bytes=8192,
            )
        self.assertLess(time.monotonic() - start, 5.0)
        message = str(ctx.exception)
        self.assertIn("gh api flood-stderr", message)
        self.assertIn("stderr", message)
        self.assertIn("8192", message)
        self.wait_gone(int(child_pid_file.read_text(encoding="utf-8").strip()))

    def run_timeout_sigterm_ignoring_fixture(self):
        child_pid_file = self.tmp / "timeout-child.pid"
        grand_pid_file = self.tmp / "timeout-grand.pid"
        ready_file = self.tmp / "timeout-ready"
        self.register_pid_cleanup(child_pid_file, str(self.tmp))
        self.register_pid_cleanup(grand_pid_file, str(self.tmp))
        grand_code = f"""
import os, signal, time
signal.signal(signal.SIGTERM, signal.SIG_IGN)
def atomic_write(path, data):
    tmp = path + '.tmp.' + str(os.getpid())
    with open(tmp, 'w', encoding='utf-8') as fh:
        fh.write(data)
        fh.flush()
    os.replace(tmp, path)
atomic_write({str(grand_pid_file)!r}, str(os.getpid()))
atomic_write({str(ready_file)!r}, 'ready')
time.sleep(30)
"""
        cmd = self.make_script(
            "ignore-term",
            f"""
import os, signal, subprocess, sys, time
signal.signal(signal.SIGTERM, signal.SIG_IGN)
def atomic_write(path, data):
    tmp = path + ".tmp." + str(os.getpid())
    with open(tmp, "w", encoding="utf-8") as fh:
        fh.write(data)
        fh.flush()
    os.replace(tmp, path)
atomic_write({str(child_pid_file)!r}, str(os.getpid()))
grand_code = {grand_code!r}
subprocess.Popen(
    [sys.executable, "-I", "-B", "-c", grand_code, {str(self.tmp)!r}],
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
)
time.sleep(30)
""",
        )
        with self.timeout_held_until(ready_file) as ready_at:
            with self.assertRaises(gate.GateError) as ctx:
                self.run_isolated_cli(
                    [str(cmd)],
                    label="gh api timeout-check",
                    timeout=0.35,
                    grace=0.25,
                )
        self.assertGreaterEqual(time.monotonic() - ready_at[0], 0.5)
        self.assertLess(time.monotonic() - ready_at[0], 5.0)
        message = str(ctx.exception)
        self.assertIn("gh api timeout-check", message)
        self.assertIn("timed out", message)
        self.wait_for_file(ready_file)
        self.wait_gone(int(child_pid_file.read_text(encoding="utf-8").strip()))
        self.wait_gone(int(grand_pid_file.read_text(encoding="utf-8").strip()))

    @_requires_waitid
    def test_timeout_sigkills_sigterm_ignoring_child_and_grandchild(self):
        self.run_timeout_sigterm_ignoring_fixture()

    @_requires_waitid
    def test_timeout_fixture_preserves_escaped_tmp_paths(self):
        self.run_in_escaped_tmp_roots(self.run_timeout_sigterm_ignoring_fixture)

    @_requires_waitid
    def test_timeout_sends_sigterm_before_sigkill_and_remains_unverified(self):
        marker = self.tmp / "saw-sigterm"
        ready_file = self.tmp / "handler-installed"
        cmd = self.make_script(
            "polite-child",
            f"""
import os, signal, sys, time
def atomic_write(path, data):
    tmp = path + ".tmp." + str(os.getpid())
    with open(tmp, "w", encoding="utf-8") as fh:
        fh.write(data)
        fh.flush()
    os.replace(tmp, path)
def handle(signum, frame):
    atomic_write({str(marker)!r}, str(signum))
    os._exit(0)
signal.signal(signal.SIGTERM, handle)
atomic_write({str(ready_file)!r}, "ready")
time.sleep(30)
""",
        )
        with self.timeout_held_until(ready_file) as ready_at:
            with self.assertRaises(gate.GateError) as ctx:
                self.run_isolated_cli(
                    [str(cmd)],
                    label="gh pr view polite-check",
                    timeout=0.25,
                    # An unreaped leader can keep the group observable for all of grace.
                    grace=0.5,
                )
        self.assertLess(time.monotonic() - ready_at[0], 2.0)
        self.assertEqual(self.wait_for_file(marker), str(signal.SIGTERM.value))
        self.assertIn("gh pr view polite-check", str(ctx.exception))
        self.assertIn("timed out", str(ctx.exception))

    def make_linger_fixture(
        self,
        grand_pid_file,
        grand_code,
        deadline_seconds=5,
        ready_deadline_seconds=5,
        ready_pid_file=None,
        spawned_pid_file=None,
        leader_env_file=None,
        grandchild_env_file=None,
    ):
        ready_path = str(ready_pid_file) if ready_pid_file is not None else None
        spawned_block = ""
        if spawned_pid_file is not None:
            spawned_block = (
                f"_spawned_pid_file = {str(spawned_pid_file)!r}\n"
                "_spawned_tmp = _spawned_pid_file + '.tmp.' + str(os.getpid())\n"
                "with open(_spawned_tmp, 'w', encoding='utf-8') as _fh:\n"
                "    _fh.write(str(grandchild.pid))\n"
                "    _fh.flush()\n"
                "os.replace(_spawned_tmp, _spawned_pid_file)\n"
            )
        leader_env_block = ""
        if leader_env_file is not None:
            leader_env_block = (
                "import json as _env_json\n"
                f"with open({str(leader_env_file)!r}, 'w', encoding='utf-8') as _fh:\n"
                "    _env_json.dump(dict(os.environ), _fh)\n"
            )
        if grandchild_env_file is not None:
            grand_code = (
                "import json as _env_json, os as _env_os\n"
                f"with open({str(grandchild_env_file)!r}, 'w', encoding='utf-8') as _fh:\n"
                "    _env_json.dump(dict(_env_os.environ), _fh)\n"
                + grand_code
            )
        return self.make_script(
            "linger-grandchild",
            f"""
import os, subprocess, sys, time
{inspect.getsource(_wait_for_linger_pid_file)}
{leader_env_block}grand_code = {grand_code!r}
ready_pid_file = {ready_path!r}
grand_pid_file = {str(grand_pid_file)!r}
grandchild = subprocess.Popen([sys.executable, "-I", "-B", "-c", grand_code, {str(self.tmp)!r}])
{spawned_block}try:
    if ready_pid_file is not None:
        ready_deadline = time.monotonic() + {ready_deadline_seconds!r}
        _wait_for_linger_pid_file(
            lambda: os.path.exists(ready_pid_file),
            grandchild.poll,
            time.monotonic,
            time.sleep,
            ready_deadline,
            "ready pid",
        )
    deadline = time.monotonic() + {deadline_seconds!r}
    _wait_for_linger_pid_file(
        lambda: os.path.exists(grand_pid_file),
        grandchild.poll,
        time.monotonic,
        time.sleep,
        deadline,
    )
except (RuntimeError, TimeoutError) as exc:
    sys.stderr.write(f"{{type(exc).__name__}}: {{exc}}\\n")
    sys.stderr.flush()
    raise SystemExit(1)
sys.stdout.write('{{"ok": true}}')
sys.stdout.flush()
""",
        )

    @_requires_waitid
    def test_linger_failure_diagnostics_survive_long_tmp_root(self):
        original = (self.tmp, self.bin_dir, self.home_dir)
        long_root = self.tmp
        while len(str(long_root)) < 200:
            long_root = long_root / ("long-tmp-" + "x" * 40)
        long_bin = long_root / "bin"
        long_home = long_root / "home"
        long_bin.mkdir(parents=True, exist_ok=True)
        long_home.mkdir(parents=True, exist_ok=True)
        self.tmp, self.bin_dir, self.home_dir = long_root, long_bin, long_home
        try:
            self.assertGreaterEqual(len(str(self.tmp)), 200)
            grand_pid_file = self.tmp / "linger-grand.pid"
            ready_pid_file = self.tmp / "linger-ready.pid"
            cleanup_pid_file = self.tmp / "linger-timeout-grand.pid"
            self.register_pid_cleanup(cleanup_pid_file, str(self.tmp))
            deadline_grand_code = f"""
import os, time
def atomic_write(path, data):
    tmp = path + '.tmp.' + str(os.getpid())
    with open(tmp, 'w', encoding='utf-8') as fh:
        fh.write(data)
        fh.flush()
    os.replace(tmp, path)
atomic_write({str(cleanup_pid_file)!r}, str(os.getpid()))
time.sleep(30)
"""
            cases = (
                (
                    "exit-before-pid",
                    dict(grand_pid_file=grand_pid_file, grand_code="raise SystemExit(17)"),
                    "RuntimeError: grandchild exited with status 17 before publishing its pid file",
                    False,
                ),
                (
                    "exit-before-ready-pid",
                    dict(
                        grand_pid_file=grand_pid_file,
                        grand_code="raise SystemExit(17)",
                        ready_pid_file=ready_pid_file,
                    ),
                    "RuntimeError: grandchild exited with status 17 before publishing its ready pid file",
                    False,
                ),
                (
                    "deadline-without-pid",
                    dict(
                        grand_pid_file=grand_pid_file,
                        grand_code=deadline_grand_code,
                        deadline_seconds=0.1,
                        ready_pid_file=cleanup_pid_file,
                    ),
                    "TimeoutError: grandchild did not publish its pid file",
                    True,
                ),
            )
            for name, kwargs, expected, expects_cleanup in cases:
                with self.subTest(case=name):
                    leader_env_file = self.tmp / f"linger-{name}-leader-env.json"
                    grandchild_env_file = self.tmp / f"linger-{name}-grandchild-env.json"
                    case_kwargs = {
                        **kwargs,
                        "leader_env_file": leader_env_file,
                        "grandchild_env_file": grandchild_env_file,
                    }
                    cmd = self.make_linger_fixture(**case_kwargs)
                    with self.assertRaises(gate.GateError) as ctx:
                        self.run_isolated_cli(
                            [str(cmd)],
                            inject_sentinels=True,
                            label="gh api linger",
                            timeout=10,
                            grace=1,
                        )
                    message = str(ctx.exception)
                    self.assertIn(expected, message)
                    self.assertNotIn("[truncated]", message)
                    self.assertNotIn("Traceback", message)
                    self.assertFalse(grand_pid_file.exists())
                    if expects_cleanup:
                        self.assertTrue(cleanup_pid_file.exists())
                        self.wait_gone(int(cleanup_pid_file.read_text(encoding="utf-8").strip()))
                    self.assert_linger_env_reports(leader_env_file, grandchild_env_file)
        finally:
            self.tmp, self.bin_dir, self.home_dir = original

    @_requires_waitid
    def test_linger_reports_exit_before_pid_publication(self):
        grand_pid_file = self.tmp / "linger-grand.pid"
        cmd = self.make_linger_fixture(grand_pid_file, "raise SystemExit(17)")
        start = time.monotonic()
        with self.assertRaisesRegex(gate.GateError, "grandchild exited with status 17 before"):
            self.run_isolated_cli([str(cmd)], label="gh api linger", timeout=10, grace=1)
        self.assertLess(time.monotonic() - start, 3.0)
        self.assertFalse(grand_pid_file.exists())

    @_requires_waitid
    def test_linger_accepts_pid_published_immediately_before_exit(self):
        grand_pid_file = self.tmp / "linger-grand.pid"
        leader_env_file = self.tmp / "linger-leader-env.json"
        grandchild_env_file = self.tmp / "linger-grandchild-env.json"
        cmd = self.make_linger_fixture(
            grand_pid_file,
            f"""
import os
def atomic_write(path, data):
    tmp = path + '.tmp.' + str(os.getpid())
    with open(tmp, 'w', encoding='utf-8') as fh:
        fh.write(data)
        fh.flush()
    os.replace(tmp, path)
atomic_write({str(grand_pid_file)!r}, str(os.getpid()))
""",
            leader_env_file=leader_env_file,
            grandchild_env_file=grandchild_env_file,
        )
        start = time.monotonic()
        out = self.run_isolated_cli(
            [str(cmd)],
            inject_sentinels=True,
            label="gh api linger",
            timeout=10,
            grace=1,
        )
        self.assertLess(time.monotonic() - start, 3.0)
        self.assertEqual(out, b'{"ok": true}')
        self.assertGreater(int(grand_pid_file.read_text(encoding="utf-8").strip()), 0)
        self.assert_linger_env_reports(leader_env_file, grandchild_env_file)

    @_requires_waitid
    def test_linger_reports_deadline_without_pid_publication(self):
        grand_pid_file = self.tmp / "linger-grand.pid"
        cleanup_pid_file = self.tmp / "linger-timeout-grand.pid"
        leader_env_file = self.tmp / "linger-leader-env.json"
        grandchild_env_file = self.tmp / "linger-grandchild-env.json"
        self.register_pid_cleanup(cleanup_pid_file, str(self.tmp))
        cmd = self.make_linger_fixture(
            grand_pid_file,
            f"""
import os, time
def atomic_write(path, data):
    tmp = path + '.tmp.' + str(os.getpid())
    with open(tmp, 'w', encoding='utf-8') as fh:
        fh.write(data)
        fh.flush()
    os.replace(tmp, path)
atomic_write({str(cleanup_pid_file)!r}, str(os.getpid()))
time.sleep(30)
""",
            deadline_seconds=1.0,
            ready_pid_file=cleanup_pid_file,
            leader_env_file=leader_env_file,
            grandchild_env_file=grandchild_env_file,
        )
        start = time.monotonic()
        with self.assertRaisesRegex(gate.GateError, "grandchild did not publish its pid file"):
            self.run_isolated_cli(
                [str(cmd)],
                inject_sentinels=True,
                label="gh api linger",
                timeout=10,
                grace=1,
            )
        self.assertLess(time.monotonic() - start, 3.0)
        self.assertFalse(grand_pid_file.exists())
        self.assertTrue(cleanup_pid_file.exists())
        self.wait_gone(int(cleanup_pid_file.read_text(encoding="utf-8").strip()))
        self.assert_linger_env_reports(leader_env_file, grandchild_env_file)

    @_requires_waitid
    def test_linger_reports_ready_pid_deadline_for_silent_grandchild(self):
        cleanup_pid_file = self.tmp / "linger-silent-grand.pid"
        self.register_pid_cleanup(cleanup_pid_file, str(self.tmp))
        cmd = self.make_linger_fixture(
            self.tmp / "linger-grand.pid",
            "import time; time.sleep(30)",
            ready_deadline_seconds=1.0,
            ready_pid_file=self.tmp / "linger-never-ready.pid",
            spawned_pid_file=cleanup_pid_file,
        )
        start = time.monotonic()
        with self.assertRaisesRegex(
            gate.GateError, "grandchild did not publish its ready pid file"
        ):
            self.run_isolated_cli(
                [str(cmd)],
                inject_sentinels=True,
                label="gh api linger",
                timeout=10,
                grace=1,
            )
        self.assertLess(time.monotonic() - start, 5.0)
        self.assertTrue(cleanup_pid_file.exists())
        self.wait_gone(int(cleanup_pid_file.read_text(encoding="utf-8").strip()))

    @_requires_waitid
    def test_clean_exit_sweeps_lingering_grandchild_holding_pipes(self):
        grand_pid_file = self.tmp / "linger-grand.pid"
        self.register_pid_cleanup(grand_pid_file, str(self.tmp))
        cmd = self.make_linger_fixture(
            grand_pid_file,
            f"""
import os, time
def atomic_write(path, data):
    tmp = path + '.tmp.' + str(os.getpid())
    with open(tmp, 'w', encoding='utf-8') as fh:
        fh.write(data)
        fh.flush()
    os.replace(tmp, path)
atomic_write({str(grand_pid_file)!r}, str(os.getpid()))
time.sleep(30)
""",
        )
        start = time.monotonic()
        out = self.run_isolated_cli([str(cmd)], label="gh api linger", timeout=10, grace=1)
        self.assertLess(time.monotonic() - start, 3.0)
        self.assertEqual(out, b'{"ok": true}')
        self.wait_gone(int(grand_pid_file.read_text(encoding="utf-8").strip()))

    @_requires_waitid
    def test_large_stdin_and_early_stdin_close(self):
        self.make_script(
            "gh",
            """
import json, sys
if "echo" in sys.argv:
    data = sys.stdin.buffer.read()
    sys.stdout.write(json.dumps({"size": len(data)}))
else:
    sys.stderr.write("rejected")
    sys.exit(1)
""",
        )
        payload = {"blob": "a" * (160 * 1024)}
        expected_len = len(gate.json.dumps(payload).encode())
        self.assertEqual(
            self.run_isolated_api("echo", create=payload), {"size": expected_len}
        )
        with self.assertRaises(gate.GateError) as ctx:
            self.run_isolated_api("reject", create=payload)
        self.assertIn("gh api POST reject", str(ctx.exception))
        self.assertIn("exit code 1", str(ctx.exception))
        self.assertIn("rejected", str(ctx.exception))

    @_requires_waitid
    def test_nonzero_exit_reports_check_and_truncates_stderr(self):
        cmd = self.make_script(
            "noisy-fail",
            """
import sys
sys.stderr.write("B" * 4096)
sys.exit(2)
""",
        )
        with self.assertRaises(gate.GateError) as ctx:
            self.run_isolated_cli([str(cmd)], label="gh api noisy-fail", timeout=5)
        message = str(ctx.exception)
        self.assertIn("gh api noisy-fail", message)
        self.assertIn("exit code 2", message)
        self.assertIn("[truncated]", message)
        self.assertLess(len(message), gate.MAX_ERROR_DETAIL_BYTES + 200)

    @_requires_waitid
    def test_api_verify_examples_and_main_report_failed_check(self):
        url_one = "https://github.com/constellation-works/example/pull/1"
        url_two = "https://github.com/constellation-works/example/pull/2"
        self.make_script(
            "gh",
            """
import sys, time
if sys.argv[1:3] == ["pr", "view"]:
    time.sleep(30)
sys.stdout.write("Z" * 8192)
""",
        )
        with patch.object(gate, "MAX_STDOUT_BYTES", 1024):
            with self.assertRaises(gate.GateError) as api_ctx:
                self.run_isolated_api(gate.RULESETS, pages=True)
        self.assertIn(f"gh api {gate.RULESETS}", str(api_ctx.exception))
        self.assertIn("stdout output limit", str(api_ctx.exception))

        fixture = CoverageEvidenceTest()
        fixture.setUp()
        with patch.object(gate, "api", fixture.request), patch.object(
            gate, "CLI_TIMEOUT_SECONDS", 0.2
        ), patch.object(gate, "CLI_GRACE_SECONDS", 0.2):
            with self.assertRaises(gate.GateError) as pr_ctx:
                self.run_isolated_verify_examples(71, {51}, (url_one, url_two))
        self.assertIn(f"gh pr view {url_one}", str(pr_ctx.exception))
        self.assertIn("timed out", str(pr_ctx.exception))

        with patch.object(
            sys,
            "argv",
            ["advisor_gate.py", "--team-id", "71", "--advisor-id", "51"],
        ), patch.object(gate, "MAX_STDOUT_BYTES", 1024):
            with self.assertRaises(SystemExit) as exit_ctx:
                self.run_isolated_main()
        self.assertIn("Advisor gate unverified. Keep delivery held.", str(exit_ctx.exception))
        self.assertIn("gh api", str(exit_ctx.exception))

    def run_parent_sigterm_fixture(self):
        child_pid_file = self.tmp / "sig-child.pid"
        grand_pid_file = self.tmp / "sig-grand.pid"
        ready_file = self.tmp / "sig-ready"
        self.register_pid_cleanup(child_pid_file, str(self.tmp))
        self.register_pid_cleanup(grand_pid_file, str(self.tmp))
        grand_code = f"""
import os, time
def atomic_write(path, data):
    tmp = path + '.tmp.' + str(os.getpid())
    with open(tmp, 'w', encoding='utf-8') as fh:
        fh.write(data)
        fh.flush()
    os.replace(tmp, path)
atomic_write({str(grand_pid_file)!r}, str(os.getpid()))
atomic_write({str(ready_file)!r}, 'ready')
time.sleep(30)
"""
        cmd = self.make_script(
            "slow-gh",
            f"""
import os, subprocess, sys, time
def atomic_write(path, data):
    tmp = path + ".tmp." + str(os.getpid())
    with open(tmp, "w", encoding="utf-8") as fh:
        fh.write(data)
        fh.flush()
    os.replace(tmp, path)
atomic_write({str(child_pid_file)!r}, str(os.getpid()))
grand_code = {grand_code!r}
subprocess.Popen(
    [sys.executable, "-I", "-B", "-c", grand_code, {str(self.tmp)!r}],
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
)
time.sleep(30)
""",
        )
        scripts_dir = str(Path(__file__).resolve().parents[1])
        driver_code = (
            f"import sys; sys.path.insert(0, {scripts_dir!r}); "
            f"import advisor_gate as g; "
            f"g.run_cli([{str(cmd)!r}], label='gh api parent-term', timeout=30, grace=0.5)"
        )
        proc = self.popen_isolated(
            [sys.executable, "-I", "-B", "-c", driver_code],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            self.wait_for_file(ready_file)
            proc.send_signal(signal.SIGTERM)
            _, stderr = proc.communicate(timeout=5)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=2)
        self.assertNotEqual(proc.returncode, 0)
        decoded = stderr.decode("utf-8", errors="replace")
        self.assertIn("gh api parent-term", decoded)
        self.assertIn("interrupted by signal", decoded)
        self.wait_gone(int(child_pid_file.read_text(encoding="utf-8").strip()))
        self.wait_gone(int(grand_pid_file.read_text(encoding="utf-8").strip()))

    @_requires_waitid
    def test_parent_sigterm_stops_child_group(self):
        self.run_parent_sigterm_fixture()

    @_requires_waitid
    def test_parent_sigterm_fixture_preserves_escaped_tmp_paths(self):
        self.run_in_escaped_tmp_roots(self.run_parent_sigterm_fixture)

    def test_missing_waitid_fails_fast_before_spawning(self):
        cmd = self.make_script("quick", "print(123)")

        class MissingAttrOS:
            def __init__(self, real_os, missing):
                self._real_os = real_os
                self._missing = set(missing)

            def __getattr__(self, name):
                if name in self._missing:
                    raise AttributeError(name)
                return getattr(self._real_os, name)

        for missing in ("waitid", "P_PID", "WEXITED", "WNOHANG", "WNOWAIT"):
            with self.subTest(missing=missing):
                with patch.object(gate, "os", MissingAttrOS(os, (missing,))), \
                        patch.object(gate.subprocess, "Popen", wraps=subprocess.Popen) as popen:
                    start = time.monotonic()
                    with self.assertRaises(gate.GateError) as ctx:
                        self.run_isolated_cli(
                            [str(cmd)],
                            label="gh api user",
                            timeout=0.3,
                            grace=0.1,
                        )
                    elapsed = time.monotonic() - start
                    popen.assert_not_called()
                self.assertLess(elapsed, 0.25)
                message = str(ctx.exception)
                self.assertIn("gh api user", message)
                self.assertIn(f"os.{missing}", message)
                self.assertIn("Python 3.13", message)
                self.assertNotIn("timed out", message)

    @_requires_waitid
    def test_spawn_failure_names_check(self):
        missing = str(self.tmp / "does-not-exist")
        with self.assertRaises(gate.GateError) as ctx:
            self.run_isolated_cli([missing], label="gh api missing-bin")
        self.assertIn("gh api missing-bin", str(ctx.exception))
        self.assertIn("failed to start", str(ctx.exception))

    def test_grace_survives_leader_exit(self):
        # Simulate a surviving member exiting on the third group probe.
        group = Mock()
        group.leader_exited.return_value = True
        group.group_alive.side_effect = [True, True, False]
        with patch.object(gate.time, "sleep") as sleep:
            gate._wait_grace(group, 1)
        self.assertEqual(group.group_alive.call_count, 3)
        self.assertEqual(sleep.call_count, 2)

    @_requires_waitid
    def test_timeout_allows_member_cleanup_after_leader_exits(self):
        marker = self.tmp / "member-finished"
        ready_file = self.tmp / "member-ready"
        cmd = self.make_script(
            "member-grace",
            f"""
import os, signal, time
def atomic_write(path, data):
    tmp = path + ".tmp." + str(os.getpid())
    with open(tmp, "w", encoding="utf-8") as fh:
        fh.write(data)
        fh.flush()
    os.replace(tmp, path)
def finish(*_):
    time.sleep(0.18)
    atomic_write({str(marker)!r}, "finished")
    os._exit(0)
if os.fork() == 0:
    signal.signal(signal.SIGTERM, finish)
    atomic_write({str(ready_file)!r}, "ready")
time.sleep(10)
""",
        )
        with self.timeout_held_until(ready_file):
            with self.assertRaisesRegex(gate.GateError, "member timed out"):
                self.run_isolated_cli([str(cmd)], label="member", timeout=0.6, grace=0.6)
        self.assertEqual(marker.read_text(), "finished")

    @_requires_waitid
    def test_read_error_is_not_eof(self):
        cmd = self.make_script("read-error", "print('partial')")
        drain = gate._drain_stream

        def fail_read(*args, **kwargs):
            with patch.object(gate.os, "read", side_effect=OSError("read failed")):
                return drain(*args, **kwargs)

        with patch.object(gate, "_drain_stream", side_effect=fail_read):
            with self.assertRaisesRegex(gate.GateError, "read-check.*incomplete"):
                self.run_isolated_cli([str(cmd)], label="read-check", grace=0.05)

    @_requires_waitid
    def test_final_drain_requires_eof_on_both_streams(self):
        cmd = self.make_script("drain", "print('partial')")
        # Observe the exit before the first selector poll, leaving both pipes open.
        def wait_exited(group):
            deadline = time.monotonic() + 3
            while time.monotonic() < deadline:
                if os.waitid(os.P_PID, group.proc.pid, os.WEXITED | os.WNOWAIT | os.WNOHANG):
                    return True
                time.sleep(0.01)
            self.fail("drain fixture did not exit")

        with patch.object(gate._ProcessGroup, "leader_exited", wait_exited):
            with self.assertRaisesRegex(gate.GateError, "drain-check.*incomplete"):
                self.run_isolated_cli([str(cmd)], label="drain-check", drain_wait=0)

    @_requires_waitid
    def test_group_grace_precedes_sweep_on_exception(self):
        cmd = self.make_script("exception", "import time; time.sleep(10)")
        order = []
        sweep = gate._ProcessGroup.sweep

        def record_sweep(group):
            order.append("sweep")
            return sweep(group)

        with patch.object(gate.os, "set_blocking", side_effect=KeyboardInterrupt), \
                patch.object(gate._ProcessGroup, "group_alive",
                             side_effect=lambda: order.append("probe") or False), \
                patch.object(gate._ProcessGroup, "sweep", record_sweep):
            with self.assertRaises(KeyboardInterrupt):
                self.run_isolated_cli([str(cmd)], label="exception")
        self.assertEqual(order, ["probe", "sweep"])

    def test_darwin_sweep_needs_positive_evidence_of_only_exited_leader(self):
        group = gate._ProcessGroup(Mock(pid=123456))
        with patch.object(gate.sys, "platform", "darwin"), \
                patch.object(group, "signal_group", return_value=gate.errno.EPERM), \
                patch.object(gate.os, "kill"), \
                patch.object(group, "leader_exited", side_effect=[False, True, True]), \
                patch.object(gate, "_only_exited_leader", side_effect=[False, True]) as check:
            self.assertFalse(group.sweep())
            check.assert_not_called()
            self.assertFalse(group.sweep())
            self.assertTrue(group.sweep())

    def test_darwin_snapshot_rejects_unknown_extra_and_wrong_members(self):
        import ctypes

        for pids in ([], [43], [42, 43], [42]):
            def snapshot(pgid, members, size):
                self.assertEqual(pgid, 42)
                self.assertEqual(size, 2 * ctypes.sizeof(ctypes.c_int))
                for index, pid in enumerate(pids):
                    members[index] = pid
                return len(pids)

            with self.subTest(pids=pids), patch.object(ctypes, "CDLL") as library:
                library.return_value.proc_listpgrppids.side_effect = snapshot
                self.assertEqual(gate._only_exited_leader(42), pids == [42])
        with patch.object(ctypes, "CDLL", side_effect=OSError):
            self.assertFalse(gate._only_exited_leader(42))

    def test_group_probe_error_counts_as_survival(self):
        dummy = type("DummyProc", (), {"pid": 123456})()
        group = gate._ProcessGroup(dummy)
        with patch.object(gate.os, "killpg", side_effect=PermissionError(1, "EPERM")):
            self.assertTrue(group.group_alive())
        with patch.object(gate.os, "killpg", side_effect=ProcessLookupError(3, "ESRCH")):
            self.assertFalse(group.group_alive())
        with patch.object(gate.os, "killpg", return_value=None):
            self.assertTrue(group.group_alive())


class WaitidCapabilitySelectionTest(unittest.TestCase):
    EXPECTED_SKIPPED = (
        "test_api_verify_examples_and_main_report_failed_check",
        "test_clean_exit_sweeps_lingering_grandchild_holding_pipes",
        "test_final_drain_requires_eof_on_both_streams",
        "test_group_grace_precedes_sweep_on_exception",
        "test_large_stdin_and_early_stdin_close",
        "test_linger_accepts_pid_published_immediately_before_exit",
        "test_linger_failure_diagnostics_survive_long_tmp_root",
        "test_linger_reports_deadline_without_pid_publication",
        "test_linger_reports_exit_before_pid_publication",
        "test_linger_reports_ready_pid_deadline_for_silent_grandchild",
        "test_nonzero_exit_reports_check_and_truncates_stderr",
        "test_normal_api_and_paginated_response_via_fake_gh",
        "test_parent_sigterm_fixture_preserves_escaped_tmp_paths",
        "test_parent_sigterm_stops_child_group",
        "test_read_error_is_not_eof",
        "test_spawn_failure_names_check",
        "test_stderr_limit_exceeding_pipe_buffer_terminates_group_and_names_check",
        "test_stdout_limit_exceeding_pipe_buffer_terminates_group_and_names_check",
        "test_timeout_allows_member_cleanup_after_leader_exits",
        "test_timeout_fixture_preserves_escaped_tmp_paths",
        "test_timeout_sends_sigterm_before_sigkill_and_remains_unverified",
        "test_timeout_sigkills_sigterm_ignoring_child_and_grandchild",
    )
    EXPECTED_INDEPENDENT = (
        "test_missing_waitid_fails_fast_before_spawning",
        "test_grace_survives_leader_exit",
        "test_darwin_sweep_needs_positive_evidence_of_only_exited_leader",
        "test_darwin_snapshot_rejects_unknown_extra_and_wrong_members",
        "test_group_probe_error_counts_as_survival",
    )

    def run_without_waitid(self, args, *, require_waitid=False):
        test_path = str(Path(__file__).resolve())
        driver = (
            "import os, runpy, sys\n"
            "if hasattr(os, 'waitid'):\n"
            "    delattr(os, 'waitid')\n"
            f"sys.argv = [{test_path!r}, *{args!r}]\n"
            f"runpy.run_path({test_path!r}, run_name='__main__')\n"
        )
        with tempfile.TemporaryDirectory() as root:
            root_path = Path(root)
            tmp_dir = root_path / "tmp"
            tmp_dir.mkdir()
            home_dir = root_path / "home"
            home_dir.mkdir()
            env = _build_isolated_env(
                home_dir=home_dir,
                tmp_dir=tmp_dir,
                fixture_root=root_path,
                require_waitid=require_waitid,
            )
            return _run_isolated(
                [sys.executable, "-I", "-B", "-c", driver],
                env=env,
                fixture_root=root_path,
                allow_require_waitid=require_waitid,
                capture_output=True,
                text=True,
                timeout=10,
                check=False,
            )

    def test_run_without_waitid_isolates_child_tmpdir_and_home(self):
        with tempfile.TemporaryDirectory() as outer:
            caller_tmp = Path(outer) / "caller tmp é"
            caller_tmp.mkdir()
            caller_tmp_resolved = caller_tmp.resolve()
            real_run = subprocess.run
            observed = []

            def record_run(cmd, *args, **kwargs):
                env = dict(kwargs["env"])
                tmp_path = Path(env["TMPDIR"])
                home_path = Path(env["HOME"])
                self.assertTrue(tmp_path.is_dir())
                self.assertTrue(home_path.is_dir())
                self.assertNotEqual(tmp_path.resolve(), home_path.resolve())
                self.assertTrue(tmp_path.resolve().is_relative_to(caller_tmp_resolved))
                self.assertTrue(home_path.resolve().is_relative_to(caller_tmp_resolved))
                probe_code = (
                    "import json, os, tempfile\n"
                    "with tempfile.TemporaryDirectory() as created:\n"
                    "    print(json.dumps({\n"
                    "        'tempdir': tempfile.gettempdir(),\n"
                    "        'created': created,\n"
                    "        'home': os.environ.get('HOME'),\n"
                    "        'expanduser': os.path.expanduser('~'),\n"
                    "    }))\n"
                )
                probe = real_run(
                    [sys.executable, "-I", "-B", "-c", probe_code],
                    capture_output=True,
                    text=True,
                    env=env,
                    timeout=10,
                    check=True,
                )
                observed.append((env, gate.json.loads(probe.stdout)))
                return real_run(cmd, *args, **kwargs)

            caller_env = {
                **_CALLER_ENV_SENTINELS,
                "TMPDIR": str(caller_tmp),
            }
            with patch.dict(os.environ, caller_env), \
                    patch.object(tempfile, "tempdir", None), \
                    patch.object(subprocess, "run", side_effect=record_run):
                for require_waitid in (False, True):
                    with self.subTest(require_waitid=require_waitid):
                        result = self.run_without_waitid(
                            ["SubprocessContractTest.test_spawn_failure_names_check"],
                            require_waitid=require_waitid,
                        )
                        if require_waitid:
                            self.assertNotEqual(result.returncode, 0)
                        else:
                            self.assertEqual(result.returncode, 0, result.stderr)

            self.assertEqual(len(observed), 2)
            for (env, report), require_waitid in zip(observed, (False, True)):
                tmp_resolved = Path(env["TMPDIR"]).resolve()
                created_resolved = Path(report["created"]).resolve()
                self.assertEqual(env.get("PYTHONDONTWRITEBYTECODE"), "1")
                for name, sentinel in _CALLER_ENV_SENTINELS.items():
                    if name != "HOME":
                        self.assertNotIn(name, env)
                    self.assertNotIn(sentinel, env.values())
                self.assertEqual(
                    env.get(REQUIRE_WAITID_ENV),
                    "1" if require_waitid else None,
                )
                self.assertEqual(Path(report["tempdir"]).resolve(), tmp_resolved)
                self.assertTrue(created_resolved.is_relative_to(tmp_resolved))
                self.assertTrue(created_resolved.is_relative_to(caller_tmp_resolved))
                self.assertEqual(report["home"], env["HOME"])
                self.assertEqual(report["expanduser"], env["HOME"])
                self.assertFalse(Path(env["TMPDIR"]).exists())
                self.assertFalse(Path(env["HOME"]).exists())
            self.assertEqual(list(caller_tmp.iterdir()), [])

    def test_missing_waitid_skips_subprocess_tests_visibly_and_runs_independent_checks(self):
        result = self.run_without_waitid(
            [
                "AdvisorGateTest",
                "CoverageEvidenceTest",
                "ApprovalTest",
                "SubprocessContractTest",
            ]
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Ran 38 tests in ", result.stderr)
        self.assertIn(f"OK (skipped={len(self.EXPECTED_SKIPPED)})", result.stderr)
        skip_lines = [line for line in result.stderr.splitlines() if line.startswith("SKIP: ")]
        self.assertEqual(len(skip_lines), len(self.EXPECTED_SKIPPED), result.stderr)
        for name in self.EXPECTED_SKIPPED:
            matching = [line for line in skip_lines if name in line]
            self.assertEqual(len(matching), 1, f"missing SKIP line for {name}: {result.stderr}")
            self.assertIn("os.waitid", matching[0])
        for name in self.EXPECTED_INDEPENDENT:
            self.assertFalse(any(name in line for line in skip_lines), f"{name} was skipped")

    def test_require_waitid_env_turns_missing_capability_skip_into_failure(self):
        result = self.run_without_waitid(
            ["SubprocessContractTest.test_spawn_failure_names_check"],
            require_waitid=True,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(f"{REQUIRE_WAITID_ENV}=1", result.stderr)
        self.assertIn("os.waitid", result.stderr)
        self.assertNotIn("skipped=", result.stderr)


class FixtureIsolationGuardTest(unittest.TestCase):
    POSITIVE_FIXTURE = """
import subprocess
import advisor_gate as gate

def _popen_isolated(args, *, env, fixture_root, **kwargs):
    validated = _validate_isolated_env(env, fixture_root=fixture_root)
    return subprocess.Popen(args, env=validated, **kwargs)

def _run_isolated(args, *, env, fixture_root, **kwargs):
    validated = _validate_isolated_env(env, fixture_root=fixture_root)
    return subprocess.run(args, env=validated, **kwargs)

class SubprocessContractTest:
    def run_isolated_cli(self, args, **kwargs):
        with self.isolated_environ():
            return gate.run_cli(args, **kwargs)

    def run_isolated_api(self, path, **kwargs):
        with self.isolated_environ():
            return gate.api(path, **kwargs)

    def run_isolated_verify_examples(self, team_id, advisor_ids, examples):
        with self.isolated_environ():
            return gate.verify_examples(team_id, advisor_ids, examples)

    def run_isolated_main(self):
        with self.isolated_environ():
            return gate.main()

    def popen_isolated(self, args, **kwargs):
        return _popen_isolated(args, env=self.isolated_env(), fixture_root=self._fixture_root, **kwargs)

    def test_ok(self):
        self.run_isolated_cli(["echo"], label="ok")
        self.popen_isolated(["echo"])

class WaitidCapabilitySelectionTest:
    def run_without_waitid(self, args):
        env = _build_isolated_env(home_dir="h", tmp_dir="t", fixture_root="r")
        return _run_isolated(args, env=env, fixture_root="r")
"""

    def test_advisor_gate_test_has_no_unisolated_fixture_launches(self):
        test_path = Path(__file__).resolve()
        violations = _find_unisolated_fixture_launches(
            test_path.read_text(encoding="utf-8"),
            filename=str(test_path),
        )
        self.assertEqual(violations, [])

    def test_structural_guard_accepts_positive_and_rejects_direct_launches(self):
        self.assertEqual(
            _find_unisolated_fixture_launches(self.POSITIVE_FIXTURE, filename="positive.py"),
            [],
        )
        cases = (
            (
                "direct_gate_run_cli",
                "self.run_isolated_cli([\"echo\"], label=\"ok\")",
                "gate.run_cli([\"echo\"], label=\"bypass\")",
                "gate.run_cli",
            ),
            (
                "direct_gate_api",
                "self.run_isolated_cli([\"echo\"], label=\"ok\")",
                "gate.api(\"user\")",
                "gate.api",
            ),
            (
                "direct_gate_verify_examples",
                "self.run_isolated_cli([\"echo\"], label=\"ok\")",
                "gate.verify_examples(1, {2}, ())",
                "gate.verify_examples",
            ),
            (
                "direct_gate_main",
                "self.run_isolated_cli([\"echo\"], label=\"ok\")",
                "gate.main()",
                "gate.main",
            ),
            (
                "direct_gate_reconcile",
                "self.run_isolated_cli([\"echo\"], label=\"ok\")",
                "gate.reconcile(71, {51})",
                "gate.reconcile",
            ),
            (
                "direct_gate_verify_head",
                "self.run_isolated_cli([\"echo\"], label=\"ok\")",
                "gate.verify_head(196, \"head\", {51})",
                "gate.verify_head",
            ),
            (
                "direct_gate_trusted_team",
                "self.run_isolated_cli([\"echo\"], label=\"ok\")",
                "gate.trusted_team(71, {51})",
                "gate.trusted_team",
            ),
            (
                "waitid_direct_gate_reconcile",
                "return _run_isolated(args, env=env, fixture_root=\"r\")",
                "return gate.reconcile(71, {51})",
                "gate.reconcile",
            ),
            (
                "waitid_direct_gate_verify_head",
                "return _run_isolated(args, env=env, fixture_root=\"r\")",
                "return gate.verify_head(196, \"head\", {51})",
                "gate.verify_head",
            ),
            (
                "waitid_direct_gate_trusted_team",
                "return _run_isolated(args, env=env, fixture_root=\"r\")",
                "return gate.trusted_team(71, {51})",
                "gate.trusted_team",
            ),
            (
                "from_gate_import_reconcile",
                "import advisor_gate as gate",
                "import advisor_gate as gate\nfrom advisor_gate import reconcile",
                "from advisor_gate import reconcile",
            ),
            (
                "from_gate_import_verify_head",
                "import advisor_gate as gate",
                "import advisor_gate as gate\nfrom advisor_gate import verify_head",
                "from advisor_gate import verify_head",
            ),
            (
                "from_gate_import_trusted_team",
                "import advisor_gate as gate",
                "import advisor_gate as gate\nfrom advisor_gate import trusted_team",
                "from advisor_gate import trusted_team",
            ),
            (
                "direct_subprocess_popen",
                "self.popen_isolated([\"echo\"])",
                "subprocess.Popen([\"echo\"])",
                "subprocess.Popen",
            ),
            (
                "nested_subprocess_run",
                "self.popen_isolated([\"echo\"])",
                "def _inner():\n            subprocess.run([\"echo\"])\n        _inner()",
                "subprocess.run",
            ),
            (
                "waitid_direct_subprocess_run",
                "return _run_isolated(args, env=env, fixture_root=\"r\")",
                "return subprocess.run(args, env=env)",
                "subprocess.run",
            ),
            (
                "waitid_direct_os_system",
                "return _run_isolated(args, env=env, fixture_root=\"r\")",
                "return os.system(\"echo\")",
                "os.system",
            ),
            (
                "aliased_subprocess_import",
                "import subprocess",
                "import subprocess as sp",
                "sp.Popen",
            ),
            (
                "from_subprocess_import_popen",
                "import subprocess",
                "import subprocess\nfrom subprocess import Popen",
                "from subprocess import Popen",
            ),
            (
                "run_isolated_missing_validate",
                "validated = _validate_isolated_env(env, fixture_root=fixture_root)\n    return subprocess.run(args, env=validated, **kwargs)",
                "return subprocess.run(args, env=env, **kwargs)",
                "_validate_isolated_env",
            ),
            (
                "run_isolated_missing_env_kwarg",
                "return subprocess.run(args, env=validated, **kwargs)",
                "return subprocess.run(args, **kwargs)",
                "explicit `env=`",
            ),
            (
                "helper_outside_isolated_environ",
                "        with self.isolated_environ():\n            return gate.run_cli(args, **kwargs)",
                "        return gate.run_cli(args, **kwargs)",
                "bypasses isolated_environ",
            ),
            (
                "popen_isolated_direct_popen",
                "return _popen_isolated(args, env=self.isolated_env(), fixture_root=self._fixture_root, **kwargs)",
                "return subprocess.Popen(args, **kwargs)",
                "must delegate to `_popen_isolated`",
            ),
        )
        for name, target, replacement, expected in cases:
            with self.subTest(case=name):
                mutated = self.POSITIVE_FIXTURE.replace(target, replacement, 1)
                if name == "aliased_subprocess_import":
                    mutated = mutated.replace(
                        "self.popen_isolated([\"echo\"])",
                        "sp.Popen([\"echo\"])",
                        1,
                    )
                self.assertNotEqual(mutated, self.POSITIVE_FIXTURE)
                violations = _find_unisolated_fixture_launches(mutated, filename=f"{name}.py")
                self.assertTrue(violations, f"expected violation for {name}")
                self.assertTrue(
                    any(expected in item for item in violations),
                    f"expected {expected!r} in {violations}",
                )

    def test_isolated_env_boundary_rejects_authority_config_and_missing_dirs(self):
        with tempfile.TemporaryDirectory() as outer:
            root = Path(outer) / "fixture"
            outside = Path(outer) / "outside"
            home_dir = root / "home"
            tmp_dir = root / "tmp"
            bin_dir = root / "bin"
            for directory in (home_dir, tmp_dir, bin_dir, outside):
                directory.mkdir(parents=True)

            env = _build_isolated_env(
                home_dir=home_dir,
                tmp_dir=tmp_dir,
                fixture_root=root,
                bin_dir=bin_dir,
            )
            self.assertEqual(
                set(env),
                {"HOME", "TMPDIR", "PATH", "PYTHONDONTWRITEBYTECODE"},
            )
            for name, sentinel in _CALLER_ENV_SENTINELS.items():
                if name != "HOME":
                    self.assertNotIn(name, env)
                self.assertNotIn(sentinel, env.values())

            waitid_env = _build_isolated_env(
                home_dir=home_dir,
                tmp_dir=tmp_dir,
                fixture_root=root,
                require_waitid=True,
            )
            self.assertEqual(
                set(waitid_env),
                {"HOME", "TMPDIR", "PYTHONDONTWRITEBYTECODE", REQUIRE_WAITID_ENV},
            )
            self.assertNotIn("PATH", waitid_env)

            for key, sentinel in _CALLER_ENV_SENTINELS.items():
                if key == "HOME":
                    continue
                with self.subTest(disallowed=key):
                    bad = {**env, key: sentinel}
                    with self.assertRaisesRegex(AssertionError, key):
                        _validate_isolated_env(bad, fixture_root=root, require_path=True)

            for missing_key in ("HOME", "TMPDIR", "PYTHONDONTWRITEBYTECODE", "PATH"):
                with self.subTest(missing=missing_key):
                    bad = dict(env)
                    del bad[missing_key]
                    with self.assertRaisesRegex(AssertionError, missing_key):
                        _validate_isolated_env(bad, fixture_root=root, require_path=True)

            for name, bad, pattern in (
                (
                    "home_sentinel",
                    {**env, "HOME": _CALLER_ENV_SENTINELS["HOME"]},
                    "HOME",
                ),
                (
                    "home_outside_root",
                    {**env, "HOME": str(outside)},
                    "HOME.*escapes",
                ),
                (
                    "tmpdir_outside_root",
                    {**env, "TMPDIR": str(outside)},
                    "TMPDIR.*escapes",
                ),
                (
                    "home_relative",
                    {**env, "HOME": "relative/home"},
                    "HOME.*absolute",
                ),
                (
                    "home_equals_tmpdir",
                    {**env, "HOME": str(tmp_dir)},
                    "distinct",
                ),
                (
                    "bytecode_enabled",
                    {**env, "PYTHONDONTWRITEBYTECODE": "0"},
                    "PYTHONDONTWRITEBYTECODE",
                ),
                (
                    "require_waitid_disallowed",
                    {**env, REQUIRE_WAITID_ENV: "1"},
                    REQUIRE_WAITID_ENV,
                ),
                (
                    "require_waitid_wrong_value",
                    {**waitid_env, REQUIRE_WAITID_ENV: "yes"},
                    REQUIRE_WAITID_ENV,
                ),
            ):
                with self.subTest(case=name):
                    allow_waitid = name == "require_waitid_wrong_value"
                    with self.assertRaisesRegex(AssertionError, pattern):
                        _validate_isolated_env(
                            bad,
                            fixture_root=root,
                            require_path=not allow_waitid,
                            allow_require_waitid=allow_waitid,
                        )

    def test_popen_isolated_isolates_real_child_from_caller_sentinels(self):
        fixture = SubprocessContractTest()
        fixture.setUp()
        self.addCleanup(fixture.doCleanups)
        report_file = fixture.tmp / "popen-env.json"
        cmd = fixture.make_script(
            "env-probe",
            f"""
import json, os
with open({str(report_file)!r}, "w", encoding="utf-8") as fh:
    json.dump(dict(os.environ), fh)
""",
        )
        with patch.dict(os.environ, fixture.caller_env_sentinels()):
            proc = fixture.popen_isolated(
                [str(cmd)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            try:
                _, stderr = proc.communicate(timeout=5)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=2)
        self.assertEqual(proc.returncode, 0, stderr.decode("utf-8", errors="replace"))
        fixture.assert_isolated_env_report(report_file)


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
