//! Everything the helper does on a Linux server.

mod account;
mod brief;
mod calls;
mod cleaning;
mod clock;
mod command;
mod connection;
mod durable;
mod error;
mod fault;
mod files;
mod limits;
mod locks;
mod logout;
mod operations;
mod outbox;
mod packages;
mod private_directory;
mod processes;
mod search;
mod serve;
mod stop;

use std::ffi::OsString;
use std::process::ExitCode;

/// Runs the role named by the first argument.
pub fn run(mut arguments: impl Iterator<Item = OsString>) -> ExitCode {
    let (role, directory) = (arguments.next(), arguments.next());
    let result = match (role.as_deref().and_then(|role| role.to_str()), directory) {
        (Some("serve"), None) => serve::serve(),
        // The other two are only used by the helper itself.
        (Some(command::SUPERVISE), Some(directory)) => command::supervise(directory.into()),
        (Some(command::PRINT_ENVIRONMENT), None) => {
            command::shell::print_environment().map_err(Into::into)
        }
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
