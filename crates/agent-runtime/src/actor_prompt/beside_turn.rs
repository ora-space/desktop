//! Commands that reach a running turn and leave it as it is.

use super::*;

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    /// Answers a command that neither ends the turn nor changes what the agent is asked.
    pub(super) async fn answer_beside_turn(
        &mut self,
        command: RuntimeCommand,
        turn_id: &str,
        channel: &mut SessionChannel,
        followers: &mut SessionFollowers,
    ) {
        match command {
            RuntimeCommand::Prompt { accepted, .. } => {
                let _ = accepted.send(Err(session_busy()));
            }
            RuntimeCommand::Load {
                cleanup,
                operation_id,
                events,
                accepted,
            } => {
                self.follow_prompt(
                    operation_id,
                    turn_id,
                    channel,
                    followers,
                    FollowerOutput {
                        events,
                        completion: cleanup,
                    },
                    accepted,
                );
            }
            RuntimeCommand::ChangeConfig(request) => {
                self.change_config(Some(channel), request).await;
            }
            RuntimeCommand::AdoptUserTitle { title, response } => {
                self.adopt_user_title(title);
                let _ = response.send(());
            }
            // Of another operation: the turn's own cancel and a follower's are settled before.
            RuntimeCommand::Cancel {
                operation_id,
                completion,
            } => {
                if let Some(completion) = completion {
                    let _ = completion.send(self.cleanup_outcome(operation_id));
                }
            }
            RuntimeCommand::CancelActivePrompt { .. } => {}
            // A running prompt is not quiet; the question is only asked between turns.
            RuntimeCommand::TakeIdleTurnTraffic { response } => {
                let _ = response.send(true);
            }
            RuntimeCommand::InspectBranchState { response } => {
                let _ = response.send(crate::command::BranchActorState::Busy);
            }
            // The channel is borrowed, not gone: the session still has its provider.
            RuntimeCommand::ReadOptions { response } => {
                let _ = response.send(Some(channel.view_options(&self.reported_config_options)));
            }
            RuntimeCommand::McpDesiredMaybeChanged => {
                self.note_desired_mcp();
            }
            RuntimeCommand::TitlePoll {
                attempt: PollAttempt::First,
            } => {
                self.title_acquisition.finish_attempt(PollAttempt::First);
            }
            RuntimeCommand::TitlePoll {
                attempt: PollAttempt::Final,
            } => {
                self.title_acquisition.finish_attempt(PollAttempt::Final);
                self.title_acquisition.close();
            }
            RuntimeCommand::TitleUpdate { update } => {
                self.observe_session_update(&update);
            }
            // The turn settles these itself before it asks here.
            RuntimeCommand::RespondToPermission { .. } | RuntimeCommand::Stop { .. } => {}
        }
    }
}
