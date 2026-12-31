//! Decides what a prompt asks for. Only prompts recognized here may be answered automatically.

use std::path::Path;

use crate::target::{KeySource, LoginMethod, SshTarget};

/// OpenSSH prints at most this many bytes of a key path in its passphrase prompt.
const PRINTED_PATH_BYTES: usize = 100;

/// What one prompt asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PromptClass {
    /// `ssh` wants a new server's fingerprint confirmed.
    HostKey { kind: String, fingerprint: String },
    /// The server asks for this account's password.
    Password,
    /// `ssh` asks for the passphrase of the chosen private key.
    Passphrase,
    /// Anything else: shown as it is, answered by hand, never remembered.
    Other,
}

/// Classifies `prompt` for the login method the person chose.
///
/// A password prompt counts only for a password login and a passphrase prompt only for the chosen
/// key file, so a saved secret can never answer a question it was not saved for.
pub(crate) fn classify(target: &SshTarget, prompt: &str) -> PromptClass {
    if let Some((kind, fingerprint)) = host_key_question(prompt) {
        return PromptClass::HostKey { kind, fingerprint };
    }
    match target.method() {
        LoginMethod::Password if is_password_prompt(target, prompt) => PromptClass::Password,
        LoginMethod::Key(KeySource::File(path)) if is_passphrase_prompt(path, prompt) => {
            PromptClass::Passphrase
        }
        LoginMethod::Password | LoginMethod::Key(_) => PromptClass::Other,
    }
}

/// The prompt as shown to the person: `ssh` names the server by the connection's internal alias,
/// which means nothing to them, so the address they entered takes its place.
pub(crate) fn readable_text(target: &SshTarget, prompt: &str) -> String {
    prompt
        .replace(&target.host_key_alias(), target.host())
        .trim()
        .to_owned()
}

/// Extracts the key kind and SHA-256 fingerprint from the first-connection question.
fn host_key_question(prompt: &str) -> Option<(String, String)> {
    if !prompt.contains("(yes/no") {
        return None;
    }
    prompt.lines().find_map(|line| {
        // OpenSSH 10 prints a colon after "is"; older versions end the line with a period.
        let (kind, fingerprint) = line.split_once(" key fingerprint is")?;
        let fingerprint = fingerprint.trim_start_matches(':').trim();
        let fingerprint = fingerprint.trim_end_matches('.');
        fingerprint
            .starts_with("SHA256:")
            .then(|| (kind.trim().to_owned(), fingerprint.to_owned()))
    })
}

/// Recognizes the two forms in which `ssh` relays the server's ordinary password question.
fn is_password_prompt(target: &SshTarget, prompt: &str) -> bool {
    let account = format!("{}@{}", target.user(), target.host_key_alias());
    if prompt.trim_end() == format!("{account}'s password:") {
        return true;
    }
    // keyboard-interactive shows the server's own text; versions before 8.5 add no prefix.
    let text = prompt
        .strip_prefix(&format!("({account}) "))
        .unwrap_or(prompt)
        .trim();
    text.eq_ignore_ascii_case("password:") || matches!(text, "密码：" | "密码:")
}

/// Recognizes the passphrase question for exactly this key file.
fn is_passphrase_prompt(path: &Path, prompt: &str) -> bool {
    // Cutting a path inside a multi-byte character leaves bytes that decode to replacement
    // characters, so those are ignored on both sides.
    let comparable = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim_end_matches('\u{fffd}');
        // Windows `ssh` may print the separators it was not given.
        if cfg!(windows) {
            text.replace('\\', "/")
        } else {
            text.to_owned()
        }
    };
    let path = path.to_string_lossy();
    let printed = &path.as_bytes()[..path.len().min(PRINTED_PATH_BYTES)];
    prompt
        .strip_prefix("Enter passphrase for key '")
        .and_then(|rest| rest.trim_end().strip_suffix("':"))
        .is_some_and(|shown| comparable(shown.as_bytes()) == comparable(printed))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::{PromptClass, classify, readable_text};
    use crate::target::{KeySource, LoginMethod, SshAddress, SshTarget};

    fn target(method: LoginMethod) -> SshTarget {
        let address = SshAddress::new("build", None).expect("valid address");
        SshTarget::new("c1", address, "alice", method).expect("valid target")
    }

    /// Only this account on this connection's server gets the saved password.
    #[test]
    fn recognizes_the_target_password_prompt() {
        let target = target(LoginMethod::Password);
        for prompt in [
            "alice@ora-c1's password: ",
            "(alice@ora-c1) Password: ",
            "Password: ",
            "(alice@ora-c1) 密码：",
        ] {
            assert_eq!(classify(&target, prompt), PromptClass::Password, "{prompt}");
        }
        for prompt in [
            "alice@jump's password: ",
            "bob@ora-c1's password: ",
            "(alice@ora-c1) Verification code: ",
            "(alice@ora-c1) New password: ",
            "(alice@ora-c1) Password for vault: ",
            "Enter passphrase for key '/k': ",
        ] {
            assert_eq!(classify(&target, prompt), PromptClass::Other, "{prompt}");
        }
        assert_eq!(
            readable_text(&target, "(alice@ora-c1) Verification code: "),
            "(alice@build) Verification code:"
        );
    }

    /// The passphrase is recognized for the chosen file only, however long its path is.
    #[test]
    fn recognizes_the_chosen_key_only() {
        let directory = std::env::temp_dir().join("密钥".repeat(20));
        let long = directory.join("id_ed25519");
        let shown = long.to_string_lossy().into_owned();
        let chosen = target(LoginMethod::Key(KeySource::File(long)));
        let cut = String::from_utf8_lossy(&shown.as_bytes()[..100]).into_owned();
        assert_eq!(
            classify(&chosen, &format!("Enter passphrase for key '{cut}': ")),
            PromptClass::Passphrase
        );
        for prompt in [
            "Enter passphrase for key '/other': ",
            "Enter passphrase for key '': ",
            "alice@ora-c1's password: ",
        ] {
            assert_eq!(classify(&chosen, prompt), PromptClass::Other, "{prompt}");
        }
        let automatic = target(LoginMethod::Key(KeySource::Automatic));
        assert_eq!(
            classify(&automatic, "Enter passphrase for key '/k': "),
            PromptClass::Other
        );
    }

    /// The first-connection question yields the fingerprint to show and confirm.
    #[test]
    fn extracts_the_fingerprint() {
        // As printed by OpenSSH 8.9 and by OpenSSH 10.2.
        for line in ["is SHA256:piIM7aSA7igk.", "is: SHA256:piIM7aSA7igk"] {
            let prompt = format!(
                "The authenticity of host 'ora-c1 ([127.0.0.1]:22)' can't be established.\n\
ED25519 key fingerprint {line}\n\
This key is not known by any other names\n\
Are you sure you want to continue connecting (yes/no/[fingerprint])? "
            );
            assert_eq!(
                classify(&target(LoginMethod::Password), &prompt),
                PromptClass::HostKey {
                    kind: "ED25519".to_owned(),
                    fingerprint: "SHA256:piIM7aSA7igk".to_owned(),
                }
            );
        }
    }
}
