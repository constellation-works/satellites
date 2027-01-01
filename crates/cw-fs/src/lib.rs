//! File access for a program's private data directory: durable writes,
//! appends, bounded reads, owner-only checks, and one advisory lock with a
//! deadline.
//!
//! Mechanism only. It knows no record and no file name: a caller hands it a
//! path and bytes, and wraps its [`Error`] in its own typed error with its
//! own code.
//!
//! - [`file`](mod@file): [`write_atomic`], [`create_new`], [`append`],
//!   [`read`] and [`read_tail`] with a [`Cap`], [`remove`].
//! - [`dir`]: [`list`], [`create_private_dir`], [`stage_copy`], [`read_consistent`] and
//!   [`rename_new`], which never replaces anything.
//!   On Unix, `dir::create_private_dir_no_follow` also refuses links and
//!   restores owner permissions on each new directory.
//! - [`inspect`]: [`inspect_file`], [`inspect_dir`], which refuse state that
//!   is a link, another user's, or open to any group or other permission
//!   bit. [`read`] and [`Lock`] apply the same checks to what they open.
//! - [`lock`]: [`Lock`], an exclusive OS advisory lock on a file that is
//!   never deleted.
//! - [`error`]: the typed [`Error`] all of them fail with.
//!
//! On Unix, [`create_private_dir`] requests `0700` for new directories and
//! file creation requests `0600`. The umask can remove owner permissions.
//! On success, `dir::create_private_dir_no_follow` restores `0700` on each
//! new directory. See its platform requirements before using it.
//! Owner-only means the owner and the mode bits: an access control list, which
//! the mode does not show everywhere (not on macOS, for one), is neither read
//! nor removed.
//!
//! The caller provides directories above its paths that no other user can
//! change; [`dir::private_root`] checks that once, before the paths are used.
//! The README lists what each call judges, under "What the caller provides".
//!
//! Linux and macOS are supported, and so is Windows through WSL2, which is
//! Linux. Native Windows is compile-checked only, and there:
//! - a symbolic link is still refused, but the owner, mode and hard-link
//!   checks are skipped;
//! - the directory flush after a rename is a no-op;
//! - [`rename_new`] renames nothing and returns [`RenameError::Unsupported`];
//! - a lock timeout names no holder, this process included;
//! - re-entry is caught only for the same spelling of the lock's path.

pub mod dir;
pub mod error;
pub mod file;
pub mod inspect;
pub mod lock;
mod sync;

pub use dir::{
    PublishError, RenameError, StagedDir, create_private_dir, list, read_consistent, rename_new,
    stage_copy,
};
pub use error::{EntryKind, Error, Result};
pub use file::{Cap, append, create_new, read, read_tail, remove, write_atomic};
pub use inspect::{inspect_dir, inspect_file};
pub use lock::{Holder, Lock};
