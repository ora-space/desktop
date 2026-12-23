//! Edits and writes. Each is recorded before it is sent and sent only once.

use ora_remote_operations::{EditRequest, Operation, OutputWanted, Refusal, WriteRequest};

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
        let begun = self.operations.edit(&self.desk.owner(), request).await;
        self.settle(self.begun(begun).await?).await
    }

    pub(crate) async fn write(&self, arguments: Write) -> Step<Answer> {
        let request = WriteRequest {
            path: self.path(&arguments.path)?,
            project: self.desk.spec.project.clone(),
            content: arguments.content,
        };
        let begun = self.operations.write(&self.desk.owner(), request).await;
        self.settle(self.begun(begun).await?).await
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

    async fn settle(&self, operation: Operation) -> Step<Answer> {
        let progress = self
            .operations
            .wait(
                &self.desk.spec.session,
                &operation.id,
                self.left(),
                OutputWanted::default(),
            )
            .await
            .map_err(|error| wording::storage(&error))?;
        let operation = progress.map_or(operation, |progress| progress.operation);
        self.reporter.know(&operation);
        Ok(wording::operation(&operation, "", &self.place().await))
    }
}
