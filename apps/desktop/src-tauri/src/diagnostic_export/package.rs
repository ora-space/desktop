//! Assembles a diagnostic ZIP from an already-resolved plan.
//!
//! The plan holds only facts and paths the host resolved from their owners; this module decides
//! which files go in (an allowlist), streams them through [`ZipExport`], and writes the manifest
//! that says exactly what went in and what was skipped.

use ora_utils::archive::{AddEntryError, EntryTail, ZipExport, ZipExportError, refuse_links_below};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use time::{Date, macros::format_description};

/// Prefix of the daily Ora log files; anything else in the log directory is not exported.
const ORA_LOG_PREFIX: &str = "ora.log.";
/// The plugin log file the host writes to and the prefix of the files it sets aside on recovery.
const PLUGIN_ACTIVE_LOG: &str = "plugin.log";
const PLUGIN_RECOVERED_PREFIX: &str = "plugin.recovered-";

/// Which of the two packages is being built.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum PackageKind {
    Logs,
    Session,
}

/// Describes this Ora build and run.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OraInfo {
    pub version: String,
    pub build: &'static str,
    pub os: &'static str,
    pub arch: &'static str,
    pub runtime_log_level: String,
}

/// One installed plugin whose log is exported.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PluginPlan {
    pub id: String,
    pub namespace: String,
    pub name: String,
    pub version: String,
    pub log_level: String,
    /// The plugin's own log directory, below the shared plugin log root.
    pub log_directory: PathBuf,
}

/// The session a diagnostic package is about.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SessionPlan {
    pub session_id: String,
    pub agent_ref: Option<String>,
    pub agent_session_id: Option<String>,
    /// `timeout`, `wait`, `unbounded` or `unknown`.
    pub prompt_inactivity: &'static str,
    pub history_path: PathBuf,
}

/// An installed plugin whose log could not be located, recorded instead of failing the export.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct UnreadablePlugin {
    pub id: String,
    pub reason: String,
}

/// Everything needed to build one package.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PackagePlan {
    pub kind: PackageKind,
    pub exported_at: String,
    pub ora: OraInfo,
    /// The app data directory, the trusted base of the Ora logs and session histories.
    pub data_directory: PathBuf,
    /// The Ora home (`~/.ora`), the trusted base of the plugin logs, which live under
    /// `plugins/logs` there and not below the app data directory.
    ///
    /// Each base may itself be a link, but nothing below it may.
    pub plugin_home: PathBuf,
    pub ora_log_directory: PathBuf,
    pub plugins: Vec<PluginPlan>,
    /// Plugins whose metadata could not be read; each is listed as skipped.
    pub unreadable_plugins: Vec<UnreadablePlugin>,
    pub session: Option<SessionPlan>,
}

/// Where a packaged file came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum SourceCategory {
    Ora,
    Plugin,
    Session,
}

/// One file that was written into the package.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ManifestFile {
    path: String,
    category: SourceCategory,
    bytes: u64,
    truncated: bool,
}

/// One source that was left out, with the reason.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ManifestSkipped {
    source: String,
    reason: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ManifestPlugin<'a> {
    id: &'a str,
    version: &'a str,
    log_level: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ManifestSession<'a> {
    id: &'a str,
    agent_ref: Option<&'a str>,
    agent_session_id: Option<&'a str>,
    prompt_inactivity: &'a str,
}

/// The `manifest.json` document.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Manifest<'a> {
    format: u32,
    kind: PackageKind,
    exported_at: &'a str,
    ora: &'a OraInfo,
    plugins: Vec<ManifestPlugin<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session: Option<ManifestSession<'a>>,
    files: &'a [ManifestFile],
    skipped: &'a [ManifestSkipped],
}

/// Fails the whole export; skipped sources never produce this.
#[derive(Debug, thiserror::Error)]
pub(super) enum PackageError {
    #[error("{0}")]
    Archive(#[from] ZipExportError),
    #[error("a file could not be copied completely: {0}")]
    Entry(std::io::Error),
    #[error("the manifest could not be encoded: {0}")]
    Manifest(#[from] serde_json::Error),
}

/// One file the plan wants to package.
struct Candidate {
    entry: String,
    category: SourceCategory,
    /// The trusted base `source` must stay below without crossing a link.
    root: PathBuf,
    source: PathBuf,
    tail: EntryTail,
}

/// Builds the package at `destination`, replacing it only when everything succeeded.
///
/// A source that cannot be used before its entry starts is skipped and listed in the manifest. A
/// failure after an entry started fails the whole export, because the archive would otherwise
/// carry a file that looks complete but is not.
///
/// `before_publish` runs once the archive is complete, right before it replaces `destination`.
pub(super) fn write_package(
    plan: &PackagePlan,
    destination: &Path,
    before_publish: impl FnOnce() -> std::io::Result<()>,
) -> Result<(), PackageError> {
    let mut skipped: Vec<ManifestSkipped> = plan
        .unreadable_plugins
        .iter()
        .map(|plugin| ManifestSkipped {
            source: format!("plugins/{}", plugin.id),
            reason: plugin.reason.clone(),
        })
        .collect();
    let candidates = collect_candidates(plan, &mut skipped);
    let mut export = ZipExport::create(destination)?;
    let mut files = Vec::new();
    for candidate in candidates {
        match export.add_file(
            &candidate.entry,
            &candidate.root,
            &candidate.source,
            candidate.tail,
        ) {
            Ok(added) => files.push(ManifestFile {
                path: candidate.entry,
                category: candidate.category,
                bytes: added.bytes,
                truncated: added.truncated,
            }),
            Err(AddEntryError::Unavailable(error)) => skipped.push(ManifestSkipped {
                source: candidate.entry,
                reason: error.to_string(),
            }),
            Err(AddEntryError::Failed(error)) => return Err(PackageError::Entry(error)),
        }
    }
    let manifest = Manifest {
        format: 1,
        kind: plan.kind,
        exported_at: &plan.exported_at,
        ora: &plan.ora,
        plugins: plan
            .plugins
            .iter()
            .map(|plugin| ManifestPlugin {
                id: &plugin.id,
                version: &plugin.version,
                log_level: &plugin.log_level,
            })
            .collect(),
        session: plan.session.as_ref().map(|session| ManifestSession {
            id: &session.session_id,
            agent_ref: session.agent_ref.as_deref(),
            agent_session_id: session.agent_session_id.as_deref(),
            prompt_inactivity: session.prompt_inactivity,
        }),
        files: &files,
        skipped: &skipped,
    };
    export.add_bytes("manifest.json", &serde_json::to_vec_pretty(&manifest)?)?;
    export.finish_checked(before_publish)?;
    Ok(())
}

/// Lists the allowlisted files, recording a directory that cannot be read as skipped.
fn collect_candidates(plan: &PackagePlan, skipped: &mut Vec<ManifestSkipped>) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    match list_directory(
        &plan.data_directory,
        &plan.ora_log_directory,
        is_ora_log_name,
    ) {
        Ok(names) => candidates.extend(names.into_iter().map(|name| Candidate {
            entry: format!("ora/{name}"),
            category: SourceCategory::Ora,
            root: plan.data_directory.clone(),
            source: plan.ora_log_directory.join(&name),
            tail: EntryTail::AsIs,
        })),
        Err(error) => skipped.push(ManifestSkipped {
            source: "ora".to_owned(),
            reason: error.to_string(),
        }),
    }
    for plugin in &plan.plugins {
        let prefix = format!("plugins/{}/{}", plugin.namespace, plugin.name);
        match list_directory(&plan.plugin_home, &plugin.log_directory, is_plugin_log_name) {
            Ok(names) => {
                // The active log is renamed away during crash recovery before a new one is
                // created, so a directory can hold only recovered files; say what is missing.
                if !names.iter().any(|name| name == PLUGIN_ACTIVE_LOG) {
                    skipped.push(ManifestSkipped {
                        source: format!("{prefix}/{PLUGIN_ACTIVE_LOG}"),
                        reason: if names.is_empty() {
                            "the plugin has not written a log yet".to_owned()
                        } else {
                            "the active plugin log is missing".to_owned()
                        },
                    });
                }
                candidates.extend(names.into_iter().map(|name| Candidate {
                    entry: format!("{prefix}/{name}"),
                    category: SourceCategory::Plugin,
                    root: plan.plugin_home.clone(),
                    source: plugin.log_directory.join(&name),
                    tail: EntryTail::AsIs,
                }));
            }
            Err(error) => skipped.push(ManifestSkipped {
                source: format!("{prefix}/{PLUGIN_ACTIVE_LOG}"),
                reason: error.to_string(),
            }),
        }
    }
    if let Some(session) = &plan.session {
        candidates.push(Candidate {
            entry: format!("session/{}.jsonl", session.session_id),
            category: SourceCategory::Session,
            root: plan.data_directory.clone(),
            source: session.history_path.clone(),
            tail: EntryTail::WholeLines,
        });
    }
    candidates
}

/// Returns the sorted names in `directory` that `keep` accepts.
///
/// The chain from `root` down to `directory` is checked first, so a directory swapped for a link
/// is not even listed and no name from outside the trusted tree reaches the manifest.
fn list_directory(
    root: &Path,
    directory: &Path,
    keep: fn(&str) -> bool,
) -> std::io::Result<Vec<String>> {
    refuse_links_below(root, directory)?;
    let mut names = Vec::new();
    for entry in fs::read_dir(directory)? {
        if let Some(name) = entry?.file_name().to_str().filter(|name| keep(name)) {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

/// Accepts only `ora.log.` followed by a real calendar date.
fn is_ora_log_name(name: &str) -> bool {
    name.strip_prefix(ORA_LOG_PREFIX).is_some_and(|suffix| {
        Date::parse(suffix, &format_description!("[year]-[month]-[day]")).is_ok()
    })
}

/// Accepts the active plugin log and the files set aside after a crash, never the writer lock.
fn is_plugin_log_name(name: &str) -> bool {
    name == PLUGIN_ACTIVE_LOG
        || (name.starts_with(PLUGIN_RECOVERED_PREFIX) && name.ends_with(".log"))
}

#[cfg(test)]
#[path = "package_tests.rs"]
mod tests;
