use crate::error::CommandError;
use ora_backend::{BackendError, RequestLifecycle, UuidRequestIdGenerator};
use ora_contracts::{OpenLocationFailedParams, OpenLocationTarget, PublicError};
use serde::Deserialize;
#[cfg(any(test, windows))]
use std::path::Path;
use tracing::Instrument;

/// Names the host application a location can be handed off to.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocationTarget {
    Explorer,
    Document,
    DocumentExplorer,
    DocumentVsCode,
    Terminal,
    VsCode,
}

/// Carries the target application and the absolute path it should open.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenLocationRequest {
    pub target: LocationTarget,
    pub path: String,
}

/// How the host file manager should present a path.
///
/// Directories open as folder windows. Files (and missing paths) must be
/// *revealed* so Windows Explorer owns the window. Passing a file to
/// `explorer.exe` without a reveal switch launches the default file
/// association, which on developer machines is often Cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg(any(test, windows))]
pub(crate) enum ExplorerInvocation {
    OpenDirectory { path: String },
    RevealItem { path: String },
}

/// Converts Git-style slashes to the separator the host file manager expects.
#[cfg(any(test, windows))]
fn native_location_path(path: &str) -> String {
    #[cfg(windows)]
    {
        path.replace('/', "\\")
    }
    #[cfg(not(windows))]
    {
        path.to_string()
    }
}

/// Chooses reveal vs open-folder for the Explorer location target.
///
/// Only existing directories open as folder windows. Everything else —
/// regular files and missing paths — is revealed so a chat file link cannot
/// launch Cursor (or another default editor) in place of the system file manager.
#[cfg(any(test, windows))]
fn explorer_invocation(path: &str, directory: bool) -> ExplorerInvocation {
    let path = native_location_path(path);
    if directory {
        #[cfg(windows)]
        let path = format!("{}\\", path.trim_end_matches('\\'));
        ExplorerInvocation::OpenDirectory { path }
    } else {
        ExplorerInvocation::RevealItem { path }
    }
}

/// Opens one absolute path in the file manager, a terminal, or VS Code on the host OS.
#[tauri::command]
pub async fn open_location(request: OpenLocationRequest) -> Result<(), CommandError> {
    let lifecycle = RequestLifecycle::start("open_location", &UuidRequestIdGenerator);
    let request_span =
        ora_logging::span_with_request_id("tauri_command", &lifecycle.request_id().to_string());
    let blocking_span = request_span.clone();
    let result = match tauri::async_runtime::spawn_blocking(move || {
        blocking_span.in_scope(|| open_location_blocking(request.target, &request.path))
    })
    .await
    {
        Ok(result) => result,
        Err(source) => Err(BackendError::internal(
            "Desktop command execution failed",
            source,
        )),
    };
    async move {
        match result {
            Ok(()) => {
                lifecycle.complete_success();
                Ok(())
            }
            Err(error) => Err(CommandError::from_backend_with_lifecycle(error, &lifecycle)),
        }
    }
    .instrument(request_span)
    .await
}

/// Reports a location handoff that the host OS refused or could not launch.
///
/// The target application may simply not be installed, so this describes the host environment
/// rather than an Ora fault and must not compete with genuine backend errors.
fn open_location_error(
    target: LocationTarget,
    source: impl std::error::Error + Send + Sync + 'static,
) -> BackendError {
    BackendError::with_source(
        ora_backend::ErrorClassification::HostUnavailable,
        PublicError::OpenLocationFailed(OpenLocationFailedParams {
            target: match target {
                LocationTarget::Explorer
                | LocationTarget::DocumentExplorer
                | LocationTarget::Document => OpenLocationTarget::Explorer,
                LocationTarget::Terminal => OpenLocationTarget::Terminal,
                LocationTarget::VsCode | LocationTarget::DocumentVsCode => {
                    OpenLocationTarget::Vscode
                }
            },
        }),
        "failed to open the requested location",
        source,
    )
}

/// Launches the host handler for one location, branching per OS since only desktop hosts call this.
#[cfg(target_os = "windows")]
fn open_location_blocking(target: LocationTarget, path: &str) -> Result<(), BackendError> {
    use std::process::Command;

    // Git reports worktree paths with forward slashes; explorer.exe only navigates
    // backslash paths and silently falls back to a parent otherwise. Normalize once -
    // `wt`, PowerShell, and `code` all accept backslashes too.
    let normalized = native_location_path(path);
    let path = normalized.as_str();

    if !Path::new(path).is_absolute() || path.contains('"') {
        return Err(open_location_error(
            target,
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "expected an absolute location",
            ),
        ));
    }
    match target {
        // explorer.exe returns a non-zero exit code even on success, so a clean spawn is the only
        // signal worth trusting here.
        LocationTarget::Document => {
            open_document(path).map_err(|source| open_location_error(target, source))
        }
        LocationTarget::Explorer | LocationTarget::DocumentExplorer => {
            let directory = if requires_document_guard(target) {
                local_metadata(path)
                    .map_err(|source| open_location_error(target, source))?
                    .is_dir()
            } else {
                Path::new(path).is_dir()
            };
            spawn_windows_explorer(explorer_invocation(path, directory))
                .map_err(|source| open_location_error(target, source))
        }
        LocationTarget::VsCode | LocationTarget::DocumentVsCode => {
            if requires_document_guard(target) {
                local_metadata(path).map_err(|source| open_location_error(target, source))?;
            }
            open_vscode(path).map_err(|source| open_location_error(target, source))
        }
        // Prefer Windows Terminal; fall back to a PowerShell window opened in the target directory.
        LocationTarget::Terminal => {
            if Command::new("wt").args(["-d", path]).spawn().is_ok() {
                return Ok(());
            }
            Command::new("cmd")
                .args(["/C", "start", "", "/D", path, "powershell", "-NoExit"])
                .spawn()
                .map(|_| ())
                .map_err(|source| open_location_error(target, source))
        }
    }
}

/// Spawns Explorer for a folder or reveals a file without using the default association.
#[cfg(target_os = "windows")]
fn spawn_windows_explorer(invocation: ExplorerInvocation) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    let mut command = Command::new("explorer");
    command.raw_arg(explorer_arguments(invocation));
    command.spawn().map(|_| ())
}

/// Rejects location handoffs on Linux, where no file manager, terminal, or VS Code handoff exists
/// yet; the UI reports the failure instead of guessing a desktop environment's launcher.
#[cfg(target_os = "linux")]
fn open_location_blocking(target: LocationTarget, _path: &str) -> Result<(), BackendError> {
    Err(open_location_error(
        target,
        std::io::Error::other("opening locations is unsupported on this platform"),
    ))
}

#[cfg(test)]
mod tests {
    use super::{ExplorerInvocation, LocationTarget, explorer_invocation, open_location_error};
    use ora_backend::ErrorClassification;
    use pretty_assertions::assert_eq;
    use std::fs;
    use std::io;
    use std::path::Path;

    /// A host that cannot launch the target is the operator's environment, not an Ora fault.
    #[test]
    fn reports_a_failed_handoff_against_the_host_rather_than_the_backend() {
        let error = open_location_error(
            LocationTarget::VsCode,
            io::Error::other("open command exited with status: 1"),
        );

        assert_eq!(
            (error.classification(), error.public_error().code()),
            (ErrorClassification::HostUnavailable, "open_location_failed")
        );
    }

    /// Reveals a regular file so the default editor is not launched in its place.
    #[test]
    fn reveals_a_regular_file_instead_of_opening_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("main.rs");
        fs::write(&file, "fn main() {}\n").expect("write file");

        match explorer_invocation(&file.to_string_lossy(), false) {
            ExplorerInvocation::RevealItem { path } => {
                assert_eq!(Path::new(&path), file.as_path());
            }
            other => panic!("expected reveal, got {other:?}"),
        }
    }

    /// Git-style forward slashes still reveal a file after host-separator normalization.
    #[test]
    fn reveals_a_file_when_the_path_uses_forward_slashes() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("lib.rs");
        fs::write(&file, "pub fn x() {}\n").expect("write file");
        let slashy = file.to_string_lossy().replace('\\', "/");

        match explorer_invocation(&slashy, false) {
            ExplorerInvocation::RevealItem { path } => {
                assert_eq!(Path::new(&path), file.as_path());
            }
            other => panic!("expected reveal, got {other:?}"),
        }
    }

    /// Workspace location actions still open a directory as a folder window.
    #[test]
    fn opens_a_directory_as_a_folder() {
        let dir = tempfile::tempdir().expect("temp dir");

        match explorer_invocation(&dir.path().to_string_lossy(), true) {
            ExplorerInvocation::OpenDirectory { path } => {
                assert_eq!(Path::new(&path), dir.path());
            }
            other => panic!("expected open directory, got {other:?}"),
        }
    }

    /// A manually deleted file is still revealed, not handed to Cursor as an open-file.
    #[test]
    fn reveals_a_missing_path_so_the_default_app_is_not_launched() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("deleted.rs");

        match explorer_invocation(&missing.to_string_lossy(), false) {
            ExplorerInvocation::RevealItem { path } => {
                assert_eq!(Path::new(&path), missing.as_path());
            }
            other => panic!("expected reveal, got {other:?}"),
        }
    }
}

/// Only local drive paths are eligible. Reject UNC, device paths, ADS and
/// ambiguous Win32 names before any filesystem lookup.
#[cfg(any(test, windows))]
fn local_document_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || &bytes[1..3] != b":\\" {
        return false;
    }
    let tail = path[3..].trim_end_matches('\\');
    tail.is_empty()
        || tail.split('\\').all(|part| {
            !part.is_empty()
                && !reserved_device(part)
                && !part.ends_with([' ', '.'])
                && !part
                    .chars()
                    .any(|c| c.is_control() || "<>:\"|?*/".contains(c))
        })
}

/// Win32 recognizes device names even with extensions and superscript digits.
#[cfg(any(test, windows))]
fn reserved_device(part: &str) -> bool {
    let base = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|digit| {
            matches!(
                digit,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

/// Only passive document and image formats use the registered handler.
#[cfg(any(test, windows))]
fn is_viewable_document(path: &str) -> bool {
    let Some((_, extension)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "txt"
            | "md"
            | "log"
            | "json"
            | "pdf"
            | "csv"
            | "docx"
            | "xlsx"
            | "pptx"
            | "doc"
            | "xls"
            | "ppt"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "bmp"
            | "webp"
            | "tif"
            | "tiff"
    )
}

/// Exclude unknown, missing and mapped network drives before filesystem access.
#[cfg(any(test, windows))]
fn local_drive(kind: u32) -> bool {
    matches!(kind, 2 | 3 | 5 | 6)
}

/// Check ancestors from the drive root before probing any child.
#[cfg(windows)]
pub(crate) fn local_metadata(path: &str) -> std::io::Result<std::fs::Metadata> {
    use std::io::{Error, ErrorKind};
    use std::os::windows::fs::MetadataExt;
    let refused = || Error::new(ErrorKind::InvalidInput, "expected a local document");
    if !local_document_path(path) {
        return Err(refused());
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    let root: Vec<u16> = path[..3].encode_utf16().chain(Some(0)).collect();
    // SAFETY: the drive root is a live, NUL-terminated UTF-16 buffer.
    if !local_drive(unsafe { GetDriveTypeW(root.as_ptr()) }) {
        return Err(refused());
    }
    let file = Path::new(path);
    for ancestor in file
        .ancestors()
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        if ancestor.symlink_metadata()?.file_attributes() & 0x400 != 0 {
            return Err(refused());
        }
    }
    let meta = file.symlink_metadata()?;
    if meta.file_attributes() & 0x400 != 0 {
        return Err(refused());
    }
    Ok(meta)
}

/// Quote paths for Explorer's comma-delimited command grammar.
#[cfg(any(windows, test))]
fn explorer_arguments(invocation: ExplorerInvocation) -> String {
    match invocation {
        ExplorerInvocation::OpenDirectory { path } => format!(r#""{path}""#),
        ExplorerInvocation::RevealItem { path } => format!(r#"/select,"{path}""#),
    }
}

/// User-selected workspace and export paths may reside on a share or junction.
/// External assistant references always enter through the document targets.
#[cfg(any(windows, test))]
fn requires_document_guard(target: LocationTarget) -> bool {
    matches!(
        target,
        LocationTarget::Document
            | LocationTarget::DocumentExplorer
            | LocationTarget::DocumentVsCode
    )
}

/// Resolve the native executable beside the VS Code bin directory or in a standard install.
/// A chat path is always one literal argument, never input to cmd.exe or code.cmd.
#[cfg(windows)]
fn open_vscode(path: &str) -> std::io::Result<()> {
    use std::{env, path::PathBuf};
    let path_var = env::var_os("PATH").unwrap_or_default();
    let mut installs = env::split_paths(&path_var)
        .filter(|dir| dir.is_absolute() && dir.ends_with("bin") && dir.join("code.cmd").is_file())
        .filter_map(|dir| dir.parent().map(|p| p.join("Code.exe")))
        .chain(
            env::var_os("LOCALAPPDATA")
                .map(|base| PathBuf::from(base).join("Programs/Microsoft VS Code/Code.exe")),
        )
        .chain(
            ["ProgramFiles", "ProgramFiles(x86)"]
                .into_iter()
                .filter_map(env::var_os)
                .map(|base| PathBuf::from(base).join("Microsoft VS Code/Code.exe")),
        );
    let exe = installs
        .find(|p| p.is_absolute() && p.is_file())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "VS Code not found"))?;
    vscode_command(&exe, path).spawn().map(|_| ())
}

/// Construct the launch independently so tests never start an application.
#[cfg(any(windows, test))]
fn vscode_command(exe: &Path, path: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(path);
    cmd
}

/// A directory must never reach the shell association resolver.
#[cfg(any(windows, test))]
fn document_explorer(path: &str, meta: &std::fs::Metadata) -> Option<ExplorerInvocation> {
    if meta.is_file() && is_viewable_document(path) {
        None
    } else {
        Some(explorer_invocation(path, meta.is_dir()))
    }
}

/// Open a verified local document or hand the item to Explorer.
#[cfg(windows)]
fn open_document(path: &str) -> std::io::Result<()> {
    let meta = local_metadata(path)?;
    match document_explorer(path, &meta) {
        Some(invocation) => spawn_windows_explorer(invocation),
        None => crate::open_external::open_registered_target(path),
    }
}

#[cfg(test)]
mod document_tests {
    use super::*;
    /// A share is valid for workspace navigation but never for a document citation.
    #[test]
    fn distinguishes_workspace_from_external_navigation() {
        let path = r"\\server\share\report.pdf";
        for target in [LocationTarget::Explorer, LocationTarget::VsCode] {
            assert!(!requires_document_guard(target));
        }
        for target in [
            LocationTarget::Document,
            LocationTarget::DocumentExplorer,
            LocationTarget::DocumentVsCode,
        ] {
            assert!(requires_document_guard(target));
            assert!(!local_document_path(path));
            #[cfg(windows)]
            assert!(open_location_blocking(target, path).is_err());
        }
    }

    /// Commas inside a file or directory name must never start a separate switch.
    #[test]
    fn quotes_explorer_paths() {
        assert_eq!(
            explorer_arguments(explorer_invocation(r"C:\dir\a,b.txt", false)),
            r#"/select,"C:\dir\a,b.txt""#
        );
        assert_eq!(
            explorer_arguments(explorer_invocation(r"C:\dir\a,b\", true)),
            r#""C:\dir\a,b\""#
        );
    }

    /// Mapped remote drives are disallowed even with an ordinary drive letter.
    #[test]
    fn rejects_remote_and_unknown_drives() {
        assert!(!local_drive(4));
        assert!(!local_drive(0));
        assert!(local_drive(3));
    }

    /// Exercise the host check without launching a handler, including OneDrive when present.
    #[cfg(windows)]
    #[test]
    fn checks_local_metadata() {
        use std::os::windows::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        assert!(local_metadata(path).unwrap().is_dir());
        if let Ok(root) = std::env::var("OneDrive")
            && local_document_path(&root)
            && let Ok(meta) = Path::new(&root).symlink_metadata()
            && meta.file_attributes() & 0x400 != 0
        {
            assert!(local_metadata(&root).is_err());
        }
    }

    /// Use a harmless empty sibling to reproduce the ambiguous shell layout.
    #[test]
    fn directory_never_uses_a_registered_handler() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("report.pdf");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(dir.path().join("report.pdf.exe"), []).unwrap();
        let Some(ExplorerInvocation::OpenDirectory { path }) =
            document_explorer(folder.to_str().unwrap(), &folder.metadata().unwrap())
        else {
            panic!("expected Explorer")
        };
        assert_eq!(Path::new(&path), folder);
        #[cfg(windows)]
        assert!(path.ends_with('\\'));
    }
    /// Metacharacters remain literal even after resolving a workspace-relative link.
    #[test]
    fn vscode_receives_one_literal_argument() {
        for path in [r"C:\repo\docs\a&b.txt", r"D:\My Files\%TEMP%^!.md"] {
            let exe = Path::new("Code.exe");
            let cmd = vscode_command(exe, path);
            assert_eq!(cmd.get_program(), exe);
            assert_eq!(cmd.get_args().collect::<Vec<_>>(), [path]);
        }
    }
    #[test]
    fn rejects_network_and_nonlocal_paths_before_lookup() {
        for path in [
            r"\\host\share\a.pdf",
            r"\\?\C:\a.pdf",
            r"C:\..\a.md",
            r"C:\a.exe:b.txt",
            r"C:\a.exe.",
            r"C:\a.pdf ",
            r"C:\con.txt",
            r"C:\PRN",
            r"C:\com1.log",
            r"C:\lpt².md",
            r"C:\nul\file.md",
            r"C:\aux",
            "C:abc",
            "a.md",
            "C:\\a\0.pdf",
        ] {
            assert!(!local_document_path(path));
        }
        assert!(local_document_path(r"C:\My Files\报告.pdf"));
    }
    #[test]
    fn scripts_shortcuts_and_unknown_types_are_reveal_only() {
        for path in [
            "file.exe",
            "a.html",
            "a.htm",
            "a.docm",
            "a.xlsm",
            "a.hta",
            "a.scr",
            "a.msi",
            "a.vbs",
            "a.svg",
            "a.pdf.lnk",
            "a.cmd",
            "a.ps1",
            "a.url",
            "a.js",
            "file",
            "a.unknown",
        ] {
            assert!(!is_viewable_document(path));
        }
        assert!(is_viewable_document("report.PDF"));
    }
}
