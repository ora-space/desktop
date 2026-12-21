use gitlancer::git::worktree::FindWorktreeRequest;
use gitlancer::{
    CliGitRunner, Git, GitCommand, GitEnv, GitIntent, GitRunner, RepoRoot, SnapshotWorktreeRequest,
};
use ora_test_support::GitTestScaffold as TestScaffold;
use ora_utils::path::canonicalize;
use pretty_assertions::assert_eq;
use std::fs;
use std::path::PathBuf;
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

/// Lists every ref with its object id through the isolated test fixture.
fn refs(scaffold: &TestScaffold) -> String {
    scaffold
        .run_git(["for-each-ref", "--format=%(refname) %(objectname)"])
        .expect("list refs")
}

/// Paths passed from the parent fixture setup into the polluted child process.
struct DecoyPaths {
    real: PathBuf,
    decoy: PathBuf,
    objects: PathBuf,
    common: PathBuf,
    index: PathBuf,
    config: PathBuf,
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
            objects: path("ORA_TEST_GIT_ENV_DECOY_OBJECTS"),
            common: path("ORA_TEST_GIT_ENV_DECOY_COMMON"),
            index: path("ORA_TEST_GIT_ENV_DECOY_INDEX"),
            config: path("ORA_TEST_GIT_ENV_DECOY_CONFIG"),
        }
    }
}

/// Verifies every production Git command ignores host repository, index, object, and config
/// overrides: reads, config lookup, and mutations stay in the real repository, while the decoy
/// repository, objects, common dir, index, and config remain untouched.
#[test]
fn isolated_runner_ignores_ambient_repository_overrides() {
    if std::env::var_os(CHILD_MARKER).is_some() {
        run_polluted_child(DecoyPaths::from_environment());
        return;
    }

    let real = TestScaffold::new("git-env-isolation").expect("create real scaffold");
    seed_repository(&real, "real.txt");
    let decoy = TestScaffold::new("git-env-decoy").expect("create decoy scaffold");
    seed_repository(&decoy, "decoy.txt");
    let decoy_refs_before = refs(&decoy);

    let decoy_root = decoy.sandbox_root();
    let objects = decoy_root.join("decoy-objects");
    let common = decoy_root.join("decoy-common");
    let index = decoy_root.join("decoy-index");
    let config = decoy_root.join("decoy-config");
    fs::create_dir_all(&objects).expect("create decoy object directory");
    fs::create_dir_all(&common).expect("create decoy common directory");
    fs::write(&config, "[ora]\n\tdecoyfile = 1\n").expect("write decoy config");

    let output = Command::new(std::env::current_exe().expect("current test executable"))
        .args(["--exact", TEST_NAME, "--nocapture"])
        .env(CHILD_MARKER, "1")
        .env("ORA_TEST_GIT_ENV_REAL", real.repo_path())
        .env("ORA_TEST_GIT_ENV_DECOY", decoy.repo_path())
        .env("ORA_TEST_GIT_ENV_DECOY_OBJECTS", &objects)
        .env("ORA_TEST_GIT_ENV_DECOY_COMMON", &common)
        .env("ORA_TEST_GIT_ENV_DECOY_INDEX", &index)
        .env("ORA_TEST_GIT_ENV_DECOY_CONFIG", &config)
        .env(decoy_name("GIT_DIR"), decoy.repo_path().join(".git"))
        .env(decoy_name("GIT_WORK_TREE"), decoy.repo_path())
        .env(decoy_name("GIT_COMMON_DIR"), &common)
        .env(decoy_name("GIT_INDEX_FILE"), &index)
        .env(decoy_name("GIT_OBJECT_DIRECTORY"), &objects)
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
        refs(&decoy),
        decoy_refs_before,
        "decoy repository refs changed"
    );
    assert!(
        !decoy.repo_path().join(".git").join("decoy-index").exists(),
        "decoy git directory received an index"
    );
    assert!(!index.exists(), "decoy GIT_INDEX_FILE was written");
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
        fs::read_to_string(&config).expect("read decoy config"),
        "[ora]\n\tdecoyfile = 1\n",
    );
    assert_eq!(
        fs::read_to_string(decoy.repo_path().join("decoy.txt")).expect("read decoy worktree"),
        "seed\n",
    );
}

/// Runs production reads, config lookup, and a checkpoint mutation while all decoy variables are
/// inherited from the child process environment.
fn run_polluted_child(paths: DecoyPaths) {
    let git = Git::new(CliGitRunner);

    let root = git
        .checkout_root(&paths.real)
        .expect("checkout root under polluted environment");
    assert_eq!(
        root,
        canonicalize(&paths.real).expect("canonical real path")
    );

    let config = CliGitRunner
        .run(&GitCommand::new(
            paths.real.clone(),
            vec![
                "config".to_string(),
                "--list".to_string(),
                "--show-origin".to_string(),
            ],
            GitEnv::default().with_english_messages(),
            GitIntent::ReadOnly,
        ))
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
            !config.stdout.contains(marker),
            "decoy configuration leaked ({marker}): {}",
            config.stdout
        );
    }

    let repository = git
        .discover_repository(RepoRoot::new(&paths.real))
        .expect("discover real repository");
    let worktree = git
        .find_worktree(FindWorktreeRequest {
            repository: &repository,
            candidate_path: &paths.real,
        })
        .expect("find real worktree");
    let snapshot = git
        .snapshot_worktree(SnapshotWorktreeRequest {
            worktree: &worktree,
            name: "probe",
            message: "probe checkpoint",
        })
        .expect("snapshot under polluted environment");
    assert!(!snapshot.commit_oid.is_empty());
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
    assert!(!paths.index.exists(), "child wrote decoy index");
    assert_eq!(
        fs::read_to_string(&paths.config).expect("read decoy config"),
        "[ora]\n\tdecoyfile = 1\n",
    );
    let decoy_head = fs::read_to_string(paths.decoy.join("decoy.txt")).expect("read decoy file");
    assert_eq!(decoy_head, "seed\n");
    let decoy_meta = fs::read_dir(paths.decoy.join(".git"))
        .expect("read decoy git dir")
        .filter_map(Result::ok)
        .any(|entry| entry.file_name() == "decoy-index");
    assert!(!decoy_meta, "child wrote decoy git dir index");
}
