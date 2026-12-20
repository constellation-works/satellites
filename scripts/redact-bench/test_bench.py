"""Offline regression tests for redact-bench cache validation and CredData retry."""

import os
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

GIT_ENV = {
    **os.environ,
    "GIT_AUTHOR_NAME": "Fixture",
    "GIT_AUTHOR_EMAIL": "fixture@example.invalid",
    "GIT_COMMITTER_NAME": "Fixture",
    "GIT_COMMITTER_EMAIL": "fixture@example.invalid",
    "GIT_CONFIG_GLOBAL": "/dev/null",
    "GIT_CONFIG_NOSYSTEM": "1",
}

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


def init_fixture_repo(root, files):
    root.mkdir(parents=True)
    subprocess.run(["git", "init", "--quiet", root], check=True, env=GIT_ENV)
    for rel, content in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
    subprocess.run(["git", "add", "."], cwd=root, check=True, env=GIT_ENV)
    subprocess.run(["git", "commit", "--quiet", "-m", "fixture"], cwd=root, check=True, env=GIT_ENV)
    return subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, env=GIT_ENV).decode().strip()


class CredDataRetryTests(unittest.TestCase):
    def setUp(self):
        self.tempdir = tempfile.TemporaryDirectory()
        self.addCleanup(self.tempdir.cleanup)
        self.repo = Path(self.tempdir.name)
        self.cache = self.repo / ".orbit" / "tmp" / "redact-bench"
        self.cache.mkdir(parents=True)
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
                ["git", "status", "--porcelain", "--untracked-files=no"], cwd=root, env=GIT_ENV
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
        subprocess.run(["git", "rm", "--cached", "--quiet", "meta/repo-bad.csv"], cwd=root, check=True, env=GIT_ENV)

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
        commit = init_fixture_repo(other, {"meta/repo-bad.csv": "a,b\n"})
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


if __name__ == "__main__":
    unittest.main()
