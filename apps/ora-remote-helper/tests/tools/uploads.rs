//! Skills on their way to a server, and what is there afterwards.

use std::collections::BTreeSet;
use std::fs;
use std::future::{Future as _, poll_fn};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::time::{Duration, SystemTime};

use ora_remote::ConnectionState;
use ora_remote_tools::{SkillDirectory, UploadProgress, upload};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::watch;

use crate::agent::Agent;
use crate::harness::{PATIENCE, TestResult, World};

const LOAD: &str = "remote_load_skill";
const SCRIPT: &str = "#!/bin/sh\necho \"run in $PWD by $0\"\ncat \"$(dirname \"$0\")/data.txt\"\n";

fn skill() -> Value {
    json!({ "skill_id": "id-1" })
}

/// Puts files on this computer as the skill `id-1`.
fn install(agent: &Agent, files: &[(&str, Vec<u8>)]) -> TestResult {
    let directory = TempDir::new()?;
    for (path, content) in files {
        let path = directory.path().join(path);
        fs::create_dir_all(path.parent().ok_or("no parent")?)?;
        fs::write(&path, content)?;
        let mode = if content.starts_with(b"#!") {
            0o755
        } else {
            0o644
        };
        fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
    }
    let package = SkillDirectory::examine(directory.path())?.read("notes".to_owned())?;
    agent.shelf.put("id-1", Ok(package));
    agent.shelf.upload_for_real();
    Ok(())
}

fn with_script() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("SKILL.md", b"Run scripts/show.sh".to_vec()),
        ("scripts/show.sh", SCRIPT.into()),
        ("scripts/data.txt", b"data of the skill\n".to_vec()),
        ("empty", Vec::new()),
    ]
}

/// Loads the skill and returns its directory on the server.
async fn loaded(agent: &Agent) -> TestResult<PathBuf> {
    let (said, is_error) = agent.call(LOAD, skill()).await?;
    let directory = said
        .lines()
        .find_map(|line| line.strip_prefix("Directory on the server: "))
        .filter(|_| !is_error);
    Ok(directory.ok_or_else(|| said.clone())?.into())
}

fn names(directory: &Path) -> TestResult<BTreeSet<String>> {
    fs::read_dir(directory)?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect()
}

/// The script runs where the project is, with the files beside it, and the project stays clean.
#[tokio::test]
async fn a_script_of_a_loaded_skill_runs_on_the_server() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    install(&agent, &with_script())?;
    let directory = loaded(&agent).await?;
    assert!(directory.starts_with(world.home()?.join(".ora-remote/skills")));
    let script = directory.join("scripts/show.sh");
    let (said, is_error) = agent.exec(&script.to_string_lossy()).await?;
    let expected = format!(
        "run in {} by {}\ndata of the skill\n",
        world.project()?.display(),
        script.display()
    );
    assert!(!is_error && said.contains(&expected), "{said}");
    assert_eq!(names(&world.project()?)?, BTreeSet::new());
    Ok(())
}

/// The same files are not sent again, changed ones go beside them, and a damaged copy is replaced.
#[tokio::test]
async fn only_new_content_is_sent() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    install(&agent, &with_script())?;
    let first = loaded(&agent).await?;
    let file = |directory: &Path| directory.join("scripts/data.txt");
    let written = fs::metadata(file(&first))?.ino();
    // What a script leaves behind does not count as a change.
    fs::write(first.join("scripts/cache"), "x")?;
    assert_eq!(loaded(&agent).await?, first);
    assert_eq!(fs::metadata(file(&first))?.ino(), written);

    fs::write(file(&first), "changed on the server")?;
    assert_eq!(loaded(&agent).await?, first);
    assert_eq!(fs::read_to_string(file(&first))?, "data of the skill\n");

    let mut files = with_script();
    files[2].1 = b"newer data\n".to_vec();
    install(&agent, &files)?;
    let second = loaded(&agent).await?;
    assert_ne!(second, first);
    assert_eq!(fs::read_to_string(file(&second))?, "newer data\n");
    assert!(file(&first).exists());
    Ok(())
}

/// Files of several pieces and very many files arrive as they were.
#[tokio::test]
async fn many_and_large_files_arrive_unchanged() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let large: Vec<u8> = (0..3_000_000_u32)
        .map(|index| (index % 251) as u8)
        .collect();
    let small: Vec<_> = (0..500).map(|index| format!("many/{index}")).collect();
    let mut files = vec![("SKILL.md", b"text".to_vec()), ("large", large)];
    files.extend(
        small
            .iter()
            .map(|name| (name.as_str(), name.clone().into_bytes())),
    );
    install(&agent, &files)?;
    let directory = loaded(&agent).await?;
    for (path, content) in files {
        assert!(fs::read(directory.join(path))? == content, "{path}");
    }
    Ok(())
}

/// The server takes the pieces of a file only in their order. Asking in order is not enough for
/// that: Tokio pauses what a busy task waits for and wakes it in reverse.
#[tokio::test]
async fn the_pieces_of_a_file_never_overtake_each_other() -> TestResult {
    let world = World::connected().await?;
    let ConnectionState::Connected(link) = world.status().borrow().state.clone() else {
        return Err("not connected".into());
    };
    let directory = TempDir::new()?;
    for name in ["SKILL.md", "a", "b"] {
        fs::write(directory.path().join(name), vec![1; 900_000])?;
    }
    let package = SkillDirectory::examine(directory.path())?.read("notes".to_owned())?;
    let (told, progress) = watch::channel(None);
    let mut upload = pin!(upload(&link, &package, &told));
    let copy = poll_fn(|context| {
        // Leaves the upload a few of the 128 steps a task may take at a time.
        for _ in 0..120 {
            let _ = pin!(tokio::task::consume_budget()).poll(context);
        }
        upload.as_mut().poll(context)
    });
    let copy = tokio::time::timeout(PATIENCE, copy).await??;
    assert_eq!(names(copy.as_str().as_ref())?.len(), 3);
    let whole = UploadProgress {
        sent: 2_700_000,
        total: 2_700_000,
    };
    assert_eq!(*progress.borrow(), Some(whole));
    Ok(())
}

/// An upload that was cut off leaves nothing an agent could take for the skill. The call makes
/// another one as soon as the connection is back.
#[tokio::test]
async fn an_upload_that_was_cut_off_is_made_again_as_a_whole() -> TestResult {
    let mut world = World::new()?;
    world
        .log_in(&[("ORA_REMOTE_HELPER_FAULT", "package-verified:kill")])
        .await?;
    world.ready().await?;
    let agent = Agent::of(&world).await?;
    install(&agent, &with_script())?;
    let (directory, back) = tokio::join!(loaded(&agent), async {
        world.die().await?;
        world.connect().await
    });
    back?;
    let directory = directory?;
    for (path, content) in with_script() {
        assert_eq!(fs::read(directory.join(path))?, content, "{path}");
    }
    Ok(())
}

/// The server cannot store the skill.
#[tokio::test]
async fn a_server_that_cannot_store_a_skill_is_quoted() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    install(&agent, &with_script())?;
    let skills = world.home()?.join(".ora-remote/skills");
    if skills.exists() {
        fs::remove_dir_all(&skills)?;
    }
    fs::write(&skills, "in the way")?;
    let (said, is_error) = agent.call(LOAD, skill()).await?;
    assert!(
        is_error && said.contains("could not be uploaded to the server \"build box\": "),
        "{said}"
    );
    Ok(())
}

/// Each login cleans up. Loading counts as a use, and what was removed is loaded again under the
/// same id, so a session never depends on what it was told earlier.
#[tokio::test]
async fn a_copy_is_kept_by_loading_it_and_comes_back_after_it_was_removed() -> TestResult {
    let mut world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    install(&agent, &with_script())?;
    let directory = loaded(&agent).await?;
    let marker = directory.with_extension("loaded");
    let forget = || -> TestResult {
        let long_ago = SystemTime::now() - Duration::from_secs(15 * 24 * 60 * 60);
        Ok(fs::File::open(&marker)?.set_modified(long_ago)?)
    };
    forget()?;
    loaded(&agent).await?;
    world.lose_connection().await?;
    world.connect().await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(directory.exists());

    forget()?;
    world.lose_connection().await?;
    world.connect().await?;
    let removed = async {
        while directory.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(PATIENCE, removed).await?;
    assert_eq!(loaded(&agent).await?, directory);
    assert!(directory.join("scripts/show.sh").exists());
    Ok(())
}
