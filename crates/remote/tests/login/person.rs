//! Stands in for the person who answers the questions of a login.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use ora_remote::{Answer, Answers, Question, QuestionKind, Secret};

/// Replies in the given order and then as if nobody were there.
#[derive(Default)]
pub struct Person {
    replies: Mutex<VecDeque<Answer>>,
    asked: Mutex<Vec<Question>>,
}

impl Person {
    pub fn replying(replies: impl IntoIterator<Item = Answer>) -> Self {
        Self {
            replies: Mutex::new(replies.into_iter().collect()),
            asked: Mutex::default(),
        }
    }

    /// What was asked so far, without the fingerprint, which differs in every run.
    pub fn asked(&self) -> Vec<&'static str> {
        self.asked
            .lock()
            .expect("questions")
            .iter()
            .map(|question| match question.kind {
                QuestionKind::HostKey { .. } => "host key",
                QuestionKind::Password => "password",
                QuestionKind::Passphrase => "passphrase",
                QuestionKind::Other => "other",
            })
            .collect()
    }

    pub fn questions(&self) -> Vec<Question> {
        self.asked.lock().expect("questions").clone()
    }
}

/// The same person for every login of a connection.
#[derive(Clone, Default)]
pub struct Shared(pub Arc<Person>);

impl Answers for Shared {
    async fn ask(&self, question: Question) -> Answer {
        self.0.ask(question).await
    }
}

impl Answers for Person {
    async fn ask(&self, question: Question) -> Answer {
        self.asked.lock().expect("questions").push(question);
        let reply = self.replies.lock().expect("replies").pop_front();
        reply.unwrap_or(Answer::Unattended)
    }
}

pub fn typed(text: &str) -> Answer {
    Answer::Text {
        secret: Secret::new(text.to_owned()),
        remember: false,
    }
}

/// Typed with "remember" ticked.
pub fn remembering(text: &str) -> Answer {
    Answer::Text {
        secret: Secret::new(text.to_owned()),
        remember: true,
    }
}
