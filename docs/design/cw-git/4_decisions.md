---
title: cw-git — Decisions
owner: claude
created_date: 2026-11-30
updated_date: 2026-11-30
status: Accepted
feature: cw-git
doc_role: decisions
summary: The choices behind a cw-git crate - whether the kit gets one, how wide it is, its two profiles, and the order tools take it.
---

# cw-git — Decisions

The operator approved the [design](2_design.md) on 2026-11-30, choosing the first of the four options in the first entry and confirming the order in the last. The operator confirmed the reading of a standard in the second entry the same day. The crate build is ORB-30802.

## The kit gets a git crate, sized by what two tools need

**Recorded:** 2026-11 · chosen by the operator on 2026-11-30 from four options

### Context

Three tools run `git` with three sets of rules, and each set misses a rule another learned ([overview](1_overview.md#1-motivation)). canon's module already runs on the kit and is tested.

### Decision

Build `cw-git` from canon's module: the two profiles, the call builder, the bounded run and three object reads. The alternatives:

- **Reads only.** The sealed profile and the object reads, for canon alone. Smaller, but it leaves both tools that write through git on their own copies, and writing is where the three differ most.
- **Sized for orbit.** Typed calls for worktrees, fetch, push and rebase, and orbit's delivery posture. Orbit has the most git code, but no kit dependency, its own supervisor and several hundred call sites. That is a design in orbit, and the crate would wait on it.
- **No crate.** Each tool keeps its own. Nothing to build, and the rules keep drifting.

### Consequences

- The environment list and the argument rules have one definition for every tool that takes the crate.
- Cost: one more public crate to keep stable, and a second kit crate in every adopter's dependency list.
- A typed call is added only when two tools need the same output read the same way.

## The operator profile passes the environment through

**Recorded:** 2026-11 · reading confirmed by the operator on 2026-11-30 · reads [STD-05](../../standards/STD-05-security-boundaries/STD-05.md)@1 §R10 as not binding here

### Context

STD-05 §R10 requires an allowlisted environment for a child that is not fully trusted. A commit made for the operator runs their hooks, their signing program and their credential helper, any of which may need any variable. A sealed read needs none of them.

### Decision

Two profiles. The sealed one is an allowlist of one name, the search path. The operator one passes what the caller hands in, less the variables that move the repository, on the reading that the operator's own git is a trusted child. In the 0-chief chat at about 01:04 UTC, Daniel answered “Yes, pass through” (formation g-9 REQ-8, ORB-30750). The alternative was one allowlisted profile for both, which breaks hooks in ways a tool cannot predict.

### Consequences

- This is a reading of §R10, not a deviation from it, and the operator confirmed it. The operator profile is not an allowlist.
- The caller still keeps its own override variables out (§R11).

## A general call, with the kind of each argument fixed in source

**Recorded:** 2026-11 · approved

### Context

nebula makes about fifteen different git calls and orbit several times that. Typed functions for each would put every tool's log format and status rule in the kit.

### Decision

One builder, `Call`, where an option can only be a `&'static str` and a value from input can only be a value, a revision or a literal path. The alternative, taking arguments as a list of strings and checking them against an allow-list at run time, is what orbit does; it finds a bad argument when it runs, where the builder cannot express one.

### Consequences

- A tool writes any call it needs without a change to the kit.
- Cost: an option that runs a program can still be written in source, where review must catch it ([limits](2_design.md#12-limits)).

## The crate reports names; the tool judges them

**Recorded:** 2026-11 · approved · [STD-02](../../standards/STD-02-rust-architecture-and-errors/STD-02.md)@8 §R4, §R47

### Context

canon's module refuses a tree name its working-tree code would refuse (`..`, `.git`, a backslash) and skips `.DS_Store`. Those rules are also in canon's `worktree/`.

### Decision

`Entry::path` is the bytes git stores. Which names are acceptable stays in canon, beside the same rule for the working tree, so the subject "a repository's files" stays whole in one unit (§R47). The alternative, a path rule in the kit, would split canon's rule across two repositories for the sake of one user.

### Consequences

- canon keeps a `git/` module, as an adapter.
- A tool that forgets to judge names gets what the tree holds. The type is bytes, not a path, to make that visible.

## The unstarted child is public

**Recorded:** 2026-11 · approved

### Context

orbit's supervisor runs children inside a sandbox and can cancel them. `cw-supervise` does neither and is not meant to.

### Decision

`Git::command` returns the child with its arguments and environment, not started. A program with its own supervisor takes the crate's rules and keeps its runner. The alternative, a runner trait the crate calls, is a second way to run for one possible user.

### Consequences

- Cost: a caller of `command` must apply its own deadline, caps and exit-code reading; the crate cannot hold it to them.

## canon first, nebula after the supervisor, orbit by its own design

**Recorded:** 2026-11 · confirmed by the operator on 2026-11-30

### Context

canon is on the kit already. nebula and orbit have no kit dependency. nebula's supervisor handles a parent's stop signal and a stopped child, which `cw-supervise` does not.

### Decision

The order in [section 9](2_design.md#9-adoption). nebula waits for the two additions to `cw-supervise`, which get their own design. orbit is committed to nothing here.

### Consequences

- The crate is proven on a reader and a writer before orbit's design starts.
- Cost: until nebula and orbit adopt, three sets of rules remain; the crate removes one copy at a time.

## Git settings that can override the runner

**Recorded:** 2026-11-30 · ORB-30802

### Context

A repository's `protocol.<name>.allow` takes precedence over `protocol.allow`. Git's environment also has four pathspec switches that can conflict with `--literal-pathspecs` or disable source-written pathspec magic. Git consumes discovery ceilings as a colon-separated list of absolute paths. A relative, misplaced or colon-containing ceiling can silently leave upward discovery open. See [Git's environment documentation](https://git-scm.com/docs/git#_environment_variables) and [the protocol settings](https://git-scm.com/docs/git-config#Documentation/git-config.txt-protocolallow).

### Decision

Keep the three sealed pins and set `GIT_ALLOW_PROTOCOL` to an empty allowlist, which also blocks per-protocol overrides. Remove the four pathspec variables when a call supplies paths or pathspecs. Preserve them on other operator calls. Require a resolved absolute root and a usable ancestor ceiling. When the spelling cannot provide that ceiling, build a Git usage failure before the subcommand rather than letting discovery continue. Reject a global option in the subcommand slot the same way.

### Consequences

A sealed fetch fails even when repository config enables the transport. Builder paths retain their literal interpretation with either profile. The caller can explicitly choose a usable higher ancestor when a path component contains a colon.

## Sealed calls and Git's own program selection

**Recorded:** 2026-11-30 · ORB-30802

### Context

Git reads local config in both profiles. The three pins block the named hooks, fsmonitor and transports, but other features can select configured programs. Git's terminal-prompt switch covers authentication, and custom calls can still select an editor. Older Git versions interpret the fsmonitor value `false` as a program name. See [Git's fsmonitor and editor configuration](https://git-scm.com/docs/git-config#Documentation/git-config.txt-corefsmonitor).

### Decision

Use `--no-pager` and EOF or caller-supplied input for each supervised call. Keep the three config pins and the transport allowlist. The typed object readers select plumbing commands that do not run filters, diff drivers or editors. A caller choosing a custom subcommand and options reviews the programs and interaction that call can trigger. Git's repository config cannot be fully suppressed through these pins.

### Consequences

Sealed object reads use Git's object formats while callers retain the generic builder. Use a sandbox when a custom call needs containment from other configured programs.

## Empty tree listings and the subprocess lint boundary

**Recorded:** 2026-11-30 · ORB-30802

Git plumbing can commit an empty tree. `entries` returns an empty list for both an empty tree and an unmatched directory, since both produce no `ls-tree` records.

The current Clippy boundary bans `Command::spawn`, `status` and `output`. Building a `Command` is how callers supply a child to `cw-supervise`, so `cw-git` uses no lint suppression for construction.

## Captured diagnostics follow the supervisor's limits

**Recorded:** 2026-11-30 · ORB-30802 · [STD-03](../../standards/STD-03-concurrency-and-process-safety/STD-03.md)@2 §R15

`cw-git` keeps at most 64 KiB of diagnostic text and marks a cut. With the bounded runner, excess stderr is drained and discarded. A caller that needs durable retention applies its own capture and retention policy through `Git::command`. This keeps unbounded Git output from consuming the caller's disk through `Git::run`.
