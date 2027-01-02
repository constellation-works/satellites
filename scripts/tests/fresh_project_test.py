"""Offline fixtures for the example checkers and the `fresh-project-test` recipe."""

import io
import os
import shutil
import signal
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
FRESH_PROJECT = ROOT / "scripts" / "tests" / "fresh_project.py"
EXAMPLES = ROOT / "scripts" / "tests" / "examples.py"
INVENTORY = ROOT / "scripts" / "tests" / "example_inventory.py"
MAKEFILE = ROOT / "Makefile"

STUB_CARGO = """\
#!/bin/sh
set -eu
if [ -n "${STUB_ARGS_FILE:-}" ]; then
    printf '%s\\n' "$@" > "$STUB_ARGS_FILE"
fi
if [ -n "${STUB_EXIT_CODE:-}" ]; then
    exit "$STUB_EXIT_CODE"
fi
target_dir=""
while [ "$#" -gt 0 ]; do
    if [ "$1" = "--target-dir" ]; then
        shift
        target_dir="$1"
    fi
    shift
done
test -n "$target_dir"
mkdir -p "$target_dir/package"
cp "$STUB_CRATE" "$target_dir/package/"
"""

STUB_PROJECT_CARGO = """\
#!/bin/sh
set -eu
case "$1:${3:-}" in
    metadata:*) exec "$REAL_CARGO" "$@" ;;
    add:--path) step=add-path ;;
    add:*) step=add-registry ;;
    check:*) step=check ;;
    *) exit 99 ;;
esac
printf '%s\\n' "$step" >> "$STUB_LOG"
if [ "$step" = "$STUB_FAIL_STEP" ]; then
    if [ -n "$STUB_DIAGNOSTIC" ]; then
        printf '%s\\n' "$STUB_DIAGNOSTIC" >&2
    fi
    if [ "$STUB_TERMINATE" = 1 ]; then
        kill -TERM "$$"
    fi
    exit 42
fi
if [ "$step" = check ] && [ -n "$STUB_EXAMPLE_NAME" ]; then
    test -f "$STUB_EXAMPLE_PATH"
    if [ -n "${STUB_HELPER_PATH:-}" ]; then
        test -f "$STUB_HELPER_PATH"
    fi
    expected=$(printf 'name = "%s"' "$STUB_EXAMPLE_NAME")
    while IFS= read -r line; do
        if [ "$line" = "$expected" ]; then
            exit 0
        fi
    done < Cargo.toml
    exit 98
fi
"""


def crate_files(name, version, manifest_tail, examples):
    manifest = (
        f'[package]\nname = "{name}"\nversion = "{version}"\nedition = "2024"\n'
        f"{manifest_tail}"
    ).encode("utf-8")
    return {
        "Cargo.toml": manifest,
        "src/lib.rs": b"",
        **{path: b"fn main() {}\n" for path in examples},
    }


def write_crate_archive(path, name, version, *, readme=None, manifest_tail="", examples=None,
                        contents=None):
    """Write a minimal `.crate` tarball with the given Cargo example layout."""
    stem = f"{name}-{version}"
    if examples is None:
        examples = ("examples/demo.rs",) if readme is not None else ()
    files = crate_files(name, version, manifest_tail, examples)
    if readme is not None:
        files["README.md"] = readme.encode("utf-8")
    if contents:
        for rel_name, payload in contents.items():
            files[rel_name] = payload.encode("utf-8") if isinstance(payload, str) else payload
    path.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(path, "w:gz") as archive:
        for rel_name, payload in files.items():
            info = tarfile.TarInfo(f"{stem}/{rel_name}")
            info.size = len(payload)
            archive.addfile(info, io.BytesIO(payload))


class FreshProjectTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.workspace = self.root / "workspace"
        (self.workspace / "scripts" / "tests").mkdir(parents=True)
        (self.workspace / "crates" / "demo").mkdir(parents=True)
        (self.workspace / "crates" / "demo" / "Cargo.toml").write_text(
            '[package]\nname = "demo"\nversion = "0.2.0"\nedition = "2024"\n',
            encoding="utf-8",
        )
        shutil.copy2(MAKEFILE, self.workspace / "Makefile")
        shutil.copy2(FRESH_PROJECT, self.workspace / "scripts" / "tests" / "fresh_project.py")
        shutil.copy2(INVENTORY, self.workspace / "scripts" / "tests")

        self.stub = self.root / "stub-cargo"
        self.stub.write_text(STUB_CARGO, encoding="utf-8")
        self.stub.chmod(self.stub.stat().st_mode | stat.S_IXUSR)

        self.crates = self.root / "crates"
        self.args_file = self.root / "cargo-args.txt"

    def run_make(self, crate_path, extra_env=None):
        env = {**os.environ, "STUB_CRATE": str(crate_path), "STUB_ARGS_FILE": str(self.args_file)}
        if extra_env:
            env.update(extra_env)
        return subprocess.run(
            ["make", "-C", str(self.workspace), "fresh-project-test", f"CARGO={self.stub}"],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )

    def run_project(self, *, failure="", diagnostic="", terminate=False, manifest_tail="",
                    examples=None, expected_name="", expected_path="", expected_helper_path="",
                    contents=None):
        with tempfile.TemporaryDirectory(dir=self.root) as scratch:
            project_root = Path(scratch)
            stub = project_root / "cargo"
            stub.write_text(STUB_PROJECT_CARGO, encoding="utf-8")
            stub.chmod(stub.stat().st_mode | stat.S_IXUSR)
            log = project_root / "cargo.log"
            log.touch()
            write_crate_archive(
                project_root / "demo-0.1.0.crate", "demo", "0.1.0",
                readme="cargo add demo registry-dependency\ncargo add later-dependency\n",
                manifest_tail=manifest_tail, examples=examples, contents=contents,
            )
            done = subprocess.run(
                [sys.executable, "-I", "-B", str(FRESH_PROJECT), str(project_root)],
                cwd=project_root,
                env={
                    "HOME": str(project_root),
                    "TMPDIR": str(project_root),
                    "PATH": str(project_root),
                    "STUB_LOG": str(log),
                    "STUB_FAIL_STEP": failure,
                    "STUB_DIAGNOSTIC": diagnostic,
                    "STUB_TERMINATE": "1" if terminate else "0",
                    "STUB_EXAMPLE_NAME": expected_name,
                    "STUB_EXAMPLE_PATH": expected_path,
                    "STUB_HELPER_PATH": expected_helper_path,
                    "REAL_CARGO": shutil.which("cargo"),
                    "RUSTUP_HOME": os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup")),
                },
                capture_output=True,
                text=True,
                check=False,
            )
            return done, log.read_text(encoding="utf-8").splitlines()

    def test_fresh_project_checks_cargo_example_names_and_layouts(self):
        for name, source, manifest_tail in (
            ("nested", "examples/nested/main.rs", ""),
            ("chosen", "examples/actual.rs",
             'autoexamples = false\n[[example]]\nname = "chosen"\npath = "examples/actual.rs"\n'),
        ):
            with self.subTest(name=name):
                done, calls = self.run_project(
                    manifest_tail=manifest_tail, examples=(source,),
                    expected_name=name, expected_path=source,
                )
                self.assertEqual(done.returncode, 0, done.stderr)
                self.assertEqual(
                    done.stdout, "fresh project: 1 examples of 1 packed crates compile\n"
                )
                self.assertEqual(calls, ["add-path", "add-registry", "add-registry", "check"])

    def test_fresh_project_copies_nested_example_companion_files(self):
        done, calls = self.run_project(
            examples=("examples/nested/main.rs", "examples/nested/helper.rs"),
            expected_name="nested", expected_path="examples/nested/main.rs",
            expected_helper_path="examples/nested/helper.rs",
        )
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout, "fresh project: 1 examples of 1 packed crates compile\n")
        self.assertEqual(calls, ["add-path", "add-registry", "add-registry", "check"])

    def test_fresh_project_compiles_multi_file_nested_example(self):
        """A packed nested example with a sibling module compiles as a reader builds it."""
        with tempfile.TemporaryDirectory(dir=self.root) as scratch:
            project_root = Path(scratch).resolve()
            write_crate_archive(
                project_root / "demo-0.1.0.crate", "demo", "0.1.0",
                examples=("examples/nested/main.rs", "examples/nested/helper.rs"),
                contents={
                    "src/lib.rs": "pub fn answer() -> u8 { 42 }\n",
                    "README.md": "cargo add demo\n",
                    "examples/nested/main.rs": (
                        "mod helper;\n"
                        "fn main() { assert_eq!(helper::value(), demo::answer()); }\n"
                    ),
                    "examples/nested/helper.rs": "pub fn value() -> u8 { 42 }\n",
                },
            )
            # A host CARGO_HOME (and stray CARGO_*/XDG_* vars) must not reach
            # the reader project: the decoy config breaks any cargo that reads it.
            decoy = self.root / "decoy-cargo-home"
            decoy.mkdir()
            (decoy / "config.toml").write_text(
                '[build]\nrustflags = ["--invalid-host-flag"]\n', encoding="utf-8"
            )
            decoy_before = {
                str(path.relative_to(decoy)): path.read_bytes()
                for path in sorted(decoy.rglob("*"))
                if path.is_file()
            }
            with mock.patch.dict(
                os.environ,
                {
                    "CARGO_HOME": str(decoy),
                    "CARGO_TARGET_DIR": str(decoy / "target"),
                    "RUSTFLAGS": "--invalid-host-flag",
                    "XDG_CACHE_HOME": str(decoy / "xdg-cache"),
                    "XDG_CONFIG_HOME": str(decoy / "xdg-config"),
                },
            ):
                done = subprocess.run(
                    [sys.executable, "-I", "-B", str(FRESH_PROJECT), str(project_root)],
                    cwd=project_root,
                    env={
                        "PATH": os.environ["PATH"],
                        "HOME": str(project_root),
                        "TMPDIR": str(project_root),
                        "CARGO_HOME": str(project_root / "cargo"),
                        "RUSTUP_HOME": os.environ.get(
                            "RUSTUP_HOME", str(Path.home() / ".rustup")
                        ),
                    },
                    capture_output=True, text=True, check=False,
                )
            decoy_after = {
                str(path.relative_to(decoy)): path.read_bytes()
                for path in sorted(decoy.rglob("*"))
                if path.is_file()
            }
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout, "fresh project: 1 examples of 1 packed crates compile\n")
        self.assertEqual(done.stderr, "")
        self.assertEqual(decoy_after, decoy_before)

    def test_fresh_project_rejects_examples_outside_examples_directory(self):
        source = "demo/entry.rs"
        done, calls = self.run_project(
            manifest_tail=f'[[example]]\nname = "custom"\npath = "{source}"\n',
            examples=(source,),
        )
        self.assertNotEqual(done.returncode, 0, done.stdout)
        self.assertIn(
            "demo: example custom has a source outside examples/: demo/entry.rs", done.stderr
        )
        self.assertEqual(calls, [])

    def test_script_rejects_silent_cargo_failures(self):
        steps = ["add-path", "add-registry", "add-registry", "check"]
        for failure, command, attempted in (
            ("add-path", "cargo add --quiet --path", steps[:1]),
            ("add-registry", "cargo add --quiet registry-dependency", steps[:2]),
            ("check", "cargo check --quiet --examples", steps),
        ):
            with self.subTest(failure=failure):
                done, calls = self.run_project(failure=failure)
                self.assertNotEqual(done.returncode, 0, done.stdout)
                self.assertEqual(done.stdout, "")
                self.assertIn(f"demo: {command}", done.stderr)
                self.assertIn("exit status 42", done.stderr)
                self.assertEqual(calls, attempted)

    def test_script_preserves_cargo_diagnostics(self):
        done, _calls = self.run_project(failure="check", diagnostic="example failed to compile")
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(done.stdout, "")
        self.assertIn("demo: cargo check --quiet --examples", done.stderr)
        self.assertIn("exit status 42", done.stderr)
        self.assertIn("example failed to compile", done.stderr)

    def test_script_reports_cargo_signal(self):
        done, _calls = self.run_project(failure="check", terminate=True)
        self.assertNotEqual(done.returncode, 0, done.stdout)
        self.assertEqual(done.stdout, "")
        self.assertIn("demo: cargo check --quiet --examples", done.stderr)
        self.assertIn(f"signal {signal.SIGTERM.value}", done.stderr)

    def test_script_reports_success_after_cargo_check(self):
        done, calls = self.run_project()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stderr, "")
        self.assertEqual(done.stdout, "fresh project: 1 examples of 1 packed crates compile\n")
        self.assertEqual(calls, ["add-path", "add-registry", "add-registry", "check"])

    def test_fresh_project_script_rejects_duplicate_versions(self):
        package_dir = self.root / "dup"
        write_crate_archive(package_dir / "demo-0.1.0.crate", "demo", "0.1.0")
        write_crate_archive(package_dir / "demo-0.2.0.crate", "demo", "0.2.0")
        done = subprocess.run(
            [sys.executable, "-I", "-B", str(FRESH_PROJECT), str(package_dir)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("two versions of demo", done.stderr)

    def test_succeeds_with_stale_archive_in_target_packages(self):
        stale = self.workspace / "target" / "packages" / "package" / "demo-0.1.0.crate"
        write_crate_archive(stale, "demo", "0.1.0")
        stale_bytes = stale.read_bytes()

        for version in ("0.2.0", "0.3.0"):
            new_crate = self.crates / f"demo-{version}.crate"
            write_crate_archive(new_crate, "demo", version)
            done = self.run_make(new_crate)
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertIn("fresh project: 0 examples of 1 packed crates compile", done.stdout)

            args = self.args_file.read_text(encoding="utf-8").splitlines()
            self.assertEqual(
                args[:5],
                ["package", "--workspace", "--locked", "--no-verify", "--allow-dirty"],
            )
            self.assertEqual(args[5], "--target-dir")
            self.assertTrue(args[6].startswith("target/packages/run."))
            self.assertEqual(list((self.workspace / "target" / "packages").glob("run.*")), [])

        self.assertEqual(stale.read_bytes(), stale_bytes)
        self.assertFalse((stale.parent / "demo-0.2.0.crate").exists())
        self.assertFalse((stale.parent / "demo-0.3.0.crate").exists())

    def test_cleans_up_run_directory_when_cargo_fails(self):
        new_crate = self.crates / "demo-0.2.0.crate"
        write_crate_archive(new_crate, "demo", "0.2.0")
        done = self.run_make(new_crate, extra_env={"STUB_EXIT_CODE": "42"})
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(list((self.workspace / "target" / "packages").glob("run.*")), [])


class ExamplesTest(unittest.TestCase):
    def run_examples(self, packages, run=(), left_out=(), with_variables=(), extra_with_tables=()):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            scripts = root / "scripts" / "tests"
            scripts.mkdir(parents=True)
            shutil.copy2(EXAMPLES, scripts)
            if extra_with_tables:
                with (scripts / EXAMPLES.name).open("a", encoding="utf-8") as examples_file:
                    for table_name, table_value in extra_with_tables:
                        examples_file.write(f"\n{table_name} = {table_value!r}\n")
            shutil.copy2(INVENTORY, scripts)
            (root / "Cargo.toml").write_text(
                '[workspace]\nresolver = "2"\nmembers = ["crates/*"]\n', encoding="utf-8"
            )
            for name, manifest_tail, paths in packages:
                for path, payload in crate_files(name, "0.1.0", manifest_tail, paths).items():
                    target = root / "crates" / name / path
                    target.parent.mkdir(parents=True, exist_ok=True)
                    target.write_bytes(payload)

            # Exercise the entry point with a fixture-sized RUN / LEFT_OUT policy.
            built = root / "built"
            built.mkdir()
            for _, name in run:
                program = built / name
                program.write_text("#!/bin/sh\nprintf 'fixture output\\n'\n", encoding="utf-8")
                program.chmod(0o700)
            entry = (
                "import runpy, sys; "
                "main = runpy.run_path(sys.argv.pop(1))['main']; "
                "namespace = main.__globals__; "
                f"namespace.update(RUN={dict.fromkeys(run, ([], '', 'fixture output'))!r}, "
                f"LEFT_OUT={set(left_out)!r}); "
                f"provided = {{'WITH_VARIABLES': {with_variables!r}}}; "
                "namespace.update({name: provided.get(name, ()) "
                "for name in tuple(namespace) if name.startswith('WITH_')}); main()"
            )
            return subprocess.run(
                [sys.executable, "-I", "-B", "-c", entry, str(scripts / EXAMPLES.name), str(built)],
                cwd=root,
                env={
                    "PATH": os.environ["PATH"],
                    "HOME": str(root),
                    "CARGO_HOME": str(root / "cargo"),
                    "RUSTUP_HOME": os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup")),
                },
                capture_output=True, text=True, check=False,
            )

    def test_runtime_inventory_runs_nested_and_explicit_examples_by_cargo_name(self):
        examples = (
            ("demo", '[[example]]\nname = "chosen"\npath = "demo/entry.rs"\n',
             ("examples/nested/main.rs", "demo/entry.rs", "examples/disabled.rs")),
        )
        done = self.run_examples(
            examples, run=(("demo", "nested"), ("demo", "chosen")), left_out=(("demo", "disabled"),)
        )
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout, "examples: 2 ran under 2 umasks\n")

    def test_run_examples_clears_extra_with_tables_from_copied_module(self):
        done = self.run_examples(
            (("demo", "", ("examples/demo.rs",)),),
            run=(("demo", "demo"),),
            extra_with_tables=(
                ("WITH_INPUT", (("missing", "tool_pair", {}, "fixture output"),)),
            ),
        )
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout, "examples: 1 ran under 2 umasks\n")

    def test_runtime_inventory_requires_an_entry_for_nested_and_explicit_examples(self):
        done = self.run_examples((
            ("demo", '[[example]]\nname = "chosen"\npath = "demo/entry.rs"\n',
             ("examples/nested/main.rs", "demo/entry.rs")),
        ))
        self.assertNotEqual(done.returncode, 0, done.stdout)
        self.assertIn("demo: nested is not named", done.stderr)
        self.assertIn("demo: chosen is not named", done.stderr)

    def test_runtime_inventory_rejects_with_variables_example_not_in_run(self):
        done = self.run_examples(
            (("demo", "", ("examples/demo.rs",)),),
            left_out=(("demo", "demo"),),
            with_variables=(("demo", "demo", {}, "fixture output"),),
        )
        self.assertNotEqual(done.returncode, 0, done.stdout)
        self.assertIn("demo: WITH_VARIABLES example demo is not in RUN", done.stderr)

    def test_runtime_inventory_rejects_duplicate_cargo_names(self):
        done = self.run_examples((
            ("first", "", ("examples/shared/main.rs",)),
            ("second", '[[example]]\nname = "shared"\npath = "demo/entry.rs"\n',
             ("demo/entry.rs",)),
        ), left_out=(("first", "shared"), ("second", "shared")))
        self.assertNotEqual(done.returncode, 0, done.stdout)
        self.assertIn("two examples are named shared", done.stderr)


if __name__ == "__main__":
    unittest.main()
