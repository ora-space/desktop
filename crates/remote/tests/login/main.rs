//! Logins through the real `ssh` of this machine against servers started by the tests.

mod connection;
mod helper_server;
mod memory;
mod password;
mod person;
#[cfg(unix)]
mod public_key;
mod sign_in;
#[cfg(unix)]
mod sshd;
mod test_server;

use std::path::Path;

use ora_remote::{AskpassProgram, SshClient};

/// A client that reads `config` as the person's SSH configuration. The askpass program lives
/// below `base`, whose name has a space and, where `ssh` supports it, characters outside ASCII.
fn client(base: &Path, config: &str) -> SshClient {
    let home = base.join(if cfg!(windows) {
        "user name"
    } else {
        "用户 名"
    });
    create_private(&home);
    let config_path = home.join("config");
    std::fs::write(&config_path, config).expect("write the configuration");
    let program = std::fs::read(env!("CARGO_BIN_EXE_ora-askpass")).expect("read the program");
    // Ora carries the program for as long as it runs.
    SshClient::new(AskpassProgram::new(program.leak(), vec![home])).with_user_config(config_path)
}

/// Creates `path` unless it exists, writable by this user only whatever the umask says.
fn create_private(path: &Path) {
    std::fs::create_dir_all(path).expect("create the directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .expect("permissions");
    }
}

/// A temporary directory other users cannot change.
fn private_base() -> tempfile::TempDir {
    let base = tempfile::tempdir().expect("base");
    create_private(base.path());
    base
}
