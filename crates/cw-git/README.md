# cw-git

Run Git for one repository on Linux or macOS. Pass a physically resolved
absolute root and choose a profile. A root or ceiling with a `..` component is
not physically resolved, and discovery is then not confined to it.

- **Sealed** starts from a cleared environment and uses the supplied search
  path. It turns off system and global config, system attributes, replacement
  objects, lazy fetch, hooks, fsmonitor, signature display in logs and Git
  transports. Use it for the typed reads when an answer should depend on
  the stored objects alone.
- **Operator** takes a captured environment and uses the operator's Git
  configuration, identity, signing and hooks. Filter your application's own
  override and credential variables before passing the snapshot. The runner
  removes Git's repository overrides and sets the discovery ceiling and
  terminal-prompt policy.

```rust,no_run
use cw_git::{Git, Rev};
use std::path::Path;

fn committed_files(root: &Path, search_path: Option<std::ffi::OsString>) -> Result<(), cw_git::Error> {
    let git = Git::sealed(root, search_path);
    let commit = git.commit(&Rev::new("HEAD")?)?;
    let files = git.entries(&commit, "docs")?;
    let ids: Vec<_> = files
        .into_iter()
        .filter(|entry| entry.size.is_some())
        .map(|entry| entry.object)
        .collect();
    let _bytes = git.blobs(&ids, 256 * 1024)?;
    Ok(())
}
```

Name absolute directories in the search path. Without one, the system's
default path is used.

Typed reads, all of a commit's stored objects. They use the profile of the
`Git` value they are called on.

- `Git::commit` resolves a revision to a full `ObjectId`.
- `Git::entries(commit, dir)` lists the non-directory entries beneath `dir`
  recursively. It accepts up to 1 MiB of `ls-tree` output.
- `Git::entries_limited(commit, dir, cap)` is the same listing with your cap, in
  bytes of `ls-tree` output. A listing past the cap is `Error::TooLarge`.
- `Git::entry(commit, path)` reads one path without descending: `Some(Entry)`
  for a file, executable, link or submodule, `None` for an absent path, and
  `Error::NotFile` for a directory. It reads the mode, object id and size, so
  you can check your own limit before `Git::blobs`.
- `Git::blobs(objects, limit)` reads blob bytes in one batch.

Paths are literal and written as the tree holds them: a `.` or `..`
component, an empty component or a leading `/` is refused (`NotFile` from
`entry`, `NotDirectory` from the listings). `Entry::path` is raw bytes from the
tree, so check it before using it as a file path.

In listings and in `entry`, an unknown mode or object type is
`Error::Unreadable` (the read fails closed; map it as you need), and a link
or file whose size Git reports as `BAD` is `Error::ObjectMissing`.

API notes: `Error::NotFile { path, .. }`, kind `Refused`, mirrors
`Error::NotDirectory`. `Error` is exhaustive, so a caller that matches every
variant must change when one is added. Its variants with named fields, `Reply`
and `Entry` are `#[non_exhaustive]`: match them with `..`, since a compatible
release may add a field. `Error::TooLarge` reports blobs past their limit and a
listing past its cap.

Use `Call` to assemble a source-written subcommand and options with values,
validated revisions and literal paths. `Git::run` uses `cw-supervise` for the
deadline, output caps and process group sweep. When the supervisor returns
an interrupted outcome, `Git::run` reports `Error::Interrupted` with kind
`Io`. A caller with its own supervisor can start the child built by
`Git::command` and apply its own limits. It must supply the input bytes
to that supervisor when needed.

`Call::operand` is for an operand that is neither a revision nor a path in
the tree, such as a remote's URL or a refspec. It goes after `--` and, unlike
`Call::path`, leaves Git's pathspec handling alone. `Rev::from(&id)` makes a
revision from an `ObjectId` without a check that cannot fail.

`Call::value` is for an option that must have a value. An option whose value
is optional belongs in `flag`, written as one word.

Repository config is still read. Review custom calls for helper execution,
including filters, diff drivers, aliases and editors. Pass `--no-ext-diff` and
`--no-textconv` to every call that compares content, `log -S` and `log -G`
included, and use only subcommand names that are Git's own, since an alias can
define any other. Sealed also still follows includes in repository config,
`objects/info/alternates` and a `.git` file that points elsewhere.

The sealed restrictions apply to the named Git features. Older Git versions may
ignore the lazy-fetch switch or interpret the fsmonitor pin as a hook name.

The readers do not check that an object still matches its id, so a damaged
object store is not detected here; `git fsck` checks that.

A root that is itself a bare repository is read as one. A caller that wants
only a checkout looks for `.git` first.

The runner itself does not read from the parent environment or discover the
root.

`cargo run -p cw-git --example read_commit -- .` lists the entries of a repository's `HEAD`.
In a project of your own, add what it uses and copy the file to `examples/`:

```sh
cargo add cw-git
```

Enable `test-support` to use `TestRepo`, a temporary, isolated repository
with a fixed identity and branch, plus helpers to run Git and commit
fixture files.

## Moving from 0.1

The variants of `Error` with named fields, `Reply` and `Entry` may gain a field
in a compatible release, so they are `#[non_exhaustive]` now.

- **You name the fields in a pattern.** Add `..`. The compiler points at each
  place.
- **You build one yourself.** That no longer compiles. Give your own error a
  variant for a failure that your program found.
- **A test builds a rare one** to check the code your program gives it. It
  cannot any more. Bring the situation about in a real repository, which
  `TestRepo` makes, or move your code table into a function that the compiler
  checks for completeness, and test the cases you can reach.
