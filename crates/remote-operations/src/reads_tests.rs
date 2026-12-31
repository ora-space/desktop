use ora_domain::SessionId;
use ora_remote_protocol::{
    ExpectedContent, FileSlice, OperationId, RemotePath, Sha256Digest, TextPosition, WriteReceipt,
};
use pretty_assertions::assert_eq;

use super::{Change, Gap, Reads, START};

const fn at(byte: u64, line: u64) -> TextPosition {
    TextPosition { byte, line }
}

struct Fixture {
    reads: Reads,
    session: SessionId,
    path: RemotePath,
}

impl Fixture {
    fn new() -> Self {
        Self {
            reads: Reads::default(),
            session: SessionId::new("s"),
            path: path(),
        }
    }

    /// Reads a part of the file whose whole content is named by `content`.
    fn read(&mut self, content: &str, start: TextPosition, next: Option<TextPosition>) {
        let context = self.reads.context(&self.session);
        self.reads
            .saw(&self.session, context, &slice(content, start, next));
    }

    fn whole(&mut self) -> Result<ExpectedContent, Vec<Gap>> {
        let context = self.reads.context(&self.session);
        self.reads.whole(&self.session, context, &self.path)
    }

    fn digest(&mut self) -> Option<Sha256Digest> {
        let context = self.reads.context(&self.session);
        self.reads.digest(&self.session, context, &self.path)
    }

    fn change(&mut self, change: Change, content: &str) {
        let Ok(operation) = OperationId::new("o") else {
            return;
        };
        let context = self.reads.context(&self.session);
        self.reads
            .begin(&self.session, context, operation.clone(), change);
        let receipt = WriteReceipt {
            real_path: self.path.clone(),
            outside_project: false,
            created: false,
            sha256: digest(content),
            change: None,
        };
        self.reads.finish(&operation, Some(&receipt));
    }
}

fn path() -> RemotePath {
    #[allow(clippy::expect_used)]
    RemotePath::new("/a").expect("path")
}

fn digest(content: &str) -> Sha256Digest {
    Sha256Digest::of(content.as_bytes())
}

fn slice(content: &str, start: TextPosition, next: Option<TextPosition>) -> FileSlice {
    FileSlice {
        real_path: path(),
        text: match next {
            Some(next) if next.byte <= start.byte => String::new(),
            _ => "text".to_owned(),
        },
        start,
        next,
        size: 30,
        modified_at_ms: 0,
        sha256: Some(digest(content)),
    }
}

fn expected(content: &str) -> Result<ExpectedContent, Vec<Gap>> {
    Ok(ExpectedContent::Digest(digest(content)))
}

/// Parts in any order count together, and what is missing between them is named.
#[test]
fn adds_up_parts() {
    let mut file = Fixture::new();
    let everything = Gap {
        from: START,
        to: None,
    };
    assert_eq!(file.whole(), Err(vec![everything]));
    file.read("a", at(20, 3), None);
    file.read("a", START, Some(at(10, 2)));
    assert_eq!(
        file.whole(),
        Err(vec![Gap {
            from: at(10, 2),
            to: Some(at(20, 3)),
        }])
    );
    // Asking for what lies behind the end adds nothing.
    file.read("a", at(10, 2), Some(at(10, 2)));
    assert!(file.whole().is_err());
    file.read("a", at(5, 1), Some(at(25, 3)));
    assert_eq!(file.whole(), expected("a"));
}

/// A line that does not exist shows nothing of the file. An empty file has nothing to show.
#[test]
fn does_not_count_what_shows_nothing() {
    let mut file = Fixture::new();
    let session = file.session.clone();
    let context = file.reads.context(&session);
    let nothing = |content, start| FileSlice {
        text: String::new(),
        ..slice(content, start, None)
    };
    file.reads.saw(&session, context, &nothing("a", at(30, 4)));
    assert_eq!(file.digest(), None);
    // After the rest was read, the end of the file closes the last gap.
    file.read("a", START, Some(at(30, 4)));
    file.reads.saw(&session, context, &nothing("a", at(30, 4)));
    assert_eq!(file.whole(), expected("a"));
    file.reads.saw(&session, context, &nothing("", START));
    assert_eq!(file.whole(), expected(""));
}

/// Parts of different contents never add up to a whole.
#[test]
fn starts_over_when_the_file_changed() {
    let mut file = Fixture::new();
    file.read("a", START, Some(at(10, 2)));
    file.read("b", at(10, 2), None);
    assert_eq!(
        file.whole(),
        Err(vec![Gap {
            from: START,
            to: Some(at(10, 2)),
        }])
    );
    file.read("b", START, Some(at(10, 2)));
    assert_eq!(file.whole(), expected("b"));
}

#[test]
fn follows_its_own_changes() {
    let mut file = Fixture::new();
    let edit = |content| Change::Edit {
        replaced: digest(content),
    };
    // Partly read stays "read", but not more.
    file.read("a", START, Some(at(10, 2)));
    file.change(edit("a"), "b");
    assert_eq!(file.digest(), Some(digest("b")));
    assert!(file.whole().is_err());
    // What was read completely, or written as a whole, stays completely known.
    file.read("b", START, None);
    file.change(edit("b"), "c");
    assert_eq!(file.whole(), expected("c"));
    file.change(Change::Write, "d");
    assert_eq!(file.whole(), expected("d"));
    // The result of a change of something else than what was seen last says nothing.
    file.change(edit("a"), "e");
    assert_eq!(file.whole(), expected("d"));
}

/// Neither a read nor a change of the previous context counts for the new one, and the other way
/// round.
#[test]
fn forgets_the_previous_context() {
    let mut file = Fixture::new();
    file.read("a", START, None);
    let old = file.reads.context(&file.session);
    file.reads.forget(&file.session);
    let session = file.session.clone();
    file.reads.saw(&session, old, &slice("a", START, None));
    assert_eq!(file.digest(), None);

    file.read("a", START, None);
    assert_eq!(file.whole(), expected("a"));
    let path = file.path.clone();
    assert_eq!(file.reads.digest(&session, old, &path), None);
    assert!(file.reads.whole(&session, old, &path).is_err());
}
