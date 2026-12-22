"""Install or audit the separate Satellites branch ruleset from a trusted checkout."""

import argparse
import errno
import json
import os
import re
import selectors
import signal
import subprocess
import sys
import threading
import time

ORG = "constellation-works"
REPO = f"repos/{ORG}/satellites"
RULESETS = f"{REPO}/rulesets"
NAME = "Independent security advisor review"
BRANCHES = ("agent-main", "main")
TEAM = "security-advisors"
CLI_TIMEOUT_SECONDS = 60
CLI_GRACE_SECONDS = 5
CLI_REAP_WAIT_SECONDS = 2
CLI_DRAIN_WAIT_SECONDS = 2
WAITID_ATTRS = ("waitid", "P_PID", "WEXITED", "WNOHANG", "WNOWAIT")
MAX_STDOUT_BYTES = 16 * 1024 * 1024
MAX_STDERR_BYTES = 64 * 1024
MAX_ERROR_DETAIL_BYTES = 1024
READ_CHUNK_BYTES = 64 * 1024
WRITE_CHUNK_BYTES = 64 * 1024
POLL_MIN_SECONDS = 0.001
POLL_MAX_SECONDS = 0.02
SELECT_POLL_SECONDS = 0.05


class GateError(Exception):
    """Incomplete evidence or a policy mismatch."""


class _IncompleteCapture(Exception):
    """A pipe did not reach EOF, so no captured prefix can be trusted."""


def _missing_waitid_attrs():
    return [name for name in WAITID_ATTRS if not hasattr(os, name)]


def _require_waitid(label):
    missing = _missing_waitid_attrs()
    if missing:
        names = ", ".join(f"os.{name}" for name in missing)
        raise GateError(
            f"{label} requires {names} (Python 3.13+ on macOS) for subprocess supervision"
        )


def _only_exited_leader(pgid):
    """Match cw-supervise's Darwin check while the exited leader pins its PID."""
    import ctypes

    try:
        list_group = ctypes.CDLL("/usr/lib/libproc.dylib").proc_listpgrppids
        list_group.argtypes = (ctypes.c_int, ctypes.c_void_p, ctypes.c_int)
        list_group.restype = ctypes.c_int
        # Two slots distinguish the known zombie from any additional member.
        members = (ctypes.c_int * 2)()
        count = list_group(pgid, members, ctypes.sizeof(members))
    except (AttributeError, OSError):
        return False
    return count == 1 and members[0] == pgid


class _ProcessGroup:
    """Supervise a spawned child that leads its own process group (STD-03 §R11–R14)."""

    def __init__(self, proc):
        self.proc = proc
        self.pgid = proc.pid
        self.leader_had_exited = False
        self.reaped_elsewhere = False
        self.reaped = False

    def leader_exited(self):
        if self.reaped or self.reaped_elsewhere or self.leader_had_exited:
            return True
        if _missing_waitid_attrs():
            return False
        try:
            info = os.waitid(
                os.P_PID, self.proc.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT
            )
        except ChildProcessError:
            self.reaped_elsewhere = True
            self.leader_had_exited = True
            return True
        except InterruptedError:
            return False
        except OSError:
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
        err = self.signal_group(0)
        # ESRCH means no member remains; any other error counts as survival (STD-03 §R12).
        return err != errno.ESRCH

    def polite_stop(self):
        self.signal_group(signal.SIGTERM)
        self.signal_group(signal.SIGCONT)

    def wait_for_leader(self, deadline):
        poll = POLL_MIN_SECONDS
        while not self.leader_exited():
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return False
            time.sleep(min(poll, remaining))
            poll = min(poll * 2, POLL_MAX_SECONDS)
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
            # Darwin may refuse SIGKILL even for a group containing just a zombie.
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


def _format_stderr(data):
    if not data:
        return ""
    truncated = len(data) > MAX_ERROR_DETAIL_BYTES
    excerpt = data[:MAX_ERROR_DETAIL_BYTES].decode("utf-8", errors="replace").strip()
    if not excerpt:
        return ""
    if truncated:
        return f": {excerpt}... [truncated]"
    return f": {excerpt}"


def _close_stream(sel, stream):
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


def _close_quietly(stream):
    if stream is None:
        return
    try:
        stream.close()
    except OSError:
        pass


def _drain_stream(sel, stream, buf, limit, discard_overflow=False):
    """Read one non-blocking chunk. Returns (eof, overflowed)."""
    read_size = READ_CHUNK_BYTES if discard_overflow else min(READ_CHUNK_BYTES, limit - len(buf) + 1)
    try:
        chunk = os.read(stream.fileno(), read_size)
    except BlockingIOError:
        return (False, False)
    except OSError as exc:
        name = sel.get_key(stream).data
        _close_stream(sel, stream)
        raise _IncompleteCapture(f"{name} read failed: {exc}") from exc
    if not chunk:
        _close_stream(sel, stream)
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


def _wait_grace(group, grace, drain=None):
    """Give the entire group a bounded grace period, even after leader exit."""
    deadline = time.monotonic() + grace
    while group.group_alive():
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        delay = min(SELECT_POLL_SECONDS, remaining)
        if drain is None:
            time.sleep(delay)
        else:
            drain(delay)


def _drain_after_reap(sel, streams, stdout_buf, stderr_buf, max_stdout, max_stderr, drain_wait):
    """Drain remaining pipe data after sweep/reap up to drain_wait. Returns overflow stream."""
    deadline = time.monotonic() + drain_wait
    while streams["stdout"] is not None or streams["stderr"] is not None:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not sel.get_map():
            pending = ", ".join(name for name in ("stdout", "stderr") if streams[name] is not None)
            raise _IncompleteCapture(f"missing EOF on {pending} after final drain")
        for key, _ in sel.select(timeout=min(SELECT_POLL_SECONDS, remaining)):
            name = key.data
            if name == "stdout":
                eof, overflowed = _drain_stream(sel, streams["stdout"], stdout_buf, max_stdout)
                if eof:
                    streams["stdout"] = None
                elif overflowed:
                    return "stdout"
            elif name == "stderr":
                eof, overflowed = _drain_stream(sel, streams["stderr"], stderr_buf, max_stderr)
                if eof:
                    streams["stderr"] = None
                elif overflowed:
                    return "stderr"
    return None


def run_cli(
    args,
    *,
    label,
    input_bytes=None,
    timeout=None,
    grace=None,
    reap_wait=None,
    drain_wait=None,
    max_stdout_bytes=None,
    max_stderr_bytes=None,
):
    """Run a CLI command in its own process group with bounded output capture."""
    if timeout is None:
        timeout = CLI_TIMEOUT_SECONDS
    if grace is None:
        grace = CLI_GRACE_SECONDS
    if reap_wait is None:
        reap_wait = CLI_REAP_WAIT_SECONDS
    if drain_wait is None:
        drain_wait = CLI_DRAIN_WAIT_SECONDS
    if max_stdout_bytes is None:
        max_stdout_bytes = MAX_STDOUT_BYTES
    if max_stderr_bytes is None:
        max_stderr_bytes = MAX_STDERR_BYTES
    if max_stdout_bytes < 0 or max_stderr_bytes < 0:
        raise GateError(f"{label} configured with a negative output limit")
    _require_waitid(label)

    interrupted = {"signal": None}
    prev_sigterm = None
    installed_sigterm = False
    if threading.current_thread() is threading.main_thread():
        prev_sigterm = signal.getsignal(signal.SIGTERM)
        if prev_sigterm == signal.SIG_DFL:
            def _handle_sigterm(signum, _frame):
                interrupted["signal"] = signum

            signal.signal(signal.SIGTERM, _handle_sigterm)
            installed_sigterm = True

    proc = None
    group = None
    sel = selectors.DefaultSelector()
    stdout_buf = bytearray()
    stderr_buf = bytearray()
    streams = {"stdin": None, "stdout": None, "stderr": None}
    reap_done = False
    try:
        if interrupted["signal"] is not None:
            raise GateError(f"{label} interrupted by signal {interrupted['signal']}")
        try:
            proc = subprocess.Popen(
                args,
                stdin=subprocess.PIPE if input_bytes is not None else subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                start_new_session=True,
                close_fds=True,
            )
        except OSError as exc:
            raise GateError(f"{label} failed to start: {exc}") from exc

        group = _ProcessGroup(proc)
        streams["stdout"] = proc.stdout
        streams["stderr"] = proc.stderr
        os.set_blocking(proc.stdout.fileno(), False)
        os.set_blocking(proc.stderr.fileno(), False)
        sel.register(proc.stdout, selectors.EVENT_READ, "stdout")
        sel.register(proc.stderr, selectors.EVENT_READ, "stderr")

        stdin_view = memoryview(input_bytes) if input_bytes else memoryview(b"")
        stdin_offset = 0
        if input_bytes is not None:
            if not input_bytes:
                _close_quietly(proc.stdin)
            else:
                streams["stdin"] = proc.stdin
                os.set_blocking(proc.stdin.fileno(), False)
                sel.register(proc.stdin, selectors.EVENT_WRITE, "stdin")

        deadline = time.monotonic() + timeout
        stop_reason = None
        overflow_stream = None
        while True:
            if interrupted["signal"] is not None:
                stop_reason = "interrupted"
                break
            if group.leader_exited():
                stop_reason = "exited"
                break
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                stop_reason = "timeout"
                break
            if sel.get_map():
                events = sel.select(timeout=min(SELECT_POLL_SECONDS, remaining))
            else:
                time.sleep(min(SELECT_POLL_SECONDS, remaining))
                events = ()
            for key, _ in events:
                name = key.data
                if name == "stdin":
                    stream = streams["stdin"]
                    try:
                        written = os.write(
                            stream.fileno(),
                            stdin_view[stdin_offset:stdin_offset + WRITE_CHUNK_BYTES],
                        )
                    except BlockingIOError:
                        continue
                    except OSError:
                        _close_stream(sel, stream)
                        streams["stdin"] = None
                        continue
                    stdin_offset += written
                    if stdin_offset >= len(stdin_view):
                        _close_stream(sel, stream)
                        streams["stdin"] = None
                elif name == "stdout":
                    eof, overflowed = _drain_stream(
                        sel, streams["stdout"], stdout_buf, max_stdout_bytes
                    )
                    if eof:
                        streams["stdout"] = None
                    elif overflowed:
                        stop_reason = "output_limit"
                        overflow_stream = "stdout"
                        break
                elif name == "stderr":
                    eof, overflowed = _drain_stream(
                        sel, streams["stderr"], stderr_buf, max_stderr_bytes
                    )
                    if eof:
                        streams["stderr"] = None
                    elif overflowed:
                        stop_reason = "output_limit"
                        overflow_stream = "stderr"
                        break
            if stop_reason is not None:
                break

        if streams["stdin"] is not None:
            _close_stream(sel, streams["stdin"])
            streams["stdin"] = None

        if stop_reason in ("timeout", "interrupted"):
            group.polite_stop()

            def drain_during_grace(delay):
                if not sel.get_map():
                    time.sleep(delay)
                    return
                for key, _ in sel.select(timeout=delay):
                    name = key.data
                    buf, limit = (
                        (stdout_buf, max_stdout_bytes) if name == "stdout"
                        else (stderr_buf, max_stderr_bytes)
                    )
                    eof, _ = _drain_stream(sel, streams[name], buf, limit, discard_overflow=True)
                    if eof:
                        streams[name] = None

            _wait_grace(group, grace, drain_during_grace)

        returncode, swept = group.reap(reap_wait)
        reap_done = True
        if stop_reason == "exited":
            drain_overflow = _drain_after_reap(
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

        if interrupted["signal"] is not None:
            raise GateError(f"{label} interrupted by signal {interrupted['signal']}")
        if stop_reason == "timeout":
            detail = _format_stderr(stderr_buf)
            raise GateError(f"{label} timed out after {timeout}s{detail}")
        if stop_reason == "output_limit":
            limit = max_stdout_bytes if overflow_stream == "stdout" else max_stderr_bytes
            raise GateError(
                f"{label} exceeded {overflow_stream} output limit of {limit} bytes"
            )
        if returncode is None:
            detail = _format_stderr(stderr_buf)
            raise GateError(f"{label} did not exit cleanly (exit status unavailable){detail}")
        if returncode < 0:
            detail = _format_stderr(stderr_buf)
            raise GateError(f"{label} was terminated by signal {-returncode}{detail}")
        if returncode != 0:
            detail = _format_stderr(stderr_buf)
            raise GateError(f"{label} failed with exit code {returncode}{detail}")
        if not swept:
            raise GateError(
                f"{label} exited cleanly, but its process group could not be confirmed swept"
            )
        return bytes(stdout_buf)
    except BaseException as exc:
        if group is not None and not reap_done and not group.reaped:
            group.polite_stop()
            # The selector or a pipe may itself have caused this exception.
            try:
                _wait_grace(group, grace)
            finally:
                group.reap(reap_wait)
        if isinstance(exc, _IncompleteCapture):
            raise GateError(f"{label} incomplete output capture: {exc}") from exc
        raise
    finally:
        for name in ("stdin", "stdout", "stderr"):
            if streams[name] is not None:
                _close_stream(sel, streams[name])
                streams[name] = None
        if proc is not None:
            for stream in (proc.stdin, proc.stdout, proc.stderr):
                _close_quietly(stream)
        sel.close()
        if installed_sigterm:
            signal.signal(signal.SIGTERM, prev_sigterm)


def api(path, *, create=None, pages=False):
    # Never load a token into Python, or evaluate a branch, actor or PR as shell text.
    args = ["gh", "api", "--hostname", "github.com", path]
    if pages:
        args.extend(["--paginate", "--slurp"])
    if create is not None:
        args.extend(["--method", "POST", "--input", "-"])
    label = f"gh api POST {path}" if create is not None else f"gh api {path}"
    data = run_cli(
        args,
        label=label,
        input_bytes=json.dumps(create).encode() if create is not None else None,
    )
    result = json.loads(data)
    if pages:
        if not result or not all(isinstance(page, list) for page in result):
            raise GateError("Invalid paginated response")
        return [row for page in result for row in page]
    return result


def trusted_team(team_id, advisor_ids):
    """Pin the team and its entire effective roster to the operator's independent IDs."""
    teams = [team for team in api(f"{REPO}/teams", pages=True) if team["slug"] == TEAM]
    if len(teams) != 1 or teams[0]["id"] != team_id or teams[0]["permission"] != "push":
        raise GateError(f"Expected write permission for team {ORG}/{TEAM} with ID {team_id}")
    members = api(f"orgs/{ORG}/teams/{TEAM}/members", pages=True)
    if not advisor_ids or {member["id"] for member in members} != advisor_ids:
        raise GateError("Advisor team does not match the approved roster")
    admins = api(f"{REPO}/collaborators?permission=admin", pages=True)
    if api("user")["id"] in advisor_ids or any(
            admin["id"] in advisor_ids for admin in admins):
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
            "include": [f"refs/heads/{branch}" for branch in BRANCHES], "exclude": []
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
    rules = {rule["type"]: rule for rule in actual["rules"]}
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
    if team_id not in {requested_team["id"] for requested_team in pr["requested_teams"]}:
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
        rules = [branch_rule for branch_rule in active if branch_rule["type"] == "pull_request"]
        if len(rules) != 1:
            raise GateError("Expected a single isolated pull request rule")
        verify(api(f"{repo}/rulesets/{rules[0]['ruleset_id']}"), policy(team_id))
        reviews = api(f"{path}/reviews", pages=True)
        writers = {collaborator["id"] for collaborator in api(f"{repo}/collaborators", pages=True)
                   if collaborator["permissions"]["push"]
                   and not collaborator["permissions"]["admin"]}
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
        if any(latest_review["state"] == "CHANGES_REQUESTED" for latest_review in latest.values()):
            raise GateError("Unresolved ordinary review objection on the example")
        if not any(latest_review["state"] == "APPROVED" and latest_review["commit_id"] == head
                   for latest_review in latest.values()):
            raise GateError("Need a current ordinary approval on the example head first")
        decision = json.loads(run_cli(
            [
                "gh", "pr", "view", url, "--json",
                "state,isDraft,labels,changedFiles,baseRefName,headRefOid,reviewDecision",
            ],
            label=f"gh pr view {url}",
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
    matches = [ruleset for ruleset in api(RULESETS, pages=True) if ruleset["name"] == NAME]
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
        if not any(branch_rule["type"] == "pull_request" and branch_rule["ruleset_id"] == rule_id
                   for branch_rule in active):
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
    if any(latest_review["state"] == "CHANGES_REQUESTED" for latest_review in latest.values()):
        raise GateError("Unresolved advisor objection")
    if not any(latest_review["state"] == "APPROVED" and latest_review["commit_id"] == head
               for latest_review in latest.values()):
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
