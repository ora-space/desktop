//! Platform-independent path validation, containment, and lexical normalization.
//!
//! Two relative-path types coexist on purpose: [`PortableRelativePath`] is the lenient parser for
//! wire and configuration input (empty and `.` segments are dropped), while
//! [`StrictRelativePath`] is the strict parser for untrusted archive and package entries (any
//! irregular spelling is rejected and length/depth limits apply). Callers must not blur the two.

mod canonical;
mod containment;
#[cfg(unix)]
mod identity;
mod lexical;
mod physical_directory;
mod portable;
mod strict;
#[cfg(unix)]
mod trusted;

pub use canonical::{canonicalize, strip_verbatim_prefix};
mod directories;
mod glob;
mod links;
#[cfg(windows)]
mod windows_spelling;
pub use containment::{CanonicalPathRoot, PathContainmentError};
pub use directories::{check_directory_without_symlinks, create_directories_without_symlinks};
pub use glob::{RelativeGlob, RelativeGlobError};
#[cfg(unix)]
pub use identity::DirectoryIdentity;
pub use lexical::{canonicalize_longest_existing_prefix, normalize_absolute, normalize_relative};
pub use links::has_multiple_hard_links;
pub use physical_directory::PhysicalDirectory;
pub use portable::{PortableRelativePath, PortableRelativePathError};
pub use strict::{RelativePathLimits, StrictRelativePath, StrictRelativePathError};
#[cfg(unix)]
pub use trusted::{TrustedPathKind, open_private_path, open_trusted_path};
#[cfg(windows)]
pub use windows_spelling::{check_windows_relative_spelling, windows_case_insensitive_eq};

pub(crate) use portable::is_windows_reserved_device_name;
