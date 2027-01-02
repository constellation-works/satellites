#!/usr/bin/env python3
"""Exercise Make gate command boundaries in isolated temporary checkouts."""
import ctypes
import errno
from functools import wraps
import os
from pathlib import Path
import selectors
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]

MAKE_TIMEOUT_SECONDS = 15.0
FIFO_TIMEOUT_SECONDS = 15.0
TERMINATE_GRACE_SECONDS = 2.0
DRAIN_WAIT_SECONDS = 2.0
POLL_INTERVAL_SECONDS = 0.02
MAX_OUTPUT_BYTES = 1024 * 1024
READ_CHUNK_BYTES = 65536
REQUIRE_WAITID_ENV = "MAKE_GATES_REQUIRE_WAITID"
WAITID_ATTRS = ("waitid", "P_PID", "WEXITED", "WNOHANG", "WNOWAIT")


def _requires_waitid(method):
    @wraps(method)
    def wrapper(self, *args, **kwargs):
        missing = [f"os.{name}" for name in WAITID_ATTRS if not hasattr(os, name)]
        if missing:
            reason = "requires " + ", ".join(missing)
            if os.environ.get(REQUIRE_WAITID_ENV) == "1":
                self.fail(f"{REQUIRE_WAITID_ENV}=1: {reason}")
            self.skipTest(reason)
        return method(self, *args, **kwargs)

    return wrapper

FORBIDDEN_INHERITED_VARS = (
    "MAKEFLAGS",
    "MFLAGS",
    "GNUMAKEFLAGS",
    "MAKEOVERRIDES",
    "MAKELEVEL",
    "MISSING",
    "STALE",
    "DENY_STATUS",
    "FIRST",
    "FMT_STATUS",
    "SELECTED",
    "RUSTUP_HOME",
    "CHECKOUT",
    "PLAN",
    "CONFIRM",
)


def _build_env(root, cargo, base_env=None):
    """Build an allowlisted child environment rooted inside `root` (STD-03 R20)."""
    source = os.environ if base_env is None else base_env
    home_dir = root / "home"
    tmp_dir = root / "tmp"
    xdg_config = root / "xdg-config"
    xdg_cache = root / "xdg-cache"
    xdg_data = root / "xdg-data"
    xdg_state = root / "xdg-state"
    for directory in (home_dir, tmp_dir, xdg_config, xdg_cache, xdg_data, xdg_state):
        directory.mkdir(parents=True, exist_ok=True)
        os.chmod(directory, 0o700)
    return {
        "PATH": source.get("PATH", os.defpath),
        "HOME": str(home_dir),
        "TMPDIR": str(tmp_dir),
        "XDG_CONFIG_HOME": str(xdg_config),
        "XDG_CACHE_HOME": str(xdg_cache),
        "XDG_DATA_HOME": str(xdg_data),
        "XDG_STATE_HOME": str(xdg_state),
        "CARGO": str(cargo),
        "CARGO_HOME": str(home_dir),
        "LANG": "C.UTF-8",
        "LC_ALL": "C.UTF-8",
        "CI": "",
    }


def _close_pipes(proc):
    for stream in (proc.stdout, proc.stderr):
        if stream is not None and not stream.closed:
            stream.close()


def _leader_exited(proc):
    if proc.returncode is not None:
        return True
    if hasattr(os, "waitid") and hasattr(os, "WNOWAIT"):
        return os.waitid(os.P_PID, proc.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT) is not None
    return False


def _only_exited_leader(proc):
    """Whether Darwin lists nothing in the child's group but its exited, unreaped leader."""
    if sys.platform != "darwin" or not _leader_exited(proc):
        return False
    try:
        list_group = ctypes.CDLL("/usr/lib/libproc.dylib").proc_listpgrppids
        list_group.argtypes = (ctypes.c_int, ctypes.c_void_p, ctypes.c_int)
        list_group.restype = ctypes.c_int
        # Two slots distinguish the leader alone from any additional member.
        members = (ctypes.c_int * 2)()
        count = list_group(proc.pid, members, ctypes.sizeof(members))
    except (AttributeError, OSError):
        return False
    return count == 1 and members[0] == proc.pid


def _signal_group(proc, sig):
    if proc.returncode is not None:
        return
    if os.name == "posix":
        try:
            os.killpg(proc.pid, sig)
        except ProcessLookupError:
            pass
        except PermissionError:
            # Darwin refuses to signal a group that holds only its zombie leader.
            if not _only_exited_leader(proc):
                raise
    elif sig == signal.SIGTERM:
        proc.terminate()
    else:
        proc.kill()


def _group_alive(proc):
    """Probe the unreaped child's group; only ESRCH proves it gone (STD-03 R12)."""
    if proc.returncode is not None:
        return False
    if os.name != "posix":
        return not _leader_exited(proc)
    try:
        os.killpg(proc.pid, 0)
    except OSError as err:
        return err.errno != errno.ESRCH
    return True


def _stop_process_group(proc, *, grace=TERMINATE_GRACE_SECONDS, sweep_only=False):
    """Sweep a child's process group before reaping it (STD-03 R12-R14)."""
    if proc.returncode is not None:
        return
    signal_refused = False
    try:
        if not sweep_only and not _leader_exited(proc):
            try:
                _signal_group(proc, signal.SIGTERM)
            except PermissionError:
                signal_refused = True
                raise
            deadline = time.monotonic() + grace
            # Members may outlive the leader. Its unreaped zombie can still answer
            # the probe, in which case the whole grace period elapses.
            while _group_alive(proc):
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    break
                time.sleep(min(POLL_INTERVAL_SECONDS, remaining))
    finally:
        if not signal_refused and proc.returncode is None:
            if os.name == "posix":
                _signal_group(proc, signal.SIGKILL)
            elif not _leader_exited(proc):
                proc.kill()
            try:
                proc.wait(timeout=grace)
            except subprocess.TimeoutExpired:
                _signal_group(proc, signal.SIGKILL)
                proc.wait(timeout=grace)


def _drain_chunk(sel, stream, buf, max_bytes):
    """Read available bytes from a non-blocking stream; return (eof, overflowed)."""
    try:
        chunk = os.read(stream.fileno(), READ_CHUNK_BYTES)
    except BlockingIOError:
        return False, False
    if not chunk:
        sel.unregister(stream)
        return True, False
    if len(buf) + len(chunk) > max_bytes:
        buf.extend(chunk[: max(0, max_bytes - len(buf))])
        sel.unregister(stream)
        return True, True
    buf.extend(chunk)
    return False, False


def _wait_process(
    proc,
    *,
    timeout=MAKE_TIMEOUT_SECONDS,
    grace=TERMINATE_GRACE_SECONDS,
    drain_wait=DRAIN_WAIT_SECONDS,
    max_bytes=MAX_OUTPUT_BYTES,
):
    """Wait for a spawned process group with bounded output and pre-reap sweep (STD-03 R11-R15, R22)."""
    sel = None
    stop_reason = None
    stop_attempted = False
    try:
        sel = selectors.DefaultSelector()
        stdout_buf = bytearray()
        stderr_buf = bytearray()
        streams = {}
        overflow_stream = None
        for name, stream in (("stdout", proc.stdout), ("stderr", proc.stderr)):
            if stream is not None and not stream.closed:
                os.set_blocking(stream.fileno(), False)
                sel.register(stream, selectors.EVENT_READ, name)
                streams[name] = stream

        deadline = time.monotonic() + timeout
        while True:
            if _leader_exited(proc):
                stop_reason = "exited"
                break
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                stop_reason = "timeout"
                break
            if sel.get_map():
                events = sel.select(timeout=min(POLL_INTERVAL_SECONDS, remaining))
            else:
                time.sleep(min(POLL_INTERVAL_SECONDS, remaining))
                events = ()
            for key, _ in events:
                name = key.data
                buf = stdout_buf if name == "stdout" else stderr_buf
                eof, overflowed = _drain_chunk(sel, streams[name], buf, max_bytes)
                if eof:
                    streams.pop(name, None)
                if overflowed:
                    stop_reason = "output_limit"
                    overflow_stream = name
                    break
            if stop_reason is not None:
                break

        stop_attempted = True
        _stop_process_group(proc, grace=grace, sweep_only=(stop_reason == "exited"))

        drain_deadline = time.monotonic() + drain_wait
        while sel.get_map():
            remaining = drain_deadline - time.monotonic()
            if remaining <= 0:
                break
            for key, _ in sel.select(timeout=min(POLL_INTERVAL_SECONDS, remaining)):
                name = key.data
                buf = stdout_buf if name == "stdout" else stderr_buf
                eof, overflowed = _drain_chunk(sel, streams[name], buf, max_bytes)
                if eof:
                    streams.pop(name, None)
                if overflowed and stop_reason == "exited":
                    stop_reason = "output_limit"
                    overflow_stream = name

        stdout = bytes(stdout_buf).decode("utf-8", errors="replace")
        stderr = bytes(stderr_buf).decode("utf-8", errors="replace")
        if stop_reason == "timeout":
            raise subprocess.TimeoutExpired(proc.args, timeout, output=stdout, stderr=stderr)
        if stop_reason == "output_limit":
            raise RuntimeError(
                f"command {proc.args!r} exceeded {max_bytes}-byte {overflow_stream} cap"
            )
        return subprocess.CompletedProcess(proc.args, proc.returncode, stdout, stderr)
    finally:
        try:
            if proc.returncode is None:
                try:
                    if not stop_attempted:
                        _stop_process_group(proc, grace=grace)
                finally:
                    if proc.returncode is None and (
                        stop_reason == "exited" or _leader_exited(proc)
                    ):
                        proc.wait(timeout=grace)
        finally:
            try:
                _close_pipes(proc)
            finally:
                if sel is not None:
                    sel.close()


def _run_bounded_command(cmd, *, cwd, env, timeout=MAKE_TIMEOUT_SECONDS):
    """Spawn and supervise a command in its own process group with a deadline."""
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
    return _wait_process(proc, timeout=timeout)


def _format_early_exit(proc, action, path):
    done = _wait_process(proc, timeout=DRAIN_WAIT_SECONDS)
    return (
        f"process exited ({done.returncode}) before {action} {path.name}; "
        f"stdout={done.stdout!r}, stderr={done.stderr!r}"
    )


def _read_fifo_byte(path, proc, timeout=FIFO_TIMEOUT_SECONDS):
    """Read one byte from a FIFO with a deadline and child liveness check (STD-03 R17, R22)."""
    deadline = time.monotonic() + timeout
    fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK)
    try:
        while True:
            try:
                chunk = os.read(fd, 1)
            except BlockingIOError:
                chunk = None
            if chunk:
                return chunk.decode("utf-8", errors="replace")
            if _leader_exited(proc):
                # Re-check once in case the writer sent the byte right before exit.
                try:
                    tail = os.read(fd, 1)
                except BlockingIOError:
                    tail = b""
                if tail:
                    return tail.decode("utf-8", errors="replace")
                raise AssertionError(_format_early_exit(proc, "signalling", path))
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise AssertionError(f"timed out after {timeout}s waiting for signal on {path.name}")
            if chunk is None:
                # Writer is connected; wait briefly for data without spinning.
                time.sleep(min(POLL_INTERVAL_SECONDS, remaining))
            else:
                # No writer yet (or writer closed without sending).
                time.sleep(min(POLL_INTERVAL_SECONDS, remaining))
    finally:
        os.close(fd)


def _write_fifo_byte(path, data, proc, timeout=FIFO_TIMEOUT_SECONDS):
    """Write bytes to a FIFO with a deadline and child liveness check (STD-03 R17, R22)."""
    deadline = time.monotonic() + timeout
    payload = data.encode("utf-8") if isinstance(data, str) else data
    fd = None
    try:
        while fd is None:
            if _leader_exited(proc):
                raise AssertionError(_format_early_exit(proc, "reading", path))
            try:
                fd = os.open(path, os.O_WRONLY | os.O_NONBLOCK)
            except OSError as err:
                if err.errno != errno.ENXIO:
                    raise
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise AssertionError(
                        f"timed out after {timeout}s waiting for reader on {path.name}"
                    ) from err
                time.sleep(min(POLL_INTERVAL_SECONDS, remaining))

        while payload:
            try:
                written = os.write(fd, payload)
                payload = payload[written:]
            except BrokenPipeError as err:
                if _leader_exited(proc):
                    raise AssertionError(_format_early_exit(proc, "reading", path)) from err
                raise AssertionError(f"reader closed {path.name} before accepting signal") from err
            except BlockingIOError:
                if _leader_exited(proc):
                    raise AssertionError(_format_early_exit(proc, "reading", path))
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise AssertionError(
                        f"timed out after {timeout}s waiting to write signal on {path.name}"
                    )
                time.sleep(min(POLL_INTERVAL_SECONDS, remaining))
    finally:
        if fd is not None:
            os.close(fd)


class MakeGatesTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="make-gates-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        shutil.copy(ROOT / "Makefile", self.root)
        (self.root / "crates/demo").mkdir(parents=True)
        (self.root / "crates/demo/Cargo.toml").touch()
        (self.root / "deny.toml").write_text("[advisories]\n")
        self.cargo = self.root / "cargo-stub"
        self.cargo.write_text('''#!/usr/bin/env python3
import os, signal, sys
from pathlib import Path
args = sys.argv[1:]
if args == ["deny", "--version"]:
    sys.exit(int(os.environ.get("MISSING", "0")))
if args[:2] == ["nextest", "--version"]:
    sys.exit(1)
if args and args[0] == "deny":
    Path("args").write_text(repr(args))
    if "--locked" not in args:
        Path("Cargo.lock").write_text("rewritten")
        sys.exit(3)
    sys.exit(9 if os.environ.get("STALE") else int(os.environ.get("DENY_STATUS", "0")))
if args and args[0] == "fmt":
    if os.environ.get("FIRST"):
        signal.alarm(20)
        print("unstable features are only available in nightly", file=sys.stderr, flush=True)
        with open("ready", "w") as pipe: pipe.write("x")
        with open("release") as pipe: pipe.read(1)
        signal.alarm(0)
    sys.exit(int(os.environ.get("FMT_STATUS", "0")))
if "--list" in args:
    if os.environ.get("SELECTED"): print("test_ancestor_example: test")
    sys.exit(0)
if args and args[0] == "test":
    with open("runs", "a") as out: out.write(repr(args) + "\\n")
''')
        self.cargo.chmod(0o755)
        self.env = _build_env(self.root, self.cargo)

    def _cleanup_process(self, proc):
        try:
            _stop_process_group(proc)
        finally:
            _close_pipes(proc)

    def _spawn_make(self, target, **env):
        proc = subprocess.Popen(
            ["make", "--no-print-directory", target],
            cwd=self.root,
            env={**self.env, **env},
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            start_new_session=True,
            close_fds=True,
        )
        self.addCleanup(self._cleanup_process, proc)
        return proc

    def run_make(self, target, timeout=MAKE_TIMEOUT_SECONDS, **env):
        return _run_bounded_command(
            ["make", "--no-print-directory", target],
            cwd=self.root,
            env={**self.env, **env},
            timeout=timeout,
        )

    def test_child_env_excludes_makeflags_and_stub_controls(self):
        for forbidden in FORBIDDEN_INHERITED_VARS:
            self.assertNotIn(forbidden, self.env)
        poisoned = {
            "PATH": os.environ.get("PATH", os.defpath),
            "CARGO": "cargo",
            "CARGO_HOME": "/nonexistent-host-cargo-home",
            **{name: "1" for name in FORBIDDEN_INHERITED_VARS},
        }
        isolated = _build_env(self.root, self.cargo, base_env=poisoned)
        for forbidden in FORBIDDEN_INHERITED_VARS:
            self.assertNotIn(forbidden, isolated)
        self.assertEqual(isolated["CARGO"], str(self.cargo))
        self.assertEqual(isolated["CARGO_HOME"], str(self.root / "home"))
        self.assertEqual(isolated["HOME"], str(self.root / "home"))
        self.assertEqual(isolated["TMPDIR"], str(self.root / "tmp"))

    @_requires_waitid
    def test_deny_and_standards(self):
        self.assertNotEqual(self.run_make("deny", MISSING="1").returncode, 0)
        self.assertNotEqual(self.run_make("standards-check").returncode, 0)
        lock = self.root / "Cargo.lock"
        lock.write_text("stale")
        for readonly in (False, True):
            db = self.root / "home/advisory-dbs"
            db.parent.mkdir(parents=True, exist_ok=True)
            if db.is_dir():
                db.rmdir()
            elif db.exists():
                db.unlink()
            if readonly:
                db.write_text("unusable database directory")
            else:
                db.mkdir()
            for status in ("0", "7"):
                done = self.run_make("deny", DENY_STATUS=status)
                self.assertEqual(done.returncode == 0, status == "0", done.stderr)
                args = (self.root / "args").read_text()
                self.assertIn("'--locked'", args)
                self.assertEqual("'--config'" in args, readonly)
                self.assertEqual(lock.read_text(), "stale")
            self.assertNotEqual(self.run_make("deny", STALE="1").returncode, 0)
            self.assertEqual(lock.read_text(), "stale")

    @_requires_waitid
    def test_broker_fallback(self):
        scripts = self.root / "scripts/tests"
        scripts.mkdir(parents=True)
        (scripts / "cleanup-branches.sh").write_text("#!/bin/sh\nexit 0\n")
        (scripts / "cleanup-branches.sh").chmod(0o755)
        (scripts / "fresh_project_test.py").write_text("pass\n")
        if os.uname().sysname not in ("Linux", "Darwin"):
            self.skipTest("broker lane is platform-specific")
        self.assertNotEqual(self.run_make("test").returncode, 0)
        done = self.run_make("test", SELECTED="1")
        self.assertEqual(done.returncode, 0, done.stderr)
        runs = (self.root / "runs").read_text()
        self.assertIn("'--workspace', '--all-targets'", runs)
        self.assertIn("'test-support'", runs)
        self.assertIn("'test_ancestor'", runs)

    @_requires_waitid
    def test_downstream_argument(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        fake = bindir / "python3"
        fake.write_text("#!/bin/sh\nprintf '%s\\n' \"$@\" > args\n")
        fake.chmod(0o755)
        path = '-a "quote"; $(touch injected) \'single\''
        done = self.run_make("downstream", CHECKOUT=path, PATH=str(bindir) + os.pathsep + self.env["PATH"])
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual((self.root / "args").read_text().splitlines()[-2:], ["--", path])
        self.assertFalse((self.root / "injected").exists())

    @_requires_waitid
    def test_formatter_interleaving_and_status(self):
        ready = self.root / "ready"
        release = self.root / "release"
        os.mkfifo(ready)
        os.mkfifo(release)
        first = self._spawn_make("fmt-check", FIRST="1")
        self.assertEqual(_read_fifo_byte(ready, first), "x")
        second = self.run_make("fmt-check", FMT_STATUS="7")
        _write_fifo_byte(release, "x", first)
        first_done = _wait_process(first, timeout=MAKE_TIMEOUT_SECONDS)
        self.assertNotEqual(first_done.returncode, 0)
        self.assertIn("unstable features are only available", first_done.stderr)
        self.assertIn("unstable on this toolchain", first_done.stderr)
        self.assertNotEqual(second.returncode, 0)
        self.assertIn("Error 7", second.stderr)
        self.assertNotIn("unstable on this toolchain", second.stderr)
        self.assertEqual(self.run_make("fmt-check").returncode, 0)

    @_requires_waitid
    def test_fifo_wait_fails_when_first_formatter_exits_early(self):
        ready = self.root / "ready"
        release = self.root / "release"
        os.mkfifo(ready)
        os.mkfifo(release)
        early = self._spawn_make("fmt-check", FMT_STATUS="5")
        start = time.monotonic()
        with self.assertRaises(AssertionError) as ctx:
            _read_fifo_byte(ready, early, timeout=5.0)
        self.assertLess(time.monotonic() - start, 4.0)
        self.assertIn("exited", str(ctx.exception))
        self.assertIn("ready", str(ctx.exception))

        early_release = self._spawn_make("fmt-check", FMT_STATUS="6")
        start = time.monotonic()
        with self.assertRaises(AssertionError) as ctx:
            _write_fifo_byte(release, "x", early_release, timeout=5.0)
        self.assertLess(time.monotonic() - start, 4.0)
        self.assertIn("exited", str(ctx.exception))
        self.assertIn("release", str(ctx.exception))

    @_requires_waitid
    def test_fifo_wait_and_command_enforce_deadlines(self):
        ready = self.root / "ready"
        release = self.root / "release"
        os.mkfifo(ready)
        os.mkfifo(release)
        sleeper = subprocess.Popen(
            [sys.executable, "-c", "import time; time.sleep(30)"],
            cwd=self.root,
            env=self.env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            start_new_session=True,
            close_fds=True,
        )
        self.addCleanup(self._cleanup_process, sleeper)
        with self.assertRaises(AssertionError) as read_ctx:
            _read_fifo_byte(ready, sleeper, timeout=0.2)
        self.assertIn("timed out", str(read_ctx.exception))
        with self.assertRaises(AssertionError) as write_ctx:
            _write_fifo_byte(release, "x", sleeper, timeout=0.2)
        self.assertIn("timed out", str(write_ctx.exception))

        start = time.monotonic()
        with self.assertRaises(subprocess.TimeoutExpired):
            _run_bounded_command(
                [sys.executable, "-c", "import time; time.sleep(30)"],
                cwd=self.root,
                env=self.env,
                timeout=0.2,
            )
        self.assertLess(time.monotonic() - start, 5.0)

    def test_missing_waitid_skips_or_fails_when_required(self):
        @_requires_waitid
        def supervised(_self):
            self.fail("supervised test ran without waitid")

        for name in WAITID_ATTRS:
            with self.subTest(missing=name), mock.patch.dict(os.__dict__):
                os.__dict__.pop(name, None)
                with mock.patch.dict(os.environ, {REQUIRE_WAITID_ENV: "0"}):
                    with self.assertRaises(unittest.SkipTest) as skipped:
                        supervised(self)
                    self.assertIn(f"os.{name}", str(skipped.exception))
                with mock.patch.dict(os.environ, {REQUIRE_WAITID_ENV: "1"}):
                    with self.assertRaises(AssertionError) as failed:
                        supervised(self)
                    self.assertIn(REQUIRE_WAITID_ENV, str(failed.exception))

    def test_closed_pipes_do_not_mean_live_child_exited_without_waitid(self):
        proc = subprocess.Popen(
            [sys.executable, "-c", "import os, signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); "
             "os.close(1); os.close(2); time.sleep(30)"],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            start_new_session=True, close_fds=True,
        )
        self.addCleanup(self._cleanup_process, proc)
        # Hide waitid even on Linux to exercise the unsupported branch.
        with mock.patch.dict(os.__dict__):
            os.__dict__.pop("waitid", None)
            with self.assertRaises(subprocess.TimeoutExpired):
                _wait_process(proc, timeout=0.2, grace=0.1)

    def test_stop_gives_group_members_grace_after_leader_exits(self):
        grace = 1.0
        # (member cleanup time, expected escalation time)
        for member_done, escalated in ((0.5, 0.5), (float("inf"), grace)):
            with self.subTest(member_done=member_done):
                now = 0.0
                leader_exited = False
                events = []
                proc = mock.Mock(pid=4242, returncode=None)
                proc.wait.side_effect = lambda timeout: events.append(("reap", now))

                def killpg(pgid, sig):
                    nonlocal leader_exited
                    self.assertEqual(pgid, proc.pid)
                    if sig == 0:
                        if now >= member_done:
                            raise ProcessLookupError(errno.ESRCH, "group gone")
                        return
                    # The leader exits as soon as it gets the polite signal.
                    leader_exited = True
                    events.append((sig, now))

                def sleep(seconds):
                    nonlocal now
                    now += seconds

                with mock.patch.object(os, "killpg", killpg), \
                        mock.patch.object(time, "sleep", sleep), \
                        mock.patch.object(time, "monotonic", lambda: now), \
                        mock.patch.dict(globals(), _leader_exited=lambda _: leader_exited):
                    _stop_process_group(proc, grace=grace)

                self.assertEqual(
                    [name for name, _ in events], [signal.SIGTERM, signal.SIGKILL, "reap"]
                )
                for _, at in events[1:]:
                    self.assertAlmostEqual(at, escalated, delta=POLL_INTERVAL_SECONDS)

    def test_refused_group_signal_needs_only_the_exited_leader(self):
        leader, other = 4242, 4243
        # (case, platform, leader exited, listed members or None if unlistable, accepted)
        cases = (
            ("exited leader alone", "darwin", True, [leader], True),
            ("another member", "darwin", True, [other, leader], False),
            ("only another member", "darwin", True, [other], False),
            ("empty listing", "darwin", True, [], False),
            ("unlistable group", "darwin", True, None, False),
            ("running leader", "darwin", False, [leader], False),
            ("not Darwin", "linux", True, [leader], False),
        )
        for case, platform, exited, listed, accepted in cases:
            with self.subTest(case):
                proc = mock.Mock(pid=leader, returncode=None)

                def list_group(pgid, members, size):
                    self.assertEqual(pgid, leader)
                    members[:len(listed)] = listed
                    return len(listed)

                library = mock.Mock()
                library.proc_listpgrppids.side_effect = list_group
                load = {"side_effect": OSError} if listed is None else {"return_value": library}
                refusal = PermissionError(errno.EPERM, "Operation not permitted")

                with mock.patch.object(os, "killpg", side_effect=refusal) as killpg, \
                        mock.patch.object(ctypes, "CDLL", **load), \
                        mock.patch.object(sys, "platform", platform), \
                        mock.patch.dict(globals(), _leader_exited=lambda _: exited):
                    if accepted:
                        _stop_process_group(proc, sweep_only=True)
                        proc.wait.assert_called_once()
                    else:
                        with self.assertRaises(PermissionError):
                            _stop_process_group(proc, sweep_only=True)
                        proc.wait.assert_not_called()
                    killpg.assert_called_once_with(leader, signal.SIGKILL)

    @_requires_waitid
    def test_run_bounded_command_cleans_up_after_selector_setup_failure(self):
        setup_error = OSError("injected selector setup failure")
        spawned = []
        real_popen = subprocess.Popen
        signal_group = mock.Mock(wraps=_signal_group)

        def spawn(*args, **kwargs):
            proc = real_popen(*args, **kwargs)
            spawned.append(proc)
            self.addCleanup(self._cleanup_process, proc)
            return proc

        with mock.patch.object(subprocess, "Popen", side_effect=spawn), \
                mock.patch.object(selectors, "DefaultSelector", side_effect=setup_error), \
                mock.patch.dict(globals(), _signal_group=signal_group):
            with self.assertRaises(OSError) as caught:
                _run_bounded_command(
                    [sys.executable, "-c", "import time; time.sleep(30)"],
                    cwd=self.root,
                    env=self.env,
                )

        self.assertIs(caught.exception, setup_error)
        self.assertEqual(len(spawned), 1)
        signal_group.assert_any_call(spawned[0], signal.SIGKILL)
        self.assertIsNotNone(spawned[0].returncode)
        self.assertTrue(spawned[0].stdout.closed)
        self.assertTrue(spawned[0].stderr.closed)

    def test_wait_process_reaps_and_closes_after_refused_group_sweep(self):
        leader, other = 4242, 4243
        grace = 0.5
        cases = (
            ("linux post-loop sweep", "linux", [leader], False),
            ("darwin extra member post-loop sweep", "darwin", [other, leader], False),
            ("linux finally sweep after loop error", "linux", [leader], True),
        )
        for case, platform, listed, fail_in_loop in cases:
            with self.subTest(case):
                events = []
                real_sel = selectors.DefaultSelector()
                self.addCleanup(real_sel.close)

                class RecordingPipe:
                    def __init__(self, name, fd):
                        self._name = name
                        self._raw = os.fdopen(fd, "rb", buffering=0)

                    @property
                    def closed(self):
                        return self._raw.closed

                    def fileno(self):
                        return self._raw.fileno()

                    def close(self):
                        events.append(("close", self._name))
                        self._raw.close()

                class RecordingSelector:
                    def register(self, fileobj, events_mask, data=None):
                        return real_sel.register(fileobj, events_mask, data)

                    def unregister(self, fileobj):
                        return real_sel.unregister(fileobj)

                    def get_map(self):
                        return real_sel.get_map()

                    def select(self, timeout=None):
                        if fail_in_loop:
                            raise RuntimeError("loop failure")
                        return real_sel.select(timeout)

                    def close(self):
                        events.append(("close", "selector"))
                        real_sel.close()

                stdout_r, stdout_w = os.pipe()
                stderr_r, stderr_w = os.pipe()
                os.close(stdout_w)
                os.close(stderr_w)
                stdout = RecordingPipe("stdout", stdout_r)
                stderr = RecordingPipe("stderr", stderr_r)
                self.addCleanup(stdout._raw.close)
                self.addCleanup(stderr._raw.close)
                selector = RecordingSelector()

                proc = mock.Mock(
                    pid=leader,
                    args=["make", "target"],
                    returncode=None,
                    stdout=stdout,
                    stderr=stderr,
                )

                def wait(timeout):
                    events.append(("reap", timeout))
                    proc.returncode = 0
                    return 0

                proc.wait.side_effect = wait

                def killpg(pgid, sig):
                    self.assertEqual(pgid, leader)
                    events.append(("signal", sig))
                    raise PermissionError(errno.EPERM, "Operation not permitted")

                def list_group(pgid, members, size):
                    self.assertEqual(pgid, leader)
                    members[:len(listed)] = listed
                    return len(listed)

                library = mock.Mock()
                library.proc_listpgrppids.side_effect = list_group
                leader_checks = iter((False, True)) if fail_in_loop else None

                def leader_exited(_proc):
                    if leader_checks is not None:
                        return next(leader_checks, True)
                    return True

                with mock.patch.object(os, "killpg", killpg), \
                        mock.patch.object(ctypes, "CDLL", return_value=library), \
                        mock.patch.object(sys, "platform", platform), \
                        mock.patch.object(selectors, "DefaultSelector", return_value=selector), \
                        mock.patch.dict(globals(), _leader_exited=leader_exited):
                    with self.assertRaises(PermissionError):
                        _wait_process(proc, timeout=5.0, grace=grace)

                self.assertTrue(stdout.closed)
                self.assertTrue(stderr.closed)
                signal_indices = [idx for idx, (kind, _) in enumerate(events) if kind == "signal"]
                reap_indices = [idx for idx, (kind, _) in enumerate(events) if kind == "reap"]
                self.assertEqual(signal_indices, [0])
                self.assertEqual(reap_indices, [1])
                self.assertEqual(
                    events,
                    [
                        ("signal", signal.SIGKILL),
                        ("reap", grace),
                        ("close", "stdout"),
                        ("close", "stderr"),
                        ("close", "selector"),
                    ],
                )

    def test_run_bounded_command_finishes_cleanup_when_grace_is_interrupted(self):
        leader = 4242
        timeout = 0.1
        now = 0.0
        leader_exited = False
        group_gone = False
        term_sent = False
        interrupted = False
        interrupt = KeyboardInterrupt("grace wait interrupted")
        events = []
        real_sel = selectors.DefaultSelector()
        self.addCleanup(real_sel.close)

        class RecordingPipe:
            def __init__(self, name, fd):
                self._name = name
                self._raw = os.fdopen(fd, "rb", buffering=0)

            @property
            def closed(self):
                return self._raw.closed

            def fileno(self):
                return self._raw.fileno()

            def close(self):
                events.append(("close", self._name))
                self._raw.close()

        class RecordingSelector:
            def register(self, fileobj, events_mask, data=None):
                return real_sel.register(fileobj, events_mask, data)

            def unregister(self, fileobj):
                return real_sel.unregister(fileobj)

            def get_map(self):
                return real_sel.get_map()

            def select(self, timeout=None):
                return real_sel.select(timeout)

            def close(self):
                events.append(("close", "selector"))
                real_sel.close()

        stdout_r, stdout_w = os.pipe()
        stderr_r, stderr_w = os.pipe()
        os.close(stdout_w)
        os.close(stderr_w)
        stdout = RecordingPipe("stdout", stdout_r)
        stderr = RecordingPipe("stderr", stderr_r)
        self.addCleanup(stdout._raw.close)
        self.addCleanup(stderr._raw.close)
        selector = RecordingSelector()

        proc = mock.Mock(
            pid=leader,
            args=["make", "target"],
            returncode=None,
            stdout=stdout,
            stderr=stderr,
        )

        def wait(timeout):
            events.append(("reap", timeout))
            proc.returncode = -signal.SIGKILL
            return proc.returncode

        proc.wait.side_effect = wait

        def killpg(pgid, sig):
            nonlocal group_gone, leader_exited, term_sent
            self.assertEqual(pgid, leader)
            if sig == 0:
                if group_gone:
                    raise ProcessLookupError(errno.ESRCH, "group gone")
                return
            events.append(("signal", sig))
            if sig == signal.SIGTERM:
                term_sent = True
            elif sig == signal.SIGKILL:
                leader_exited = True
                group_gone = True

        def sleep(seconds):
            nonlocal interrupted, now
            if term_sent and not interrupted:
                interrupted = True
                events.append(("interrupt",))
                raise interrupt
            now += seconds

        with mock.patch.object(subprocess, "Popen", return_value=proc) as popen, \
                mock.patch.object(os, "name", "posix"), \
                mock.patch.object(os, "killpg", killpg), \
                mock.patch.object(sys, "platform", "linux"), \
                mock.patch.object(time, "sleep", sleep), \
                mock.patch.object(time, "monotonic", lambda: now), \
                mock.patch.object(selectors, "DefaultSelector", return_value=selector), \
                mock.patch.dict(globals(), _leader_exited=lambda _: leader_exited):
            with self.assertRaises(KeyboardInterrupt) as ctx:
                _run_bounded_command(["make", "target"], cwd=self.root, env=self.env, timeout=timeout)

        popen.assert_called_once()
        self.assertIs(ctx.exception, interrupt)
        self.assertEqual(proc.returncode, -signal.SIGKILL)
        self.assertTrue(stdout.closed)
        self.assertTrue(stderr.closed)
        self.assertEqual(
            events,
            [
                ("signal", signal.SIGTERM),
                ("interrupt",),
                ("signal", signal.SIGKILL),
                ("reap", TERMINATE_GRACE_SECONDS),
                ("close", "stdout"),
                ("close", "stderr"),
                ("close", "selector"),
            ],
        )

    def test_wait_process_preserves_refused_terminate_and_reaps_if_exited(self):
        leader = 4242
        grace = 0.5
        for case, leader_after_refusal in (("still live", False), ("exited", True)):
            with self.subTest(case):
                events = []
                real_sel = selectors.DefaultSelector()
                self.addCleanup(real_sel.close)

                class RecordingPipe:
                    def __init__(self, name, fd):
                        self._name = name
                        self._raw = os.fdopen(fd, "rb", buffering=0)

                    @property
                    def closed(self):
                        return self._raw.closed

                    def fileno(self):
                        return self._raw.fileno()

                    def close(self):
                        events.append(("close", self._name))
                        self._raw.close()

                class RecordingSelector:
                    def register(self, fileobj, events_mask, data=None):
                        return real_sel.register(fileobj, events_mask, data)

                    def unregister(self, fileobj):
                        return real_sel.unregister(fileobj)

                    def get_map(self):
                        return real_sel.get_map()

                    def select(self, timeout=None):
                        raise RuntimeError("loop failure")

                    def close(self):
                        events.append(("close", "selector"))
                        real_sel.close()

                stdout_r, stdout_w = os.pipe()
                stderr_r, stderr_w = os.pipe()
                os.close(stdout_w)
                os.close(stderr_w)
                stdout = RecordingPipe("stdout", stdout_r)
                stderr = RecordingPipe("stderr", stderr_r)
                self.addCleanup(stdout._raw.close)
                self.addCleanup(stderr._raw.close)
                selector = RecordingSelector()

                proc = mock.Mock(
                    pid=leader,
                    args=["make", "target"],
                    returncode=None,
                    stdout=stdout,
                    stderr=stderr,
                )

                def wait(timeout):
                    events.append(("reap", timeout))
                    proc.returncode = 0
                    return 0

                proc.wait.side_effect = wait

                def killpg(pgid, sig):
                    self.assertEqual(pgid, leader)
                    events.append(("signal", sig))
                    raise PermissionError(errno.EPERM, "Operation not permitted")

                leader_checks = iter((False, False, leader_after_refusal))

                with mock.patch.object(os, "name", "posix"), \
                        mock.patch.object(os, "killpg", killpg), \
                        mock.patch.object(sys, "platform", "linux"), \
                        mock.patch.object(selectors, "DefaultSelector", return_value=selector), \
                        mock.patch.dict(globals(), _leader_exited=lambda _: next(leader_checks, leader_after_refusal)):
                    with self.assertRaises(PermissionError):
                        _wait_process(proc, timeout=5.0, grace=grace)

                self.assertTrue(stdout.closed)
                self.assertTrue(stderr.closed)
                expected = [("signal", signal.SIGTERM)]
                if leader_after_refusal:
                    expected.append(("reap", grace))
                expected.extend([
                    ("close", "stdout"),
                    ("close", "stderr"),
                    ("close", "selector"),
                ])
                self.assertEqual(events, expected)

    @_requires_waitid
    def test_help(self):
        help_text = self.run_make("help").stdout
        self.assertIn("downstream-test", help_text)
        self.assertNotIn("everything above", help_text)


class _SkipSummaryResult(unittest.TextTestResult):
    def printErrors(self):
        super().printErrors()
        if self.skipped and not self.showAll:
            for test, reason in self.skipped:
                self.stream.writeln(f"SKIP: {self.getDescription(test)} ({reason})")


class _SkipSummaryRunner(unittest.TextTestRunner):
    resultclass = _SkipSummaryResult


if __name__ == "__main__":
    unittest.main(testRunner=_SkipSummaryRunner)
