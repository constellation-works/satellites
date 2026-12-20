"""Fetch pinned inputs, run the overlap benchmark, and write aggregate reports."""

import argparse
import fcntl
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tarfile
from collections import Counter
from functools import lru_cache
from pathlib import Path, PurePosixPath
from tempfile import mkdtemp

from driver import build_driver
from pins import CRED_DATA, EXCLUSIONS, PROJECTS, PYTHON, RELEASES, TOKENIZER
from report import render
from scan import scan_project, scan_reference, text_files
from score import Source, check_overlap, metrics, read_labels, token_efficiency

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
CACHE = REPO / ".orbit/tmp/redact-bench"


def output(command, cwd):
    return subprocess.check_output(command, cwd=cwd)


def checkout(name, url, sha):
    root = CACHE / f"{name}-{sha}"
    if not (root / ".git").is_dir():
        root.mkdir(exist_ok=True)
        subprocess.run(["git", "init", "--quiet", root], check=True)
    head = subprocess.run(["git", "rev-parse", "--verify", "HEAD"],
                          cwd=root, capture_output=True, text=True)
    if head.stdout.strip() != sha:
        subprocess.run(["git", "fetch", "--depth=1", url, sha], cwd=root, check=True)
        subprocess.run(["git", "checkout", "--quiet", "--detach", sha], cwd=root, check=True)
    if output(["git", "rev-parse", "HEAD"], root).decode().strip() != sha:
        raise ValueError(f"wrong revision in {root}")
    if output(["git", "status", "--porcelain", "--untracked-files=no"], root):
        raise ValueError(f"tracked files changed in the input cache: {root}")
    return root


def fetch_release(name):
    repo, tag, archive_name, digest = RELEASES[name]
    archive = CACHE / archive_name
    if not archive.exists():
        partial = archive.with_suffix(".part")
        url = f"https://github.com/{repo}/releases/download/{tag}/{archive_name}"
        subprocess.run(["curl", "-fLsS", "--retry", "2", "-o", partial, url], check=True)
        verify_archive(partial, digest)
        partial.rename(archive)
    verify_archive(archive, digest)
    # Extract only the named executable from the verified regular archive entry.
    binary = CACHE / name
    with tarfile.open(archive) as bundle, binary.open("wb") as dest:
        member = bundle.getmember(name)
        if not member.isfile():
            raise ValueError(f"expected a regular executable in {archive_name}")
        with bundle.extractfile(member) as source:
            shutil.copyfileobj(source, dest)
    binary.chmod(0o700)
    return binary


def verify_archive(path, digest):
    with path.open("rb") as stream:
        actual = hashlib.file_digest(stream, "sha256").hexdigest()
    if actual != digest:
        raise ValueError(f"release archive checksum mismatch: {path}")


def tracked_changes(root):
    raw = output(["git", "status", "--porcelain=v1", "-z", "--untracked-files=no"], root)
    entries = []
    parts = raw.split(b"\0")
    index = 0
    while index < len(parts) and parts[index]:
        entry = parts[index]
        status = os.fsdecode(entry[:2])
        path = os.fsdecode(entry[3:])
        entries.append((status, path))
        # Renames and copies carry a second NUL-terminated path.
        index += 2 if ("R" in status or "C" in status) else 1
    return entries


def recoverable_metadata_backups(root, changes):
    backups = []
    for status, rel in changes:
        if status != " D":
            return None
        path = PurePosixPath(rel)
        if (
            len(path.parts) < 2
            or path.parts[0] != "meta"
            or path.suffix != ".csv"
            or path.is_absolute()
            or ".." in path.parts
        ):
            return None
        target = root.joinpath(*path.parts)
        backup = target.with_name(f"{target.name}.bak")
        # Reject symlinked metadata directories, targets or backup files.
        if target.is_symlink() or any(
            entry.is_symlink()
            for entry in (backup, *backup.parents)
            if entry != root and root in entry.parents
        ):
            return None
        if not backup.is_file():
            return None
        backups.append((rel, backup))
    return backups


def recover_creddata_metadata(root):
    if not (root / ".git").is_dir() or (root / ".bench-ready").exists():
        return None
    head = subprocess.run(["git", "rev-parse", "--verify", "HEAD"],
                          cwd=root, capture_output=True, text=True)
    if head.returncode or head.stdout.strip() != CRED_DATA:
        return None
    backups = recoverable_metadata_backups(root, tracked_changes(root))
    if not backups:
        return None
    saved = Path(mkdtemp(prefix="creddata-incomplete-", dir=CACHE))
    for _, backup in backups:
        destination = saved / backup.relative_to(root)
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(backup, destination)
    subprocess.run(["git", "checkout", "--quiet", "HEAD", "--", *(rel for rel, _ in backups)],
                   cwd=root, check=True)
    for _, backup in backups:
        backup.unlink()
    return saved


def display_path(path):
    return path.relative_to(REPO) if path.is_relative_to(REPO) else path


def creddata():
    saved = recover_creddata_metadata(CACHE / f"creddata-{CRED_DATA}")
    root = checkout("creddata", "https://github.com/Samsung/CredData.git", CRED_DATA)
    ready = root / ".bench-ready"
    if not ready.exists():
        log = CACHE / "creddata.log"
        command = [sys.executable, "download_data.py", "--jobs", "2", "--noise", "0"]
        if (root / "data").exists():
            if saved is None:
                saved = Path(mkdtemp(prefix="creddata-incomplete-", dir=CACHE))
            # Preserve partial output from an interrupted downloader for diagnosis.
            (root / "data").rename(saved / "data")
        if saved is not None:
            print(f"Preserved incomplete CredData state in {display_path(saved)}", flush=True)
        print(f"Preparing CredData (progress in {display_path(log)})", flush=True)
        # The pinned snapshot names JApiDocs before its GitHub owner rename.
        # Keep the pinned commit and use the canonical HTTPS endpoint.
        env = {**os.environ, "GIT_TERMINAL_PROMPT": "0", "GIT_ALLOW_PROTOCOL": "https",
               "GIT_HTTP_LOW_SPEED_LIMIT": "1", "GIT_HTTP_LOW_SPEED_TIME": "90",
               "GIT_CONFIG_COUNT": "2",
               "GIT_CONFIG_KEY_0": "credential.helper", "GIT_CONFIG_VALUE_0": "",
               "GIT_CONFIG_KEY_1": "url.https://github.com/hidaxia/JApiDocs.git.insteadOf",
               "GIT_CONFIG_VALUE_1": "https://github.com/YeDaxia/JApiDocs"}
        mode = "ab" if log.exists() and log.stat().st_size > 0 else "wb"
        with log.open(mode) as stream:
            if mode == "ab":
                note = f" (preserved incomplete state in {saved.name})" if saved is not None else ""
                stream.write(f"\n--- Retrying CredData downloader{note} ---\n".encode())
                stream.flush()
            result = subprocess.run(command, cwd=root, stdout=stream, stderr=subprocess.STDOUT, env=env)
            if result.returncode:
                stream.write(f"\nCredData downloader exited {result.returncode}\n".encode())
        if result.returncode:
            raise RuntimeError(f"CredData downloader exited {result.returncode}; see {log}")
        ready.touch()
    return root


def stage_c3(root, checkouts):
    counts = Counter()
    for project, sha in PROJECTS.items():
        tree = checkouts.get(project, REPO)
        skip = set(EXCLUSIONS[project])
        entries = output(["git", "ls-tree", "-rz", "--full-tree", sha], tree)
        with subprocess.Popen(["git", "cat-file", "--batch"], cwd=tree,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as blobs:
            try:
                for record in entries.split(b"\0")[:-1]:
                    header, file = record.split(b"\t", 1)
                    mode, kind, object_id = header.split()
                    name = os.fsdecode(file)
                    if name in skip:
                        skip.remove(name)
                        continue
                    if kind != b"blob" or mode not in (b"100644", b"100755"):
                        continue
                    blobs.stdin.write(object_id + b"\n")
                    blobs.stdin.flush()
                    _, _, count = blobs.stdout.readline().split()
                    data = blobs.stdout.read(int(count))
                    if blobs.stdout.read(1) != b"\n":
                        raise ValueError("incomplete Git blob")
                    if b"\0" in data:
                        continue
                    try:
                        data.decode("utf-8")
                    except UnicodeDecodeError:
                        continue
                    path = root / project / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(data)
                    counts[project] += 1
            finally:
                blobs.stdin.close()
            if blobs.wait() or skip:
                raise ValueError(f"C3 input incomplete for {project}; missing fixture paths {sorted(skip)}")
    return counts


def build_projects(checkouts, temp):
    drivers = {}
    for name, upstream in checkouts.items():
        path = temp / name
        subprocess.run(
            ["git", "-c", "advice.detachedHead=false", "clone", "--quiet", "--shared", upstream, path],
            check=True,
        )
        drivers[name] = build_driver(name, path, CACHE / f"target-{name}", HERE / "driver.rs.in")
    return drivers


def analyze(corpus, root, tools, scratch, meta=None):
    paths = list(text_files(root))
    scratch.mkdir()
    user_dir = scratch / "home"
    user_dir.mkdir()
    # No inherited scanner settings, credentials or target repositories' home configuration.
    env = {"HOME": str(user_dir), "TMPDIR": str(scratch), "PATH": os.defpath,
           "LC_ALL": "C.UTF-8", "GOMAXPROCS": "2"}

    @lru_cache(maxsize=256)
    def source_for(path):
        return Source((root / path).read_bytes())

    labels = []
    split = None
    if meta is not None:
        import tiktoken

        rows = list(read_labels(meta, source_for))
        labels = [label for label, _ in rows]
        if not labels or not set(label.path for label in labels).issubset(paths):
            raise ValueError("the prepared CredData corpus does not cover its labelled files")
        split = token_efficiency(rows, source_for, tiktoken.get_encoding(TOKENIZER).encode_ordinary)

    counts, coverage = {}, {}
    for name, binary in tools.items():
        print(f"Scanning {corpus} with {name} ({len(paths):,} text files)", flush=True)
        if name in RELEASES:
            findings = set(scan_reference(name, binary, root, paths, source_for, scratch, env, coverage))
        else:
            findings = set(scan_project(binary, root, paths, env))
        counts[name] = metrics(labels, findings) if meta is not None else Counter(
            rule for _path, _span, rule in findings)
    return counts, split, len(paths), Counter(label.truth for label in labels), coverage


def run():
    if (platform.system(), platform.machine()) != ("Linux", "x86_64"):
        raise ValueError("redact-bench release archives are pinned for Linux x86_64")
    os.umask(0o077)
    CACHE.mkdir(parents=True, exist_ok=True)
    CACHE.chmod(0o700)
    with (CACHE / "lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if Path(sys.prefix) != CACHE / "python":
            child_python = CACHE / "python/bin/python"
            env = {**os.environ, "UV_CACHE_DIR": str(CACHE / "uv-cache"),
                   "UV_PYTHON_INSTALL_DIR": str(CACHE / "interpreters")}
            if not child_python.exists():
                subprocess.run(["uv", "venv", "--python", PYTHON, CACHE / "python"], env=env, check=True)
            actual = output([child_python, "-c", "import platform; print(platform.python_version())"], REPO)
            if actual.decode().strip() != PYTHON:
                raise ValueError(f"benchmark requires Python {PYTHON}; inspect {child_python}")
            subprocess.run(["uv", "pip", "sync", "--require-hashes", "--only-binary", ":all:",
                            "--python", child_python, HERE / "requirements.txt"], env=env, check=True)
            lock.close()
            subprocess.run([child_python, __file__], check=True)
            return

        # tiktoken verifies the embedded SHA-256 pin when it loads the vocabulary.
        os.environ["TIKTOKEN_CACHE_DIR"] = str(CACHE / "tiktoken")
        releases = {name: fetch_release(name) for name in RELEASES}
        checkouts = {
            name: checkout(name, f"https://github.com/constellation-works/{name}.git", sha)
            for name, sha in PROJECTS.items() if name != "satellites"
        }
        cred = creddata()
        temp = Path(mkdtemp(prefix="run-", dir=CACHE))
        tools = {**build_projects(checkouts, temp), **releases}

        labelled = temp / "labelled"
        for name in text_files(cred / "data"):
            destination = labelled / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(cred / "data" / name, destination)
        c1, split, c1_files, labels, c1_coverage = analyze("C1", labelled, tools, temp / "c1-scan", cred / "meta")
        clean = temp / "clean"
        satellites = PROJECTS["satellites"]
        if subprocess.run(["git", "cat-file", "-e", f"{satellites}^{{commit}}"], cwd=REPO,
                          capture_output=True).returncode:
            checkouts["satellites"] = checkout(
                "satellites", "https://github.com/constellation-works/satellites.git", satellites)
        c3_files = stage_c3(clean, checkouts)
        c3, _, c3_total, _, c3_coverage = analyze("C3", clean, tools, temp / "c3-scan")
        if c3_total != sum(c3_files.values()):
            raise ValueError("scanner input list does not cover the staged C3 corpus")
        files = {"C1": c1_files, "C3": c3_files}
        compilers = {
            name: output(["rustc", "--version"], temp / name).decode().strip()
            for name in PROJECTS if name != "satellites"
        }
        coverage = {"C1": c1_coverage, "C3": c3_coverage}
        markdown = render(c1, c3, split, files, labels, compilers, coverage)
        data = json.dumps({"c1": c1, "c3": c3, "token_efficiency": split,
                           "files": files, "labels": labels, "coverage": coverage}, indent=2, sort_keys=True)
        for name, content in {"benchmark.md": markdown, "results.json": data + "\n"}.items():
            partial = temp / name
            partial.write_text(content, encoding="utf-8")
            partial.replace(CACHE / name)
        print(f"Report written to {(CACHE / 'benchmark.md').relative_to(REPO)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", help="run the scorer fixtures without fetching inputs")
    args = parser.parse_args()
    check_overlap()
    print("Overlap and coordinate fixtures passed", flush=True)
    if not args.self_test:
        run()


if __name__ == "__main__":
    main()
