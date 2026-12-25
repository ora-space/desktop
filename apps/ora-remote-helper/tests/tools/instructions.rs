//! The project's own instructions for agents: when they are sent, and what happens if they cannot
//! be read.

use ora_remote_tools::InstructionsProblem;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::agent::Agent;
use crate::harness::{TestResult, World, session};

const HEADING: &str = "Instructions of the project for agents, from its server. Follow them. \
     Where they differ, those closest to a file count for it.\n";

/// What an answer has besides the file itself.
fn instructions(text: &str) -> &str {
    text.find(HEADING)
        .map_or("", |start| &text[start + HEADING.len()..])
}

#[tokio::test]
async fn each_part_is_sent_once_and_again_when_it_changes() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let project = world.project()?;
    std::fs::create_dir_all(project.join("web/app"))?;
    let (root, web) = (project.join("AGENTS.md"), project.join("web/AGENTS.md"));
    std::fs::write(&root, "Use tabs.\n")?;
    std::fs::write(&web, "Use spaces.\n")?;
    std::fs::write(project.join("CLAUDE.md"), "never read\n")?;
    std::fs::write(project.join("main.rs"), "fn main() {}\n")?;
    std::fs::write(project.join("web/app/main.ts"), "start();\n")?;
    let of_root = format!("\n--- {} ---\nUse tabs.\n", root.display());
    let of_web = format!("\n--- {} ---\nUse spaces.\n", web.display());

    let first = agent.server.begin_context(&session()).await;
    assert_eq!(instructions(&first.unwrap_or_default()), of_root);
    let (text, _) = agent.read("main.rs").await?;
    assert_eq!(instructions(&text), "");
    let (text, _) = agent.read("web/app/main.ts").await?;
    assert!(text.contains("start();\n"), "{text}");
    assert_eq!(instructions(&text), of_web);
    let write = json!({ "path": "web/app/other.ts", "content": "stop();\n" });
    let (text, _) = agent.call("remote_write", write.clone()).await?;
    assert_eq!(instructions(&text), "");

    std::fs::write(&root, "Use four spaces.\n")?;
    let (text, _) = agent.read("web/app/main.ts").await?;
    let changed = format!("\n--- {} ---\nUse four spaces.\n", root.display());
    assert_eq!(instructions(&text), changed);

    // Another context knows nothing of it.
    let first = agent.server.begin_context(&session()).await;
    assert_eq!(instructions(&first.unwrap_or_default()), changed);
    let edit = json!({ "path": "web/new/page.ts", "content": "page();\n" });
    let (text, _) = agent.call("remote_write", edit).await?;
    assert_eq!(instructions(&text), of_web);
    Ok(())
}

/// Calls made at the same time do not wait for each other, and still bring the text only once.
#[tokio::test(flavor = "multi_thread")]
async fn calls_at_the_same_time_bring_it_once() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let project = world.project()?;
    std::fs::write(project.join("AGENTS.md"), "Use tabs.\n")?;
    std::fs::write(project.join("main.rs"), "fn main() {}\n")?;
    let texts = futures::future::try_join_all((0..4).map(|_| agent.read("main.rs"))).await?;
    let told = texts
        .iter()
        .filter(|(text, _)| !instructions(text).is_empty());
    assert_eq!(told.count(), 1);
    Ok(())
}

/// A server that does not answer costs the time for looking and no more. Nothing counts as sent.
#[tokio::test]
async fn a_server_that_does_not_answer_is_not_waited_for() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let project = world.project()?;
    std::fs::write(project.join("AGENTS.md"), "Use tabs.\n")?;
    std::fs::write(project.join("main.rs"), "fn main() {}\n")?;
    world.deafen()?;
    let id = session();
    let first = agent.server.begin_context(&id);
    let first = tokio::time::timeout(std::time::Duration::from_secs(15), first).await;
    world.listen_again()?;
    assert_eq!(instructions(&first?.unwrap_or_default()), "");
    let (text, _) = agent.read("main.rs").await?;
    assert!(instructions(&text).ends_with("Use tabs.\n"), "{text}");
    Ok(())
}

/// The user sees the file on the card, not what the agent is told besides.
#[tokio::test]
async fn cards_leave_them_out() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let project = world.project()?;
    std::fs::write(project.join("AGENTS.md"), "Use tabs.\n")?;
    std::fs::write(project.join("main.rs"), "fn main() {}\n")?;
    let (text, _) = agent.read("main.rs").await?;
    assert_ne!(instructions(&text), "");
    let shown: Vec<_> = agent
        .reports()
        .into_iter()
        .filter_map(|report| report.end)
        .map(|end| end.text)
        .collect();
    assert_eq!(shown, ["fn main() {}\n"]);
    Ok(())
}

#[tokio::test]
async fn only_files_within_the_project_count() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let (home, project) = (world.home()?, world.project()?);
    std::fs::write(home.join("AGENTS.md"), "of somebody else\n")?;
    std::fs::write(home.join("note.txt"), "note\n")?;
    std::os::unix::fs::symlink(home.join("AGENTS.md"), project.join("AGENTS.md"))?;
    std::fs::write(project.join("main.rs"), "fn main() {}\n")?;
    let first = agent.server.begin_context(&session()).await;
    let (inside, _) = agent.read("main.rs").await?;
    let (outside, _) = agent.read("../note.txt").await?;
    assert_eq!(
        [&first.unwrap_or_default(), &inside, &outside].map(|text| instructions(text)),
        ["", "", ""]
    );
    assert_eq!(agent.server.instructions_problem(&session()), None);
    Ok(())
}

#[tokio::test]
async fn a_long_one_is_cut_and_says_so() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let project = world.project()?;
    std::fs::write(project.join("AGENTS.md"), "rule\n".repeat(5000))?;
    let first = agent.server.begin_context(&session()).await;
    let first = first.unwrap_or_default();
    let sent = instructions(&first);
    assert!(sent.len() < 33 * 1024, "{}", sent.len());
    assert!(
        sent.ends_with("rule\n[Cut here. Read the rest before you go on.]\n"),
        "{}",
        &sent[sent.len() - 100..]
    );
    Ok(())
}

/// A file that cannot be read is not taken for one that is not there.
#[tokio::test]
async fn what_could_not_be_read_follows_with_the_next_file() -> TestResult {
    let mut world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let project = world.project()?;
    std::fs::write(project.join("AGENTS.md"), "Use tabs.\n")?;
    std::fs::write(project.join("main.rs"), "fn main() {}\n")?;
    world.go_offline().await?;

    let first = agent.server.begin_context(&session()).await;
    let first = first.unwrap_or_default();
    assert!(
        first.ends_with(
            "The project's instructions for agents (AGENTS.md) could not be read: the server \
             cannot be reached. Ora tries again with the next file you read or change. Tell the \
             user so.\n"
        ),
        "{first}"
    );
    assert_eq!(
        agent.server.instructions_problem(&session()),
        Some(InstructionsProblem::Unreachable)
    );

    world.connect().await?;
    let (text, _) = agent.read("main.rs").await?;
    assert!(instructions(&text).ends_with("Use tabs.\n"), "{text}");
    assert_eq!(agent.server.instructions_problem(&session()), None);
    Ok(())
}
