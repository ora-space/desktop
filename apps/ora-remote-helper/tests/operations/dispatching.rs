//! Operations on a working connection.

use std::time::Duration;

use ora_domain::SessionId;
use ora_remote_operations::{
    Availability, EditRequest, NotExecuted, OperationEvent, OperationState, Outcome, Output,
    OutputWanted, Owner, Refusal, WriteRequest,
};
use ora_remote_protocol::{
    CommandMode, EndStatus, ErrorCode, ExpectedContent, OutputChunk, RemotePath, Sha256Digest,
};
use pretty_assertions::assert_eq;

use crate::harness::{FOREGROUND, PATIENCE, TestResult, World, connection, owner, session};

fn stdout(output: &Output) -> TestResult<String> {
    match output {
        Output::Kept {
            stdout: OutputChunk::Kept { data, .. },
            ..
        } => Ok(String::from_utf8(data.0.clone())?),
        other => Err(format!("no output: {other:?}").into()),
    }
}

/// The changed lines are on record here before the server may forget them.
#[tokio::test(flavor = "multi_thread")]
async fn writes_and_edits_files() -> TestResult {
    let world = World::connected().await?;
    let created = world
        .operations
        .write(&owner(), world.new_file("a.txt", "one\ntwo\n")?)
        .await?;
    assert_eq!(created.state, OperationState::Dispatched);
    let created = world.finish(&created.id).await?.operation;
    let Some(Outcome::Written(receipt)) = created.outcome() else {
        return Err(format!("not written: {created:?}").into());
    };
    assert_eq!(receipt.sha256, Sha256Digest::of(b"one\ntwo\n"));

    let edited = world
        .operations
        .edit(
            &owner(),
            EditRequest {
                path: world.remote("a.txt")?,
                project: world.remote("")?,
                expected: receipt.sha256.clone(),
                old_text: "two".to_owned(),
                new_text: "three".to_owned(),
            },
        )
        .await?;
    let edited = world.finish(&edited.id).await?;
    assert_eq!(edited.output, Output::None);
    let path = world.project()?.join("a.txt");
    assert_eq!(std::fs::read_to_string(path)?, "one\nthree\n");

    // Acknowledging does not take the change away again, and the server has nothing left open.
    let record = world.server_record()?.join("ops");
    let is_closed = async {
        while std::fs::read_dir(&record)?.next().is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        TestResult::Ok(())
    };
    tokio::time::timeout(PATIENCE, is_closed).await??;
    let kept = world.get(&edited.operation.id).await?;
    let Some(Outcome::Written(receipt)) = kept.outcome() else {
        return Err(format!("not written: {kept:?}").into());
    };
    let change = receipt.change.as_ref().ok_or("the change is gone")?;
    assert_eq!(
        (change.removed.as_str(), change.added.as_str()),
        ("two\n", "three\n")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn runs_commands_and_returns_their_output() -> TestResult {
    let world = World::connected().await?;
    let started = world.run("echo hello; exit 3", FOREGROUND).await?;
    let done = world.finish(&started.id).await?;
    assert_eq!(
        done.operation.outcome(),
        Some(&Outcome::Exited(EndStatus::Code(3)))
    );
    assert_eq!(stdout(&done.output)?, "hello\n");

    // A wait that is over before the command is says how far it has come.
    let background = world
        .run(
            "echo ready; touch printed; sleep 60",
            CommandMode::Background,
        )
        .await?;
    world
        .until(&background.id, |now| now.state == OperationState::Started)
        .await?;
    let printed = world.project()?.join("printed");
    let has_printed = async {
        while !printed.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(PATIENCE, has_printed).await?;
    let limit = Duration::from_millis(300);
    let progress = world
        .operations
        .wait(&session(), &background.id, limit, OutputWanted::default())
        .await?
        .ok_or("no such operation")?;
    assert_eq!(progress.operation.state, OperationState::Started);
    assert!(progress.operation.may_run());
    assert_eq!(stdout(&progress.output)?, "ready\n");
    Ok(())
}

/// The end is recorded even if nobody waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn notices_the_end_of_a_command_by_itself() -> TestResult {
    let world = World::connected().await?;
    let command = world
        .run("sleep 0.3 & exit 0", CommandMode::Background)
        .await?;
    let over = world.until(&command.id, |now| !now.may_run()).await?;
    assert_eq!(over.outcome(), Some(&Outcome::Exited(EndStatus::Code(0))));
    Ok(())
}

/// What the server refuses and what cannot be sent are both proven not to have happened.
#[tokio::test(flavor = "multi_thread")]
async fn tells_what_was_not_executed() -> TestResult {
    let mut world = World::connected().await?;
    std::fs::write(world.project()?.join("a.txt"), "other")?;
    let request = WriteRequest {
        expected: ExpectedContent::Digest(Sha256Digest::of(b"mine")),
        ..world.new_file("a.txt", "new")?
    };
    let conflict = world.operations.write(&owner(), request).await?;
    let conflict = world.finish(&conflict.id).await?.operation;
    match conflict.outcome() {
        Some(Outcome::NotExecuted(NotExecuted::Refused(error))) => {
            assert_eq!(error.code, ErrorCode::FileChanged);
        }
        other => return Err(format!("not refused: {other:?}").into()),
    }

    let invalid = CommandMode::Foreground {
        timeout_secs: Some(0),
    };
    let request = world.command("true", invalid)?;
    let refusal = world.operations.run(&owner(), request).await;
    assert!(matches!(refusal, Err(Refusal::Invalid(_))));

    world.lose_connection().await?;
    let offline = async {
        while world.operations.availability(&connection()) != Availability::Disconnected {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(PATIENCE, offline).await?;
    let request = world.new_file("b.txt", "")?;
    assert_eq!(
        world.operations.write(&owner(), request).await,
        Err(Refusal::Unavailable(Availability::Disconnected))
    );
    assert_eq!(world.operations.list(&session()).await?, [conflict]);
    Ok(())
}

/// A caller that gives up right away changes nothing about the operation.
#[tokio::test(flavor = "multi_thread")]
async fn carries_on_without_the_caller() -> TestResult {
    let world = World::connected().await?;
    let (operations, owner, request) = (
        world.operations.clone(),
        owner(),
        world.new_file("a.txt", "content")?,
    );
    let caller = tokio::spawn(async move { operations.write(&owner, request).await });
    let mut events = world.operations.subscribe();
    let operation = loop {
        if let OperationEvent::Changed { operation, .. } = events.recv().await? {
            break operation;
        }
    };
    caller.abort();
    let done = world.finish(&operation).await?.operation;
    assert!(matches!(done.outcome(), Some(Outcome::Written(_))));
    Ok(())
}

/// Ids of other sessions are as good as unknown.
#[tokio::test(flavor = "multi_thread")]
async fn keeps_sessions_apart() -> TestResult {
    let world = World::connected().await?;
    let mine = world.run("true", FOREGROUND).await?;
    let other = Owner {
        session: SessionId::new("other"),
        ..owner()
    };
    assert_eq!(world.operations.get(&other.session, &mine.id).await?, None);
    let waited = world
        .operations
        .wait(&other.session, &mine.id, PATIENCE, OutputWanted::default())
        .await?;
    assert_eq!(waited, None);
    assert_eq!(world.operations.list(&other.session).await?, []);
    // The path type already refuses what is not absolute.
    assert!(RemotePath::new("relative").is_err());
    Ok(())
}
