use std::fs::File;

use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A skill below a directory that also holds something else.
struct Skill(TempDir);

impl Skill {
    fn new() -> TestResult<Self> {
        let skill = Self(TempDir::new()?);
        fs::write(skill.0.path().join("private"), "secret")?;
        fs::create_dir_all(skill.path("scripts"))?;
        fs::write(skill.path("SKILL.md"), "Run scripts/go.sh\n")?;
        fs::write(skill.path("scripts/go.sh"), "#!/bin/sh\n")?;
        Ok(skill)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join("skill").join(name)
    }

    fn read(&self, marks: ProgramMarks) -> TestResult<Vec<(String, bool, String)>> {
        let package =
            SkillDirectory::examine(&self.path(""))?.read_with("skill".to_owned(), marks)?;
        assert_eq!(package.instructions(), "Run scripts/go.sh\n");
        Ok(package
            .manifest()
            .files()
            .iter()
            .zip(package.contents())
            .map(|(file, content)| {
                assert_eq!(file.sha256, Sha256Digest::of(content));
                let text = String::from_utf8_lossy(content).into_owned();
                (file.path.as_str().to_owned(), file.executable, text)
            })
            .collect())
    }

    fn unsuited(&self) -> Option<Unsuited> {
        match SkillDirectory::examine(&self.path("")) {
            Err(DirectoryError::Unsuited(reason)) => Some(reason),
            _ => None,
        }
    }
}

fn file(path: &str, executable: bool, text: &str) -> (String, bool, String) {
    (path.to_owned(), executable, text.to_owned())
}

/// Windows does not record it, and instructions run scripts directly.
#[test]
fn scripts_are_marked_executable_where_the_system_does_not_say() -> TestResult {
    let skill = Skill::new()?;
    assert_eq!(
        skill.read(ProgramMarks::Missing)?,
        [
            file("SKILL.md", false, "Run scripts/go.sh\n"),
            file("scripts/go.sh", true, "#!/bin/sh\n"),
        ]
    );
    Ok(())
}

#[test]
fn limits_apply_to_the_whole_skill() -> TestResult {
    let skill = Skill::new()?;
    File::create(skill.path("exact"))?.set_len(MAX_BYTES - 28)?;
    assert_eq!(skill.unsuited(), None);
    fs::write(skill.path("more"), "x")?;
    assert_eq!(skill.unsuited(), Some(Unsuited::TooLarge));

    let skill = Skill::new()?;
    for index in 2..MAX_FILES {
        fs::write(skill.path(&format!("file-{index}")), "")?;
    }
    assert_eq!(skill.unsuited(), None);
    fs::write(skill.path("more"), "")?;
    assert_eq!(skill.unsuited(), Some(Unsuited::TooManyFiles));

    // The skill itself and `scripts` are directories too.
    let skill = Skill::new()?;
    for index in 2..MAX_DIRECTORIES {
        fs::create_dir(skill.path(&format!("empty-{index}")))?;
    }
    assert_eq!(skill.unsuited(), None);
    fs::create_dir(skill.path("more"))?;
    assert_eq!(skill.unsuited(), Some(Unsuited::TooManyFiles));
    Ok(())
}

#[test]
fn a_directory_that_cannot_be_read_is_not_unsuited() -> TestResult {
    let skill = Skill::new()?;
    let missing = SkillDirectory::examine(&skill.path("missing"));
    assert!(matches!(missing, Err(DirectoryError::Unreadable { .. })));
    fs::write(skill.path("SKILL.md"), [0xff])?;
    let read = SkillDirectory::examine(&skill.path(""))?.read("skill".to_owned());
    assert!(matches!(read, Err(DirectoryError::Unreadable { .. })));
    Ok(())
}

#[cfg(unix)]
mod links {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn links_within_the_skill_become_ordinary_files() -> TestResult {
        let skill = Skill::new()?;
        let go = skill.path("scripts/go.sh");
        fs::set_permissions(&go, fs::Permissions::from_mode(0o755))?;
        symlink("scripts/go.sh", skill.path("go"))?;
        symlink(skill.path("scripts"), skill.path("tools"))?;
        assert_eq!(
            skill.read(ProgramMarks::Recorded)?,
            [
                file("SKILL.md", false, "Run scripts/go.sh\n"),
                file("go", true, "#!/bin/sh\n"),
                file("scripts/go.sh", true, "#!/bin/sh\n"),
                file("tools/go.sh", true, "#!/bin/sh\n"),
            ]
        );
        Ok(())
    }

    #[test]
    fn links_that_leave_the_skill_or_lead_nowhere_exclude_it() -> TestResult {
        let outside = |name: &str| Some(Unsuited::OutsideLink(name.to_owned()));
        let unusable = |name: &str| Some(Unsuited::UnusableFile(name.to_owned()));
        for (target, expected) in [
            ("../../private", outside("scripts/link")),
            ("../..", outside("scripts/link")),
            ("/etc/hostname", outside("scripts/link")),
            ("missing", unusable("scripts/link")),
            ("link", unusable("scripts/link")),
            ("..", unusable("scripts/link")),
        ] {
            let skill = Skill::new()?;
            symlink(target, skill.path("scripts/link"))?;
            assert_eq!(skill.unsuited(), expected, "{target}");
        }
        Ok(())
    }

    /// The skill itself may be reached through a link.
    #[test]
    fn the_directory_may_be_a_link() -> TestResult {
        let skill = Skill::new()?;
        let link = skill.0.path().join("link");
        symlink(skill.path(""), &link)?;
        assert_eq!(SkillDirectory::examine(&link)?.entries.len(), 2);
        Ok(())
    }

    /// Each level doubles the ways to the last one, which holds no file that could be counted.
    #[test]
    fn links_that_multiply_do_not_keep_the_search_going() -> TestResult {
        let skill = Skill::new()?;
        for level in 0..30 {
            let directory = skill.path(&format!("level-{level}"));
            fs::create_dir(&directory)?;
            for name in ["a", "b"] {
                symlink(format!("../level-{}", level + 1), directory.join(name))?;
            }
        }
        fs::create_dir(skill.path("level-30"))?;
        assert_eq!(skill.unsuited(), Some(Unsuited::TooManyFiles));
        Ok(())
    }

    /// Between looking at a skill and reading it, something else may take the place of its files.
    #[test]
    fn what_replaces_a_file_is_not_read() -> TestResult {
        let replace: [(&str, fn(&Skill) -> io::Result<()>); 4] = [
            ("link", |skill| {
                fs::remove_file(skill.path("scripts/go.sh"))?;
                symlink("../../private", skill.path("scripts/go.sh"))
            }),
            ("directory", |skill| {
                fs::rename(skill.path("scripts"), skill.path("old"))?;
                fs::create_dir(skill.path("../other"))?;
                fs::write(skill.path("../other/go.sh"), "secret")?;
                symlink("../other", skill.path("scripts"))
            }),
            // Opening it would wait for someone who writes.
            ("pipe", |skill| {
                fs::remove_file(skill.path("scripts/go.sh"))?;
                let made = std::process::Command::new("mkfifo")
                    .arg(skill.path("scripts/go.sh"))
                    .status()?;
                assert!(made.success());
                Ok(())
            }),
            ("nothing", |skill| {
                fs::remove_file(skill.path("scripts/go.sh"))
            }),
        ];
        for (what, replace) in replace {
            let skill = Skill::new()?;
            let examined = SkillDirectory::examine(&skill.path(""))?;
            replace(&skill)?;
            let read = examined.read("skill".to_owned());
            assert!(
                matches!(read, Err(DirectoryError::Unreadable { .. })),
                "{what}: {read:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_file_that_has_grown_is_not_read_beyond_the_limit() -> TestResult {
        let skill = Skill::new()?;
        let examined = SkillDirectory::examine(&skill.path(""))?;
        File::create(skill.path("scripts/go.sh"))?.set_len(1 << 40)?;
        let read = examined.read("skill".to_owned());
        assert!(matches!(
            read,
            Err(DirectoryError::Unsuited(Unsuited::TooLarge))
        ));
        Ok(())
    }

    /// Package managers store ordinary files this way.
    #[test]
    fn hard_links_are_ordinary_files() -> TestResult {
        let skill = Skill::new()?;
        fs::hard_link(skill.path("scripts/go.sh"), skill.path("go"))?;
        assert_eq!(skill.read(ProgramMarks::Recorded)?.len(), 3);
        Ok(())
    }

    #[test]
    fn names_that_mean_something_else_on_the_way_exclude_the_skill() -> TestResult {
        let skill = Skill::new()?;
        fs::write(skill.path("a\\b"), "")?;
        let unusable = Unsuited::UnusableFile("a\\b".to_owned());
        assert_eq!(skill.unsuited(), Some(unusable));
        Ok(())
    }
}
