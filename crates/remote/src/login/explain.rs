//! Turns what an unsuccessful attempt left behind into the reason shown to the person.

use super::SavedCredential;
use super::desk::{AnswerLog, Stop};
use crate::failure::{LoginFailure, LoginStep, RejectedAnswer, UnreachableReason, UnusableKey};
use crate::target::{KeySource, LoginMethod, SshTarget};
use crate::transcript::Transcript;

/// Finds the reason an attempt ended without a login.
pub(super) fn explain(
    target: &SshTarget,
    address: &str,
    stop: Option<Stop>,
    transcript: &Transcript,
    log: &AnswerLog,
) -> LoginFailure {
    let detail = transcript.last_message();
    let at = if !transcript.reached {
        LoginStep::Reach
    } else if !transcript.host_matched && log.confirmed_fingerprint.is_none() {
        LoginStep::HostKey
    } else {
        LoginStep::Login
    };
    match stop {
        Some(Stop::Cancelled) => return LoginFailure::Cancelled { at },
        Some(Stop::InputRequired) => return LoginFailure::InputRequired,
        Some(Stop::AskedAgain(answer)) => return LoginFailure::Rejected(answer),
        Some(Stop::HostKeyChanged) => return LoginFailure::HostKeyChanged,
        Some(Stop::Broken(detail)) => return LoginFailure::AskpassUnavailable { detail },
        Some(Stop::TimedOut) if transcript.reached => {
            return LoginFailure::Interrupted {
                at,
                detail: format!("{address} stopped responding"),
            };
        }
        Some(Stop::TimedOut) => {
            return LoginFailure::Unreachable {
                reason: UnreachableReason::TimedOut,
                detail: address.to_owned(),
            };
        }
        None => {}
    }
    if transcript.host_key_changed {
        return LoginFailure::HostKeyChanged;
    }
    // When `ssh` cannot start the askpass program it carries on as if the person had refused the
    // fingerprint or typed an empty password. Its own message would then blame the wrong thing.
    if transcript.askpass_error.is_some() || transcript.questions > log.contacts {
        return LoginFailure::AskpassUnavailable {
            detail: transcript
                .askpass_error
                .clone()
                .unwrap_or_else(|| "ssh could not start it".to_owned()),
        };
    }
    if !transcript.reached {
        return unreachable(address, &detail);
    }
    if !transcript.permission_denied {
        return LoginFailure::Interrupted { at, detail };
    }
    match target.method() {
        LoginMethod::Password => explain_password(transcript, log),
        LoginMethod::Key(source) => explain_key(source, transcript, log),
    }
}

fn unreachable(address: &str, message: &str) -> LoginFailure {
    let reason = if message.contains("Could not resolve hostname") {
        UnreachableReason::UnknownHost
    } else if message.contains("Connection refused") {
        UnreachableReason::Refused
    } else if message.contains("timed out") {
        UnreachableReason::TimedOut
    } else if message.contains("onfiguration option") {
        // `ssh` refused the configuration it had itself reported a moment before.
        return LoginFailure::ConfigUnreadable {
            detail: message.to_owned(),
        };
    } else {
        UnreachableReason::Other
    };
    LoginFailure::Unreachable {
        reason,
        detail: if message.is_empty() {
            address.to_owned()
        } else {
            message.to_owned()
        },
    }
}

/// Lists what the server offered, for the message about an unsupported method.
fn not_offered(transcript: &Transcript) -> LoginFailure {
    LoginFailure::MethodNotOffered {
        offered: transcript.offered_methods.clone().unwrap_or_default(),
    }
}

fn explain_password(transcript: &Transcript, log: &AnswerLog) -> LoginFailure {
    match (transcript.partial_success, log.password_given) {
        // The password was right; what failed is the step after it.
        (true, _) if log.other_given => LoginFailure::Rejected(RejectedAnswer::Other),
        (true, _) => LoginFailure::FurtherVerification,
        // With another answer in between, the server may have hidden which one was wrong. Assuming
        // the password was costs one more input; assuming it was not could lock the account.
        (false, true) => LoginFailure::Rejected(RejectedAnswer::Password),
        (false, false) if log.other_given => LoginFailure::Rejected(RejectedAnswer::Other),
        (false, false) => not_offered(transcript),
    }
}

fn explain_key(source: &KeySource, transcript: &Transcript, log: &AnswerLog) -> LoginFailure {
    if transcript.partial_success {
        return LoginFailure::FurtherVerification;
    }
    if transcript.key_unprotected {
        return LoginFailure::KeyUnusable(UnusableKey::OpenPermissions);
    }
    let answered = log.passphrase_given || log.other_given;
    if answered && (transcript.wrong_passphrase || transcript.key_error.is_some()) {
        return LoginFailure::Rejected(RejectedAnswer::Passphrase);
    }
    if transcript.key_error.is_some() && matches!(source, KeySource::File(_)) {
        return LoginFailure::KeyUnusable(UnusableKey::UnknownFormat);
    }
    let offered = transcript
        .offered_methods
        .as_deref()
        .is_none_or(|methods| methods.split(',').any(|method| method == "publickey"));
    if offered {
        LoginFailure::KeyNotAccepted
    } else {
        not_offered(transcript)
    }
}

/// Decides whether the remembered credential may be used again.
pub(super) fn judge_saved(
    log: &AnswerLog,
    transcript: &Transcript,
    failure: Option<&LoginFailure>,
) -> SavedCredential {
    if !log.saved_used {
        return SavedCredential::Unused;
    }
    match failure {
        None => SavedCredential::Accepted,
        Some(LoginFailure::Rejected(RejectedAnswer::Password | RejectedAnswer::Passphrase)) => {
            SavedCredential::Rejected
        }
        // The key was unlocked, or the password accepted, before something else went wrong.
        Some(_) if transcript.partial_success => SavedCredential::Accepted,
        Some(LoginFailure::KeyNotAccepted) => SavedCredential::Accepted,
        Some(_) => SavedCredential::Undecided,
    }
}
