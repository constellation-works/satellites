"""Offline regression tests for redact-bench cache validation and CredData retry."""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import bench

CALLER_SENTINEL_KEY = "REDACT_BENCH_CALLER_SENTINEL"
CALLER_SENTINEL_VALUE = "redact-bench-caller-sentinel-value"
EXPECTED_ENV_KEYS = (
    "HOME",
    "USERPROFILE",
    "XDG_CONFIG_HOME",
    "TMPDIR",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_ATTR_NOSYSTEM",
    "GIT_TEMPLATE_DIR",
    "GIT_CEILING_DIRECTORIES",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_KEY_0",
    "GIT_CONFIG_VALUE_0",
    "GIT_CONFIG_KEY_1",
    "GIT_CONFIG_VALUE_1",
)
FORBIDDEN_ENV_KEYS = (
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_PARAMETERS",
    "GIT_ATTR_SOURCE",
    "GIT_CONFIG_KEY_2",
    "GIT_CONFIG_VALUE_2",
    CALLER_SENTINEL_KEY,
)
FIXTURE_ENV_KEYS = frozenset(
    {
        "PATH",
        "HOME",
        "USERPROFILE",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "TMPDIR",
        "TEMP",
        "TMP",
        "GIT_AUTHOR_NAME",
        "GIT_AUTHOR_EMAIL",
        "GIT_COMMITTER_NAME",
        "GIT_COMMITTER_EMAIL",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_NOSYSTEM",
        "GIT_ATTR_NOSYSTEM",
        "GIT_TEMPLATE_DIR",
        "GIT_CEILING_DIRECTORIES",
    }
)


def fixture_path():
    entries = [entry for entry in os.defpath.split(os.pathsep) if entry]
    if shutil.which("git", path=os.defpath) is None:
        git = shutil.which("git")
        if git:
            git_dir = str(Path(git).parent)
            if git_dir not in entries:
                entries.append(git_dir)
    return os.pathsep.join(entries)


def fixture_env(home, gitconfig, tmpdir, ceiling):
    return {
        "PATH": fixture_path(),
        "HOME": str(home),
        "USERPROFILE": str(home),
        "XDG_CONFIG_HOME": str(home / ".config"),
        "XDG_CACHE_HOME": str(home / ".cache"),
        "XDG_DATA_HOME": str(home / ".local" / "share"),
        "XDG_STATE_HOME": str(home / ".local" / "state"),
        "TMPDIR": str(tmpdir),
        "TEMP": str(tmpdir),
        "TMP": str(tmpdir),
        "GIT_AUTHOR_NAME": "Fixture",
        "GIT_AUTHOR_EMAIL": "fixture@example.invalid",
        "GIT_COMMITTER_NAME": "Fixture",
        "GIT_COMMITTER_EMAIL": "fixture@example.invalid",
        "GIT_CONFIG_GLOBAL": str(gitconfig),
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_ATTR_NOSYSTEM": "1",
        "GIT_TEMPLATE_DIR": "",
        "GIT_CEILING_DIRECTORIES": str(ceiling),
    }


def env_probe_downloader(sentinel_value=None):
    lines = [
        "import json",
        "import os",
        "import sys",
        "from pathlib import Path",
        "",
        f"expected_keys = {EXPECTED_ENV_KEYS!r}",
        f"forbidden_keys = {FORBIDDEN_ENV_KEYS!r}",
        "root = Path.cwd()",
        'first = not (root / "seen-env-1.json").exists()',
        'record = root / ("seen-env-1.json" if first else "seen-env-2.json")',
        "payload = {",
        '    "values": {key: os.environ[key] for key in expected_keys if key in os.environ},',
        '    "present": {key: key in os.environ for key in forbidden_keys},',
        "}",
    ]
    if sentinel_value is not None:
        lines.append(
            f'payload["sentinel_value_present"] = {sentinel_value!r} in os.environ.values()'
        )
    lines.extend(
        [
            'record.write_text(json.dumps(payload), encoding="utf-8")',
            "if first:",
            '    meta = root / "meta" / "repo-bad.csv"',
            '    os.rename(meta, meta.with_name(f"{meta.name}.bak"))',
            "    sys.exit(17)",
            "",
        ]
    )
    return "\n".join(lines)

DOWNLOADER = textwrap.dedent(
    """\
    import os
    import sys
    from pathlib import Path

    root = Path.cwd()
    cached = root / "tmp" / "repo-ok" / "sample.txt"
    cached.parent.mkdir(parents=True, exist_ok=True)
    if not cached.exists():
        cached.write_text("fetched once\\n", encoding="utf-8")
        print("downloaded repo-ok")
    else:
        print("reused repo-ok")

    marker = root / "state.txt"
    if not marker.exists():
        marker.write_text("failed-once\\n", encoding="utf-8")
        partial = root / "data" / "partial.txt"
        partial.parent.mkdir(parents=True, exist_ok=True)
        partial.write_text("partial\\n", encoding="utf-8")
        meta = root / "meta" / "repo-bad.csv"
        os.rename(meta, meta.with_name(f"{meta.name}.bak"))
        print("failed mapping repo-bad", file=sys.stderr)
        sys.exit(17)

    meta_text = (root / "meta" / "repo-bad.csv").read_text(encoding="utf-8")
    assert meta_text == "Id,FilePath\\n1,data/repo-bad.txt\\n", meta_text
    assert not (root / "meta" / "repo-bad.csv.bak").exists()
    assert not (root / "data").exists()
    out = root / "data" / "repo-ok.txt"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(cached.read_text(encoding="utf-8"), encoding="utf-8")
    print("completed retry")
    """
)


def init_fixture_repo(root, files, env):
    root.mkdir(parents=True)
    subprocess.run(["git", "init", "--quiet", root], check=True, env=env)
    for rel, content in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
    subprocess.run(["git", "add", "."], cwd=root, check=True, env=env)
    subprocess.run(["git", "commit", "--quiet", "-m", "fixture"], cwd=root, check=True, env=env)
    return subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, env=env).decode().strip()


class CredDataRetryTests(unittest.TestCase):
    def setUp(self):
        self.tempdir = tempfile.TemporaryDirectory()
        self.addCleanup(self.tempdir.cleanup)
        self.temp_root = Path(self.tempdir.name).resolve()
        self.repo = self.temp_root / "repo"
        self.cache = self.repo / ".orbit" / "tmp" / "redact-bench"
        self.cache.mkdir(parents=True)
        self.home = self.temp_root / "home"
        self.home.mkdir()
        self.tmp = self.temp_root / "tmp"
        self.tmp.mkdir()
        self.gitconfig = self.home / ".gitconfig"
        self.gitconfig.write_text("", encoding="utf-8")
        self.env = fixture_env(self.home, self.gitconfig, self.tmp, self.temp_root)
        env_patch = mock.patch.dict(os.environ, self.env, clear=True)
        env_patch.start()
        self.addCleanup(env_patch.stop)
        for attr, value in (("REPO", self.repo), ("CACHE", self.cache)):
            patch = mock.patch.object(bench, attr, value)
            patch.start()
            self.addCleanup(patch.stop)

    def make_creddata(self, downloader=DOWNLOADER):
        staging = self.cache / "creddata-staging"
        commit = init_fixture_repo(
            staging,
            {
                "download_data.py": downloader,
                "README.md": "pinned readme\n",
                "meta/repo-bad.csv": "Id,FilePath\n1,data/repo-bad.txt\n",
            },
            self.env,
        )
        root = self.cache / f"creddata-{commit}"
        staging.rename(root)
        patch = mock.patch.object(bench, "CRED_DATA", commit)
        patch.start()
        self.addCleanup(patch.stop)
        return root, commit

    def test_retry_recovers_metadata_rename_and_preserves_diagnostics(self):
        root, _ = self.make_creddata()
        log = self.cache / "creddata.log"

        with self.assertRaisesRegex(RuntimeError, "exited 17"):
            bench.creddata()

        self.assertTrue((root / "meta" / "repo-bad.csv.bak").is_file())
        self.assertFalse((root / "meta" / "repo-bad.csv").exists())
        self.assertFalse((root / ".bench-ready").exists())
        first_log = log.read_text(encoding="utf-8")
        self.assertIn("failed mapping repo-bad", first_log)
        self.assertIn("CredData downloader exited 17", first_log)
        self.assertIn("downloaded repo-ok", first_log)

        returned = bench.creddata()
        self.assertEqual(returned, root)
        self.assertTrue((root / ".bench-ready").exists())
        self.assertEqual(
            (root / "meta" / "repo-bad.csv").read_text(encoding="utf-8"),
            "Id,FilePath\n1,data/repo-bad.txt\n",
        )
        self.assertFalse((root / "meta" / "repo-bad.csv.bak").exists())
        self.assertEqual(
            (root / "tmp" / "repo-ok" / "sample.txt").read_text(encoding="utf-8"),
            "fetched once\n",
        )
        self.assertEqual(
            (root / "data" / "repo-ok.txt").read_text(encoding="utf-8"),
            "fetched once\n",
        )
        self.assertEqual(
            subprocess.check_output(
                ["git", "status", "--porcelain", "--untracked-files=no"], cwd=root, env=self.env
            ),
            b"",
        )

        combined_log = log.read_text(encoding="utf-8")
        self.assertIn("failed mapping repo-bad", combined_log)
        self.assertIn("CredData downloader exited 17", combined_log)
        self.assertIn("reused repo-ok", combined_log)
        self.assertIn("completed retry", combined_log)

        saved_dirs = list(self.cache.glob("creddata-incomplete-*"))
        self.assertEqual(len(saved_dirs), 1)
        self.assertEqual(
            (saved_dirs[0] / "meta" / "repo-bad.csv.bak").read_text(encoding="utf-8"),
            "Id,FilePath\n1,data/repo-bad.txt\n",
        )
        self.assertEqual(
            (saved_dirs[0] / "data" / "partial.txt").read_text(encoding="utf-8"),
            "partial\n",
        )
        self.assertIn(saved_dirs[0].name, combined_log)

    def test_retry_rejects_modified_metadata_in_place(self):
        root, _ = self.make_creddata()
        (root / "meta" / "repo-bad.csv").write_text("tampered\n", encoding="utf-8")

        with self.assertRaisesRegex(ValueError, "tracked files changed"):
            bench.creddata()

        self.assertEqual((root / "meta" / "repo-bad.csv").read_text(encoding="utf-8"), "tampered\n")
        self.assertEqual(list(self.cache.glob("creddata-incomplete-*")), [])

    def test_retry_rejects_deleted_metadata_without_bak(self):
        root, _ = self.make_creddata()
        (root / "meta" / "repo-bad.csv").unlink()

        with self.assertRaisesRegex(ValueError, "tracked files changed"):
            bench.creddata()

        self.assertFalse((root / "meta" / "repo-bad.csv").exists())
        self.assertEqual(list(self.cache.glob("creddata-incomplete-*")), [])

    def test_retry_rejects_non_metadata_rename(self):
        root, _ = self.make_creddata()
        (root / "README.md").rename(root / "README.md.bak")

        with self.assertRaisesRegex(ValueError, "tracked files changed"):
            bench.creddata()

        self.assertFalse((root / "README.md").exists())
        self.assertTrue((root / "README.md.bak").is_file())

    def test_retry_rejects_mixed_downloader_and_genuine_edit(self):
        root, _ = self.make_creddata()
        (root / "meta" / "repo-bad.csv").rename(root / "meta" / "repo-bad.csv.bak")
        (root / "download_data.py").write_text("# modified\n", encoding="utf-8")

        with self.assertRaisesRegex(ValueError, "tracked files changed"):
            bench.creddata()

        self.assertFalse((root / "meta" / "repo-bad.csv").exists())
        self.assertTrue((root / "meta" / "repo-bad.csv.bak").is_file())
        self.assertEqual((root / "download_data.py").read_text(encoding="utf-8"), "# modified\n")
        self.assertEqual(list(self.cache.glob("creddata-incomplete-*")), [])

    def test_retry_rejects_symlink_backup(self):
        root, _ = self.make_creddata()
        external = self.repo / "outside.csv"
        external.write_text("outside\n", encoding="utf-8")
        (root / "meta" / "repo-bad.csv").unlink()
        (root / "meta" / "repo-bad.csv.bak").symlink_to(external)

        with self.assertRaisesRegex(ValueError, "tracked files changed"):
            bench.creddata()

        self.assertFalse((root / "meta" / "repo-bad.csv").exists())
        self.assertTrue((root / "meta" / "repo-bad.csv.bak").is_symlink())
        self.assertEqual(list(self.cache.glob("creddata-incomplete-*")), [])

    def test_retry_rejects_staged_metadata_deletion(self):
        root, _ = self.make_creddata()
        (root / "meta" / "repo-bad.csv").rename(root / "meta" / "repo-bad.csv.bak")
        subprocess.run(
            ["git", "rm", "--cached", "--quiet", "meta/repo-bad.csv"],
            cwd=root,
            check=True,
            env=self.env,
        )

        with self.assertRaisesRegex(ValueError, "tracked files changed"):
            bench.creddata()

        self.assertFalse((root / "meta" / "repo-bad.csv").exists())
        self.assertTrue((root / "meta" / "repo-bad.csv.bak").is_file())
        self.assertEqual(list(self.cache.glob("creddata-incomplete-*")), [])

    def test_completed_creddata_rejects_metadata_rename(self):
        root, _ = self.make_creddata()
        (root / ".bench-ready").touch()
        (root / "meta" / "repo-bad.csv").rename(root / "meta" / "repo-bad.csv.bak")

        with self.assertRaisesRegex(ValueError, "tracked files changed"):
            bench.creddata()

        self.assertFalse((root / "meta" / "repo-bad.csv").exists())
        self.assertEqual(list(self.cache.glob("creddata-incomplete-*")), [])

    def test_checkout_still_rejects_metadata_rename(self):
        root, commit = self.make_creddata()
        (root / "meta" / "repo-bad.csv").rename(root / "meta" / "repo-bad.csv.bak")

        with self.assertRaisesRegex(ValueError, "tracked files changed"):
            bench.checkout("creddata", "https://example.invalid/creddata.git", commit)

        self.assertFalse((root / "meta" / "repo-bad.csv").exists())
        self.assertTrue((root / "meta" / "repo-bad.csv.bak").is_file())

    def test_retry_rejects_modified_other_checkout(self):
        other = self.cache / "orbit-staging"
        commit = init_fixture_repo(other, {"meta/repo-bad.csv": "a,b\n"}, self.env)
        target = self.cache / f"orbit-{commit}"
        other.rename(target)
        (target / "meta" / "repo-bad.csv").rename(target / "meta" / "repo-bad.csv.bak")

        with self.assertRaisesRegex(ValueError, "tracked files changed"):
            bench.checkout("orbit", "https://example.invalid/orbit.git", commit)

    def test_retry_recovers_nested_metadata_with_spaces(self):
        downloader = textwrap.dedent(
            """\
            import os
            import sys
            from pathlib import Path

            root = Path.cwd()
            marker = root / "state.txt"
            if not marker.exists():
                marker.write_text("failed\\n", encoding="utf-8")
                meta = root / "meta" / "nested dir" / "repo bad.csv"
                os.rename(meta, meta.with_name(f"{meta.name}.bak"))
                print("nested failure")
                sys.exit(2)

            assert (root / "meta" / "nested dir" / "repo bad.csv").is_file()
            assert not (root / "meta" / "nested dir" / "repo bad.csv.bak").exists()
            print("nested ok")
            """
        )
        staging = self.cache / "creddata-staging"
        commit = init_fixture_repo(
            staging,
            {
                "download_data.py": downloader,
                "meta/nested dir/repo bad.csv": "Id,FilePath\n1,data/a.txt\n",
            },
            self.env,
        )
        root = self.cache / f"creddata-{commit}"
        staging.rename(root)
        with mock.patch.object(bench, "CRED_DATA", commit):
            with self.assertRaisesRegex(RuntimeError, "exited 2"):
                bench.creddata()
            self.assertEqual(bench.creddata(), root)

        log_text = (self.cache / "creddata.log").read_text(encoding="utf-8")
        self.assertIn("nested failure", log_text)
        self.assertIn("CredData downloader exited 2", log_text)
        self.assertIn("nested ok", log_text)
        saved = list(self.cache.glob("creddata-incomplete-*"))
        self.assertEqual(len(saved), 1)
        self.assertTrue((saved[0] / "meta" / "nested dir" / "repo bad.csv.bak").is_file())

    def test_retry_preserves_log_without_metadata_mutation(self):
        downloader = textwrap.dedent(
            """\
            import sys
            from pathlib import Path

            marker = Path("state.txt")
            if not marker.exists():
                marker.write_text("failed\\n", encoding="utf-8")
                print("transient failure", file=sys.stderr)
                sys.exit(9)
            print("second attempt ok")
            """
        )
        self.make_creddata(downloader=downloader)

        with self.assertRaisesRegex(RuntimeError, "exited 9"):
            bench.creddata()
        bench.creddata()

        log_text = (self.cache / "creddata.log").read_text(encoding="utf-8")
        self.assertIn("transient failure", log_text)
        self.assertIn("CredData downloader exited 9", log_text)
        self.assertIn("second attempt ok", log_text)
        self.assertEqual(list(self.cache.glob("creddata-incomplete-*")), [])

    def test_retry_rejects_symlink_metadata_directory(self):
        root, _ = self.make_creddata()
        external = self.repo / "external-meta"
        external.mkdir()
        (root / "meta").rename(external / "original-meta")
        (root / "meta").symlink_to(external / "original-meta")
        (root / "meta" / "repo-bad.csv").rename(root / "meta" / "repo-bad.csv.bak")

        with self.assertRaisesRegex(ValueError, "tracked files changed"):
            bench.creddata()

        self.assertTrue((root / "meta").is_symlink())
        self.assertEqual(list(self.cache.glob("creddata-incomplete-*")), [])

    def expected_downloader_env(self):
        return {
            "HOME": str(self.home),
            "USERPROFILE": str(self.home),
            "XDG_CONFIG_HOME": str(self.home / ".config"),
            "TMPDIR": str(self.tmp),
            "GIT_CONFIG_GLOBAL": str(self.gitconfig),
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_ATTR_NOSYSTEM": "1",
            "GIT_TEMPLATE_DIR": "",
            "GIT_CEILING_DIRECTORIES": str(self.temp_root),
            "GIT_CONFIG_COUNT": "2",
            "GIT_CONFIG_KEY_0": "credential.helper",
            "GIT_CONFIG_VALUE_0": "",
            "GIT_CONFIG_KEY_1": "url.https://github.com/hidaxia/JApiDocs.git.insteadOf",
            "GIT_CONFIG_VALUE_1": "https://github.com/YeDaxia/JApiDocs",
        }

    def assert_env_probe_records(self, root, expect_sentinel_value_check=False):
        expected = self.expected_downloader_env()
        self.assertEqual(tuple(expected), EXPECTED_ENV_KEYS)
        expected_top_keys = {"values", "present"}
        if expect_sentinel_value_check:
            expected_top_keys.add("sentinel_value_present")
        for name in ("seen-env-1.json", "seen-env-2.json"):
            raw = (root / name).read_text(encoding="utf-8")
            seen = json.loads(raw)
            self.assertEqual(set(seen), expected_top_keys, f"{name}: top-level keys")
            self.assertEqual(seen["values"], expected, f"{name}: values")
            self.assertEqual(
                seen["present"],
                {key: False for key in FORBIDDEN_ENV_KEYS},
                f"{name}: present",
            )
            if expect_sentinel_value_check:
                self.assertIs(seen["sentinel_value_present"], False, f"{name}: sentinel value")
                self.assertNotIn(CALLER_SENTINEL_VALUE, raw, f"{name}: raw sentinel value")
                self.assertNotIn(CALLER_SENTINEL_KEY, seen["values"], f"{name}: sentinel key")

    def test_retry_downloader_receives_fixture_git_and_home_env(self):
        root, _ = self.make_creddata(downloader=env_probe_downloader())

        with self.assertRaisesRegex(RuntimeError, "exited 17"):
            bench.creddata()
        self.assertEqual(bench.creddata(), root)

        self.assert_env_probe_records(root)

    def test_retry_excludes_unrelated_caller_env_sentinel(self):
        caller_env = {
            **self.env,
            CALLER_SENTINEL_KEY: CALLER_SENTINEL_VALUE,
            "REDACT_BENCH_UNRELATED_VALUE_KEY": CALLER_SENTINEL_VALUE,
        }
        with mock.patch.dict(os.environ, caller_env, clear=True):
            isolated = fixture_env(self.home, self.gitconfig, self.tmp, self.temp_root)

        self.assertEqual(set(isolated), FIXTURE_ENV_KEYS)
        self.assertNotIn(CALLER_SENTINEL_KEY, isolated)
        self.assertNotIn("REDACT_BENCH_UNRELATED_VALUE_KEY", isolated)
        self.assertNotIn(CALLER_SENTINEL_VALUE, isolated.values())

        with mock.patch.dict(os.environ, isolated, clear=True):
            root, _ = self.make_creddata(
                downloader=env_probe_downloader(sentinel_value=CALLER_SENTINEL_VALUE)
            )
            with self.assertRaisesRegex(RuntimeError, "exited 17"):
                bench.creddata()
            self.assertEqual(bench.creddata(), root)

        self.assert_env_probe_records(root, expect_sentinel_value_check=True)
        log_text = (self.cache / "creddata.log").read_text(encoding="utf-8")
        self.assertNotIn(CALLER_SENTINEL_KEY, log_text)
        self.assertNotIn(CALLER_SENTINEL_VALUE, log_text)

    def test_retry_ignores_caller_git_and_home_config(self):
        caller_dir = self.tmp / "caller"
        caller_home = caller_dir / "home"
        caller_xdg = caller_dir / "xdg"
        (caller_xdg / "git").mkdir(parents=True)
        caller_home.mkdir(parents=True)
        attrs = caller_home / "gitattributes"
        attrs.write_text("*.csv working-tree-encoding=UTF-16LE\n", encoding="utf-8")
        caller_gitconfig = caller_home / ".gitconfig"
        caller_gitconfig.write_text(f"[core]\n\tattributesFile = {attrs.as_posix()}\n", encoding="utf-8")
        caller_system = caller_dir / "system-gitconfig"
        caller_system.write_text("[broken\n", encoding="utf-8")
        (caller_xdg / "git" / "config").write_text("[broken\n", encoding="utf-8")
        (caller_xdg / "git" / "attributes").write_text("*.csv working-tree-encoding=UTF-16LE\n", encoding="utf-8")

        def snapshot():
            return {
                path.relative_to(caller_dir).as_posix(): path.read_bytes()
                for path in caller_dir.rglob("*")
                if path.is_file()
            }

        before = snapshot()
        base_env = {
            key: value
            for key, value in self.env.items()
            if not key.startswith("GIT_") and not key.startswith("XDG_") and key != "HOME"
        }
        base_env["PYTHONDONTWRITEBYTECODE"] = "1"
        cases = (
            ("home_gitconfig_attributes", {"HOME": str(caller_home)}),
            (
                "explicit_env_and_poison_configs",
                {
                    "HOME": str(caller_home),
                    "XDG_CONFIG_HOME": str(caller_xdg),
                    "GIT_CONFIG_GLOBAL": str(caller_gitconfig),
                    "GIT_CONFIG_SYSTEM": str(caller_system),
                    "GIT_CONFIG_NOSYSTEM": "0",
                    "GIT_ATTR_NOSYSTEM": "0",
                    "GIT_ATTR_SOURCE": str(attrs),
                    "GIT_CONFIG_COUNT": "1",
                    "GIT_CONFIG_KEY_0": "core.attributesFile",
                    "GIT_CONFIG_VALUE_0": str(attrs),
                    "GIT_CONFIG_KEY_2": "core.attributesFile",
                    "GIT_CONFIG_VALUE_2": str(attrs),
                    "GIT_CONFIG_PARAMETERS": f"'core.attributesFile={attrs.as_posix()}'",
                    CALLER_SENTINEL_KEY: CALLER_SENTINEL_VALUE,
                },
            ),
        )
        targets = (
            "test_bench.CredDataRetryTests.test_retry_recovers_metadata_rename_and_preserves_diagnostics",
            "test_bench.CredDataRetryTests.test_retry_downloader_receives_fixture_git_and_home_env",
        )
        for label, overrides in cases:
            with self.subTest(case=label):
                result = subprocess.run(
                    [sys.executable, "-m", "unittest", *targets],
                    cwd=HERE,
                    env={**base_env, **overrides},
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(
                    result.returncode,
                    0,
                    f"{label} failed:\nstdout:\n{result.stdout}\nstderr:\n{result.stderr}",
                )
                self.assertNotIn("UTF-16LE", result.stderr)
                self.assertNotIn("bad config line", result.stderr)
                self.assertNotIn(CALLER_SENTINEL_VALUE, result.stdout)
                self.assertNotIn(CALLER_SENTINEL_VALUE, result.stderr)
                self.assertEqual(snapshot(), before)


if __name__ == "__main__":
    unittest.main()
