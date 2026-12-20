# Decisions: dynamic value completion in cw-cli (ORB-38098)

## Wait for clap_complete's dynamic mode to stabilize

- **Decision:** cw-cli does not adopt `clap_complete`'s dynamic completion
  (`CompleteEnv`, `ArgValueCandidates`, `ArgValueCompleter`, `CompletionCandidate`) now. The
  static `completions <shell>` command stays the only completion surface. No value-candidate
  hook ships until the dynamic engine is available without an `unstable-` feature.
- **Evidence** (`clap_complete` 4.6.12, the newest release on crates.io, checked 2026-12-17):
  - The `engine` and `env` modules, and the re-exports of the four types above, are compiled
    only with the `unstable-dynamic` feature (`src/lib.rs`). That feature also turns on
    `clap/unstable-ext`, `shlex`, `clap_lex` and `is_executable`. Every 4.x release keeps it
    behind that name.
  - The crate's own docs (`src/env/mod.rs`) warn that the interface between the generated
    shell code and the program "is unstable": a mismatch "may result in either invalid
    completions or no completions", and they advise regenerating the script on every shell
    start rather than saving it.
- **Why:** Every cw-cli item is public API under semver. A hook typed on `ArgValueCompleter`
  or `CompletionCandidate` would put unstable types in cw-cli's signatures, so a
  `clap_complete` patch release could break adopters. A hook with cw-cli's own types would
  still need the unstable engine behind it, and the shell script a program prints would
  depend on that engine's private protocol. The ORB-38090 epic (now rejected)
  proposed writing each tool's script once per install and upgrade; the crate's
  advice to regenerate on shell start does not fit that historical path.
  `CompleteEnv::complete` also reads `COMPLETE`
  and the process arguments itself and exits the process, which cuts across cw-cli's rule
  that it reads no environment variable (`cw_app::Env` captures them once).
- **Not adopted, and why this is cheap to defer:** the static scripts already offer
  subcommands, flags and enum values. Dynamic values (task IDs, rooms, seats, group IDs) are
  a convenience on top. Per-tool providers need only the kit hook, which is small once the
  engine is stable.
- **Revisit:** the proposed ORB-38111 follow-up would re-check on each
  `clap_complete` minor release. Adopt when
  `engine`/`env` build without an `unstable-` feature and the shell-to-binary protocol is
  documented as stable. The hook is then: read-only and fast (no writes, no locks, no
  network), returning no candidates on any error, with `COMPLETE` read through `cw_app::Env`.
  The provider tasks currently stand as Formation ORB-38112 (rejected), Scribe
  ORB-38113 (archived), and Orbit ORB-38114 (proposed); each task description
  names ORB-38111 as a prerequisite.
