//! Key logins against the system's `sshd`.

use std::path::{Path, PathBuf};

use ora_remote::{
    Answer, HostTrust, KeySource, LoginFailure, LoginMethod, LoginReport, LoginRequest,
    RejectedAnswer, SavedCredential, Secret, SshAddress, SshClient, SshTarget, UnusableKey,
};
use pretty_assertions::assert_eq;
use tokio::io::AsyncReadExt as _;

use crate::person::{Person, typed};
use crate::sshd::{Sshd, generate_key};
use crate::{client, private_base};

const PASSPHRASE: &str = "open sesame";

fn target(server: &Sshd, key: &Path) -> SshTarget {
    let method = LoginMethod::Key(KeySource::File(key.to_owned()));
    SshTarget::new(
        "c1",
        SshAddress::new("127.0.0.1", Some(server.port)).expect("address"),
        server.user.as_str(),
        method,
    )
    .expect("valid target")
}

async fn login(
    client: &SshClient,
    target: &SshTarget,
    trust: &HostTrust,
    saved: Option<&str>,
    person: &Person,
) -> LoginReport {
    let request = LoginRequest {
        target,
        program: None,
        trust,
        saved: saved.map(|text| Secret::new(text.to_owned())),
        remote_command: "echo ready",
    };
    client.login(request, person).await
}

/// A key in a directory whose name needs quoting and is not ASCII.
fn key(base: &Path, name: &str, passphrase: &str) -> PathBuf {
    let directory = base.join("我的 keys");
    std::fs::create_dir_all(&directory).expect("key directory");
    let path = directory.join(name);
    generate_key(&path, "ed25519", passphrase);
    path
}

fn first_time() -> (HostTrust, Person) {
    (HostTrust::Unconfirmed, Person::replying([Answer::Confirm]))
}

/// Only the chosen key is used, even when the configuration names one the server would accept.
#[tokio::test]
async fn chosen_key_is_the_only_one_tried() {
    let base = private_base();
    let accepted = key(base.path(), "accepted", "");
    let refused = key(base.path(), "refused", "");
    let server = Sshd::start(&accepted, "");
    let config = format!(
        "Host *\n User root\n PubkeyAuthentication no\n IdentityFile \"{}\"\n",
        accepted.display()
    );
    let client = client(base.path(), &config);

    let (trust, person) = first_time();
    let report = login(&client, &target(&server, &accepted), &trust, None, &person).await;
    let mut session = report.outcome.expect("a session");
    let mut output = String::new();
    session
        .stdout
        .read_to_string(&mut output)
        .await
        .expect("read");
    assert_eq!(output, "ready\n");

    let (trust, person) = first_time();
    let report = login(&client, &target(&server, &refused), &trust, None, &person).await;
    assert_eq!(
        report.outcome.expect_err("refused"),
        LoginFailure::KeyNotAccepted
    );
    assert_eq!(person.asked(), vec!["host key"]);
}

/// The passphrase is asked for once, then works from storage; a wrong one is named as such.
#[tokio::test]
async fn passphrase_unlocks_the_chosen_key() {
    let base = private_base();
    let locked = key(base.path(), "locked", PASSPHRASE);
    let server = Sshd::start(&locked, "");
    let client = client(base.path(), "");
    let target = target(&server, &locked);

    let person = Person::replying([Answer::Confirm, typed(PASSPHRASE)]);
    let report = login(&client, &target, &HostTrust::Unconfirmed, None, &person).await;
    assert!(report.outcome.is_ok(), "{report:?}");
    assert_eq!(person.asked(), vec!["host key", "passphrase"]);
    let trust = HostTrust::Confirmed(report.confirmed.expect("confirmed key"));

    let nobody = Person::default();
    let report = login(&client, &target, &trust, Some(PASSPHRASE), &nobody).await;
    assert!(report.outcome.is_ok(), "{report:?}");
    assert_eq!(report.saved, SavedCredential::Accepted);

    let report = login(&client, &target, &trust, Some("wrong"), &nobody).await;
    assert_eq!(
        (report.outcome.expect_err("refused"), report.saved),
        (
            LoginFailure::Rejected(RejectedAnswer::Passphrase),
            SavedCredential::Rejected
        )
    );
    assert_eq!(nobody.asked(), Vec::<&str>::new());
}

/// A server that refuses the key, or wants more than the key, is explained without a password
/// prompt, and the passphrase that did its job is kept.
#[tokio::test]
async fn key_login_never_turns_into_a_password_login() {
    let base = private_base();
    let locked = key(base.path(), "locked", PASSPHRASE);
    let other = key(base.path(), "other", "");
    let client = client(base.path(), "");
    for (server, expected) in [
        (Sshd::start(&other, ""), LoginFailure::KeyNotAccepted),
        (
            Sshd::start(&locked, "AuthenticationMethods publickey,password"),
            LoginFailure::FurtherVerification,
        ),
        (
            Sshd::start(&locked, "PubkeyAuthentication no"),
            LoginFailure::MethodNotOffered {
                offered: "password,keyboard-interactive".to_owned(),
            },
        ),
    ] {
        let (trust, person) = first_time();
        let target = target(&server, &locked);
        let report = login(&client, &target, &trust, Some(PASSPHRASE), &person).await;
        assert_eq!(report.outcome.expect_err("refused"), expected);
        assert_ne!(report.saved, SavedCredential::Rejected);
        assert_eq!(person.asked(), vec!["host key"]);
    }
}

/// The confirmed kind of host key keeps being checked when the configuration prefers another.
#[tokio::test]
async fn configured_host_key_kind_does_not_look_like_a_changed_server() {
    let base = private_base();
    let accepted = key(base.path(), "accepted", "");
    let server = Sshd::start(&accepted, "");
    let target = target(&server, &accepted);
    let (trust, person) = first_time();
    let first = login(&client(base.path(), ""), &target, &trust, None, &person).await;
    let confirmed = first.confirmed.expect("confirmed key");
    assert_eq!(confirmed.fingerprint(), server.fingerprint("ed25519"));

    let prefers_ecdsa = client(
        base.path(),
        "Host *\n HostKeyAlgorithms ecdsa-sha2-nistp256\n",
    );
    let trust = HostTrust::Confirmed(confirmed);
    let nobody = Person::default();
    let report = login(&prefers_ecdsa, &target, &trust, None, &nobody).await;
    assert!(report.outcome.is_ok(), "{report:?}");
}

/// Key files `ssh` cannot use are told apart from keys the server refuses.
#[tokio::test]
async fn unusable_key_files_are_explained() {
    let base = private_base();
    let accepted = key(base.path(), "accepted", "");
    let server = Sshd::start(&accepted, "");
    let client = client(base.path(), "");
    let putty = base.path().join("putty.ppk");
    std::fs::write(&putty, "PuTTY-User-Key-File-3: ssh-ed25519\n").expect("write");
    set_mode(&putty, 0o600);
    set_mode(&accepted, 0o644);
    for (path, expected) in [
        (base.path().join("missing"), UnusableKey::NotFound),
        (putty, UnusableKey::UnknownFormat),
        (accepted, UnusableKey::OpenPermissions),
    ] {
        let (trust, person) = first_time();
        let report = login(&client, &target(&server, &path), &trust, None, &person).await;
        assert_eq!(
            report.outcome.expect_err("unusable"),
            LoginFailure::KeyUnusable(expected)
        );
    }
}

fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("permissions");
}
