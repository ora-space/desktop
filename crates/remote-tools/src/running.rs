//! Commands: starting them, getting their results, stopping them.

use std::collections::BTreeMap;
use std::time::Duration;

use ora_remote_operations::{CommandRequest, Output, OutputWanted, Progress};
use ora_remote_protocol::{CommandMode, OperationId, OutputFrom};

use crate::arguments::{Exec, Stop, Wait};
use crate::call::{Answer, Call, Step};
use crate::output::{Keep, STREAM_BYTES, printed, stream};
use crate::report::CallRefusal;
use crate::{Servers, wording};

/// A background command that cannot run at all usually ends within this time.
const BACKGROUND_START: Duration = Duration::from_secs(2);

impl<S: Servers> Call<S> {
    pub(crate) async fn exec(&self, arguments: Exec) -> Step<Answer> {
        let mode = match (arguments.background, arguments.timeout_seconds) {
            (true, None) => CommandMode::Background,
            (true, Some(_)) => {
                let problem = "A background command has no timeout. Nothing was executed.";
                return Err(Answer::failed(problem).refused(CallRefusal::Rejected));
            }
            (false, timeout_secs) => CommandMode::Foreground { timeout_secs },
        };
        let request = CommandRequest {
            command: arguments.command,
            directory: self.directory(arguments.directory.as_deref())?,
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
        let waited = {
            let _awaited = self.desk.await_result(id);
            self.operations.wait(session, id, limit, wanted).await
        };
        let Progress { operation, output } = waited
            .map_err(|error| wording::storage(&error))?
            .ok_or_else(|| wording::no_operation(id))?;
        self.reporter.know(&operation);
        if operation.outcome().is_none() {
            self.desk.hand_over(operation.id.clone());
            self.desk.leave_open(operation.id.clone());
        }
        let shown = match &output {
            Output::Kept { stdout, stderr } => printed(stdout, stderr),
            Output::None | Output::Removed | Output::Unreachable(_) | Output::Failed(_) => {
                String::new()
            }
        };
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
            Output::Removed => wording::OUTPUT_REMOVED.to_owned(),
            Output::Unreachable(_) => wording::OUTPUT_AWAY.to_owned(),
            Output::Failed(error) => format!("Its output cannot be read: {}\n", error.message),
        };
        let answer = wording::operation(&operation, &output, &self.place().await);
        Ok(match answer.shown {
            // The reason why it did not run says more than an output that cannot exist.
            Some(_) => answer,
            None => answer.showing(shown),
        })
    }
}

fn ends() -> OutputWanted {
    OutputWanted {
        max_bytes: STREAM_BYTES,
        ..OutputWanted::default()
    }
}
