"""Offline contract tests. No GitHub credentials or access required."""

import glob
import sys
import tempfile
import unittest
from copy import deepcopy
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import advisor_gate as gate  # noqa: E402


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
            return [{"id": i} for i in self.members]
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
        self.listing = []
        for team, members, approved in [
            (72, {51}, {51}), (71, set(), set()), (71, {51, 99}, {51}),
            (71, {1}, {1}), (71, {2}, {2}),
        ]:
            self.members = members
            with self.subTest(team=team, members=members), self.assertRaises(gate.GateError):
                gate.reconcile(team, approved, install=True)
        self.assertFalse(self.created)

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
            matches = {str(Path(f).relative_to(tmp)) for pattern in patterns
                       for f in glob.glob(f"{tmp}/{pattern}", recursive=True)}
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

    def gh_view(self, cmd, timeout=60):
        fields = set(cmd[cmd.index("--json") + 1].split(","))
        return gate.json.dumps({key: value for key, value in self.result.items() if key in fields})

    def check(self):
        self.pr_reads = {}
        with patch.object(gate, "api", self.request), patch.object(
                gate.subprocess, "check_output", side_effect=self.gh_view):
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


if __name__ == "__main__":
    unittest.main()
