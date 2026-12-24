# cw-sandbox — Seatbelt contract

What `cw_sandbox::seatbelt` promises as stage 3 built it, and what it leaves to the caller. It is Orbit's Seatbelt compiler with Orbit's policy taken out: the clauses moved, the assembly stayed. Ported at orbit `c4edfa625c`; the files below last changed at `8710f0e49e`. File names are under `crates/orbit-exec/src/macos_sandbox/` unless another directory is given.

## 1. What it is for

On macOS a child is confined by a profile: SBPL text that `/usr/bin/sandbox-exec` hands to the kernel. A caller holds two ordered rule lists, what may be read and what may be modified, and its own clauses for everything else. The module turns the rule lists into clauses, leaves the caller's clauses where the caller put them, and builds the command that runs a program under the result.

SBPL decides an operation by the last clause that matches it. The order of the clauses is therefore the policy, and the module's first duty is to keep it.

That holds between clauses that name the operation alike. On macOS 27 a clause that names one operation (`file-read-metadata`) wins over a general one (`file-read*`), wherever each stands; on earlier versions the last one won. The crate writes its clauses so that both rules give the same answer: every read deny and every read re-allow names `file-read-metadata` beside `file-read*`, because `deny_default` allows that operation by name. A caller's own line has to do the same; `Profile::raw` says how. On macOS 27 a clause without a filter also gives way to every clause with one, wherever each stands, so `(deny network*)` does not take back a caller's filtered network grant.

## 2. The boundary

The [module map, sections 4 and 5](module-map.md#4-seatbelt-cratesorbit-execsrcmacos_sandbox-stage-3) give each file its verdict. In short:

| Moved | Stays in Orbit |
| --- | --- |
| Escaping and the filter a rule compiles to (`sbpl_filter.rs`) | The agent preamble and its operation classes (`compile.rs:216`) |
| The three rule clauses and the ancestor pins (`compile.rs:326–355`, `:508–610`) | The default credential denies and the provider re-allow between them |
| The network clause, the two masks and the read boundary (`compile.rs:736–863`) | The scratch roots (`compile.rs:13`), the provider state and keychain clauses, the Cargo cache allows |
| The deny-default start (`build_sandbox/macos.rs:54`) | The runtime tables and `compile_macos_build_profile` |
| The trusted wrapper and the command (`spawn.rs`) | The child's environment, streams and working directory |
| The apply probe (`probe.rs:151`, `:168–177`) | The test guard, the deferral notice and the two `ORBIT_*` switches |

The crate writes no system path and no credential path into a profile. Everything of that kind reaches it through `Profile::raw` or as an argument.

## 3. Surface

Every item's contract is in its doc comment.

```rust
pub struct Profile { /* the text */ }
impl Profile {
    /// `(version 1)(deny default)` and what any process needs to start.
    pub fn deny_default() -> Self;
    /// Nothing; the caller writes the start with `raw`.
    pub fn empty() -> Self;
    pub fn text(&self) -> &str;
    /// `sandbox-exec -p <text> -- <program> <args>`, with an empty environment.
    pub fn confine(&self, program, args) -> Result<Command, Error>;
    /// The caller's own text, unread.
    pub fn raw(&mut self, text: &str);
    /// One `file-write*` clause per rule, in order.
    pub fn write_rules(&mut self, modify: &[String], scope: Option<&WriteScope<'_>>) -> Result<(), Error>;
    /// A write deny on each writable entry above a denied path. Returns the directories it could not list.
    pub fn pin_denied_ancestors(&mut self, read: &[String], modify: &[String], scratch_roots: &[PathBuf]) -> Result<Vec<PathBuf>, Error>;
    /// One deny of `file-read*` and `file-read-metadata` per `!` rule, in order.
    pub fn read_denies(&mut self, read: &[String]) -> Result<(), Error>;
    /// A caller that wants nothing added does not call it.
    pub fn network(&mut self, network: Network);
    pub fn mask_subpaths(&mut self, subpaths: &[PathBuf]) -> Result<(), Error>;
    pub fn mask_files(&mut self, files: &[PathBuf]) -> Result<(), Error>;
    pub fn read_boundary(&mut self, boundary: ReadBoundary<'_>) -> Result<(), Error>;
}
/// Three lists of one type and opposite meanings, so each is named.
pub struct ReadBoundary<'a> { pub denied_subpaths: &'a [PathBuf], pub readable_subpaths: &'a [PathBuf], pub readable_files: &'a [PathBuf] }
pub enum Network { None, Loopback }
// `WriteScope` is `cw_sandbox::rule::WriteScope`, the one Bubblewrap's rules take too.

pub enum Probe { Applied, Refused(String), Absent(String), Failed(String), NotMacos }
pub fn probe() -> Probe;               // asks now
pub fn probe_once() -> &'static Probe; // once for the process, a refusal included
pub const WRAPPER: &str = "/usr/bin/sandbox-exec";

// For a caller's own clauses.
pub fn escape(value: &str) -> String;
pub fn regex_escape(value: &str) -> String;
pub fn subpath(path: &Path) -> Result<String, Error>;
pub fn literal(path: &Path) -> Result<String, Error>;
pub fn deny_rule_reaches(rule: &str, path: &Path) -> Result<bool, Error>;
```

The last five exist because Orbit's assembler uses their originals outside the filter file: `sbpl_escape` in `compile.rs`, `provider_dirs.rs` and the build profiles, the regex escapers in `provider_dirs.rs`, and `deny_rule_reaches_path` at `compile.rs:411`.

## 4. Guarantees

Each is ported from Orbit unless section 6 says otherwise, and each is a line in stage 3's security review.

1. **One wrapper.** `sandbox-exec` is `/usr/bin/sandbox-exec` (`spawn.rs:6`). It must be an executable regular file, and it is looked up when the command is built, not only at the probe. `PATH` is never read and a caller cannot add a candidate.
2. **Physical, escaped paths.** A rule's literal part, above its first wildcard, and every path argument is resolved through its links before it is written, because the kernel compares physical paths. A `"` and a `\` are escaped (`sbpl_filter.rs:6`). The wildcard part of a rule goes into a regex with every regex metacharacter escaped and each ASCII letter as a two-letter class, since macOS resolves names without regard to case and `sandbox-exec` rejects `(?i)`.
3. **The caller's order.** Each call appends where the profile ends. The three rule clauses are separate calls so that a caller's lines sit between them, and a read deny outranks the general allows before it, a caller's re-allow included (`compile.rs:326–355`).
4. **A scoped write rule keeps its place.** A rule listed in the scope is written as given, and only if its literal part is its own physical path and lies under the scope's root (`sbpl_filter.rs:23–34`). A rule the scope does not list is resolved and granted where it physically is.
5. **What holds a denied path is pinned.** Each existing writable entry above a path that a read or a write rule denies gets `(deny file-write* (literal ...))`. Writable means under a positive write rule, or strictly under a scratch root. For a glob deny, each existing match is found by one walk per search root that follows no link, and the writable directories between the match and the glob's anchor are pinned (`compile.rs:508–610`). The masks and the read boundary pin every existing directory above their paths.
6. **A read-denied path stays where its deny is.** Each read deny is written with `(deny file-write-unlink ...)` on the same filter. A read-denied entry cannot be renamed, an entry inside a read-denied directory cannot be moved out of it, and the directory cannot be swapped with another, so none of it can be read under a new name. The read boundary's denied trees are held the same way, with each readable tree it re-allows left out of the deny, since that tree is readable under any name and its owner deletes and replaces files in it. New in the crate: see section 6.
7. **No profile, no run.** The probe asks the kernel whether this process is already sandboxed, then applies a permissive profile to `/usr/bin/true` with a ten-second deadline. Only exit 71 with `sandbox_apply` in the error output is a refusal; any other failure is a failure (`probe.rs:151`). This stderr check is a narrow `STD-02@16 §R10` waiver recorded in [4_decisions.md](../4_decisions.md#seatbelt-probe-classifies-exit-71-with-sandbox_apply-from-stderr); if the diagnostic wording changes, the probe still fails closed as `Probe::Failed` (`available() == false`). A profile that cannot be applied ends `sandbox-exec` before the program runs.
8. **An empty environment.** The command's environment is cleared, so nothing of the caller's process reaches the child unless the caller adds it (`spawn.rs`).
9. **Nothing half-written.** A call that returns an error appends nothing.

## 5. What it does not promise

- **`raw` is unread.** A caller's line can allow anything, and one placed after a deny outranks it. On macOS 27 one that names a single operation the crate's denies do not name (`file-read-data`, `file-write-data`) outranks a later deny too, a mask included, and a network grant with a filter outranks the network clause.
- **A denied path's existence is not kept secret.** The read denies, the read boundary and the masks close a path's content, its listing and its size, owner and times. They do not promise to hide whether a path is there, or whether it is a file or a directory.
- **A read-denied entry cannot be removed.** Seatbelt has one operation, `file-write-unlink`, for removing a name and renaming it. Guarantee 6 denies it, so a confined process can write a read-denied file but not delete it, nor replace it by renaming another file onto it. The same holds for everything beneath a tree the read boundary denies, a re-allowed file included, and not for a re-allowed tree.
- **No pin for a later name.** A glob deny denies a name created after the profile was written; the directories above that name are not pinned. A match inside a directory that could not be listed is not pinned, and the directory is returned.
- **No wildcard character in a rule's name.** `*` and `?` are always wildcards in a rule. The masks take paths and write such a name as itself.
- **No check of the profile.** It is text until `sandbox-exec` applies it.
- **No port rules.** `Network::Loopback` allows every loopback port and every Unix socket not masked.
- **No check of the wrapper beyond that it is an executable regular file.** It is trusted because `/usr/bin` is on the sealed system volume; its owner and its permission bits other than the execute bit are not compared.
- **No program lookup.** `sandbox-exec` resolves a program name with no `/` on its own default path.
- **Seatbelt cannot be applied twice.** Inside another Seatbelt sandbox the probe answers `Refused` and there is nothing weaker to fall back to.

## 6. Established in stage 3

Tests named here are in `crates/cw-sandbox/tests/`: `seatbelt.rs` holds the profile text, on every Unix; `seatbelt_enforce.rs` runs real children, on macOS.

**Differences from the design's sketch.**

- **`confine` builds the command.** The sketch passed a command in. A `std::process::Command`'s program cannot be replaced and its streams and hooks cannot be copied, so `confine` takes the program and its arguments and returns the wrapper's command. The caller adds the environment, the working directory, the streams and inherited descriptors to that one. There is no guard: nothing has to stay open until the spawn.
- **`write_rules` takes an optional scope**, since a caller with no workspace has none.

**Differences from Orbit.**

- **Options end before the program.** Orbit passes the program straight after the profile. `sandbox-exec` then reads a program named `-Dkey=value` as its own option and runs the first argument instead. The port writes `--` first (`seatbelt_enforce.rs`, `a_program_name_that_starts_with_a_dash_is_not_an_option`). Orbit's arguments change by that one element at its switch.
- **A relative rule is refused.** Orbit writes one into the profile as it stands (`sbpl_filter.rs`, `physical_rule`). The kernel compares absolute paths, so such a clause matches nothing, and a deny written that way denies nothing. The crate reads no working directory to resolve it against and refuses it (`seatbelt.rs`, `a_relative_rule_or_path_is_refused`).
- **A physical path that is not UTF-8 is refused.** Orbit writes it with the replacement character, a clause that names a path which is not the one asked for. macOS file systems refuse such a name, so this is reachable only where a profile is written and not run (`seatbelt.rs`, `a_physical_path_that_is_not_utf8_is_refused_not_respelled`, on Linux).
- **The scope check does not use `physical`.** Orbit compares a rule's prefix with `resolve_symlinks`, which follows a dangling link to its target. The crate's `physical` treats a dangling link as a missing name, which would let a scoped rule through a link whose target does not exist yet. The port walks the prefix itself: every existing component must be spelled as the filesystem spells it and none may be a link. The outcomes are Orbit's (`seatbelt.rs`, `a_scoped_write_rule_whose_physical_path_leaves_its_scope_is_refused`, eleven cases).
- **A read-denied entry cannot be renamed.** Orbit's pins cover what is above a denied path and leave the path itself writable (`compile.rs`, the comment on `emit_denied_ancestor_pins`). Under Orbit's clauses a confined child renamed a read-denied directory, moved a file and a directory out of it, and swapped it with a readable one by `renameatx_np`, and read each afterwards. The crate writes a `file-write-unlink` deny beside each read deny, which refuses all four and leaves the entry's contents writable. A pin on the entry would have denied writing it. The cost is in section 5: the entry cannot be removed (`seatbelt_enforce.rs`, `a_read_denied_entry_in_a_writable_tree_cannot_be_moved_out_of_its_deny`, with the read deny alone as its control). Orbit's profile gains one line per read deny at its switch.
- **The read boundary holds its denied trees.** Orbit at `c4edfa625c` writes the boundary's read denies alone. Where a write allow or a scratch root covers a denied tree, an entry in it could be moved out and read. The crate writes `(deny file-write-unlink ...)` beside each, with `(require-not (subpath ...))` for each readable tree inside. Orbit's own fix has the same clause.
- **`regex_escape` escapes `*` and `?`.** Orbit's escaper (`sbpl_filter.rs`, `push_regex_escaped`) leaves both alone, which is right inside its glob translation, where a wildcard never reaches it, and wrong for the public function: a name `a*b?c` escaped for a caller's own regex clause matched `aaaaabc` and not itself. The crate escapes both (`seatbelt_enforce.rs`, `a_name_escaped_for_a_callers_regex_is_that_one_name`). Found by stage 3's security review. Orbit's callers of its escaper in `provider_dirs.rs` are to be checked at its switch.
- **Scratch roots are resolved.** Orbit compares them as given. One spelled through a link, or as `/tmp` on macOS, then matched no physical entry and its pins were dropped without a word. The crate resolves each like every other path and refuses a relative one (`seatbelt.rs`, `a_scratch_root_spelled_through_a_link_pins_the_same_tree`). Found by the review.
- **Loopback repeats whole clauses.** Orbit collects the socket denies to repeat by line. A masked path that holds a newline spans two lines, and its first line alone left a string open, so the profile could not be applied: closed, not open, but a refusal nobody asked for. The crate reads the profile clause by clause, strings and comments respected (`seatbelt.rs`, `loopback_repeats_a_socket_deny_whose_path_spans_lines_whole`). Found by the review.
- **Unlisted directories are a value.** Orbit logs a directory it may not list and goes on. The crate logs nothing and returns them (`seatbelt.rs`, `a_directory_that_cannot_be_listed_is_skipped_and_reported`).
- **The probe has no switch.** Forcing a refusal and failing a run that would skip are Orbit's test controls and stay there. The trial runs through `cw-supervise`, the crate's first use of it outside tests.

**Questions the design left to this stage.**

- **Can any byte other than `"` and `\` end a string literal?** None found. A directory named with a quote, a backslash, a trailing backslash, a newline, a tab, a closing parenthesis followed by a clause, a semicolon and a `#`, and a quote followed by clauses is denied as itself by a `subpath`, a `regex` and a `literal` clause, with the file beside it still readable (`seatbelt_enforce.rs`, `a_path_with_quotes_backslashes_and_newlines_is_denied_as_itself`). A NUL cannot reach a profile: a path cannot hold one and `Command` refuses an argument with one.
- **The acceptance case.** A read deny, a caller's re-allow between the clauses and a writable ancestor: the read is refused, the ancestor cannot be moved, and with the re-allow placed last the read succeeds, which shows the order is what decides (`seatbelt_enforce.rs`, `a_read_deny_after_a_callers_reallow_still_denies`).
- **What the pins leave open.** Nothing above the entry; the entry itself was open and is closed by guarantee 6. The read boundary's denied trees are held as well (`seatbelt_enforce.rs`, `a_read_boundary_holds_what_it_denies_where_writes_are_allowed`, with the read deny alone as its control).

**How the tests are held.** The enforcement tests skip, with a `SKIP:` line, on a host where the probe does not answer `Applied`. The macOS CI job sets `CW_SANDBOX_REQUIRE_SEATBELT=1`, which makes that skip a failure. The profile text tests use paths that exist nowhere, which resolve to themselves, so the expected text is the same on Linux and macOS.

## 7. Readers and size

The module keeps one value: the answer of `probe_once`. It writes no file and logs nothing. A profile is a string the caller holds; its size is one clause per rule, one per pinned directory and one or two per masked path.
