//! The program Ora uploads to a server and runs there over SSH. It reads and changes files,
//! searches and runs commands for Ora, and knows nothing about agents or approvals.

#[cfg(target_os = "linux")]
mod helper;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    helper::run(std::env::args_os().skip(1))
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("ora-remote-helper only runs on Linux servers");
    std::process::ExitCode::FAILURE
}
