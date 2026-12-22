//! File-controlled gates at real provider request boundaries for lifecycle tests.

use super::{AcpError, record_acp_call};
use std::path::Path;
use std::time::{Duration, Instant};

/// Hold the new session response from the requested generation onward.
pub(super) fn hold_session_new(index: u64) {
    let gate = Path::new("hold_session_new");
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::fs::read_to_string(gate)
        .is_ok_and(|value| index >= value.trim().parse().unwrap_or(1))
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Observe cleanup, then optionally withhold or reject its response.
pub(super) fn observe_cleanup(method: &str, session_id: &str, close: bool) -> Result<(), AcpError> {
    if Path::new("observe_session_close").exists() {
        record_acp_call(method, session_id);
    }
    let gate = Path::new("hold_session_cleanup");
    if close && gate.exists() {
        let deadline = Instant::now() + Duration::from_secs(40);
        while gate.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    if Path::new("reject_session_cleanup").exists()
        || (!close && Path::new("reject_session_delete").exists())
    {
        return Err(AcpError::invalid_params(
            method,
            "fixture refuses session cleanup",
        ));
    }
    Ok(())
}
