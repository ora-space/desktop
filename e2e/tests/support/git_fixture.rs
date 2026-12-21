//! Git fixture commands isolated from repository and configuration overrides in the host shell.

use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

/// Runs Git inside `worktree` against an empty temporary configuration while removing ambient
/// repository, index, and configuration overrides that would redirect the fixture elsewhere.
pub(crate) fn fixture_git(worktree: &Path, args: &[&str]) -> io::Result<String> {
    let config = worktree.with_file_name("gitconfig");
    if !config.exists() {
        fs::write(&config, "")?;
    }
    let output = Command::new("git")
        .args(args)
        .env("GIT_CONFIG_GLOBAL", &config)
        .env("GIT_CONFIG_SYSTEM", &config)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env_remove("GIT_CONFIG_COUNT")
        .current_dir(worktree)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    String::from_utf8(output.stdout).map_err(io::Error::other)
}
