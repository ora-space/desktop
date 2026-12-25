//! An SSH server inside the test process for logins an unprivileged `sshd` cannot check.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use russh::server::{Auth, Config, Handler, Msg, Response, Session};
use russh::{Channel, ChannelId, MethodSet};
use russh_keys::key::KeyPair;
use tokio::net::TcpListener;

use crate::helper_server::HelperPlan;

pub const USER: &str = "alice";
pub const PASSWORD: &str = "correct horse";
pub const CODE: &str = "123456";

/// How the server checks the account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Password,
    /// Asks for the password and then a code, in the form PAM modules do, and does not say which
    /// of the two was wrong.
    PasswordAndCode,
    KeysOnly,
    /// Closes the connection when the password arrives.
    HangUp,
}

pub struct TestServer {
    pub address: SocketAddr,
    pub key: KeyPair,
    attempts: Arc<Mutex<Vec<String>>>,
    refuses: Arc<AtomicBool>,
    hang_ups: Arc<AtomicU32>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TestServer {
    pub async fn start(check: Check) -> Self {
        let key = KeyPair::generate_ed25519().expect("host key");
        Self::start_with(check, key, None).await
    }

    /// A server that lets Ora prepare it and answers as `helper` says.
    pub async fn with_helper(helper: &HelperPlan) -> Self {
        let key = KeyPair::generate_ed25519().expect("host key");
        Self::start_with(Check::Password, key, Some(helper.clone())).await
    }

    pub async fn start_with(check: Check, key: KeyPair, helper: Option<HelperPlan>) -> Self {
        let methods = match check {
            Check::Password | Check::HangUp => MethodSet::PASSWORD,
            Check::PasswordAndCode => MethodSet::KEYBOARD_INTERACTIVE,
            Check::KeysOnly => MethodSet::PUBLICKEY,
        };
        let config = Arc::new(Config {
            methods,
            auth_rejection_time: Duration::ZERO,
            auth_rejection_time_initial: Some(Duration::ZERO),
            keys: vec![key.clone()],
            ..Config::default()
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let attempts = Arc::<Mutex<Vec<String>>>::default();
        let seen = Arc::clone(&attempts);
        let refuses = Arc::<AtomicBool>::default();
        let refusing = Arc::clone(&refuses);
        let hang_ups = Arc::<AtomicU32>::default();
        let hanging_up = Arc::clone(&hang_ups);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let login = Login {
                    check,
                    attempts: Arc::clone(&seen),
                    password: None,
                    helper: helper.clone(),
                    refuses: Arc::clone(&refusing),
                    hang_ups: Arc::clone(&hanging_up),
                    channel: None,
                };
                let config = Arc::clone(&config);
                tokio::spawn(async move {
                    if let Ok(session) = russh::server::run_stream(config, stream, login).await {
                        let _ = session.await;
                    }
                });
            }
        });
        Self {
            address,
            key,
            attempts,
            refuses,
            hang_ups,
            task,
        }
    }

    /// Every secret that reached the server, as `user:secret`.
    pub fn attempts(&self) -> Vec<String> {
        self.attempts.lock().expect("attempts").clone()
    }

    /// From now on the account's password is another one.
    pub fn change_password(&self) {
        self.refuses.store(true, Ordering::Relaxed);
    }

    /// Closes the connection when a password arrives, for this many logins.
    pub fn hang_up(&self, logins: u32) {
        self.hang_ups.store(logins, Ordering::Relaxed);
    }

    /// The fingerprint in the form `ssh` shows it.
    pub fn fingerprint(&self) -> String {
        let key = self.key.clone_public_key().expect("public key");
        format!("SHA256:{}", key.fingerprint())
    }
}

struct Login {
    check: Check,
    attempts: Arc<Mutex<Vec<String>>>,
    password: Option<String>,
    helper: Option<HelperPlan>,
    refuses: Arc<AtomicBool>,
    hang_ups: Arc<AtomicU32>,
    channel: Option<Channel<Msg>>,
}

const REJECTED: Auth = Auth::Reject {
    proceed_with_methods: None,
};

/// Asks one question the way `pam_unix` and one-time-code modules do.
fn question(text: &'static str) -> Auth {
    Auth::Partial {
        name: "".into(),
        instructions: "".into(),
        prompts: vec![(text.into(), false)].into(),
    }
}

#[async_trait]
impl Handler for Login {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let attempt = format!("{user}:{password}");
        self.attempts.lock().expect("attempts").push(attempt);
        let hangs_up = self
            .hang_ups
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(1)
            })
            .is_ok();
        if self.check == Check::HangUp || hangs_up {
            return Err(russh::Error::Disconnect);
        }
        Ok(
            if (user, password) == (USER, PASSWORD) && !self.refuses.load(Ordering::Relaxed) {
                Auth::Accept
            } else {
                REJECTED
            },
        )
    }

    async fn auth_keyboard_interactive(
        &mut self,
        user: &str,
        _submethods: &str,
        response: Option<Response<'async_trait>>,
    ) -> Result<Auth, Self::Error> {
        let Some(mut response) = response else {
            return Ok(question("Password: "));
        };
        let answer = response.next().unwrap_or_default();
        let answer = String::from_utf8_lossy(answer).into_owned();
        self.attempts
            .lock()
            .expect("attempts")
            .push(format!("{user}:{answer}"));
        let Some(password) = self.password.take() else {
            self.password = Some(answer);
            return Ok(question("Verification code: "));
        };
        Ok(if password == PASSWORD && answer == CODE {
            Auth::Accept
        } else {
            REJECTED
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.channel = Some(channel);
        Ok(true)
    }

    /// Every command echoes what it was asked to run and then its input.
    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel);
        if let (Some(helper), Some(stream)) = (&self.helper, self.channel.take()) {
            helper.serve(&String::from_utf8_lossy(data), stream);
            return Ok(());
        }
        session.data(channel, [data, b"\n"].concat().into());
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.helper.is_none() {
            session.data(channel, data.to_vec().into());
        }
        Ok(())
    }
}
