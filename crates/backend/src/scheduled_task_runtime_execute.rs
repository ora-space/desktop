//! Admitted scheduled-task execution through the worktree and session boundaries.

use super::*;

impl DesktopScheduledRunExecutor {
    pub(super) async fn execute(
        &self,
        run: ScheduledRun,
        update_work: crate::worktree_admission::UnscopedUpdateWork,
    ) {
        let Some(base_branch) = run
            .snapshot
            .worktree_base_branch
            .as_deref()
            .filter(|branch| !branch.trim().is_empty())
        else {
            self.fail(&run, ScheduledRunFailureReason::WorktreeFailed)
                .await;
            return;
        };
        let created = match (&run.worktree_task_id, &run.worktree_path) {
            (Some(task_id), Some(path)) => self
                .tasks
                .get(ora_contracts::GetTaskRequest {
                    task_id: task_id.to_string(),
                })
                .map(|response| crate::task::ScheduledRunWorktreeCreated {
                    task: response.task,
                    worktree_path: path.clone(),
                }),
            _ => self
                .tasks
                .create_for_scheduled_run(ScheduledRunWorktreeCommand {
                    project_id: run.snapshot.project_id.to_string(),
                    title: format!("Scheduled run {}", run.id),
                    base_branch: base_branch.to_string(),
                    run_id: run.id.to_string(),
                }),
        };
        let created = match created {
            Ok(created) => created,
            Err(error) => {
                ora_warn!(run_id = %run.id, error = %error, "scheduled run worktree creation failed");
                self.fail(&run, ScheduledRunFailureReason::WorktreeFailed)
                    .await;
                return;
            }
        };
        // The ownership commit already bound this task and path to the run row in
        // the same transaction that created it, so no crash after this point can
        // leave the freshly provisioned worktree without a durable owner.
        let worktree_task_id = TaskId::new(created.task.id.clone());
        let worktree_path = created.worktree_path;
        // The accepted row already owns this checkout. A temporary exclusive operation delays
        // the start without recording failure or provisioning another worktree on retry.
        let _admission = loop {
            match self
                .tasks
                .admit_scheduled_worktree(&worktree_task_id, run.id.as_ref())
            {
                Ok(admission) => break admission,
                Err(error)
                    if matches!(
                        error.public_error(),
                        ora_contracts::PublicError::WorkspaceBusy(_)
                    ) =>
                {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                Err(error) => {
                    ora_warn!(run_id = %run.id, error = %error, "scheduled worktree admission failed");
                    self.finish(
                        &run,
                        Some(&worktree_task_id),
                        Some(&worktree_path),
                        ScheduledRunTransition::Fail {
                            reason: ScheduledRunFailureReason::WorktreeFailed,
                        },
                    )
                    .await;
                    return;
                }
            }
        };
        update_work.set_status("running");
        let started = match self
            .sessions
            .start(StartSessionRequest {
                workspace_id: created.task.workspace_id,
                agent_ref: run.snapshot.agent_ref.to_string(),
                model: run.snapshot.model.clone(),
            })
            .await
        {
            Ok(started) => started,
            Err(error) => {
                ora_warn!(run_id = %run.id, error = %error, "scheduled run session start failed");
                self.finish(
                    &run,
                    Some(&worktree_task_id),
                    None,
                    ScheduledRunTransition::Fail {
                        reason: ScheduledRunFailureReason::TargetUnavailable,
                    },
                )
                .await;
                return;
            }
        };
        let session_id = SessionId::new(started.session.id);
        if !transition(
            &self.runs,
            &run,
            ScheduledRunTransition::Start {
                session_id: session_id.clone(),
                worktree_path: worktree_path.clone(),
                worktree_task_id: worktree_task_id.clone(),
            },
            self.clock.now_timestamp_millis(),
        ) {
            // The run row already reached a terminal state (startup recovery won the race),
            // so the freshly provisioned worktree is discarded directly. Stop the session
            // first: the normal task cascade refuses to remove an active workspace.
            self.stop_session_quietly(&session_id).await;
            self.janitor
                .run_finished(&run, &worktree_task_id, None)
                .await;
            return;
        }
        self.events
            .try_publish(ora_contracts::AppEvent::ScheduledTask(
                ora_contracts::ScheduledTaskEvent::RunStarted {
                    task_id: run.occurrence.task_id.to_string(),
                    session_id: session_id.to_string(),
                    worktree_task_id: worktree_task_id.to_string(),
                    project_id: run.snapshot.project_id.to_string(),
                },
            ));
        let request = PromptSessionRequest {
            message_id: None,
            queued: false,
            managed_intent_id: None,
            session_id: session_id.to_string(),
            prompt: vec![ContentBlock::Text(TextContent::new(
                run.snapshot.prompt.clone(),
            ))],
            record_prompt: None,
            selected_skills: Vec::new(),
            model: None,
        };
        let mut stream = loop {
            match self.sessions.prompt(request.clone()).await {
                Ok(stream) => break stream,
                Err(error)
                    if crate::worktree_admission::is_installation_busy(error.public_error()) =>
                {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(error) => {
                    ora_warn!(run_id = %run.id, error = %error, "scheduled run prompt start failed");
                    self.stop_session_quietly(&session_id).await;
                    self.finish(
                        &run,
                        Some(&worktree_task_id),
                        Some(&worktree_path),
                        ScheduledRunTransition::Fail {
                            reason: ScheduledRunFailureReason::ExecutionError,
                        },
                    )
                    .await;
                    return;
                }
            }
        };
        let timeout = tokio::time::sleep(SCHEDULED_RUN_TIMEOUT);
        tokio::pin!(timeout);
        loop {
            tokio::select! {
                _ = &mut timeout => {
                    if let Err(error) = self.sessions.stop(StopSessionRequest {
                        session_id: session_id.to_string(),
                    }).await {
                        ora_warn!(run_id = %run.id, error = %error, "scheduled run timeout could not stop session");
                    }
                    self.finish(
                        &run,
                        Some(&worktree_task_id),
                        Some(&worktree_path),
                        ScheduledRunTransition::Fail {
                            reason: ScheduledRunFailureReason::Timeout,
                        },
                    )
                    .await;
                    return;
                }
                event = stream.recv() => match event {
                    Some(Ok(PromptSessionEvent::Completed { stop_reason, .. })) => {
                        // The prompt finished its turn, but the session stays attached and
                        // Running; stop it so the worktree cleanup path cannot hit the
                        // ActiveSession conflict on every terminal branch.
                        self.stop_session_quietly(&session_id).await;
                        let transition = scheduled_run_completion_transition(stop_reason);
                        if transition == ScheduledRunTransition::Succeed {
                            self.finish_succeeded(
                                &run,
                                &worktree_task_id,
                                &worktree_path,
                                &session_id,
                            )
                            .await;
                        } else {
                            self.finish(
                                &run,
                                Some(&worktree_task_id),
                                Some(&worktree_path),
                                transition,
                            )
                            .await;
                        }
                        return;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(error)) => {
                        ora_warn!(run_id = %run.id, error = %error, "scheduled run prompt failed");
                        self.stop_session_quietly(&session_id).await;
                        self.finish(
                            &run,
                            Some(&worktree_task_id),
                            Some(&worktree_path),
                            ScheduledRunTransition::Fail {
                                reason: ScheduledRunFailureReason::ExecutionError,
                            },
                        )
                        .await;
                        return;
                    }
                    None => {
                        self.stop_session_quietly(&session_id).await;
                        self.finish(
                            &run,
                            Some(&worktree_task_id),
                            Some(&worktree_path),
                            ScheduledRunTransition::Fail {
                                reason: ScheduledRunFailureReason::ExecutionError,
                            },
                        )
                        .await;
                        return;
                    }
                },
            }
        }
    }
}
