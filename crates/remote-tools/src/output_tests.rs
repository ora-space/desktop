use pretty_assertions::assert_eq;

use super::*;

fn kept(start: u64, data: &[u8], total: u64) -> OutputChunk {
    OutputChunk::Kept {
        start,
        data: Bytes(data.to_vec()),
        lost: 0,
        next: start + data.len() as u64,
        total,
    }
}

#[test]
fn complete_output_carries_no_notes() {
    assert_eq!(
        stream("stdout", &kept(0, b"done", 4), Keep::End),
        "--- stdout ---\ndone\n"
    );
    assert_eq!(stream("stdout", &kept(0, b"", 0), Keep::End), "");
}

#[test]
fn an_end_that_starts_inside_a_character_begins_with_the_next_one() {
    // The last two bytes of a three-byte character come first.
    let cut = &"文件\n".as_bytes()[1..];
    assert_eq!(
        stream("stdout", &kept(1, cut, 7), Keep::End),
        "--- stdout (bytes 3 to 7 of 7) ---\n件\n"
    );
}

#[test]
fn many_short_lines_are_cut_on_the_side_that_matters_less() {
    let data = "x\n".repeat(1000);
    let chunk = kept(0, data.as_bytes(), 2000);
    let end = stream("stdout", &chunk, Keep::End);
    assert_eq!(
        end.lines().next(),
        Some("--- stdout (bytes 200 to 2000 of 2000) ---")
    );
    assert_eq!(end.lines().count(), 901);
    let start = stream("stdout", &chunk, Keep::Start);
    assert_eq!(
        start.lines().next(),
        Some("--- stdout (bytes 0 to 1800 of 2000) ---")
    );
    assert_eq!(start.lines().count(), 901);
}

#[test]
fn output_the_server_gave_up_is_mentioned() {
    let chunk = OutputChunk::Kept {
        start: 100,
        data: Bytes(b"end\n".to_vec()),
        lost: 90,
        next: 104,
        total: 104,
    };
    assert_eq!(
        stream("stderr", &chunk, Keep::Start),
        "--- stderr (bytes 100 to 104 of 104; 90 bytes before this were not kept on the server) ---\nend\n"
    );
}
