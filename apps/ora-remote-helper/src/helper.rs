//! Everything the helper does on a Linux server.

mod account;
mod calls;
mod error;
mod fault;
mod files;
mod locks;
mod outbox;
mod packages;
mod private_directory;
mod search;
mod serve;
mod stop;

use std::ffi::OsString;
use std::process::ExitCode;

/// Runs the role named by the first argument.
pub fn run(mut arguments: impl Iterator<Item = OsString>) -> ExitCode {
    let role = arguments.next();
    let result = match role.as_deref().and_then(|role| role.to_str()) {
        Some("serve") => serve::serve(),
        _ => Err("usage: ora-remote-helper serve".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ora-remote-helper: {error}");
            ExitCode::FAILURE
        }
    }
}
