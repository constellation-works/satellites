# cw-sandbox — Module map

Every Orbit source file the port touches, with its verdict and the reason. Read at orbit `77e31a430b` on 2026-12-19. Line counts exclude `tests/` directories. The test for a verdict is in the [design, section 2](../2_design.md#2-the-line).

Verdicts:

- **moves**: the file names nothing of Orbit's and goes to the crate as it is.
- **seam**: the file moves once the named Orbit types are replaced. The algorithm is unchanged.
- **splits**: the named part moves and the rest stays in Orbit.
- **stays**: the file is Orbit policy or Orbit protocol.

In every file that moves, four replacements apply and are not repeated in the tables: `OrbitError` becomes the crate's error, `orbit_common::Env` becomes explicit arguments, `ExecRequest` becomes `std::process::Command`, and a `tracing` call becomes a value the caller receives.

## 1. Landlock: `crates/orbit-exec/src/linux_landlock/` (stage 1)

| File | Lines | Verdict | Goes to | Reason and evidence |
| --- | --- | --- | --- | --- |
| `ruleset.rs` | 425 | seam | `landlock` | The three raw syscalls (`SYS_landlock_create_ruleset` at :129, `SYS_landlock_add_rule` at :209, `SYS_landlock_restrict_self` at :375) and the `pre_exec` hook that sets `PR_SET_NO_NEW_PRIVS` (:371). `spawn_with_ruleset` (:265) first moves the ruleset descriptor clear of every inherited target (`clear_of_targets`, :271–278), because the child's `dup2` would otherwise replace it; that step moves with it. `restrict_child_tcp_connect_to_port` (:305–361) is a network-only ruleset that handles TCP bind and connect and grants one connect port. Its two callers are `build_sandbox/linux.rs:197` and `build_sandbox/script.rs:690`. |
| `probe.rs` | 117 | splits | `landlock` | `MINIMUM_LANDLOCK_ABI = 2`, `WRITE_LANDLOCK_ABI = 3`, `NETWORK_LANDLOCK_ABI = 4` (:12–21), `require_abi` (:35) and `probe_landlock` (:61) move. The probe asks the kernel for its ABI version and applies nothing (:61–76). `landlock_unavailable_message` (:81) stays: its wording names plugins and activities. |
| `grants.rs` | 164 | moves | `landlock` | The grant type and its constructors (`read_tree`, `list_only`, `read_file`, `write_tree`, `write_file`, `write_only_tree`, `write_only_file`), `grants_read` and `dedupe`. No Orbit import. |
| `workspace.rs` | 382 | moves | `landlock` | The carve-out algebra that makes a deny from allows (`carve_out`, `carve_out_boundary`, `carve_out_grants`, `carve_out_write`). Despite the file name it knows no Orbit workspace: its inputs are path sets. |
| `boundary.rs` | 276 | splits | `landlock` | `LandlockBoundary` (:28) and `linux_landlock_boundary_grants` (:95) move. The function treats three kinds of extra grant differently (:113–144): host grants are carved by the read denies, then program grants and the writable devices are added uncarved. The crate takes them as two inputs, carved and uncarved. The lists themselves stay: `host::host_read_grants`, `host::program_grants` and `WRITABLE_DEVICES` (:17). It calls `linux_sandbox::existing_glob_matches` (:241); see [section 7](#7-helpers-the-crate-copies). `plugin_scope` (:253–268), which fixes `confine_writes: true` so that a plugin needs ABI 3 even with no write root, stays; the scope type and its ABI check move. |
| `spawn.rs` | 72 | splits | `landlock` | The order moves as a rule of the writer: rights are checked against the probe before grants are compiled, because compiling can create a missing write root (:28–31). `child_environment` (:37) stays: which variables a child gets is Orbit's `[execution.env]` policy. |
| `host.rs` | 380 | stays | — | The tool-state table names `ORBIT_ROOT`, `ORBIT_REGISTRY_ROOT` and `ORBIT_BIN` (:164–172) and one directory per tool Orbit supports. The runtime, resolver and trust tables (:36–101) are a judgment about host layout; the crate ships no path list ([decision](../4_decisions.md#the-crate-ships-no-path-list)). |
| `mod.rs` | 28 | stays | — | Re-exports; rewritten to re-export from the crate. |

## 2. Shared files: `crates/orbit-exec/src/` (stage 1)

| File | Lines | Verdict | Goes to | Reason and evidence |
| --- | --- | --- | --- | --- |
| `path_identity.rs` | 137 | seam | `path` | `create_write_root` (:37) creates a write root one component at a time and returns its physical path. It needs `physical_with_missing_tail` and a private-directory create from `orbit-common`; see [section 7](#7-helpers-the-crate-copies). |
| `process.rs` | 192 | splits | `fd` | `InheritedFd`, `attach_inherited_fds` (:33) and `relocate_clear_of_targets` (:81) move. `command`, `spawn`, `spawn_probe` and `spawn_with_inherited_fds` (:108–188) are built on `ExecRequest` and stay. |
| `credential_paths.rs` | 247 | stays | — | Orbit's list of credential locations (`.orbit/run`, the GitHub App key, browser, SSH and cloud stores), read by all three backends. |
| `sandbox.rs` | 37 | stays | — | The `Sandbox` trait and `NoSandbox`, Orbit's abstraction over `ExecRequest`. |
| `runner.rs`, `result.rs`, `supervision/mod.rs` | 459, 3, 117 | stays | — | Orbit's runner and supervision. The crate does not run or wait for a child. |
| `validation_env.rs`, `browser_kit.rs` | 775, 425 | stays | — | Orbit features that use the sandbox; neither is a sandbox mechanism. |
| `lib.rs` | 136 | stays | — | Re-exports; shrinks as the stages land. |

## 3. Bubblewrap: `crates/orbit-exec/src/linux_sandbox/` (stage 4, except where marked)

| File | Lines | Verdict | Goes to | Reason and evidence |
| --- | --- | --- | --- | --- |
| `root.rs` | 171 | moves | `bwrap` | `base_namespace_args` (:11): `--die-with-parent --new-session --unshare-all --share-net` (:20–23), one read-only bind per top-level host entry, then `--dev /dev --proc /proc --tmpfs /tmp --remount-ro /` (:38–44). `golden_namespace_args` (:53), the same start with the host entries left out, moves as a render-only start that cannot be launched. |
| `wrapper.rs` | 158 | splits | `bwrap` | `HOST_BWRAP_PATH = "/usr/bin/bwrap"` (:16), accepted by path alone (:69–71), and `verify_root_owned_wrapper` (:88–119) with its pure `ownership_refusal` (:131–158) move. The trust predicate for a caller-added candidate is: the file is a regular file, owned by root, not writable by group or others, not setuid or setgid, and executable; every directory above it is a real directory, owned by root and not writable by group or others; a symlink at any level is refused. The candidate passes the predicate before a probe executes it (`probe.rs:236`, in `select_wrapper`) and again at launch (`spawn.rs:63–66`), so a binary replaced since the probe is refused before launch runs it. `BUNDLED_BWRAP_PATH` and `BUNDLED_BWRAP_VERSION` (:20–24) stay: Orbit's bundled binary is the crate's additional verified candidate, and the crate applies this predicate to it and to no other candidate. |
| `probe.rs` | 311 | splits | `bwrap` | The probe moves: the base arguments around `/bin/true`, bounded to 10 s and 256 KiB (:19–22), with a settled outcome cached for the process (:26, :143). `select_wrapper` (:209) applies the wrapper predicate to a caller-added candidate before `advertises_bind_fd` executes it (:236), so the probe cannot run a candidate that has not passed; the predicate is applied again at launch (`spawn.rs:63–66`). So does the probe as another user (:115–138), which drops supplementary groups, gid and uid in the child before `bwrap` runs, for an installer started through `sudo`. Its bounded run, `orbit_common::process::run_bounded_capped_typed` (:2), becomes `cw-supervise`. `bwrap_deferral_notice`, `report_bwrap_deferral` and `bwrap_program_for_audit` (:41–97) are Orbit's evidence protocol and stay. |
| `mask.rs` | 272 | moves | `bwrap` | The `/proc/self/mountinfo` reader and parser (:35, :160), `append_mask_mounts` (:44) and the alias checks (`plan_alias`, `host_alias`). |
| `git.rs` | 94 | moves | `bwrap` | `append_git_metadata_mounts` (:15) pins a worktree's git metadata read-only by descriptor. It knows git, not Orbit. |
| `rules.rs` | 407 | seam | `rule` in stage 1, `bwrap` in stage 4 | The expansion of rules against the filesystem (`expand_rules`, `expand_each_rule`, `walk_paths`, `static_prefix`, :244–400) moves in stage 1, because Landlock's read exclusions need it. Mount selection (`positive_mount_roots`, `mount_paths_for_rule`, `is_narrow_reallow`) moves in stage 4, with the test for whether a deny overlaps a writable root (`overlaps_writable_root`, :164–197), which treats a root that is one existing file as overlapping only a deny that can name that file. `ResolvedFsProfile` becomes the crate's rule list and `WorkspaceWriteScope` a root with the rules checked against it. `post_run_deny_rules` (:208) stays with the guard it feeds. |
| `write_grants.rs` | 410 | seam | `rule` in stage 1, `bwrap` in stage 4 | `compile_rule_regex` (:399) moves in stage 1. Creating and validating the anchor of each writable rule (`ensure_write_anchor`, `inspect_host_owned_anchor`, `validate_owned_anchor_components`) moves in stage 4. Same two type replacements as `rules.rs`. |
| `argv.rs` | 446 | splits | `bwrap` | `compile_plan_with_namespace` (:110) interleaves generic steps with Orbit's. The generic steps become plan clauses: restoring the `/tmp` scaffold read-only (:167), binding writable ancestors of a deny (:189), the positive binds, the deny binds and narrow re-allows in rule order (:202–260), alias replay, mask validation (:267) and `--chdir`. The rule clause has two modes because the function does (:203–235). A direct invocation is refused when a deny overlaps a writable root and is either an absent exact or subtree path or a glob that is neither (:207–219), and when a deny matches a dangling link (:222–233). An absent deny that overlaps no writable root compiles with no mount in both modes. A managed worktree is never refused for these and leaves them to a post-run guard. The clause therefore returns the expansion it walked, the grants it could not mount and the denies it could not enforce. `apply_authority` (:386–438), which rewrites a writable bind to a bind by descriptor and records the object's device and inode, moves. The function itself stays as Orbit's assembler, as does the render-only entry for goldens (:361–382), built on the crate's render-only start. |
| `types.rs` | 279 | splits | `bwrap` | The plan moves with what it carries (:34–49): the arguments, the dropped grants, the descriptors the arguments name, and the mount evidence. So do the caller mask and the mount authority. The post-run guard (:147–250) stays in Orbit and is built from the expansion the rule clause returns, so the guard and the mounts still come from one walk. The `/tmp/orbit-workspace` and `/tmp/orbit-build` constants stay. |
| `mounts.rs` | 240 | splits | `bwrap` | Descriptor pinning (`pin_workspace_mounts` :146, `check_mount_object` :132, `push_mount` :235) moves. The Cargo cache binds (:187–220), the stable toolchain aliases (:30) and the build-cache directory (:91) are Orbit's choices and reach the plan as caller-supplied binds and aliases. |
| `credentials.rs` | 164 | splits | `bwrap` | The mask clause moves (:121–154): it refuses the plan when a grant sits inside a path to be hidden (:126–133) or when the path is also reachable through an alias (:134–142), and otherwise hides a directory with `--tmpfs` and a file with a bind of `/dev/null`. Everything before it stays (:30–119): the list, the step that creates the web-session directory so that a later secret is already masked, and the choice of which unresolvable paths are an error and which are skipped. |
| `spawn.rs` | 94 | seam | `bwrap` | Starting the wrapper: the wrapper re-check at launch (:63–66) and the hook that keeps each mount-source descriptor open across `exec` at the number the arguments name (:31–48). The child's environment and standard streams stay the caller's. |
| `mod.rs` | 81 | stays | — | Re-exports. `existing_glob_matches` (:76) moves to `rule` in stage 1. |

## 4. Seatbelt: `crates/orbit-exec/src/macos_sandbox/` (stage 3)

| File | Lines | Verdict | Goes to | Reason and evidence |
| --- | --- | --- | --- | --- |
| `sbpl_filter.rs` | 236 | seam | `seatbelt` | `sbpl_escape` (:6), the filter for a deny and for an allow rule (:10, :21), `rule_anchor`, `glob_deny_matcher`, `deny_rule_reaches_path` and the regex escapers (:198–208). The allow filter resolves a scoped rule's literal prefix and refuses it when the physical path leaves the scope (:23–34); that check moves with it, with `WorkspaceWriteScope` replaced by a root and the rules checked against it. |
| `compile.rs` | 863 | splits | `seatbelt` | The rule clauses move as three separate emission points, because the compiler places Orbit's clauses between them (:326–355): the write rules in order, then the pins on denied paths' ancestors, then Orbit's default credential denies and provider re-allow, then the read denies. `emit_denied_ancestor_pins` (:508) reads both rule lists and the scratch roots (`HOST_SCRATCH_WRITE_ROOTS`, :13), which the crate takes as an argument. Also moving: `MacosNetworkAccess` (:60) with `append_macos_network_access` (:736), `append_macos_subpath_mask` (:767), `append_macos_file_mask` (:781) and `append_macos_read_boundary` (:808). Stays, as Orbit's assembler: the agent preamble (`(allow file-read*)` at :216 and the operation classes after it), the provider state and keychain clauses, the scratch roots themselves, `~/.orbit/state/logs`, the Cargo cache allows, `macos_plugin_implicit_write_paths` and the ten-directory `SandboxCompileEnv`. |
| `provider_dirs.rs` | 256 | stays | — | One state directory per provider CLI. |
| `spawn.rs` | 116 | seam | `seatbelt` | `TRUSTED_SANDBOX_EXEC_PATHS = ["/usr/bin/sandbox-exec"]` (:6) and starting the wrapper with inherited descriptors. |
| `probe.rs` | 211 | splits | `seatbelt` | Detection moves: `sandbox_check` on the calling process (:168–177), then a trivial profile applied through `sandbox-exec`, where exit 71 with `sandbox_apply` in stderr means a refused apply (:151). `test_guard` (:41), `macos_sandbox_test_guard` (:130), the deferral notice and the `ORBIT_REQUIRE_SANDBOX_EXEC` and `ORBIT_TEST_FORCE_SEATBELT_REFUSAL` switches stay. |
| `mod.rs` | 55 | stays | — | Re-exports. |

## 5. Build profiles: `crates/orbit-exec/src/build_sandbox/` (stages 1, 3 and 4)

| File | Lines | Verdict | Goes to | Reason and evidence |
| --- | --- | --- | --- | --- |
| `linux.rs` | 204 | splits | `bwrap` | The deny-by-default start, an empty root with only listed paths bound (`push_runtime_table` :56, `push_ro_bind` :127), moves in stage 4 as a plan clause that takes the list. `compile_linux_build_argv` (:19) and `probe(fetch)` (:140) stay. Its call of the TCP-only ruleset (:197) switches to the crate in stage 1. |
| `macos.rs` | 191 | splits | `seatbelt` | `deny_default_preamble` (:54), what a macOS process needs to start under `(deny default)`, and the `subpath` and `physical` renderers (:138–143) move in stage 3. `runtime_read_filters` (:87), `compile_macos_build_profile` (:102) and the credential denies stay. |
| `script.rs` | 758 | stays | — | The script-step profiles. Its call of the TCP-only ruleset (:690) switches to the crate in stage 1. |
| `mod.rs`, `script_macos.rs`, `script_macos_inputs.rs`, `script_roots.rs`, `host_line.rs` | 213, 188, 211, 177, 134 | stays | — | Plugin build phases, script profiles and their layout. |
| `supervise.rs` | 466 | stays | — | Orbit's supervision of a build phase. |

## 6. Broker: `crates/orbit-runtime/src/host/plugin/broker/` (stage 2)

| File | Lines | Verdict | Goes to | Reason and evidence |
| --- | --- | --- | --- | --- |
| `peer.rs` | 334 | seam | `broker` | `PeerAnchor` (:39), `authenticate`, `reauthenticate` and the kernel queries: `SO_PEERCRED` (:255), `SO_PEERPIDFD` (:276), `getpeereid` (:291), `LOCAL_PEERTOKEN` (:302), `LOCAL_PEERPID` (:317). It imports three items from Orbit's claim recovery (:31); see [section 7](#7-helpers-the-crate-copies). |
| `server.rs` | 500 | splits | `broker` | The accept loop and the worker pool move: `IN_FLIGHT = 4` (:26), `QUEUED = 16` (:29), `IO_TIMEOUT` 10 s (:33), `ANCHOR_WAIT` 10 s (:38), the request deadline that starts when a worker takes the connection (:341–346), and the watcher that sets the cancel flag on peer close, extra input or shutdown (:399–420). Which failures close the connection silently and which two are answered (:264–279, :347–376) moves as the [contract's section 3](broker.md#3-what-happens-to-a-connection). Parsing the request and rendering an invalid one (:377–384), the dispatch result's type (:393) and the refusal log line (:492) stay. |
| `socket.rs` | 252 | seam | `broker` | The run directory: `0o700` (:33), created without following a link (:44–58), a random name, the path-length refusal (:228), an `owner` file written when the server's start time can be read (:62–72), and a sweep that skips a directory with no owner record (:119–125). `BROKER_DIR = "state/plugin-broker"` (:24) stays: the caller names the parent directory. |
| `protocol.rs` | 316 | splits | `broker` | The frame, a four-byte big-endian length then the body, moves: `read_frame` with `MAX_REQUEST_BYTES` 4 MiB (:17) checked before the body is read, and `write_frame` (:97–102). `BrokerRequest`, `SCHEMA_VERSION`, the `plugin_broker_*` codes (:20–41) and the mapping from `OrbitError` to a response stay. |
| `client.rs` | 507 | splits | `broker` | The transport moves: `ExchangeStream`, the connect that retries until an optional deadline (:333–336), the per-operation timeouts, the server-identity check (`SO_PEERCRED` :468, `getpeereid` :491), `RESPONSE_BYTES` 4 MiB (:20), and reading a response even after a failed send (:226–242). The choice of timeout (310 s at :22, or a caller's deadline for one tool at :165–177), the request's JSON, the refusals for unbrokered tools and the attribution of a failure to the caller's or the broker's audit, decided from the parsed response (:243–325), stay. |
| `mod.rs` | 263 | splits | `broker` | The lifecycle (bind, anchor, serve, shut down) and the handler trait's shape move. The tool tables (:42–103) and `BrokerDispatch`'s Orbit signature (:111) stay. |

Orbit's callers are unchanged by the port: `orbit-engine/src/context/hosts/plugin_broker.rs` (the `PluginBrokerHandle` trait), `orbit-engine/src/activity_job/cli_runner/plugin_broker.rs`, `orbit-tools/src/plugin/backend/brokered.rs` and `orbit-core/src/adapter/command/dispatch/brokered.rs`.

## 7. Helpers the crate copies

These live outside the sandbox modules and have other users in Orbit, so Orbit keeps its own. The crate takes a private copy, and the stage that brings it adds a parity test to Orbit where one is named.

| Helper | In Orbit | Other users | In the crate | Held equal by |
| --- | --- | --- | --- | --- |
| Glob translation (`**`, `*`, `?`) | `orbit-types/src/policy/glob.rs::compile_glob_regex` (:129) | `orbit-config`, `orbit-store`, `orbit-engine`, `orbit-tools` | `rule`, public | a parity test in `orbit-exec` ([decision](../4_decisions.md#the-glob-grammar-has-two-definitions-held-equal-by-a-test)) |
| Physical path with a missing tail | `orbit-common/src/fs/physical.rs::physical_with_missing_tail` (:96) | 28 files in six crates | `path`, public as `physical`; a relative path is collapsed by name and not joined to the working directory, which the crate does not read | a parity test in `orbit-exec` over the cases in Orbit's own tests, on absolute paths |
| Private directory create, atomic write | `orbit_common::fs::io` | many | `cw-fs`, already a kit crate | not held equal: stage 2's review compares `cw_fs::dir::private_root` with `create_private_dir_chain` and ports the difference if the kit's is weaker. Stage 1 found one: `cw_fs::create_private_dir` creates a whole chain and accepts an existing link to a directory, so `path` carries its own single-directory create for `create_write_root` and stage 1 does not use `cw-fs` |
| Strict link resolution | `orbit-common` `resolve_symlinks`, which follows a dangling link to its target | many | `seatbelt`, private, as the check that a scoped write rule's prefix is its own physical path ([Seatbelt contract, section 6](seatbelt.md#6-established-in-stage-3)) | not held equal: the crate keeps the comparison's outcome, not the function |
| Process start key and parent | `orbit_common::process::ancestry` | Orbit's supervisors and recovery | `process`, public | not held equal: the value never leaves one process |
| Process state, pidfd signal | `orbit_common::process::{identity, signal}` | Orbit's supervisors | `process`, private | not held equal |
| Namespace leader and key | `orbit-runtime/src/stored/recovery_authority/worker.rs` (:239, :255) | Orbit's claim recovery, which stores the key (`worker_namespace_binding`) | `process`, private | not held equal: the crate's anchor is compared in memory and never stored, so Orbit's stored format does not become the crate's contract |

## 8. Tests

Each stage ports the unit tests that sit beside the files it moves (`linux_landlock/tests`, `linux_sandbox/tests`, `macos_sandbox/tests`, `build_sandbox/tests`, `broker/tests`) and rewrites them against the crate's public API where STD-04 §R1 asks for it.

Orbit's integration suites and goldens stay in Orbit and are the oracle for the switch: `crates/orbit-exec/tests/sandbox/`, `crates/orbit-exec/tests/sandbox_profile_goldens.rs` with its `linux` and `macos` fixture directories, `crates/orbit-core/tests/sandbox_profile_goldens/linux`, and `crates/orbit-cli/tests/tool/plugin_broker_sandbox.rs` (Unix) and `github_broker_sandbox.rs` (Linux only).

Two Orbit gates select tests by the path of a unit test that moves: the Landlock ruleset gate selects `linux_landlock::tests::ruleset::` and fails on an empty selection (`ci.yml:1624–1632`), and the macOS broker step selects `orbit-runtime --lib plugin::broker` (`ci-macos.yml:225`) with no such check. A switch never deletes or empties either. It keeps a test in Orbit under that selection that drives the real kernel through the crate, or retargets the selection in the same pull request. The [design, section 6.2](../2_design.md#62-orbits-gates-by-platform) lists the gates.
