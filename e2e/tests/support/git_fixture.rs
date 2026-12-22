//! Git fixture commands isolated from repository and configuration overrides in the host shell.

use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

/// Runs Git inside `worktree` against an empty temporary configuration while removing ambient
/// repository, index, object store, and configuration overrides that would redirect the fixture
/// elsewhere. The override list comes from gitlancer so fixture and production stay in step.
pub(crate) fn fixture_git(worktree: &Path, args: &[&str]) -> io::Result<String> {
    let config = worktree.with_file_name("gitconfig");
    if !config.exists() {
        fs::write(&config, "")?;
    }
    let mut command = Command::new("git");
    command.args(args).current_dir(worktree);
    // Clear inherited overrides before applying the fixture's own configuration variables, so
    // those variables stay authoritative even if their names join the shared override list later.
    gitlancer::clear_repository_overrides(&mut command);
    command
        .env("GIT_CONFIG_GLOBAL", &config)
        .env("GIT_CONFIG_SYSTEM", &config);
    let output = command.output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    String::from_utf8(output.stdout).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::fixture_git;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const CHILD_ROOT: &str = "ORA_TEST_GIT_FIXTURE_DECOY_CHILD_ROOT";
    const TEST_NAME: &str = "fixture_git_ignores_decoy_git_environment";

    /// Uses lowercase variable names on Windows so the regression proves the fixture isolation is
    /// case-insensitive wherever the operating system treats environment names that way.
    fn decoy_name(name: &str) -> String {
        if cfg!(windows) {
            name.to_ascii_lowercase()
        } else {
            name.to_owned()
        }
    }

    /// Creates a real repository plus every decoy target the polluted child process points at.
    fn prepare_decoy_root(
        root: &Path,
    ) -> std::io::Result<(PathBuf, PathBuf, PathBuf, PathBuf, PathBuf, PathBuf)> {
        let real = root.join("real");
        let decoy = root.join("decoy");
        fs::create_dir_all(&real)?;
        fs::create_dir_all(&decoy)?;
        fixture_git(&real, &["init", "--quiet"])?;
        fixture_git(&decoy, &["init", "--quiet"])?;
        let objects = root.join("decoy-objects");
        let common = root.join("decoy-common");
        fs::create_dir_all(&objects)?;
        fs::create_dir_all(&common)?;
        let index = root.join("decoy.index");
        let config = root.join("decoy.gitconfig");
        fs::write(&config, "[ora]\n\tdecoyfile = 1\n")?;
        Ok((real, decoy, objects, common, index, config))
    }

    /// Verifies fixture Git ignores ambient repository, index, object store, and config overrides,
    /// writes only to the fixture checkout, and leaves every decoy target untouched.
    #[test]
    fn fixture_git_ignores_decoy_git_environment() -> std::io::Result<()> {
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            let root = PathBuf::from(root);
            let real = root.join("real");
            fs::write(real.join("probe.txt"), "probe\n")?;
            fixture_git(&real, &["add", "probe.txt"])?;
            fixture_git(
                &real,
                &[
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.test",
                    "commit",
                    "--no-gpg-sign",
                    "-m",
                    "real commit",
                ],
            )?;
            let configured = fixture_git(&real, &["config", "--list"])?;
            for marker in [
                "decoyfile",
                "decoyparameters",
                "decoycount",
                "decoyglobal",
                "decoyhome",
            ] {
                assert!(
                    !configured.contains(marker),
                    "decoy configuration leaked ({marker}): {configured}"
                );
            }
            return Ok(());
        }

        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let (real, decoy, objects, common, index, config) = prepare_decoy_root(root)?;
        let ambient_config = root.join("decoy-global.gitconfig");
        fs::write(&ambient_config, "[ora]\n\tdecoyglobal = 1\n")?;
        let decoy_home = root.join("home");
        fs::create_dir_all(&decoy_home)?;
        let home_config = decoy_home.join(".gitconfig");
        fs::write(&home_config, "[ora]\n\tdecoyhome = 1\n")?;
        let decoy_refs_before = fixture_git(
            &decoy,
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        )?;

        let output = Command::new(std::env::current_exe()?)
            .args([TEST_NAME, "--nocapture"])
            .env(CHILD_ROOT, root)
            .env("HOME", &decoy_home)
            .env("USERPROFILE", &decoy_home)
            .env("XDG_CONFIG_HOME", &decoy_home)
            .env(decoy_name("GIT_DIR"), decoy.join(".git"))
            .env(decoy_name("GIT_WORK_TREE"), &decoy)
            .env(decoy_name("GIT_COMMON_DIR"), &common)
            .env(decoy_name("GIT_INDEX_FILE"), &index)
            .env(decoy_name("GIT_OBJECT_DIRECTORY"), &objects)
            .env(decoy_name("GIT_CONFIG"), &config)
            .env(decoy_name("GIT_CONFIG_GLOBAL"), &ambient_config)
            .env(decoy_name("GIT_CONFIG_SYSTEM"), &ambient_config)
            .env(
                decoy_name("GIT_CONFIG_PARAMETERS"),
                "'ora.decoyparameters'='1'",
            )
            .env(decoy_name("GIT_CONFIG_COUNT"), "1")
            .env(decoy_name("GIT_CONFIG_KEY_0"), "ora.decoycount")
            .env(decoy_name("GIT_CONFIG_VALUE_0"), "1")
            .output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "child failed\nstdout: {stdout}\nstderr: {stderr}"
        );

        // The fixture commit landed in the real repository with its file present.
        assert!(
            !fixture_git(&real, &["rev-parse", "--verify", "HEAD"])?
                .trim()
                .is_empty()
        );
        assert_eq!(
            fixture_git(&real, &["show", "--format=", "--name-only", "HEAD"])?.trim(),
            "probe.txt"
        );
        assert_eq!(
            fixture_git(
                &decoy,
                &["for-each-ref", "--format=%(refname) %(objectname)"]
            )?,
            decoy_refs_before
        );
        assert!(!index.exists(), "decoy GIT_INDEX_FILE was written");
        assert_eq!(
            fs::read_dir(&objects)?.count(),
            0,
            "decoy GIT_OBJECT_DIRECTORY was written"
        );
        assert_eq!(
            fs::read_dir(&common)?.count(),
            0,
            "decoy GIT_COMMON_DIR was written"
        );
        assert_eq!(
            fs::read_to_string(&config)?,
            "[ora]\n\tdecoyfile = 1\n",
            "decoy GIT_CONFIG was modified"
        );
        assert_eq!(
            fs::read_to_string(&ambient_config)?,
            "[ora]\n\tdecoyglobal = 1\n",
            "ambient GIT_CONFIG_GLOBAL/SYSTEM file was modified"
        );
        assert_eq!(
            fs::read_to_string(&home_config)?,
            "[ora]\n\tdecoyhome = 1\n",
            "ambient HOME config file was modified"
        );
        Ok(())
    }
}
