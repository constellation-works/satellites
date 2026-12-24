# cw-testkit

Test isolation for command-line tools: a test runs a program in its own temporary directory,
with a cleared environment. `cw-testkit` is a dev-dependency that gives each test:

- **`TempRoot`** — a private (`0700`) temporary directory holding a `home/`, a `bin/` for fake
  programs and the application's data root (`root/`, left for the program to create). It is
  parameterised by the application's environment prefix: `TempRoot::new("MYAPP")` points
  `MYAPP_ROOT` at it. The root, `home/` and `bin/` are set to `0700` explicitly after they are
  made, so a restrictive umask (`0277` or `0477`, say) cannot leave them narrower. On Unix the
  system temporary directory (resolved once, against the current directory if relative) must
  belong to root or the effective user, even when private. Group or other write access
  also requires the sticky bit, as on `/tmp`. Beyond that check the directory itself is
  trusted: its ancestors and any link in its path are used as given, and a process that can
  swap them can swap the root too. A temporary directory whose path, as given or resolved,
  contains the `PATH` separator (`:` on Unix, which a `TMPDIR` can carry; `;` on Windows, from
  `TMP` or `TEMP`) is refused with an error naming the path before anything is created,
  because it would split the child's `PATH` and git ceiling list. Drop removes it
  best-effort and ignores a failure; `close()` removes it and returns the error.
- **`TempRoot::command`** — a `std::process::Command` run in the temp root, whose environment
  is cleared, then given only `HOME`, `PATH` (the temp root's `bin/`, then `/usr/bin:/bin`),
  `<APP>_ROOT` and `GIT_CEILING_DIRECTORIES` (the temp root's parent, so git never discovers a
  repository above the fixture, even when the system temporary directory is inside one). The
  test adds whatever else it names; nothing else is inherited, so a developer's exported
  variables, colour settings, real data root or surrounding checkout never reach the program
  under test.
  The child still sees git's system configuration, the system temporary directory and the
  system XDG directories. A test closes each with `.env(...)`: `GIT_CONFIG_NOSYSTEM=1`,
  `TMPDIR` set to a directory it makes in the root, and `XDG_CONFIG_DIRS` and `XDG_DATA_DIRS`
  likewise. On Windows `PATH` holds only `bin/`, and the system variables are cleared.
- **`Goldens`** — compares output with a file under the test's `goldens/` folder. With
  `UPDATE_GOLDENS=1` it rewrites the file instead. A mismatch is an error naming the file and
  the variable, so a test can collect every stale golden before failing. A golden is never read
  or written through a symbolic link, the goldens folder itself included, so an update cannot
  write outside the folder. A golden that exists and is not a regular file is an error. The
  folder is part of the checkout and trusted: links are checked before the access, not during
  it, an update writes the file in place (repair an interrupted one from git), and an empty
  folder name means the current directory.
  `redact_timestamps` replaces RFC 3339 timestamps with `<timestamp>` first, so the clock
  never makes a golden stale.

The crate is synchronous and has no unsafe code. It stands alone: it depends on no other kit
crate, so its `thiserror` `Error` has no `kind()`; its errors only ever end a test.

## Usage

```toml
[dev-dependencies]
cw-testkit = "0.1"
```

```rust,no_run
use cw_testkit::{Goldens, TempRoot, redact_timestamps};

#[test]
fn list_matches_its_golden() {
    let root = TempRoot::new("MYAPP").expect("temp root");
    let out = root
        .command(env!("CARGO_BIN_EXE_myapp"))
        .args(["list"])
        .env("MYAPP_LOG", "off")
        .output()
        .expect("run myapp");
    let text = String::from_utf8(out.stdout).expect("utf-8");

    let goldens = Goldens::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/goldens"));
    goldens.assert("list.txt", &redact_timestamps(&text));
}
```

After an intended output change, regenerate and review the diff as a contract change:

```sh
UPDATE_GOLDENS=1 cargo test
```

`examples/isolated_child.rs` runs a child in an isolated environment and checks its output
against a golden: `cargo run -p cw-testkit --example isolated_child`.

In a project of your own, add what it uses and copy the file to `examples/`:

```sh
cargo add cw-testkit
```

## The hostile-environment script

`scripts/hostile-env-test.sh` in this repository runs a whole suite under a read-only decoy
`HOME` and `XDG_*` tree, the system search paths included (with a git config whose hooks
leave a marker), and a `TMPDIR` (owner-only, `0700`, whatever the umask) whose path has a
space and a non-ASCII letter. It also runs the command in a subshell with `umask 0002`,
independently of the caller's umask, so a fixture that relies on the caller's mask to keep
newly created paths private gets no such stripping here beyond the other-write bit: `0002`
clears only that bit (`0002`, not the group-write bit `0020`), so every other bit in the
requested mode survives — the created mode is the requested mode with other-write cleared.
Requested group-write therefore survives whenever the requested or default mode includes
it: a file requested as `0644` is `0644` here (exposed for reading by group and other but
not group-writable, as requested, where a caller mask of `0077` would have made it
`0600`), a file requested as `0664` stays `0664` and comes out group-writable, and a
directory created with `0777` is `0775` here — other-write cleared, group-write kept. That
group-writable outcome happens here rather than only on a developer host whose umask
is `0002`. The runner itself does not inspect the modes of
anything created under `TMPDIR`: it checks only that the suite passed, no hook ran, the
home is unchanged and `TMPDIR` is empty afterwards. Detecting unsafe permissions within
`TMPDIR` — a group-writable ancestor, say — is the suite's or its fixture APIs' job; for
example, `TempRoot` refuses a replaceable temporary parent and sets its root, `home/` and
`bin/` to `0700` explicitly. A plain read of the decoys is not detected; it only finds
decoys instead of the developer's files. Copy it into a project and pass the suite's
command:

```sh
scripts/hostile-env-test.sh cargo test --workspace --locked
```

## License

MIT.
