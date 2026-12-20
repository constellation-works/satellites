# Advisor review at the merge boundary

Security work needs independent review before landing. Keep pending changes
in draft, including any PR already in an automatic delivery pipeline. Check
the revision and the fixes for every blocker. Record the advisor, repository,
PR number, full commit ID, verdict and supporting evidence on the task. Keep
private findings out of public reviews.

## Policy

The proposed GitHub branch ruleset covers every path on `agent-main` and
`main`. An advisor must review even a routine PR for security impact. This
covers unlabelled changes, including changes to the gate itself, without
trusting a list of sensitive directories. A shared author or automation
account cannot represent an independent advisor.

The ruleset requires a pull request and an approving review from the
`security-advisors` team. It dismisses stale reviews on reviewable pushes,
requires approval from someone other than the last pusher and requires review
threads to be resolved. It lists no bypass actors. It adds a separate rule
alongside existing CI. GitHub applies its rules to manual and automated
merges. See [GitHub's ruleset semantics](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/available-rules-for-rulesets).

## Installation and verification

The script in this repository does not activate protection merely by merging.
An administrator must verify the following prerequisites.

1. Use dedicated GitHub identities controlled only by independent advisors.
   Give their organization team `security-advisors` **Write** access to this
   repository. Exclude shared automation, repository administrators and
   implementation accounts. Restrict who can change the roster and rules.
2. Confirm the numeric team ID and every advisor's numeric user ID through
   a trusted channel. Use a trusted, independently reviewed checkout of the
   installer. Use an administrator login with permission to read team members
   and manage repository rules. Never run privileged commands from a PR job.
3. Review the all-path scope and coordinate the change with pending PR owners.
   Run the following once, repeating `--advisor-id` for each additional member.

```sh
python3 -I -B scripts/advisor_gate.py --team-id "$TEAM_ID" --advisor-id "$ADVISOR_ID" --install
```

The installer creates a missing ruleset only. It re-reads the rule and checks
its effective presence on both branches. A failed verification after creation
leaves the new rule in place. Investigate any discrepancy before proceeding.
Re-run without `--install` after any rule or membership changes. Verify in the
GitHub merge box that an unlabelled PR with passing CI still needs the team,
and that a subsequent content change invalidates approval. Never test with
a bypass or a production merge.

## Final revision

GitHub's stale-review setting concerns reviewable changes. Independently
check the exact SHA, including after a rebase or an empty commit. Before
landing, run the read-only check with the same trusted IDs and the expected
revision from the task.

```sh
python3 -I -B scripts/advisor_gate.py --team-id "$TEAM_ID" --advisor-id "$ADVISOR_ID" \
  --pr "$PR_NUMBER" --head "$EXPECTED_SHA"
```

Keep the PR held if a check fails or the task evidence differs. Require the
usual CI checks, merge authority and a merge operation pinned to that same
SHA. The local audit cannot prevent a remote write while the ruleset is
missing. Protect administrative access separately because an administrator
can edit rules and a team owner can change membership.
