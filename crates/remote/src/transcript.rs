//! What `ssh` reported about one attempt on its standard error stream.
//!
//! `ssh` ends every failed login with the same exit status, so the reason has to be read from its
//! messages. OpenSSH does not translate them. The server can add lines of its own (its banner),
//! but by then its host key has been checked, and none of these facts releases a credential.

/// Lines kept to explain a failure or a login script that never finished.
const KEPT_LINES: usize = 50;

/// Facts gathered from the messages so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Transcript {
    /// The TCP connection was made.
    pub(crate) reached: bool,
    /// The server proved to hold the confirmed key.
    pub(crate) host_matched: bool,
    pub(crate) authenticated: bool,
    /// The server accepted one factor and wants another.
    pub(crate) partial_success: bool,
    pub(crate) host_key_changed: bool,
    pub(crate) permission_denied: bool,
    /// How often `ssh` tried to start the askpass program.
    pub(crate) questions: u32,
    pub(crate) askpass_error: Option<String>,
    pub(crate) wrong_passphrase: bool,
    pub(crate) key_unprotected: bool,
    pub(crate) key_error: Option<String>,
    /// The methods the server listed most recently.
    pub(crate) offered_methods: Option<String>,
    /// Everything that is not a debug message: warnings, the banner and remote error output.
    pub(crate) messages: Vec<String>,
}

impl Transcript {
    /// Takes in one line.
    pub(crate) fn observe(&mut self, line: &str) {
        let line = line.trim_end();
        let debug = line
            .strip_prefix("debug")
            .and_then(|rest| rest.split_once(": "))
            .filter(|(level, _)| level.len() == 1)
            .map(|(_, text)| text);
        if let Some(text) = debug {
            self.observe_debug(text);
            return;
        }
        // Once logged in, the stream belongs to the remote side.
        if !self.authenticated {
            self.observe_message(line);
        }
        if !line.is_empty() {
            if self.messages.len() == KEPT_LINES {
                self.messages.remove(0);
            }
            self.messages.push(line.to_owned());
        }
    }

    fn observe_debug(&mut self, text: &str) {
        if self.authenticated {
            return;
        }
        if text.starts_with("Connection established") {
            self.reached = true;
        } else if text.starts_with("Host '") && text.contains("' is known and matches the ") {
            self.host_matched = true;
        } else if let Some(methods) = text.strip_prefix("Authentications that can continue: ") {
            self.offered_methods = Some(methods.to_owned());
        } else if text.starts_with("read_passphrase: requested to askpass") {
            self.questions += 1;
        } else if text.starts_with("bad passphrase given") {
            self.wrong_passphrase = true;
        } else if text.starts_with("Authentication succeeded") {
            // Versions before 8.7 announce it here first.
            self.authenticated = true;
        }
    }

    fn observe_message(&mut self, line: &str) {
        if line.starts_with("Authenticated to ") {
            self.authenticated = true;
        } else if line.contains("with partial success") {
            self.partial_success = true;
        } else if line.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
            || line.contains("no matching host key type found")
            || line.contains("host key is known for")
        {
            // The last two mean the server no longer has the confirmed kind of key.
            self.host_key_changed = true;
        } else if line.contains("Permission denied (")
            || line.contains("Too many authentication failures")
        {
            self.permission_denied = true;
        } else if line.starts_with("ssh_askpass:") || line.contains("CreateProcess") {
            self.askpass_error = Some(line.to_owned());
        } else if line.contains("UNPROTECTED PRIVATE KEY FILE") {
            self.key_unprotected = true;
        } else if line.starts_with("Load key \"") {
            self.key_error = Some(line.to_owned());
        } else if line.starts_with("banner exchange: Connection to UNKNOWN port") {
            // The `ssh` of Windows announces a connection it has only begun to open. An address
            // that is unknown afterwards means that there never was one.
            self.reached = false;
        }
    }

    /// The last thing `ssh` said, for the detail of a failure.
    pub(crate) fn last_message(&self) -> String {
        self.messages.last().cloned().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::Transcript;

    fn read(lines: &str) -> Transcript {
        let mut transcript = Transcript::default();
        lines.lines().for_each(|line| transcript.observe(line));
        transcript
    }

    /// Lines recorded from OpenSSH 8.9 for a wrong passphrase.
    #[test]
    fn reads_a_wrong_passphrase() {
        let transcript = read(
            "debug1: Connection established.\n\
debug1: Authentications that can continue: publickey,password\n\
debug1: read_passphrase: requested to askpass\n\
debug2: bad passphrase given, try again...\n\
debug2: we did not send a packet, disable method\n\
u@h: Permission denied (publickey,password).",
        );
        assert_eq!(
            transcript,
            Transcript {
                reached: true,
                permission_denied: true,
                questions: 1,
                wrong_passphrase: true,
                offered_methods: Some("publickey,password".to_owned()),
                messages: vec!["u@h: Permission denied (publickey,password).".to_owned()],
                ..Transcript::default()
            }
        );
    }

    /// Lines recorded from the OpenSSH of Windows for a port nobody listens on.
    #[test]
    fn does_not_believe_a_connection_that_never_was() {
        let transcript = read(
            "debug1: Connection established.\n\
banner exchange: Connection to UNKNOWN port -1: Connection refused",
        );
        assert!(!transcript.reached);
    }

    /// After the login the remote side cannot change what is known about it.
    #[test]
    fn ignores_remote_output_after_login() {
        let transcript = read(
            "debug1: Connection established.\n\
Authenticated to h ([10.0.0.1]:22) using \"password\".\n\
Permission denied (publickey).\n\
debug1: Authentications that can continue: none",
        );
        assert!(transcript.authenticated && !transcript.permission_denied);
        assert_eq!(transcript.offered_methods, None);
        assert_eq!(transcript.last_message(), "Permission denied (publickey).");
    }
}
