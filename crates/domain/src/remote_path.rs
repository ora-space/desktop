use serde::{Deserialize, Serialize};
use std::fmt::{self, Display, Formatter};
use thiserror::Error;

/// Names an absolute path on a remote Linux server.
///
/// The value never becomes a [`std::path::Path`]: on Windows that type would apply drive letters,
/// backslashes and case folding to a path that follows none of those rules. It is stored without
/// repeated or trailing slashes and without `.` components, so equal values name the same spelling.
/// `..` is refused rather than folded away, because removing it textually changes the target when
/// a component is a symbolic link; only the server can resolve it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RemotePath(String);

/// Explains why text cannot be used as a path on a remote server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RemotePathError {
    #[error("remote path must be absolute")]
    NotAbsolute,
    #[error("path inside a remote directory must be relative")]
    NotRelative,
    #[error("remote path must not contain `..`")]
    ParentComponent,
    #[error("remote path must not contain a NUL character")]
    Nul,
}

impl RemotePath {
    /// Accepts an absolute path and stores its canonical spelling.
    pub fn parse(value: &str) -> Result<Self, RemotePathError> {
        if !value.starts_with('/') {
            return Err(RemotePathError::NotAbsolute);
        }
        Self("/".to_string()).append(value)
    }

    /// Names an entry below this directory; an empty relative path names the directory itself.
    pub fn join(&self, relative: &str) -> Result<Self, RemotePathError> {
        if relative.starts_with('/') {
            return Err(RemotePathError::NotRelative);
        }
        self.clone().append(relative)
    }

    /// Returns the path exactly as it is sent to the server.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns the last component, or `None` for the server's root directory.
    pub fn file_name(&self) -> Option<&str> {
        self.0.rsplit('/').next().filter(|name| !name.is_empty())
    }

    /// Adds every meaningful component of `value` while keeping the canonical spelling.
    fn append(mut self, value: &str) -> Result<Self, RemotePathError> {
        if value.contains('\0') {
            return Err(RemotePathError::Nul);
        }
        for component in value.split('/') {
            match component {
                "" | "." => {}
                ".." => return Err(RemotePathError::ParentComponent),
                name => {
                    if !self.0.ends_with('/') {
                        self.0.push('/');
                    }
                    self.0.push_str(name);
                }
            }
        }
        Ok(self)
    }
}

impl AsRef<str> for RemotePath {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for RemotePath {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl TryFrom<String> for RemotePath {
    type Error = RemotePathError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<RemotePath> for String {
    fn from(path: RemotePath) -> Self {
        path.0
    }
}

#[cfg(test)]
mod tests {
    use super::{RemotePath, RemotePathError};
    use pretty_assertions::assert_eq;

    /// Verifies equivalent spellings collapse while Linux-significant differences survive.
    #[test]
    fn parses_absolute_paths_by_linux_rules() {
        let parse = |value: &str| RemotePath::parse(value).map(String::from);

        assert_eq!(parse("/"), Ok("/".to_string()));
        assert_eq!(parse("//data/./app//"), Ok("/data/app".to_string()));
        assert_eq!(parse("/Data/App"), Ok("/Data/App".to_string()));
        assert_eq!(parse("/data/C:\\app "), Ok("/data/C:\\app ".to_string()));
        assert_eq!(parse("data/app"), Err(RemotePathError::NotAbsolute));
        assert_eq!(parse(""), Err(RemotePathError::NotAbsolute));
        assert_eq!(parse("C:\\app"), Err(RemotePathError::NotAbsolute));
        assert_eq!(parse("/data/../etc"), Err(RemotePathError::ParentComponent));
        assert_eq!(parse("/data/\0"), Err(RemotePathError::Nul));
    }

    /// Verifies joined paths cannot leave the directory by spelling.
    #[test]
    fn joins_only_paths_below_the_directory() {
        let root = RemotePath::parse("/data/app").expect("absolute path");
        let join = |value: &str| root.join(value).map(String::from);

        assert_eq!(join(""), Ok("/data/app".to_string()));
        assert_eq!(join("src/main.rs"), Ok("/data/app/src/main.rs".to_string()));
        assert_eq!(join("/etc/passwd"), Err(RemotePathError::NotRelative));
        assert_eq!(join("src/../../etc"), Err(RemotePathError::ParentComponent));
        assert_eq!(root.file_name(), Some("app"));
        assert_eq!(RemotePath::parse("/").expect("root").file_name(), None);
    }
}
