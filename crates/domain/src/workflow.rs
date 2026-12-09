use crate::{AuditFields, DomainModelError, Namespace, WorkflowId, WorkflowSnapshotId};
use serde::{Deserialize, Serialize};

/// Host-written provenance of a workflow definition, used to gate untrusted script execution.
///
/// Always written by host creation/import paths and never user-editable. Copies and published
/// snapshots inherit the source workflow's origin; pre-existing rows backfill as `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowOrigin {
    /// Created locally inside Desktop without importing external graph JSON.
    Local,
    /// Imported from a standalone workflow JSON file in the editor.
    FileImport,
    /// Imported from a local `.orax` plugin package.
    PackageImport,
    /// Installed or upgraded from a marketplace source.
    Marketplace,
    /// Pre-existing workflow created before origin tracking was introduced, or unrecognized value.
    #[default]
    Unknown,
}

impl WorkflowOrigin {
    /// Stable wire and SQLite representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::FileImport => "file_import",
            Self::PackageImport => "package_import",
            Self::Marketplace => "marketplace",
            Self::Unknown => "unknown",
        }
    }

    /// Parses a stored origin string, failing closed to `Unknown` on unrecognized values.
    pub fn parse_or_unknown(raw: &str) -> Self {
        match raw {
            "local" => Self::Local,
            "file_import" => Self::FileImport,
            "package_import" => Self::PackageImport,
            "marketplace" => Self::Marketplace,
            _ => Self::Unknown,
        }
    }

    /// Whether scripts in this workflow may run without explicit first-run confirmation.
    pub const fn is_local(self) -> bool {
        matches!(self, Self::Local)
    }

    /// Combines snapshot and workflow provenance fail-closed: local only when both are local.
    pub const fn combine_fail_closed(snapshot: Self, workflow: Self) -> Self {
        if snapshot.is_local() {
            workflow
        } else {
            snapshot
        }
    }
}

/// Represents one workflow definition entity with its lifecycle metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workflow {
    pub id: WorkflowId,
    pub namespace: Namespace,
    pub name: String,
    pub published_snapshot_id: Option<WorkflowSnapshotId>,
    pub origin: WorkflowOrigin,
    pub audit_fields: AuditFields,
}

impl Workflow {
    /// Creates a workflow while normalizing its user-facing name for stable lookup.
    pub fn new(
        id: WorkflowId,
        namespace: Namespace,
        name: impl Into<String>,
        published_snapshot_id: Option<WorkflowSnapshotId>,
        audit_fields: AuditFields,
    ) -> Result<Self, DomainModelError> {
        let name = name.into().trim().to_string();

        if name.is_empty() {
            return Err(DomainModelError::EmptyWorkflowName);
        }

        Ok(Self {
            id,
            namespace,
            name,
            published_snapshot_id,
            origin: WorkflowOrigin::Local,
            audit_fields,
        })
    }

    /// Sets the host-owned provenance of this workflow.
    pub fn with_origin(mut self, origin: WorkflowOrigin) -> Self {
        self.origin = origin;
        self
    }
}

/// Represents one versioned snapshot of a workflow graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowSnapshot {
    pub id: WorkflowSnapshotId,
    pub workflow_id: WorkflowId,
    pub version: String,
    pub graph: String,
    pub created_at: i64,
    pub updated_at: Option<i64>,
    pub is_deleted: bool,
}

impl WorkflowSnapshot {
    /// Creates a snapshot from already-validated version and graph fields.
    pub fn new(
        id: WorkflowSnapshotId,
        workflow_id: WorkflowId,
        version: impl Into<String>,
        graph: impl Into<String>,
        created_at: i64,
        updated_at: Option<i64>,
        is_deleted: bool,
    ) -> Self {
        Self {
            id,
            workflow_id,
            version: version.into(),
            graph: graph.into(),
            created_at,
            updated_at,
            is_deleted,
        }
    }
}

// ── Read models ──

/// Returned after a workflow is created with its initial draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedWorkflow {
    pub workflow: Workflow,
    pub draft: WorkflowSnapshot,
}

/// Full workflow detail including draft and currently published snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowDetail {
    pub workflow: Workflow,
    pub draft: WorkflowSnapshot,
    pub published: Option<WorkflowSnapshot>,
}

/// Lightweight workflow summary for list views — no graph data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowSummary {
    pub id: String,
    pub namespace: Namespace,
    pub name: String,
    pub published_version: Option<String>,
    /// Canonical `<namespace>/<identifier>` plugin id that imported this workflow, if any.
    ///
    /// Derived purely from marketplace import records for informational source status; does not
    /// grant ownership or alter the workflow's `local` namespace.
    pub source_plugin_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Version metadata without graph content, used in version history listings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowVersion {
    pub id: String,
    pub version: String,
    pub created_at: i64,
}
