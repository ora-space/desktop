//! Initial limits both sides describe the same way. They may be tuned without changing the rules
//! they belong to, so callers name them instead of repeating the numbers.

use std::time::Duration;

/// How often Ora sends [`Ping`](crate::Ping) while nothing else is being sent.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
/// A helper that received nothing for this long exits; running commands are not affected.
pub const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(90);
/// How long a new helper waits for the connection's lock and for the previous helper to end.
/// It must stay below Ora's preparation timeout, so that "cannot take over yet" is reported first.
pub const TAKEOVER_TIMEOUT: Duration = Duration::from_secs(10);

/// Most lines one read returns.
pub const READ_MAX_LINES: u32 = 2000;
/// Most bytes one read returns.
pub const READ_MAX_BYTES: u32 = 256 * 1024;
/// Largest file that can be edited or written as a whole, before and after the change. Larger
/// files can only be read, and carry no digest.
pub const EDIT_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// Running time of a foreground command that names none.
pub const FOREGROUND_DEFAULT_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Longest running time a foreground command may name.
pub const FOREGROUND_MAX_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);
/// Bytes kept of one output stream; beyond it the start and the end are kept.
pub const OUTPUT_STREAM_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Most output bytes of one stream in a single reply.
pub const OUTPUT_CHUNK_MAX_BYTES: u32 = 256 * 1024;
/// Longest a single wait may block; Ora repeats the call to wait longer.
pub const WAIT_MAX: Duration = Duration::from_secs(60);

/// Largest piece of a package file in one [`UploadChunk`](crate::UploadChunk).
pub const UPLOAD_CHUNK_MAX_BYTES: usize = 1024 * 1024;
