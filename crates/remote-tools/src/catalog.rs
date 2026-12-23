//! The tools as agents see them. Names, hints and descriptions are defined here and nowhere else.

use serde_json::{Value, json};

use crate::output::{READ_LINES, SEARCH_RESULTS};

/// The MCP server's name. Agents show it in front of the tool names.
pub const SERVER_NAME: &str = "ora-remote";
/// The argument of [`Tool::LoadSkill`]. Lists of skills name it, so that agents need not guess.
pub const SKILL_ID_ARGUMENT: &str = "skill_id";

/// One tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Read,
    Search,
    Edit,
    Write,
    Exec,
    Wait,
    Stop,
    LoadSkill,
}

impl Tool {
    pub const ALL: [Self; 8] = [
        Self::Read,
        Self::Search,
        Self::Edit,
        Self::Write,
        Self::Exec,
        Self::Wait,
        Self::Stop,
        Self::LoadSkill,
    ];

    /// The exact name in requests.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Read => "remote_read",
            Self::Search => "remote_search",
            Self::Edit => "remote_edit",
            Self::Write => "remote_write",
            Self::Exec => "remote_exec",
            Self::Wait => "remote_wait",
            Self::Stop => "remote_stop",
            Self::LoadSkill => "remote_load_skill",
        }
    }

    pub(crate) fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.name() == name)
    }

    /// Whether the tool certainly changes nothing. Ora cannot tell what a command will do, so
    /// every command counts as a change. Loading a skill only writes Ora's own directory.
    pub fn is_read_only(self) -> bool {
        match self {
            Self::Read | Self::Search | Self::Wait | Self::LoadSkill => true,
            Self::Edit | Self::Write | Self::Exec | Self::Stop => false,
        }
    }

    /// One line for the session's briefing.
    pub(crate) fn summary(self) -> &'static str {
        match self {
            Self::Read => "read a text file",
            Self::Search => "search file contents or find files by name",
            Self::Edit => "replace one piece of text in a file you have read",
            Self::Write => "create a file, or replace a whole file you have read completely",
            Self::Exec => "run a shell command, in the foreground or in the background",
            Self::Wait => "get the state, result and output of an earlier command or change",
            Self::Stop => "stop a command and the processes it left behind",
            Self::LoadSkill => "get one of the skills listed for this project ready on the server",
        }
    }

    fn description(self) -> String {
        match self {
            Self::Read => format!(
                "Reads a UTF-8 text file on the server, at most {READ_LINES} lines per call. A \
                 longer file says how to continue. Read a file before you edit it, and read all \
                 of it before you replace it."
            ),
            Self::Search => format!(
                "Searches on the server: the lines of text files by regular expression, or file \
                 and directory names by glob. Files excluded by .gitignore are skipped unless \
                 include_ignored is set. Returns at most {SEARCH_RESULTS} results per call and \
                 says what was not searched."
            ),
            Self::Edit => "Edits a file on the server by replacing old_text, which must occur \
                           exactly once, with new_text. The file must have been read with \
                           remote_read and not have changed since."
                .to_owned(),
            Self::Write => "Creates a file on the server, with missing parent directories, or \
                            replaces all of an existing file that was read completely with \
                            remote_read and has not changed since."
                .to_owned(),
            Self::Exec => "Runs a shell command on the server, without input, in the project \
                           directory unless another one is given. If the command takes longer \
                           than about 45 seconds, an operation id is returned and the command \
                           goes on. A foreground command ends after its timeout, or when the \
                           user stops this turn. Set background for servers and other commands \
                           that should run until they are stopped."
                .to_owned(),
            Self::Wait => "Returns the state of an earlier remote_exec, remote_edit or \
                           remote_write of this session, with the end of its output or the part \
                           starting at the given offsets. If it is still going on, waits up to \
                           about 45 seconds for the result. Do not use this to sit out a long \
                           command: end your turn instead, and the result is sent to you."
                .to_owned(),
            Self::Stop => "Stops a command that was started with remote_exec in this session, \
                           and the processes it left behind."
                .to_owned(),
            Self::LoadSkill => "Loads one of the skills that were listed for this project. Puts \
                                the skill's own files on the server, if they are not there yet, \
                                and returns the text of its SKILL.md and its directory on the \
                                server. Takes the id from the list, not the name."
                .to_owned(),
        }
    }

    fn properties(self) -> (Value, &'static [&'static str]) {
        let path = text("Path on the server, absolute or relative to the project directory");
        let operation = text("The operation id that was returned earlier");
        match self {
            Self::Read => (
                json!({
                    "path": path,
                    "start_line": count("First line to return, counted from 1. Default: 1"),
                    "max_lines": count("Most lines to return"),
                    "continue_from": text(
                        "Continue an earlier read: the value it returned. Replaces start_line"
                    ),
                }),
                &["path"],
            ),
            Self::Search => (
                json!({
                    "mode": {
                        "type": "string",
                        "enum": ["content", "files"],
                        "description": "content: lines matching a regular expression. \
                                        files: paths matching a glob such as **/*.rs",
                    },
                    "pattern": text("The regular expression or glob"),
                    "path": text("Where to search. Default: the project directory"),
                    "globs": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Only files matching one of these globs; a leading ! excludes",
                    },
                    "ignore_case": flag("Ignore case in a content search"),
                    "include_ignored": flag("Also search files excluded by .gitignore"),
                    "skip": count("Leave out this many results, to continue an earlier search"),
                }),
                &["mode", "pattern"],
            ),
            Self::Edit => (
                json!({
                    "path": path,
                    "old_text": text("The exact text to replace; it must occur exactly once"),
                    "new_text": text("The text to put in its place"),
                }),
                &["path", "old_text", "new_text"],
            ),
            Self::Write => (
                json!({ "path": path, "content": text("The complete new content") }),
                &["path", "content"],
            ),
            Self::Exec => (
                json!({
                    "command": text("The shell command"),
                    "directory": text("Working directory. Default: the project directory"),
                    "timeout_seconds": count(
                        "Longest running time of a foreground command. Default: 1800, at most 86400"
                    ),
                    "background": flag("Return at once and keep the command running without a limit"),
                }),
                &["command"],
            ),
            Self::Wait => (
                json!({
                    "operation": operation,
                    "stdout_from": count("Return standard output from this byte offset on"),
                    "stderr_from": count("Return standard error from this byte offset on"),
                }),
                &["operation"],
            ),
            Self::Stop => (json!({ "operation": operation }), &["operation"]),
            Self::LoadSkill => (
                json!({ SKILL_ID_ARGUMENT: text("The skill_id given in the list of skills") }),
                &[SKILL_ID_ARGUMENT],
            ),
        }
    }

    /// The entry in the reply to `tools/list`.
    pub(crate) fn definition(self) -> Value {
        let (properties, required) = self.properties();
        json!({
            "name": self.name(),
            "description": self.description(),
            "inputSchema": {
                "type": "object",
                "properties": properties,
                "required": required,
                "additionalProperties": false,
            },
            "annotations": {
                "readOnlyHint": self.is_read_only(),
                "destructiveHint": !self.is_read_only(),
                "openWorldHint": false,
            },
            // Claude Code otherwise shows only the names of some tools until it searches for them.
            "_meta": { "anthropic/alwaysLoad": true },
        })
    }
}

fn text(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn count(description: &str) -> Value {
    json!({ "type": "integer", "minimum": 0, "description": description })
}

fn flag(description: &str) -> Value {
    json!({ "type": "boolean", "description": description })
}
