//! Answers the questions of one attempt: from the remembered credential where that is allowed,
//! otherwise by asking.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::lock;
use crate::askpass::{AskpassChannel, PendingPrompt, PromptClass, classify, readable_text};
use crate::failure::RejectedAnswer;
use crate::host_key::HostTrust;
use crate::secret::Secret;
use crate::target::SshTarget;
use crate::transcript::Transcript;

/// What a question is about, which decides how it is presented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionKind {
    /// Confirm the fingerprint of a server seen for the first time.
    HostKey {
        key_kind: String,
        fingerprint: String,
    },
    /// The account's password; may be remembered.
    Password,
    /// The passphrase of the chosen key file; may be remembered.
    Passphrase,
    /// A prompt Ora does not recognize; its answer is never remembered.
    Other,
}

/// One question for the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub kind: QuestionKind,
    /// The prompt as `ssh` or the server worded it.
    pub text: String,
}

/// The reply to a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The fingerprint is right.
    Confirm,
    Text {
        secret: Secret,
        /// Keep it for later logins, once this one succeeded. Ignored where nothing may be kept.
        remember: bool,
    },
    /// The person closed the question, which ends the attempt.
    Cancel,
    /// Nobody asked for this login, so nobody may be interrupted for it.
    Unattended,
}

/// Where the questions of an attempt go. Implementations either reach the person or answer
/// [`Answer::Unattended`] at once; the returned future is dropped when `ssh` stops waiting.
pub trait Answers: Send + Sync {
    /// Resolves with the reply to `question`.
    fn ask(&self, question: Question) -> impl Future<Output = Answer> + Send;
}

/// Why the desk ended the attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Stop {
    Cancelled,
    InputRequired,
    /// The same secret was asked for again, which means the first one was refused.
    AskedAgain(RejectedAnswer),
    HostKeyChanged,
    TimedOut,
    Broken(String),
}

/// Which answers were given, needed to interpret a refusal afterwards.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct AnswerLog {
    /// Questions that reached Ora.
    pub(super) contacts: u32,
    pub(super) confirmed_fingerprint: Option<String>,
    pub(super) password_given: bool,
    pub(super) passphrase_given: bool,
    pub(super) other_given: bool,
    pub(super) saved_used: bool,
    /// The typed password or passphrase the person wants kept.
    pub(super) to_remember: Option<Secret>,
}

pub(super) struct Desk<'a, A> {
    target: &'a SshTarget,
    trust: &'a HostTrust,
    saved: Mutex<Option<Secret>>,
    answers: &'a A,
    transcript: Arc<Mutex<Transcript>>,
    log: Mutex<AnswerLog>,
    person_is_answering: AtomicBool,
}

impl<'a, A: Answers> Desk<'a, A> {
    pub(super) fn new(
        target: &'a SshTarget,
        trust: &'a HostTrust,
        saved: Option<Secret>,
        answers: &'a A,
        transcript: Arc<Mutex<Transcript>>,
    ) -> Self {
        Self {
            target,
            trust,
            saved: Mutex::new(saved),
            answers,
            transcript,
            log: Mutex::new(AnswerLog::default()),
            person_is_answering: AtomicBool::new(false),
        }
    }

    pub(super) fn into_log(self) -> AnswerLog {
        lock(&self.log).clone()
    }

    /// Answers questions until one of them ends the attempt.
    ///
    /// A question that ends it is left unanswered, and the askpass program then waits to be ended
    /// together with `ssh`: a refused password prompt would reach the server as an empty password,
    /// which counts as a failed login there.
    pub(super) async fn serve(&self, channel: &mut AskpassChannel) -> Stop {
        loop {
            let pending = match channel.next().await {
                Ok(pending) => pending,
                Err(error) => return Stop::Broken(error.to_string()),
            };
            lock(&self.log).contacts += 1;
            if let Err(stop) = self.handle(pending).await {
                return stop;
            }
        }
    }

    /// Resolves once `limit` has passed without counting the time a person was answering.
    pub(super) async fn unattended_for(&self, limit: Duration) {
        const TICK: Duration = Duration::from_millis(500);
        let mut spent = Duration::ZERO;
        while spent < limit {
            tokio::time::sleep(TICK).await;
            if !self.person_is_answering.load(Ordering::Relaxed) {
                spent += TICK;
            }
        }
    }

    async fn handle(&self, pending: PendingPrompt) -> Result<(), Stop> {
        let class = classify(self.target, &pending.prompt);
        let (given, rejected) = {
            let log = lock(&self.log);
            match class {
                PromptClass::Password => (log.password_given, RejectedAnswer::Password),
                PromptClass::Passphrase => (log.passphrase_given, RejectedAnswer::Passphrase),
                PromptClass::HostKey { .. } | PromptClass::Other => (false, RejectedAnswer::Other),
            }
        };
        if given && !self.first_factor_accepted().await {
            return Err(Stop::AskedAgain(rejected));
        }
        let kind = match class {
            PromptClass::HostKey { kind, fingerprint } => {
                if *self.trust != HostTrust::Unconfirmed {
                    return Err(Stop::HostKeyChanged);
                }
                QuestionKind::HostKey {
                    key_kind: kind,
                    fingerprint,
                }
            }
            // After an accepted password this is a second factor that happens to use the same
            // words; the remembered password was not saved for it.
            PromptClass::Password if given => QuestionKind::Other,
            PromptClass::Password => QuestionKind::Password,
            PromptClass::Passphrase => QuestionKind::Passphrase,
            PromptClass::Other => QuestionKind::Other,
        };
        let saved = match kind {
            QuestionKind::Password | QuestionKind::Passphrase => lock(&self.saved).take(),
            QuestionKind::HostKey { .. } | QuestionKind::Other => None,
        };
        if let Some(saved) = saved {
            lock(&self.log).saved_used = true;
            return self.reply(pending, &kind, &saved).await;
        }
        self.ask(pending, kind).await
    }

    /// Whether the server took the first secret and now wants another factor.
    ///
    /// `ssh` reports that on its error stream just before it asks, so the message may still be
    /// on its way when the question arrives.
    async fn first_factor_accepted(&self) -> bool {
        for _ in 0..10 {
            if lock(&self.transcript).partial_success {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        false
    }

    /// Puts the question to the person and passes the reply on.
    async fn ask(&self, mut pending: PendingPrompt, kind: QuestionKind) -> Result<(), Stop> {
        let question = Question {
            text: readable_text(self.target, &pending.prompt),
            kind: kind.clone(),
        };
        self.person_is_answering.store(true, Ordering::Relaxed);
        let answer = tokio::select! {
            answer = self.answers.ask(question) => Some(answer),
            () = pending.withdrawn() => None,
        };
        self.person_is_answering.store(false, Ordering::Relaxed);
        match (answer, &kind) {
            // `ssh` gave up on the question itself; what follows from that shows on its own.
            (None, _) => Ok(()),
            (Some(Answer::Confirm), QuestionKind::HostKey { .. }) => {
                self.reply(pending, &kind, &Secret::new("yes".to_owned()))
                    .await
            }
            (
                Some(Answer::Text { secret, remember }),
                QuestionKind::Password | QuestionKind::Passphrase | QuestionKind::Other,
            ) => {
                if remember && kind != QuestionKind::Other {
                    lock(&self.log).to_remember = Some(secret.clone());
                }
                self.reply(pending, &kind, &secret).await
            }
            (Some(Answer::Unattended), _) => Err(Stop::InputRequired),
            // A reply of the wrong shape cannot come from the question that was shown.
            (Some(Answer::Cancel | Answer::Confirm | Answer::Text { .. }), _) => {
                Err(Stop::Cancelled)
            }
        }
    }

    /// Records the answer before sending it, so a refusal can never overtake the record.
    async fn reply(
        &self,
        pending: PendingPrompt,
        kind: &QuestionKind,
        answer: &Secret,
    ) -> Result<(), Stop> {
        {
            let mut log = lock(&self.log);
            match kind {
                QuestionKind::HostKey { fingerprint, .. } => {
                    log.confirmed_fingerprint = Some(fingerprint.clone());
                }
                QuestionKind::Password => log.password_given = true,
                QuestionKind::Passphrase => log.passphrase_given = true,
                QuestionKind::Other => log.other_given = true,
            }
        }
        pending
            .answer(answer)
            .await
            .map_err(|error| Stop::Broken(error.to_string()))
    }
}
