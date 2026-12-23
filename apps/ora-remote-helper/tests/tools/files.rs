//! Reading, searching and changing files.

use pretty_assertions::assert_eq;
use serde_json::json;

use crate::agent::Agent;
use crate::harness::{TestResult, World};

#[tokio::test]
async fn a_file_is_changed_only_after_it_was_read() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let file = world.project()?.join("orders.txt");
    let shown = file.display();
    std::fs::write(&file, "one\ntwo\n")?;
    let edit = json!({ "path": "orders.txt", "old_text": "two", "new_text": "three" });

    assert_eq!(
        agent.call("remote_edit", edit.clone()).await?,
        (
            format!("Nothing was changed: read {shown} with remote_read before you change it."),
            true
        )
    );
    assert_eq!(
        agent.read("orders.txt").await?,
        (
            format!("{shown}, lines 1 to 2, to the end of the file\none\ntwo\n"),
            false
        )
    );
    assert_eq!(
        agent.call("remote_edit", edit).await?,
        (format!("Changed {shown}."), false)
    );
    assert_eq!(std::fs::read_to_string(&file)?, "one\nthree\n");
    Ok(())
}

#[tokio::test]
async fn a_long_file_is_read_in_parts_before_it_is_replaced() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let file = world.project()?.join("long.txt");
    std::fs::write(&file, "line\n".repeat(2000))?;
    let write = json!({ "path": "long.txt", "content": "short\n" });

    let (text, _) = agent.read("long.txt").await?;
    let heading = text.lines().next().unwrap_or_default();
    assert_eq!(
        heading,
        format!(
            "{}, lines 1 to 1900. More follows: call again with continue_from \"1901:9500\"",
            file.display()
        )
    );
    let (refused, is_error) = agent.call("remote_write", write.clone()).await?;
    assert!(
        is_error && refused.ends_with("- from continue_from \"1901:9500\" to the end"),
        "{refused}"
    );
    let rest = json!({ "path": "long.txt", "continue_from": "1901:9500" });
    let (text, _) = agent.call("remote_read", rest).await?;
    assert!(
        text.contains("lines 1901 to 2000, to the end of the file"),
        "{text}"
    );
    agent.call("remote_write", write).await?;
    assert_eq!(std::fs::read_to_string(&file)?, "short\n");
    Ok(())
}

#[tokio::test]
async fn a_new_file_outside_the_project_is_pointed_out() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let write = json!({ "path": "../elsewhere/note.txt", "content": "hello" });
    let place = world.home()?.join("elsewhere/note.txt");
    assert_eq!(
        agent.call("remote_write", write).await?,
        (
            format!(
                "Created {}. It is outside the project directory.",
                place.display()
            ),
            false
        )
    );
    assert_eq!(std::fs::read_to_string(place)?, "hello");
    Ok(())
}

#[tokio::test]
async fn searches_name_what_they_found_and_what_they_left_out() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let project = world.project()?;
    std::fs::create_dir(project.join("src"))?;
    std::fs::write(project.join("src/total.py"), "def total():\n    return 1\n")?;
    std::fs::write(project.join("data.bin"), b"def \0\x01\x02")?;

    let content = json!({ "mode": "content", "pattern": "^def " });
    let (text, is_error) = agent.call("remote_search", content).await?;
    assert_eq!(
        (text, is_error),
        (
            format!(
                "1 results:\nsrc/total.py:1:def total():\nNot searched: 1 binary files, such as \
                 {}\n",
                project.join("data.bin").display()
            ),
            false
        )
    );
    let files = json!({ "mode": "files", "pattern": "**/*.py" });
    assert_eq!(
        agent.call("remote_search", files).await?,
        ("1 results:\nsrc/total.py\n".to_owned(), false)
    );
    let nothing = json!({ "mode": "files", "pattern": "*.rs" });
    assert_eq!(
        agent.call("remote_search", nothing).await?,
        ("No results.\n".to_owned(), false)
    );
    Ok(())
}

#[tokio::test]
async fn without_a_connection_nothing_happens_and_the_local_file_is_warned_about() -> TestResult {
    let world = World::new()?;
    let agent = Agent::of(&world).await?;
    for (tool, arguments) in [
        ("remote_read", json!({ "path": "a.txt" })),
        ("remote_search", json!({ "mode": "files", "pattern": "*" })),
        ("remote_write", json!({ "path": "a.txt", "content": "" })),
        (
            "remote_edit",
            json!({ "path": "a.txt", "old_text": "a", "new_text": "b" }),
        ),
        ("remote_exec", json!({ "command": "true" })),
    ] {
        let (text, is_error) = agent.call(tool, arguments).await?;
        assert!(
            is_error
                && text.contains("\"build box\" cannot be reached now. Nothing was executed")
                && text.contains("Do not retry again and again")
                && text.contains("Never change it as a substitute"),
            "{tool}: {text}"
        );
    }
    assert_eq!(std::fs::read_dir(world.project()?)?.count(), 0);
    Ok(())
}
