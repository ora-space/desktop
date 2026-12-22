use std::collections::BTreeMap;

/// Variable Git reads to learn how many command-scoped config entries the environment carries.
const GIT_CONFIG_COUNT: &str = "GIT_CONFIG_COUNT";

/// Host environment variables that redirect Git to another repository, index, object store,
/// discovery boundary, ref namespace, history view, or injected configuration instead of the
/// working directory chosen by the caller.
///
/// This list is the complete isolation guarantee: only these inherited variables are cleared.
/// User configuration sources (`GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`) and identity, transport,
/// or display variables (`GIT_AUTHOR_*`, `GIT_SSL_*`, `GIT_EXTERNAL_DIFF`, ...) stay inherited so
/// commits and network operations keep the user's own setup. A command that needs a value for
/// any cleared variable sets it through [`GitEnv`] after this cleanup runs.
const REPOSITORY_OVERRIDE_VARIABLES: [&str; 15] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    // Git applies the namespace mainly to server-side ref advertisement; local commands clear it
    // as defense in depth so no inherited namespace can leak into a future server-side call.
    "GIT_NAMESPACE",
    "GIT_SHALLOW_FILE",
    "GIT_GRAFT_FILE",
    "GIT_REPLACE_REF_BASE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
];

/// Removes every inherited repository override before a command applies its own environment.
///
/// Only the variables in [`REPOSITORY_OVERRIDE_VARIABLES`] are cleared; `PATH`, `HOME`, user
/// configuration sources, and all other inherited Git variables keep their host values. The list
/// is applied before a command's own environment so intentional command-scoped values still win.
///
/// `Command::env_remove` matches variable names case-insensitively on Windows, so a host that
/// exports `git_dir` is isolated the same way as one exporting `GIT_DIR`.
pub fn clear_repository_overrides(command: &mut std::process::Command) {
    for variable in REPOSITORY_OVERRIDE_VARIABLES {
        command.env_remove(variable);
    }
}

/// Holds the stable environment contract used for automated Git invocations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitEnv {
    pub terminal_prompt: bool,
    /// Locale exported as `LANG`. A caller-level `LC_ALL` still outranks it; commands whose
    /// diagnostics are classified by text opt into [`GitEnv::with_english_messages`].
    pub lang: String,
    pub pager: String,
    pub variables: BTreeMap<String, String>,
}

impl GitEnv {
    /// Returns conservative automation defaults so Git behaves predictably under an agent runtime.
    pub fn automation_defaults() -> Self {
        Self {
            terminal_prompt: false,
            lang: "C".to_string(),
            pager: "cat".to_string(),
            variables: BTreeMap::new(),
        }
    }

    /// Adds one command-scoped environment variable without weakening automation defaults.
    pub fn with_variable(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.variables.insert(name.into(), value.into());
        self
    }

    /// Pins `LC_ALL=C` for this command only, so a localized caller environment cannot translate
    /// the diagnostics its caller classifies by their English text.
    ///
    /// Not a default: `LC_ALL` also overrides `LC_CTYPE` for everything Git starts, hooks included,
    /// which commit and push must not impose on a user's UTF-8 setup.
    pub fn with_english_messages(self) -> Self {
        self.with_variable("LC_ALL", "C")
    }

    /// Adds one command-scoped Git config entry that outranks every config file.
    ///
    /// The entry travels through `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_n`/`GIT_CONFIG_VALUE_n` rather
    /// than `-c` so values such as credential-bearing proxy URLs stay out of the logged argv.
    pub fn with_config(self, key: impl Into<String>, value: impl Into<String>) -> Self {
        let index = self
            .variables
            .get(GIT_CONFIG_COUNT)
            .and_then(|count| count.parse::<usize>().ok())
            .unwrap_or(0);
        self.with_variable(format!("GIT_CONFIG_KEY_{index}"), key)
            .with_variable(format!("GIT_CONFIG_VALUE_{index}"), value)
            .with_variable(GIT_CONFIG_COUNT, (index + 1).to_string())
    }
}

impl Default for GitEnv {
    /// Uses automation-safe defaults because an AI-oriented runtime should be deterministic by default.
    fn default() -> Self {
        Self::automation_defaults()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Verifies the isolation list covers every repository, index, object store, discovery,
    /// ref-namespace, history-view, and config override that can redirect a host process's Git
    /// command.
    #[test]
    fn repository_override_list_covers_host_git_redirects() {
        assert_eq!(
            REPOSITORY_OVERRIDE_VARIABLES,
            [
                "GIT_DIR",
                "GIT_WORK_TREE",
                "GIT_COMMON_DIR",
                "GIT_INDEX_FILE",
                "GIT_OBJECT_DIRECTORY",
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                "GIT_CEILING_DIRECTORIES",
                "GIT_NAMESPACE",
                "GIT_SHALLOW_FILE",
                "GIT_GRAFT_FILE",
                "GIT_REPLACE_REF_BASE",
                "GIT_NO_REPLACE_OBJECTS",
                "GIT_CONFIG",
                "GIT_CONFIG_PARAMETERS",
                "GIT_CONFIG_COUNT",
            ]
        );
    }

    /// Verifies successive config entries take consecutive indices alongside plain variables.
    #[test]
    fn config_entries_are_numbered_in_insertion_order() {
        let env = GitEnv::default()
            .with_variable("GIT_TERMINAL_PROMPT", "0")
            .with_config("http.proxy", "")
            .with_config("http.https://example.com.proxy", "http://proxy:8080");

        assert_eq!(
            env.variables,
            BTreeMap::from(
                [
                    ("GIT_TERMINAL_PROMPT", "0"),
                    ("GIT_CONFIG_COUNT", "2"),
                    ("GIT_CONFIG_KEY_0", "http.proxy"),
                    ("GIT_CONFIG_VALUE_0", ""),
                    ("GIT_CONFIG_KEY_1", "http.https://example.com.proxy"),
                    ("GIT_CONFIG_VALUE_1", "http://proxy:8080"),
                ]
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
            )
        );
    }
}
