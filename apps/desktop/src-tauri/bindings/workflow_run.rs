//! Desktop bindings for workflow run.

use super::{Binding, Permission};

pub(super) const BINDINGS: &[Binding] = &[
    Binding::Unary {
        operation: "getWorkflowAssetImpact",
        handler: "commands::workflow_run::get_workflow_asset_impact",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "getWorkflowDebugContext",
        handler: "commands::workflow_run::get_workflow_debug_context",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "previewWorkflowDebug",
        handler: "commands::workflow_run::preview_workflow_debug",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "commitWorkflowDebug",
        handler: "commands::workflow_run::commit_workflow_debug",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "getWorkflowDebugAttempt",
        handler: "commands::workflow_run::get_workflow_debug_attempt",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "getWorkflowDebugHistory",
        handler: "commands::workflow_run::get_workflow_debug_history",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "createWorkflowRun",
        handler: "commands::workflow_run::create_workflow_run",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "getWorkflowRun",
        handler: "commands::workflow_run::get_workflow_run",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "listWorkflowRuns",
        handler: "commands::workflow_run::list_workflow_runs",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "listWorkflowRunsByWorkflow",
        handler: "commands::workflow_run::list_workflow_runs_by_workflow",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "listWorkflowNodeRuns",
        handler: "commands::workflow_run::list_workflow_node_runs",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "deleteWorkflowRun",
        handler: "commands::workflow_run::delete_workflow_run",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "renameWorkflowRun",
        handler: "commands::workflow_run::rename_workflow_run",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "startWorkflowRun",
        handler: "commands::workflow_run::start_workflow_run",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "cancelWorkflowRun",
        handler: "commands::workflow_run::cancel_workflow_run",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "restartWorkflowRun",
        handler: "commands::workflow_run::restart_workflow_run",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "resumeWorkflowRunFromFailure",
        handler: "commands::workflow_run::resume_workflow_run_from_failure",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "previewWorkflowRunResume",
        handler: "commands::workflow_run::preview_workflow_run_resume",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "previewRollbackRecovery",
        handler: "commands::workflow_run::preview_rollback_recovery",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "restoreRollbackRecovery",
        handler: "commands::workflow_run::restore_rollback_recovery",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "previewWorkflowRunScriptConfirmation",
        handler: "commands::workflow_run::preview_workflow_run_script_confirmation",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "confirmWorkflowRunScripts",
        handler: "commands::workflow_run::confirm_workflow_run_scripts",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "updateWorkflowRunInput",
        handler: "commands::workflow_run::update_workflow_run_input",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "retryBlockedWorkflowNode",
        handler: "commands::workflow_run::retry_blocked_workflow_node",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "completeWorkflowNode",
        handler: "commands::workflow_run::complete_workflow_node",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "confirmWorkflowNodeChecklist",
        handler: "commands::workflow_run::confirm_workflow_node_checklist",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "diagnoseWorkflowNodeFailure",
        handler: "commands::workflow_run::diagnose_workflow_node_failure",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "dryRunWorkflowScript",
        handler: "commands::workflow_run::dry_run_workflow_script",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "cancelWorkflowScriptDryRun",
        handler: "commands::workflow_run::cancel_workflow_script_dry_run",
        permission: Permission::MainWebview,
    },
    Binding::Unary {
        operation: "inspectWorkflowSkillAmbiguities",
        handler: "commands::workflow_run::inspect_workflow_skill_ambiguities",
        permission: Permission::MainWebview,
    },
];
