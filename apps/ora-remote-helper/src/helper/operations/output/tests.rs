use super::*;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// `(start, data, lost, next, total)` of a chunk.
type Part = (u64, String, u64, u64, u64);

fn part(chunk: OutputChunk) -> Result<Part, Box<dyn std::error::Error>> {
    match chunk {
        OutputChunk::Kept {
            start,
            data,
            lost,
            next,
            total,
        } => Ok((start, String::from_utf8(data.0)?, lost, next, total)),
        OutputChunk::Removed => Err("removed".into()),
    }
}

#[test]
fn the_start_and_the_end_are_kept_and_the_gap_is_counted() -> TestResult {
    let directory = TempDir::new()?;
    let base = directory.path().join("stdout");
    let mut writer = Writer::create(&base, /*side*/ 4)?;
    let read = |from, max| part(read(&base, from, max)?);
    let expect = |start, data: &str, lost, next, total| (start, data.to_owned(), lost, next, total);

    writer.push(b"ab");
    assert_eq!(read(OutputFrom::Offset(0), 9)?, expect(0, "ab", 0, 2, 2));
    writer.push(b"cdef");
    // Both parts together are complete, so a read crosses from one to the other.
    assert_eq!(read(OutputFrom::Offset(1), 9)?, expect(1, "bcdef", 0, 6, 6));
    assert_eq!(read(OutputFrom::End, 3)?, expect(3, "def", 0, 6, 6));
    writer.push(b"ghijklm");
    assert_eq!(read(OutputFrom::Offset(0), 9)?, expect(0, "abcd", 0, 4, 13));
    assert_eq!(
        read(OutputFrom::Offset(4), 9)?,
        expect(9, "jklm", 5, 13, 13)
    );
    assert_eq!(
        read(OutputFrom::Offset(10), 2)?,
        expect(10, "kl", 0, 12, 13)
    );
    assert_eq!(read(OutputFrom::End, 3)?, expect(10, "klm", 0, 13, 13));
    assert_eq!(read(OutputFrom::End, 6)?, expect(9, "jklm", 2, 13, 13));
    assert_eq!(read(OutputFrom::Offset(99), 9)?, expect(13, "", 0, 13, 13));
    Ok(())
}

/// A full disk is simulated by files that cannot be written.
#[test]
fn output_that_cannot_be_written_is_lost_but_counted() -> TestResult {
    let directory = TempDir::new()?;
    let base = directory.path().join("stdout");
    let mut writer = Writer::create(&base, /*side*/ 4)?;
    let files = Files::of(&base);
    let read = |from| part(read(&base, from, /*max_bytes*/ 9)?);
    writer.push(b"ab");
    let (head, tail) = (File::open(&files.head)?, File::open(&files.tail)?);
    let tail = std::mem::replace(&mut writer.tail, tail);
    writer.head = head;
    writer.push(b"cde");
    assert_eq!(read(OutputFrom::Offset(0))?, (0, "ab".to_owned(), 0, 2, 5));
    assert_eq!(read(OutputFrom::Offset(2))?, (5, String::new(), 3, 5, 5));
    // Space became free again.
    writer.tail = tail;
    writer.push(b"fgh");
    assert_eq!(read(OutputFrom::Offset(2))?, (5, "fgh".to_owned(), 3, 8, 8));
    Ok(())
}

/// Every byte tells its position, so a reader that got an overwritten one would notice.
#[test]
fn reading_while_the_ring_turns_never_returns_wrong_bytes() -> TestResult {
    const SIDE: u64 = 251 * 16;
    const TOTAL: u64 = 251 * 40_000;
    let directory = TempDir::new()?;
    let base = directory.path().join("stdout");
    let mut writer = Writer::create(&base, SIDE)?;
    std::thread::scope(|scope| -> TestResult {
        scope.spawn(move || {
            // 251 is prime to the piece length, so pieces start everywhere in the ring.
            let data: Vec<u8> = (0..TOTAL).map(|position| (position % 251) as u8).collect();
            for piece in data.chunks(1000) {
                writer.push(piece);
            }
        });
        loop {
            let OutputChunk::Kept {
                start, data, total, ..
            } = read(&base, OutputFrom::End, /*max_bytes*/ 3000)?
            else {
                return Err("removed".into());
            };
            let wrong = data
                .0
                .iter()
                .zip(start..)
                .find(|(byte, position)| u64::from(**byte) != position % 251);
            assert_eq!(wrong, None);
            if total == TOTAL {
                return Ok(());
            }
        }
    })
}

#[test]
fn a_stream_that_was_never_created_is_empty() -> TestResult {
    let directory = TempDir::new()?;
    let chunk = read(&directory.path().join("stdout"), OutputFrom::End, 10)?;
    assert_eq!(part(chunk)?, (0, String::new(), 0, 0, 0));
    Ok(())
}
