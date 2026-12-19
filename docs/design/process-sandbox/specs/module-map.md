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
| `ruleset.rs` | 425 | seam | `landlock` | The three raw syscalls (`SYS_landlock_create_ruleset` at :129, `SYS_landlock_add_rule` at :209, `SYS_landlock_restrict_self` at :375) and the `pre_exec` hook that sets `PR_SET_NO_NEW_PRIVS` (:371). `spawn_restricted(env, req, …)` (:247) becomes a method that changes a `Command`. `restrict_child_tcp_connect_to_port` (:305), the network-only ruleset Orbit applies under Bubblewrap for a build fetch, moves with it. |
| `probe.rs` | 117 | splits | `landlock` | `MINIMUM_LANDLOCK_ABI = 2`, `WRITE_LANDLOCK_ABI = 3`, `NETWORK_LANDLOCK_ABI = 4` (:12–21), `probe_landlock` (:61) and `require_abi` (:35) move. `landlock_unavailable_message` (:81) stays: its wording names plugins and activities. |
| `grants.rs` | 164 | moves | `landlock` | The grant type and its constructors (`read_tree`, `list_only`, `read_file`, `write_tree`, `write_file`, `write_only_tree`, `write_only_file`), `grants_read` and `dedupe`. No Orbit import. |
| `workspace.rs` | 382 | moves | `landlock` | The carve-out algebra that makes a deny from allows (`carve_out`, `carve_out_boundary`, `carve_out_grants`, `carve_out_write`). Despite the file name it knows no Orbit workspace: its inputs are path sets. |
| `boundary.rs` | 276 | seam | `landlock` | `LandlockBoundary` (:28: `read`, `read_denies`, `read_exclusions`, `write`, `write_files`, `deny_tcp`) and `linux_landlock_boundary_grants` (:95). The host and program grants it fetches from `host.rs` become an argument. It calls `linux_sandbox::existing_glob_matches` (:241), which is why the rule grammar ships in stage 1. `plugin_scope` (:253) stays. |
| `spawn.rs` | 72 | splits | `landlock` | Spawning under a boundary moves, at `Command` level. `child_environment` (:37) stays: which variables a child gets is Orbit's `[execution.env]` policy. |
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

## 3. Bubblewrap: `crates/orbit-exec/src/linux_sandbox/` (stage 4)

| File | Lines | Verdict | Goes to | Reason and evidence |
| --- | --- | --- | --- | --- |
| `root.rs` | 171 | moves | `bwrap` | `base_namespace_args` (:11): `--die-with-parent --new-session --unshare-all --share-net` (:20–23), one read-only bind per top-level host entry, then `--dev /dev --proc /proc --tmpfs /tmp --remount-ro /` (:38–44). |
| `wrapper.rs` | 158 | splits | `bwrap` | `HOST_BWRAP_PATH = "/usr/bin/bwrap"` (:16) and the root-owned check (`verify_root_owned_wrapper`, :88) move. `BUNDLED_BWRAP_PATH = "/usr/local/libexec/orbit/bwrap"` and `BUNDLED_BWRAP_VERSION` (:20–24) stay: the caller hands the crate its own extra candidate, which must pass the same check. |
| `probe.rs` | 311 | splits | `bwrap` | The probe moves: the base arguments around `/bin/true`, bounded to 10 s and 256 KiB (:19–22), with a settled outcome cached for the process (:26, :143). Its bounded run, `orbit_common::process::run_bounded_capped_typed` (:2), becomes `cw-supervise`. `bwrap_deferral_notice`, `report_bwrap_deferral` and `bwrap_program_for_audit` (:41–97) are Orbit's evidence protocol and stay. |
| `mask.rs` | 272 | moves | `bwrap` | The `/proc/self/mountinfo` reader and parser (:35, :160), `append_mask_mounts` (:44) and the alias checks (`plan_alias`, `host_alias`). |
| `git.rs` | 94 | moves | `bwrap` | `append_git_metadata_mounts` (:15) pins a worktree's git metadata read-only by descriptor. It knows git, not Orbit. |
| `rules.rs` | 407 | seam | `bwrap`, `rules` | Rule expansion and mount selection: `positive_mount_roots`, `mount_paths_for_rule`, `is_narrow_reallow`, `expand_rules`, `expand_each_rule`, `static_prefix`, `canonical_existing`. `ResolvedFsProfile` becomes the crate's rule list and `WorkspaceWriteScope` a root with the rules checked against it. |
| `write_grants.rs` | 410 | seam | `bwrap` | Creating and validating the anchor of each writable rule (`ensure_write_anchor`, `inspect_host_owned_anchor`, `validate_owned_anchor_components`) and `compile_rule_regex` (:399). Same two type replacements as `rules.rs`. |
| `argv.rs` | 446 | splits | `bwrap` | `compile_plan_with_namespace` (:110) interleaves generic steps with Orbit's. The generic steps become plan clauses: restoring the `/tmp` scaffold read-only (:167), binding writable ancestors of a deny (:189), the positive binds, the deny binds and narrow re-allows in rule order, alias replay, mask validation (:267) and `--chdir`. The function itself stays as Orbit's assembler, with its order, its credential inputs and the managed-worktree guard (:309). |
| `types.rs` | 279 | splits | `bwrap` | The plan (arguments plus the descriptors they name) and the caller mask move. The post-run guard and the mount authority describe Orbit's managed worktrees and stay. |
| `mounts.rs` | 240 | splits | `bwrap` | Descriptor pinning (`pin_workspace_mounts` :146, `check_mount_object` :132, `push_mount` :235) moves. The Cargo cache binds (:187–220), the stable toolchain aliases (:30) and the build-cache directory (:91) are Orbit's choices and reach the plan as caller-supplied binds and aliases. |
| `credentials.rs` | 164 | splits | `bwrap` | `append_credential_masks` (:75), which masks each path unless a grant sits inside it, moves as the mask clause. `host_credential_denies` (:30), the list, stays. |
| `spawn.rs` | 94 | seam | `bwrap` | Spawning the wrapper around a program, at `Command` level. |
| `mod.rs` | 81 | stays | — | Re-exports. `existing_glob_matches` moves to `rules` in stage 1. |

## 4. Seatbelt: `crates/orbit-exec/src/macos_sandbox/` (stage 3)

| File | Lines | Verdict | Goes to | Reason and evidence |
| --- | --- | --- | --- | --- |
| `sbpl_filter.rs` | 236 | seam | `seatbelt` | `sbpl_escape` (:6), the filter for an allow and for a deny rule (:10, :21), `rule_anchor`, `glob_deny_matcher`, `deny_rule_reaches_path` and the regex escapers (:198–208). |
| `compile.rs` | 863 | splits | `seatbelt` | Moves: `MacosNetworkAccess` (:60) with `append_macos_network_access` (:736), `append_macos_subpath_mask` (:767), `append_macos_file_mask` (:781), `append_macos_read_boundary` (:808), `emit_denied_ancestor_pins` (:508) and the ordered emission of rule clauses. Stays, as Orbit's assembler: the agent preamble (`(allow file-read*)` at :216 and the operation classes after it), the provider keychain carve-outs, the scratch roots, `~/.orbit/state/logs`, the Cargo cache allows, `macos_plugin_implicit_write_paths` and the ten-directory `SandboxCompileEnv`. |
| `provider_dirs.rs` | 256 | stays | — | One state directory per provider CLI. |
| `spawn.rs` | 116 | seam | `seatbelt` | `TRUSTED_SANDBOX_EXEC_PATHS = ["/usr/bin/sandbox-exec"]` (:6) and spawning the wrapper with inherited descriptors. |
| `probe.rs` | 211 | splits | `seatbelt` | Detection moves: `sandbox_check` on the calling process (:168–177), then a trivial profile applied through `sandbox-exec`, where exit 71 with `sandbox_apply` in stderr means a refused apply (:151). `test_guard` (:41), `macos_sandbox_test_guard` (:130), the deferral notice and the `ORBIT_REQUIRE_SANDBOX_EXEC` and `ORBIT_TEST_FORCE_SEATBELT_REFUSAL` switches stay. |
| `mod.rs` | 55 | stays | — | Re-exports. |

## 5. Build profiles: `crates/orbit-exec/src/build_sandbox/` (stages 3 and 4)

| File | Lines | Verdict | Goes to | Reason and evidence |
| --- | --- | --- | --- | --- |
| `linux.rs` | 204 | splits | `bwrap` | The deny-by-default start, an empty root with only listed paths bound (`push_runtime_table` :56, `push_ro_bind` :127), moves as a plan clause that takes the list. `compile_linux_build_argv` (:19) and `probe(fetch)` (:140) stay. |
| `macos.rs` | 191 | splits | `seatbelt` | `deny_default_preamble` (:54), what a macOS process needs to start under `(deny default)`, and the `subpath` and `physical` renderers (:138–143) move. `runtime_read_filters` (:87), `compile_macos_build_profile` (:102) and the credential denies stay. |
| `mod.rs`, `script.rs`, `script_macos.rs`, `script_macos_inputs.rs`, `script_roots.rs`, `host_line.rs` | 213, 758, 188, 211, 177, 134 | stays | — | Plugin build phases, script profiles and their layout. |
| `supervise.rs` | 466 | stays | — | Orbit's supervision of a build phase. It keeps calling the TCP-only ruleset, from the crate after stage 1. |

## 6. Broker: `crates/orbit-runtime/src/host/plugin/broker/` (stage 2)

| File | Lines | Verdict | Goes to | Reason and evidence |
| --- | --- | --- | --- | --- |
| `peer.rs` | 334 | seam | `broker` | `PeerAnchor` (:39), `authenticate`, `reauthenticate` and the kernel queries: `SO_PEERCRED` (:255), `SO_PEERPIDFD` (:276), `getpeereid` (:291), `LOCAL_PEERTOKEN` (:302), `LOCAL_PEERPID` (:317). It imports three items from Orbit's claim recovery (:31); see [section 7](#7-helpers-the-crate-copies). |
| `server.rs` | 500 | seam | `broker` | The accept loop and the worker pool: `IN_FLIGHT = 4` (:26), `QUEUED = 16` (:29), `IO_TIMEOUT` 10 s (:33), `ANCHOR_WAIT` 10 s (:38), and the watcher that cancels a call when its peer closes. The dispatch result (:393) becomes bytes. |
| `socket.rs` | 252 | seam | `broker` | The run directory: `0o700` (:33), an `owner` file holding the server's pid and start time, a random directory name and the path-length refusal. `BROKER_DIR = "state/plugin-broker"` (:24) stays: the caller names the parent directory. |
| `protocol.rs` | 316 | splits | `broker` | The frame, a four-byte big-endian length then the body, with `MAX_REQUEST_BYTES` 4 MiB (:17) checked before the body is read, moves. `BrokerRequest`, `SCHEMA_VERSION`, the `plugin_broker_*` codes (:20–41) and the mapping from `OrbitError` to a response stay. |
| `client.rs` | 507 | splits | `broker` | The transport moves: connect by deadline, one exchange, the server-identity check (`SO_PEERCRED` :468, `getpeereid` :491), `RESPONSE_BYTES` 4 MiB (:20). The 310 s response timeout (:22) becomes the caller's argument. The refusals for unbrokered tools and the delivery deadline branch stay. |
| `mod.rs` | 263 | splits | `broker` | The lifecycle (bind, anchor, serve, shut down) and the handler trait's shape move. The tool tables (:42–103) and `BrokerDispatch`'s Orbit signature (:111) stay. |

Orbit's callers are unchanged by the port: `orbit-engine/src/context/hosts/plugin_broker.rs` (the `PluginBrokerHandle` trait), `orbit-engine/src/activity_job/cli_runner/plugin_broker.rs`, `orbit-tools/src/plugin/backend/brokered.rs` and `orbit-core/src/adapter/command/dispatch/brokered.rs`.

## 7. Helpers the crate copies

These live outside the sandbox modules and have other users in Orbit, so Orbit keeps its own. The crate takes a private copy, and the stage that brings it adds a parity test to Orbit where one is named.

| Helper | In Orbit | Other users | In the crate | Held equal by |
| --- | --- | --- | --- | --- |
| Glob translation (`**`, `*`, `?`) | `orbit-types/src/policy/glob.rs::compile_glob_regex` (:129) | `orbit-config`, `orbit-store`, `orbit-engine`, `orbit-tools` | `rules`, public | a parity test in `orbit-exec` ([decision](../4_decisions.md#the-glob-grammar-has-two-definitions-held-equal-by-a-test)) |
| Physical path with a missing tail | `orbit-common/src/fs/physical.rs::physical_with_missing_tail` (:96) | 28 files in six crates | `path`, private | a parity test in `orbit-exec` over the cases in Orbit's own tests |
| Private directory create, atomic write | `orbit_common::fs::io` | many | `cw-fs`, already a kit crate | not held equal: stage 2's review compares `cw_fs::private_root` with `create_private_dir_chain` and ports the difference if the kit's is weaker |
| Process start key and parent | `orbit_common::process::ancestry` | Orbit's supervisors and recovery | `process`, public | not held equal: the value never leaves one process |
| Process state, pidfd signal | `orbit_common::process::{identity, signal}` | Orbit's supervisors | `process`, private | not held equal |
| Namespace leader and key | `orbit-runtime/src/stored/recovery_authority/worker.rs` (:239, :255) | Orbit's claim recovery, which stores the key (`worker_namespace_binding`) | `process`, private | not held equal: the crate's anchor is compared in memory and never stored, so Orbit's stored format does not become the crate's contract |

## 8. Tests that move with the code

Each stage ports the unit tests that sit beside the files it moves (`linux_landlock/tests`, `linux_sandbox/tests`, `macos_sandbox/tests`, `build_sandbox/tests`, `broker/tests`) and rewrites them against the crate's public API where STD-04 §R1 asks for it. Orbit's integration suites and goldens stay in Orbit and are the oracle for the switch: `crates/orbit-exec/tests/sandbox/`, `crates/orbit-exec/tests/sandbox_profile_goldens.rs` with its `linux` and `macos` fixture directories, `crates/orbit-core/tests/sandbox_profile_goldens/linux`, and `crates/orbit-cli/tests/tool/{plugin_broker_sandbox,github_broker_sandbox}.rs`.
