//! Loading skills: what the agent is told, and what the user sees.

use std::time::Duration;

use ora_remote::{CallError, ConnectionState, ConnectionStatus};
use ora_remote_protocol::{ErrorCode, RemoteError, RemotePath};
use ora_remote_tools::{
    CallRefusal, CallReport, CallSubject, SkillLoad, SkillLoadState, SkillProblem, Tool, Unsuited,
    UploadProgress,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::agent::{Agent, Said};
use crate::harness::{PATIENCE, TestResult, World};
use crate::shelf::Upload;

const LOAD: &str = "remote_load_skill";

fn skill(id: &str) -> Value {
    json!({ "skill_id": id })
}

fn load(name: Option<&str>, state: SkillLoadState) -> SkillLoad {
    SkillLoad {
        name: name.map(str::to_owned),
        state,
    }
}

fn directory() -> TestResult<RemotePath> {
    Ok(RemotePath::new("/home/dev/.ora-remote/skills/1f")?)
}

/// How far the calls got: the skill, whether the call is over, and why nothing was done.
fn states(reports: &[CallReport]) -> Vec<(SkillLoad, Option<bool>, Option<CallRefusal>)> {
    reports
        .iter()
        .filter_map(|report| {
            assert_eq!(report.tool, Tool::LoadSkill);
            let end = report.end.as_ref();
            Some((
                report.skill.clone()?,
                end.map(|end| end.is_error),
                end.and_then(|end| end.refusal),
            ))
        })
        .collect()
}

/// Loads a skill whose upload ends as given.
async fn load_with(
    agent: &Agent,
    id: &str,
    delivered: Result<RemotePath, CallError>,
) -> TestResult<Said> {
    let ending = async { agent.shelf.upload().await?.end(delivered) };
    let (said, ended) = tokio::join!(agent.call(LOAD, skill(id)), ending);
    ended?;
    said
}

#[tokio::test]
async fn a_loaded_skill_comes_with_its_text_and_its_place_on_the_server() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let text = "---\nname: notes\n---\nRun scripts/collect.sh\n";
    agent.shelf.install("id-1", "notes", text)?;
    let (said, is_error) = load_with(&agent, "id-1", Ok(directory()?)).await?;
    assert_eq!(
        (said.as_str(), is_error),
        (
            "Skill \"notes\" is ready on the server \"build box\".\n\
             Directory on the server: /home/dev/.ora-remote/skills/1f\n\
             Relative paths below resolve against this directory. Read its files with remote_read \
             and run its scripts with remote_exec. If the directory is missing later, load the \
             skill again with the same skill_id.\n\n\
             ---\nname: notes\n---\nRun scripts/collect.sh\n",
            false
        )
    );
    let reports = agent.reports();
    let subject = CallSubject::Skill {
        id: "id-1".to_owned(),
    };
    assert!(reports.iter().all(|report| report.subject == subject));
    let ready = SkillLoadState::Ready {
        directory: directory()?,
    };
    assert_eq!(
        states(&reports),
        [
            (load(None, SkillLoadState::Loading(None)), None, None),
            (
                load(Some("notes"), SkillLoadState::Loading(None)),
                None,
                None
            ),
            (load(Some("notes"), ready), Some(false), None),
        ]
    );
    Ok(())
}

/// What the agent hears, and what the card says, if there is nothing to upload.
#[tokio::test]
async fn a_skill_that_cannot_be_offered_is_not_uploaded() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    let link = Unsuited::OutsideLink("data".to_owned());
    let unsuited = SkillProblem::Unsuited {
        name: "notes".to_owned(),
        reason: link.clone(),
    };
    let unreadable = SkillProblem::Unreadable {
        name: Some("notes".to_owned()),
        detail: "permission denied".to_owned(),
    };
    agent.shelf.put("unsuited", Err(unsuited));
    agent.shelf.put("unreadable", Err(unreadable));
    let cases = [
        (
            "removed",
            "Do not load it again, and do not use another skill of the same name",
            load(None, SkillLoadState::Removed),
        ),
        (
            "unsuited",
            "data is a link that leads outside the skill's directory. Do not load it again",
            load(Some("notes"), SkillLoadState::Unsuited(link)),
        ),
        (
            "unreadable",
            "permission denied. Nothing was uploaded. Tell the user, and do not look for the skill",
            load(
                Some("notes"),
                SkillLoadState::Unreadable {
                    detail: "permission denied".to_owned(),
                },
            ),
        ),
    ];
    for (id, expected, state) in cases {
        let (said, is_error) = agent.call(LOAD, skill(id)).await?;
        assert!(is_error && said.contains(expected), "{said}");
        let reports = agent.reports();
        assert_eq!(states(&reports).last(), Some(&(state, Some(true), None)));
    }
    let (said, _) = agent.call(LOAD, json!({ "name": "notes" })).await?;
    assert!(said.contains("unknown field `name`"), "{said}");
    let rejected = load(None, SkillLoadState::NotLoaded);
    assert_eq!(
        states(&agent.reports()).last(),
        Some(&(rejected, Some(true), Some(CallRefusal::Rejected)))
    );
    assert!(!agent.shelf.is_uploading().await);
    Ok(())
}

#[tokio::test]
async fn a_failed_upload_says_what_the_server_said() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    agent.shelf.install("id-1", "notes", "text")?;
    let full = RemoteError::new(ErrorCode::InsufficientSpace, "the disk is full");
    let (said, is_error) = load_with(&agent, "id-1", Err(CallError::Remote(full))).await?;
    assert!(
        is_error
            && said.contains(
                "could not be uploaded to the server \"build box\": the disk is full. Tell the user"
            ),
        "{said}"
    );
    let failed = SkillLoadState::UploadFailed {
        detail: "the disk is full".to_owned(),
    };
    assert_eq!(
        states(&agent.reports()).last(),
        Some(&(load(Some("notes"), failed), Some(true), None))
    );
    Ok(())
}

/// The reminder that comes with the connection names the skill for both the agent and the user.
#[tokio::test]
async fn without_a_connection_nothing_is_loaded_and_nothing_replaces_it() -> TestResult {
    let world = World::new()?;
    let agent = Agent::of(&world).await?;
    agent.shelf.install("id-1", "notes", "text")?;
    let (said, is_error) = agent.call(LOAD, skill("id-1")).await?;
    assert!(is_error);
    for expected in [
        "Skill \"notes\" was not loaded.",
        "Do not use a skill of the same name or its scripts on this computer",
        "load it with the same skill_id",
    ] {
        assert!(said.contains(expected), "{said}");
    }
    let reports = agent.reports();
    let not_loaded = load(Some("notes"), SkillLoadState::NotLoaded);
    assert_eq!(
        states(&reports).last(),
        Some(&(not_loaded, Some(true), Some(CallRefusal::Disconnected)))
    );
    let summary = reports.last().map(CallReport::summary);
    assert_eq!(summary.as_deref(), Some("notes (skill_id: id-1)"));
    Ok(())
}

/// The agent was told to ask again and may have ended its turn, so it has to hear of the loss.
#[tokio::test]
async fn an_upload_that_is_lost_after_the_answer_is_reported_like_a_call_without_connection()
-> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    agent.shelf.install("id-1", "notes", "text")?;
    let (said, upload) = tokio::join!(agent.call(LOAD, skill("id-1")), outlasting(&agent));
    assert!(said?.0.contains("is still being uploaded"));
    agent.reports();
    world.show_status(ConnectionStatus {
        state: ConnectionState::Reconnecting { last: None },
        ..ConnectionStatus::default()
    });
    upload?.end(Err(CallError::Lost))?;
    let ended = async {
        loop {
            if let Some(end) = agent.reports().pop().and_then(|report| report.end) {
                return end;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let end = tokio::time::timeout(PATIENCE, ended).await?;
    assert_eq!(
        (end.refusal, end.resumes),
        (Some(CallRefusal::Disconnected), Some(0))
    );
    Ok(())
}

/// The upload that begins next, once the call that waits for it has run out of time.
async fn outlasting(agent: &Agent) -> TestResult<Upload> {
    let upload = agent.shelf.upload().await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(46)).await;
    tokio::time::resume();
    upload
}

/// Ora is still finding out what became of earlier operations, which has nothing to do with it.
#[tokio::test]
async fn a_skill_is_loaded_while_earlier_operations_are_looked_up() -> TestResult {
    let mut world = World::new()?;
    world.log_in_deaf().await?;
    let agent = Agent::of(&world).await?;
    agent.shelf.install("id-1", "notes", "text")?;
    let (_, is_error) = load_with(&agent, "id-1", Ok(directory()?)).await?;
    assert!(!is_error);
    world.listen_again()
}

/// The user sees an upload move, on the card of every call that waits for it.
#[tokio::test]
async fn an_upload_tells_how_far_it_is() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    agent.shelf.install("id-1", "notes", "text")?;
    let progress = |sent| {
        let progress = UploadProgress { sent, total: 100 };
        load(Some("notes"), SkillLoadState::Loading(Some(progress)))
    };
    let watching = async {
        let upload = agent.shelf.upload().await?;
        for sent in [10, 60] {
            upload.advance(UploadProgress { sent, total: 100 });
            while states(&agent.reports()).last() != Some(&(progress(sent), None, None)) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        upload.end(Ok(directory()?))
    };
    let (said, watched) = tokio::join!(
        agent.call(LOAD, skill("id-1")),
        tokio::time::timeout(PATIENCE, watching)
    );
    watched??;
    let (said, is_error) = said?;
    assert!(!is_error && said.contains("is ready"), "{said}");
    Ok(())
}

/// The answer comes in time, the upload goes on, and each call keeps a card of its own.
#[tokio::test]
async fn a_long_upload_goes_on_and_every_card_is_brought_to_an_end() -> TestResult {
    let world = World::connected().await?;
    let agent = Agent::of(&world).await?;
    agent.shelf.install("id-1", "notes", "text")?;
    let (said, upload) = tokio::join!(agent.call(LOAD, skill("id-1")), outlasting(&agent));
    let ((said, is_error), upload) = (said?, upload?);
    assert!(
        !is_error && said.contains("is still being uploaded") && said.contains("not a failure"),
        "{said}"
    );
    let loading = (
        load(Some("notes"), SkillLoadState::Loading(None)),
        None,
        None,
    );
    assert_eq!(states(&agent.reports()).last(), Some(&loading));

    let again = async {
        // The second call is under way once it is reported by name.
        while states(&agent.reports()).last() != Some(&loading) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(!agent.shelf.is_uploading().await, "a second upload began");
        upload.end(Ok(directory()?))
    };
    let (said, ended) = tokio::join!(agent.call(LOAD, skill("id-1")), again);
    ended?;
    let (said, is_error) = said?;
    assert!(!is_error && said.contains("is ready"), "{said}");

    let ready = SkillLoadState::Ready {
        directory: directory()?,
    };
    let mut ended = Vec::new();
    let both = async {
        while ended.len() < 2 {
            ended.extend(states(&agent.reports()));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(PATIENCE, both).await?;
    let ready = (load(Some("notes"), ready), Some(false), None);
    assert_eq!(ended, [ready.clone(), ready]);
    Ok(())
}
