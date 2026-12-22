//! Private directories, sorted listings and staged tree exchange, using `error`, `file`,
//! `inspect` and `sync`.
//!
//! Each call judges the directory it is given. [`read_consistent`] also judges
//! its parent, and [`stage_copy`] and [`StagedDir::publish`] its parent and the
//! tree. [`create_private_dir`] judges nothing that exists. The directories
//! above must be ones no other user can change, which [`private_root`] checks.

mod create;
mod list;
mod root;
mod stage;

pub use create::create_private_dir;
pub use list::list;
pub use root::private_root;
pub use stage::{PublishError, StagedDir, read_consistent, stage_copy};
