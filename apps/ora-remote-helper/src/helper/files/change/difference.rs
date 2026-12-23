//! The lines a change touched, for showing it.

use ora_remote_protocol::TextChange;

/// Most bytes shown of each side; a receipt is stored and sent with every report.
const MAX_SIDE_BYTES: usize = 64 * 1024;

/// Leaves out the lines both versions start and end with.
pub fn between(old: &str, new: &str) -> TextChange {
    let old_lines: Vec<&str> = old.split_inclusive('\n').collect();
    let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
    let same_start = old_lines
        .iter()
        .zip(&new_lines)
        .take_while(|(old, new)| old == new)
        .count();
    let same_end = old_lines[same_start..]
        .iter()
        .rev()
        .zip(new_lines[same_start..].iter().rev())
        .take_while(|(old, new)| old == new)
        .count();
    let changed = |lines: &[&str]| lines[same_start..lines.len() - same_end].concat();
    let (removed, removed_shortened) = shorten(changed(&old_lines));
    let (added, added_shortened) = shorten(changed(&new_lines));
    TextChange {
        first_line: same_start as u64 + 1,
        removed,
        added,
        shortened: removed_shortened || added_shortened,
    }
}

/// Cuts between characters and says whether anything was cut.
fn shorten(mut text: String) -> (String, bool) {
    if text.len() <= MAX_SIDE_BYTES {
        return (text, false);
    }
    text.truncate(text.floor_char_boundary(MAX_SIDE_BYTES));
    (text, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn change(first_line: u64, removed: &str, added: &str) -> TextChange {
        TextChange {
            first_line,
            removed: removed.to_owned(),
            added: added.to_owned(),
            shortened: false,
        }
    }

    /// Repeated lines around the change must not be counted for both the start and the end.
    #[test]
    fn only_lines_that_differ_are_named() {
        let cases = [
            ("a\nb\nc\n", "a\nB\nc\n", change(2, "b\n", "B\n")),
            ("a\na\n", "a\na\na\n", change(3, "", "a\n")),
            ("a\na\na\n", "a\n", change(2, "a\na\n", "")),
            ("", "new\n", change(1, "", "new\n")),
            ("end", "end\n", change(1, "end", "end\n")),
            ("same\n", "same\n", change(2, "", "")),
        ];
        for (old, new, expected) in cases {
            assert_eq!(between(old, new), expected, "{old:?} -> {new:?}");
        }
    }

    #[test]
    fn a_long_change_is_cut_between_characters() {
        let long = "é".repeat(MAX_SIDE_BYTES);
        let change = between("", &format!("x{long}"));
        assert_eq!(
            (change.added.len(), change.shortened),
            (MAX_SIDE_BYTES - 1, true)
        );
    }
}
