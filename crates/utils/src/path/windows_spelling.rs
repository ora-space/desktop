//! Windows checkout spelling checks that refuse aliases instead of resolving them.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path};
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};

/// Compares UTF-8 names using the Windows ordinal case-insensitive comparison.
pub fn windows_case_insensitive_eq(left: &str, right: &str) -> io::Result<bool> {
    let left: Vec<u16> = left.encode_utf16().collect();
    let right: Vec<u16> = right.encode_utf16().collect();
    let left_len = i32::try_from(left.len()).map_err(io::Error::other)?;
    let right_len = i32::try_from(right.len()).map_err(io::Error::other)?;
    // SAFETY: both pointers refer to buffers of the supplied lengths for this call.
    let result =
        unsafe { CompareStringOrdinal(left.as_ptr(), left_len, right.as_ptr(), right_len, 1) };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result == CSTR_EQUAL)
}

/// Refuses an existing case/short-name alias and Win32-normalized path components.
/// Missing suffixes are allowed. This checks observed entries, not concurrent renames.
pub fn check_windows_relative_spelling(root: &Path, relative: &Path) -> io::Result<()> {
    let mut parent = root.to_path_buf();
    let mut missing = false;
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid checkout path component",
            ));
        };
        let text = name
            .to_str()
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "non-UTF-8 checkout name"))?;
        if text.ends_with(['.', ' '])
            || text
                .chars()
                .any(|c| c.is_control() || matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*'))
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "ambiguous Windows checkout name",
            ));
        }
        let candidate = parent.join(name);
        if !missing {
            match fs::symlink_metadata(&candidate) {
                Ok(metadata) => {
                    let mut exact = false;
                    for entry in fs::read_dir(&parent)? {
                        if entry?.file_name() == name {
                            exact = true;
                            break;
                        }
                    }
                    if !exact {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            format!(
                                "checkout path {} uses a Windows directory-entry alias",
                                candidate.display()
                            ),
                        ));
                    }
                    if components.peek().is_some()
                        && (!metadata.is_dir() || metadata.file_type().is_symlink())
                    {
                        return Err(io::Error::new(
                            ErrorKind::InvalidInput,
                            "checkout ancestor is a link or non-directory",
                        ));
                    }
                }
                Err(error) if error.kind() == ErrorKind::NotFound => missing = true,
                Err(error) => return Err(error),
            }
        }
        parent = candidate;
    }
    Ok(())
}
