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
