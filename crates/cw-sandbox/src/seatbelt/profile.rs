//! The profile writer: clauses in the caller's order, then the command.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::filter::{allow_filter, deny_filter, escape, physical_text, text};
use super::pin::{holder_pins, pins};
use super::probe::wrapper;
use crate::error::Result;
use crate::rule::WriteScope;

/// Every read, for a clause that denies one or allows one again.
///
/// `file-read*` holds `file-read-metadata`, but macOS 27 lets a clause that
/// names one operation win over a general one, wherever each stands, and
/// [`Profile::deny_default`] allows the metadata of every path by name. With
/// both here the last clause decides, on macOS 27 and before.
const READ: &str = "file-read* file-read-metadata";

/// What a confined process may reach over the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Network {
    /// Every socket operation is refused.
    None,
    /// Only endpoints on the loopback interface, and Unix sockets the
    /// profile has not masked.
    Loopback,
}

/// What [`Profile::read_boundary`] denies and what it re-allows.
///
/// The three lists have one type and opposite meanings, so each is named
/// where it is filled, and there is no default to leave one out by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadBoundary<'a> {
    /// The directories the child must not read beneath.
    pub denied_subpaths: &'a [PathBuf],
    /// The directories readable again, except for narrower denied trees.
    pub readable_subpaths: &'a [PathBuf],
    /// The single files readable again.
    pub readable_files: &'a [PathBuf],
}

/// A Seatbelt profile being written.
///
/// SBPL decides an operation by the last clause that matches it, so the
/// order of the calls is the policy. On macOS 27 that holds only between
/// clauses that name the operation alike ([`Self::raw`] has the rule, and
/// what it asks of a caller's line). Each method appends its clauses where
/// the profile now ends and nothing is reordered: a caller's own text,
/// added with [`Self::raw`], keeps its place between them.
///
/// The crate resolves and escapes every path it writes. It does not read
/// what [`Self::raw`] is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    text: String,
}

impl Profile {
    /// A profile that starts from `(deny default)`, with what any process
    /// needs to start and run and nothing else: metadata of any path, the
    /// root directory's own entries, fork, signals and process information
    /// within the sandbox, `sysctl` reads, two provenance system calls and
    /// the directory-service lookup. It allows no file content, no program
    /// to execute and no network; those are the caller's clauses.
    #[must_use]
    pub fn deny_default() -> Self {
        let mut text = String::from("(version 1)\n(deny default)\n");
        // `stat` on any path: resolution walks every ancestor of what the
        // caller allows. Metadata is not content.
        text.push_str("(allow file-read-metadata)\n");
        // Process startup on macOS 26 reads the root directory itself;
        // without this every exec aborts before `main`. `literal` grants
        // `/` only, its entry names, never anything below it.
        text.push_str("(allow file-read-data (literal \"/\"))\n");
        text.push_str("(allow process-fork)\n");
        text.push_str("(allow process-info* (target same-sandbox))\n");
        text.push_str("(allow signal (target same-sandbox))\n");
        text.push_str("(allow sysctl-read)\n");
        // Process startup makes these two provenance calls, and a
        // deny-default profile without them fails the launch with a bare
        // `Operation not permitted`. Neither reads a file or opens the
        // network.
        text.push_str("(allow system-mac-syscall (mac-policy-name \"vnguard\"))\n");
        text.push_str(
            "(allow system-mac-syscall (require-all (mac-policy-name \"Sandbox\") \
             (mac-syscall-number 67)))\n",
        );
        text.push_str(
            "(allow mach-lookup (global-name \"com.apple.system.opendirectoryd.libinfo\"))\n",
        );
        Self { text }
    }

    /// A profile with nothing in it, for a caller that writes its own
    /// start with [`Self::raw`]. It denies nothing until the caller has
    /// written that start, and it is not a valid profile until then.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            text: String::new(),
        }
    }

    /// The profile as written so far, for reading and comparing. Handing
    /// this text to `sandbox-exec` by hand loses what [`Self::confine`]
    /// does: the check of the wrapper and the empty environment.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The command that runs `program` with `args` under this profile.
    ///
    /// The profile is passed inline: a profile file could be rewritten by
    /// another confined process before `sandbox-exec` read it. The wrapper
    /// is taken from [`WRAPPER`](super::WRAPPER) and looked up again here,
    /// not only at the probe. `sandbox-exec` hands its own environment to
    /// the program, so the returned command's environment is empty: the
    /// caller adds what the child may see, and its working directory,
    /// streams and inherited descriptors.
    ///
    /// `sandbox-exec` finds the program as `execvp` does, so a name with no
    /// `/` is searched for on its default path. Pass an absolute path.
    ///
    /// `sandbox-exec` replaces itself with the program, so the child the
    /// caller spawns is the confined process, and a descriptor attached
    /// with [`crate::fd::attach`] reaches it. If the profile cannot be
    /// applied, `sandbox-exec` exits without running the program.
    ///
    /// # Errors
    ///
    /// [`Error::Wrapper`](crate::Error::Wrapper) when no trusted
    /// `sandbox-exec` is there.
    pub fn confine<I, S>(&self, program: impl AsRef<OsStr>, args: I) -> Result<Command>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = Command::new(wrapper()?);
        command
            .arg("-p")
            .arg(&self.text)
            // Ends the wrapper's own options: a program whose name starts
            // with `-` is a program, never an option of `sandbox-exec`.
            .arg("--")
            .arg(program)
            .args(args)
            .env_clear();
        Ok(command)
    }

    /// Append `text` as it is. A line the caller writes is the caller's:
    /// the crate neither checks nor escapes it. SBPL takes the last clause
    /// that matches, so a line written here can undo an earlier deny.
    ///
    /// On macOS 27 a clause that names one operation wins over a general one
    /// such as `file-read*`, wherever each stands. A line that is to mean the
    /// same there and before names each operation it is about:
    ///
    /// - A re-allow after [`Self::read_denies`], [`Self::read_boundary`] or a
    ///   mask, which deny `file-read-metadata` by name:
    ///   `(allow file-read* file-read-metadata ...)`. After the first two, one
    ///   that must also remove or rename: `(allow file-write*
    ///   file-write-unlink ...)`.
    /// - A file grant that a later clause of the crate is to take back uses
    ///   the general form. One that names another operation, `file-read-data`
    ///   or `file-write-data` for instance, keeps it open. On macOS 27 a
    ///   network grant with a filter is not taken back ([`Self::network`]).
    pub fn raw(&mut self, text: &str) {
        self.text.push_str(text);
    }

    /// Append one `file-write*` clause for each rule of `modify`, in order:
    /// an allow for a rule, a deny for a rule with a leading `!`.
    ///
    /// A rule listed in `scope` must keep its physical path: its literal
    /// prefix, the part above the first wildcard, has to be spelled as the
    /// filesystem resolves it and lie under the scope's root. Any other
    /// rule is resolved to its physical path and granted there.
    ///
    /// # Errors
    ///
    /// [`Error::Scope`](crate::Error::Scope) for a scoped rule that a link
    /// redirects or that lies outside its root,
    /// [`Error::Relative`](crate::Error::Relative) for a relative rule,
    /// [`Error::NotText`](crate::Error::NotText) for a physical path that
    /// is not UTF-8 and [`Error::Io`](crate::Error::Io) when a scoped rule
    /// cannot be resolved. Nothing is appended on an error.
    pub fn write_rules(&mut self, modify: &[String], scope: Option<&WriteScope<'_>>) -> Result<()> {
        let mut clauses = String::new();
        for rule in modify {
            if let Some(denied) = rule.strip_prefix('!') {
                clauses.push_str(&format!("(deny file-write* {})\n", deny_filter(denied)?));
            } else {
                clauses.push_str(&format!(
                    "(allow file-write* {})\n",
                    allow_filter(rule, scope)?
                ));
            }
        }
        self.text.push_str(&clauses);
        Ok(())
    }

    /// Append a `file-write*` deny on each writable entry above a path that
    /// `read` or `modify` denies, so that no directory holding a denied
    /// path can be renamed aside and back.
    ///
    /// Writable means beneath a positive rule of `modify`, or strictly
    /// beneath one of `scratch_roots`, the trees every profile of the
    /// caller's may write, each resolved to its physical location like
    /// every other path here. For a glob deny the matches that exist now are
    /// found and the writable directories above each are pinned; a name
    /// created afterwards gets no pin. A denied entry is not pinned here:
    /// a write deny already holds its own, and [`Self::read_denies`] holds
    /// a read-denied one in place.
    ///
    /// Returns the directories that could not be listed while looking for
    /// matches. They were skipped: a match inside one has no pin.
    ///
    /// # Errors
    ///
    /// [`Error::Relative`](crate::Error::Relative),
    /// [`Error::NotText`](crate::Error::NotText) and
    /// [`Error::Glob`](crate::Error::Glob) for a rule that cannot be
    /// written, and [`Error::Io`](crate::Error::Io) when a directory fails
    /// to list for any reason but permission. Nothing is appended on an
    /// error.
    pub fn pin_denied_ancestors(
        &mut self,
        read: &[String],
        modify: &[String],
        scratch_roots: &[PathBuf],
    ) -> Result<Vec<PathBuf>> {
        let found = pins(read, modify, scratch_roots)?;
        let mut clauses = String::new();
        for entry in &found.entries {
            clauses.push_str(&format!(
                "(deny file-write* (literal \"{}\"))\n",
                escape(text("pinned directory", entry)?)
            ));
        }
        self.text.push_str(&clauses);
        Ok(found.unlisted)
    }

    /// Append, for each rule of `read` with a leading `!` and in order, a
    /// deny of `file-read*` and `file-read-metadata` and a deny of
    /// `file-write-unlink` on the same paths.
    /// Rules without a `!` are not written: what may be read is the
    /// profile's start and the caller's own clauses.
    ///
    /// The second deny keeps a denied entry where its deny is. Seatbelt
    /// matches names, so an entry that could be renamed, or moved out of a
    /// denied directory, would be readable under its new name. Removing a
    /// name and renaming it are one operation to Seatbelt, so a denied
    /// entry cannot be deleted either, or replaced by a rename onto it. Its
    /// contents can still be written where a write rule allows, and new
    /// entries created inside a denied directory.
    ///
    /// Placed after a caller's re-allow, these denies outrank it, also when
    /// it names `file-read-metadata`. One placed after them has to name that
    /// operation ([`Self::raw`]).
    ///
    /// A denied path cannot be read or listed, and its size, owner and times
    /// stay closed. Whether it is there, and whether it is a file or a
    /// directory, is not kept secret.
    ///
    /// # Errors
    ///
    /// [`Error::Relative`](crate::Error::Relative) and
    /// [`Error::NotText`](crate::Error::NotText) for a rule that cannot be
    /// written. Nothing is appended on an error.
    pub fn read_denies(&mut self, read: &[String]) -> Result<()> {
        let mut clauses = String::new();
        for denied in read.iter().filter_map(|rule| rule.strip_prefix('!')) {
            let filter = deny_filter(denied)?;
            clauses.push_str(&format!(
                "(deny {READ} {filter})\n(deny file-write-unlink {filter})\n"
            ));
        }
        self.text.push_str(&clauses);
        Ok(())
    }

    /// Append the network clause. Call it once.
    ///
    /// A caller that wants nothing added, leaving the network to what the
    /// profile already allows, does not call this.
    ///
    /// The network deny has no filter, and on macOS 27 a clause without one
    /// gives way to every clause with one, wherever each stands. A grant of
    /// the caller's with a filter, such as `(allow network-outbound (remote
    /// ip "localhost:80"))`, therefore stays open after [`Network::None`]
    /// and [`Network::Loopback`] too: write none that this call is to take
    /// back. The allows of [`Network::Loopback`] have filters as well, so a
    /// later call with [`Network::None`] does not take them back there.
    ///
    /// [`Network::Loopback`] denies the network and re-allows loopback
    /// addresses and Unix sockets. Every `(deny network-outbound ...)`
    /// clause already in the profile, as [`Self::mask_subpaths`] writes
    /// them, is repeated whole after that re-allow so it still holds, a
    /// clause whose path spans lines included. A mask added later holds by
    /// its own position.
    ///
    /// Only a clause that starts with exactly `(deny network-outbound ` and
    /// one space is repeated. A caller's own network deny written in another
    /// form goes after this call.
    pub fn network(&mut self, network: Network) {
        match network {
            Network::None => self.text.push_str("(deny network*)\n"),
            Network::Loopback => {
                let socket_denies: Vec<String> = clauses(&self.text)
                    .into_iter()
                    .filter(|clause| clause.starts_with("(deny network-outbound "))
                    .map(str::to_owned)
                    .collect();
                self.text.push_str("(deny network*)\n");
                self.text
                    .push_str("(allow network* (local ip \"localhost:*\"))\n");
                self.text
                    .push_str("(allow network* (remote ip \"localhost:*\"))\n");
                self.text.push_str("(allow network* (local unix-socket))\n");
                self.text
                    .push_str("(allow network* (remote unix-socket))\n");
                for deny in socket_denies {
                    self.text.push_str(&deny);
                    self.text.push('\n');
                }
            }
        }
    }

    /// Deny every read, every write and every outbound Unix-socket
    /// connection beneath each of `subpaths`. Placed last, no earlier grant
    /// in the general form or of `file-read-metadata` reaches back into
    /// these trees; on macOS 27 one that names another operation does
    /// ([`Self::raw`]). Each
    /// directory that exists above one gets a write deny on itself alone,
    /// so the tree stays where its mask is.
    ///
    /// A masked path cannot be read or listed, and its size, owner and times
    /// stay closed. Whether it is there, and whether it is a file or a
    /// directory, is not kept secret.
    ///
    /// # Errors
    ///
    /// [`Error::Relative`](crate::Error::Relative) and
    /// [`Error::NotText`](crate::Error::NotText). Nothing is appended on an
    /// error.
    pub fn mask_subpaths(&mut self, subpaths: &[PathBuf]) -> Result<()> {
        let masked: Vec<String> = subpaths
            .iter()
            .map(|path| physical_text("masked directory", path))
            .collect::<Result<_>>()?;
        let mut clauses = holder_pins(&masked)?;
        for path in &masked {
            let path = escape(path);
            clauses.push_str(&format!(
                "(deny {READ} file-write* (subpath \"{path}\"))\n\
                 (deny network-outbound (remote unix-socket (subpath \"{path}\")))\n"
            ));
        }
        self.text.push_str(&clauses);
        Ok(())
    }

    /// Deny every read and write of exactly each of `files`. A file that
    /// does not exist yet is denied all the same, so one created during the
    /// run cannot be read or written either. Which earlier grants it
    /// outranks, how the directories above it are held and what can still be
    /// learned of it are as for [`Self::mask_subpaths`].
    ///
    /// # Errors
    ///
    /// As [`Self::mask_subpaths`].
    pub fn mask_files(&mut self, files: &[PathBuf]) -> Result<()> {
        let masked: Vec<String> = files
            .iter()
            .map(|path| physical_text("masked file", path))
            .collect::<Result<_>>()?;
        let mut clauses = holder_pins(&masked)?;
        for path in &masked {
            clauses.push_str(&format!(
                "(deny {READ} file-write* (literal \"{}\"))\n",
                escape(path)
            ));
        }
        self.text.push_str(&clauses);
        Ok(())
    }

    /// Deny reads beneath each of the boundary's denied directories, then
    /// re-allow its readable directories and files. A readable directory
    /// leaves more specific denied directories closed.
    ///
    /// A re-allowed path inside a denied tree is reached through
    /// directories that stay denied. Each of those gets a metadata read on
    /// itself alone, so resolution can pass through it without listing it
    /// or reading what else it holds.
    ///
    /// What stays denied cannot be read or listed, and its size, owner and
    /// times stay closed, but for those directories' own. Whether a path is
    /// there, and whether it is a file or a directory, is not kept secret.
    ///
    /// Each denied tree is also denied `file-write-unlink`, as a read deny
    /// of [`Self::read_denies`] is and for the same reason: where a write
    /// allow covers the tree, an entry in it could otherwise be renamed or
    /// moved out and read under the new name. A re-allowed tree is left
    /// out of that deny. It is readable under any name, and a process that
    /// may write it keeps deleting and replacing files there. Everything
    /// else beneath a denied tree, a re-allowed file included, can be
    /// written where a write rule allows and not removed or renamed.
    ///
    /// The directories above a denied tree are held as for
    /// [`Self::mask_subpaths`].
    ///
    /// # Errors
    ///
    /// As [`Self::mask_subpaths`].
    pub fn read_boundary(&mut self, boundary: ReadBoundary<'_>) -> Result<()> {
        let resolve = |what, paths: &[PathBuf]| -> Result<Vec<String>> {
            paths.iter().map(|path| physical_text(what, path)).collect()
        };
        let denied = resolve("denied directory", boundary.denied_subpaths)?;
        let trees = resolve("readable directory", boundary.readable_subpaths)?;
        let leaves = resolve("readable file", boundary.readable_files)?;
        let mut clauses = holder_pins(&denied)?;
        for path in &denied {
            let filter = format!("(subpath \"{}\")", escape(path));
            let held = subpath_except(path, trees.iter());
            clauses.push_str(&format!(
                "(deny {READ} {filter})\n(deny file-write-unlink {held})\n"
            ));
        }
        let mut metadata_ancestors = BTreeSet::new();
        for path in trees.iter().chain(&leaves) {
            for denied_root in &denied {
                if Path::new(path).starts_with(denied_root) {
                    for ancestor in Path::new(path).ancestors().skip(1) {
                        if !ancestor.starts_with(denied_root) {
                            break;
                        }
                        metadata_ancestors.insert(ancestor.to_path_buf());
                    }
                }
            }
        }
        for path in &metadata_ancestors {
            clauses.push_str(&format!(
                "(allow file-read-metadata (literal \"{}\"))\n",
                escape(text("readable directory", path)?)
            ));
        }
        for path in &trees {
            let filter = subpath_except(path, denied.iter().filter(|deny| *deny != path));
            clauses.push_str(&format!("(allow {READ} {filter})\n"));
        }
        for path in &leaves {
            clauses.push_str(&format!("(allow {READ} (literal \"{}\"))\n", escape(path)));
        }
        self.text.push_str(&clauses);
        Ok(())
    }
}

/// Match a tree except for more specific subtrees of the opposite policy.
fn subpath_except<'a>(path: &str, exceptions: impl Iterator<Item = &'a String>) -> String {
    let filter = format!("(subpath \"{}\")", escape(path));
    let excluded: String = exceptions
        .filter(|tree| Path::new(tree).starts_with(path))
        .map(|tree| format!(" (require-not (subpath \"{}\"))", escape(tree)))
        .collect();
    if excluded.is_empty() {
        filter
    } else {
        format!("(require-all {filter}{excluded})")
    }
}

/// Each top-level clause of `text`, whole: from its opening parenthesis to
/// the one that closes it.
///
/// A parenthesis inside a string literal is part of the string, one after a
/// `;` is part of a comment, and one named by a character literal such as
/// `#\(` opens nothing. Reading by line instead would cut a clause whose path
/// holds a newline in two.
fn clauses(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut depth = 0_usize;
    let mut start = 0;
    let (mut in_string, mut escaped, mut in_comment) = (false, false, false);
    let mut characters = text.char_indices().peekable();
    while let Some((index, character)) = characters.next() {
        if in_comment {
            in_comment = character != '\n';
        } else if in_string {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_string = false;
            }
        } else {
            match character {
                // The character after `#\` is that character and no more.
                '#' if characters.next_if(|(_, next)| *next == '\\').is_some() => {
                    characters.next();
                }
                '"' => in_string = true,
                ';' => in_comment = true,
                '(' => {
                    if depth == 0 {
                        start = index;
                    }
                    depth += 1;
                }
                ')' if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        found.push(&text[start..=index]);
                    }
                }
                _ => {}
            }
        }
    }
    found
}
