//! What a login finds out about the operations of earlier ones.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use ora_domain::{RemoteOperation, RemoteOperationId, RemoteOperationPhase, SessionId};
use ora_remote_operations::{
    Availability, NotExecuted, Operation, OperationEvent, OperationState, Outcome, Output,
    OutputWanted, Owner, Refusal, UnknownOutcome,
};
use ora_remote_protocol::{CommandMode, EndStatus, OperationId};
use pretty_assertions::assert_eq;

use crate::harness::{FOREGROUND, PATIENCE, TestResult, World, connection, owner, session};

const NEVER_ARRIVED: Outcome = Outcome::NotExecuted(NotExecuted::NeverArrived);
const RECORDS_LOST: Outcome = Outcome::Unknown(UnknownOutcome::RecordsLost);

/// Asks for a new file and returns once that is recorded.
async fn write(world: &World, name: &str) -> TestResult<Operation> {
    let request = world.new_file(name, "content\n")?;
    Ok(world.operations.write(&owner(), request).await?)
}

fn copy(from: &Path, to: &Path) -> TestResult {
    let status = Command::new("cp").arg("-a").arg(from).arg(to).status()?;
    if status.success() {
        Ok(())
    } else {
        Err("cp failed".into())
    }
}

/// Waits until a file exists.
async fn appears(file: &Path) -> TestResult {
    let exists = async {
        while !file.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    Ok(tokio::time::timeout(PATIENCE, exists).await?)
}

/// Puts an earlier copy in the place of the server's record.
fn put_back(world: &World, copy_of_record: &Path) -> TestResult {
    std::fs::remove_dir_all(world.server_record()?)?;
    copy(copy_of_record, &world.server_record()?)
}

/// Recorded and sent, but never read by the server.
#[tokio::test(flavor = "multi_thread")]
async fn proves_that_a_request_never_arrived() -> TestResult {
    let mut world = World::connected().await?;
    world.deafen()?;
    let operation = world.touch_unheard("a.txt").await?;
    world.lose_connection().await?;
    assert_eq!(
        world.get(&operation.id).await?.state,
        OperationState::Dispatched
    );
    world.connect().await?;
    let operation = world.get(&operation.id).await?;
    assert_eq!(operation.outcome(), Some(&NEVER_ARRIVED));
    assert!(!world.project()?.join("a.txt").exists());
    // Its absence is proof, so the agent may go on right away.
    world.run("true", FOREGROUND).await?;
    Ok(())
}

/// Ora ends right after sending.
#[tokio::test(flavor = "multi_thread")]
async fn looks_up_operations_after_a_restart() -> TestResult {
    let mut world = World::connected().await?;
    let command = world
        .run("echo done; sleep 0.5; exit 4", FOREGROUND)
        .await?;
    world
        .until(&command.id, |now| now.state == OperationState::Started)
        .await?;
    world.deafen()?;
    let unheard = world.touch_unheard("a.txt").await?;
    world.restart().await?;
    tokio::time::sleep(Duration::from_millis(700)).await;
    world.connect().await?;
    assert_eq!(
        world.get(&unheard.id).await?.outcome(),
        Some(&NEVER_ARRIVED)
    );
    // It ended while Ora was not running, with its own result.
    let done = world.finish(&command.id).await?;
    assert_eq!(
        done.operation.outcome(),
        Some(&Outcome::Exited(EndStatus::Code(4)))
    );
    assert!(matches!(done.output, Output::Kept { .. }));
    Ok(())
}

/// The write is done, but the reply is lost. The changed lines still reach Ora.
#[tokio::test(flavor = "multi_thread")]
async fn fetches_the_outcome_of_a_finished_write() -> TestResult {
    let mut world = World::new()?;
    world
        .log_in(&[("ORA_REMOTE_HELPER_FAULT", "change-finished:kill")])
        .await?;
    world.ready().await?;
    let operation = write(&world, "a.txt").await?;
    world.die().await?;
    world.connect().await?;
    let operation = world.get(&operation.id).await?;
    let Some(Outcome::Written(receipt)) = operation.outcome() else {
        return Err(format!("not written: {operation:?}").into());
    };
    let change = receipt.change.as_ref().ok_or("the change is missing")?;
    assert_eq!(change.added, "content\n");
    Ok(())
}

/// Registered but provably not begun.
#[tokio::test(flavor = "multi_thread")]
async fn accepts_the_proof_that_nothing_began() -> TestResult {
    for (fault, is_command) in [
        ("change-registered:kill", false),
        ("command-registered:kill", true),
    ] {
        let mut world = World::new()?;
        world.log_in(&[("ORA_REMOTE_HELPER_FAULT", fault)]).await?;
        world.ready().await?;
        let operation = if is_command {
            world.run("touch ran", FOREGROUND).await?
        } else {
            write(&world, "ran").await?
        };
        world.die().await?;
        world.connect().await?;
        let operation = world.get(&operation.id).await?;
        assert!(
            matches!(
                operation.outcome(),
                Some(Outcome::NotExecuted(NotExecuted::Refused(_)))
            ),
            "{fault}: {operation:?}"
        );
        assert!(!world.project()?.join("ran").exists());
    }
    Ok(())
}

/// Running commands are neither ended nor started again, and can be waited for as before.
#[tokio::test(flavor = "multi_thread")]
async fn picks_up_running_commands() -> TestResult {
    let mut world = World::connected().await?;
    let command = world
        .run(
            "echo x >> started; until [ -e go ]; do sleep 0.05; done; exit 5",
            CommandMode::Background,
        )
        .await?;
    world
        .until(&command.id, |now| now.state == OperationState::Started)
        .await?;
    for _ in 0..2 {
        world.lose_connection().await?;
        world.connect().await?;
        let state = world.get(&command.id).await?.state;
        assert_eq!(state, OperationState::Started);
    }
    std::fs::write(world.project()?.join("go"), "")?;
    // Announced by the new helper.
    let over = world.until(&command.id, |now| !now.may_run()).await?;
    assert_eq!(over.outcome(), Some(&Outcome::Exited(EndStatus::Code(5))));
    let started = std::fs::read_to_string(world.project()?.join("started"))?;
    assert_eq!(started, "x\n");
    Ok(())
}

/// The outcome is saved, but the server does not know that it is.
#[tokio::test(flavor = "multi_thread")]
async fn acknowledges_again() -> TestResult {
    let mut world = World::connected().await?;
    let command = world
        .run("until [ -e go ]; do sleep 0.05; done", FOREGROUND)
        .await?;
    world
        .until(&command.id, |now| now.state == OperationState::Started)
        .await?;
    world.lose_connection().await?;
    // This helper dies of the acknowledgement of the finished command.
    world
        .log_in(&[("ORA_REMOTE_HELPER_FAULT", "operation-acknowledged:kill")])
        .await?;
    world.ready().await?;
    std::fs::write(world.project()?.join("go"), "")?;
    world.die().await?;
    let outcome = Outcome::Exited(EndStatus::Code(0));
    assert_eq!(world.get(&command.id).await?.outcome(), Some(&outcome));
    let acknowledged = world
        .server_record()?
        .join("ops")
        .join(command.id.as_str())
        .join("acknowledged.json");
    // It ended before it could answer. Take away its note too, as if it had never been told.
    std::fs::remove_file(&acknowledged)?;
    world.connect().await?;
    assert_eq!(world.get(&command.id).await?.outcome(), Some(&outcome));
    appears(&acknowledged).await
}

/// An unreadable record means that nobody can know, and holds up nothing else.
#[tokio::test(flavor = "multi_thread")]
async fn takes_a_damaged_record_as_unknown() -> TestResult {
    let mut world = World::connected().await?;
    let damaged = world.run("sleep 60", CommandMode::Background).await?;
    let intact = world.run("sleep 60", CommandMode::Background).await?;
    for command in [&damaged, &intact] {
        world
            .until(&command.id, |now| now.state == OperationState::Started)
            .await?;
    }
    world.lose_connection().await?;
    world.damage(&damaged.id)?;
    let mut events = world.operations.subscribe();
    world.log_in(&[]).await?;
    assert_eq!(World::checked(&mut events).await?, [damaged.id.clone()]);
    // Whoever hears of it can go on at once.
    assert_eq!(
        world.operations.availability(&connection()),
        Availability::Ready
    );
    let operation = world.get(&damaged.id).await?;
    assert!(
        matches!(
            operation.outcome(),
            Some(Outcome::Unknown(UnknownOutcome::RecordDamaged { .. }))
        ),
        "{operation:?}"
    );
    assert_eq!(world.get(&intact.id).await?.state, OperationState::Started);
    // It still runs, and is not taken for over.
    let mut running: Vec<_> = world
        .operations
        .unfinished(&connection())
        .await?
        .into_iter()
        .map(|operation| operation.id)
        .collect();
    running.sort();
    let mut expected = [damaged.id, intact.id];
    expected.sort();
    assert_eq!(running, expected);
    Ok(())
}

/// Every login tells again what no agent knows, since the event may have been missed.
#[tokio::test(flavor = "multi_thread")]
async fn announces_unknown_outcomes_until_they_are_told() -> TestResult {
    let mut world = World::connected().await?;
    let command = world.run("sleep 60", CommandMode::Background).await?;
    world
        .until(&command.id, |now| now.state == OperationState::Started)
        .await?;
    world.lose_connection().await?;
    world.damage(&command.id)?;
    world.connect().await?;
    for is_told in [false, true] {
        if is_told {
            let ids = [command.id.clone()];
            world.operations.mark_told(&session(), &ids).await?;
        }
        world.restart().await?;
        let mut events = world.operations.subscribe();
        world.log_in(&[]).await?;
        let unknown = World::checked(&mut events).await?;
        assert_eq!(unknown.contains(&command.id), !is_told);
        let listed = world.operations.untold_unknown(&connection()).await?;
        assert_eq!(listed.is_empty(), is_told);
    }
    Ok(())
}

/// Puts a directory in the place of a file, which makes reading it fail for now.
fn block(file: &Path) -> TestResult {
    std::fs::rename(file, file.with_extension("aside"))?;
    Ok(std::fs::create_dir(file)?)
}

/// The check is repeated while one record cannot be read. If that passes, nothing is lost, and if
/// it does not, only that operation stays unknown.
#[tokio::test(flavor = "multi_thread")]
async fn repeats_a_failed_check() -> TestResult {
    for passes in [true, false] {
        let mut world = World::connected().await?;
        let blocked = world.run("sleep 60", CommandMode::Background).await?;
        let other = world.run("sleep 60", CommandMode::Background).await?;
        for command in [&blocked, &other] {
            world
                .until(&command.id, |now| now.state == OperationState::Started)
                .await?;
        }
        world.lose_connection().await?;
        let file = world.server_operation(&blocked.id)?.join("spec.json");
        block(&file)?;
        let mut events = world.operations.subscribe();
        world.log_in(&[]).await?;
        let problem = loop {
            match tokio::time::timeout(PATIENCE, events.recv()).await?? {
                OperationEvent::CheckFailed { problem, .. } => break problem,
                OperationEvent::Checked { .. } => return Err("the check succeeded".into()),
                OperationEvent::Changed { .. } => {}
            }
        };
        assert!(problem.contains(blocked.id.as_str()), "{problem}");
        assert_eq!(
            world.operations.availability(&connection()),
            Availability::CheckFailing(problem)
        );
        assert_eq!(world.get(&blocked.id).await?.state, OperationState::Started);
        if passes {
            std::fs::remove_dir(&file)?;
            std::fs::rename(file.with_extension("aside"), &file)?;
        }
        let unknown = World::checked(&mut events).await?;
        let now = world.get(&blocked.id).await?;
        assert!(now.may_run());
        assert_eq!(now.is_unknown(), !passes);
        assert_eq!(unknown.is_empty(), passes);
        assert_eq!(world.get(&other.id).await?.state, OperationState::Started);
    }
    Ok(())
}

/// Recorded, but Ora ended before it sent anything. The connection breaks once more during the
/// check, which decides nothing.
#[tokio::test(flavor = "multi_thread")]
async fn looks_up_what_was_never_sent() -> TestResult {
    let mut world = World::connected().await?;
    let command = world.run("true", FOREGROUND).await?;
    world.finish(&command.id).await?;
    let id = OperationId::new("never-sent")?;
    let sent = world
        .stored
        .find(&RemoteOperationId::new(command.id.as_str()))?
        .ok_or("no such operation")?;
    world.lose_connection().await?;
    world.stored.insert(&RemoteOperation {
        id: RemoteOperationId::new(id.as_str()),
        registration: None,
        phase: RemoteOperationPhase::Dispatched,
        outcome: None,
        processes: None,
        acknowledged: false,
        finished_at: None,
        ..sent
    })?;
    world.restart().await?;

    world.log_in_deaf().await?;
    let checking = async {
        while world.operations.availability(&connection()) != Availability::Checking {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(PATIENCE, checking).await?;
    world.go_offline().await?;
    assert_eq!(world.get(&id).await?.state, OperationState::Dispatched);

    for _ in 0..2 {
        world.connect().await?;
        assert_eq!(world.get(&id).await?.outcome(), Some(&NEVER_ARRIVED));
        world.lose_connection().await?;
    }
    Ok(())
}

/// Nobody finds out what happened, until then nothing new is done for this session.
#[tokio::test(flavor = "multi_thread")]
async fn holds_the_session_until_its_agent_knows() -> TestResult {
    let mut world = World::connected().await?;
    let command = world.run("sleep 60", CommandMode::Background).await?;
    world
        .until(&command.id, |now| now.state == OperationState::Started)
        .await?;
    world.lose_connection().await?;
    std::fs::remove_dir_all(world.server_record()?)?;
    world.connect().await?;
    let unknown = world.get(&command.id).await?;
    assert_eq!(unknown.outcome(), Some(&RECORDS_LOST));

    let request = world.new_file("a.txt", "")?;
    assert_eq!(
        world.operations.write(&owner(), request.clone()).await,
        Err(Refusal::UnknownOutcomes(vec![unknown]))
    );
    let other = Owner {
        session: SessionId::new("other"),
        ..owner()
    };
    let elsewhere = world.new_file("b.txt", "")?;
    world.operations.write(&other, elsewhere).await?;
    // Only its own session can say that its agent knows.
    let ids = [command.id];
    world.operations.mark_told(&other.session, &ids).await?;
    assert!(
        world
            .operations
            .write(&owner(), request.clone())
            .await
            .is_err()
    );
    world.operations.mark_told(&session(), &ids).await?;
    world.operations.write(&owner(), request.clone()).await?;
    // Another agent has to be told as well.
    world.operations.forget_context(&session()).await?;
    let refusal = world.operations.write(&owner(), request).await;
    assert!(matches!(refusal, Err(Refusal::UnknownOutcomes(_))));
    Ok(())
}

/// The server's record was restored from before the operation. An outcome Ora has stays.
#[tokio::test(flavor = "multi_thread")]
async fn notices_a_record_from_an_earlier_login() -> TestResult {
    let mut world = World::connected().await?;
    world.lose_connection().await?;
    let backup = world.home()?.join("backup");
    copy(&world.server_record()?, &backup)?;

    world
        .log_in(&[("ORA_REMOTE_HELPER_FAULT", "command-started:kill")])
        .await?;
    world.ready().await?;
    let known = write(&world, "a.txt").await?;
    let known = world.finish(&known.id).await?.operation;
    let lost = world.run("touch ran", FOREGROUND).await?;
    world.die().await?;
    put_back(&world, &backup)?;

    // The reply to the first login is lost, which must not hide what happened.
    let epoch = world.epoch();
    world.log_in(&[]).await?;
    world.lose_connection().await?;
    world.set_epoch(epoch);
    world.restart().await?;
    world.connect().await?;
    assert_eq!(world.get(&lost.id).await?.outcome(), Some(&RECORDS_LOST));
    assert_eq!(world.get(&known.id).await?, known);
    Ok(())
}

/// The copy was made between the registration of a command and its start, so the next helper takes
/// it for one that never began. Ora knows better.
#[tokio::test(flavor = "multi_thread")]
async fn notices_a_record_that_denies_a_start() -> TestResult {
    let mut world = World::new()?;
    let registered = world.home()?.join("registered");
    let fault = format!("command-registered:pause:{}", registered.display());
    world.log_in(&[("ORA_REMOTE_HELPER_FAULT", &fault)]).await?;
    world.ready().await?;
    let command = world
        .run("until [ -e go ]; do sleep 0.05; done", FOREGROUND)
        .await?;
    appears(&registered).await?;
    let backup = world.home()?.join("backup");
    copy(&world.server_record()?, &backup)?;
    std::fs::remove_file(&registered)?;
    world
        .until(&command.id, |now| now.state == OperationState::Started)
        .await?;
    world.lose_connection().await?;
    put_back(&world, &backup)?;
    world.connect().await?;
    std::fs::write(world.project()?.join("go"), "")?;
    assert_eq!(world.get(&command.id).await?.outcome(), Some(&RECORDS_LOST));
    Ok(())
}

/// The same within one login, where the epoch says nothing. Afterwards the record counts again.
#[tokio::test(flavor = "multi_thread")]
async fn notices_a_record_from_earlier_in_the_same_login() -> TestResult {
    let mut world = World::connected().await?;
    let first = write(&world, "first").await?;
    world.finish(&first.id).await?;
    // Until then the server still changes the files that are copied.
    world.acknowledged(&first.id).await?;
    let backup = world.home()?.join("backup");
    copy(&world.server_record()?, &backup)?;
    for name in ["second", "third"] {
        let operation = write(&world, name).await?;
        world.finish(&operation.id).await?;
    }
    world.deafen()?;
    let lost = world.touch_unheard("lost").await?;
    world.lose_connection().await?;
    put_back(&world, &backup)?;
    world.connect().await?;
    assert_eq!(world.get(&lost.id).await?.outcome(), Some(&RECORDS_LOST));

    world.operations.mark_told(&session(), &[lost.id]).await?;
    world.deafen()?;
    let next = world.touch_unheard("next").await?;
    world.lose_connection().await?;
    world.connect().await?;
    assert_eq!(world.get(&next.id).await?.outcome(), Some(&NEVER_ARRIVED));
    Ok(())
}

/// Two requests overtake each other: the command came first but is registered after the write. The
/// copy is from in between, so it has the write and lacks the command.
#[tokio::test(flavor = "multi_thread")]
async fn notices_a_record_from_between_two_registrations() -> TestResult {
    let mut world = World::new()?;
    let received = world.home()?.join("received");
    let fault = format!("command-specified:pause:{}", received.display());
    world.log_in(&[("ORA_REMOTE_HELPER_FAULT", &fault)]).await?;
    world.ready().await?;
    let command = world.run("true", FOREGROUND).await?;
    appears(&received).await?;
    let earlier = write(&world, "a.txt").await?;
    world.finish(&earlier.id).await?;
    world.acknowledged(&earlier.id).await?;
    let backup = world.home()?.join("backup");
    copy(&world.server_record()?, &backup)?;
    std::fs::remove_file(&received)?;
    world.finish(&command.id).await?;
    world.acknowledged(&command.id).await?;
    world.deafen()?;
    let lost = world.touch_unheard("lost").await?;
    world.lose_connection().await?;
    put_back(&world, &backup)?;
    world.connect().await?;
    assert_eq!(world.get(&lost.id).await?.outcome(), Some(&RECORDS_LOST));
    Ok(())
}

/// An operation that ended after the copy was made is listed again with an older state. That must
/// not make the record look incomplete at every later login.
#[tokio::test(flavor = "multi_thread")]
async fn counts_on_a_record_again_after_it_went_back() -> TestResult {
    let mut world = World::connected().await?;
    let command = world
        .run("until [ -e go ]; do sleep 0.05; done; exit 5", FOREGROUND)
        .await?;
    world
        .until(&command.id, |now| now.state == OperationState::Started)
        .await?;
    let backup = world.home()?.join("backup");
    copy(&world.server_record()?, &backup)?;
    std::fs::write(world.project()?.join("go"), "")?;
    let known = world.finish(&command.id).await?.operation;
    assert_eq!(known.outcome(), Some(&Outcome::Exited(EndStatus::Code(5))));
    world.deafen()?;
    let lost = world.touch_unheard("lost").await?;
    world.lose_connection().await?;
    put_back(&world, &backup)?;
    world.connect().await?;
    assert_eq!(world.get(&lost.id).await?.outcome(), Some(&RECORDS_LOST));
    world.operations.mark_told(&session(), &[lost.id]).await?;

    for name in ["second", "third", "fourth"] {
        world.deafen()?;
        let next = world.touch_unheard(name).await?;
        world.lose_connection().await?;
        world.connect().await?;
        assert_eq!(
            world.get(&next.id).await?.outcome(),
            Some(&NEVER_ARRIVED),
            "{name}"
        );
    }
    assert_eq!(world.get(&command.id).await?.outcome(), known.outcome());
    // The server was told again that the outcome is saved, so it stops listing the operation.
    let noted = world
        .server_operation(&command.id)?
        .join("acknowledged.json");
    appears(&noted).await
}

/// During the check nothing new begins, and what was refused is not done later either.
#[tokio::test(flavor = "multi_thread")]
async fn accepts_nothing_during_the_check() -> TestResult {
    let mut world = World::connected().await?;
    let command = world.run("sleep 60", CommandMode::Background).await?;
    world
        .until(&command.id, |now| now.state == OperationState::Started)
        .await?;
    world.lose_connection().await?;
    world.log_in_deaf().await?;
    let checking = async {
        while world.operations.availability(&connection()) != Availability::Checking {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(PATIENCE, checking).await?;
    let request = world.new_file("a.txt", "")?;
    assert_eq!(
        world.operations.write(&owner(), request).await,
        Err(Refusal::Unavailable(Availability::Checking))
    );
    // Waiting returns at once with what is known.
    let session = session();
    let progress = world
        .operations
        .wait(&session, &command.id, PATIENCE, OutputWanted::default());
    let progress = tokio::time::timeout(Duration::from_secs(5), progress)
        .await??
        .ok_or("no such operation")?;
    assert_eq!(progress.output, Output::Unreachable(Availability::Checking));
    world.listen_again()?;
    world.ready().await?;
    assert!(!world.project()?.join("a.txt").exists());
    assert_eq!(world.operations.list(&session).await?.len(), 1);
    Ok(())
}

/// Another login takes over while the previous helper is still at work.
#[tokio::test(flavor = "multi_thread")]
async fn follows_a_takeover() -> TestResult {
    let mut world = World::connected().await?;
    let running = world.run("sleep 60", CommandMode::Background).await?;
    world
        .until(&running.id, |now| now.state == OperationState::Started)
        .await?;
    world.deafen()?;
    let mut operations = Vec::<OperationId>::new();
    for name in ["a", "b"] {
        operations.push(world.touch_unheard(name).await?.id);
    }
    // The old stream is still open, so Ora goes straight from one to the other.
    let previous = world.keep_helper();
    world.connect().await?;
    drop(previous);
    for id in &operations {
        assert_eq!(world.get(id).await?.outcome(), Some(&NEVER_ARRIVED));
    }
    assert_eq!(world.get(&running.id).await?.state, OperationState::Started);
    Ok(())
}

/// Ora cannot store what the check found out. Nobody hears of any of it until all of it is stored.
#[tokio::test(flavor = "multi_thread")]
async fn announces_only_what_is_stored() -> TestResult {
    let mut world = World::connected().await?;
    let command = world.run("sleep 60", CommandMode::Background).await?;
    world
        .until(&command.id, |now| now.state == OperationState::Started)
        .await?;
    world.forget_everything().await?;
    world.alter_database(
        "CREATE TRIGGER full BEFORE UPDATE ON remote_operations
         BEGIN SELECT RAISE(ABORT, 'injected'); END",
    )?;
    let mut events = world.operations.subscribe();
    world.log_in(&[]).await?;
    let event = tokio::time::timeout(PATIENCE, events.recv()).await??;
    assert!(
        matches!(&event, OperationEvent::CheckFailed { problem, .. } if problem.contains("injected")),
        "{event:?}"
    );
    assert_eq!(world.stored.open(&connection())?, []);

    world.alter_database("DROP TRIGGER full")?;
    let mut changed = Vec::new();
    loop {
        match tokio::time::timeout(PATIENCE, events.recv()).await?? {
            OperationEvent::Changed { operation, .. } => changed.push(operation),
            OperationEvent::Checked { .. } => break,
            OperationEvent::CheckFailed { .. } => {}
        }
    }
    assert_eq!(changed, [command.id]);
    Ok(())
}

/// Ora's own data is older than the server's record.
#[tokio::test(flavor = "multi_thread")]
async fn adopts_operations_it_has_no_record_of() -> TestResult {
    let mut world = World::connected().await?;
    let command = world.run("sleep 60", CommandMode::Background).await?;
    world
        .until(&command.id, |now| now.state == OperationState::Started)
        .await?;
    world.forget_everything().await?;
    assert_eq!(world.operations.unfinished(&connection()).await?, []);
    world.connect().await?;
    let [found] = world
        .operations
        .unfinished(&connection())
        .await?
        .try_into()
        .map_err(|found| format!("not one operation: {found:?}"))?;
    assert_eq!(
        (&found.id, &found.session, &found.state, &found.subject),
        (
            &command.id,
            &None,
            &OperationState::Started,
            &command.subject
        )
    );
    Ok(())
}

/// The description of the start is lost while the command runs. That does not prove that it never
/// began, and says nothing about other operations.
#[tokio::test(flavor = "multi_thread")]
async fn does_not_take_a_lost_start_for_none() -> TestResult {
    let mut world = World::connected().await?;
    let command = world.run("sleep 60", CommandMode::Background).await?;
    world
        .until(&command.id, |now| now.state == OperationState::Started)
        .await?;
    world.deafen()?;
    let unheard = world.touch_unheard("unheard").await?;
    world.lose_connection().await?;
    std::fs::remove_file(world.server_operation(&command.id)?.join("started.json"))?;
    world.connect().await?;
    let now = world.get(&command.id).await?;
    assert!(
        matches!(
            now.outcome(),
            Some(Outcome::Unknown(UnknownOutcome::RecordDamaged { .. }))
        ),
        "{now:?}"
    );
    assert!(now.may_run());
    assert_eq!(
        world.get(&unheard.id).await?.outcome(),
        Some(&NEVER_ARRIVED)
    );
    let stopped = world
        .operations
        .stop_for_user(&command.id, Vec::new())
        .await?
        .ok_or("no such operation")?;
    assert!(!stopped.may_run());
    Ok(())
}

/// Nobody may enter the directory of one operation. The check gives up on that one alone, and it
/// can still be stopped.
#[tokio::test(flavor = "multi_thread")]
async fn accepts_operations_despite_a_closed_record() -> TestResult {
    let mut world = World::connected().await?;
    let closed = world.run("sleep 60", CommandMode::Background).await?;
    let other = world.run("sleep 60", CommandMode::Background).await?;
    for command in [&closed, &other] {
        world
            .until(&command.id, |now| now.state == OperationState::Started)
            .await?;
    }
    world.lose_connection().await?;
    let directory = world.server_operation(&closed.id)?;
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o000))?;
    if std::fs::read_dir(&directory).is_ok() {
        // Permissions do not bind root, so there is nothing to observe.
        return Ok(());
    }
    world.connect().await?;
    let now = world.get(&closed.id).await?;
    assert!(now.is_unknown() && now.may_run(), "{now:?}");
    assert_eq!(world.get(&other.id).await?.state, OperationState::Started);
    let stopped = world
        .operations
        .stop_for_user(&closed.id, Vec::new())
        .await?
        .ok_or("no such operation")?;
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
    assert!(!stopped.may_run(), "{stopped:?}");
    Ok(())
}
