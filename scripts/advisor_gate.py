"""Install or audit the separate Satellites branch ruleset from a trusted checkout."""

import argparse
import json
import re
import subprocess
import sys

ORG = "constellation-works"
REPO = f"repos/{ORG}/satellites"
RULESETS = f"{REPO}/rulesets"
NAME = "Independent security advisor review"
BRANCHES = ("agent-main", "main")
TEAM = "security-advisors"


class GateError(Exception):
    """Incomplete evidence or a policy mismatch."""


def api(path, *, create=None, pages=False):
    # Never load a token into Python, or evaluate a branch, actor or PR as shell text.
    args = ["gh", "api", "--hostname", "github.com", path]
    if pages:
        args.extend(["--paginate", "--slurp"])
    if create is not None:
        args.extend(["--method", "POST", "--input", "-"])
    data = subprocess.check_output(
        args, input=json.dumps(create).encode() if create is not None else b"", timeout=60
    )
    result = json.loads(data)
    if pages:
        if not result or not all(isinstance(page, list) for page in result):
            raise GateError("Invalid paginated response")
        return [row for page in result for row in page]
    return result


def trusted_team(team_id, advisor_ids):
    """Pin the team and its entire effective roster to the operator's independent IDs."""
    teams = [t for t in api(f"{REPO}/teams", pages=True) if t["slug"] == TEAM]
    if len(teams) != 1 or teams[0]["id"] != team_id or teams[0]["permission"] != "push":
        raise GateError(f"Expected write permission for team {ORG}/{TEAM} with ID {team_id}")
    members = api(f"orgs/{ORG}/teams/{TEAM}/members", pages=True)
    if not advisor_ids or {m["id"] for m in members} != advisor_ids:
        raise GateError("Advisor team does not match the approved roster")
    admins = api(f"{REPO}/collaborators?permission=admin", pages=True)
    if api("user")["id"] in advisor_ids or any(m["id"] in advisor_ids for m in admins):
        raise GateError("Installer and repository admins cannot be advisor identities")


def policy(team_id):
    # Include root files, nested paths and dotfiles. No task, label or PR metadata input.
    params = {
        "required_approving_review_count": 1,
        "dismiss_stale_reviews_on_push": True,
        "require_last_push_approval": True,
        "require_code_owner_review": False,
        "required_review_thread_resolution": True,
        "required_reviewers": [{
            "reviewer": {"type": "Team", "id": team_id},
            "minimum_approvals": 1,
            "file_patterns": [
                "*", "**/*", ".*", "**/.*",
                ".*/**/*", "**/.*/**/*", ".*/**/.*", "**/.*/**/.*",
            ],
        }],
    }
    return {
        "name": NAME, "target": "branch", "enforcement": "active",
        "bypass_actors": [],
        "conditions": {"ref_name": {
            "include": [f"refs/heads/{b}" for b in BRANCHES], "exclude": []
        }},
        "rules": [{"type": "pull_request", "parameters": params},
                  {"type": "deletion"}, {"type": "non_fast_forward"}],
    }


def verify(actual, expected):
    """Check server readback. GitHub can add metadata or reorder arrays."""
    for key in ("name", "target", "enforcement", "bypass_actors"):
        if actual.get(key) != expected[key]:
            raise GateError(f"Unexpected or missing {key}")
    refs = actual["conditions"]["ref_name"]
    if refs["exclude"] or set(refs["include"]) != set(expected["conditions"]["ref_name"]["include"]):
        raise GateError("Protected branches differ")
    rules = {r["type"]: r for r in actual["rules"]}
    if not {"pull_request", "deletion", "non_fast_forward"} <= rules.keys():
        raise GateError("Missing protection")
    got = rules["pull_request"]["parameters"]
    want = expected["rules"][0]["parameters"]
    for key in want.keys() - {"required_reviewers"}:
        if got.get(key) != want[key]:
            raise GateError(f"Unexpected review rule {key}")
    reviewers = got["required_reviewers"]
    target = want["required_reviewers"][0]
    if (len(reviewers) != 1
            or reviewers[0]["reviewer"]["type"] != "Team"
            or reviewers[0]["reviewer"]["id"] != target["reviewer"]["id"]
            or reviewers[0]["minimum_approvals"] != 1
            or set(reviewers[0]["file_patterns"]) != set(target["file_patterns"])):
        raise GateError("Advisor identity, coverage or approval count differs")


def _example_pr_identity(pr, target_repo, team_id):
    """Validate an example PR snapshot and return its immutable target and revision fields."""
    head = pr["head"]["sha"]
    base = pr["base"]
    base_ref = base["ref"]
    base_sha = base["sha"]
    repo_name = base["repo"]["full_name"]
    if (pr["state"] != "open" or pr["draft"] is not False or pr["labels"] != []
            or type(pr["changed_files"]) is not int or pr["changed_files"] != 1
            or base_ref != "agent-main"
            or not isinstance(repo_name, str) or repo_name.lower() != target_repo
            or not isinstance(base_sha, str) or not re.fullmatch(r"[0-9a-f]{40}", base_sha)
            or not isinstance(head, str) or not re.fullmatch(r"[0-9a-f]{40}", head)):
        raise GateError("Expected one modified file in an open unlabelled example")
    if team_id not in {t["id"] for t in pr["requested_teams"]}:
        raise GateError("Advisor team was not requested on the example")
    return (base_ref, base_sha, repo_name.lower(), head, pr["user"]["id"])


def verify_examples(team_id, advisor_ids, examples):
    """Read two isolated GitHub PRs before creating the production rule."""
    if len(examples) != 2:
        raise GateError("Installation requires both GitHub coverage examples")
    for index, url in enumerate(examples):
        match = re.fullmatch(
            rf"https://github.com/{ORG}/([A-Za-z0-9][A-Za-z0-9_.-]*)/pull/([1-9][0-9]*)", url
        )
        if not match or match[1].lower() == "satellites":
            raise GateError("Use an isolated repository in the same organization")
        repo = f"repos/{ORG}/{match[1]}"
        target_repo = f"{ORG}/{match[1]}".lower()
        path = f"{repo}/pulls/{match[2]}"
        expected = _example_pr_identity(api(path), target_repo, team_id)
        base_ref, _, _, head, author = expected
        files = api(f"{path}/files", pages=True)
        if len(files) != 1 or files[0]["status"] != "modified":
            raise GateError("Expected one modified file in an open unlabelled example")
        filename = files[0]["filename"]
        if index == 0 and filename != ".github/workflows/ci.yml":
            raise GateError("First example must change only .github/workflows/ci.yml")
        if index == 1 and not re.fullmatch(r"[^./][^/]*/(?:[^./][^/]*/)*[.][^/]+/.+", filename):
            raise GateError("Second example must change only a file under a nested dot directory")
        active = api(f"{repo}/rules/branches/{base_ref}", pages=True)
        rules = [r for r in active if r["type"] == "pull_request"]
        if len(rules) != 1:
            raise GateError("Expected a single isolated pull request rule")
        verify(api(f"{repo}/rulesets/{rules[0]['ruleset_id']}"), policy(team_id))
        reviews = api(f"{path}/reviews", pages=True)
        writers = {u["id"] for u in api(f"{repo}/collaborators", pages=True)
                   if u["permissions"]["push"] and not u["permissions"]["admin"]}
        eligible = writers - advisor_ids - {author}
        latest = {}
        for review in reviews:
            actor = review["user"]["id"]
            if actor not in eligible:
                continue
            state = review["state"]
            if state in ("APPROVED", "CHANGES_REQUESTED", "DISMISSED"):
                latest[actor] = review
            elif state not in ("COMMENTED", "PENDING"):
                raise GateError("Unknown ordinary review state on the example")
        if any(r["state"] == "CHANGES_REQUESTED" for r in latest.values()):
            raise GateError("Unresolved ordinary review objection on the example")
        if not any(r["state"] == "APPROVED" and r["commit_id"] == head
                   for r in latest.values()):
            raise GateError("Need a current ordinary approval on the example head first")
        decision = json.loads(subprocess.check_output(
            [
                "gh", "pr", "view", url, "--json",
                "state,isDraft,labels,changedFiles,baseRefName,headRefOid,reviewDecision",
            ],
            timeout=60,
        ))
        if (not isinstance(decision, dict)
                or decision["state"] != "OPEN"
                or decision["isDraft"] is not False
                or decision["labels"] != []
                or type(decision["changedFiles"]) is not int or decision["changedFiles"] != 1
                or decision["baseRefName"] != base_ref
                or decision["headRefOid"] != head
                or decision["reviewDecision"] != "REVIEW_REQUIRED"):
            raise GateError("The same example must still require review after ordinary approval")
        if _example_pr_identity(api(path), target_repo, team_id) != expected:
            raise GateError("Example PR target or revision changed during verification")


def reconcile(team_id, advisor_ids, install=False, examples=()):
    trusted_team(team_id, advisor_ids)
    expected = policy(team_id)
    matches = [r for r in api(RULESETS, pages=True) if r["name"] == NAME]
    if not matches and install:
        verify_examples(team_id, advisor_ids, examples)
        # Creation only. Never overwrite another protection or disable a rule on failure.
        matches = [api(RULESETS, create=expected)]
    if len(matches) != 1:
        raise GateError("Expected exactly one independent advisor ruleset")
    rule_id = matches[0]["id"]
    verify(api(f"{RULESETS}/{rule_id}"), expected)
    for branch in BRANCHES:
        active = api(f"{REPO}/rules/branches/{branch}", pages=True)
        if not any(r["type"] == "pull_request" and r["ruleset_id"] == rule_id for r in active):
            raise GateError(f"Review rule not effective on {branch}")
    return rule_id


def verify_head(number, head, advisor_ids):
    """A review of an earlier commit never supplies delivery evidence."""
    path = f"{REPO}/pulls/{number}"
    reviews = api(f"{path}/reviews", pages=True)
    pr = api(path)
    if (pr["state"] != "open" or pr["head"]["sha"] != head
            or pr["base"]["ref"] not in BRANCHES or pr["base"]["repo"]["full_name"] != f"{ORG}/satellites"):
        raise GateError("Candidate or target changed")
    latest = {}
    for review in reviews:
        actor = review["user"]["id"]
        if actor not in advisor_ids or actor == pr["user"]["id"]:
            continue
        if review["state"] in ("APPROVED", "CHANGES_REQUESTED", "DISMISSED"):
            latest[actor] = review
    if any(r["state"] == "CHANGES_REQUESTED" for r in latest.values()):
        raise GateError("Unresolved advisor objection")
    if not any(r["state"] == "APPROVED" and r["commit_id"] == head for r in latest.values()):
        raise GateError("No independent advisor approval for this head")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--team-id", type=int, required=True)
    parser.add_argument("--advisor-id", type=int, action="append", required=True)
    parser.add_argument("--install", action="store_true", help="Create only if absent")
    parser.add_argument("--examples", nargs=2, metavar=("CI_PR_URL", "NESTED_PR_URL"),
                        help="Required for installation after checking both GitHub merge boxes")
    parser.add_argument("--pr", type=int, help="Also verify the exact PR revision")
    parser.add_argument("--head", help="Expected full PR head SHA")
    args = parser.parse_args()
    if args.install != bool(args.examples):
        parser.error("Use --install and --examples together")
    if (args.pr is None) != (args.head is None) or (args.install and args.pr is not None):
        parser.error("Use --pr and --head together in read-only mode")
    try:
        advisors = set(args.advisor_id)
        rule_id = reconcile(args.team_id, advisors, args.install, args.examples)
        if args.pr is not None:
            verify_head(args.pr, args.head, advisors)
    except (GateError, KeyError, TypeError, ValueError, OSError, subprocess.SubprocessError) as exc:
        sys.exit(f"Advisor gate unverified. Keep delivery held. {exc}")
    print(f"Verified advisor ruleset {rule_id} for {', '.join(BRANCHES)}")


if __name__ == "__main__":
    main()
