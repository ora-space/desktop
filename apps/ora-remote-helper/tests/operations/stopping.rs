//! Ending commands, now or after the next login.

use ora_domain::{RemoteStop, RemoteStopRequester, SessionId};
use ora_remote_operations::{
    Availability, Operation, OperationState, Outcome, Owner, Refusal, RemovalError, UnknownOutcome,
};
use ora_remote_protocol::{CommandMode, EndStatus, RemoteProcesses, StopReason};
use pretty_assertions::assert_eq;

use crate::harness::{FOREGROUND, PATIENCE, TestResult, World, connection, owner, session};

const BY_USER: RemoteStopRequester = RemoteStopRequester::User;
const BY_AGENT: RemoteStopRequester = RemoteStopRequester::Agent;

/// The wish `by` made, confirmed or not.
fn stop(by: RemoteStopRequester, pending: bool) -> Option<RemoteStop> {
    Some(RemoteStop { by, pending })
}

fn was_stopped(operation: &Operation) -> bool {
    matches!(
        operation.outcome(),
        Some(Outcome::Stopped {
            reason: StopReason::Requested,
            ..
        })
    )
}

/// Starts a command and waits until it runs.
async fn start(world: &World, command: &str, mode: CommandMode) -> TestResult<Operation> {
    let operation = world.run(command, mode).await?;
    world
        .until(&operation.id, |now| now.state == OperationState::Started)
        .await
}

/// A command that exits at once and leaves a process running.
async fn leave_behind(world: &World, mode: CommandMode) -> TestResult<Operation> {
    let operation = world.run("sleep 60 & exit 0", mode).await?;
    world
        .until(&operation.id, |now| {
            now.outcome().is_some() && now.processes != RemoteProcesses::None
        })
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn stops_commands_and_what_they_left_behind() -> TestResult {
    let world = World::connected().await?;
    let running = start(&world, "sleep 60", CommandMode::Background).await?;
    let stopped = world
        .operations
        .stop_for_agent(&session(), &running.id)
        .await?
        .ok_or("no such operation")?;
    assert!(was_stopped(&stopped), "{stopped:?}");
    assert_eq!(stopped.stop, stop(BY_AGENT, false));
    assert!(!stopped.may_run());

    // One that ended by itself keeps its result.
    let left = leave_behind(&world, CommandMode::Background).await?;
    let stopped = world
        .operations
        .stop_for_user(&left.id, Vec::new())
        .await?
        .ok_or("no such operation")?;
    assert_eq!(
        stopped.outcome(),
        Some(&Outcome::Exited(EndStatus::Code(0)))
    );
    assert_eq!(stopped.stop, stop(BY_USER, false));
    assert_eq!(stopped.processes, RemoteProcesses::None);

    // Nothing is noted when there is nothing to stop.
    let over = world.run("true", FOREGROUND).await?;
    let over = world.until(&over.id, |now| !now.may_run()).await?;
    let same = world.operations.stop_for_user(&over.id, Vec::new()).await?;
    assert_eq!(same, Some(over.clone()));
    let other = SessionId::new("other");
    let foreign = world.operations.stop_for_agent(&other, &over.id).await?;
    assert_eq!(foreign, None);
    Ok(())
}

/// A command that was wanted to stop before the server had it still ends.
#[tokio::test(flavor = "multi_thread")]
async fn stops_a_command_that_is_being_sent() -> TestResult {
    let world = World::connected().await?;
    world.deafen()?;
    let command = world.run("sleep 60", CommandMode::Background).await?;
    let waiting = world
        .operations
        .stop_for_user(&command.id, Vec::new())
        .await?
        .ok_or("no such operation")?;
    assert_eq!(waiting.stop, stop(BY_USER, true));
    world.listen_again()?;
    let stopped = world.until(&command.id, |now| !now.may_run()).await?;
    assert!(was_stopped(&stopped), "{stopped:?}");
    assert_eq!(stopped.stop, stop(BY_USER, false));
    Ok(())
}

/// The wish outlives lost connections and Ora itself. The user's outweighs the agent's.
#[tokio::test(flavor = "multi_thread")]
async fn stops_after_the_next_login() -> TestResult {
    let mut world = World::connected().await?;
    let running = start(&world, "sleep 60", CommandMode::Background).await?;
    let ending = start(
        &world,
        "sleep 60 & until [ -e go ]; do sleep 0.05; done; exit 6",
        CommandMode::Background,
    )
    .await?;
    let untouched = start(&world, "sleep 60", CommandMode::Background).await?;
    world.go_offline().await?;
    for command in [&running, &ending] {
        world
            .operations
            .stop_for_user(&command.id, Vec::new())
            .await?;
        let waiting = world
            .operations
            .stop_for_agent(&session(), &command.id)
            .await?
            .ok_or("no such operation")?;
        assert_eq!(
            (&waiting.state, waiting.stop),
            (&OperationState::Started, stop(BY_USER, true))
        );
    }
    std::fs::write(world.project()?.join("go"), "")?;
    let result = world.server_record()?.join("ops").join(ending.id.as_str());
    let has_ended = async {
        while !result.join("result.json").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(PATIENCE, has_ended).await?;

    world.restart().await?;
    world.connect().await?;
    let is_confirmed = |now: &Operation| now.stop == stop(BY_USER, false);
    let stopped = world.until(&running.id, is_confirmed).await?;
    assert!(was_stopped(&stopped), "{stopped:?}");
    // It ended by itself before it could be stopped. Only its leftovers were ended.
    let ended = world.until(&ending.id, is_confirmed).await?;
    assert_eq!(ended.outcome(), Some(&Outcome::Exited(EndStatus::Code(6))));
    assert_eq!(ended.processes, RemoteProcesses::None);
    let untouched = world.get(&untouched.id).await?;
    assert_eq!(untouched.state, OperationState::Started);
    Ok(())
}

/// Without the server's record there is nothing to stop any more, and no wish is left waiting.
#[tokio::test(flavor = "multi_thread")]
async fn gives_up_a_stop_without_a_record() -> TestResult {
    let mut world = World::connected().await?;
    let command = start(&world, "sleep 60", CommandMode::Background).await?;
    world.go_offline().await?;
    world
        .operations
        .stop_for_user(&command.id, Vec::new())
        .await?;
    std::fs::remove_dir_all(world.server_record()?)?;
    world.connect().await?;
    let operation = world.get(&command.id).await?;
    assert_eq!(
        operation.outcome(),
        Some(&Outcome::Unknown(UnknownOutcome::RecordsLost))
    );
    assert_eq!(operation.stop, stop(BY_USER, false));
    Ok(())
}

/// The same result whether the turn is stopped with or without a connection.
#[tokio::test(flavor = "multi_thread")]
async fn stops_a_turn() -> TestResult {
    for is_offline in [false, true] {
        let mut world = World::connected().await?;
        let foreground = start(&world, "sleep 60", FOREGROUND).await?;
        let left = leave_behind(&world, FOREGROUND).await?;
        let background = start(&world, "sleep 60", CommandMode::Background).await?;
        let later = Owner {
            turn: "turn-2".to_owned(),
            ..owner()
        };
        let request = world.command("sleep 60", FOREGROUND)?;
        let later_command = world.operations.run(&later, request).await?;
        world
            .until(&later_command.id, |now| {
                now.state == OperationState::Started
            })
            .await?;
        if is_offline {
            world.go_offline().await?;
        }
        let affected = world.operations.stop_turn(&session(), "turn-1").await?;
        let affected: Vec<_> = affected.into_iter().map(|operation| operation.id).collect();
        assert_eq!(affected, [foreground.id.clone(), left.id.clone()]);
        if is_offline {
            world.connect().await?;
        }

        let stopped = world.until(&foreground.id, |now| !now.may_run()).await?;
        assert!(was_stopped(&stopped), "{stopped:?}");
        let left = world.until(&left.id, |now| !now.may_run()).await?;
        assert_eq!(left.outcome(), Some(&Outcome::Exited(EndStatus::Code(0))));
        for command in [&background, &later_command] {
            let now = world.get(&command.id).await?;
            assert_eq!((now.state, now.stop), (OperationState::Started, None));
        }

        // A call of the stopped turn that was still on its way.
        let request = world.command("true", FOREGROUND)?;
        assert_eq!(
            world.operations.run(&owner(), request.clone()).await,
            Err(Refusal::TurnStopped)
        );
        world.operations.run(&later, request).await?;
    }
    Ok(())
}

/// Deleting sessions ends their commands, sooner or later, and nothing else.
#[tokio::test(flavor = "multi_thread")]
async fn ends_what_deleted_sessions_started() -> TestResult {
    for is_offline in [false, true] {
        let mut world = World::connected().await?;
        let command = "echo $$ > pid; exec sleep 60";
        start(&world, command, CommandMode::Background).await?;
        let kept = Owner {
            session: SessionId::new("kept"),
            ..owner()
        };
        let request = world.command("sleep 60", CommandMode::Background)?;
        let kept_command = world.operations.run(&kept, request.clone()).await?;
        let mut events = world.operations.subscribe();
        let kept_started = async {
            while world
                .operations
                .get(&kept.session, &kept_command.id)
                .await?
                .map(|now| now.state)
                != Some(OperationState::Started)
            {
                events.recv().await?;
            }
            TestResult::Ok(())
        };
        tokio::time::timeout(PATIENCE, kept_started).await??;
        if is_offline {
            world.go_offline().await?;
        }
        let running = world.operations.discard_sessions(&[session()]).await?;
        assert_eq!(running.len(), 1);
        assert_eq!(
            world.operations.run(&owner(), request).await,
            Err(Refusal::SessionDeleted)
        );
        if is_offline {
            // The wish does not depend on the session or on this run of Ora.
            world.restart().await?;
            world.connect().await?;
        }
        let mut events = world.operations.subscribe();
        while !world.operations.list(&session()).await?.is_empty() {
            let _ = tokio::time::timeout(std::time::Duration::from_millis(50), events.recv()).await;
        }
        let left = world.operations.unfinished(&connection()).await?;
        let left: Vec<_> = left.into_iter().map(|operation| operation.id).collect();
        assert_eq!(left, [kept_command.id]);
        let pid = std::fs::read_to_string(world.project()?.join("pid"))?;
        let process = std::path::Path::new("/proc").join(pid.trim());
        assert!(!process.exists(), "the deleted session's command runs");
    }
    Ok(())
}

/// Everything ends before the server's files are removed.
#[tokio::test(flavor = "multi_thread")]
async fn removes_a_connection_from_the_server() -> TestResult {
    let mut world = World::connected().await?;
    start(&world, "sleep 60", CommandMode::Background).await?;
    world.operations.remove_from_server(&connection()).await?;
    assert!(!world.server_record()?.exists());
    world.operations.forget_connection(&connection()).await?;
    assert_eq!(world.operations.list(&session()).await?, []);

    world.go_offline().await?;
    assert_eq!(
        world.operations.remove_from_server(&connection()).await,
        Err(RemovalError::Unavailable(Availability::Disconnected))
    );
    Ok(())
}

/// The server cannot read what it recorded of a command, but still finds and ends it. The wish made
/// without a connection is kept until then, and a connection can still be deleted.
#[tokio::test(flavor = "multi_thread")]
async fn stops_a_command_without_a_readable_record() -> TestResult {
    let mut world = World::connected().await?;
    let command = "echo $$ > pid; exec sleep 60";
    let wanted = start(&world, command, CommandMode::Background).await?;
    let other = start(&world, "sleep 60", CommandMode::Background).await?;
    let pid = world.project()?.join("pid");
    let has_begun = async {
        while !std::fs::read_to_string(&pid).is_ok_and(|text| text.ends_with('\n')) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(PATIENCE, has_begun).await?;
    let process = std::path::Path::new("/proc").join(std::fs::read_to_string(&pid)?.trim());
    world.go_offline().await?;
    world
        .operations
        .stop_for_user(&wanted.id, Vec::new())
        .await?;
    world.damage(&wanted.id)?;
    world.damage(&other.id)?;
    assert!(process.exists());
    world.connect().await?;
    let stopped = world.until(&wanted.id, |now| !now.may_run()).await?;
    assert!(stopped.is_unknown(), "{stopped:?}");
    assert_eq!(stopped.stop, stop(BY_USER, false));
    assert!(!process.exists());

    let left = world.get(&other.id).await?;
    assert!(left.is_unknown() && left.may_run(), "{left:?}");
    world.operations.remove_from_server(&connection()).await?;
    let left = world.get(&other.id).await?;
    assert_eq!((left.may_run(), left.stop), (false, stop(BY_USER, false)));
    assert!(!world.server_record()?.exists());
    Ok(())
}

/// Without its supervisor nobody can prove how a command ends, and a stop does not change that.
#[tokio::test(flavor = "multi_thread")]
async fn ends_what_is_left_of_an_unknown_command() -> TestResult {
    let world = World::connected().await?;
    let command = start(&world, "sleep 60", CommandMode::Background).await?;
    let record = world.server_record()?.join("ops").join(command.id.as_str());
    let supervisor: serde_json::Value =
        serde_json::from_slice(&std::fs::read(record.join("supervisor.json"))?)?;
    let pid = supervisor["pid"].as_i64().ok_or("no process id")?;
    let pid = rustix::process::Pid::from_raw(i32::try_from(pid)?).ok_or("no process id")?;
    rustix::process::kill_process(pid, rustix::process::Signal::KILL)?;

    let is_unknown = async {
        loop {
            // Nobody announces it, but asking tells.
            world.operations.refresh(&connection()).await;
            let now = world.get(&command.id).await?;
            if now.is_unknown() {
                return TestResult::Ok(now);
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    let unknown = tokio::time::timeout(PATIENCE, is_unknown).await??;
    assert!(unknown.may_run(), "{unknown:?}");
    let stopped = world
        .operations
        .stop_for_user(&command.id, Vec::new())
        .await?
        .ok_or("no such operation")?;
    assert_eq!(stopped.state, unknown.state);
    assert_eq!(stopped.processes, RemoteProcesses::None);
    assert_eq!(stopped.stop, stop(BY_USER, false));
    Ok(())
}

/// Both sides lost their record: Ora its data, the server the description of a running command. It
/// is still listed, and only the user can stop it.
#[tokio::test(flavor = "multi_thread")]
async fn stops_a_command_nobody_has_a_record_of() -> TestResult {
    let mut world = World::connected().await?;
    let command = start(&world, "exec sleep 60", CommandMode::Background).await?;
    let over = world.run("true", CommandMode::Background).await?;
    world.finish(&over.id).await?;
    world.acknowledged(&over.id).await?;
    world.forget_everything().await?;
    world.damage(&command.id)?;
    world.damage(&over.id)?;
    world.connect().await?;
    let unfinished = world.operations.unfinished(&connection()).await?;
    let [found] = unfinished.as_slice() else {
        return Err(format!("not one operation: {unfinished:?}").into());
    };
    assert_eq!((&found.id, &found.session), (&command.id, &None));
    assert!(found.is_unknown(), "{found:?}");
    let RemoteProcesses::Supervised(processes) = &found.processes else {
        return Err(format!("not supervised: {found:?}").into());
    };
    let [process] = processes.as_slice() else {
        return Err(format!("not one process: {processes:?}").into());
    };
    assert_eq!(process.command_line, "sleep 60");
    // No agent has to be told of it before it may go on.
    assert_eq!(world.operations.untold_unknown(&connection()).await?, []);

    let stopped = world
        .operations
        .stop_for_user(&command.id, Vec::new())
        .await?
        .ok_or("no such operation")?;
    assert_eq!(
        (stopped.may_run(), stopped.stop),
        (false, stop(BY_USER, false))
    );
    let process = std::path::Path::new("/proc").join(process.process.pid.to_string());
    assert!(!process.exists());
    assert_eq!(world.operations.unfinished(&connection()).await?, []);
    Ok(())
}
