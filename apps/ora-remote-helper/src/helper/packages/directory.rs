//! Which directory belongs to which package.
//!
//! Agents copy the path of a package from one call to the next, so it is short and says what it is:
//! `<name>-<first digits of the digest>`. That does not identify the content. The marker beside the
//! directory does: it holds the whole digest.

use super::MARKER;
use ora_remote_protocol::Sha256Digest;
use std::fs;
use std::path::Path;

const SHORTEST_DIGEST: usize = 8;
const LONGEST_NAME: usize = 40;

/// Where the package is, or where it goes if there is none yet. Only while nobody else changes the
/// packages.
pub(super) fn of(packages: &Path, name: &str, digest: &Sha256Digest) -> String {
    let owner = |directory: &str| fs::read_to_string(packages.join(marker(directory)));
    // The same content is kept once, whatever name it had when it arrived.
    let known = stored(packages)
        .into_iter()
        .find(|directory| owner(directory).is_ok_and(|owner| owner == digest.as_str()));
    if let Some(known) = known {
        return known;
    }
    let (name, digest) = (readable(name), digest.as_str());
    let mut length = SHORTEST_DIGEST;
    loop {
        let directory = format!("{name}-{}", &digest[..length]);
        let exists = |entry: &str| fs::symlink_metadata(packages.join(entry)).is_ok();
        // With the whole digest it can only be this package.
        if length == digest.len() || !(exists(&directory) || exists(&marker(&directory))) {
            return directory;
        }
        length *= 2;
    }
}

/// The directories of all packages, those of earlier versions included, which are named by the
/// whole digest.
pub(super) fn stored(packages: &Path) -> Vec<String> {
    let entries = fs::read_dir(packages).into_iter().flatten().flatten();
    let mut directories: Vec<_> = entries
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter_map(|entry| entry.strip_suffix(MARKER).map(str::to_owned))
        .filter(|directory| !directory.is_empty())
        .collect();
    directories.sort();
    directories
}

/// The file that says whose the directory is, and by its modification time when it was last used.
pub(super) fn marker(directory: &str) -> String {
    format!("{directory}{MARKER}")
}

/// Keeps what is safe everywhere, also unquoted in a shell. Everything else, separators and dots
/// among it, becomes a dash.
fn readable(name: &str) -> String {
    let mut readable = String::new();
    for character in name.chars() {
        if character.is_ascii_alphanumeric() || character == '_' {
            readable.push(character);
        } else if !readable.is_empty() && !readable.ends_with('-') {
            readable.push('-');
        }
        if readable.len() == LONGEST_NAME {
            break;
        }
    }
    let readable = readable.trim_end_matches('-');
    if readable.is_empty() {
        "skill".to_owned()
    } else {
        readable.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_name_cannot_lead_anywhere_else() {
        for (name, expected) in [
            ("code-review", "code-review"),
            ("My Skill (v2.1)", "My-Skill-v2-1"),
            ("../../etc/passwd", "etc-passwd"),
            ("/", "skill"),
            ("..", "skill"),
            ("", "skill"),
            ("-rf $HOME;\n`x`", "rf-HOME-x"),
            ("代码审查", "skill"),
            ("代码 review 审查", "review"),
        ] {
            assert_eq!(readable(name), expected, "{name:?}");
        }
        assert_eq!(readable(&"x".repeat(200)).len(), LONGEST_NAME);
    }

    /// Two contents with the same beginning of the digest never share a directory.
    #[test]
    fn a_taken_name_gets_more_digits() {
        let packages = tempfile::tempdir().expect("directory");
        let packages = packages.path();
        let wanted = Sha256Digest::of(b"wanted");
        let digits = wanted.as_str();
        let short = format!("review-{}", &digits[..8]);
        assert_eq!(of(packages, "review", &wanted), short);

        let write = |entry: String, content: &str| {
            fs::write(packages.join(entry), content).expect("write");
        };
        write(marker(&short), Sha256Digest::of(b"other").as_str());
        let longer = format!("review-{}", &digits[..16]);
        assert_eq!(of(packages, "review", &wanted), longer);

        // A directory nobody accounts for is not used either.
        fs::create_dir(packages.join(&longer)).expect("directory");
        let longest = format!("review-{}", &digits[..32]);
        assert_eq!(of(packages, "review", &wanted), longest);

        // Once it is stored it is found again, under another name as well.
        write(marker(&longest), digits);
        fs::remove_file(packages.join(marker(&short))).expect("remove");
        assert_eq!(of(packages, "review", &wanted), longest);
        assert_eq!(of(packages, "renamed", &wanted), longest);
    }
}
