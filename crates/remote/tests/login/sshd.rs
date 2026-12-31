//! The system's `sshd`, run by the current user on a local port, for key logins.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub struct Sshd {
    pub port: u16,
    pub user: String,
    directory: tempfile::TempDir,
    process: Child,
}

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn run(command: &mut Command) -> String {
    let output = command.output().expect("run the command");
    assert!(output.status.success(), "{command:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// Creates a key pair; the public half is next to it with the extension `.pub`.
pub fn generate_key(path: &Path, kind: &str, passphrase: &str) {
    run(Command::new("ssh-keygen")
        .args(["-q", "-t", kind, "-N", passphrase, "-f"])
        .arg(path));
}

impl Sshd {
    /// Starts a server that accepts the `authorized` key, with `settings` added to its
    /// configuration. It has an ECDSA and an Ed25519 host key.
    pub fn start(authorized: &Path, settings: &str) -> Self {
        let directory = tempfile::tempdir().expect("server directory");
        let path = |name: &str| directory.path().join(name);
        generate_key(&path("host_ed25519"), "ed25519", "");
        generate_key(&path("host_ecdsa"), "ecdsa", "");
        let public = PathBuf::from(format!("{}.pub", authorized.display()));
        std::fs::copy(public, path("authorized_keys")).expect("authorize the key");
        // The port is free again before `sshd` takes it; `sshd` cannot pick one itself.
        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .expect("free port")
            .port();
        let shown = directory.path().display();
        std::fs::write(
            path("config"),
            format!(
                "ListenAddress 127.0.0.1\nPort {port}\nHostKey {shown}/host_ed25519\n\
                 HostKey {shown}/host_ecdsa\nAuthorizedKeysFile {shown}/authorized_keys\n\
                 StrictModes no\nUsePAM no\nPidFile none\n{settings}\n"
            ),
        )
        .expect("server configuration");
        let process = Command::new("/usr/sbin/sshd")
            .args(["-D", "-e", "-f"])
            .arg(path("config"))
            .stderr(Stdio::null())
            .spawn()
            .expect("start sshd; the package openssh-server provides it");
        let started = Instant::now();
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "sshd never listened"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        Self {
            port,
            user: run(Command::new("id").arg("-un")),
            directory,
            process,
        }
    }

    /// The fingerprint of one of its host keys.
    pub fn fingerprint(&self, kind: &str) -> String {
        let key = self.directory.path().join(format!("host_{kind}.pub"));
        let listed = run(Command::new("ssh-keygen").arg("-lf").arg(key));
        listed.split(' ').nth(1).expect("fingerprint").to_owned()
    }
}
