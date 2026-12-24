//! Bringing a skill to the server and telling the agent where it is.

use std::collections::HashMap;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ora_domain::RemoteConnectionId;
use ora_remote::{CallError, HelperLink};
use ora_remote_protocol::{RemotePath, Sha256Digest};
use serde_json::Value;
use tokio::sync::watch;

use super::{SkillLoad, SkillLoadState, SkillPackage, SkillProblem, Skills, UploadProgress};
use crate::Servers;
use crate::arguments::{LoadSkill, parse};
use crate::call::{Answer, Call, Patience};
use crate::catalog::{SKILL_ID_ARGUMENT, Tool};
use crate::output::{READ_LINES, TEXT_BYTES};
use crate::report::CallRefusal;
use crate::server::lock;
use crate::wording::{DO_NOT_RETRY, unreachable};

type Delivered = Result<RemotePath, CallError>;

/// Pause between two reports of how far an upload is. Each one makes clients ask for it.
const PROGRESS_PAUSE: Duration = Duration::from_millis(500);

/// What is on its way to servers. Calls that want the same content over the same stream share one
/// upload, which goes on when none of them waits any more.
#[derive(Default)]
pub(crate) struct Uploads(Mutex<HashMap<(RemoteConnectionId, Sha256Digest), Upload>>);

struct Upload {
    link: HelperLink,
    watched: Watched,
}

#[derive(Clone)]
struct Watched {
    /// `None` until it is over.
    outcome: watch::Receiver<Option<Delivered>>,
    progress: watch::Receiver<Option<UploadProgress>>,
}

impl Uploads {
    fn join<S: Skills>(
        self: &Arc<Self>,
        skills: &Arc<S>,
        connection: &RemoteConnectionId,
        link: HelperLink,
        package: SkillPackage,
    ) -> Watched {
        let key = (connection.clone(), package.manifest().digest());
        let mut uploads = lock(&self.0);
        let running = uploads
            .get(&key)
            // The sender is gone if the upload failed inside Ora.
            .filter(|upload| upload.link == link && upload.watched.outcome.has_changed().is_ok());
        if let Some(upload) = running {
            return upload.watched.clone();
        }
        let (sender, outcome) = watch::channel(None);
        let (told, progress) = watch::channel(None);
        let watched = Watched { outcome, progress };
        let upload = Upload {
            link: link.clone(),
            watched: watched.clone(),
        };
        uploads.insert(key.clone(), upload);
        let (this, skills) = (Arc::clone(self), Arc::clone(skills));
        tokio::spawn(async move {
            let delivered = skills.deliver(&link, &package, &told).await;
            lock(&this.0).retain(|other, upload| *other != key || upload.link != link);
            sender.send_replace(Some(delivered));
        });
        watched
    }
}

/// Waits for the end of an upload.
async fn settled(mut outcome: watch::Receiver<Option<Delivered>>) -> Delivered {
    let delivered = outcome.wait_for(Option::is_some).await;
    delivered
        .ok()
        .and_then(|delivered| delivered.clone())
        .unwrap_or_else(|| {
            Err(CallError::UnreadableReply(
                "the upload failed inside Ora".to_owned(),
            ))
        })
}

impl<S: Servers + Skills> Call<S> {
    /// Answers within the time of one call. An upload that takes longer goes on, and what becomes
    /// of it is reported for this call, although the agent has to ask again.
    pub(crate) async fn load_skill(self, arguments: Value) -> Answer {
        let answer = match parse::<LoadSkill>(arguments) {
            Ok(LoadSkill { skill_id }) => match self.servers.package(&skill_id).await {
                Ok(package) => return self.bring(package).await,
                Err(problem) => self.explain(&skill_id, problem),
            },
            Err(problem) => {
                self.know(None, SkillLoadState::NotLoaded);
                Answer::failed(problem).refused(CallRefusal::Rejected)
            }
        };
        self.reporter.end(&answer);
        answer
    }

    async fn bring(self, package: SkillPackage) -> Answer {
        self.know(Some(&package.name), SkillLoadState::Loading(None));
        self.reporter.send();
        let connection = &self.desk.spec.connection;
        // Loading changes nothing for the user, so it does not wait until earlier operations have
        // been looked up, and an upload that broke is simply made again.
        let mut patience = Patience::of(&self);
        let upload = loop {
            let link = match patience.link().await {
                Ok(link) => link,
                Err(unreachable) => {
                    let answer = self.not_loaded(&package.name, unreachable);
                    self.reporter.end(&answer);
                    return answer;
                }
            };
            let upload = self
                .uploads
                .join(&self.servers, connection, link, package.clone());
            match tokio::time::timeout_at(self.deadline, self.follow(&package.name, upload.clone()))
                .await
            {
                Ok(Err(CallError::NotSent(_) | CallError::Lost)) => {}
                Ok(delivered) => {
                    let answer = self.conclude(&package, delivered).await;
                    self.reporter.end(&answer);
                    return answer;
                }
                Err(_) => break upload,
            }
        };
        let answer = Answer::done(format!(
            "Skill \"{}\" is still being uploaded to the server \"{}\". This is not a failure: \
             call {} again with the same {SKILL_ID_ARGUMENT} to go on waiting for it.",
            package.name,
            self.servers.name(connection).await,
            Tool::LoadSkill.name(),
        ));
        tokio::spawn(async move {
            let delivered = self.follow(&package.name, upload).await;
            let answer = self.conclude(&package, delivered).await;
            self.reporter.end(&answer);
        });
        answer
    }

    /// Waits for the end of an upload and reports now and then how far it is.
    async fn follow(&self, name: &str, upload: Watched) -> Delivered {
        let Watched {
            outcome,
            mut progress,
        } = upload;
        let mut over = pin!(settled(outcome));
        progress.mark_changed();
        loop {
            tokio::select! {
                biased;
                delivered = &mut over => return delivered,
                Ok(()) = progress.changed() => {}
            }
            let latest = *progress.borrow_and_update();
            if latest.is_some() {
                self.know(Some(name), SkillLoadState::Loading(latest));
                self.reporter.send();
                if let Ok(delivered) = tokio::time::timeout(PROGRESS_PAUSE, &mut over).await {
                    return delivered;
                }
            }
        }
    }

    fn know(&self, name: Option<&str>, state: SkillLoadState) {
        self.reporter.know_skill(SkillLoad {
            name: name.map(str::to_owned),
            state,
        });
    }

    /// Why this id cannot be loaded, whatever the server does.
    fn explain(&self, id: &str, problem: SkillProblem) -> Answer {
        match problem {
            SkillProblem::Removed => {
                self.know(None, SkillLoadState::Removed);
                Answer::failed(format!(
                    "There is no skill with the {SKILL_ID_ARGUMENT} \"{id}\" any more. Do not load \
                     it again, and do not use another skill of the same name in its place. Tell \
                     the user that it was removed."
                ))
                .showing("")
            }
            SkillProblem::Unsuited { name, reason } => {
                let answer = Answer::failed(format!(
                    "Skill \"{name}\" cannot be used for a project on a server: {reason}. Do not \
                     load it again, and do not use another skill of the same name in its place. \
                     Tell the user."
                ));
                self.know(Some(&name), SkillLoadState::Unsuited(reason));
                answer.showing("")
            }
            SkillProblem::Unreadable { name, detail } => {
                let shown = name.as_deref().unwrap_or(id);
                let answer = Answer::failed(format!(
                    "Ora cannot read the files of skill \"{shown}\" on this computer: {detail}. \
                     Nothing was uploaded. Tell the user, and do not look for the skill on this \
                     computer yourself."
                ));
                self.know(name.as_deref(), SkillLoadState::Unreadable { detail });
                answer.showing("")
            }
        }
    }

    async fn conclude(&self, package: &SkillPackage, delivered: Delivered) -> Answer {
        let name = &package.name;
        let detail = match delivered {
            Ok(directory) => {
                let server = self.servers.name(&self.desk.spec.connection).await;
                let answer = Answer::done(ready(package, &server, &directory)).showing("");
                self.know(Some(name), SkillLoadState::Ready { directory });
                return answer;
            }
            Err(CallError::NotSent(_) | CallError::Lost) => {
                return self.not_loaded(name, unreachable(&self.place().await));
            }
            Err(CallError::Remote(error)) => error.message,
            Err(CallError::UnreadableReply(detail)) => detail,
        };
        let server = self.servers.name(&self.desk.spec.connection).await;
        let answer = Answer::failed(format!(
            "Skill \"{name}\" could not be uploaded to the server \"{server}\": {detail}. Tell the \
             user, and load it again only when the cause is gone. {DO_NOT_RETRY}"
        ));
        self.know(Some(name), SkillLoadState::UploadFailed { detail });
        answer.showing("")
    }

    /// Adds to why the server cannot be used what follows for the skill.
    fn not_loaded(&self, name: &str, mut unreachable: Answer) -> Answer {
        self.know(Some(name), SkillLoadState::NotLoaded);
        unreachable.text = format!(
            "Skill \"{name}\" was not loaded. {} Do not use a skill of the same name or its \
             scripts on this computer in its place. If you still need the skill when the server \
             can be used again, load it with the same {SKILL_ID_ARGUMENT}.",
            unreachable.text
        );
        unreachable
    }
}

fn ready(package: &SkillPackage, server: &str, directory: &RemotePath) -> String {
    let text = package.instructions();
    let (read, exec) = (Tool::Read.name(), Tool::Exec.name());
    let (part, rest) = match first_part(text) {
        Some((part, next_line)) => (
            part,
            format!(
                "SKILL.md is long, and only its beginning follows. Before you act on it, read the \
                 rest: {read} with the path {directory}/SKILL.md and start_line {next_line}.\n"
            ),
        ),
        None => (text, String::new()),
    };
    format!(
        "Skill \"{}\" is ready on the server \"{server}\".\n\
         Directory on the server: {directory}\n\
         Relative paths below resolve against this directory. Read its files with {read} and run \
         its scripts with {exec}. If the directory is missing later, load the skill again with the \
         same {SKILL_ID_ARGUMENT}.\n{rest}\n{part}",
        package.name
    )
}

/// The lines that fit into one answer and the number of the next one. `None` if all of them do.
fn first_part(text: &str) -> Option<(&str, usize)> {
    let (mut end, mut lines) = (0, 0);
    for line in text.split_inclusive('\n') {
        if lines == READ_LINES as usize || end + line.len() > TEXT_BYTES as usize {
            return Some((&text[..end], lines + 1));
        }
        end += line.len();
        lines += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn long_instructions_say_where_they_go_on() {
        let line = format!("{}\n", "x".repeat(99));
        let fitting = TEXT_BYTES as usize / line.len();
        assert_eq!(first_part(&line.repeat(fitting)), None);
        assert_eq!(
            first_part(&line.repeat(fitting + 5)).map(|(part, next)| (part.len(), next)),
            Some((fitting * line.len(), fitting + 1))
        );
        let lines = READ_LINES as usize;
        assert_eq!(first_part(&"\n".repeat(lines)), None);
        assert_eq!(
            first_part(&"\n".repeat(lines + 1)).map(|(part, next)| (part.len(), next)),
            Some((lines, lines + 1))
        );
    }
}
