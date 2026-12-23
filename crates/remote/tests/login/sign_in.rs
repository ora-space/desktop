//! Logins whose results are kept: the confirmed server, its address and the remembered password.

use std::sync::{Arc, Mutex};

use ora_remote::{
    Answer, CredentialNotice, HostKey, HostTrust, LoginFailure, LoginMethod, Profile, RecordError,
    Records, RejectedAnswer, Secret, SignIn, SshClient, SshTarget, sign_in,
};
use pretty_assertions::assert_eq;

use crate::person::{Person, typed};
use crate::test_server::{Check, PASSWORD, TestServer, USER};
use crate::{client, private_base};

/// What would be in the database and the secure store.
#[derive(Default)]
struct Memory {
    state: Mutex<State>,
    refuses_deletion: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct State {
    host: Option<String>,
    key: Option<String>,
    secret: Option<String>,
    disabled: bool,
}

impl Memory {
    fn state(&self) -> State {
        self.state.lock().expect("state").clone()
    }
}

impl Records for Memory {
    fn saved_credential(&self, _profile: &Profile) -> Option<Secret> {
        let state = self.state();
        state.secret.filter(|_| !state.disabled).map(Secret::new)
    }

    fn identified(&self, profile: &Profile, new_key: Option<&HostKey>) -> Result<(), RecordError> {
        let mut state = self.state.lock().expect("state");
        state.host = Some(profile.target.host().to_owned());
        if let Some(key) = new_key {
            state.key = Some(key.to_text());
        }
        Ok(())
    }

    fn remember_credential(
        &self,
        _profile: &Profile,
        _key: &HostKey,
        secret: &Secret,
    ) -> Result<(), RecordError> {
        self.state.lock().expect("state").secret = Some(secret.expose().to_owned());
        Ok(())
    }

    fn discard_credential(&self) -> Result<(), RecordError> {
        let mut state = self.state.lock().expect("state");
        if self.refuses_deletion {
            state.disabled = true;
            return Err(RecordError("locked".to_owned()));
        }
        state.secret = None;
        Ok(())
    }
}

fn remembering(text: &str) -> Answer {
    Answer::Text {
        secret: Secret::new(text.to_owned()),
        remember: true,
    }
}

/// Signs in at `host` with whatever `memory` knows about the server.
async fn attempt(
    client: &SshClient,
    memory: &Arc<Memory>,
    host: &str,
    port: Option<u16>,
    person: &Person,
) -> SignIn {
    let trust = memory.state().key.map_or(HostTrust::Unconfirmed, |key| {
        HostTrust::Confirmed(HostKey::parse(&key).expect("stored key"))
    });
    let profile = Profile {
        target: SshTarget::new("c1", host, port, USER, LoginMethod::Password).expect("target"),
        program: None,
        trust,
    };
    sign_in(client, memory, &profile, "true", person).await
}

fn alias(name: &str, server: &TestServer) -> String {
    let port = server.address.port();
    format!("Host {name}\n HostName 127.0.0.1\n Port {port}\n")
}

/// The first login keeps the key and, because the person asked for it, the password; the next one
/// needs nobody. A wrong first password is not kept.
#[tokio::test]
async fn keeps_only_what_has_worked() {
    let base = private_base();
    let server = TestServer::start(Check::Password).await;
    let client = client(base.path(), &alias("build", &server));
    let memory = Arc::<Memory>::default();
    let person = Person::replying([Answer::Confirm, remembering("typo")]);
    let wrong = attempt(&client, &memory, "build", None, &person).await;
    assert!(wrong.identified);
    assert_eq!(
        wrong.outcome.expect_err("refused"),
        LoginFailure::Rejected(RejectedAnswer::Password)
    );
    let mut expected = State {
        host: Some("build".to_owned()),
        key: memory.state().key,
        ..State::default()
    };
    assert_eq!(memory.state(), expected);
    assert!(expected.key.is_some());

    let person = Person::replying([remembering(PASSWORD)]);
    let first = attempt(&client, &memory, "build", None, &person).await;
    assert!(first.outcome.is_ok() && first.notice.is_none(), "{first:?}");
    expected.secret = Some(PASSWORD.to_owned());
    assert_eq!(memory.state(), expected);

    let nobody = Person::default();
    let second = attempt(&client, &memory, "build", None, &nobody).await;
    assert!(second.outcome.is_ok(), "{second:?}");
    assert_eq!(nobody.asked(), Vec::<&str>::new());
}

/// A password typed without asking for it to be remembered is used once.
#[tokio::test]
async fn forgets_a_password_by_default() {
    let base = private_base();
    let server = TestServer::start(Check::Password).await;
    let client = client(base.path(), &alias("build", &server));
    let memory = Arc::<Memory>::default();
    let person = Person::replying([Answer::Confirm, typed(PASSWORD)]);
    let report = attempt(&client, &memory, "build", None, &person).await;
    assert!(report.outcome.is_ok(), "{report:?}");
    assert_eq!(memory.state().secret, None);
}

/// An alias that now leads to another machine gets no password, and nothing stored changes.
#[tokio::test]
async fn redirected_alias_receives_nothing() {
    let base = private_base();
    let server = TestServer::start(Check::Password).await;
    let memory = Arc::<Memory>::default();
    let person = Person::replying([Answer::Confirm, remembering(PASSWORD)]);
    let original = client(base.path(), &alias("build", &server));
    let first = attempt(&original, &memory, "build", None, &person).await;
    assert!(first.outcome.is_ok(), "{first:?}");
    let before = memory.state();

    let other = TestServer::start(Check::Password).await;
    let redirected = client(base.path(), &alias("build", &other));
    let person = Person::replying([Answer::Confirm, typed(PASSWORD)]);
    let report = attempt(&redirected, &memory, "build", None, &person).await;
    assert_eq!(
        report.outcome.expect_err("another machine"),
        LoginFailure::HostKeyChanged
    );
    assert!(!report.identified);
    assert_eq!(
        (person.asked(), other.attempts()),
        (Vec::new(), Vec::<String>::new())
    );
    assert_eq!(memory.state(), before);

    // The same machine at another address is recognized, and that address is kept.
    let port = Some(server.address.port());
    let moved = attempt(&redirected, &memory, "127.0.0.1", port, &Person::default()).await;
    assert!(moved.outcome.is_ok() && moved.identified, "{moved:?}");
    assert_eq!(memory.state().host.as_deref(), Some("127.0.0.1"));
}

/// A refused password is not sent again even when the secure store would not let it go, and the
/// person learns about that.
#[tokio::test]
async fn refused_password_stays_out_of_use() {
    let base = private_base();
    let server = TestServer::start(Check::Password).await;
    let client = client(base.path(), &alias("build", &server));
    let memory = Arc::new(Memory {
        refuses_deletion: true,
        ..Memory::default()
    });
    let person = Person::replying([Answer::Confirm, typed(PASSWORD)]);
    let first = attempt(&client, &memory, "build", None, &person).await;
    assert!(first.outcome.is_ok(), "{first:?}");
    memory.state.lock().expect("state").secret = Some("expired".to_owned());
    let nobody = Person::default();
    let refused = attempt(&client, &memory, "build", None, &nobody).await;
    assert_eq!(
        refused.notice,
        Some(CredentialNotice::NotRemoved(RecordError(
            "locked".to_owned()
        )))
    );
    let again = attempt(&client, &memory, "build", None, &nobody).await;
    assert_eq!(
        again.outcome.expect_err("nobody to ask"),
        LoginFailure::InputRequired
    );
    assert_eq!(server.attempts()[1..], ["alice:expired"]);
}
