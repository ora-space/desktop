//! The account's shell and the environment its login gives.

use crate::helper::brief::ask;
use crate::helper::command::PRINT_ENVIRONMENT;
use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

/// Login scripts of shared servers can be slow. When they take longer, commands run with the
/// environment the helper itself got.
const PATIENCE: Duration = Duration::from_secs(10);
/// Surrounds the printed environment, since login scripts may print things of their own.
const BORDER: &[u8] = b"\0ora-remote-environment\0";
/// Set by every shell for itself; passing them on would describe the wrong shell.
const SHELL_OWNED: [&str; 4] = ["_", "SHLVL", "PWD", "OLDPWD"];

pub type Environment = Vec<(OsString, OsString)>;

/// The shell commands are given to: the account's own if it understands the usual syntax.
pub fn for_commands() -> PathBuf {
    let usual = ["sh", "bash", "zsh", "dash", "ash", "ksh", "mksh"];
    account_shell(&usual).unwrap_or_else(|| PathBuf::from("/bin/sh"))
}

/// The account's shell if its file name is among `known`.
fn account_shell(known: &[&str]) -> Option<PathBuf> {
    let shell = PathBuf::from(std::env::var_os("SHELL")?);
    let name = shell.file_name()?.to_str()?;
    (shell.is_absolute() && known.contains(&name)).then_some(shell)
}

/// Collects the environment of a login shell, so that commands find the same programs as in a
/// terminal session.
pub fn login_environment() -> Environment {
    // Fish has other syntax but takes these options too, and its users set their paths there.
    let shell = account_shell(&["fish"]).unwrap_or_else(for_commands);
    // This name of the running program stays valid when its file is replaced or removed.
    let program = format!("/proc/{}/exe", std::process::id());
    let environment = ask(
        Command::new(shell)
            .arg("-l")
            .arg("-c")
            .arg(format!("exec {program} {PRINT_ENVIRONMENT}")),
        PATIENCE,
        |answer| parse(answer).is_some(),
    )
    .ok()
    .and_then(|answer| parse(&answer));
    environment
        .unwrap_or_else(|| std::env::vars_os().collect())
        .into_iter()
        .filter(|(name, _)| !SHELL_OWNED.iter().any(|owned| name == owned))
        .collect()
}

/// Prints the environment of this process; run by the login shell.
pub fn print_environment() -> io::Result<()> {
    let mut output = io::stdout().lock();
    output.write_all(BORDER)?;
    for (name, value) in std::env::vars_os() {
        output.write_all(name.as_bytes())?;
        output.write_all(b"=")?;
        output.write_all(value.as_bytes())?;
        output.write_all(b"\0")?;
    }
    output.write_all(BORDER)?;
    output.flush()
}

/// Finds the environment in the output; `None` while it is incomplete.
fn parse(output: &[u8]) -> Option<Environment> {
    let start = memchr::memmem::find(output, BORDER)? + BORDER.len();
    let length = memchr::memmem::find(&output[start..], BORDER)?;
    output[start..start + length]
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let end = memchr::memchr(b'=', entry)?;
            let part = |bytes: &[u8]| OsStr::from_bytes(bytes).to_owned();
            Some((part(&entry[..end]), part(&entry[end + 1..])))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn the_environment_is_found_between_other_output() {
        let complete = [
            b"Welcome!\n".as_slice(),
            BORDER,
            b"A=1\0B=two\nlines=x\0",
            BORDER,
            b"bye",
        ]
        .concat();
        let expected: Environment = vec![
            ("A".into(), "1".into()),
            ("B".into(), "two\nlines=x".into()),
        ];
        assert_eq!(parse(&complete), Some(expected));
        assert_eq!(parse(&complete[..complete.len() - 10]), None);
    }
}
