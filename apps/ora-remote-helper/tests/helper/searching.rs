//! Searches, and what they say about the files they did not cover.

use crate::harness::{Account, TestResult, remote};
use ora_remote_protocol::{
    ErrorCode, FindProjects, FindProjectsReply, MatchLine, NameQuery, NameTarget, RemotePath,
    SearchContents, SearchCoverage, SearchNames, SearchPattern, SearchScope, SkippedFiles,
    StopCause,
};
use pretty_assertions::assert_eq;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

fn scope(path: &Path) -> TestResult<SearchScope> {
    Ok(SearchScope {
        path: remote(path)?,
        within: None,
        globs: Vec::new(),
        include_ignored: false,
    })
}

fn contents(path: &Path, pattern: SearchPattern) -> TestResult<SearchContents> {
    Ok(SearchContents {
        scope: scope(path)?,
        pattern,
        ignore_case: false,
        skip: 0,
        limit: 100,
        time_limit_ms: 30_000,
    })
}

fn literal(text: &str) -> SearchPattern {
    SearchPattern::Literal(text.to_owned())
}

/// Paths below `root`, for short expectations.
fn relative(root: &Path, paths: impl IntoIterator<Item = RemotePath>) -> Vec<String> {
    let prefix = format!("{}/", root.display());
    paths
        .into_iter()
        .map(|path| path.as_str().replacen(&prefix, "", 1))
        .collect()
}

/// A project with ignored, hidden and version control files.
fn sample(account: &Account) -> TestResult<std::path::PathBuf> {
    let project = account.project()?;
    for directory in [".git", ".config", "src/deep", "target"] {
        fs::create_dir_all(project.join(directory))?;
    }
    fs::write(project.join(".gitignore"), "target/\n*.log\n")?;
    for file in [
        ".git/config",
        ".config/settings",
        "src/main.rs",
        "src/deep/lib.rs",
        "target/out.rs",
        "run.log",
    ] {
        fs::write(project.join(file), "first\nneedle (1)\r\n")?;
    }
    symlink("src", project.join("link"))?;
    Ok(project)
}

#[test]
fn matching_lines_come_in_path_order_and_can_be_paged() -> TestResult {
    let account = Account::new()?;
    let project = sample(&account)?;
    let helper = account.connect()?;
    let request = contents(&project, literal("needle ("))?;
    let reply = helper.call(&request)?;
    let line = |path: &str| -> TestResult<MatchLine> {
        Ok(MatchLine {
            path: remote(project.join(path))?,
            line: 2,
            text: "needle (1)".to_owned(),
            shortened: false,
        })
    };
    let all = vec![
        line(".config/settings")?,
        line("src/deep/lib.rs")?,
        line("src/main.rs")?,
    ];
    assert_eq!((&reply.matches, reply.coverage.is_complete()), (&all, true));

    let page = helper.call(&SearchContents {
        skip: 1,
        limit: 1,
        ..request.clone()
    })?;
    assert_eq!(
        (page.matches, page.coverage.stopped),
        (vec![all[1].clone()], Some(StopCause::Limit))
    );
    // The limit is only reported when it left something out.
    let last = helper.call(&SearchContents {
        skip: 2,
        limit: 1,
        ..request
    })?;
    assert_eq!(
        (last.matches, last.coverage.stopped),
        (vec![all[2].clone()], None)
    );
    Ok(())
}

#[test]
fn globs_and_ignore_files_choose_what_is_searched() -> TestResult {
    let account = Account::new()?;
    let project = sample(&account)?;
    let helper = account.connect()?;
    let search = |globs: &[&str], include_ignored| -> TestResult<Vec<String>> {
        let mut request = contents(&project, SearchPattern::Regex("NEEDLE .\\d".to_owned()))?;
        request.ignore_case = true;
        request.scope.globs = globs.iter().map(|glob| (*glob).to_owned()).collect();
        request.scope.include_ignored = include_ignored;
        let reply = helper.call(&request)?;
        Ok(relative(
            &project,
            reply.matches.into_iter().map(|found| found.path),
        ))
    };
    assert_eq!(
        search(&["*.rs"], false)?,
        ["src/deep/lib.rs", "src/main.rs"]
    );
    assert_eq!(search(&["*.rs", "!deep/"], false)?, ["src/main.rs"]);
    // A glob only narrows; ignored files need to be asked for.
    assert_eq!(search(&["*.log"], false)?, Vec::<String>::new());
    assert_eq!(
        search(&["*.log", "target/**"], true)?,
        ["run.log", "target/out.rs"]
    );
    Ok(())
}

#[test]
fn files_that_were_not_searched_are_named() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    fs::write(project.join("binary"), b"needle\0")?;
    let mut long = vec![b'a'; 3 << 20];
    long.extend(b"\nneedle\n");
    fs::write(project.join("long"), long)?;
    let helper = account.connect()?;
    let request = contents(&project, literal("needle"))?;
    let reply = helper.call(&request)?;
    let skipped = |name: &str| -> TestResult<SkippedFiles> {
        Ok(SkippedFiles {
            count: 1,
            examples: vec![remote(project.join(name))?],
        })
    };
    assert_eq!(
        reply.coverage,
        SearchCoverage {
            too_large: skipped("long")?,
            binary: skipped("binary")?,
            ..SearchCoverage::default()
        }
    );
    // The other lines of the file with the long line were searched.
    assert_eq!(
        reply
            .matches
            .iter()
            .map(|found| found.line)
            .collect::<Vec<_>>(),
        [2]
    );
    let hurried = helper.call(&SearchContents {
        time_limit_ms: 0,
        ..request
    })?;
    assert_eq!(hurried.coverage.stopped, Some(StopCause::TimeLimit));
    Ok(())
}

/// A search that cannot find anything must not look like one without matches.
#[test]
fn an_impossible_search_is_refused() -> TestResult {
    let account = Account::new()?;
    let project = account.project()?;
    let helper = account.connect()?;
    let cases = [
        (project.clone(), literal("a\nb"), ErrorCode::InvalidRequest),
        (
            project.clone(),
            SearchPattern::Regex("a\\nb".to_owned()),
            ErrorCode::InvalidRequest,
        ),
        (
            project.clone(),
            SearchPattern::Regex("(".to_owned()),
            ErrorCode::InvalidRequest,
        ),
        (project.join("missing"), literal("a"), ErrorCode::NotFound),
    ];
    for (path, pattern, expected) in cases {
        assert_eq!(helper.refusal(&contents(&path, pattern)?)?, expected);
    }
    Ok(())
}

#[test]
fn names_are_found_by_text_or_glob() -> TestResult {
    let account = Account::new()?;
    let project = sample(&account)?;
    let helper = account.connect()?;
    let search = |query, target| -> TestResult<Vec<String>> {
        let reply = helper.call(&SearchNames {
            scope: scope(&project)?,
            query,
            target,
            skip: 0,
            limit: 100,
            time_limit_ms: 30_000,
        })?;
        assert!(reply.coverage.is_complete());
        Ok(relative(&project, reply.paths))
    };
    let glob = |pattern: &str| NameQuery::Glob(pattern.to_owned());
    assert_eq!(
        search(glob("**/*.rs"), NameTarget::Files)?,
        ["src/deep/lib.rs", "src/main.rs"]
    );
    assert_eq!(
        search(glob("*.rs"), NameTarget::Files)?,
        Vec::<String>::new()
    );
    assert_eq!(
        search(NameQuery::Contains("C/D".to_owned()), NameTarget::Any)?,
        ["src/deep", "src/deep/lib.rs"]
    );
    assert_eq!(
        search(
            NameQuery::Contains("src".to_owned()),
            NameTarget::Directories
        )?,
        ["src", "src/deep"]
    );
    Ok(())
}

#[test]
fn projects_are_found_nearest_first() -> TestResult {
    let account = Account::new()?;
    let home = account.home()?;
    for directory in [
        ".git",
        "code/deep/z/.git",
        "code/a/.git",
        "code/a/nested/.git",
        "code/node_modules/x/.git",
        ".cache/y/.git",
        "far/1/2/3/.git",
    ] {
        fs::create_dir_all(home.join(directory))?;
    }
    let helper = account.connect()?;
    let request = FindProjects {
        roots: vec![
            remote(&home)?,
            remote(home.join("code"))?,
            remote(home.join("missing"))?,
        ],
        markers: vec![".git".to_owned()],
        max_depth: 3,
        limit: 10,
        time_limit_ms: 30_000,
    };
    let projects = ["", "code/a", "code/deep/z"].map(|path| {
        // Joining nothing would leave a trailing slash.
        if path.is_empty() {
            remote(&home)
        } else {
            remote(home.join(path))
        }
    });
    let projects = projects.into_iter().collect::<TestResult<Vec<_>>>()?;
    assert_eq!(
        helper.call(&request)?,
        FindProjectsReply {
            projects: projects.clone(),
            stopped: None,
        }
    );
    assert_eq!(
        helper.call(&FindProjects {
            limit: 2,
            ..request
        })?,
        FindProjectsReply {
            projects: projects[..2].to_vec(),
            stopped: Some(StopCause::Limit),
        }
    );
    Ok(())
}
