//! Password logins, host key confirmation and everything that ends an attempt early.

use std::path::Path;

use ora_remote::{
    Answer, HostTrust, LoginFailure, LoginMethod, LoginReport, LoginRequest, LoginStep,
    ProxySetting, QuestionKind, RejectedAnswer, SavedCredential, Secret, SshAddress, SshClient,
    SshTarget, UnreachableReason,
};
use pretty_assertions::assert_eq;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::person::{Person, typed};
use crate::test_server::{CODE, Check, PASSWORD, TestServer, USER};
use crate::{client, private_base};

fn target(server: &TestServer) -> SshTarget {
    at("127.0.0.1", Some(server.address.port()))
}

fn at(host: &str, port: Option<u16>) -> SshTarget {
    let address = SshAddress::new(host, port).expect("valid address");
    SshTarget::new("c1", address, USER, LoginMethod::Password).expect("valid target")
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
        remote_command: "echo me",
    };
    client.login(request, person).await
}

/// Confirms the server's key by hand, as the first connection does.
async fn trusted(client: &SshClient, target: &SshTarget) -> HostTrust {
    let person = Person::replying([Answer::Confirm, typed(PASSWORD)]);
    let report = login(client, target, &HostTrust::Unconfirmed, None, &person).await;
    HostTrust::Confirmed(report.confirmed.expect("a confirmed key"))
}

/// The first connection confirms the fingerprint, asks for the password and then carries data.
#[tokio::test]
async fn first_login_confirms_the_server_and_asks_for_the_password() {
    let base = private_base();
    let client = client(base.path(), "");
    let server = TestServer::start(Check::Password).await;
    let person = Person::replying([Answer::Confirm, typed(PASSWORD)]);
    let report = login(
        &client,
        &target(&server),
        &HostTrust::Unconfirmed,
        None,
        &person,
    )
    .await;
    assert_eq!(report.saved, SavedCredential::Unused);
    assert_eq!(
        report.confirmed.expect("confirmed key").fingerprint(),
        server.fingerprint()
    );
    let questions = person.questions();
    assert_eq!(
        questions[0].kind,
        QuestionKind::HostKey {
            key_kind: "ED25519".to_owned(),
            fingerprint: server.fingerprint(),
        }
    );
    assert_eq!(questions[1].text, "alice@127.0.0.1's password:");
    let mut session = report.outcome.expect("a session");
    let mut reply = [0; 13];
    session.stdin.write_all(b"hello").await.expect("write");
    session.stdout.read_exact(&mut reply).await.expect("read");
    assert_eq!(&reply, b"echo me\nhello");
    session.process.kill().await.expect("disconnect");
}

/// A confirmed server and a saved password need nobody; the password is sent exactly once.
#[tokio::test]
async fn saved_password_logs_in_without_questions() {
    let base = private_base();
    let client = client(base.path(), "");
    let server = TestServer::start(Check::Password).await;
    let target = target(&server);
    let trust = trusted(&client, &target).await;
    let person = Person::default();
    let report = login(&client, &target, &trust, Some(PASSWORD), &person).await;
    assert!(report.outcome.is_ok(), "{report:?}");
    assert_eq!(report.saved, SavedCredential::Accepted);
    assert_eq!(person.asked(), Vec::<&str>::new());
    assert_eq!(server.attempts(), vec![format!("alice:{PASSWORD}"); 2]);
}

/// A refused password is tried once and never again, and the person is not asked in passing.
#[tokio::test]
async fn refused_password_is_sent_once() {
    let base = private_base();
    let client = client(base.path(), "");
    let server = TestServer::start(Check::Password).await;
    let target = target(&server);
    let trust = trusted(&client, &target).await;
    let person = Person::replying([typed(PASSWORD)]);
    let report = login(&client, &target, &trust, Some("old"), &person).await;
    assert_eq!(
        report.outcome.expect_err("refused"),
        LoginFailure::Rejected(RejectedAnswer::Password)
    );
    assert_eq!(report.saved, SavedCredential::Rejected);
    assert_eq!(person.asked(), Vec::<&str>::new());
    assert_eq!(server.attempts()[1..], ["alice:old"]);
}

/// Another server behind the same address gets nothing, whatever the configuration allows.
#[tokio::test]
async fn changed_host_key_stops_before_the_password() {
    let base = private_base();
    let known = TestServer::start(Check::Password).await;
    let trust = trusted(&client(base.path(), ""), &target(&known)).await;
    let other = TestServer::start(Check::Password).await;
    let relaxed = "Host *\n StrictHostKeyChecking no\n UserKnownHostsFile /dev/null\n \
        NoHostAuthenticationForLocalhost yes\n CheckHostIP no\n";
    let client = client(base.path(), relaxed);
    let person = Person::replying([Answer::Confirm, typed(PASSWORD)]);
    let report = login(&client, &target(&other), &trust, Some(PASSWORD), &person).await;
    assert_eq!(
        report.outcome.expect_err("refused"),
        LoginFailure::HostKeyChanged
    );
    assert_eq!(report.saved, SavedCredential::Unused);
    let lost = login(
        &client,
        &target(&other),
        &HostTrust::Lost,
        Some(PASSWORD),
        &person,
    )
    .await;
    assert_eq!(
        lost.outcome.expect_err("refused"),
        LoginFailure::HostKeyLost
    );
    assert_eq!(person.asked(), Vec::<&str>::new());
    assert_eq!(other.attempts(), Vec::<String>::new());
}

/// A configuration that trusts any server still leads to the confirmation, and an attempt nobody
/// attends stops there.
#[tokio::test]
async fn relaxed_configuration_still_asks_for_confirmation() {
    let base = private_base();
    let relaxed = "Host *\n StrictHostKeyChecking no\n UserKnownHostsFile /dev/null\n \
        NoHostAuthenticationForLocalhost yes\n";
    let client = client(base.path(), relaxed);
    let server = TestServer::start(Check::Password).await;
    let person = Person::default();
    let report = login(
        &client,
        &target(&server),
        &HostTrust::Unconfirmed,
        Some(PASSWORD),
        &person,
    )
    .await;
    assert_eq!(
        report.outcome.expect_err("unattended"),
        LoginFailure::InputRequired
    );
    assert_eq!((report.confirmed, person.asked()), (None, vec!["host key"]));
    assert_eq!(server.attempts(), Vec::<String>::new());
}

/// The alias's address counts, but not its account, its login methods or its batch mode.
#[tokio::test]
async fn saved_account_and_method_win_over_the_configuration() {
    let base = private_base();
    let server = TestServer::start(Check::Password).await;
    let config = format!(
        "Host build\n HostName 127.0.0.1\n Port {}\n User mallory\n PasswordAuthentication no\n \
         KbdInteractiveAuthentication no\n PreferredAuthentications publickey\n BatchMode yes\n \
         NumberOfPasswordPrompts 3\n",
        server.address.port()
    );
    let client = client(base.path(), &config);
    let person = Person::replying([Answer::Confirm, typed(PASSWORD)]);
    let target = at("build", None);
    let report = login(&client, &target, &HostTrust::Unconfirmed, None, &person).await;
    assert!(report.outcome.is_ok(), "{report:?}");
    assert_eq!(server.attempts(), vec![format!("alice:{PASSWORD}")]);
}

/// Jump hosts and proxy commands are refused without contacting anything or running the command.
#[tokio::test]
async fn proxies_are_refused_before_connecting() {
    let base = private_base();
    let server = TestServer::start(Check::Password).await;
    let mark = base.path().join("ran");
    let command = format!("ProxyCommand echo ran > \"{}\"", mark.display());
    for (setting, expected) in [
        ("ProxyJump bastion", ProxySetting::ProxyJump),
        (command.as_str(), ProxySetting::ProxyCommand),
    ] {
        let client = client(base.path(), &format!("Host *\n {setting}\n"));
        let person = Person::default();
        let report = login(
            &client,
            &target(&server),
            &HostTrust::Unconfirmed,
            Some(PASSWORD),
            &person,
        )
        .await;
        assert_eq!(
            report.outcome.expect_err("refused"),
            LoginFailure::ProxyConfigured(expected)
        );
        assert_eq!(person.asked(), Vec::<&str>::new());
    }
    assert!(!mark.exists());
}

/// The saved password answers its own prompt only; the code is typed by hand.
#[tokio::test]
async fn verification_code_is_asked_by_hand() {
    let base = private_base();
    let client = client(base.path(), "");
    let server = TestServer::start(Check::PasswordAndCode).await;
    let target = target(&server);
    let person = Person::replying([Answer::Confirm, typed(PASSWORD), typed(CODE)]);
    let first = login(&client, &target, &HostTrust::Unconfirmed, None, &person).await;
    assert_eq!(person.asked(), vec!["host key", "password", "other"]);
    assert!(first.outcome.is_ok(), "{first:?}");
    let trust = HostTrust::Confirmed(first.confirmed.expect("confirmed key"));

    let person = Person::replying([typed("000000")]);
    let wrong = login(&client, &target, &trust, Some(PASSWORD), &person).await;
    assert_eq!(person.asked(), vec!["other"]);
    assert_eq!(
        (wrong.outcome.expect_err("refused"), wrong.saved),
        (
            LoginFailure::Rejected(RejectedAnswer::Password),
            SavedCredential::Rejected
        )
    );

    let nobody = Person::default();
    let unattended = login(&client, &target, &trust, Some(PASSWORD), &nobody).await;
    assert_eq!(
        (
            unattended.outcome.expect_err("unattended"),
            unattended.saved
        ),
        (LoginFailure::InputRequired, SavedCredential::Undecided)
    );
}

/// Closing the question sends nothing, not even an empty password.
#[tokio::test]
async fn cancelling_sends_nothing() {
    let base = private_base();
    let client = client(base.path(), "");
    let server = TestServer::start(Check::Password).await;
    let person = Person::replying([Answer::Confirm, Answer::Cancel]);
    let report = login(
        &client,
        &target(&server),
        &HostTrust::Unconfirmed,
        None,
        &person,
    )
    .await;
    assert_eq!(
        report.outcome.expect_err("cancelled"),
        LoginFailure::Cancelled {
            at: LoginStep::Login
        }
    );
    assert!(report.confirmed.is_some());
    assert_eq!(server.attempts(), Vec::<String>::new());
}

/// Exiting without an answer would make `ssh` send an empty password before Ora has ended it.
#[cfg(unix)]
#[test]
fn unanswered_program_does_not_let_ssh_go_on() {
    use ora_remote::askpass_wire::{ADDRESS_VARIABLE, TOKEN_VARIABLE};

    let base = private_base();
    let address = base.path().join("s");
    let listener = std::os::unix::net::UnixListener::bind(&address).expect("listen");
    let mut program = std::process::Command::new(env!("CARGO_BIN_EXE_ora-askpass"))
        .arg("alice@build's password: ")
        .env(ADDRESS_VARIABLE, &address)
        .env(TOKEN_VARIABLE, "token")
        .spawn()
        .expect("start the program");
    drop(listener.accept().expect("the program connects"));
    std::thread::sleep(std::time::Duration::from_millis(500));
    let ended = program.try_wait().expect("look at the program");
    program.kill().expect("end the program");
    program.wait().expect("the program ended");
    assert_eq!(ended, None);
}

/// A server may word a question exactly like the argument of Ora's own check of the program.
/// Answering that with nothing would send the server an empty answer nobody gave.
#[cfg(unix)]
#[test]
fn question_worded_like_the_self_test_is_still_asked() {
    use std::io::{Read as _, Write as _};

    use ora_remote::askpass_wire::{
        ADDRESS_VARIABLE, Request, SELF_TEST_ARGUMENT, TOKEN_VARIABLE, decode_request, frame,
    };

    let base = private_base();
    let address = base.path().join("s");
    let listener = std::os::unix::net::UnixListener::bind(&address).expect("listen");
    listener.set_nonblocking(true).expect("poll the listener");
    let mut program = std::process::Command::new(env!("CARGO_BIN_EXE_ora-askpass"))
        .arg(SELF_TEST_ARGUMENT)
        .env(ADDRESS_VARIABLE, &address)
        .env(TOKEN_VARIABLE, "token")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("start the program");
    let mut channel = loop {
        if let Ok((channel, _)) = listener.accept() {
            break channel;
        }
        let ended = program.try_wait().expect("look at the program");
        assert_eq!(ended, None, "the program ended without asking");
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    channel
        .set_nonblocking(false)
        .expect("wait for the question");
    let mut length = [0; 4];
    channel.read_exact(&mut length).expect("length");
    let mut question = vec![0; u32::from_be_bytes(length) as usize];
    channel.read_exact(&mut question).expect("question");
    channel
        .write_all(&frame(b"\x01typed"))
        .expect("answer the question");
    let output = program.wait_with_output().expect("the program ended");

    assert_eq!(
        (
            decode_request(&question),
            output.status.success(),
            output.stdout
        ),
        (
            Some(Request {
                token: "token".to_owned(),
                prompt: SELF_TEST_ARGUMENT.to_owned(),
            }),
            true,
            b"typed\n".to_vec(),
        )
    );
}

/// Problems with the server's offer or the network leave the saved password alone.
#[tokio::test]
async fn other_failures_do_not_blame_the_password() {
    let base = private_base();
    let client = client(base.path(), "");
    let confirm = || Person::replying([Answer::Confirm]);

    let keys_only = TestServer::start(Check::KeysOnly).await;
    let report = login(
        &client,
        &target(&keys_only),
        &HostTrust::Unconfirmed,
        Some(PASSWORD),
        &confirm(),
    )
    .await;
    assert_eq!(
        (report.outcome.expect_err("not offered"), report.saved),
        (
            LoginFailure::MethodNotOffered {
                offered: "publickey".to_owned()
            },
            SavedCredential::Unused
        )
    );

    let hangs_up = TestServer::start(Check::HangUp).await;
    let report = login(
        &client,
        &target(&hangs_up),
        &HostTrust::Unconfirmed,
        Some(PASSWORD),
        &confirm(),
    )
    .await;
    assert_eq!(report.saved, SavedCredential::Undecided);
    assert!(report.outcome.expect_err("connection lost").is_network());

    let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = closed.local_addr().expect("address").port();
    drop(closed);
    let report = login(
        &client,
        &at("127.0.0.1", Some(port)),
        &HostTrust::Unconfirmed,
        Some(PASSWORD),
        &confirm(),
    )
    .await;
    assert_eq!(report.saved, SavedCredential::Unused);
    assert!(matches!(
        report.outcome.expect_err("refused"),
        LoginFailure::Unreachable {
            reason: UnreachableReason::Refused,
            ..
        }
    ));
}

/// Finds the installed program, which only tests need to touch.
fn installed_program(base: &Path) -> std::path::PathBuf {
    let home = std::fs::read_dir(base)
        .expect("base")
        .next()
        .expect("home")
        .expect("home")
        .path();
    std::fs::read_dir(home)
        .expect("home")
        .map(|entry| entry.expect("entry").path())
        .find(|path| path.is_dir())
        .expect("directory")
        .join(format!("ora-askpass{}", std::env::consts::EXE_SUFFIX))
}

/// A replaced or missing askpass program is named as the problem and nothing is contacted.
#[tokio::test]
async fn replaced_or_missing_askpass_program_is_reported() {
    let base = private_base();
    let client = client(base.path(), "");
    let server = TestServer::start(Check::Password).await;
    let first = login(
        &client,
        &target(&server),
        &HostTrust::Unconfirmed,
        Some(PASSWORD),
        &Person::replying([Answer::Confirm]),
    )
    .await;
    assert!(first.outcome.is_ok());
    let program = installed_program(base.path());
    for damage in [std::fs::write as fn(_, _) -> _, |path: &Path, _: &[u8]| {
        std::fs::remove_file(path)
    }] {
        damage(program.as_path(), b"replaced".as_slice()).expect("damage the program");
        let person = Person::replying([Answer::Confirm]);
        let report = login(
            &client,
            &target(&server),
            &HostTrust::Unconfirmed,
            Some(PASSWORD),
            &person,
        )
        .await;
        assert!(matches!(
            report.outcome.expect_err("refused"),
            LoginFailure::AskpassUnavailable { .. }
        ));
        assert_eq!(report.saved, SavedCredential::Unused);
        assert_eq!(person.asked(), Vec::<&str>::new());
    }
}

/// The files of an attempt that was running when Ora crashed go with the next login.
#[cfg(unix)]
#[tokio::test]
async fn first_login_removes_what_a_crash_left() {
    let base = private_base();
    let left = tempfile::Builder::new()
        .prefix("ora-ssh-")
        .tempdir()
        .expect("directory");
    crate::create_private(left.path());
    std::fs::write(left.path().join("in-use"), "").expect("file");
    std::fs::write(left.path().join("known_hosts"), "build ssh-ed25519 A").expect("file");
    let server = TestServer::start(Check::Password).await;
    let report = login(
        &client(base.path(), ""),
        &target(&server),
        &HostTrust::Unconfirmed,
        Some(PASSWORD),
        &Person::replying([Answer::Confirm]),
    )
    .await;
    assert!(report.outcome.is_ok());
    assert!(!left.path().exists());
}

/// A program that starts but never reaches Ora is not mistaken for a refused fingerprint.
#[cfg(unix)]
#[tokio::test]
async fn silent_askpass_program_is_not_a_fingerprint_failure() {
    let base = private_base();
    let config = base.path().join("config");
    std::fs::write(&config, "").expect("configuration");
    let silent = b"#!/bin/sh\n[ \"$1\" = --ora-self-test ]\n";
    let askpass = ora_remote::AskpassProgram::new(silent, vec![base.path().to_owned()]);
    let client = SshClient::new(askpass).with_user_config(config);
    let server = TestServer::start(Check::Password).await;
    let report = login(
        &client,
        &target(&server),
        &HostTrust::Unconfirmed,
        Some(PASSWORD),
        &Person::default(),
    )
    .await;
    assert!(matches!(
        report.outcome.expect_err("no answer"),
        LoginFailure::AskpassUnavailable { .. }
    ));
}
