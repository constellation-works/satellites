---
title: cw-git — Design
owner: claude
created_date: 2026-11-30
updated_date: 2026-12-27
status: Accepted
feature: cw-git
doc_role: design
summary: What a cw-git crate owns, the fixed rules every git child runs under, its API, what stays with each tool, and the order canon, nebula and orbit would take it.
---

# cw-git — Design

Approved by the operator on 2026-11-30 and implemented in [`cw-git`](../../../crates/cw-git/). The reasons are in the [overview](1_overview.md), and the choices in the [decisions](4_decisions.md). Facts about canon, nebula and orbit were read from each tool's `agent-main` on 2026-11-30; the counts for orbit are approximate.

## 1. What the crate owns

`cw-git` owns running the `git` program for one repository and reading what it prints: the child's arguments and environment, the bounded run, and readers for the output formats two or more tools need. It is mechanism ([STD-02](../../standards/STD-02-architecture-and-errors/STD-02.md) §R4). It knows no tool's records, file names or rules, and it links no git library.

It imports `cw-base`, for the error kind, and `cw-supervise`, for the run. It reads no environment and discovers no root (§R3): the repository root, the search path and any variables are values the caller hands in.

It does not read or write a working-tree file itself. Whatever touches the working tree does so because a git subcommand the caller named did it.

## 2. The rules every child runs under

These hold for every call, in both profiles. A caller cannot turn one off.

| Rule | How |
| --- | --- |
| The repository is the one the caller named | `git -C <root>`; the variables `git rev-parse --local-env-vars` lists, and `GIT_CONFIG_KEY_*` and `GIT_CONFIG_VALUE_*`, never reach the child |
| Discovery stops at a ceiling | `GIT_CEILING_DIRECTORIES` is set on every child. The default is the root's parent, so repository-dependent calls starting outside a repository cannot fall through to an outer one |
| The runner disables Git terminal authentication prompts | `GIT_TERMINAL_PROMPT=0`, `--no-pager` and standard input supplied by the call or set to EOF. Custom calls must choose non-interactive options. |
| The child is bounded | its own process group, a deadline, capped output and a final group-sweep attempt if a child is spawned, provided by `cw-supervise`. A pre-spawn interruption or error has no group to sweep; an attempted sweep may remain unverified ([STD-03](../../standards/STD-03-concurrency-and-process-safety/STD-03.md) §R11 to §R15) |
| The outcome is the exit code | The crate decides nothing from text git writes for people. Standard error is kept for the error message only |

### 2.1 The sealed profile

For a read whose answer must depend on the repository's objects alone. It is canon's module as built, plus four config pins.

- The environment is cleared. The child gets the search path the caller hands in, and nothing else of the caller's.
- No system or global config and no system attributes: `GIT_CONFIG_NOSYSTEM=1`, `GIT_ATTR_NOSYSTEM=1`, `GIT_CONFIG_GLOBAL=/dev/null`.
- No replace objects and no fetch of a missing object: `GIT_NO_REPLACE_OBJECTS=1`, `GIT_NO_LAZY_FETCH=1`.
- `LC_ALL=C`.
- New with the crate: `-c core.hooksPath=/dev/null`, `-c core.fsmonitor=false`, `-c protocol.allow=never` and `-c log.showSignature=false`. The repository's own config file is still read, because git has no switch to ignore it. An empty `GIT_ALLOW_PROTOCOL` also blocks per-protocol config overrides. For custom calls, review the helper programs the subcommand can invoke (section 12).

### 2.2 The operator profile

For an action taken as the operator, such as a commit to their repository. It is nebula's posture.

- The child gets the variables the caller hands in, less the repository variables of section 2. Their config, identity, signing, hooks and credential helpers apply.
- The locale is left alone. When a call adds paths or pathspecs, the builder controls their interpretation and removes the four Git pathspec variables.
- The caller drops its own override variables before handing the rest over ([STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R11); `cw_supervise::env::Allow` already does that.

STD-05 §R10 asks for an allowlist for a child that is not fully trusted. The operator's git, running the operator's hooks, is as trusted as their shell, and a hook may need any variable. nebula's code states the same reading. The operator confirmed this reading on 2026-11-30 ([decisions](4_decisions.md#the-operator-profile-passes-the-environment-through)).

## 3. A call

```rust
pub struct Call { /* private */ }

impl Call {
    /// One run of `git <subcommand>`.
    pub fn new(subcommand: &'static str) -> Self;
    /// An option or a fixed word, written in source: `"-z"`, `"--quiet"`, `"HEAD"`.
    pub fn flag(self, flag: &'static str) -> Self;
    /// An option with a value from input: `("--format", f)` or `("-m", message)`.
    pub fn value(self, flag: &'static str, value: impl Into<OsString>) -> Self;
    /// A revision or ref name from input.
    pub fn rev(self, rev: &Rev) -> Self;
    /// An operand that is neither a revision nor a path in the tree.
    pub fn operand(self, value: impl Into<OsString>) -> Self;
    /// A path from input, matched literally.
    pub fn path(self, path: impl Into<OsString>) -> Self;
    /// A pathspec with magic, written in source: `":(exclude).pending"`.
    pub fn pathspec(self, pathspec: &'static str) -> Self;
    /// Bytes for the child's standard input.
    pub fn stdin(self, bytes: impl Into<Vec<u8>>) -> Self;
    /// The exit codes that are answers. Default: `&[0]`.
    pub fn exits(self, codes: &'static [i32]) -> Self;
    /// This call's deadline, in place of the repository's.
    pub fn deadline(self, deadline: Duration) -> Self;
    /// The most bytes of standard output. Default: 1 MiB.
    pub fn stdout_cap(self, bytes: usize) -> Self;
}

pub struct Rev { /* private */ }

impl Rev {
    /// Refuses an empty string, a leading `-`, a NUL and a newline.
    pub fn new(rev: &str) -> Result<Self, Error>;
}
```

The builder exists so that the kind of each argument is fixed where it is written:

- **An option is written in source.** `flag`, `pathspec` and the name in `value` take `&'static str`, so no string read at run time can become an option.
- **A value stays a value.** `value` writes a long option as one argument, `--format=<value>`, and a short one as two, `-m` then the value. Either way git cannot read the value as another option.
- **A revision cannot be an option.** `Rev::new` refuses a leading `-`. That is canon's rule, kept. `--end-of-options` is not relied on, because not every subcommand accepts it.
- **A non-path operand stays a non-path operand.** `operand` is for a value the subcommand interprets by its own rules, such as a remote URL or refspec. It is passed unchanged after `--`; it is not made into a literal path or a source-written pathspec.
- **A path from input matches itself only.** Paths are written after `--`. A call with paths and no source-written pathspec runs under `--literal-pathspecs`; with one, each input path is written as `:(literal)<path>`. So a path with `*` or a leading `:` names one file.
- **No global option.** A call has no way to pass `-c`, `--git-dir`, `--exec-path` or `-C`. The pins of section 2.1 belong to the profile.

`Git::command` starts its arguments with `--no-pager -C <root>`, then appends the profile's options. When the call has input paths but no source-written pathspec, it adds `--literal-pathspecs` before the subcommand; without input paths, or when any source-written pathspec is present, it omits that option. It then writes the subcommand, flags and values in the order given, and revisions. It adds `--` when the call has any non-path operands, input paths, or source-written pathspecs, and omits it when it has none of the three. After `--`, it writes non-path operands in their insertion order, then literal paths and source-written pathspecs in their original insertion order. A non-path operand is passed unchanged for the subcommand to interpret. For paths, a call with no source-written pathspec runs under `--literal-pathspecs`; in a mixed call, each input path is written as `:(literal)<path>` and each source-written pathspec is passed through unchanged.

## 4. Running

```rust
pub struct Git { /* private */ }

impl Git {
    /// A sealed repository at `root`, with `git` found on `search_path`.
    pub fn sealed(root: impl Into<PathBuf>, search_path: Option<OsString>) -> Self;
    /// The operator's repository at `root`, with the variables the caller captured.
    pub fn operator<I>(root: impl Into<PathBuf>, vars: I) -> Self
    where
        I: IntoIterator<Item = (OsString, OsString)>;
    /// Where discovery stops. Default: the root's parent.
    pub fn ceiling(self, dir: impl Into<PathBuf>) -> Self;
    /// The deadline of a call that names none. Default: 60 s.
    pub fn deadline(self, deadline: Duration) -> Self;
    /// The wait between the polite and the forced stop. Default: `cw-supervise`'s.
    pub fn grace(self, grace: Duration) -> Self;

    /// Run `call` and return its reply.
    pub fn run(&self, call: &Call) -> Result<Reply, Error>;
    /// The child `run` would start, not started: its arguments and environment.
    pub fn command(&self, call: &Call) -> Command;
}

#[non_exhaustive]
pub struct Reply {
    /// The exit code, one of the call's `exits`.
    pub code: i32,
    /// Standard output, whole.
    pub stdout: Vec<u8>,
}
```

- **`ceiling`** is for a root that is a directory inside a larger repository, which nebula allows. Give a physically resolved absolute root and a physically resolved ancestor as the ceiling. Git parses the ceiling as a colon-separated list, so a ceiling containing a colon is refused.
- **`run`** returns a reply only for an exit code the call listed. A probe such as `diff --cached --quiet` lists `&[0, 1]` and reads the code. Any other code, a signal, a timeout or output past the cap is an error (section 6). Standard output is never returned cut: past its cap the child is stopped.
- **`command`** is for a program with a supervisor of its own. It gets the arguments and environment the crate would use and stdin set to EOF. The caller supplies any input bytes and applies its own deadline, caps, process group and exit-code policy. orbit's supervisor runs children inside a sandbox and can cancel them, which `cw-supervise` does not do. Without `command`, orbit could not take the crate's rules at all.
- **`Reply` is `#[non_exhaustive]`.** A caller cannot build one with a struct literal, since only a call makes it. It reads the fields as usual (`reply.code`, `reply.stdout`). A pattern that destructures it names the fields it uses and ends with `..`, as in `let Reply { code, .. } = reply;`. A compatible release may add a field, which is not a breaking change.

## 5. Object reads

Three typed reads, each needed by two tools today: canon for vendoring, nebula for its history and its migration check.

```rust
impl Git {
    /// The full id of the commit `rev` names.
    pub fn commit(&self, rev: &Rev) -> Result<ObjectId, Error>;
    /// Every entry beneath `dir` (`""` for the root) at `commit`, recursively.
    pub fn entries(&self, commit: &ObjectId, dir: &str) -> Result<Vec<Entry>, Error>;
    /// `entries` with a caller-set cap on the bytes of `ls-tree` output.
    pub fn entries_limited(&self, commit: &ObjectId, dir: &str, cap: u64) -> Result<Vec<Entry>, Error>;
    /// The one entry at `path`, without descending. `None` when absent.
    pub fn entry(&self, commit: &ObjectId, path: &str) -> Result<Option<Entry>, Error>;
    /// The bytes of each blob, in order. Refuses when together they pass `limit`.
    pub fn blobs(&self, objects: &[ObjectId], limit: u64) -> Result<Vec<Vec<u8>>, Error>;
}

#[non_exhaustive]
pub struct Entry {
    /// The path beneath `dir`, as git stores it: bytes, not always UTF-8.
    pub path: Vec<u8>,
    pub kind: EntryKind,
    pub object: ObjectId,
    /// The blob's size. `None` for a submodule.
    pub size: Option<u64>,
}

pub enum EntryKind { File, Executable, Link, Submodule }
```

- `Entry` is `#[non_exhaustive]`, as `Reply` is (section 4). A caller reads its fields, and a pattern that destructures it ends with `..`. Only a read makes one, so a caller cannot build one.
- `commit` is `rev-parse --verify --quiet <rev>^{commit}`. Exit 1 is `Error::RevUnknown`. The reply must be 40 or 64 hex digits.
- `entries` is `ls-tree -r -z --long --full-tree`, with the directory as a literal path. A name with a tab or a newline is read whole. A directory that names a file is `Error::NotDirectory`, as is a directory with a `.` or `..` component, an empty component or a leading `/` (trailing slashes aside, and `""` for the root excepted): that path cannot name a tree directory and is refused before Git starts. An empty list means no entries matched. Ordinary commits omit empty directories, but plumbing commands can create an empty tree.
- `entries_limited` sets the cap on `ls-tree` output; `entries` delegates to it with 1 MiB. A listing past the cap is `Error::TooLarge { limit, .. }`, with `limit` the cap in bytes of output. The cap bounds the listing, not the sizes of the blobs it names.
- `entry` is a non-recursive `ls-tree -z --long --full-tree`, with the path as a literal path, read by the same record parser as `entries`. A file, executable, link or submodule is `Some(Entry)`, with `Entry::path` from the tree root. An absent path is `None`. A directory is `Error::NotFile`; the root (`""`) and any path with a `.` or `..` component, an empty component or a leading `/` are refused as `Error::NotFile` before Git starts. A trailing slash names a directory only, so a file at `path/` is absent. A reply that names a different path than the one asked for is `Error::Unreadable`, except on macOS, where Git may respell a non-ASCII path and the check is skipped. `Entry` and `EntryKind` stay "one non-directory entry".
- In both reads an unknown mode or object type is `Error::Unreadable` (fail closed; the caller maps it), and a `BAD` size on a file or link means the object is missing: `Error::ObjectMissing`.
- `blobs` is one `cat-file --batch`. Each header is checked against the id asked for; a missing object is `Error::ObjectMissing`; anything that is not a blob is `Error::Unreadable`.
- `entries` reports sizes and reads no blob, so a caller checks its own size limits before it calls `blobs`. canon's order of work is kept: sizes are checked before bytes are read.

The crate reports what git stores. It does not judge names: a tree can hold `..`, `.git` or a backslash, and what a tool accepts is that tool's rule (section 8).

A fourth typed read joins the crate when two tools need the same output read the same way. One tool's log format or status rule stays with that tool, on `run`.

## 6. Errors

One enum, with a kind for each variant, as `cw-fs` and `cw-sqlite` do. The adopter gives each its stable code.

| Variant | When | Kind |
| --- | --- | --- |
| `RevInvalid { rev, .. }` | `Rev::new` refused it | `Refused` |
| `RevUnknown { rev, .. }` | it names no commit | `NotFound` |
| `NotDirectory { path, .. }` | `entries`/`entries_limited` was given a file, or a path that cannot name a tree directory (a `.` or `..` component, an empty component or a leading `/`; refused before Git starts) | `Refused` |
| `NotFile { path, .. }` | `entry` was given a directory or the root (`""`), or a path that cannot name a tree entry (a `.` or `..` component, an empty component or a leading `/`; refused before Git starts) | `Refused` |
| `ObjectMissing { object, .. }` | not in the repository: a shallow or partial clone, or a pruned object | `NotFound` |
| `TooLarge { limit, .. }` | `blobs` past its limit, or a listing past its cap | `Refused` |
| `Unavailable(cw_supervise::Error)` | `git` could not be started | `Config` |
| `Failed { call, code, stderr, .. }` | an exit code the call did not list, or a signal | `Io` |
| `TimedOut { call, deadline, .. }` | the deadline passed | `Io` |
| `Interrupted { call, signal, .. }` | the supervisor returned `End::Interrupted` | `Io` |
| `OutputLimit { call, .. }` | standard output passed its cap | `Io` |
| `Unreadable { call, .. }` | git printed something the reader cannot read, including an `entry` reply naming a different path than asked for (except a respelled non-ASCII path on macOS) | `Internal` |

`Error` itself is exhaustive. A program that matches every variant gets a compile error when one is added, and that is meant to happen. Each variant with named fields is `#[non_exhaustive]`, so a caller names the fields it uses and ends the pattern with `..`, as in `Error::NotDirectory { path, .. }`. A compatible release may add a field to such a variant. A caller cannot build one with a struct literal, so a test that needs a rare one brings the situation about in a real repository. `Unavailable` is a tuple variant with no named field and is not marked; a caller matches it as `Error::Unavailable(_)`.

`Failed` carries standard error capped at 64 KiB and marked when cut (STD-03 §R15). A failed commit hook's output is in it, which is what the operator needs to see. `call` is the subcommand, never the arguments, so no message or path from input lands in an error by accident.

## 7. Test support

Behind a `test-support` feature, as `cw-sqlite` has: a repository in a temporary root, with a fixed identity, no signing, a fixed default branch and no system or global config, plus `git(args)` and `commit_all(message)` for a test's setup. The crate's own tests need it. canon, nebula and orbit each carry one or more copies of the same fixture today.

## 8. What stays with each tool

The line is STD-02 §R4 on one side and §R47 on the other. Running git is a mechanism three tools repeat, so it belongs in the kit. What a tool reads from git, and what it accepts, is that tool's subject, and §R47 keeps a subject whole in the unit that owns it.

| Tool | Stays in the tool | Why |
| --- | --- | --- |
| canon | `canon-core/src/git/`, as the one module that reads a commit: entries to its `format::Tree`, which modes are a regular file, the names it refuses (`..`, `.git`, a backslash, a name that is not UTF-8), `.DS_Store` skipped, its file and tree size limits, its stable codes | These are canon's rules about a canon's files. `worktree/` applies the same name rules to the working tree, and the two must stay one subject |
| canon | `canon-core/src/worktree/`, all of it | The crate reads and writes no working-tree file |
| nebula | When it commits, which paths, the message, what "nothing to commit" means; its log format and how a date picks a commit; what makes a tree dirty for a migration; its discovery of whether a repository is expected | nebula's rules about a corpus |
| orbit | The fetch lock and its retry rule, timeout budgets from job input, hooks off for delivery, the sandbox's git mounts and write denials, credentials and the GitHub broker, worktree management, rebase recovery | Orbit's delivery machinery |

An earlier answer kept canon's git code in canon until canon's first build step was done, because canon was then its only user and nothing was built. That step is built. The second and third users exist. The module that reads a commit stays where that answer put it; only the mechanism beneath it moves.

## 9. Adoption

Each tool takes the crate when it moves its kit pin. No tool is changed by the crate being built.

**First, the kit.** `cw-git` is built from canon's module: `git()` becomes `Git::run`, the three reads become section 5, and the tests about git's behaviour move with the code (section 11). New code is the `Call` builder, the operator profile, the four pins and the test support.

**Second, canon.** Its `git/` module becomes an adapter over `Git::sealed`: about the size of the name and size rules it keeps. `canon-core` gains the `cw-git` edge and drops `cw-supervise`, which it names only for the git child. Its tests of its own rules stay. No command's behaviour changes.

**Third, nebula.** The [parent-signal design](../supervise-parent-signal/2_design.md) covers the two behaviors nebula needs from `cw-supervise`: holding default stop signals during a run and sending `SIGCONT` with the polite stop. Nebula can replace `git.rs`, `git/supervise.rs` and `git/forward.rs` with `Git::operator`, keep `git/discovery.rs`, and pass its 5 s grace and 120 s commit deadline.

**Last, orbit, under a design of its own in orbit.** This design commits orbit to nothing. What that design would have to settle:

- orbit has no kit dependency; taking one is a decision of its own;
- it would use `command` and keep its supervisor;
- it has a third posture this crate does not define: delivery with an allowlisted environment and hooks off, and publication with isolated config and its own credential bridge. That is a third profile, or orbit's own environment over the crate's argument rules;
- its allow-list of subcommands and pinned `-c` options overlaps the `Call` rules and would be reconciled with them;
- the natural first step is the handful of places that build a git child outside its two runners, where the rules differ most.

## 10. Changes in this repository

- A new `crates/cw-git/` with a README, an example and these modules: `call/` (the builder and `Rev`), `profile/` (the two environments), `run/` (`Git`, `Reply`), `object/` (ids, entries, blobs), `error/`, `test_support/`.
- A section in `ARCHITECTURE.md`, a row `cw-git: cw-base cw-supervise` in `scripts/check-dependency-direction.sh`, and a row in the README's table.
- The runner builds the child. The workspace lints forbid starting it directly, so `run` uses `cw-supervise` without a local lint exemption.

## 11. Verification

Moved from canon with the code, each through the public API against a real `git`:

- a commit is named by its full id; a revision that is an option or names nothing is refused;
- entries come from the commit, never the working tree; an earlier commit reads as it was;
- a directory never matches a longer name or a pattern;
- a replace ref does not change what a commit holds;
- a root inside another repository never reads the outer one;
- `git` missing from the search path is `Unavailable`;
- a name with a tab or a newline is read whole; a submodule has no size;
- a missing object is `ObjectMissing`.

New:

- each argument rule of section 3, with a hostile value: a `value` that looks like an option, a path with `*`, a path with a leading `:`, beside a source-written exclude;
- `GIT_DIR`, `GIT_INDEX_FILE` and `GIT_WORK_TREE` set in the handed-in variables do not move an operator call;
- a sealed call does not run a hook or an fsmonitor program the repository's config names, and cannot fetch;
- an operator commit uses the identity in the handed-in config and runs a hook;
- an exit code outside `exits` is `Failed` with the code; one inside is a reply;
- a `git` that never exits is `TimedOut` and leaves no process; output past the cap is `OutputLimit`;
- `command` and `run` give the child the same arguments and environment.

## 12. Limits

- **The repository's own config is read in both profiles.** The sealed profile pins hooks, fsmonitor, signature display and Git transports. Custom calls may still use configured helpers such as filters, diff drivers, aliases or editors. Use external supervision for sandbox containment.
- **An option that runs a program can still be written in source.** `--upload-pack` or `rebase -x` as a `flag` is a line a reviewer can see, not one the crate refuses. orbit refuses such options at run time; whether the crate should is left to orbit's design.
- **Parent stop signals follow the supervisor's rules.** `cw-supervise` holds `SIGINT`, `SIGTERM` and `SIGHUP` with default actions, cleans up the child group, and sends the signal back to the parent. If the caller receives an outcome, `cw-git` reports `Interrupted` with kind `Io`. Crashes and unhandled signals such as `SIGKILL` can still end the parent before cleanup.
- **Linux and macOS only**, as `cw-supervise` is.
- **No minimum git version is set.** An older git ignores a variable it does not know, so `GIT_NO_LAZY_FETCH` protects only where git has it. Git through 2.35.1 can interpret the fsmonitor pin as a program named `false`.
- **No fetch, push, worktree or rebase call is typed.** They run through `run`. Remote work has its own rules (STD-03 §R32), which stay with the tool that automates it.
