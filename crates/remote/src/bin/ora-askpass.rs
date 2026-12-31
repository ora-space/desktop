//! Started by `ssh` for one question: hands the prompt to Ora and prints the answer.
//!
//! Nothing is stored and nothing is reported, because `ssh` shows this program's error output to
//! nobody. Without an answer the program never exits successfully, because `ssh` would take that
//! for an empty password and send it. It waits for longer than Ora lets a login take, so Ora has
//! ended `ssh` by then, and exits with a failure only so that it does not stay behind.

// Without a console subsystem Windows does not flash a window for every question. `ssh` passes
// the standard output handle explicitly, so the answer still reaches it.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::{Error, Read, Result, Write};

use ora_remote::askpass_wire::{
    ADDRESS_VARIABLE, MAX_MESSAGE_BYTES, SELF_TEST_ARGUMENT, TOKEN_VARIABLE, encode_request,
};
use zeroize::Zeroizing;

/// Longer than Ora lets a login take, so Ora always ends `ssh` and this program first.
const UNANSWERED_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Opens the channel of the login attempt that started this `ssh`.
#[cfg(unix)]
fn connect(address: &str) -> Result<impl Read + Write + use<>> {
    std::os::unix::net::UnixStream::connect(address)
}

/// Opens the named pipe. Between two questions the next pipe instance may not exist for a moment,
/// so a failed open is retried briefly.
#[cfg(windows)]
fn connect(address: &str) -> Result<impl Read + Write + use<>> {
    let mut attempts_left = 20;
    loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(address)
        {
            Err(_) if attempts_left > 0 => attempts_left -= 1,
            outcome => return outcome,
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Asks Ora and returns the answer, or `None` when it declined.
fn ask(prompt: &str) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let variable = |name: &str| std::env::var(name).map_err(Error::other);
    let mut channel = connect(&variable(ADDRESS_VARIABLE)?)?;
    channel.write_all(&encode_request(&variable(TOKEN_VARIABLE)?, prompt))?;
    channel.flush()?;
    let mut length = [0; 4];
    channel.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_MESSAGE_BYTES {
        return Err(Error::other("oversized answer"));
    }
    let mut body = Zeroizing::new(vec![0; length]);
    channel.read_exact(&mut body)?;
    // The first byte tells an empty answer apart from no answer.
    Ok((body.first() == Some(&1)).then(|| Zeroizing::new(body[1..].to_vec())))
}

fn main() {
    let prompt = std::env::args_os().nth(1).unwrap_or_default();
    // `ssh` always passes on where to ask, and Ora's own check of the program never does. A server
    // may word a question exactly like that check's argument; it is asked like any other, because
    // exiting here would answer it with an empty line.
    let comes_from_ssh = [ADDRESS_VARIABLE, TOKEN_VARIABLE]
        .iter()
        .any(|name| std::env::var_os(name).is_some());
    if prompt == SELF_TEST_ARGUMENT && !comes_from_ssh {
        return;
    }
    let printed = ask(&prompt.to_string_lossy()).and_then(|answer| match answer {
        Some(answer) => {
            let mut output = std::io::stdout();
            output.write_all(&answer)?;
            output.write_all(b"\n")?;
            output.flush()
        }
        None => Err(Error::other("declined")),
    });
    if printed.is_err() {
        // Ora closed the question or is gone; either way `ssh` is about to be ended.
        std::thread::sleep(UNANSWERED_WAIT);
        std::process::exit(1);
    }
}
