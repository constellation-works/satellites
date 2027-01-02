# cw-sandbox — Bubblewrap contract

What `cw_sandbox::bwrap` promises as stage 4 built it, and what it leaves to the caller. It is Orbit's Bubblewrap compiler with Orbit's policy taken out: the clauses moved, the assembly stayed. Ported at orbit `c4edfa625c`. File names are under `crates/orbit-exec/src/linux_sandbox/` unless another directory is given.

## 1. What it is for

On Linux a child is confined by a mount namespace that `bwrap` builds from an ordered list of options. A caller holds an ordered list of write rules and its own choices for everything else: which caches are writable, which directories are hidden, where the child starts. The module turns the rules into mounts, leaves the caller's options where the caller put them, and builds the command that runs a program under the result.

Bubblewrap applies mounts in the order they are written, and a later mount covers an earlier one. The order of the options is therefore the policy, and the module's first duty is to keep it.

A mount holds a path that exists. That is the difference from the other two backends, and most of this contract follows from it: a deny is a read-only mount over what is there now, so a deny of a name that does not exist yet, or of a wildcard, is something a mount cannot hold.

## 2. The boundary

The [module map, sections 3 and 5](module-map.md#3-bubblewrap-cratesorbit-execsrclinux_sandbox-stage-4-except-where-marked) give each file its verdict. In short:

| Moved | Stays in Orbit |
| --- | --- |
| The read-only host start, the empty root and the render-only start (`root.rs`, `build_sandbox/linux.rs`) | The runtime tables a build root is filled from, and `--chdir` onto its stable workspace path |
| The trusted wrapper and its check (`wrapper.rs`, `spawn.rs`) | The bundled wrapper's path and version |
| The probe, and the probe as another user (`probe.rs`) | The cached outcome, the deferral notice and the test guard |
| Mount selection for a rule list (`rules.rs`), the rule clause and its two modes (`argv.rs`) | `fsProfile` resolution, and the post-run guard built from the expansion |
| The narrow write grants and their paths on disk (`write_grants.rs`) | Which directory is the preparation root |
| The mask, the hide clause and the mount table reader (`mask.rs`, `credentials.rs:121–154`) | The credential list, and creating a directory so that it can be hidden |
| Git metadata under `/tmp` (`git.rs`) | — |
| The alias clause, descriptor binds, their evidence and pinning (`mounts.rs`, `argv.rs:386–438`) | The Cargo cache binds, the stable toolchain aliases and the build-cache directory |

The crate writes no home directory, no cache, no credential path and no runtime path into a plan. Everything of that kind reaches it through `Plan::raw` or as an argument.

## 3. Surface

Every item's contract is in its doc comment.

```rust
pub const WRAPPER: &str = "/usr/bin/bwrap";
pub enum Wrapper { Host, Candidate(PathBuf) }
impl Wrapper {
    pub fn path(&self) -> &Path;
    // `confine` and the probe check a candidate before running it: it must be
    // root-owned all the way up.
}

pub enum Probe { Applied { wrapper, version }, Unselected { host: Shortfall, detail }, Failed { wrapper, detail }, NotLinux }
pub enum Shortfall { Missing, NoDescriptorBind }
pub fn probe(candidate: Option<&Path>) -> Probe;
pub fn probe_as(candidate: Option<&Path>, uid: u32, gid: u32) -> Probe;

/// A write rule list, compiled and expanded by one walk.
pub struct Rules<'a> { /* the list, its matches, what it mounts */ }
impl<'a> Rules<'a> {
    /// Every rule, positive or `!`-marked, must be absolute; otherwise `Error::Relative`
    /// is returned before the filesystem is read.
    pub fn expand(modify: &'a [String], scope: Option<WriteScope<'a>>) -> Result<Self, Error>;
    /// What each wildcard rule matched, for a caller that compares after the run.
    pub fn expansion(&self) -> &Matches<'a>;
    /// Without a narrow re-allow that a later deny covers.
    pub fn writable_roots(&self) -> &[PathBuf];
}
pub enum Unmountable { Refuse, Defer }
/// What the rule clause could not mount. `denies` is what `Refuse` would have refused.
#[must_use] #[non_exhaustive]
pub struct Unmounted { pub grants: Vec<Unsatisfied>, pub denies: Vec<UnmountedDeny> }
#[non_exhaustive]
pub struct UnmountedDeny { pub rule: String, pub reason: String }

pub struct Plan { /* the options, and the open mount sources they name */ }
impl Plan {
    pub fn host_readonly(wrapper: Wrapper) -> Result<Self, Error>;
    pub fn empty_root(wrapper: Wrapper, network: Network) -> Self; // Network { Host, None }
    /// The host start without the host's entries. Cannot be launched.
    pub fn render_only() -> Self;
    pub fn args(&self) -> &[String];
    pub fn wrapper(&self) -> &Wrapper;
    pub fn evidence(&self) -> &[Evidence];
    /// Descriptors for the child. A mount source on or below a target is
    /// passed as a copy above every target. The plan and the command hold each source.
    pub fn inherit(&mut self, fds: &[Inherited]);
    /// `<wrapper> <options> -- <program> <args>`, with an empty environment.
    pub fn confine(&self, program, args) -> Result<Command, Error>;
    /// The caller's trusted options, appended verbatim.
    pub fn raw(&mut self, args);
    pub fn chdir(&mut self, cwd: &Path) -> Result<(), Error>;
    pub fn git_metadata(&mut self, cwd: &Path) -> Result<(), Error>;
    pub fn restore_scratch(&mut self, rules: &Rules<'_>) -> Result<(), Error>;
    /// The mounts of the rule list. Returns the grants and the denies it could not mount.
    pub fn rules(&mut self, rules: &Rules<'_>, unmountable: Unmountable) -> Result<Unmounted, Error>;
    pub fn runtime(&mut self, directories: &[PathBuf], files: &[PathBuf], readable: &[PathBuf]) -> Result<(), Error>;
    pub fn alias(&mut self, pairs: &[(PathBuf, PathBuf)]) -> Result<(), Error>;
    pub fn mask(&mut self, mask: &Mask, mounts: &Mounts) -> Result<(), Error>;
    /// Each path is hidden as what it is. Returns the paths that do not resolve.
    pub fn hide(&mut self, paths: &[PathBuf], mounts: &Mounts) -> Result<Vec<PathBuf>, Error>;
    pub fn hold_at(&mut self, destination: &Path, source: BorrowedFd<'_>) -> Result<(), Error>;
    pub fn bind_by_descriptor(&mut self, authority: Vec<Authority>) -> Result<(), Error>;
    pub fn pin(&mut self, root: &Path) -> Result<(), Error>;
}

pub struct Mask { pub sentinel: PathBuf, pub targets: Vec<PathBuf>, pub files: Vec<PathBuf> }
pub struct Mounts { /* a mount table */ }
impl Mounts {
    pub fn host() -> Result<Self, Error>;
    /// For a test. Any table but the child's own switches the check for another path off.
    pub fn parse(text: &[u8]) -> Self;
    /// Another path at which `target` is reachable through a second mount.
    pub fn alias(&self, target: &Path) -> Result<Option<PathBuf>, Error>;
}

pub struct Authority { pub destination: PathBuf, pub source: fd::Source }
#[non_exhaustive]
pub struct Evidence { pub destination: PathBuf, pub source_fd: i32, pub device: u64, pub inode: u64 }

pub enum PathKind { File, Directory }
#[non_exhaustive]
pub struct WriteGrant { pub rule: String, pub path: PathBuf, pub kind: PathKind }
#[non_exhaustive]
pub struct Unsatisfied { pub rule: String, pub path: PathBuf, pub reason: String }
#[non_exhaustive]
pub struct Prepared { pub created: Vec<PathBuf>, pub unsatisfied: Vec<Unsatisfied> }
/// Both return `Error::Relative` for any relative rule, positive or `!`-marked,
/// before reading the filesystem.
pub fn write_grants(modify: &[String]) -> Result<Vec<WriteGrant>, Error>;
pub fn prepare_write_grants(modify: &[String], root: &Path) -> Result<Prepared, Error>;
```

The module's own documentation gives the order a caller writes the clauses in.

## 4. Guarantees

1. **A trusted wrapper.** `/usr/bin/bwrap` is run by its path. A candidate the caller adds must be a regular executable file, not setuid or setgid, owned by root and not writable by group or others, and so must every directory above it; a symbolic link at any level is refused, not followed. The probe checks a candidate before executing it. Command construction checks the same trust predicate again (`wrapper.rs:88–115`, `spawn.rs:63–66`). `PATH` is never read.
2. **A read-only host with its own `/tmp`, `/dev` and `/proc`.** `host_readonly` binds each top-level entry of `/` read-only, keeps a symbolic link in `/` as a link, and seals the root. `/` must be owned by root and not writable by group or others, and each link in it must be root-owned. Link mode bits are ignored. Every namespace but the network's is new, the child has a new session, and it dies with its parent (`root.rs`).
3. **The caller's order.** Each clause appends where the plan ends. A clause that returns an error appends nothing. An alias resolves its host path, inherits the last covering bind or defaults to read-only, then repeats the applicable mounts in order.
4. **A deny inside an allow holds.** The rule clause first writes a writable bind for each positive rule that is not a narrow re-allow. Then, in rule order, it writes for each deny the writable anchors of guarantee 5 followed by a read-only bind for each of its paths, and for each narrow re-allow beneath a deny a writable bind. A positive rule above a deny, or equal to it, cannot undo it, and a re-allow that a later deny covers is neither bound nor counted as a writable root (`argv.rs:202–260`).
5. **What holds a deny is a mount point.** Before a deny's read-only bind, each directory above its path that is writable at that point is bound onto itself, parent first, so it cannot be renamed aside with the deny in it. The anchors are chosen from the mounts written so far, earlier `--bind PATH PATH` options and narrow re-allows among them: a directory beneath a re-allow is anchored, and one whose earlier bind a broader `--bind` has covered is bound again. A directory that is already the target of the last bind covering it is not bound twice. `restore_scratch` does the same, read-only, for the directories under `/tmp` that Bubblewrap would otherwise create writable on the private `/tmp` (`argv.rs:167`).
6. **A deny no mount can hold is refused, or handed to the caller.** Under `Unmountable::Refuse` the clause refuses a deny that can name a path under a writable mount and has no path to mount, or is a wildcard other than a trailing `/**`; and a deny that matches a dangling link, wherever it is. A deny that names nothing under a writable mount needs no mount, and an absent one is not an error. A path beneath a regular file is absent too, because nothing can exist there, if the rule spells the file's own path. Reached through a link or a `..` it counts as a path that cannot be inspected, which `Refuse` returns as an error. A deny is under a writable mount when the path it leads to is, and also when any name on its way is looked up in a writable directory, the names of each link followed included: such a name can be replaced, so where the path leads is not settled. A step that cannot be inspected counts the same way. A deny whose path exists and has no wildcard is mounted where it leads, whatever is on its way; what is there is held, the name is not. A wildcard matches a link and is mounted where that link leads, but it does not go through one: a deny for a path behind the link is written with that directory's own path. Under `Unmountable::Defer` none of these is refused: what exists is mounted, `Unmounted::denies` lists each deny that `Refuse` would have refused, with the same reason, or, where its path cannot be inspected, that error with the operating system's cause, and `Rules::expansion` holds the matches of each wildcard rule, for a caller that expands again after the child ends and compares. A wildcard deny is listed though its present matches are mounted, because a later name is not held (`argv.rs:207–233`, `:309–323`).
7. **A scoped rule keeps its place.** A rule the caller lists in a `WriteScope` must have its literal part at its own physical path under the scope's root, and so must each path it mounts. A link that redirects either refuses the plan. A rule outside the scope, and every deny, is mounted where it resolves (`rules.rs`).
8. **A hidden path is hidden, or the plan is refused.** `mask` and `hide` refuse when the child would still reach the path: through a bind the plan makes from it to another place, or through another mount of its filesystem in the mount table, confirmed by device and inode. What a mount beneath the path shows is looked up the same way, and only a place outside the path counts. `hide` also refuses when the plan binds a path onto itself at or inside the hidden one, which hiding would take away, except for the host view's own top-level binds on a `host_readonly` plan, which hiding a top-level directory is meant to cover. A path beneath a directory also listed in the same call passes the same checks, a second mount of it counting only when it is outside that directory, and gets no mount of its own, so a mask of nested directories starts and a hidden directory does not name what is hidden in it. `hide` hides a directory or a regular file as what it is and refuses anything else (`mask.rs`, `mount.rs`, `credentials.rs:126–142`).
9. **A descriptor mounts the object that was opened.** `bind_by_descriptor` puts an open object in place of a writable bind and records its device and inode beside the descriptor number; a destination the plan does not bind is refused. Every other bind of that path is mounted by descriptor too, with the access it had. `pin` opens every bound path under a root without following a link, checks that the object opened is still the one at that path, and mounts it by descriptor. `hold_at` does it for one destination from a descriptor the caller holds. Each descriptor reaches `bwrap` at the number its argument names, a copy above every `inherit` target where the plan's own number is on or below one, and the plan and the command keep it open (`argv.rs:386–438`, `mounts.rs:132–146`, `spawn.rs:31–48`).
10. **A grant's path is created only where the rules grant it.** `write_grants` reads the narrow re-allows off the same list the plan mounts. `prepare_write_grants` creates an absent one inside the caller's root, a directory owner-only and a file empty, and refuses a path that is a link, resolves through one, leaves the root or exists as the wrong kind. Outside the root it creates nothing and returns the grant (`write_grants.rs`).
11. **An empty environment, and no launch that is not real.** The command's environment is cleared, so the program gets what the caller adds and `PWD`, which Bubblewrap sets to the directory it starts the program in. A plan from `render_only` cannot be launched, and no plan can be off Linux.
12. **A failed probe is a refusal.** `probe` runs `/bin/true` in the namespaces and mounts a plan starts from, with an empty environment, ten seconds and capped output. Anything but success is `Failed` or `Unselected`, never a weaker yes. `probe_as` drops the supplementary groups, the group and the user in the child before the wrapper runs (`probe.rs:115–138`).
13. **Every rule is absolute.** `Rules::expand`, `write_grants` and `prepare_write_grants` refuse any relative rule—exact, trailing `/**` or wildcard, positive or `!`-marked—with `Error::Relative` before reading the filesystem, whatever the working directory holds. `prepare_write_grants` checks the rule list before canonicalizing `root`.

## 5. What it does not promise

- **Raw options require trust.** The plan scans triples beginning with literal `--bind` or `--ro-bind`. Values spelled like flags can match. The scan does not interpret `--dev-bind`, optional binds or descriptor binds. Use physical paths for raw mounts, especially when masking or hiding. A later mount can cover a deny.
- **The wrapper is checked by path.** Neither the probe nor `confine` pins the binary. Keep its path trusted through spawn. A replacement satisfying the same predicate passes.
- **An empty root starts writable.** To seal it, append `--remount-ro /` after adding the mounts.
- **Reads are not restricted.** Over `host_readonly` the child reads everything the user can, except what `mask` or `hide` covers. `empty_root` shows only what the caller binds.
- **The host's wrapper is trusted by its path.** `/usr/bin/bwrap` gets no ownership check: a host whose `/usr/bin` an attacker can write is not one this module defends.
- **The network is the host's** unless the plan starts from `empty_root` with `Network::None`.
- **No system call filter and no capability drop** beyond what Bubblewrap does itself.
- **A deny holds what exists when the plan is written.** A name created afterwards under a wildcard deny is not mounted. `Unmountable::Refuse` refuses such a plan where it matters; `Unmountable::Defer` leaves the check after the run to the caller.
- **A restored scratch directory is shown.** `restore_scratch` binds the host's directory read-only, so the child reads what else it holds.
- **The mount table is read once.** A mount made after `Mounts::host` returned is not seen.
- **What is not there is not hidden.** `hide` returns the paths that do not resolve, and `mask` skips a missing file. Neither holds a path created there later.
- **A hidden file may not open.** `mask` puts `/dev/null` over a file as a device, so it reads empty. `hide` binds it read-only, and such a bind refuses to open a device, so the file cannot be opened at all.
- **The polite stop reaches `bwrap`, not the program** ([design, section 10](../2_design.md#10-limits)).

## 6. Established in stage 4

Tests named here are in `crates/cw-sandbox/tests/`: `bwrap.rs` holds the arguments and the refusals, on every Unix; `bwrap_enforce.rs` runs real children, on Linux.

- **The acceptance cases.** `Refuse` refuses an absent exact deny and an absent subtree deny under a writable root, a wildcard deny there, and a deny that matches a dangling link outside every writable root, each leaving the plan as it was and creating nothing (`bwrap.rs`, `refuse_mode_refuses_a_deny_no_mount_can_hold`). An absent deny outside every writable root compiles with no mount (`refuse_mode_allows_an_absent_deny_no_writable_mount_reaches`). A deny beneath a regular file is answered in the same two ways, and refused or listed when another spelling leads there (`a_deny_beneath_a_regular_file_is_answered_as_an_absent_one`). A deny whose path runs through a writable directory is refused or listed wherever it leads; one whose names all lie in directories that are not writable is accepted, links included (`a_deny_whose_path_runs_through_a_writable_directory_is_not_held`, `a_link_beside_a_writable_file_does_not_unsettle_a_deny`). `Defer` mounts what exists and lists those same denies, and a name created afterwards shows in a second expansion (`defer_mode_mounts_what_exists_and_gives_the_expansion_to_compare`).
- **The kernel's answer.** A child writes where the rules allow and nowhere else, cannot write, create in or move a denied directory, and writes a re-allowed one inside it (`bwrap_enforce.rs`, `writes_follow_the_rules_in_order`). A directory above a deny cannot be renamed aside (`a_directory_above_a_deny_cannot_be_renamed_aside`), including when a covering bind or a narrow re-allow was written first (`a_directory_above_a_deny_inside_a_narrow_reallow_cannot_be_renamed_aside`, `a_deny_parent_covered_by_a_broader_bind_cannot_be_renamed_aside`; arguments in `bwrap.rs`, `a_deny_beneath_a_narrow_reallow_pins_its_writable_parents` and `a_deny_parent_covered_by_a_broader_bind_is_reanchored`). Under the private `/tmp` the same holds only with `restore_scratch`; without it the directory moves and a file is planted in the deny's place, which the test runs as its control (`a_deny_under_the_private_tmp_keeps_the_directories_above_it`).
- **Descriptors.** With the path replaced after the plan was written, the child writes the object that was opened, for `bind_by_descriptor` and for `pin`; a path that has become a link, or lies behind one, is refused by `pin` (`a_descriptor_mount_is_the_object_that_was_opened`, `a_pinned_mount_is_what_was_checked_and_a_link_is_refused`).
- **Hiding.** A masked directory shows the stand-in and a masked file reads empty; a hidden directory is empty and what the child writes there never reaches the host (`a_mask_shows_the_stand_in_and_an_empty_file`, `a_hidden_directory_is_empty_and_what_is_written_there_stays_inside`). With nested directories the mask starts and shows the stand-in, and a hidden directory lists nothing (`a_mask_of_nested_directories_starts_and_shows_the_stand_in`, `a_hidden_directory_does_not_name_what_is_hidden_beneath_it`). The refusals are in `bwrap.rs`, `a_mask_the_child_could_get_around_is_refused`, `a_listed_file_under_a_listed_directory_is_checked_for_other_mounts` and `what_a_mount_beneath_a_hidden_directory_shows_is_checked_elsewhere`, with a kernel mount table in `bwrap_enforce.rs`, `a_real_mount_beneath_a_hidden_directory_is_checked_elsewhere`; hiding a top-level directory of the host view succeeds there unless the caller granted a path at or inside it (`a_hide_on_the_host_view_succeeds_unless_the_plan_grants_inside_it`).
- **Relative rules.** `bwrap_rule_entry_points_require_absolute_rules` in `bwrap.rs` checks that `Rules::expand`, `write_grants` and `prepare_write_grants` return `Error::Relative` for exact, trailing `/**`, wildcard, empty and `!!` rules (positive and `!`-marked), both alone and mixed with absolute rules, even when the path exists under the working directory or when the scope or preparation root does not exist, while absolute rules keep their results.

**How the tests are held.** The enforcement tests skip, with a `SKIP:` line, on a host where the probe does not answer `Applied`. The Linux CI job verifies the runner’s preinstalled Bubblewrap and sets `CW_SANDBOX_REQUIRE_BWRAP=1`, which makes that skip a failure. The argument tests start from `render_only`, so the expected options are the same on Linux and macOS.

**Differences from the design's sketch.**

- **The rules are expanded first, then mounted.** The sketch gave `plan.rules` the rule list. `Rules::expand` walks the filesystem once and `restore_scratch` and `rules` both read its result, so the two clauses and what the caller compares afterwards cannot come from different walks. The mode the sketch called `Report` is `Defer`.
- **The caller's own binds are `raw`.** The sketch had `bind_writable`. The rule clause counts earlier writable identity binds when selecting anchors and checking overlap.
- **Two clauses hide.** The sketch had one `mask`. Orbit has two shapes, a stand-in directory over a home location and an empty filesystem over a credential path, with different refusals, and both moved.
- **`confine` builds the command**, as in the Seatbelt module and for the same reason. The command owns the open mount sources, so there is no guard to hold.

**Differences from Orbit.**

- **Anchors follow the mount order.** Orbit binds the writable directories above every deny in one pass, after the positive writable binds (`argv.rs:189`). The crate binds them before each deny's read-only bind, from the mounts in place then.
- **A covered path gets no mount.** Orbit mounts every listed directory to mask and every hide target, one beneath another listed directory included, but not a mask file beneath a masked directory, which it skips. The crate checks each and mounts only the topmost.
- **A shadowed re-allow is no writable root.** Orbit's `positive_mount_roots` counts every positive rule, a narrow re-allow that a later deny covers included. The crate leaves such a re-allow out of `writable_roots` and does not bind it, so under `Unmountable::Refuse` it accepts an absent or wildcard deny beneath such a re-allow that Orbit refuses, and `restore_scratch` chooses different scratch anchors.
- **The program is not part of the plan.** Orbit's plan ends with the program and its arguments. The crate's plan is the options only, and `confine` writes `--` before the program, so a program whose name starts with `-` is not read as an option.
- **A path that is not UTF-8 is refused.** Orbit writes it with the replacement character, which is an option that names another path. The crate returns `Error::NotText`.
- **One list to hide.** Orbit's hide clause takes directories and files apart and skips a file named among the directories. The crate takes one list, hides each entry as what it is and returns what was not there.
- **The mount table keeps its bytes.** Orbit reads the table as text, replacing what is not UTF-8. The crate parses bytes, so a mount point with such a name is compared as it is.
- **The probe's environment is empty.** Orbit's probe inherits its process's environment. The trial and the help query run with none, as a confined child does.
- **Nothing is cached.** Orbit remembers a settled probe for the process. The crate holds no global state; a caller keeps the answer.
- **A mount source is any open descriptor.** Orbit's authority is an `Arc<File>`. The crate takes `fd::Source`, an `Arc<dyn AsFd + Send + Sync>`, so a caller that opened the directory with another library passes what it holds.
- **`Unmountable` replaces a flag.** Orbit's compiler takes `managed_worktree: bool` and builds the post-run guard itself. The crate takes the mode, returns the denies it could not mount and gives the expansion; the guard stays in Orbit.
