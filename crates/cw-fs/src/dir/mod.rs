//! Private directories, sorted listings, staged tree exchange and a rename that never
//! replaces, using `error`, `file`, `inspect` and `sync`.
//!
//! Each call judges the directory it is given. [`read_consistent`] also judges
//! its parent, and [`stage_copy`] and [`StagedDir::publish`] its parent and the
//! tree. [`create_private_dir`] and [`rename_new`] judge nothing that exists. On Unix,
//! `create_private_dir_no_follow` checks every component for links. The directories
//! above must be ones no other user can change, which [`private_root`] checks.

mod create;
mod list;
#[cfg(unix)]
mod no_follow;
mod rename;
mod root;
mod stage;

pub use create::create_private_dir;
pub use list::list;
#[cfg(unix)]
pub use no_follow::create_private_dir_no_follow;
pub use rename::{RenameError, rename_new};
pub use root::private_root;
pub use stage::{PublishError, StagedDir, read_consistent, stage_copy};
