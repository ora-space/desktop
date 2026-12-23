//! The host's part of SSH connections: the secure store for remembered passwords and passphrases,
//! the programs Ora carries for `ssh` and for servers, and their orderly end.

mod credential_store;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ora_backend::{Backend, BackendError, RemoteConnectionSetup, RemoteConnections};
use ora_logging::ora_warn;
use ora_remote::{AskpassProgram, HelperPackage, HelperPackages, SshClient, Timing};

use credential_store::KeyringCredentialStore;

/// `ssh` starts it to ask for a password; empty in builds made without it.
const ASKPASS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ora-askpass"));

/// The program for servers by `uname -m`; empty in builds made without it.
const HELPERS: [(&str, &[u8]); 2] = [
    (
        "x86_64",
        include_bytes!(concat!(env!("OUT_DIR"), "/ora-remote-helper-x86_64")),
    ),
    (
        "aarch64",
        include_bytes!(concat!(env!("OUT_DIR"), "/ora-remote-helper-aarch64")),
    ),
];

/// How long the exit of Ora waits for connections to end by themselves.
const SHUT_DOWN_LIMIT: Duration = Duration::from_secs(3);

/// Opens the saved connections without contacting a server. Blocking.
pub(crate) fn open(
    backend: &Backend,
    data_directory: &Path,
) -> Result<RemoteConnections, BackendError> {
    let askpass =
        AskpassProgram::install(ASKPASS, &askpass_places(data_directory)).unwrap_or_else(|error| {
            // Everything but SSH logins works without it, and each login names the reason.
            ora_warn!(error = %error, "SSH connections cannot log in");
            AskpassProgram::unavailable(error)
        });
    let packages: HelperPackages = HELPERS
        .into_iter()
        .filter(|(_, program)| !program.is_empty())
        .map(|(architecture, program)| {
            HelperPackage::new(architecture, env!("CARGO_PKG_VERSION"), program)
        })
        .collect();
    let connections = backend.open_remote_connections(RemoteConnectionSetup {
        credential_store: Arc::new(KeyringCredentialStore),
        client: SshClient::new(askpass),
        packages,
        timing: Timing::default(),
    })?;
    // The secure store may ask the person to unlock it, which must not hold up the start.
    let leftovers = connections.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = leftovers.remove_leftover_credentials().await {
            ora_warn!(error = %error, "unused SSH credentials were not looked for");
        }
    });
    Ok(connections)
}

/// Where the askpass program may be written, best place first. The data directory can be mounted
/// without permission to execute, or have a path the `ssh` of Windows cannot start programs from.
fn askpass_places(data_directory: &Path) -> Vec<PathBuf> {
    let shared = if cfg!(windows) {
        std::env::var_os("ProgramData").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
    };
    let mut places = vec![data_directory.to_owned()];
    places.extend(shared.filter(|path| path.is_absolute()));
    places.push(std::env::temp_dir());
    places
}

/// Ends every connection before the process does. Commands on servers keep running.
pub(crate) fn shut_down(connections: &RemoteConnections) {
    tauri::async_runtime::block_on(async {
        if tokio::time::timeout(SHUT_DOWN_LIMIT, connections.shut_down())
            .await
            .is_err()
        {
            ora_warn!("Desktop exits before every SSH connection has ended");
        }
    });
}
