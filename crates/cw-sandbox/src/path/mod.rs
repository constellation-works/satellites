//! One answer to "which directory does this path name", and creating a write root there.
//!
//! A granted path is decided twice: once when a caller checks it against
//! what it protects, and once when a rule is bound to it. If those two
//! answers can differ, the check and the enforcement describe different
//! places on disk. [`physical`] is the single resolution both sides use, and
//! [`create_write_root`] creates a missing directory at that same answer
//! without following a link to anywhere else.

mod create;
mod join;
mod physical;
mod place;

pub(crate) use create::create_private_dir;
pub use create::create_write_root;
pub(crate) use join::below;
pub use physical::physical;
pub(crate) use place::keeps_place;
