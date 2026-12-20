"""Offline contract tests. No GitHub credentials or access required."""

import sys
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
        for _ in range(2):
            self.assertEqual(gate.reconcile(71, {51}, install=True), 9)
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
            "file_patterns": ["*", "**/*", ".*", "**/.*"],
        }])
        self.assertTrue(self.params["dismiss_stale_reviews_on_push"])
        self.assertTrue(self.params["require_last_push_approval"])
        self.assertEqual(self.params["required_approving_review_count"], 1)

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
