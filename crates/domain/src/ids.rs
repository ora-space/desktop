use serde::{Deserialize, Serialize};
use std::fmt::{self, Display, Formatter};

macro_rules! define_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl Display for $name {
            fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    };
}

define_id!(ProjectId, "Identifies a persisted project.");
define_id!(WorkspaceId, "Identifies a persisted workspace.");
define_id!(
    RemoteConnectionId,
    "Identifies a saved login to one server. Never reused, so nothing stored for a deleted connection can apply to a later one."
);
define_id!(
    RemoteOperationId,
    "Identifies one write or command on a server, here and in the server's own record."
);
define_id!(TaskId, "Identifies a persisted task.");
define_id!(
    ScheduledTaskId,
    "Identifies a persisted scheduled task definition."
);
define_id!(
    ScheduledRunId,
    "Identifies one persisted scheduled task run."
);
define_id!(GitCleanupJobId, "Identifies a persisted Git cleanup job.");
define_id!(
    WorktreeProvisioningLeaseId,
    "Identifies a persisted worktree provisioning lease."
);
define_id!(SessionId, "Identifies a persisted session.");
define_id!(SkillId, "Identifies a persisted skill.");
define_id!(
    AgentDefinitionId,
    "Identifies a persisted configurable agent definition."
);
define_id!(WorkflowId, "Identifies a persisted workflow.");
define_id!(
    WorkflowSnapshotId,
    "Identifies a persisted workflow snapshot."
);
define_id!(WorkflowRunId, "Identifies a persisted workflow run.");
define_id!(
    WorkflowScopeId,
    "Identifies one workflow root generation or Loop round."
);
define_id!(
    WorkflowNodeRunId,
    "Identifies a persisted workflow node run."
);
