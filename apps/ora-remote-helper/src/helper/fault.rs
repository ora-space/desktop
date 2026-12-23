//! Named places where tests kill or pause the helper, to prove what an interruption leaves
//! behind. Release builds contain none of this.

/// Marks one place. `ORA_REMOTE_HELPER_FAULT` selects it as `<name>:kill`, or as
/// `<name>:pause:<file>`, which creates the file and continues once it is gone.
#[cfg(debug_assertions)]
pub fn point(name: &str) {
    let Ok(selected) = std::env::var("ORA_REMOTE_HELPER_FAULT") else {
        return;
    };
    match selected.split_once(':') {
        Some((point, "kill")) if point == name => {
            let _ = rustix::process::kill_process(
                rustix::process::getpid(),
                rustix::process::Signal::KILL,
            );
        }
        Some((point, action)) if point == name => {
            let Some(marker) = action.strip_prefix("pause:").map(std::path::Path::new) else {
                return;
            };
            if std::fs::write(marker, "").is_ok() {
                while marker.exists() {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
        }
        _ => {}
    }
}

#[cfg(not(debug_assertions))]
pub fn point(_name: &str) {}

/// Fails in the place of a system call that `ORA_REMOTE_HELPER_FAULT` selects as `<name>:fail`.
#[cfg(debug_assertions)]
pub fn fail(name: &str) -> std::io::Result<()> {
    match std::env::var("ORA_REMOTE_HELPER_FAULT") {
        Ok(selected) if selected.strip_suffix(":fail") == Some(name) => {
            Err(std::io::ErrorKind::StorageFull.into())
        }
        _ => Ok(()),
    }
}

#[cfg(not(debug_assertions))]
pub fn fail(_name: &str) -> std::io::Result<()> {
    Ok(())
}
