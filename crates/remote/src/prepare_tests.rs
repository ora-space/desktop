use pretty_assertions::assert_eq;

use super::{Mark, PreparationFailure, StorageProblem, refusal};

/// Every login shell has to pass the command on unchanged; see the head of the script.
#[test]
fn script_survives_single_quotes_in_any_shell() {
    let command = Mark::random().command();
    let script = command
        .strip_prefix("exec sh -c '")
        .and_then(|rest| rest.strip_suffix('\''))
        .expect("quoted script");
    assert!(!script.contains(['\'', '!', '\n', '@']), "{script}");
    assert!(!script.contains("\\\""), "{script}");
}

/// Messages recorded from GNU coreutils, busybox and dash.
#[test]
fn explains_why_the_directory_cannot_be_written() {
    let problem = |line: &str| match refusal(line) {
        PreparationFailure::Storage { problem, .. } => problem,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        [
            "fail storage head: error writing 'standard output': No space left on device ",
            "fail storage head: write error: Disk quota exceeded",
            "fail storage mkdir: cannot create directory ‘/home/u/.ora-remote’: Permission denied ",
            "fail storage sh: 1: cannot create /home/u/x: Read-only file system",
            "fail storage mkdir: cannot create directory ‘/home/u/.ora-remote’: File exists",
        ]
        .map(problem),
        [
            StorageProblem::NoSpace,
            StorageProblem::NoSpace,
            StorageProblem::NotPermitted,
            StorageProblem::NotPermitted,
            StorageProblem::Other,
        ]
    );
}

/// Runs the script in the shells of this machine, without a server in between.
#[cfg(unix)]
mod script {
    use std::path::Path;
    use std::process::Stdio;
    use std::time::Duration;

    use pretty_assertions::assert_eq;
    use tokio::io::{AsyncReadExt as _, BufReader};
    use tokio::process::Command;

    use crate::helper_package::{HelperPackage, HelperPackages};
    use crate::prepare::{Allowance, Halt, Mark, PreparationFailure, StorageProblem, install};

    /// Stands in for the helper: larger than any pipe buffer and prints what it was asked to do.
    fn program() -> Vec<u8> {
        let padding = "#".repeat(300_000);
        format!("#!/bin/sh\nif [ \"$1\" = serve ]; then echo \"$1 $(umask)\"; cat; fi\nexit 1\n{padding}\n")
            .into_bytes()
    }

    fn packages(program: Vec<u8>) -> HelperPackages {
        ["x86_64", "aarch64"]
            .map(|architecture| HelperPackage::new(architecture, "1.2-dev", program.clone()))
            .into_iter()
            .collect()
    }

    struct Run {
        result: Result<String, Halt>,
        /// What followed on the stream, after Ora has closed its end.
        rest: String,
    }

    /// Runs the command through `shell`, after `login_script`, as an SSH server would.
    async fn run(shell: &str, home: &Path, login_script: &str, packages: &HelperPackages) -> Run {
        let mark = Mark::random();
        let mut child = Command::new(shell)
            .arg("-c")
            .arg(format!("{login_script}\n{}", mark.command()))
            .env("HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("start the shell");
        let mut input = child.stdin.take().expect("stdin");
        let mut output = BufReader::new(child.stdout.take().expect("stdout"));
        let mut allowance = Allowance::new(Duration::from_secs(20));
        let result = install(&mut output, &mut input, &mark, packages, &mut allowance).await;
        drop(input);
        let mut rest = String::new();
        output.read_to_string(&mut rest).await.expect("read");
        Run { result, rest }
    }

    fn installed(home: &Path) -> Vec<String> {
        let mut names: Vec<_> = walk(home)
            .into_iter()
            .map(|path| {
                let path = path.strip_prefix(home).expect("below home");
                path.to_string_lossy().into_owned()
            })
            .collect();
        names.sort();
        names
    }

    fn walk(directory: &Path) -> Vec<std::path::PathBuf> {
        std::fs::read_dir(directory)
            .expect("list")
            .flat_map(|entry| {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    walk(&path)
                } else {
                    vec![path]
                }
            })
            .collect()
    }

    /// The shells of this machine that a server might use as the login shell.
    fn shells() -> Vec<&'static str> {
        ["sh", "bash", "dash", "zsh", "fish", "tcsh"]
            .into_iter()
            .filter(|shell| {
                std::process::Command::new(shell)
                    .args(["-c", "exit 0"])
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
            })
            .collect()
    }

    #[tokio::test]
    async fn uploads_once_and_checks_every_time() {
        for shell in shells() {
            let home = tempfile::tempdir().expect("home");
            let packages = packages(program());
            let first = run(shell, home.path(), "umask 027; echo Welcome", &packages).await;
            assert_eq!(first.result, Ok("Welcome\n".to_owned()), "{shell}");
            assert_eq!(first.rest, "serve 0027\n", "{shell}");
            let files = installed(home.path());
            assert_eq!(files.len(), 1, "{files:?}");

            let path = home.path().join(&files[0]);
            let written = std::fs::metadata(&path).and_then(|file| file.modified());
            let second = run(shell, home.path(), "", &packages).await;
            assert_eq!(second.result, Ok(String::new()));
            assert_eq!(
                std::fs::metadata(&path)
                    .and_then(|file| file.modified())
                    .ok(),
                written.ok(),
                "an intact helper is not uploaded again"
            );

            std::fs::write(&path, "#!/bin/sh\necho replaced").expect("tamper");
            let third = run(shell, home.path(), "", &packages).await;
            assert_eq!(third.rest, "serve 0022\n".replace("0022", &umask()));
            assert_eq!(installed(home.path()), files);
        }
    }

    /// The umask of the test process as the shell prints it.
    fn umask() -> String {
        let output = std::process::Command::new("sh")
            .args(["-c", "umask"])
            .output()
            .expect("umask");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    #[tokio::test]
    async fn names_what_stands_in_the_way() {
        let home = tempfile::tempdir().expect("home");
        let blocked = home.path().join("file");
        std::fs::write(&blocked, "").expect("file");
        let packages = packages(program());

        let no_directory = run("sh", &blocked, "", &packages).await.result;
        assert!(
            matches!(
                &no_directory,
                Err(Halt::Failed(PreparationFailure::Storage {
                    problem: StorageProblem::Other,
                    ..
                }))
            ),
            "{no_directory:?}"
        );
        // An unknown program format is refused by the system like one on a noexec file system.
        let foreign = packages_that_do_not_run();
        let not_executable = run("sh", home.path(), "", &foreign).await.result;
        assert!(
            matches!(
                &not_executable,
                Err(Halt::Failed(PreparationFailure::NotExecutable { .. }))
            ),
            "{not_executable:?}"
        );
        assert_eq!(
            run("sh", home.path(), "echo Bye; exit 3", &packages)
                .await
                .result,
            Err(Halt::EndedInLoginScript {
                output: "Bye\n".to_owned()
            })
        );
        assert!(matches!(
            run("sh", home.path(), "", &HelperPackages::default())
                .await
                .result,
            Err(Halt::Failed(PreparationFailure::UnsupportedSystem { system, .. }))
                if system == "Linux" || cfg!(not(target_os = "linux"))
        ));
    }

    /// A program for a processor this machine does not have.
    fn packages_that_do_not_run() -> HelperPackages {
        let mut elf = vec![0x7f, b'E', b'L', b'F', 2, 1, 1, 0];
        elf.resize(4096, 0);
        packages(elf)
    }

    /// The disk fills up while the program is on its way: the script answers early and leaves
    /// nothing behind.
    #[tokio::test]
    async fn full_disk_is_reported_while_uploading() {
        let home = tempfile::tempdir().expect("home");
        // A file size limit makes writing fail like a full disk; the signal is ignored so that
        // the write itself fails.
        let limit = "trap \"\" XFSZ; ulimit -f 8";
        let result = run("bash", home.path(), limit, &packages(program()))
            .await
            .result;
        assert!(
            matches!(
                &result,
                Err(Halt::Failed(PreparationFailure::Storage { .. }))
            ),
            "{result:?}"
        );
        assert_eq!(installed(home.path()), Vec::<String>::new());
    }

    /// A server that was used before stays reachable with a full disk; otherwise nobody could make
    /// room there through Ora.
    #[tokio::test]
    async fn full_disk_does_not_keep_an_installed_helper_from_starting() {
        let home = tempfile::tempdir().expect("home");
        let packages = packages(program());
        let first = run("bash", home.path(), "", &packages).await;
        assert_eq!(first.result, Ok(String::new()));

        let nothing_can_be_written = "trap \"\" XFSZ; ulimit -f 0";
        let second = run("bash", home.path(), nothing_can_be_written, &packages).await;
        assert_eq!(second.result, Ok(String::new()));
        assert_eq!(second.rest, format!("serve {}\n", umask()));
    }

    #[tokio::test]
    async fn login_script_that_waits_is_reported_with_its_output() {
        let home = tempfile::tempdir().expect("home");
        let mark = Mark::random();
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(format!(
                "echo Choose a team:; read team; {}",
                mark.command()
            ))
            .env("HOME", home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("start the shell");
        let mut input = child.stdin.take().expect("stdin");
        let mut output = BufReader::new(child.stdout.take().expect("stdout"));
        let mut allowance = Allowance::new(Duration::from_millis(300));
        let packages = packages(program());
        assert_eq!(
            install(&mut output, &mut input, &mark, &packages, &mut allowance).await,
            Err(Halt::Failed(PreparationFailure::LoginScriptStuck {
                output: "Choose a team:\n".to_owned()
            }))
        );
    }
}
