//! Turns what a person typed into what is stored.

use ora_contracts::{EmptyErrorParams, PublicError, RemoteLoginMethod};
use ora_domain::RemoteLogin;

use crate::{BackendError, ErrorClassification};

pub(super) fn invalid(context: impl Into<String>) -> BackendError {
    BackendError::new(
        ErrorClassification::InvalidRequest,
        PublicError::InvalidRequest(EmptyErrorParams {}),
        context,
    )
}

/// Accepts `~/` the way people write key paths; everything stored is absolute.
pub(super) fn stored_login(login: RemoteLoginMethod) -> RemoteLogin {
    match login {
        RemoteLoginMethod::Password => RemoteLogin::Password,
        RemoteLoginMethod::AutomaticKey => RemoteLogin::AutomaticKey,
        RemoteLoginMethod::KeyFile { path } => {
            let path = path.trim();
            let below_home = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\"));
            let path = below_home
                .and_then(|rest| Some(std::env::home_dir()?.join(rest)))
                .map_or_else(
                    || path.to_owned(),
                    |path| path.to_string_lossy().into_owned(),
                );
            RemoteLogin::KeyFile { path }
        }
    }
}

pub(super) fn checked_name(name: &str) -> Result<String, BackendError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(invalid("an SSH connection needs a name"));
    }
    Ok(name.to_owned())
}

/// An empty program means the system's.
pub(super) fn checked_program(program: Option<String>) -> Option<String> {
    program
        .map(|program| program.trim().to_owned())
        .filter(|program| !program.is_empty())
}
