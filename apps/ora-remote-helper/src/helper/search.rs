//! Searching without any program of the server. Every search is single-threaded and walks in path
//! order, so that results can be paged and a server is not loaded by a search.

mod contents;
mod lines;
mod names;
mod projects;
mod walk;

pub use contents::contents;
pub use names::names;
pub use projects::projects;

use crate::helper::error::invalid;
use ora_remote_protocol::RemoteError;

/// Results one reply holds at most.
const MAX_RESULTS: u32 = 10_000;

/// Bounds the number of results a caller asked for.
fn result_limit(limit: u32) -> Result<usize, RemoteError> {
    if limit == 0 {
        return Err(invalid("a search needs room for 1 result"));
    }
    Ok(limit.min(MAX_RESULTS) as usize)
}
