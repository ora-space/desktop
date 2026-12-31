//! What a session must have read before it changes a file.

use ora_domain::SessionId;
use ora_remote_operations::{EditRequest, NotExecuted, Operation, Outcome, Owner, Refusal};
use ora_remote_protocol::{ErrorCode, FileSlice, ReadFile, ReadFrom, RemoteError};
use pretty_assertions::assert_eq;

use crate::harness::{TestResult, World, appears, connection, owner, session};

const THREE_LINES: &str = "one\ntwo\nthree\n";

/// Reads some lines on behalf of a session.
async fn read(
    world: &World,
    session: &SessionId,
    name: &str,
    from: ReadFrom,
    max_lines: u32,
) -> TestResult<FileSlice> {
    let request = ReadFile {
        path: world.remote(name)?,
        within: None,
        from,
        max_lines,
        max_bytes: u32::MAX,
    };
    let slice = world
        .operations
        .read_file(&connection(), session, &request)
        .await?;
    Ok(slice)
}

async fn read_all(world: &World, session: &SessionId, name: &str) -> TestResult {
    let slice = read(world, session, name, ReadFrom::Line(1), u32::MAX).await?;
    assert_eq!(slice.next, None);
    Ok(())
}

fn replace(world: &World, name: &str, old: &str, new: &str) -> TestResult<EditRequest> {
    Ok(EditRequest {
        path: world.remote(name)?,
        project: world.remote("")?,
        old_text: old.to_owned(),
        new_text: new.to_owned(),
    })
}

/// The operation was accepted here and made the change.
async fn succeeds(world: &World, begun: Result<Operation, Refusal>) -> TestResult {
    let done = world.finish(&begun?.id).await?.operation;
    match done.outcome() {
        Some(Outcome::Written(_)) => Ok(()),
        other => Err(format!("not written: {other:?}").into()),
    }
}

/// The operation was sent, and refused because the file is not what the agent has seen.
async fn finds_a_change(world: &World, begun: Result<Operation, Refusal>) -> TestResult {
    let done = world.finish(&begun?.id).await?.operation;
    match done.outcome() {
        Some(Outcome::NotExecuted(NotExecuted::Refused(RemoteError {
            code: ErrorCode::FileChanged,
            ..
        }))) => Ok(()),
        other => Err(format!("not refused: {other:?}").into()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn asks_for_reading_first() -> TestResult {
    let world = World::connected().await?;
    let (operations, owner, session) = (&world.operations, owner(), session());
    let path = world.project()?.join("a.txt");
    std::fs::write(&path, THREE_LINES)?;
    std::os::unix::fs::symlink("a.txt", world.project()?.join("link"))?;
    let edit = replace(&world, "a.txt", "one", "1")?;
    let overwrite = world.new_file("a.txt", "new\n")?;

    let refusal = operations.edit(&owner, edit.clone()).await;
    assert!(
        matches!(refusal, Err(Refusal::NotRead { .. })),
        "{refusal:?}"
    );
    // A line behind the end shows nothing of the file.
    let nothing = read(&world, &session, "a.txt", ReadFrom::Line(9), 1).await?;
    assert_eq!(nothing.text, "");
    let refusal = operations.edit(&owner, edit.clone()).await;
    assert!(
        matches!(refusal, Err(Refusal::NotRead { .. })),
        "{refusal:?}"
    );
    // The first line is enough for an edit, by whatever name it was read.
    let first = read(&world, &session, "link", ReadFrom::Line(1), 1).await?;
    let Err(Refusal::NotReadCompletely { real_path, gaps }) =
        operations.write(&owner, overwrite.clone()).await
    else {
        return Err("a partly read file was replaced".into());
    };
    assert_eq!(real_path, first.real_path);
    let [gap] = gaps.as_slice() else {
        return Err(format!("not one gap: {gaps:?}").into());
    };
    assert_eq!((Some(gap.from), gap.to), (first.next, None));
    assert_eq!(std::fs::read_to_string(&path)?, THREE_LINES);

    succeeds(&world, operations.edit(&owner, edit).await).await?;
    let refusal = operations.write(&owner, overwrite.clone()).await;
    assert!(matches!(refusal, Err(Refusal::NotReadCompletely { .. })));
    // Read in two pieces, edited, and still known completely.
    let first = read(&world, &session, "a.txt", ReadFrom::Line(1), 2).await?;
    let next = first.next.ok_or("nothing follows")?;
    read(&world, &session, "a.txt", ReadFrom::Position(next), 9).await?;
    let edit = replace(&world, "a.txt", "two", "2")?;
    succeeds(&world, operations.edit(&owner, edit).await).await?;
    succeeds(&world, operations.write(&owner, overwrite).await).await?;
    // So is what the agent wrote itself.
    let again = world.new_file("link", "newer\n")?;
    succeeds(&world, operations.write(&owner, again).await).await?;
    assert_eq!(std::fs::read_to_string(&path)?, "newer\n");
    // Nothing that was refused here is on record.
    assert_eq!(operations.list(&session).await?.len(), 4);
    Ok(())
}

/// Neither other programs nor other sessions are overwritten unseen.
#[tokio::test(flavor = "multi_thread")]
async fn notices_changes_by_others() -> TestResult {
    let world = World::connected().await?;
    let (operations, mine) = (&world.operations, owner());
    let other = Owner {
        session: SessionId::new("other"),
        ..owner()
    };
    std::fs::write(world.project()?.join("a.txt"), THREE_LINES)?;
    read_all(&world, &mine.session, "a.txt").await?;
    // Reading by one session does not count for another.
    let edit = replace(&world, "a.txt", "one", "1")?;
    let refusal = operations.edit(&other, edit.clone()).await;
    assert!(matches!(refusal, Err(Refusal::NotRead { .. })));
    read_all(&world, &other.session, "a.txt").await?;
    succeeds(&world, operations.edit(&mine, edit).await).await?;
    let request = replace(&world, "a.txt", "two", "2")?;
    let late = operations.edit(&other, request).await?;
    let progress = operations
        .wait(
            &other.session,
            &late.id,
            crate::harness::PATIENCE,
            Default::default(),
        )
        .await?
        .ok_or("no such operation")?;
    assert!(matches!(
        progress.operation.outcome(),
        Some(Outcome::NotExecuted(NotExecuted::Refused(_)))
    ));

    std::fs::write(world.project()?.join("a.txt"), "outside\n")?;
    let overwrite = world.new_file("a.txt", "mine\n")?;
    finds_a_change(&world, operations.write(&mine, overwrite.clone()).await).await?;
    read_all(&world, &mine.session, "a.txt").await?;
    succeeds(&world, operations.write(&mine, overwrite).await).await?;
    Ok(())
}

/// A new context has none of the content before it, so it has to read again.
#[tokio::test(flavor = "multi_thread")]
async fn starts_over_with_a_new_context() -> TestResult {
    let mut world = World::connected().await?;
    std::fs::write(world.project()?.join("a.txt"), THREE_LINES)?;
    let edit = replace(&world, "a.txt", "one", "1")?;
    let overwrite = world.new_file("a.txt", "new\n")?;
    for is_restart in [false, true] {
        read_all(&world, &session(), "a.txt").await?;
        if is_restart {
            world.restart().await?;
            world.connect().await?;
        } else {
            world.operations.forget_context(&session()).await?;
        }
        let refusal = world.operations.edit(&owner(), edit.clone()).await;
        assert!(matches!(refusal, Err(Refusal::NotRead { .. })));
        read(&world, &session(), "a.txt", ReadFrom::Line(1), 1).await?;
        let refusal = world.operations.write(&owner(), overwrite.clone()).await;
        assert!(matches!(refusal, Err(Refusal::NotReadCompletely { .. })));
    }
    read_all(&world, &session(), "a.txt").await?;
    succeeds(&world, world.operations.write(&owner(), overwrite).await).await
}

/// A change asked for by the previous context is still being prepared when the new one reads the
/// file. That does not make up for what the previous one never read.
#[tokio::test(flavor = "multi_thread")]
async fn does_not_lend_what_was_read_to_an_earlier_context() -> TestResult {
    for is_edit in [true, false] {
        let mut world = World::new()?;
        let looked_up = world.log_in_pausing("paths-looked-up").await?;
        let path = world.project()?.join("a.txt");
        std::fs::write(&path, THREE_LINES)?;
        let edit = replace(&world, "a.txt", "one", "1")?;
        let overwrite = world.new_file("a.txt", "new\n")?;
        let operations = world.operations.clone();
        let asked = tokio::spawn(async move {
            if is_edit {
                operations.edit(&owner(), edit).await
            } else {
                operations.write(&owner(), overwrite).await
            }
        });
        appears(&looked_up).await?;
        world.operations.forget_context(&session()).await?;
        read_all(&world, &session(), "a.txt").await?;
        std::fs::remove_file(&looked_up)?;
        let refusal = asked.await?;
        assert!(
            match &refusal {
                Err(Refusal::NotRead { .. }) => is_edit,
                Err(Refusal::NotReadCompletely { .. }) => !is_edit,
                _ => false,
            },
            "{refusal:?}"
        );
        assert_eq!(std::fs::read_to_string(&path)?, THREE_LINES);
    }
    Ok(())
}

/// The link leads to the file that was read when Ora looks, and to an equal one right after.
#[tokio::test(flavor = "multi_thread")]
async fn does_not_change_an_equal_file_that_was_not_read() -> TestResult {
    for is_edit in [true, false] {
        let mut world = World::new()?;
        let looked_up = world.log_in_pausing("paths-looked-up").await?;
        let project = world.project()?;
        let link = project.join("link");
        for name in ["read", "other"] {
            std::fs::write(project.join(name), THREE_LINES)?;
        }
        std::os::unix::fs::symlink("read", &link)?;
        read_all(&world, &session(), "link").await?;
        let edit = replace(&world, "link", "one", "1")?;
        let overwrite = world.new_file("link", "new\n")?;
        let operations = world.operations.clone();
        let asked = tokio::spawn(async move {
            if is_edit {
                operations.edit(&owner(), edit).await
            } else {
                operations.write(&owner(), overwrite).await
            }
        });
        appears(&looked_up).await?;
        std::fs::remove_file(&link)?;
        std::os::unix::fs::symlink("other", &link)?;
        std::fs::remove_file(&looked_up)?;
        finds_a_change(&world, asked.await?).await?;
        for name in ["read", "other"] {
            assert_eq!(std::fs::read_to_string(project.join(name))?, THREE_LINES);
        }
    }
    Ok(())
}

/// A change whose result only a later login finds is followed like any other.
#[tokio::test(flavor = "multi_thread")]
async fn follows_a_change_across_a_login() -> TestResult {
    let mut world = World::new()?;
    world
        .log_in(&[("ORA_REMOTE_HELPER_FAULT", "change-finished:kill")])
        .await?;
    world.ready().await?;
    let request = world.new_file("a.txt", "one\n")?;
    let created = world.operations.write(&owner(), request).await;
    world.die().await?;
    world.connect().await?;
    succeeds(&world, created).await?;
    let edit = replace(&world, "a.txt", "one", "two")?;
    succeeds(&world, world.operations.edit(&owner(), edit).await).await
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_what_cannot_be_changed_as_text() -> TestResult {
    let world = World::connected().await?;
    std::fs::create_dir(world.project()?.join("directory"))?;
    let large = std::fs::File::create(world.project()?.join("large"))?;
    large.set_len(ora_remote_protocol::limits::EDIT_MAX_BYTES + 1)?;
    for (name, code) in [
        ("directory", ErrorCode::NotAFile),
        ("large", ErrorCode::TooLarge),
    ] {
        let request = world.new_file(name, "")?;
        match world.operations.write(&owner(), request).await {
            Err(Refusal::Refused(error)) => assert_eq!(error.code, code, "{name}"),
            other => return Err(format!("{name} was not refused: {other:?}").into()),
        }
    }
    let edit = replace(&world, "missing", "a", "b")?;
    match world.operations.edit(&owner(), edit).await {
        Err(Refusal::Refused(error)) => assert_eq!(error.code, ErrorCode::NotFound),
        other => return Err(format!("not refused: {other:?}").into()),
    }
    Ok(())
}
