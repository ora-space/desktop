//! Commands: starting them, getting their results, stopping them.

use std::collections::BTreeMap;
use std::time::Duration;

use ora_remote_operations::{CommandRequest, Output, OutputWanted, Progress};
use ora_remote_protocol::{CommandMode, OperationId, OutputFrom};

use crate::arguments::{Exec, Stop, Wait};
use crate::call::{Answer, Call, Step};
use crate::output::{Keep, STREAM_BYTES, stream};
use crate::{Servers, wording};

/// A background command that cannot run at all usually ends within this time.
const BACKGROUND_START: Duration = Duration::from_secs(2);

impl<S: Servers> Call<S> {
    pub(crate) async fn exec(&self, arguments: Exec) -> Step<Answer> {
        let mode = match (arguments.background, arguments.timeout_seconds) {
            (true, None) => CommandMode::Background,
            (true, Some(_)) => {
                return Err(Answer::failed(
                    "A background command has no timeout. Nothing was executed.",
                ));
            }
            (false, timeout_secs) => CommandMode::Foreground { timeout_secs },
        };
        let request = CommandRequest {
            command: arguments.command,
            directory: self.path(arguments.directory.as_deref().unwrap_or("."))?,
            environment: BTreeMap::new(),
            mode,
        };
        let begun = self.operations.run(&self.desk.owner(), request).await;
        let operation = self.begun(begun).await?;
        let limit = if arguments.background {
            BACKGROUND_START
        } else {
            self.left()
        };
        self.progress(&operation.id, limit, ends()).await
    }

    pub(crate) async fn wait(&self, arguments: Wait) -> Step<Answer> {
        let from = |offset: Option<u64>| offset.map_or(OutputFrom::End, OutputFrom::Offset);
        let wanted = OutputWanted {
            stdout: from(arguments.stdout_from),
            stderr: from(arguments.stderr_from),
            max_bytes: STREAM_BYTES,
        };
        self.progress(&arguments.operation, self.left(), wanted)
            .await
    }

    pub(crate) async fn stop(&self, arguments: Stop) -> Step<Answer> {
        let id = &arguments.operation;
        self.operations
            .stop_for_agent(&self.desk.spec.session, id)
            .await
            .map_err(|error| wording::storage(&error))?
            .ok_or_else(|| wording::no_operation(id))?;
        self.progress(id, Duration::ZERO, ends()).await
    }

    /// Waits for the result and describes what there is.
    async fn progress(
        &self,
        id: &OperationId,
        limit: Duration,
        wanted: OutputWanted,
    ) -> Step<Answer> {
        let session = &self.desk.spec.session;
        let Progress { operation, output } = self
            .operations
            .wait(session, id, limit, wanted)
            .await
            .map_err(|error| wording::storage(&error))?
            .ok_or_else(|| wording::no_operation(id))?;
        let output = match output {
            Output::None => String::new(),
            Output::Kept { stdout, stderr } => {
                let keep = |from| match from {
                    OutputFrom::End => Keep::End,
                    OutputFrom::Offset(_) => Keep::Start,
                };
                let text = [
                    stream("stdout", &stdout, keep(wanted.stdout)),
                    stream("stderr", &stderr, keep(wanted.stderr)),
                ]
                .concat();
                if text.is_empty() {
                    "It printed nothing.\n".to_owned()
                } else {
                    text
                }
            }
            Output::Removed => "Its output has been removed from the server.\n".to_owned(),
            Output::Unreachable(_) => {
                "Its output is on the server and cannot be read now.\n".to_owned()
            }
            Output::Failed(error) => format!("Its output cannot be read: {}\n", error.message),
        };
        Ok(wording::operation(&operation, &output, &self.place().await))
    }
}

fn ends() -> OutputWanted {
    OutputWanted {
        max_bytes: STREAM_BYTES,
        ..OutputWanted::default()
    }
}
