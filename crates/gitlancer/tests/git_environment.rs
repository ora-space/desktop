use gitlancer::git::status::StatusRequest;
use gitlancer::git::worktree::FindWorktreeRequest;
use gitlancer::{
    CliGitRunner, Git, GitCommand, GitEnv, GitExecError, GitIntent, GitRunner, RepoRoot,
    SnapshotWorktreeRequest,
};
use ora_test_support::GitTestScaffold as TestScaffold;
use ora_utils::path::canonicalize;
use pretty_assertions::assert_eq;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const CHILD_MARKER: &str = "ORA_TEST_GIT_ENV_ISOLATION_CHILD";
const TEST_NAME: &str = "isolated_runner_ignores_ambient_repository_overrides";

/// Uses lowercase variable names on Windows so the regression proves the isolation is
/// case-insensitive wherever the operating system treats environment names that way.
fn decoy_name(name: &str) -> String {
    if cfg!(windows) {
        name.to_ascii_lowercase()
    } else {
        name.to_owned()
    }
}

/// Seeds one repository with one committed file so real and decoy history are distinguishable.
fn seed_repository(scaffold: &TestScaffold, file_name: &str) {
    scaffold
        .write_file(scaffold.repo_path(), file_name, "seed\n")
        .expect("write seed file");
    scaffold
        .stage_all_and_commit("chore: seed repository")
        .expect("create initial commit");
}

/// Overwrites a tracked fixture file and commits the new content.
fn commit_update(scaffold: &TestScaffold, file_name: &str, contents: &str, message: &str) {
    scaffold
        .write_file(scaffold.repo_path(), file_name, contents)
        .expect("write updated file");
    scaffold
        .stage_all_and_commit(message)
        .expect("commit update");
}

/// Lists every ref with its object id through the isolated test fixture.
fn refs(scaffold: &TestScaffold) -> String {
    scaffold
        .run_git(["for-each-ref", "--format=%(refname) %(objectname)"])
        .expect("list refs")
}

/// Lists every file below `directory` as sorted relative paths so any write stands out.
fn directory_files(directory: &Path) -> Vec<PathBuf> {
    fn collect(base: &Path, current: &Path, files: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(current)
            .unwrap_or_else(|error| panic!("read {}: {error}", current.display()))
            .filter_map(Result::ok)
        {
            let path = entry.path();
            if path.is_dir() {
                collect(base, &path, files);
            } else {
                files.push(
                    path.strip_prefix(base)
                        .expect("entry stays below base")
                        .to_path_buf(),
                );
            }
        }
    }
    let mut files = Vec::new();
    collect(directory, directory, &mut files);
    files.sort();
    files
}

/// Runs one read-only query through the production CLI runner so decoy variables meet the same
/// isolation a real caller gets.
fn run_isolated(cwd: &Path, args: &[&str]) -> Result<String, GitExecError> {
    CliGitRunner
        .run(&GitCommand::new(
            cwd.to_path_buf(),
            args.iter().map(|arg| (*arg).to_owned()).collect(),
            GitEnv::default(),
            GitIntent::ReadOnly,
        ))
        .map(|output| output.stdout)
}

/// Paths passed from the parent fixture setup into the polluted child process.
struct DecoyPaths {
    real: PathBuf,
    decoy: PathBuf,
    replace: PathBuf,
    objects: PathBuf,
    common: PathBuf,
    config: PathBuf,
    decoy_commit: String,
}

impl DecoyPaths {
    /// Reads the paths the parent exported for the polluting child process.
    fn from_environment() -> Self {
        let path = |name: &str| {
            PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("missing {name}")))
        };
        Self {
            real: path("ORA_TEST_GIT_ENV_REAL"),
            decoy: path("ORA_TEST_GIT_ENV_DECOY"),
            replace: path("ORA_TEST_GIT_ENV_REPLACE"),
            objects: path("ORA_TEST_GIT_ENV_DECOY_OBJECTS"),
            common: path("ORA_TEST_GIT_ENV_DECOY_COMMON"),
            config: path("ORA_TEST_GIT_ENV_DECOY_CONFIG"),
            decoy_commit: std::env::var("ORA_TEST_GIT_ENV_DECOY_COMMIT")
                .expect("missing ORA_TEST_GIT_ENV_DECOY_COMMIT"),
        }
    }
}

/// Verifies every production Git command ignores host repository, index, object, discovery,
/// history, and config overrides: reads, config lookup, and mutations stay in the real repository,
/// while the decoy repository, objects, common dir, index, config, shallow, and graft files remain
/// untouched.
#[test]
fn isolated_runner_ignores_ambient_repository_overrides() {
    if std::env::var_os(CHILD_MARKER).is_some() {
        run_polluted_child(DecoyPaths::from_environment());
        return;
    }

    let real = TestScaffold::new("git-env-isolation").expect("create real scaffold");
    seed_repository(&real, "real.txt");
    commit_update(&real, "real.txt", "updated\n", "chore: update real file");
    fs::create_dir_all(real.repo_path().join("nested").join("deep"))
        .expect("create nested directory for discovery");
    let real_head = real
        .run_git(["rev-parse", "HEAD"])
        .expect("read real head")
        .trim()
        .to_owned();

    let replace = TestScaffold::new("git-env-replace").expect("create replace scaffold");
    seed_repository(&replace, "history.txt");
    commit_update(
        &replace,
        "history.txt",
        "replaced\n",
        "chore: update history file",
    );
    let replace_head = replace
        .run_git(["rev-parse", "HEAD"])
        .expect("read replace head")
        .trim()
        .to_owned();
    let replace_parent = replace
        .run_git(["rev-parse", "HEAD~1"])
        .expect("read replace parent")
        .trim()
        .to_owned();
    replace
        .run_git(["replace", replace_head.as_str(), replace_parent.as_str()])
        .expect("create replace ref");

    let decoy = TestScaffold::new("git-env-decoy").expect("create decoy scaffold");
    seed_repository(&decoy, "decoy.txt");
    decoy
        .write_file(decoy.repo_path(), "decoy-staged.txt", "staged\n")
        .expect("write decoy staged file");
    decoy
        .run_git(["add", "decoy-staged.txt"])
        .expect("stage decoy file");
    let decoy_commit = decoy
        .run_git(["rev-parse", "HEAD"])
        .expect("read decoy head")
        .trim()
        .to_owned();
    let decoy_refs_before = refs(&decoy);
    let replace_refs_before = refs(&replace);

    let decoy_root = decoy.sandbox_root();
    let objects = decoy_root.join("decoy-objects");
    let common = decoy_root.join("decoy-common");
    let index = decoy_root.join("decoy-index");
    let config = decoy_root.join("decoy-config");
    fs::create_dir_all(&objects).expect("create decoy object directory");
    fs::create_dir_all(&common).expect("create decoy common directory");
    let decoy_git_index = decoy.repo_path().join(".git").join("index");
    fs::copy(&decoy_git_index, &index).expect("copy decoy index target");
    fs::write(&config, "[ora]\n\tdecoyfile = 1\n").expect("write decoy config");
    let shallow = decoy_root.join("decoy-shallow");
    let graft = decoy_root.join("decoy-graft");
    fs::write(&shallow, format!("{real_head}\n")).expect("write decoy shallow file");
    fs::write(&graft, format!("{real_head}\n")).expect("write decoy graft file");

    let decoy_git_index_before = fs::read(&decoy_git_index).expect("read decoy git index");
    let decoy_index_before = fs::read(&index).expect("read copied decoy index");
    let decoy_objects_directory = decoy.repo_path().join(".git").join("objects");
    let decoy_objects_before = directory_files(&decoy_objects_directory);
    let decoy_config_before = fs::read(&config).expect("read decoy config");
    let shallow_before = fs::read(&shallow).expect("read decoy shallow file");
    let graft_before = fs::read(&graft).expect("read decoy graft file");

    let output = Command::new(std::env::current_exe().expect("current test executable"))
        .args(["--exact", TEST_NAME, "--nocapture"])
        .env(CHILD_MARKER, "1")
        .env("ORA_TEST_GIT_ENV_REAL", real.repo_path())
        .env("ORA_TEST_GIT_ENV_DECOY", decoy.repo_path())
        .env("ORA_TEST_GIT_ENV_REPLACE", replace.repo_path())
        .env("ORA_TEST_GIT_ENV_DECOY_COMMIT", &decoy_commit)
        .env("ORA_TEST_GIT_ENV_DECOY_OBJECTS", &objects)
        .env("ORA_TEST_GIT_ENV_DECOY_COMMON", &common)
        .env("ORA_TEST_GIT_ENV_DECOY_CONFIG", &config)
        .env(decoy_name("GIT_DIR"), decoy.repo_path().join(".git"))
        .env(decoy_name("GIT_WORK_TREE"), decoy.repo_path())
        .env(decoy_name("GIT_COMMON_DIR"), &common)
        .env(decoy_name("GIT_INDEX_FILE"), &index)
        .env(decoy_name("GIT_OBJECT_DIRECTORY"), &objects)
        .env(
            decoy_name("GIT_ALTERNATE_OBJECT_DIRECTORIES"),
            decoy.repo_path().join(".git").join("objects"),
        )
        .env(decoy_name("GIT_CEILING_DIRECTORIES"), real.repo_path())
        // Local Git commands do not apply GIT_NAMESPACE to their ref lookups, so it has no
        // observable decoy here; the exec::env list test asserts it stays on the cleanup list.
        .env(decoy_name("GIT_NAMESPACE"), "decoy")
        .env(decoy_name("GIT_SHALLOW_FILE"), &shallow)
        .env(decoy_name("GIT_GRAFT_FILE"), &graft)
        .env(decoy_name("GIT_REPLACE_REF_BASE"), "refs/decoy-replace/")
        .env(decoy_name("GIT_NO_REPLACE_OBJECTS"), "1")
        .env(decoy_name("GIT_CONFIG"), &config)
        .env(
            decoy_name("GIT_CONFIG_PARAMETERS"),
            "'ora.decoyparameters'='1'",
        )
        .env(decoy_name("GIT_CONFIG_COUNT"), "1")
        .env(decoy_name("GIT_CONFIG_KEY_0"), "ora.decoycount")
        .env(decoy_name("GIT_CONFIG_VALUE_0"), "1")
        .output()
        .expect("run polluted child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "child failed\nstdout: {stdout}\nstderr: {stderr}"
    );

    let real_refs = refs(&real);
    assert!(
        real_refs
            .lines()
            .any(|line| line.contains("refs/ora/checkpoints/probe")),
        "real checkpoint ref missing: {real_refs}"
    );
    assert_eq!(
        fs::read_to_string(real.repo_path().join("real.txt")).expect("read real file"),
        "updated\n"
    );
    assert_eq!(
        refs(&decoy),
        decoy_refs_before,
        "decoy repository refs changed"
    );
    assert_eq!(
        refs(&replace),
        replace_refs_before,
        "replace fixture refs changed"
    );
    assert_eq!(
        fs::read(&decoy_git_index).expect("read decoy git index"),
        decoy_git_index_before,
        "decoy repository index changed"
    );
    assert_eq!(
        fs::read(&index).expect("read copied decoy index"),
        decoy_index_before,
        "decoy GIT_INDEX_FILE was modified"
    );
    assert_eq!(
        directory_files(&decoy_objects_directory),
        decoy_objects_before,
        "decoy repository objects changed"
    );
    assert_eq!(
        fs::read_dir(&objects).expect("read decoy objects").count(),
        0,
        "decoy GIT_OBJECT_DIRECTORY was written"
    );
    assert_eq!(
        fs::read_dir(&common).expect("read decoy common").count(),
        0,
        "decoy GIT_COMMON_DIR was written"
    );
    assert_eq!(
        fs::read(&config).expect("read decoy config"),
        decoy_config_before,
        "decoy GIT_CONFIG was modified"
    );
    assert_eq!(
        fs::read(&shallow).expect("read decoy shallow file"),
        shallow_before,
        "decoy GIT_SHALLOW_FILE was modified"
    );
    assert_eq!(
        fs::read(&graft).expect("read decoy graft file"),
        graft_before,
        "decoy GIT_GRAFT_FILE was modified"
    );
    assert_eq!(
        fs::read_to_string(decoy.repo_path().join("decoy.txt")).expect("read decoy worktree"),
        "seed\n"
    );
    assert_eq!(
        fs::read_to_string(decoy.repo_path().join("decoy-staged.txt"))
            .expect("read staged decoy worktree"),
        "staged\n"
    );
}

/// Runs production reads, default-index queries, config lookup, and a checkpoint mutation while
/// every decoy variable is inherited from the child process environment.
fn run_polluted_child(paths: DecoyPaths) {
    let git = Git::new(CliGitRunner);
    let real_root = canonicalize(&paths.real).expect("canonical real path");

    let root = git
        .checkout_root(&paths.real)
        .expect("checkout root under polluted environment");
    assert_eq!(root, real_root);

    let config = run_isolated(&paths.real, &["config", "--list", "--show-origin"])
        .expect("list config under polluted environment");
    for marker in [
        "ora.decoyfile",
        "ora.decoyparameters",
        "ora.decoycount",
        "decoyfile",
        "decoyparameters",
        "decoycount",
    ] {
        assert!(
            !config.contains(marker),
            "decoy configuration leaked ({marker}): {config}"
        );
    }

    // A ceiling inside the real checkout must not stop discovery from a nested directory.
    let nested = paths.real.join("nested").join("deep");
    let nested_repository = git
        .discover_repository(RepoRoot::new(&nested))
        .expect("discover real repository from nested directory under ceiling decoy");
    assert_eq!(
        nested_repository.root().as_path(),
        real_root.as_path(),
        "nested discovery must find the real repository, not stop at GIT_CEILING_DIRECTORIES"
    );
    assert_eq!(
        git.checkout_root(&nested)
            .expect("checkout root from nested directory under ceiling decoy"),
        real_root
    );

    let repository = git
        .discover_repository(RepoRoot::new(&paths.real))
        .expect("discover real repository");
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: &paths.real,
        })
        .expect("find real worktree");

    // A default-index query must read the real repository's index and never the decoy index.
    let status = git
        .status(StatusRequest {
            worktree: &worktree,
        })
        .expect("status under polluted environment");
    assert_eq!(
        status.entries,
        Vec::new(),
        "status must read the real repository's clean default index"
    );
    let tracked = run_isolated(&paths.real, &["ls-files", "-z"])
        .expect("list default index under polluted environment");
    assert_eq!(
        tracked
            .split('\0')
            .filter(|path| !path.is_empty())
            .collect::<Vec<_>>(),
        vec!["real.txt"],
        "ls-files must read the real repository's default index, not the decoy GIT_INDEX_FILE"
    );

    let snapshot = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "probe",
            message: "probe checkpoint",
        })
        .expect("snapshot under polluted environment");
    assert!(!snapshot.commit_oid.is_empty());

    // The decoy repository's objects must stay unreachable through alternate object directories.
    run_isolated(&paths.real, &["cat-file", "-e", "HEAD"])
        .expect("real HEAD object remains readable");
    assert!(
        matches!(
            run_isolated(
                &paths.real,
                &["cat-file", "-e", paths.decoy_commit.as_str()]
            ),
            Err(GitExecError::NonZeroExit { .. })
        ),
        "decoy object store was reachable through GIT_ALTERNATE_OBJECT_DIRECTORIES"
    );

    // Shallow and graft decoys must not truncate the real two-commit history.
    let history_count = run_isolated(&paths.real, &["rev-list", "--count", "HEAD"])
        .expect("count real history under polluted environment");
    assert_eq!(
        history_count.trim(),
        "2",
        "GIT_SHALLOW_FILE or GIT_GRAFT_FILE decoy cut the real history"
    );

    // Replace-related decoys must not disable the fixture repository's own replace ref.
    let replaced = run_isolated(&paths.replace, &["show", "HEAD:history.txt"])
        .expect("read replaced history under polluted environment");
    assert_eq!(
        replaced, "seed\n",
        "GIT_REPLACE_REF_BASE or GIT_NO_REPLACE_OBJECTS decoy disabled the repository's replace ref"
    );

    assert!(
        !paths.objects.exists() || fs::read_dir(&paths.objects).unwrap().count() == 0,
        "child wrote decoy objects: {}",
        paths.objects.display()
    );
    assert!(
        !paths.common.exists() || fs::read_dir(&paths.common).unwrap().count() == 0,
        "child wrote decoy common dir: {}",
        paths.common.display()
    );
    assert_eq!(
        fs::read_to_string(&paths.config).expect("read decoy config"),
        "[ora]\n\tdecoyfile = 1\n",
    );
    let decoy_head = fs::read_to_string(paths.decoy.join("decoy.txt")).expect("read decoy file");
    assert_eq!(decoy_head, "seed\n");
}
