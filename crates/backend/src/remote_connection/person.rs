//! The questions of a login on their way to the person and the answers on their way back.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ora_domain::RemoteConnectionId;
use ora_remote::{Answer, Answers, Question, QuestionKind};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::credential::CredentialStore;
use crate::app_event::AppEventPublisher;

/// A question the person has not answered yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OpenQuestion {
    pub(super) id: String,
    pub(super) question: Question,
    pub(super) can_remember: bool,
}

type Slot = Option<(OpenQuestion, oneshot::Sender<Answer>)>;

/// Where one connection's questions wait. `ssh` asks one at a time.
#[derive(Clone)]
pub(super) struct Person {
    id: RemoteConnectionId,
    open: Arc<Mutex<Slot>>,
    store: Arc<dyn CredentialStore>,
    events: AppEventPublisher,
}

/// Takes the question back when it was answered or `ssh` stopped waiting.
struct Asked<'a> {
    person: &'a Person,
    id: String,
}

impl Drop for Asked<'_> {
    fn drop(&mut self) {
        let mut open = self.person.slot();
        if open
            .as_ref()
            .is_some_and(|(question, _)| question.id == self.id)
        {
            *open = None;
        }
        drop(open);
        self.person.announce();
    }
}

impl Person {
    pub(super) fn new(
        id: RemoteConnectionId,
        store: Arc<dyn CredentialStore>,
        events: AppEventPublisher,
    ) -> Self {
        Self {
            id,
            open: Arc::default(),
            store,
            events,
        }
    }

    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn announce(&self) {
        self.events.try_publish(super::changed(&self.id));
    }

    pub(super) fn open_question(&self) -> Option<OpenQuestion> {
        self.slot().as_ref().map(|(question, _)| question.clone())
    }

    /// Hands the answer to the waiting login. An answer to a question that is gone is dropped.
    pub(super) fn answer(&self, id: &str, answer: Answer) {
        let mut open = self.slot();
        if open.as_ref().is_some_and(|(question, _)| question.id == id)
            && let Some((_, reply)) = open.take()
        {
            let _ = reply.send(answer);
        }
    }

    /// Whether the answer may be kept: only the two secrets that belong to something fixed, and
    /// only while the secure store works.
    async fn can_remember(&self, kind: &QuestionKind) -> bool {
        if !matches!(kind, QuestionKind::Password | QuestionKind::Passphrase) {
            return false;
        }
        let (store, id) = (Arc::clone(&self.store), self.id.clone());
        tokio::task::spawn_blocking(move || store.load(id.as_ref()).is_ok())
            .await
            .unwrap_or(false)
    }
}

impl Answers for Person {
    async fn ask(&self, question: Question) -> Answer {
        let can_remember = self.can_remember(&question.kind).await;
        let id = Uuid::new_v4().to_string();
        let (reply, answer) = oneshot::channel();
        *self.slot() = Some((
            OpenQuestion {
                id: id.clone(),
                question,
                can_remember,
            },
            reply,
        ));
        let _asked = Asked { person: self, id };
        self.announce();
        answer.await.unwrap_or(Answer::Cancel)
    }
}
