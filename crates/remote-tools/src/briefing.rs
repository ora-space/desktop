//! What a session's agent is told about where its project is.

use std::fmt::Write as _;

use ora_remote_protocol::{LogoutCleanup, RemotePath};

use crate::catalog::{SERVER_NAME, Tool};
use crate::wording;

/// The text for the first message of every new agent context. `cleanup` is `None` while the
/// server has not been asked yet; then the answers about running commands say it.
pub(crate) fn briefing(
    server: &str,
    project: &RemotePath,
    cleanup: Option<LogoutCleanup>,
) -> String {
    let mut text = format!(
        "The project of this session is on the server \"{server}\", in the directory {project}. It \
         is not on this computer: your working directory here is empty and only a place to start \
         from.\n\n\
         Work on the project with the tools of the MCP server \"{SERVER_NAME}\". These are their \
         exact names; depending on how you name MCP tools, the server's name stands in front:\n"
    );
    for tool in Tool::ALL {
        // Writing to a string cannot fail.
        let _ = writeln!(text, "- `{}`: {}", tool.name(), tool.summary());
    }
    let exec = Tool::Exec.name();
    let _ = write!(
        text,
        "\nYour built-in tools for files, searching and commands only act on this computer. Do \
         not use them for the project. {}\n\n\
         A command that takes longer than about 45 seconds returns an operation id and goes on. \
         Its result is sent to you after your turn has ended, so end the turn when you could only \
         wait.\n\n\
         The project's own instructions in AGENTS.md files come with this message or with the first \
         file you read or change in a directory. {exec} does not bring them: before you work on a \
         subdirectory with it, look for an AGENTS.md there and follow it.",
        wording::SAME_PATH
    );
    if let Some(note) = cleanup.and_then(wording::cleanup) {
        let _ = write!(text, "\n\n{note}");
    }
    text
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn names_every_tool_exactly() -> Result<(), Box<dyn std::error::Error>> {
        let text = briefing("build box", &RemotePath::new("/srv/shop")?, None);
        let missing: Vec<_> = Tool::ALL
            .into_iter()
            .filter(|tool| !text.contains(&format!("`{}`", tool.name())))
            .collect();
        assert_eq!(missing, []);
        assert!(!text.contains('*'), "no name is left to be guessed: {text}");
        assert!(text.contains("\"build box\", in the directory /srv/shop"));
        assert!(text.contains(wording::SAME_PATH));
        Ok(())
    }

    #[test]
    fn says_what_a_lost_connection_does_to_commands_unless_they_go_on()
    -> Result<(), Box<dyn std::error::Error>> {
        let project = RemotePath::new("/srv/shop")?;
        let silent = briefing("b", &project, None);
        let added = |cleanup| {
            briefing("b", &project, Some(cleanup))
                .strip_prefix(&silent)
                .map(|note| note.trim().to_owned())
        };
        assert_eq!(
            [
                added(LogoutCleanup::EndsProcesses),
                added(LogoutCleanup::Unknown),
                added(LogoutCleanup::KeepsProcesses),
            ],
            [
                Some(
                    "This server ends running commands when the connection to it is lost."
                        .to_owned()
                ),
                Some(
                    "It is not known whether commands on this server go on when the connection to \
                     it is lost."
                        .to_owned()
                ),
                Some(String::new()),
            ]
        );
        Ok(())
    }
}
