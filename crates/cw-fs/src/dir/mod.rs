//! Private directories, sorted listings and staged tree exchange, using `error`, `file`,
//! `inspect` and `sync`.

mod create;
mod list;
mod root;
mod stage;

pub use create::create_private_dir;
pub use list::list;
pub use root::private_root;
pub use stage::{PublishError, StagedDir, read_consistent, stage_copy};
