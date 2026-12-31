//! Arbitrate transport events, steering and inactivity without extending either deadline.
use super::*;

impl<H: AgentRuntimeHost> RuntimeActor<H> {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn next_prompt_input(
        &mut self,
        channel: &mut SessionChannel,
        input_state: &mut ActiveInputState,
        permissions: &mut crate::prompt_permissions::PromptPermissions,
        driver: &mut steering::Driver,
        liveness: &mut PromptLiveness,
        inactivity_policy: PromptInactivityPolicy,
        priority_stop: &mut Option<ActiveInput>,
    ) -> Option<ActiveInput> {
        loop {
            // At expiry, drain only the inputs already ready at the boundary. A flowing
            // queue of unrelated notifications must not postpone a timeout indefinitely.

            let input = if let Some(response) = driver.terminal() {
                Some(ActiveInput::Event(SessionEvent::Response(response)))
            } else if driver.holding_terminal() {
                // The provider already answered. Keep cancel in the command queue for idle
                // cleanup so it cannot replace that answer or consume the correlated ack.
                tokio::select! {
                    event = channel.events.recv() => match event {
                        // Apply late metadata in place. Text after the terminal belongs neither
                        // in the owner stream nor in the actor's unbounded command queue.
                        Some(SessionEvent::Update(update, _)) => {
                            channel.retain_commands(&update);
                            self.observe_session_update(&update.update);
                            continue;
                        }
                        // A permission after the prompt terminal has no active owner.
                        Some(event @ SessionEvent::Permission(_)) => {
                            tokio::select! {
                                biased;
                                _ = driver.wait() => driver.abort(),
                                () = crate::events::settle_idle_event(&channel.connection.client, event) => {}
                            }
                            continue;
                        }
                        Some(event) => Some(ActiveInput::Event(event)),
                        None => { driver.abort(); continue; }
                    },
                    _ = driver.wait() => { driver.abort(); continue; }
                }
            } else if let Some(stop) = priority_stop.take() {
                Some(stop)
            } else if let Some(deadline) = liveness.wait_deadline() {
                let boundary = input_state.boundary_deadline().unwrap_or(deadline);
                if tokio::time::Instant::now() >= boundary {
                    let next = input_state.at_wait_deadline(
                        boundary,
                        &mut channel.events,
                        &mut channel.controls,
                        &mut self.commands,
                        &self.turn_cancel,
                    );
                    if next.is_none() && boundary != deadline {
                        input_state.clear_wait_boundary();
                        continue;
                    }
                    next
                } else if self.turn_cancel.deadline().is_none()
                    && let Some(permission) = permissions.take_deferred()
                {
                    Some(ActiveInput::Event(SessionEvent::Permission(permission)))
                } else {
                    tokio::select! {
                        biased;
                        () = tokio::time::sleep_until(deadline) => continue,
                        input = input_state.recv(&mut channel.events, &mut channel.controls, &mut self.commands) => Some(input),
                        wake = driver.wait() => {
                            driver.dispatch(wake, &channel.connection.client, self.provider_session_id(), &self.turn_cancel).await;
                            if driver.sent { liveness.forbid_retry(); }
                            continue;
                        },
                    }
                }
            } else {
                tokio::select! {
                    () = liveness.wait(), if inactivity_policy == PromptInactivityPolicy::Timeout => None,
                    input = input_state.recv(&mut channel.events, &mut channel.controls, &mut self.commands) => Some(input),
                    wake = driver.wait() => {
                        driver.dispatch(wake, &channel.connection.client, self.provider_session_id(), &self.turn_cancel).await;
                        if driver.sent { liveness.forbid_retry(); }
                        continue;
                    },
                }
            };

            return input;
        }
    }
}
