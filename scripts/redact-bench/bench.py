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
from pathlib import Path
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


def creddata():
    root = checkout("creddata", "https://github.com/Samsung/CredData.git", CRED_DATA)
    ready = root / ".bench-ready"
    if not ready.exists():
        log = CACHE / "creddata.log"
        command = [sys.executable, "download_data.py", "--jobs", "2", "--noise", "0"]
        if (root / "data").exists():
            # Preserve partial output from an interrupted downloader for diagnosis.
            (root / "data").rename(Path(mkdtemp(prefix="creddata-incomplete-", dir=CACHE)) / "data")
        print(f"Preparing CredData (progress in {log.relative_to(REPO)})", flush=True)
        # The pinned snapshot names JApiDocs before its GitHub owner rename.
        # Keep the pinned commit and use the canonical HTTPS endpoint.
        env = {**os.environ, "GIT_TERMINAL_PROMPT": "0", "GIT_ALLOW_PROTOCOL": "https",
               "GIT_HTTP_LOW_SPEED_LIMIT": "1", "GIT_HTTP_LOW_SPEED_TIME": "90",
               "GIT_CONFIG_COUNT": "2",
               "GIT_CONFIG_KEY_0": "credential.helper", "GIT_CONFIG_VALUE_0": "",
               "GIT_CONFIG_KEY_1": "url.https://github.com/hidaxia/JApiDocs.git.insteadOf",
               "GIT_CONFIG_VALUE_1": "https://github.com/YeDaxia/JApiDocs"}
        with log.open("wb") as stream:
            result = subprocess.run(command, cwd=root, stdout=stream, stderr=subprocess.STDOUT, env=env)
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
