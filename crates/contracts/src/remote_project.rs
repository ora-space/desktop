//! Choosing a directory on a server and making it a project.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Creates a project whose files live on a server.
///
/// The directory is confirmed over the open connection first; a request that fails leaves nothing
/// behind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-project.ts")]
pub struct CreateRemoteProjectRequest {
    pub name: String,
    pub connection_id: String,
    /// Absolute on the server, or starting with `~/`.
    pub path: String,
}

/// Lists the directories below one directory of a server, for choosing a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-project.ts")]
pub struct ListRemoteDirectoriesRequest {
    pub connection_id: String,
    /// Absolute on the server, `~`, or starting with `~/`.
    pub path: String,
    /// Keeps only names starting with this text; empty keeps all.
    pub name_prefix: String,
}

/// The directories found, sorted by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-project.ts")]
pub struct ListRemoteDirectoriesResponse {
    /// The listed directory as an absolute path.
    pub path: String,
    pub directories: Vec<RemoteDirectoryChoice>,
    /// More directories match than were returned.
    pub truncated: bool,
}

/// One directory a user can look into or choose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-project.ts")]
pub struct RemoteDirectoryChoice {
    pub name: String,
    /// The login user may list it. One that is not accessible is shown but cannot be chosen.
    pub accessible: bool,
}

/// Looks for directories that seem to be projects in the usual places of a server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-project.ts")]
pub struct FindRemoteProjectsRequest {
    pub connection_id: String,
}

/// Absolute paths of the directories found, nearest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-project.ts")]
pub struct FindRemoteProjectsResponse {
    pub paths: Vec<String>,
    /// The search stopped early, so there may be more.
    pub incomplete: bool,
}

/// Connects because the user opened a project on a server. Never asks for input: a login that needs
/// some is reported by the connection's state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-project.ts")]
pub struct OpenRemoteWorkspaceRequest {
    pub workspace_id: String,
}

/// Confirms that connecting has started or was not needed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "remote-project.ts")]
pub struct OpenRemoteWorkspaceResponse {}

/// Exports every TypeScript binding declared in this module into the target directory.
pub(crate) fn export(config: &ts_rs::Config) -> Result<(), ts_rs::ExportError> {
    CreateRemoteProjectRequest::export(config)?;
    ListRemoteDirectoriesRequest::export(config)?;
    ListRemoteDirectoriesResponse::export(config)?;
    RemoteDirectoryChoice::export(config)?;
    FindRemoteProjectsRequest::export(config)?;
    FindRemoteProjectsResponse::export(config)?;
    OpenRemoteWorkspaceRequest::export(config)?;
    OpenRemoteWorkspaceResponse::export(config)?;
    Ok(())
}
