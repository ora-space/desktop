//! Space set aside for the few files that make room on a full disk: taking over, noting an
//! acknowledgement, and closing an operation all write a little before anything can be removed.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const RESERVE: &str = "reserve";
/// Enough for several of these files at once.
const BYTES: usize = 128 * 1024;

/// Gives the space back to the disk, for whatever is written next.
pub fn release(connection: &Path) {
    let _ = fs::remove_file(connection.join(RESERVE));
}

/// Sets the space aside again, or as much of it as there is.
pub fn refill(connection: &Path) {
    // Not zeros, which some file systems would not store. Failures leave a smaller reserve.
    let _ = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(connection.join(RESERVE))
        .and_then(|mut file| file.write_all(&[b' '; BYTES]));
}
