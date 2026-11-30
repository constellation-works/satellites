# cw-git

Run Git for one repository on Linux or macOS. Pass a physically resolved
absolute root and choose a profile.

- **Sealed** starts from a cleared environment and uses the supplied search
  path. It turns off system and global config, replacement objects, lazy
  fetch, hooks, fsmonitor and Git transports. The typed readers use this
  profile when an answer should depend on the stored objects alone.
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

Typed reads, all of a commit's stored objects:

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

In listings and in `entry`, an unknown mode or object type is
`Error::Unreadable` (the read fails closed; map it as you need), and a link
or file whose size Git reports as `BAD` is `Error::ObjectMissing`.

API notes: `Error::NotFile { path }`, kind `Refused`, is new. It mirrors
`Error::NotDirectory`. `Error` is exhaustive and cw-git 0.1.0 has not been
released, so adding it breaks no published consumer. `Entry` and `EntryKind`
are unchanged. `Error::TooLarge` now also reports a listing past its cap,
which `Git::entries` previously reported as `Error::OutputLimit`.

Use `Call` to assemble a source-written subcommand and options with values,
validated revisions and literal paths. `Git::run` uses `cw-supervise` for the
deadline, output caps and process group sweep. When the supervisor returns
an interrupted outcome, `Git::run` reports `Error::Interrupted` with kind
`Io`. A caller with its own supervisor can start the child built by
`Git::command` and apply its own limits. It must supply the input bytes
to that supervisor when needed.

Repository config is still read. Review custom calls for helper execution,
including filters, diff drivers, aliases and editors. The sealed restrictions apply to the named Git features. Older Git versions may
ignore the lazy-fetch switch or interpret the fsmonitor pin as a hook name.
The runner itself does not read from the parent environment or discover the
root.

Enable `test-support` to use `TestRepo`, a temporary, isolated repository
with a fixed identity and branch, plus helpers to run Git and commit
fixture files.
