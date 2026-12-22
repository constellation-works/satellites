//! A Bubblewrap argument list, written clause by clause.

use std::ffi::OsStr;
use std::fmt;
use std::os::fd::{AsFd as _, AsRawFd as _, BorrowedFd};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use super::descriptor::{Authority, Evidence, another, inherit, prepare, status};
use super::grant::Unsatisfied;
use super::mask::Mask;
use super::mount::Mounts;
use super::rule::{Rules, exact_or_subtree_root, is_exact_or_subtree, overlaps_writable_root};
use super::wrapper::Wrapper;
use super::{git, mask, root, text};
use crate::error::{Error, Result};
use crate::fd::{self, Inherited, Source};
use crate::path::{below, physical};
use crate::rule::canonical_existing;

/// What the rule clause does with a deny that no mount can hold: one with
/// a wildcard other than a trailing `/**`, one whose path does not exist
/// yet, or one that matches a dangling link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unmountable {
    /// Refuse the plan when such a deny can name a path under a writable
    /// mount. For a caller that checks nothing after the child ends.
    Refuse,
    /// Mount what exists and go on. For a caller that expands the denies
    /// again after the child ends and compares the result with
    /// [`Rules::expansion`], in a tree only this child writes.
    Defer,
}

/// The options of one Bubblewrap invocation, in order.
///
/// Each clause appends where the plan ends, and Bubblewrap applies mounts
/// in the order they are written, so a later mount covers an earlier one.
/// The order is the caller's: its own options go between the clauses with
/// [`Self::raw`]. A clause that returns an error leaves the plan as it
/// was.
///
/// Equality compares the options and the wrapper, not the open mount
/// sources.
pub struct Plan {
    wrapper: Wrapper,
    args: Vec<String>,
    /// Where the host view's own binds end and its seal begins. Binds
    /// before it are the host view itself, not a caller's grant, so
    /// [`Self::hide`] does not refuse a hidden directory for them.
    host_end: usize,
    /// Mount sources the plan's descriptor arguments name. They stay open
    /// for as long as the plan, or a command built from it, exists.
    sources: Vec<Source>,
    evidence: Vec<Evidence>,
    /// Descriptors the caller hands the child, mapped by [`Self::confine`].
    inherited: Vec<Inherited>,
    /// Where in `args` the caller's own [`Self::raw`] text names a
    /// descriptor mount.
    raw_descriptors: Vec<usize>,
    launchable: bool,
}

impl Plan {
    /// Start from the host, read-only: the namespaces, one read-only bind
    /// per top-level entry of `/`, then private `/dev`, `/proc` and `/tmp`
    /// and a sealed root.
    ///
    /// The process, IPC, PID, UTS, cgroup and user namespaces are new; the
    /// network is the host's. The child gets a new session and dies with
    /// its parent. A symbolic link in `/` stays a link.
    ///
    /// Off Linux the host's root is not listed: one read-only bind of `/`
    /// stands for it, for reading the arguments only.
    ///
    /// # Errors
    ///
    /// [`Error::HostRoot`] when `/`, or a symbolic link in it, is not
    /// root-owned, or `/` is writable by group or others;
    /// [`Error::NotText`] for an entry whose name is not UTF-8;
    /// [`Error::Io`] when `/` cannot be listed.
    pub fn host_readonly(wrapper: Wrapper) -> Result<Self> {
        let (args, host_end) = root::host_readonly()?;
        Ok(Self::start(wrapper, args, true, host_end))
    }

    /// Start from an empty root with `/proc` and `/dev` and nothing of the
    /// host. Every path the child may see is added by a later clause. With
    /// `share_net` the network is the host's; without it the child has
    /// none. To seal the root itself, append `--remount-ro /` after the binds.
    #[must_use]
    pub fn empty_root(wrapper: Wrapper, share_net: bool) -> Self {
        Self::start(wrapper, root::empty_root(share_net), true, 0)
    }

    /// [`Self::host_readonly`] with the host's entries left out, so the
    /// arguments are the same on every machine. For comparing arguments in
    /// a test: [`Self::confine`] refuses such a plan.
    #[must_use]
    pub fn render_only() -> Self {
        Self::start(Wrapper::Host, root::render_only(), false, 0)
    }

    fn start(wrapper: Wrapper, args: Vec<String>, launchable: bool, host_end: usize) -> Self {
        Self {
            wrapper,
            args,
            host_end,
            sources: Vec::new(),
            evidence: Vec::new(),
            inherited: Vec::new(),
            raw_descriptors: Vec::new(),
            launchable,
        }
    }

    /// The options so far, without the wrapper, the `--` and the program.
    #[must_use]
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The wrapper this plan runs.
    #[must_use]
    pub fn wrapper(&self) -> &Wrapper {
        &self.wrapper
    }

    /// What ties each destination given to [`Self::bind_by_descriptor`] to
    /// the object mounted there. With [`Self::inherit`], a launch may name a
    /// copy of a source, the same object, in place of its number here.
    #[must_use]
    pub fn evidence(&self) -> &[Evidence] {
        &self.evidence
    }

    /// The wrapper's command for `program` and its arguments: the options,
    /// `--`, then the program, with an empty environment.
    ///
    /// A candidate must pass the trust check again here. The command
    /// uses its path at spawn time. No binary identity is pinned between
    /// the probe, this check and spawn. The command keeps every mount source of
    /// the plan open and passes each to the child at the number its
    /// argument names. The caller adds the environment, the working
    /// directory, the streams and any other inherited descriptor.
    ///
    /// Bubblewrap itself sets one variable for the program: `PWD`, the
    /// directory it starts the program in.
    ///
    /// # Errors
    ///
    /// [`Error::RenderOnly`] for a plan from [`Self::render_only`];
    /// [`Error::NotLinux`] off Linux; [`Error::Untrusted`] for a candidate
    /// wrapper that fails its check; [`Error::Io`] and [`Error::Kernel`] when
    /// a mount source cannot be copied clear of the inherited descriptors.
    pub fn confine<I, S>(&self, program: impl AsRef<OsStr>, args: I) -> Result<Command>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        if !self.launchable {
            return Err(Error::RenderOnly);
        }
        if !cfg!(target_os = "linux") {
            return Err(Error::NotLinux {
                what: "launching Bubblewrap",
            });
        }
        let mut command = Command::new(self.wrapper.verified()?);
        let (options, sources) = self.clear_of_inherited()?;
        command
            .args(&options)
            .arg("--")
            .arg(program)
            .args(args)
            .env_clear();
        fd::attach(&mut command, &self.inherited);
        inherit(&mut command, &sources);
        Ok(command)
    }

    /// The options and mount sources to launch with: a source on or below
    /// an inherited target is replaced by a copy above every target, and the
    /// option that names it by the copy's number. The caller's own raw
    /// options name the child's descriptors and are left as they are.
    fn clear_of_inherited(&self) -> Result<(Vec<String>, Vec<Source>)> {
        let mut options = self.args.clone();
        let mut sources = self.sources.clone();
        if self.inherited.is_empty() {
            return Ok((options, sources));
        }
        for source in &mut sources {
            let number = source.as_fd().as_raw_fd();
            if self.inherited.iter().all(|mapped| mapped.target < number) {
                continue;
            }
            let copy = another(source.as_fd())
                .map_err(|error| Error::io("retain the mount source", "/proc/self/fd", error))?;
            let copy = fd::clear_of(copy, &self.inherited)?;
            let (old, new) = (number.to_string(), copy.as_raw_fd().to_string());
            for index in 0..options.len().saturating_sub(1) {
                if is_descriptor_bind(&options[index])
                    && options[index + 1] == old
                    && !self.raw_descriptors.contains(&index)
                {
                    options[index + 1].clone_from(&new);
                }
            }
            *source = Arc::new(copy);
        }
        Ok((options, sources))
    }

    /// Hand the child `fds` at their fixed numbers as well. Use this and
    /// not [`crate::fd::attach`] on the command: a mount source of the plan
    /// that sits on or below a target is passed to Bubblewrap as a copy
    /// above every target, so no mapping overwrites it. The plan and each
    /// command it builds hold the sources open.
    ///
    /// `landlock::tcp_connect_only` on the command [`Self::confine`] returns
    /// runs after this mapping. Its ruleset must not sit on an inherited
    /// number, and where it does the launch fails.
    pub fn inherit(&mut self, fds: &[Inherited]) {
        self.inherited.extend_from_slice(fds);
    }

    /// Append trusted options verbatim. Omit `--`. The plan scans adjacent
    /// triples beginning with literal `--bind` or `--ro-bind`, including
    /// option values that look like those flags. It does not parse other
    /// forms such as `--dev-bind`, optional binds or descriptor binds.
    /// Use physical paths for raw sources and destinations. Later options
    /// can cover a deny. Prefer [`Self::rules`] for write access.
    pub fn raw<I, S>(&mut self, args: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for arg in args.into_iter().map(Into::into) {
            if is_descriptor_bind(&arg) {
                self.raw_descriptors.push(self.args.len());
            }
            self.args.push(arg);
        }
    }

    /// Start the program in `cwd`, a path inside the sandbox.
    ///
    /// # Errors
    ///
    /// [`Error::NotText`] for a path that is not UTF-8.
    pub fn chdir(&mut self, cwd: &Path) -> Result<()> {
        let cwd = text("sandbox working directory", cwd)?.to_owned();
        self.args.extend(["--chdir".to_owned(), cwd]);
        Ok(())
    }

    /// Mount the Git metadata of the linked worktree that holds `cwd`,
    /// read-only, when it lies under the host's `/tmp`, which the plan's
    /// private `/tmp` would hide. The pointers are read from disk, and the
    /// directories are mounted by descriptor. A checkout whose `.git` is a
    /// directory needs nothing.
    ///
    /// # Errors
    ///
    /// [`Error::Unresolved`] when `cwd` or a directory a pointer names
    /// does not resolve; [`Error::Git`] for a pointer that is not one, or
    /// a Git directory that is not a directory narrower than `/tmp`;
    /// [`Error::Io`] when one cannot be read.
    pub fn git_metadata(&mut self, cwd: &Path) -> Result<()> {
        self.transact(|plan| {
            let cwd = canonical_existing(cwd, "sandbox working directory")?;
            git::append(&mut plan.args, &cwd, &mut plan.sources)
        })
    }

    /// Mount read-only each directory under `/tmp` that holds a path the
    /// rules deny and that no positive rule makes writable.
    ///
    /// Bubblewrap creates the missing parents of a mount on the private
    /// `/tmp`, and what it creates is writable. A child could rename such a
    /// parent aside, or plant a link there. Placed before any writable
    /// bind, this restores them read-only, parent first. `/tmp` itself
    /// stays private and writable.
    ///
    /// # Errors
    ///
    /// [`Error::NotText`] for a path that is not UTF-8.
    pub fn restore_scratch(&mut self, rules: &Rules<'_>) -> Result<()> {
        self.transact(|plan| {
            for anchor in &rules.scratch_anchors {
                push_mount(&mut plan.args, "--ro-bind", anchor)?;
            }
            Ok(())
        })
    }

    /// Mount the write rules.
    ///
    /// In this order: a writable bind for each path of each positive rule
    /// that is not a narrow re-allow; then, in rule order, for each deny, a
    /// writable bind of each currently writable entry above each path the
    /// deny mounts (unless that entry is already the exact target of the
    /// last covering bind) so it is a mount point and cannot be renamed
    /// aside, followed by a read-only bind for each path of the deny; and
    /// a writable bind for each narrow re-allow that the list as a whole
    /// still allows. A positive rule above a deny, or equal to it, cannot
    /// override it.
    ///
    /// A positive rule that is not a narrow re-allow must match a path
    /// that exists. A narrow re-allow with no path on disk is returned,
    /// not dropped in silence. A deny mounts only what exists:
    /// `unmountable` says what happens to the rest. Earlier writable
    /// `--bind PATH PATH` mounts also count when checking overlap and
    /// anchoring the directories above a deny.
    ///
    /// # Errors
    ///
    /// [`Error::NoMount`] for a positive rule with nothing to mount;
    /// [`Error::Deny`] under [`Unmountable::Refuse`]; [`Error::Scope`] for
    /// a scoped rule whose path a link redirects; [`Error::Unresolved`] and
    /// [`Error::NotText`] for a path that cannot be written.
    pub fn rules(
        &mut self,
        rules: &Rules<'_>,
        unmountable: Unmountable,
    ) -> Result<Vec<Unsatisfied>> {
        self.transact(|plan| {
            let mut mounts = identity_mounts(&plan.args);
            let mut writable = rules.writable_roots.clone();
            writable.extend(
                mounts
                    .iter()
                    .filter(|(option, _)| *option == "--bind")
                    .map(|(_, source)| source.clone()),
            );
            for (index, rule) in rules.modify.iter().enumerate() {
                if rule.starts_with('!') || rules.is_narrow_reallow(index) {
                    continue;
                }
                for path in rules.mount_paths(rule, true, true)? {
                    push_mount(&mut plan.args, "--bind", &path)?;
                    mounts.push(("--bind", path));
                }
            }
            let mut dropped = Vec::new();
            for (index, rule) in rules.modify.iter().enumerate() {
                if let Some(denied) = rule.strip_prefix('!') {
                    let paths = rules.mount_paths(denied, false, false)?;
                    if unmountable == Unmountable::Refuse {
                        refuse_unmountable(rules, denied, &paths, &writable)?;
                    }
                    for path in paths {
                        anchor_deny_parents(&mut plan.args, &mut mounts, &path)?;
                        push_mount(&mut plan.args, "--ro-bind", &path)?;
                        mounts.push(("--ro-bind", path));
                    }
                } else if rules.is_narrow_reallow(index) {
                    let Some(anchor) = exact_or_subtree_root(rule) else {
                        continue;
                    };
                    if !rules.list.allows(&anchor) {
                        continue;
                    }
                    let paths = rules.mount_paths(rule, false, true)?;
                    if paths.is_empty() {
                        dropped.push(Unsatisfied {
                            rule: rule.clone(),
                            anchor,
                            reason: "no path on disk matches the rule, so there is nothing to \
                                     bind and the grant stays under the read-only mount around it"
                                .to_owned(),
                        });
                        continue;
                    }
                    for path in paths {
                        push_mount(&mut plan.args, "--bind", &path)?;
                        mounts.push(("--bind", path));
                    }
                }
            }
            Ok(dropped)
        })
    }

    /// Bind what exists of a runtime table read-only: each of
    /// `directories` and `files`, then each of `readable`. For a plan from
    /// [`Self::empty_root`], where a path that is not bound does not exist.
    ///
    /// A directory that is a symbolic link is written as that link. A file
    /// is bound if it is one, following a link to it, and is not already
    /// under a bound directory; so is each of `readable` that exists. A
    /// path under `/dev` is left to the plan's own `/dev`.
    ///
    /// # Errors
    ///
    /// [`Error::NotText`] for a path that is not UTF-8.
    pub fn runtime(
        &mut self,
        directories: &[PathBuf],
        files: &[PathBuf],
        readable: &[PathBuf],
    ) -> Result<()> {
        self.transact(|plan| {
            let mut bound: Vec<&Path> = Vec::new();
            let under =
                |path: &Path, bound: &[&Path]| bound.iter().any(|dir| path.starts_with(dir));
            for dir in directories.iter().filter(|path| !path.starts_with("/dev")) {
                let Ok(metadata) = dir.symlink_metadata() else {
                    continue;
                };
                if metadata.file_type().is_symlink() {
                    if let Ok(target) = dir.read_link() {
                        plan.args.extend([
                            "--symlink".to_owned(),
                            text("runtime link target", &target)?.to_owned(),
                            text("runtime directory", dir)?.to_owned(),
                        ]);
                    }
                    continue;
                }
                push_mount(&mut plan.args, "--ro-bind", dir)?;
                bound.push(dir);
            }
            for file in files.iter().filter(|path| !path.starts_with("/dev")) {
                // A resolver file is often a link into `/run`. The bind
                // follows it, so the child gets the content without the
                // rest of `/run`.
                if file.is_file() && !under(file, &bound) {
                    push_mount(&mut plan.args, "--ro-bind", file)?;
                }
            }
            for path in readable.iter().filter(|path| !path.starts_with("/dev")) {
                if !under(path, &bound) && path.exists() {
                    push_mount(&mut plan.args, "--ro-bind", path)?;
                }
            }
            Ok(())
        })
    }

    /// Show each `(host, inside)` pair's host directory a second time at
    /// its `inside` path, with the plan's mounts repeated there.
    ///
    /// A bind's source is a host path, so a second bind of a directory
    /// does not carry the mounts made over the first. Every bind of a
    /// path onto itself that the plan holds so far is written again
    /// beneath each `inside` path, in order; one that contains the host
    /// directory is cut down to the `inside` path itself. All the pairs
    /// are bound before any mount is repeated. The source is resolved
    /// before matching. Each alias starts read-only unless the last
    /// covering bind onto the same path granted write access.
    ///
    /// # Errors
    ///
    /// [`Error::NotText`] for a path that is not UTF-8.
    pub fn alias(&mut self, pairs: &[(PathBuf, PathBuf)]) -> Result<()> {
        self.transact(|plan| {
            let mounts = identity_mounts(&plan.args);
            let pairs: Vec<_> = pairs
                .iter()
                .map(|(host, inside)| (physical(host), inside))
                .collect();
            for (host, inside) in &pairs {
                let inside = text("alias", inside)?;
                plan.args.extend([
                    "--dir".to_owned(),
                    inside.to_owned(),
                    covering_bind(&mounts, host).to_owned(),
                    text("aliased directory", host)?.to_owned(),
                    inside.to_owned(),
                ]);
            }
            for (host, inside) in pairs {
                for (option, source) in &mounts {
                    let (source, destination) = if let Ok(relative) = source.strip_prefix(&host) {
                        (source.as_path(), below(inside, relative))
                    } else if host.starts_with(source) {
                        (host.as_path(), inside.clone())
                    } else {
                        continue;
                    };
                    plan.args.extend([
                        (*option).to_owned(),
                        text("sandbox mount", source)?.to_owned(),
                        text("alias", &destination)?.to_owned(),
                    ]);
                }
            }
            Ok(())
        })
    }

    /// Put the mask's stand-in over each of its directories and
    /// `/dev/null` over each of its files. Placed after every other mount,
    /// so none shows a masked path again. A directory or file beneath a
    /// listed directory is covered by that one's mount and gets none of its
    /// own. A file that does not exist is skipped, as [`Mask::files`] says.
    ///
    /// # Errors
    ///
    /// [`Error::Mask`] when the stand-in or a target is not a directory,
    /// the stand-in overlaps a target, a file is not a regular file, or
    /// the child would still reach a masked path through a bind of the
    /// plan or another mount in `mounts`; [`Error::Unresolved`] for a
    /// stand-in or a directory that does not exist.
    pub fn mask(&mut self, mask: &Mask, mounts: &Mounts) -> Result<()> {
        self.transact(|plan| mask::append(&mut plan.args, mask, mounts))
    }

    /// Hide each of `paths` as what it is: an empty private filesystem over
    /// a directory and `/dev/null` over a file, in path order. Placed last,
    /// so nothing shows a hidden path again. A path beneath a hidden
    /// directory is checked like the others and gets no mount of its own,
    /// so the empty filesystem over that directory does not name it.
    ///
    /// Returns the paths that do not resolve, as given. They are not
    /// hidden: there is nothing to mount over, and one created later is
    /// open to the child. A caller that needs such a path hidden creates it
    /// first, or hides the directory that holds it.
    ///
    /// The host view's own binds on a [`Self::host_readonly`] plan are not
    /// such a grant: hiding a top-level host directory hides the host
    /// view's bind of it, which is the point.
    ///
    /// # Errors
    ///
    /// [`Error::Mask`] for a path that is neither a directory nor a regular
    /// file, when the plan binds a path onto itself at or inside a hidden
    /// one, which hiding it would hide as well, or when the child would
    /// still reach a hidden path through a bind of the plan or another
    /// mount in `mounts`.
    pub fn hide(&mut self, paths: &[PathBuf], mounts: &Mounts) -> Result<Vec<PathBuf>> {
        self.transact(|plan| mask::hide(&mut plan.args, plan.host_end, paths, mounts))
    }

    /// Mount the open `source` wherever the plan binds a path at
    /// `destination`, in place of that path.
    ///
    /// Each such bind gets its own descriptor of the object, opened as
    /// [`Authority`] describes, because Bubblewrap uses up a descriptor
    /// when it applies the mount. Called after the
    /// clauses that read pathname binds, which must see the path first.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when another descriptor of `source` cannot be opened;
    /// [`Error::Descriptor`] when one lands below descriptor 3.
    pub fn hold_at(&mut self, destination: &Path, source: BorrowedFd<'_>) -> Result<()> {
        let destination = text("sandbox mount", destination)?;
        let mut args = self.args.clone();
        let mut sources = Vec::new();
        for index in 0..args.len().saturating_sub(2) {
            if args[index + 2] != destination {
                continue;
            }
            let Some(option) = descriptor_option(&args[index]) else {
                continue;
            };
            let opened = another(source)
                .map_err(|error| Error::io("retain the mount source for", destination, error))?;
            let opened = prepare(Arc::new(opened))?;
            args[index] = option.to_owned();
            args[index + 1] = opened.as_fd().as_raw_fd().to_string();
            sources.push(opened);
        }
        self.args = args;
        self.sources.extend(sources);
        Ok(())
    }

    /// Mount each authority's open object in place of the writable bind
    /// of its destination onto itself.
    ///
    /// The descriptor names the object the caller validated even if its
    /// path is replaced afterwards. Every destination must have such a
    /// bind in the plan: an authority that nothing would use is refused.
    /// Every other bind of that path, at its own place or at another such
    /// as one [`Self::alias`] wrote, is mounted by descriptor too,
    /// read-only if it was. [`Self::evidence`] then lists the descriptor and the
    /// object's device and inode for each authority. Supply a distinct
    /// descriptor for each authority: Bubblewrap consumes a descriptor
    /// with the mount that names it, so each further mount gets another of
    /// the same object. Called after the clauses that read pathname
    /// binds, which must see the path first.
    ///
    /// # Errors
    ///
    /// [`Error::NoBind`] for a destination the plan does not bind
    /// writable; [`Error::Descriptor`] for a source open below descriptor
    /// 3; [`Error::Io`] when a source cannot be inspected.
    pub fn bind_by_descriptor(&mut self, authority: Vec<Authority>) -> Result<()> {
        let mut args = self.args.clone();
        let mut sources = Vec::new();
        let mut evidence = Vec::new();
        for grant in authority {
            let source = prepare(grant.source)?;
            let source_fd = source.as_fd().as_raw_fd();
            let (device, inode, _) = status(source.as_fd()).map_err(|error| {
                Error::io(
                    "inspect the open mount source for",
                    &grant.destination,
                    error,
                )
            })?;
            let rendered = text("sandbox mount", &grant.destination)?;
            // [`Self::alias`] writes the source as the filesystem resolves it.
            let resolved = physical(&grant.destination);
            let mut replaced = false;
            let mut spent = false;
            for index in 0..args.len().saturating_sub(2) {
                if args[index + 1] != rendered && Path::new(&args[index + 1]) != resolved {
                    continue;
                }
                // Every bind of the source, keeping its access. Only the
                // writable one at its own place is what the authority needs.
                let Some(option) = descriptor_option(&args[index]) else {
                    continue;
                };
                let own = args[index + 2] == rendered && args[index] == "--bind";
                args[index] = option.to_owned();
                if spent {
                    let again = another(source.as_fd()).map_err(|error| {
                        Error::io("retain the mount source for", &grant.destination, error)
                    })?;
                    let again = prepare(Arc::new(again))?;
                    args[index + 1] = again.as_fd().as_raw_fd().to_string();
                    sources.push(again);
                } else {
                    args[index + 1] = source_fd.to_string();
                }
                spent = true;
                replaced |= own;
            }
            if !replaced {
                return Err(Error::NoBind {
                    destination: grant.destination,
                });
            }
            evidence.push(Evidence {
                destination: grant.destination,
                source_fd,
                device,
                inode,
            });
            sources.push(source);
        }
        self.args = args;
        self.sources.extend(sources);
        self.evidence.extend(evidence);
        Ok(())
    }

    /// Open every path under `root` that the plan binds, and mount each by
    /// its descriptor instead.
    ///
    /// Each path is opened without following a link and must still be the
    /// object at that path, so what was checked when the plan was written
    /// is what is mounted, whatever is renamed over it before Bubblewrap
    /// runs. Called last.
    ///
    /// # Errors
    ///
    /// [`Error::NotLinux`] off Linux; [`Error::Changed`] for a path that
    /// is no longer the object it named, or is a symbolic link;
    /// [`Error::Io`] when one cannot be opened.
    pub fn pin(&mut self, root: &Path) -> Result<()> {
        #[cfg(target_os = "linux")]
        {
            let resolved = physical(root);
            let mut args = self.args.clone();
            let mut sources = Vec::new();
            for index in 0..args.len().saturating_sub(2) {
                let Some(option) = descriptor_option(&args[index]) else {
                    continue;
                };
                let path = Path::new(&args[index + 1]);
                if !path.starts_with(root) && !path.starts_with(&resolved) {
                    continue;
                }
                let source = super::descriptor::open_pinned(path)?;
                args[index] = option.to_owned();
                args[index + 1] = source.as_fd().as_raw_fd().to_string();
                sources.push(source);
            }
            self.args = args;
            self.sources.extend(sources);
            Ok(())
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = root;
            Err(Error::NotLinux {
                what: "mounting a path by its descriptor",
            })
        }
    }

    /// Run `clause`, and take back whatever it appended if it fails.
    fn transact<T>(&mut self, clause: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let (args, sources) = (self.args.len(), self.sources.len());
        let result = clause(self);
        if result.is_err() {
            self.args.truncate(args);
            self.sources.truncate(sources);
        }
        result
    }
}

impl fmt::Debug for Plan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sources: Vec<_> = self.sources.iter().map(|source| source.as_fd()).collect();
        formatter
            .debug_struct("Plan")
            .field("wrapper", &self.wrapper)
            .field("args", &self.args)
            .field("host_end", &self.host_end)
            .field("sources", &sources)
            .field("evidence", &self.evidence)
            .field("inherited", &self.inherited)
            .field("launchable", &self.launchable)
            .finish()
    }
}

impl PartialEq for Plan {
    fn eq(&self, other: &Self) -> bool {
        self.wrapper == other.wrapper && self.args == other.args
    }
}

impl Eq for Plan {}

/// Pathname binds onto the same location, in application order. Store the
/// physical path so an alias and the rules below it use the same spelling.
fn identity_mounts(args: &[String]) -> Vec<(&'static str, PathBuf)> {
    args.windows(3)
        .filter(|args| args[1] == args[2] && (args[1] != "/" || args[0] == "--bind"))
        .filter_map(|args| {
            let option = match args[0].as_str() {
                "--bind" => "--bind",
                "--ro-bind" => "--ro-bind",
                _ => return None,
            };
            Some((option, physical(Path::new(&args[1]))))
        })
        .collect()
}

/// The last identity mount covering `path`, if any.
fn last_covering_mount<'a>(
    mounts: &'a [(&'static str, PathBuf)],
    path: &Path,
) -> Option<(&'static str, &'a Path)> {
    mounts
        .iter()
        .rev()
        .find(|(_, source)| path.starts_with(source))
        .map(|(option, source)| (*option, source.as_path()))
}

/// An alias may inherit write access only from a covering writable bind.
fn covering_bind(mounts: &[(&'static str, PathBuf)], path: &Path) -> &'static str {
    last_covering_mount(mounts, path).map_or("--ro-bind", |(option, _)| option)
}

/// Bind each currently writable directory above `denied` onto itself,
/// parent first, unless it is already the exact target of the last
/// covering bind.
fn anchor_deny_parents(
    args: &mut Vec<String>,
    mounts: &mut Vec<(&'static str, PathBuf)>,
    denied: &Path,
) -> Result<()> {
    let mut ancestors: Vec<&Path> = denied.ancestors().skip(1).collect();
    ancestors.reverse();
    for anchor in ancestors {
        if !matches!(
            last_covering_mount(mounts, anchor),
            Some(("--bind", source)) if source != anchor
        ) {
            continue;
        }
        push_mount(args, "--bind", anchor)?;
        mounts.push(("--bind", anchor.to_path_buf()));
    }
    Ok(())
}

fn is_descriptor_bind(option: &str) -> bool {
    matches!(option, "--bind-fd" | "--ro-bind-fd")
}

/// The descriptor form of a pathname bind option.
fn descriptor_option(option: &str) -> Option<&'static str> {
    match option {
        "--bind" => Some("--bind-fd"),
        "--ro-bind" => Some("--ro-bind-fd"),
        _ => None,
    }
}

/// Refuse a deny that no mount holds and that nobody checks afterwards.
fn refuse_unmountable(
    rules: &Rules<'_>,
    denied: &str,
    paths: &[PathBuf],
    writable: &[PathBuf],
) -> Result<()> {
    // Exact and subtree rules bypass wildcard expansion. A dangling link
    // still has a directory entry even though it has no mount source.
    if paths.is_empty()
        && let Some(root) = exact_or_subtree_root(denied)
    {
        match root.symlink_metadata() {
            Ok(metadata) if metadata.is_symlink() => {
                return Err(Error::Deny {
                    rule: denied.to_owned(),
                    reason: format!("it matches dangling link `{}`", root.display()),
                });
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::io("inspect denied path", root, error)),
        }
    }
    // A missing path cannot receive a read-only mount, and a wildcard
    // names paths that do not exist yet.
    if (!is_exact_or_subtree(denied) || paths.is_empty())
        && overlaps_writable_root(denied, writable)
    {
        let reason = if paths.is_empty() && is_exact_or_subtree(denied) {
            "its path does not exist, so nothing can be mounted read-only there, and a \
             writable mount reaches it"
        } else {
            "a mount cannot hold a wildcard for names created later, and a writable mount \
             reaches it"
        };
        return Err(Error::Deny {
            rule: denied.to_owned(),
            reason: reason.to_owned(),
        });
    }
    // A dangling match has nothing to mount read-only, and its target can
    // be created through it.
    if let Some(dangling) = rules.expanded.get(denied).and_then(|matches| {
        matches
            .iter()
            .find(|entry| entry.target.resolved().is_none())
    }) {
        return Err(Error::Deny {
            rule: denied.to_owned(),
            reason: format!(
                "it matches dangling link `{}`, whose target could be created through it",
                dangling.entry.display()
            ),
        });
    }
    Ok(())
}

fn push_mount(args: &mut Vec<String>, option: &str, path: &Path) -> Result<()> {
    let rendered = text("sandbox mount", path)?;
    args.extend([option.to_owned(), rendered.to_owned(), rendered.to_owned()]);
    Ok(())
}
