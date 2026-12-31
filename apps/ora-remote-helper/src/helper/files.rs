//! Reading, listing and changing files with the rights of the account.

mod change;
mod list;
mod open;
mod read;
mod target;
mod text;

pub use change::{Change, Staged, digest_of};
pub use list::{list, stat};
pub use open::{Opened, open};
pub use read::read;
