//! Edits and writes. Each is recorded before it is sent and sent only once.

use ora_remote_operations::{EditRequest, Operation, OutputWanted, Refusal, WriteRequest};
use ora_remote_protocol::RemotePath;

use crate::arguments::{Edit, Write};
use crate::call::{Answer, Call, Step};
use crate::{Servers, wording};

impl<S: Servers> Call<S> {
    pub(crate) async fn edit(&self, arguments: Edit) -> Step<Answer> {
        let request = EditRequest {
            path: self.path(&arguments.path)?,
            project: self.desk.spec.project.clone(),
            old_text: arguments.old_text,
            new_text: arguments.new_text,
        };
        let path = request.path.clone();
        let begun = self.operations.edit(&self.desk.owner(), request).await;
        self.settle(&path, self.begun(begun).await?).await
    }

    pub(crate) async fn write(&self, arguments: Write) -> Step<Answer> {
        let request = WriteRequest {
            path: self.path(&arguments.path)?,
            project: self.desk.spec.project.clone(),
            content: arguments.content,
        };
        let path = request.path.clone();
        let begun = self.operations.write(&self.desk.owner(), request).await;
        self.settle(&path, self.begun(begun).await?).await
    }

    /// The recorded operation, or the reason why there is none.
    pub(crate) async fn begun(&self, begun: Result<Operation, Refusal>) -> Step<Operation> {
        match begun {
            Ok(operation) => {
                self.reporter.began(&operation);
                Ok(operation)
            }
            Err(refusal) => Err(wording::refused(&refusal, &self.place().await)),
        }
    }

    async fn settle(&self, path: &RemotePath, operation: Operation) -> Step<Answer> {
        let waited = {
            let _awaited = self.desk.await_result(&operation.id);
            let session = &self.desk.spec.session;
            self.operations
                .wait(session, &operation.id, self.left(), OutputWanted::default())
                .await
        };
        let progress = waited.map_err(|error| wording::storage(&error))?;
        let operation = progress.map_or(operation, |progress| progress.operation);
        self.reporter.know(&operation);
        if operation.outcome().is_none() {
            self.desk.leave_open(operation.id.clone());
        }
        let answer = wording::operation(&operation, "", &self.place().await);
        if answer.is_error {
            return Ok(answer);
        }
        Ok(self.instruct(path, answer).await)
    }
}
