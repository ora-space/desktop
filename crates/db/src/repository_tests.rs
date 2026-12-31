use ora_application::{
    BindWorkflowNodeSessionResult, CancelWorkflowRunResult, ConflictSkipCommit, FileChange,
    NewImportedWorkflow, NodeFailure, NodeFailureKind, NodeRunToStart, ProjectRepository,
    RestartWorkflowRunResult, ResumeWorkflowRunResult, SessionOwner, SessionRepository,
    SkillImportRepository, SkillImportWrite, SkillNameClaimedError, SkillRepository,
    SourcePrecondition, StartWorkflowRunResult, WorkflowDocumentSource,
    WorkflowDocumentSourceRepository, WorkflowRepository, WorkflowRunCreateOutcome,
    WorkflowRunEngineRepository, WorkflowRunPayload, WorkflowRunRepository, WorkflowVariablePool,
};
use ora_contracts::WorkflowRunLocale;
use ora_domain::{
    AgentRef, AuditFields, Namespace, PluginId, Project, ProjectId, Session, SessionForkKind,
    SessionForkMode, SessionId, SessionLineage, SessionSourceRange, SessionStatus, Skill, SkillId,
    SkillOrigin, Workflow, WorkflowId, WorkflowNodeRunId, WorkflowNodeStatus, WorkflowRun,
    WorkflowRunId, WorkflowRunStatus, WorkflowSnapshot, WorkflowSnapshotId, Workspace,
    WorkspaceKind, WorkspaceLifecycle, WorkspaceLocation,
};
use ora_logging::with_trace_logging;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::{
    DatabaseBootstrapper, DatabaseLocation, PluginSkillProjection, RepositoryPool,
    SqliteProjectRepository, SqliteSessionRepository, SqliteSkillRepository,
    SqliteWorkflowDocumentSourceRepository, SqliteWorkflowRepository,
    SqliteWorkflowRunEngineRepository, SqliteWorkflowRunRepository, SqliteWorkspaceRepository,
    TimestampSource, default_migration_catalog,
};

/// Supplies deterministic timestamps for repository integration fixtures.
#[derive(Clone, Copy, Debug)]
struct FixedTimestampSource;

impl TimestampSource for FixedTimestampSource {
    /// Returns the fixed timestamp used while opening the test database.
    fn current_timestamp_millis(&self) -> i64 {
        1
    }
}

/// Verifies plugin Skills store `package_root` directly on `skills` and disappear when removed.
#[test]
fn plugin_skill_projection_round_trips_and_is_removed_with_its_plugin() {
    let (temp_dir, pool) = bootstrapped_pool();
    let repository = SqliteSkillRepository::new(pool.clone());
    let plugin_id = PluginId::new("official", "review-pack").unwrap();
    let package_root = temp_dir.path().join("plugins/review-pack/review");
    std::fs::create_dir_all(&package_root).unwrap();
    std::fs::write(package_root.join("SKILL.md"), b"manifest").unwrap();
    repository
        .replace_plugin_skills(
            &plugin_id,
            "1.2.3",
            &[PluginSkillProjection {
                name: "review".to_string(),
                description: "Reviews changes".to_string(),
                package_root: package_root.clone(),
            }],
            10,
        )
        .unwrap();

    let skills = repository.list_skills().unwrap();
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].namespace.as_ref(), "official/review-pack");
    assert_eq!(skills[0].name, "review");
    assert_eq!(
        skills[0].origin,
        SkillOrigin::Plugin {
            plugin_id: plugin_id.clone(),
            package_root,
        }
    );

    repository.remove_plugin_skills(&plugin_id, 20).unwrap();
    assert!(repository.list_skills().unwrap().is_empty());
}

/// Verifies the active-name unique index surfaces as a typed claim, not a storage failure.
#[test]
fn create_skill_reports_a_visible_name_claim() {
    let (_temp_dir, pool) = bootstrapped_pool();
    let repository = SqliteSkillRepository::new(pool);
    let namespace = Namespace::local();
    let skill = |id: &str, name: &str, updated_at: i64| {
        Skill::new(
            SkillId::new(id),
            namespace.clone(),
            name,
            "Description",
            AuditFields::new(1, updated_at, /*is_deleted*/ false),
        )
        .unwrap()
    };

    repository
        .create_skill(skill("skill-1", "grilling", 1))
        .unwrap();

    // The index compares names case-insensitively, exactly like the name lookup.
    let error = repository
        .create_skill(skill("skill-2", "Grilling", 2))
        .unwrap_err();
    assert!(error.is::<SkillNameClaimedError>());

    // Only visible rows are covered, so a deleted skill frees its name again.
    repository
        .soft_delete_skill(&SkillId::new("skill-1"), 3)
        .unwrap();
    repository
        .create_skill(skill("skill-3", "grilling", 4))
        .unwrap();
    assert_eq!(repository.list_skills().unwrap().len(), 1);
}
/// The local import write must reject a plugin that committed after the preview, including restores.
#[test]
fn guarded_skill_import_write_rejects_visible_plugin_claims() {
    let (temp, pool) = bootstrapped_pool();
    let importer = SqliteSkillRepository::new(pool.clone());
    let plugin_writer = SqliteSkillRepository::new(pool);
    let make_local = |id: &str, description: &str, updated_at| {
        Skill::new(
            SkillId::new(id),
            Namespace::local(),
            "review",
            description,
            AuditFields::new(1, updated_at, /*is_deleted*/ false),
        )
        .unwrap()
    };
    let original = importer
        .create_skill(make_local("existing", "Original", 1))
        .unwrap();
    let plugin = PluginId::new("official", "pack").unwrap();
    plugin_writer
        .replace_plugin_skills(
            &plugin,
            "1.0",
            &[PluginSkillProjection {
                name: "Review".into(),
                description: "Plugin".into(),
                package_root: temp.path().join("review"),
            }],
            2,
        )
        .unwrap();
    let restored = make_local("existing", "Restored", 3);
    assert!(
        importer
            .persist_unambiguous_skill(restored.clone(), SkillImportWrite::Restore)
            .unwrap_err()
            .is::<SkillNameClaimedError>()
    );
    assert_eq!(importer.find_skill(&original.id).unwrap(), Some(original));
    // Test the create path without a local name claim: only the installed plugin blocks it.
    importer
        .soft_delete_skill(&SkillId::new("existing"), 4)
        .unwrap();
    let new = make_local("new", "Imported", 5);
    assert!(
        importer
            .persist_unambiguous_skill(new.clone(), SkillImportWrite::Create)
            .unwrap_err()
            .is::<SkillNameClaimedError>()
    );
    assert_eq!(importer.find_skill(&new.id).unwrap(), None);
    plugin_writer.remove_plugin_skills(&plugin, 6).unwrap();
    assert_eq!(
        importer
            .persist_unambiguous_skill(new.clone(), SkillImportWrite::Create)
            .unwrap(),
        new
    );
    let restored = make_local("new", "Restored", 7);
    assert_eq!(
        importer
            .persist_unambiguous_skill(restored.clone(), SkillImportWrite::Restore)
            .unwrap(),
        restored
    );
}

/// The import of a deleted local name restores its latest retired identity under plugin guards.
#[test]
fn retired_local_skill_import_restores_latest_identity_and_respects_plugin_claims() {
    let (temp, pool) = bootstrapped_pool();
    let importer = SqliteSkillRepository::new(pool.clone());
    let plugin_writer = SqliteSkillRepository::new(pool);
    let make_local = |id: &str, name: &str, description: &str, updated_at: i64| {
        Skill::new(
            SkillId::new(id),
            Namespace::local(),
            name,
            description,
            AuditFields::new(1, updated_at, /*is_deleted*/ false),
        )
        .unwrap()
    };
    let older = importer
        .create_skill(make_local("old", "review", "Old", 1))
        .unwrap();
    importer.soft_delete_skill(&older.id, 2).unwrap();
    let newer = importer
        .create_skill(make_local("new", "Review", "Newer", 3))
        .unwrap();
    importer.soft_delete_skill(&newer.id, 4).unwrap();

    let retired = importer
        .find_retired_local_skill_by_name(&Namespace::local(), "REVIEW")
        .unwrap()
        .unwrap();
    assert_eq!(retired.id, newer.id);

    let plugin = PluginId::new("official", "pack").unwrap();
    plugin_writer
        .replace_plugin_skills(
            &plugin,
            "1.0",
            &[
                PluginSkillProjection {
                    name: "review".into(),
                    description: "Plugin review".into(),
                    package_root: temp.path().join("review"),
                },
                PluginSkillProjection {
                    name: "plugin-only".into(),
                    description: "Plugin only".into(),
                    package_root: temp.path().join("plugin-only"),
                },
            ],
            5,
        )
        .unwrap();
    let candidate = make_local("new", "review", "Restored", 6);
    assert!(
        importer
            .persist_unambiguous_skill(candidate.clone(), SkillImportWrite::RestoreRetired)
            .unwrap_err()
            .is::<SkillNameClaimedError>()
    );
    assert_eq!(
        importer
            .find_retired_local_skill_by_name(&Namespace::local(), "review")
            .unwrap()
            .unwrap()
            .id,
        newer.id
    );

    let restored = importer.restore_retired_local_skill(candidate).unwrap();
    assert_eq!(restored.id, newer.id);
    assert_eq!(
        importer
            .find_skill_by_name(&Namespace::local(), "review")
            .unwrap()
            .unwrap()
            .description,
        "Restored"
    );
    assert_eq!(
        importer
            .find_retired_local_skill_by_name(&Namespace::local(), "review")
            .unwrap()
            .unwrap()
            .id,
        older.id
    );

    plugin_writer.remove_plugin_skills(&plugin, 7).unwrap();
    assert!(
        importer
            .find_retired_local_skill_by_name(&Namespace::local(), "plugin-only")
            .unwrap()
            .is_none()
    );
}

/// Verifies project creation materializes the shared main workspace used by ordinary sessions.
#[test]
fn project_creation_creates_main_workspace() {
    let (temp_dir, pool) = bootstrapped_pool();
    let workspace_path = existing_workspace_path(&temp_dir);
    let project_repository = SqliteProjectRepository::new(pool.clone());
    let workspace_repository = SqliteWorkspaceRepository::new(pool);
    let project = Project::new(
        ProjectId::new("project-1"),
        "Demo",
        AuditFields::new(10, 10, false),
    );

    assert_eq!(
        project_repository
            .create_project(
                project.clone(),
                WorkspaceLocation::local_filesystem(workspace_path.to_string_lossy()),
            )
            .unwrap(),
        project
    );
    let workspace = workspace_repository
        .list_workspaces(&ProjectId::new("project-1"))
        .unwrap();
    assert_eq!(
        workspace,
        vec![Workspace::new(
            workspace[0].id.clone(),
            ProjectId::new("project-1"),
            WorkspaceKind::Main,
            WorkspaceLocation::local_filesystem(workspace_path.to_string_lossy()),
            WorkspaceLifecycle::Active,
            AuditFields::new(10, 10, false),
        )],
    );
}

/// Verifies a local checkout never waits for provisioning, even if its directory is absent now.
///
/// Nothing ever promotes a local main Workspace out of `provisioning`, so a directory that was
/// missing for an instant at creation used to strand the project forever. Availability is a
/// runtime fact that cwd resolution re-checks on every use instead.
#[test]
fn project_creation_admits_local_main_workspace_without_probing_the_directory() {
    let (temp_dir, pool) = bootstrapped_pool();
    let missing_path = temp_dir.path().join("missing-repository");
    let project_repository = SqliteProjectRepository::new(pool.clone());
    let workspace_repository = SqliteWorkspaceRepository::new(pool);
    project_repository
        .create_project(
            Project::new(
                ProjectId::new("project-1"),
                "Demo",
                AuditFields::new(10, 10, false),
            ),
            WorkspaceLocation::local_filesystem(missing_path.to_string_lossy()),
        )
        .unwrap();

    let workspace = workspace_repository
        .find_main_workspace(&ProjectId::new("project-1"))
        .unwrap()
        .unwrap();
    assert_eq!(workspace.lifecycle, WorkspaceLifecycle::Active);
    assert!(
        ora_application::WorkspaceRepository::is_provisioning_ready(
            &workspace_repository,
            &workspace.id
        )
        .unwrap()
    );
}

/// Verifies a server location survives storage unchanged and is usable as soon as it is written.
///
/// Two servers may hold the same path, so the connection is part of the location's identity.
#[test]
fn ssh_projects_round_trip_connection_and_server_path() {
    let (_temp_dir, pool) = bootstrapped_pool();
    let project_repository = SqliteProjectRepository::new(pool.clone());
    let workspace_repository = SqliteWorkspaceRepository::new(pool.clone());
    let locations = ["connection-1", "connection-2"].map(|connection| WorkspaceLocation::Ssh {
        connection_id: ora_domain::RemoteConnectionId::new(connection),
        path: ora_domain::RemotePath::parse("/srv/My Project").unwrap(),
    });
    let create = |index: usize, location: &WorkspaceLocation| {
        project_repository.create_project(
            Project::new(
                ProjectId::new(format!("project-{index}")),
                "Demo",
                AuditFields::new(10, 10, false),
            ),
            location.clone(),
        )
    };
    // A project must not outlive or precede the connection it needs.
    assert!(create(0, &locations[0]).is_err());
    assert_eq!(project_repository.list_projects().unwrap(), Vec::new());

    pool.with_connection(|connection| {
        connection.execute_batch(
            "INSERT INTO remote_connections
                 (id, name, host, user_name, login_method, created_at, updated_at)
             VALUES ('connection-1', 'Build', 'build', 'alice', 'password', 1, 1),
                    ('connection-2', 'Build', 'build', 'alice', 'password', 1, 1);",
        )?;
        Ok(())
    })
    .unwrap();
    for (index, location) in locations.iter().enumerate() {
        create(index, location).unwrap();
    }

    let stored = [0, 1].map(|index| {
        let workspace = workspace_repository
            .find_main_workspace(&ProjectId::new(format!("project-{index}")))
            .unwrap()
            .unwrap();
        let ready = ora_application::WorkspaceRepository::is_provisioning_ready(
            &workspace_repository,
            &workspace.id,
        )
        .unwrap();
        (workspace.location, workspace.lifecycle, ready)
    });
    assert_eq!(
        stored,
        locations.map(|location| (location, WorkspaceLifecycle::Active, true)),
    );
}

/// Verifies sessions can be stored and read with only their direct workspace foreign key.
#[test]
fn session_round_trip_persists_workspace_and_mcp_selection() {
    let (temp_dir, pool) = bootstrapped_pool();
    let workspace_path = existing_workspace_path(&temp_dir);
    let project_repository = SqliteProjectRepository::new(pool.clone());
    let workspace_repository = SqliteWorkspaceRepository::new(pool.clone());
    let session_repository = SqliteSessionRepository::new(pool);
    project_repository
        .create_project(
            Project::new(
                ProjectId::new("project-1"),
                "Demo",
                AuditFields::new(10, 10, false),
            ),
            WorkspaceLocation::local_filesystem(workspace_path.to_string_lossy()),
        )
        .unwrap();
    let workspace = workspace_repository
        .find_main_workspace(&ProjectId::new("project-1"))
        .unwrap()
        .unwrap();
    let session = Session::new(
        SessionId::new("session-1"),
        workspace.id.clone(),
        AgentRef::parse("ora-space.opencode").unwrap(),
        "provider-session-1",
        // An unrelated running session shares the workspace but must not block
        // deletion of this completed workflow run.
        SessionStatus::Running,
        ora_domain::SessionMcpSelection::Explicit(std::collections::BTreeSet::from([
            ora_domain::PluginId::parse("official/github").unwrap(),
        ])),
        AuditFields::new(20, 20, false),
    );

    assert_eq!(
        session_repository.create_session(session.clone()).unwrap(),
        session
    );
    assert_eq!(
        session_repository
            .find_session(&SessionId::new("session-1"))
            .unwrap(),
        Some(session)
    );
}

/// Verifies branch lineage columns and independent source ranges round-trip intact and survive
/// deleting the source session.
#[test]
fn session_branch_lineage_and_source_ranges_round_trip() {
    let (temp_dir, pool) = bootstrapped_pool();
    let workspace_path = existing_workspace_path(&temp_dir);
    let project_repository = SqliteProjectRepository::new(pool.clone());
    let workspace_repository = SqliteWorkspaceRepository::new(pool.clone());
    let session_repository = SqliteSessionRepository::new(pool);
    project_repository
        .create_project(
            Project::new(
                ProjectId::new("project-1"),
                "Demo",
                AuditFields::new(10, 10, false),
            ),
            WorkspaceLocation::local_filesystem(workspace_path.to_string_lossy()),
        )
        .unwrap();
    let workspace = workspace_repository
        .find_main_workspace(&ProjectId::new("project-1"))
        .unwrap()
        .unwrap();
    let parent = Session::new(
        SessionId::new("parent-session"),
        workspace.id.clone(),
        AgentRef::parse("ora-space.opencode").unwrap(),
        "provider-parent",
        SessionStatus::Running,
        ora_domain::SessionMcpSelection::Automatic,
        AuditFields::new(20, 20, false),
    );
    session_repository.create_session(parent.clone()).unwrap();
    let lineage = SessionLineage {
        fork_turn: None,
        title_turn: None,
        root_session_id: parent.id.to_string(),
        parent_session_id: parent.id.to_string(),
        fork_from_seq: 4,
        cutoff_seq: 4,
        fork_mode: SessionForkMode::TranscriptRebuild,
        fork_kind: SessionForkKind::Edit,
        source_ranges: vec![
            SessionSourceRange {
                source_session_id: "root-session".to_string(),
                start_seq: 1,
                end_seq: 3,
            },
            SessionSourceRange {
                source_session_id: parent.id.to_string(),
                start_seq: 3,
                end_seq: 5,
            },
        ],
    };
    let child = Session::new(
        SessionId::new("child-session"),
        workspace.id.clone(),
        AgentRef::parse("ora-space.opencode").unwrap(),
        "provider-child",
        SessionStatus::Running,
        ora_domain::SessionMcpSelection::Explicit(std::collections::BTreeSet::from([
            PluginId::parse("official/github").unwrap(),
        ])),
        AuditFields::new(21, 21, false),
    )
    .with_lineage(lineage);
    assert_eq!(
        session_repository.create_session(child.clone()).unwrap(),
        child
    );
    assert_eq!(
        session_repository.find_session(&child.id).unwrap(),
        Some(child.clone())
    );
    assert_eq!(
        session_repository.list_standalone_sessions().unwrap(),
        vec![parent.clone(), child.clone()]
    );

    session_repository
        .soft_delete_session(&parent.id, 30)
        .unwrap();
    assert_eq!(
        session_repository.find_session(&child.id).unwrap(),
        Some(child)
    );
}

/// Verifies workflow session ownership survives completion, restart, and database reopening.
#[test]
fn standalone_session_list_excludes_workflow_node_sessions() {
    let (temp_dir, pool) = bootstrapped_pool();
    let workspace_path = existing_workspace_path(&temp_dir);
    let project_repository = SqliteProjectRepository::new(pool.clone());
    let workspace_repository = SqliteWorkspaceRepository::new(pool.clone());
    let session_repository = SqliteSessionRepository::new(pool.clone());
    let workflow_repository = SqliteWorkflowRepository::new(pool.clone());
    let run_repository = SqliteWorkflowRunRepository::new(pool.clone());
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool);
    project_repository
        .create_project(
            Project::new(
                ProjectId::new("project-1"),
                "Demo",
                AuditFields::new(10, 10, false),
            ),
            WorkspaceLocation::local_filesystem(workspace_path.to_string_lossy()),
        )
        .unwrap();
    let workspace = workspace_repository
        .find_main_workspace(&ProjectId::new("project-1"))
        .unwrap()
        .unwrap();
    let standalone = Session::new(
        SessionId::new("session-standalone"),
        workspace.id.clone(),
        AgentRef::parse("ora-space.opencode").unwrap(),
        "provider-standalone",
        SessionStatus::Running,
        ora_domain::SessionMcpSelection::Automatic,
        AuditFields::new(20, 20, false),
    );
    let workflow_session = Session::new(
        SessionId::new("session-workflow"),
        workspace.id.clone(),
        AgentRef::parse("ora-space.opencode").unwrap(),
        "provider-workflow",
        SessionStatus::Running,
        ora_domain::SessionMcpSelection::Automatic,
        AuditFields::new(21, 21, false),
    );
    session_repository
        .create_session(standalone.clone())
        .unwrap();
    session_repository
        .create_session(workflow_session.clone())
        .unwrap();

    let workflow_id = WorkflowId::new("workflow-1");
    let snapshot_id = WorkflowSnapshotId::new("snapshot-1");
    workflow_repository
        .create_workflow(
            Workflow::new(
                workflow_id.clone(),
                Namespace::local(),
                "Review",
                None,
                AuditFields::new(10, 10, false),
            )
            .unwrap(),
            WorkflowSnapshot::new(
                snapshot_id.clone(),
                workflow_id.clone(),
                "draft",
                "{}",
                10,
                Some(10),
                false,
            ),
        )
        .unwrap();
    let run_id = WorkflowRunId::new("run-1");
    run_repository
        .create_run(WorkflowRun::new(
            run_id.clone(),
            workspace.id,
            workflow_id,
            snapshot_id,
            "Review run",
            WorkflowRunStatus::Pending,
            Some("{\"current_nodes\":[]}".to_string()),
            None,
            None,
            None,
            None,
            None,
            None,
            AuditFields::new(30, 30, false),
        ))
        .unwrap();
    let node_run_id = WorkflowNodeRunId::new("node-run-1");
    assert_eq!(
        engine_repository
            .start_run(
                &run_id,
                &NodeRunToStart {
                    id: node_run_id.clone(),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "agent-1".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: None,
                },
                40,
            )
            .unwrap(),
        StartWorkflowRunResult::Started
    );
    let executor = ora_application::AgentExecutor {
        only_agent: None,
        agent_cli: workflow_session.agent_ref.to_string(),
        model_id: "active".into(),
    };
    assert_eq!(
        engine_repository
            .bind_routed_session(&node_run_id, &workflow_session.id, &executor, 50)
            .unwrap(),
        BindWorkflowNodeSessionResult::Bound
    );

    let bound = engine_repository
        .find_node_run_by_id(&node_run_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        ora_application::AgentExecutor::from_attempt(bound.payload.as_deref()),
        Some(executor)
    );
    assert_eq!(
        session_repository.list_sessions().unwrap(),
        vec![standalone.clone(), workflow_session.clone()]
    );
    assert_eq!(
        session_repository.list_standalone_sessions().unwrap(),
        vec![standalone.clone()]
    );

    assert_eq!(
        engine_repository
            .complete_node(
                &node_run_id,
                Some("Agent result".to_string()),
                /*structured_output*/ None,
                /*stop_reason*/ None,
                Vec::new(),
                /*payload_patch*/ None,
                /*now*/ 60,
            )
            .unwrap(),
        ora_application::AdvanceWorkflowRunResult::Advanced
    );
    engine_repository
        .finish_run(&run_id, Some("Agent result".to_string()), /*now*/ 70)
        .unwrap();
    assert_eq!(
        session_repository.list_standalone_sessions().unwrap(),
        vec![standalone.clone()]
    );
    assert_eq!(
        engine_repository.restart_run(&run_id, /*now*/ 80).unwrap(),
        RestartWorkflowRunResult::Restarted
    );
    // Restart retires the node row, but must not turn its retained conversation into a chat.
    assert_eq!(
        session_repository.list_standalone_sessions().unwrap(),
        vec![standalone.clone()]
    );
    assert_eq!(
        [
            session_repository.session_owner(&standalone.id).unwrap(),
            session_repository
                .session_owner(&workflow_session.id)
                .unwrap(),
        ],
        [SessionOwner::Standalone, SessionOwner::WorkflowNode]
    );
    assert_eq!(
        session_repository
            .find_session(&workflow_session.id)
            .unwrap(),
        Some(workflow_session.clone())
    );

    let reopened_pool = with_trace_logging(|| {
        DatabaseBootstrapper::new(FixedTimestampSource)
            .bootstrap_repository_pool(
                &DatabaseLocation::path(temp_dir.path().join("repositories.sqlite3")),
                &default_migration_catalog().unwrap(),
            )
            .unwrap()
    });
    let reopened_sessions = SqliteSessionRepository::new(reopened_pool);
    assert_eq!(
        reopened_sessions.list_standalone_sessions().unwrap(),
        vec![standalone.clone()]
    );
    assert_eq!(
        reopened_sessions.list_sessions().unwrap(),
        vec![standalone, workflow_session]
    );
}

/// D2: a Failed run still binds an in-flight sibling whose node-run status is Running.
#[test]
fn bind_node_run_session_accepts_running_node_after_sibling_fails_the_run() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_repository = SqliteWorkflowRunRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);
    assert_eq!(
        engine_repository
            .start_run(
                &run_id,
                &NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-start"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "start".to_string(),
                    node_type: "start".to_string(),
                    input: None,
                    iteration: None,
                },
                40,
            )
            .unwrap(),
        StartWorkflowRunResult::Started
    );
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[
                NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-a"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "a".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: None,
                },
                NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-b"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "b".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: None,
                },
            ],
            50,
        )
        .unwrap();
    let session_id = create_run_workspace_session(&pool, &run_id);
    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-b"),
            NodeFailure::new(NodeFailureKind::PromptTemplate, "b prompt failed"),
            ora_application::FailurePropagation::Run,
            60,
        )
        .unwrap();
    let run = run_repository.find_run(&run_id).unwrap().unwrap();
    assert_eq!(run.status, WorkflowRunStatus::Failed);

    assert_eq!(
        engine_repository
            .bind_node_run_session(&WorkflowNodeRunId::new("nr-a"), &session_id, 70)
            .unwrap(),
        BindWorkflowNodeSessionResult::Bound
    );
    let nodes = engine_repository.list_node_runs(&run_id).unwrap();
    let node_a = nodes.iter().find(|node| node.node_id == "a").unwrap();
    assert_eq!(node_a.session_id.as_ref(), Some(&session_id));
    assert_eq!(node_a.status, WorkflowNodeStatus::Running);
}

/// Cancellation rejects bind through the node-run status, not the run status.
#[test]
fn bind_node_run_session_rejects_cancelled_node_run() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);
    engine_repository
        .start_run(
            &run_id,
            &NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-start"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "start".to_string(),
                node_type: "start".to_string(),
                input: None,
                iteration: None,
            },
            40,
        )
        .unwrap();
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-a"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "a".to_string(),
                node_type: "agent".to_string(),
                input: None,
                iteration: None,
            }],
            50,
        )
        .unwrap();
    let session_id = create_run_workspace_session(&pool, &run_id);
    assert_eq!(
        engine_repository.cancel_run(&run_id, 60).unwrap(),
        CancelWorkflowRunResult::Cancelled
    );

    assert_eq!(
        engine_repository
            .bind_node_run_session(&WorkflowNodeRunId::new("nr-a"), &session_id, 70)
            .unwrap(),
        BindWorkflowNodeSessionResult::NotRunning
    );
}

/// Verifies workflow runs persist and project-list through their workspace without a task row.
#[test]
fn workflow_run_round_trip_uses_workspace_id() {
    let (temp_dir, pool) = bootstrapped_pool();
    let workspace_path = existing_workspace_path(&temp_dir);
    let project_repository = SqliteProjectRepository::new(pool.clone());
    let workspace_repository = SqliteWorkspaceRepository::new(pool.clone());
    let workflow_repository = SqliteWorkflowRepository::new(pool.clone());
    let run_repository = SqliteWorkflowRunRepository::new(pool);
    project_repository
        .create_project(
            Project::new(
                ProjectId::new("project-1"),
                "Demo",
                AuditFields::new(10, 10, false),
            ),
            WorkspaceLocation::local_filesystem(workspace_path.to_string_lossy()),
        )
        .unwrap();
    let workspace = workspace_repository
        .find_main_workspace(&ProjectId::new("project-1"))
        .unwrap()
        .unwrap();
    let workflow_id = WorkflowId::new("workflow-1");
    let snapshot_id = WorkflowSnapshotId::new("snapshot-1");
    workflow_repository
        .create_workflow(
            Workflow::new(
                workflow_id.clone(),
                Namespace::local(),
                "Review",
                None,
                AuditFields::new(10, 10, false),
            )
            .unwrap(),
            WorkflowSnapshot::new(
                snapshot_id.clone(),
                workflow_id.clone(),
                "draft",
                "{}",
                10,
                Some(10),
                false,
            ),
        )
        .unwrap();
    let run = WorkflowRun::new(
        WorkflowRunId::new("run-1"),
        workspace.id.clone(),
        workflow_id,
        snapshot_id,
        "Review run",
        WorkflowRunStatus::Succeeded,
        Some("done".to_string()),
        Some("{}".to_string()),
        None,
        None,
        None,
        Some(20),
        Some(30),
        ora_domain::AuditFields::new(20, 30, false),
    );

    assert_eq!(
        run_repository.create_run(run.clone()).unwrap(),
        WorkflowRunCreateOutcome::Created(Box::new(run.clone())),
    );
    assert_eq!(run_repository.find_run(&run.id).unwrap(), Some(run.clone()));
    assert_eq!(
        run_repository
            .list_runs_by_project(&ProjectId::new("project-1"))
            .unwrap(),
        vec![ora_domain::WorkflowRunSummary {
            workflow_deleted: false,
            id: run.id.clone(),
            name: run.name.clone(),
            workspace_id: workspace.id.clone(),
            project_id: ProjectId::new("project-1"),
            workflow_id: run.workflow_id.clone(),
            version: "draft".to_string(),
            status: run.status,
            has_awaiting_node: false,
            started_at: run.started_at,
            finished_at: run.finished_at,
            created_at: run.audit_fields.created_at,
        }]
    );
}

/// The archived workflow and its last referenced graph change in the same write transactions.
#[test]
fn workflow_archive_preserves_shared_frozen_snapshot_until_last_run_is_deleted() {
    verify_archived_snapshot_reclamation(false);
}

/// A project cascade must reclaim the same final reference as direct deletion.
#[test]
fn project_cascade_reclaims_last_archived_frozen_snapshot() {
    verify_archived_snapshot_reclamation(true);
}

fn verify_archived_snapshot_reclamation(cascade: bool) {
    let (temp_dir, pool) = bootstrapped_pool();
    let workspace_path = existing_workspace_path(&temp_dir);
    let project_repository = SqliteProjectRepository::new(pool.clone());
    let workspace_repository = SqliteWorkspaceRepository::new(pool.clone());
    let workflow_repository = SqliteWorkflowRepository::new(pool.clone());
    let run_repository = SqliteWorkflowRunRepository::new(pool.clone());
    project_repository
        .create_project(
            Project::new(
                ProjectId::new("project-1"),
                "Demo",
                AuditFields::new(10, 10, false),
            ),
            WorkspaceLocation::local_filesystem(workspace_path.to_string_lossy()),
        )
        .unwrap();
    let workspace = workspace_repository
        .find_main_workspace(&ProjectId::new("project-1"))
        .unwrap()
        .unwrap();
    let workflow_id = WorkflowId::new("workflow-1");
    let snapshot_id = WorkflowSnapshotId::new("snapshot-1");
    workflow_repository
        .create_workflow(
            Workflow::new(
                workflow_id.clone(),
                Namespace::local(),
                "Review",
                None,
                AuditFields::new(10, 10, false),
            )
            .unwrap(),
            WorkflowSnapshot::new(
                snapshot_id.clone(),
                workflow_id.clone(),
                "draft",
                "{}",
                10,
                Some(10),
                false,
            ),
        )
        .unwrap();
    let frozen = WorkflowSnapshotId::new("frozen");
    workflow_repository
        .publish_snapshot(&workflow_id, frozen.clone(), "v1".into(), 11)
        .unwrap();
    let stopped = |id| {
        WorkflowRun::new(
            WorkflowRunId::new(id),
            workspace.id.clone(),
            workflow_id.clone(),
            frozen.clone(),
            "Historical run",
            WorkflowRunStatus::Succeeded,
            None,
            None,
            None,
            None,
            None,
            Some(20),
            Some(30),
            AuditFields::new(20, 30, false),
        )
    };
    let mut pending = stopped("pending");
    pending.status = WorkflowRunStatus::Pending;
    run_repository.create_run(pending.clone()).unwrap();
    assert_eq!(
        workflow_repository
            .soft_delete_workflow(&workflow_id, 32)
            .unwrap(),
        ora_application::DeleteWorkflowResult::ActiveRuns,
    );
    pool.with_connection(|db| {
        db.execute(
            "UPDATE workflow_runs SET run_status=?1 WHERE id=?2",
            rusqlite::params![
                WorkflowRunStatus::Running.database_value(),
                pending.id.as_ref()
            ],
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        workflow_repository
            .soft_delete_workflow(&workflow_id, 32)
            .unwrap(),
        ora_application::DeleteWorkflowResult::ActiveRuns,
    );
    pool.with_connection(|db| {
        db.execute(
            "UPDATE workflow_runs SET run_status=?1 WHERE id=?2",
            rusqlite::params![
                WorkflowRunStatus::Cancelled.database_value(),
                pending.id.as_ref()
            ],
        )?;
        Ok(())
    })
    .unwrap();
    run_repository.soft_delete_run(&pending.id, 33).unwrap();

    let first = stopped("first");
    let last = stopped("last");
    run_repository.create_run(first.clone()).unwrap();
    run_repository.create_run(last.clone()).unwrap();
    let assert_active = || {
        assert_eq!(
            workflow_repository
                .soft_delete_workflow(&workflow_id, 34)
                .unwrap(),
            ora_application::DeleteWorkflowResult::ActiveRuns,
        );
    };
    let session = create_run_workspace_session(&pool, &first.id);
    let root = pool.with_connection(|db| {
        db.query_row("SELECT id FROM workflow_execution_scopes WHERE run_id=?1 AND parent_loop_node_run_id IS NULL",
            [first.id.as_ref()], |row| row.get::<_, String>(0)).map_err(Into::into)
    }).unwrap();
    pool.with_connection(|db| {
        db.execute(
            "INSERT INTO workflow_node_runs(id,run_id,scope_id,node_id,node_type,status,created_at,updated_at)
             VALUES('archive-node',?1,?2,'agent','agent',?3,20,30)",
            rusqlite::params![first.id.as_ref(), &root, WorkflowNodeStatus::Pending.database_value()],
        )?;
        Ok(())
    }).unwrap();
    assert_active();
    pool.with_connection(|db| {
        db.execute(
            "UPDATE workflow_node_runs SET status=?1 WHERE id='archive-node'",
            [WorkflowNodeStatus::Running.database_value()],
        )?;
        Ok(())
    })
    .unwrap();
    assert_active();
    pool.with_connection(|db| {
        db.execute(
            "UPDATE workflow_node_runs SET status=?1,session_id=?2 WHERE id='archive-node'",
            rusqlite::params![
                WorkflowNodeStatus::Succeeded.database_value(),
                session.as_ref()
            ],
        )?;
        Ok(())
    })
    .unwrap();
    assert_active();
    // A soft-deleted historical node must not keep the parent's deletion gate closed.
    pool.with_connection(|db| {
        db.execute("UPDATE workflow_node_runs SET is_deleted=1 WHERE id='archive-node'", [])?;
        db.execute(
            "INSERT INTO workflow_debug_previews(id,run_id,snapshot_id,root_scope,node_type,read_nodes,read_facts,base_revision,patch,plan)
             VALUES('archive-preview',?1,?2,?3,'agent','[]','{}',0,'{}','{}')",
            rusqlite::params![first.id.as_ref(), frozen.as_ref(), &root],
        )?;
        db.execute(
            "INSERT INTO workflow_debug_operations(run_id,request_id,preview_id,state,prior_status)
             VALUES(?1,'archive-request','archive-preview','stopping',?2)",
            rusqlite::params![first.id.as_ref(), WorkflowRunStatus::Succeeded.database_value()],
        )?;
        Ok(())
    }).unwrap();
    assert_active();
    pool.with_connection(|db| {
        db.execute("UPDATE workflow_debug_operations SET state='stop_failed',failure='{}' WHERE request_id='archive-request'", [])?;
        Ok(())
    }).unwrap();
    assert_active();
    pool.with_connection(|db| {
        db.execute(
            "UPDATE workflow_debug_operations SET released=1 WHERE request_id='archive-request'",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        workflow_repository
            .soft_delete_workflow(&workflow_id, 34)
            .unwrap(),
        ora_application::DeleteWorkflowResult::Deleted,
    );
    assert!(
        workflow_repository
            .find_snapshot_any_workflow(&snapshot_id)
            .unwrap()
            .is_none()
    );
    assert!(
        workflow_repository
            .find_snapshot_any_workflow(&frozen)
            .unwrap()
            .is_some()
    );
    let summaries = run_repository
        .list_runs_by_project(&ProjectId::new("project-1"))
        .unwrap();
    assert_eq!(summaries.len(), 2);
    assert!(summaries.iter().all(|run| run.workflow_deleted));
    let engine = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let rejected_start = engine.start_run(
        &first.id,
        &NodeRunToStart {
            id: WorkflowNodeRunId::new("late-attempt"),
            scope_id: ora_domain::WorkflowScopeId::new(format!("root:{}", first.id)),
            node_id: "late".into(),
            node_type: "agent".into(),
            input: None,
            iteration: None,
        },
        35,
    );
    assert!(
        matches!(rejected_start, Err(error) if matches!(error.downcast_ref::<crate::DatabaseError>(), Some(crate::DatabaseError::WorkflowRunWorkflowDeleted)))
    );
    assert!(
        matches!(engine.resume_from_failure(&first.id, &["late".into()], 35), Err(error) if matches!(error.downcast_ref::<crate::DatabaseError>(), Some(crate::DatabaseError::WorkflowRunWorkflowDeleted)))
    );
    let debug = crate::workflow_debug::WorkflowDebugStore::new(pool.clone());
    assert!(matches!(
        debug.preview(
            &ora_contracts::PreviewWorkflowDebugRequest {
                run_id: first.id.to_string(),
                selection: ora_contracts::WorkflowDebugSelection::NodeRunId("archive-node".into()),
                base_revision: 0,
                patch: vec![],
            },
            |_| panic!("archived run must not reach planning")
        ),
        Err(crate::DatabaseError::WorkflowRunWorkflowDeleted)
    ));
    assert!(matches!(
        debug.claim(&ora_contracts::CommitWorkflowDebugRequest {
            run_id: first.id.to_string(),
            request_id: "new-claim".into(),
            preview_id: "archive-preview".into(),
        }),
        Err(crate::DatabaseError::WorkflowRunWorkflowDeleted)
    ));
    assert!(matches!(
        SqliteWorkflowRunEngineRepository::new(pool.clone()).restart_run(&first.id, 35),
        Err(error) if matches!(error.downcast_ref::<crate::DatabaseError>(), Some(crate::DatabaseError::WorkflowRunWorkflowDeleted))
    ));
    assert!(matches!(
        SqliteWorkflowRunEngineRepository::new(pool.clone()).update_run_input(&first.id, Some("modified".into()), Default::default(), 35),
        Err(error) if matches!(error.downcast_ref::<crate::DatabaseError>(), Some(crate::DatabaseError::WorkflowRunWorkflowDeleted))
    ));
    assert_eq!(
        run_repository.find_run(&first.id).unwrap(),
        Some(first.clone())
    );
    assert_eq!(
        run_repository.create_run(stopped("late")).unwrap(),
        WorkflowRunCreateOutcome::WorkflowNotVisible,
    );

    run_repository.soft_delete_run(&first.id, 36).unwrap();
    assert!(
        workflow_repository
            .find_snapshot_any_workflow(&frozen)
            .unwrap()
            .is_some()
    );
    if cascade {
        assert_eq!(
            crate::SqliteCascadeRepository::new(pool)
                .delete_project(&ProjectId::new("project-1"), 37)
                .unwrap(),
            crate::CascadeDeleteOutcome::Deleted,
        );
        assert!(run_repository.find_run(&last.id).unwrap().is_none());
    } else {
        run_repository.soft_delete_run(&last.id, 37).unwrap();
    }
    assert!(
        workflow_repository
            .find_snapshot_any_workflow(&frozen)
            .unwrap()
            .is_none()
    );
}

/// Verifies a restart resets variable values but keeps the catalog, re-seeding the task input.
#[test]
fn restart_resets_variable_values_and_keeps_the_catalog() {
    let (temp_dir, pool) = bootstrapped_pool();
    let workspace_path = existing_workspace_path(&temp_dir);
    let project_repository = SqliteProjectRepository::new(pool.clone());
    let workspace_repository = SqliteWorkspaceRepository::new(pool.clone());
    let workflow_repository = SqliteWorkflowRepository::new(pool.clone());
    let run_repository = SqliteWorkflowRunRepository::new(pool.clone());
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    project_repository
        .create_project(
            Project::new(
                ProjectId::new("project-1"),
                "Demo",
                AuditFields::new(10, 10, false),
            ),
            WorkspaceLocation::local_filesystem(workspace_path.to_string_lossy()),
        )
        .unwrap();
    let workspace = workspace_repository
        .find_main_workspace(&ProjectId::new("project-1"))
        .unwrap()
        .unwrap();
    let workflow_id = WorkflowId::new("workflow-1");
    let snapshot_id = WorkflowSnapshotId::new("snapshot-1");
    workflow_repository
        .create_workflow(
            Workflow::new(
                workflow_id.clone(),
                Namespace::local(),
                "Review",
                None,
                AuditFields::new(10, 10, false),
            )
            .unwrap(),
            WorkflowSnapshot::new(
                snapshot_id.clone(),
                workflow_id.clone(),
                "draft",
                "{}",
                10,
                Some(10),
                false,
            ),
        )
        .unwrap();

    let mut seeded = WorkflowVariablePool::default();
    seeded.declare("sys.task", "string", "system");
    seeded.declare("start.request", "string", "start");
    seeded.declare("start.count", "integer", "start");
    seeded.declare("review.text", "string", "review");
    seeded
        .set("sys.task", "system", serde_json::json!("旧任务"))
        .unwrap();
    seeded
        .set("start.request", "start", serde_json::json!("旧任务"))
        .unwrap();
    seeded
        .set("start.count", "start", serde_json::json!(2))
        .unwrap();
    seeded
        .set("review.text", "review", serde_json::json!("旧输出"))
        .unwrap();
    let mut run_payload = WorkflowRunPayload::with_variable_pool(
        WorkflowRunLocale::EnUs,
        Default::default(),
        Some("start".to_string()),
        seeded,
    );
    run_payload
        .condition_decisions
        .insert("condition-1".to_string(), "case-1".to_string());
    let payload = serde_json::to_string(&run_payload).unwrap();

    let run_id = WorkflowRunId::new("run-1");
    run_repository
        .create_run(WorkflowRun::new(
            run_id.clone(),
            workspace.id,
            workflow_id,
            snapshot_id,
            "Review run",
            WorkflowRunStatus::Succeeded,
            Some(r#"{"current_nodes":[]}"#.to_string()),
            Some("新任务".to_string()),
            Some("旧输出".to_string()),
            None,
            Some(payload),
            Some(20),
            Some(30),
            AuditFields::new(20, 30, false),
        ))
        .unwrap();

    assert_eq!(
        engine_repository.restart_run(&run_id, 40).unwrap(),
        RestartWorkflowRunResult::Restarted
    );

    let restarted = run_repository.find_run(&run_id).unwrap().unwrap();
    let parsed: WorkflowRunPayload =
        serde_json::from_str(restarted.payload.as_deref().unwrap()).unwrap();
    // Legacy instruction aliases are removed while real declarations remain available.
    assert!(!parsed.variable_pool.catalog.contains_key("sys.task"));
    assert!(!parsed.variable_pool.catalog.contains_key("start.request"));
    assert!(parsed.variable_pool.catalog.contains_key("start.count"));
    assert!(parsed.variable_pool.catalog.contains_key("review.text"));
    assert_eq!(
        parsed.variable_pool.values.get("start.count"),
        Some(&serde_json::json!(2))
    );
    assert!(!parsed.variable_pool.values.contains_key("review.text"));
    assert_eq!(
        parsed.condition_decisions,
        std::collections::BTreeMap::new()
    );
    // The mutation revision advanced so readers observe the reset.
    assert!(parsed.variable_pool.revision >= 1);
}

/// Resuming from failure clears only the listed writers' values and branch decisions.
#[test]
fn resume_from_failure_clears_listed_writers_and_keeps_other_values() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_repository = SqliteWorkflowRunRepository::new(pool.clone());
    let mut seeded = WorkflowVariablePool::default();
    seeded.declare("start.count", "integer", "start");
    seeded.declare("review.text", "string", "review");
    seeded
        .set("start.count", "start", serde_json::json!(2))
        .unwrap();
    seeded
        .set("review.text", "review", serde_json::json!("旧输出"))
        .unwrap();
    let mut run_payload = WorkflowRunPayload::with_variable_pool(
        WorkflowRunLocale::EnUs,
        Default::default(),
        Some("start".to_string()),
        seeded,
    );
    run_payload
        .condition_decisions
        .insert("condition-1".to_string(), "case-1".to_string());
    run_payload
        .condition_decisions
        .insert("other".to_string(), "kept".to_string());
    let revision_before = run_payload.variable_pool.revision;
    let run_id = seed_run(
        &temp_dir,
        &pool,
        WorkflowRunStatus::Failed,
        Some(serde_json::to_string(&run_payload).unwrap()),
        Some("review failed".to_string()),
        Some(20),
        Some(30),
    );
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-review"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "review".to_string(),
                node_type: "agent".to_string(),
                input: None,
                iteration: None,
            }],
            40,
        )
        .unwrap();
    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-review"),
            NodeFailure::new(NodeFailureKind::Session, "review failed"),
            ora_application::FailurePropagation::Run,
            50,
        )
        .unwrap();

    assert_eq!(
        engine_repository
            .resume_from_failure(
                &run_id,
                &["review".to_string(), "condition-1".to_string()],
                70
            )
            .unwrap(),
        ResumeWorkflowRunResult::Resumed
    );

    let resumed = run_repository.find_run(&run_id).unwrap().unwrap();
    assert_eq!(resumed.status, WorkflowRunStatus::Running);
    assert_eq!(resumed.error, None);
    assert_eq!(resumed.finished_at, None);
    assert_eq!(resumed.started_at, Some(20));
    let parsed: WorkflowRunPayload =
        serde_json::from_str(resumed.payload.as_deref().unwrap()).unwrap();
    assert_eq!(
        parsed.variable_pool.values.get("start.count"),
        Some(&serde_json::json!(2))
    );
    assert!(!parsed.variable_pool.values.contains_key("review.text"));
    assert!(parsed.variable_pool.catalog.contains_key("review.text"));
    assert_eq!(
        parsed.variable_pool.revision,
        revision_before.saturating_add(1)
    );
    assert_eq!(
        parsed.condition_decisions,
        std::collections::BTreeMap::from([("other".to_string(), "kept".to_string())])
    );
    let live = engine_repository.list_node_runs(&run_id).unwrap();
    assert!(live.iter().all(|node| node.node_id != "review"));
    let deleted: i64 = pool
        .with_connection(|connection| {
            Ok(connection.query_row(
                "SELECT is_deleted FROM workflow_node_runs WHERE id = ?1",
                rusqlite::params!["nr-review"],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(deleted, 1);
}

/// A Failed run still holding a Running node cannot be resumed.
#[test]
fn resume_from_failure_rejects_a_run_with_a_running_node() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);
    engine_repository
        .start_run(
            &run_id,
            &NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-start"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "start".to_string(),
                node_type: "start".to_string(),
                input: None,
                iteration: None,
            },
            40,
        )
        .unwrap();
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[
                NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-a"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "a".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: None,
                },
                NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-b"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "b".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: None,
                },
            ],
            50,
        )
        .unwrap();
    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-a"),
            NodeFailure::new(NodeFailureKind::Session, "a failed"),
            ora_application::FailurePropagation::Run,
            60,
        )
        .unwrap();

    assert_eq!(
        engine_repository
            .resume_from_failure(&run_id, &["a".to_string()], 70)
            .unwrap(),
        ResumeWorkflowRunResult::NotResumable
    );
}

/// A still-Running run cannot be resumed from failure.
#[test]
fn resume_from_failure_rejects_a_running_run() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);
    engine_repository
        .start_run(
            &run_id,
            &NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-start"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "start".to_string(),
                node_type: "start".to_string(),
                input: None,
                iteration: None,
            },
            40,
        )
        .unwrap();

    assert_eq!(
        engine_repository
            .resume_from_failure(&run_id, &["start".to_string()], 50)
            .unwrap(),
        ResumeWorkflowRunResult::NotResumable
    );
}

/// Switching snapshot and payload is allowed only for Failed/Cancelled runs.
#[test]
fn switch_run_snapshot_updates_snapshot_and_payload_only_for_terminal_runs() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_repository = SqliteWorkflowRunRepository::new(pool.clone());
    let original = r#"{"locale":"zh-CN","skillMaterialization":{"bindings":[]}}"#;
    let migrated =
        r#"{"locale":"zh-CN","skillMaterialization":{"bindings":[]},"startNodeId":"start"}"#;
    let failed_id = seed_run(
        &temp_dir,
        &pool,
        WorkflowRunStatus::Failed,
        Some(original.to_string()),
        Some("err".to_string()),
        Some(20),
        Some(30),
    );
    pool.with_connection_mut(|connection| {
        connection.execute(
            "INSERT INTO workflow_snapshots (id, workflow_id, version, graph, created_at, updated_at, is_deleted)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params!["snapshot-2", "workflow-1", "v2", "{}", 40, None::<i64>, 0],
        )?;
        Ok(())
    })
    .unwrap();
    assert!(
        engine_repository
            .switch_run_snapshot(
                &failed_id,
                &WorkflowSnapshotId::new("snapshot-2"),
                migrated,
                80,
            )
            .unwrap()
    );
    let failed = run_repository.find_run(&failed_id).unwrap().unwrap();
    assert_eq!(failed.snapshot_id, WorkflowSnapshotId::new("snapshot-2"));
    assert_eq!(failed.payload.as_deref(), Some(migrated));
    // No debug edit preceded this switch. Returning to the original snapshot must still
    // separate its old attempts from the run's new configuration lineage.
    assert!(
        engine_repository
            .switch_run_snapshot(
                &failed_id,
                &WorkflowSnapshotId::new("snapshot-1"),
                original,
                81
            )
            .unwrap()
    );
    pool.with_connection(|db| {
        let versions = db.prepare("SELECT revision,snapshot_id FROM workflow_debug_baselines WHERE run_id=?1 ORDER BY revision")?
            .query_map([failed_id.as_ref()],|r| Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?)))?.collect::<Result<Vec<_>,_>>()?;
        assert_eq!(versions, vec![(1,"snapshot-2".into()),(2,"snapshot-1".into())]);
        Ok(())
    }).unwrap();

    let (running_dir, running_pool) = bootstrapped_pool();
    let running_engine = SqliteWorkflowRunEngineRepository::new(running_pool.clone());
    let running_runs = SqliteWorkflowRunRepository::new(running_pool.clone());
    let running_id = seed_pending_run(&running_dir, &running_pool);
    running_engine
        .start_run(
            &running_id,
            &NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-start"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{running_id}")),
                node_id: "start".to_string(),
                node_type: "start".to_string(),
                input: None,
                iteration: None,
            },
            40,
        )
        .unwrap();
    let before = running_runs.find_run(&running_id).unwrap().unwrap();
    assert!(
        !running_engine
            .switch_run_snapshot(
                &running_id,
                &WorkflowSnapshotId::new("snapshot-2"),
                migrated,
                80,
            )
            .unwrap()
    );
    let after = running_runs.find_run(&running_id).unwrap().unwrap();
    assert_eq!(after.snapshot_id, before.snapshot_id);
    assert_eq!(after.payload, before.payload);
    assert_eq!(after.status, WorkflowRunStatus::Running);
}

/// The second failing node keeps the first run-level error and finished_at.
#[test]
fn second_fail_node_does_not_overwrite_run_level_error() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_repository = SqliteWorkflowRunRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);
    engine_repository
        .start_run(
            &run_id,
            &NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-start"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "start".to_string(),
                node_type: "start".to_string(),
                input: None,
                iteration: None,
            },
            40,
        )
        .unwrap();
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[
                NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-a"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "a".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: None,
                },
                NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-b"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "b".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: None,
                },
            ],
            50,
        )
        .unwrap();

    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-a"),
            NodeFailure::new(NodeFailureKind::Session, "error-a"),
            ora_application::FailurePropagation::Run,
            60,
        )
        .unwrap();
    let after_a = run_repository.find_run(&run_id).unwrap().unwrap();
    assert_eq!(after_a.status, WorkflowRunStatus::Failed);
    assert_eq!(after_a.error.as_deref(), Some("error-a"));
    assert_eq!(after_a.finished_at, Some(60));

    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-b"),
            NodeFailure::new(NodeFailureKind::Session, "error-b"),
            ora_application::FailurePropagation::Run,
            80,
        )
        .unwrap();
    let after_b = run_repository.find_run(&run_id).unwrap().unwrap();
    assert_eq!(after_b.status, WorkflowRunStatus::Failed);
    assert_eq!(after_b.error.as_deref(), Some("error-a"));
    assert_eq!(after_b.finished_at, Some(60));
    let nodes = engine_repository.list_node_runs(&run_id).unwrap();
    let node_b = nodes.iter().find(|node| node.node_id == "b").unwrap();
    assert_eq!(node_b.status, WorkflowNodeStatus::Failed);
    assert_eq!(node_b.error.as_deref(), Some("error-b"));
}

/// `fail_node` writes `payload.error_detail` on the first attempt and keeps other payload keys.
#[test]
fn fail_node_writes_error_detail_and_preserves_existing_payload_keys() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = seed_run(
        &temp_dir,
        &pool,
        WorkflowRunStatus::Failed,
        None,
        Some("review failed".to_string()),
        Some(20),
        Some(30),
    );
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-review"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "review".to_string(),
                node_type: "agent".to_string(),
                input: None,
                iteration: None,
            }],
            40,
        )
        .unwrap();
    pool.with_connection(|connection| {
        connection.execute(
            "UPDATE workflow_node_runs SET payload = ?2 WHERE id = ?1",
            rusqlite::params!["nr-review", r#"{"stop_reason":"end_turn"}"#],
        )?;
        Ok(())
    })
    .unwrap();
    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-review"),
            NodeFailure::new(NodeFailureKind::Session, "review failed"),
            ora_application::FailurePropagation::Run,
            50,
        )
        .unwrap();

    let nodes = engine_repository.list_node_runs(&run_id).unwrap();
    let node = nodes.iter().find(|node| node.node_id == "review").unwrap();
    let payload = node.payload.as_deref().unwrap();
    println!("payload={payload}");
    let parsed: serde_json::Value = serde_json::from_str(payload).unwrap();
    assert_eq!(parsed["stop_reason"], "end_turn");
    assert_eq!(parsed["error_detail"]["kind"], "session");
    assert_eq!(parsed["error_detail"]["attempt"], 1);
    assert_eq!(parsed["error_detail"]["resumable"], true);
    assert_eq!(parsed["error_detail"]["injects_previous_failure"], false);
    assert_eq!(parsed["error_detail"]["recorded_at"], 50);
    assert_eq!(parsed["error_detail"]["message"], "review failed");
}

/// The failure branch can only observe a handled row with its committed variables.
#[test]
fn handled_failure_keeps_run_active_and_commits_only_failure_outputs() {
    let (temp_dir, pool) = bootstrapped_pool();
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let mut payload = ora_application::WorkflowRunPayload::default();
    for (name, kind) in [
        ("script.output", "string"),
        ("script.errorType", "string"),
        ("script.errorMessage", "string"),
        ("script.stdout", "string"),
    ] {
        payload.variable_pool.declare(name, kind, "script");
    }
    payload
        .variable_pool
        .values
        .insert("script.output".into(), "old output".into());
    let run_id = seed_run(
        &temp_dir,
        &pool,
        WorkflowRunStatus::Running,
        Some(serde_json::to_string(&payload).unwrap()),
        None,
        Some(20),
        None,
    );
    let id = WorkflowNodeRunId::new("nr-script");
    repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: id.clone(),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "script".into(),
                node_type: "script".into(),
                input: None,
                iteration: None,
            }],
            30,
        )
        .unwrap();
    let mut failure = NodeFailure::new(NodeFailureKind::ScriptNonZeroExit, "failed")
        .with_output(Some(r#"{"stdout":"process stdout","exitCode":1}"#.into()));
    failure.script_system_outputs = Some(serde_json::Map::from_iter([(
        "stdout".into(),
        "process stdout".into(),
    )]));
    repository
        .fail_node(
            &id,
            failure,
            ora_application::FailurePropagation::FailureRoute,
            40,
        )
        .unwrap();
    let node = repository.find_node_run_by_id(&id).unwrap().unwrap();
    assert_eq!(node.status, WorkflowNodeStatus::FailedHandled);
    assert_eq!(
        node.output.as_deref(),
        Some(r#"{"stdout":"process stdout","exitCode":1}"#)
    );
    let (status, payload): (i64, String) = pool
        .with_connection(|connection| {
            Ok(connection.query_row(
                "SELECT run_status, payload FROM workflow_runs WHERE id = ?1",
                [run_id.as_ref()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        })
        .unwrap();
    assert_eq!(status, WorkflowRunStatus::Running.database_value());
    let payload: ora_application::WorkflowRunPayload = serde_json::from_str(&payload).unwrap();
    assert_eq!(
        payload.variable_pool.values,
        [
            ("script.errorType".into(), "script_non_zero_exit".into()),
            ("script.errorMessage".into(), "failed".into()),
            ("script.stdout".into(), "process stdout".into()),
        ]
        .into_iter()
        .collect()
    );
}

/// A second failure of the same node after resume increments `error_detail.attempt`.
#[test]
fn fail_node_increments_attempt_after_resume_from_failure() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = seed_run(
        &temp_dir,
        &pool,
        WorkflowRunStatus::Failed,
        None,
        Some("review failed".to_string()),
        Some(20),
        Some(30),
    );
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-review"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "review".to_string(),
                node_type: "agent".to_string(),
                input: None,
                iteration: None,
            }],
            40,
        )
        .unwrap();
    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-review"),
            NodeFailure::new(NodeFailureKind::Session, "review failed"),
            ora_application::FailurePropagation::Run,
            50,
        )
        .unwrap();
    assert_eq!(
        engine_repository
            .resume_from_failure(&run_id, &["review".to_string()], 60)
            .unwrap(),
        ResumeWorkflowRunResult::Resumed
    );
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-review-2"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "review".to_string(),
                node_type: "agent".to_string(),
                input: None,
                iteration: None,
            }],
            70,
        )
        .unwrap();
    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-review-2"),
            NodeFailure::new(NodeFailureKind::Session, "review failed again"),
            ora_application::FailurePropagation::Run,
            80,
        )
        .unwrap();

    let nodes = engine_repository.list_node_runs(&run_id).unwrap();
    let node = nodes.iter().find(|node| node.node_id == "review").unwrap();
    let parsed: serde_json::Value = serde_json::from_str(node.payload.as_deref().unwrap()).unwrap();
    assert_eq!(parsed["error_detail"]["attempt"], 2);
    assert_eq!(parsed["error_detail"]["kind"], "session");
}

/// Soft-deleted failures are queryable; live rows and successes are not.
#[test]
fn find_last_failed_attempt_returns_the_latest_soft_deleted_failure() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = seed_run(
        &temp_dir,
        &pool,
        WorkflowRunStatus::Failed,
        None,
        Some("review failed".to_string()),
        Some(20),
        Some(30),
    );
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-review"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "review".to_string(),
                node_type: "agent".to_string(),
                input: None,
                iteration: None,
            }],
            40,
        )
        .unwrap();
    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-review"),
            NodeFailure::new(NodeFailureKind::Session, "review failed"),
            ora_application::FailurePropagation::Run,
            50,
        )
        .unwrap();
    assert_eq!(
        engine_repository
            .resume_from_failure(&run_id, &["review".to_string()], 60)
            .unwrap(),
        ResumeWorkflowRunResult::Resumed
    );
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-review-2"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "review".to_string(),
                node_type: "agent".to_string(),
                input: None,
                iteration: None,
            }],
            70,
        )
        .unwrap();
    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-review-2"),
            NodeFailure::new(NodeFailureKind::Session, "review failed again"),
            ora_application::FailurePropagation::Run,
            80,
        )
        .unwrap();
    assert_eq!(
        engine_repository
            .resume_from_failure(&run_id, &["review".to_string()], 90)
            .unwrap(),
        ResumeWorkflowRunResult::Resumed
    );

    let latest = engine_repository
        .find_last_failed_attempt(
            &run_id,
            "review",
            /*iteration*/ None,
            &ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
        )
        .unwrap()
        .expect("soft-deleted failure");
    let parsed: serde_json::Value =
        serde_json::from_str(latest.payload.as_deref().unwrap()).unwrap();
    assert_eq!(parsed["error_detail"]["attempt"], 2);
    assert_eq!(latest.audit_fields.is_deleted, true);

    engine_repository
        .start_ready_nodes(
            &run_id,
            &[
                NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-ok"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "ok".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: None,
                },
                NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-live"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "live".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: None,
                },
            ],
            100,
        )
        .unwrap();
    engine_repository
        .complete_node(
            &WorkflowNodeRunId::new("nr-ok"),
            Some("done".to_string()),
            None,
            Some("end_turn".to_string()),
            Vec::new(),
            /*payload_patch*/ None,
            110,
        )
        .unwrap();
    assert_eq!(
        engine_repository
            .find_last_failed_attempt(
                &run_id,
                "ok",
                /*iteration*/ None,
                &ora_domain::WorkflowScopeId::new(format!("root:{run_id}"))
            )
            .unwrap(),
        None
    );

    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-live"),
            NodeFailure::new(NodeFailureKind::Session, "still live"),
            ora_application::FailurePropagation::Run,
            120,
        )
        .unwrap();
    assert_eq!(
        engine_repository
            .find_last_failed_attempt(
                &run_id,
                "live",
                /*iteration*/ None,
                &ora_domain::WorkflowScopeId::new(format!("root:{run_id}"))
            )
            .unwrap(),
        None
    );
}

/// Attempt numbers are scoped by `(run_id, node_id, iteration)`, so two rounds of the same
/// member node count independently.
#[test]
fn deleted_attempt_count_is_scoped_by_node_id_and_iteration() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = seed_run(
        &temp_dir,
        &pool,
        WorkflowRunStatus::Failed,
        None,
        Some("round failed".to_string()),
        Some(20),
        Some(30),
    );
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[
                NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-fix-0"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "fix".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: Some(0),
                },
                NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-fix-1"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "fix".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: Some(1),
                },
            ],
            40,
        )
        .unwrap();
    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-fix-0"),
            NodeFailure::new(NodeFailureKind::Session, "round 0 failed"),
            ora_application::FailurePropagation::Composite,
            50,
        )
        .unwrap();
    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-fix-1"),
            NodeFailure::new(NodeFailureKind::Session, "round 1 failed"),
            ora_application::FailurePropagation::Composite,
            60,
        )
        .unwrap();

    let attempt = |node_run_id: &str| {
        let payload = engine_repository
            .list_node_runs(&run_id)
            .unwrap()
            .into_iter()
            .find(|row| row.id.as_ref() == node_run_id)
            .and_then(|row| row.payload)
            .expect("payload");
        serde_json::from_str::<serde_json::Value>(&payload).unwrap()["error_detail"]["attempt"]
            .clone()
    };
    assert_eq!(attempt("nr-fix-0"), serde_json::json!(1));
    assert_eq!(attempt("nr-fix-1"), serde_json::json!(1));

    // Soft-delete both rounds so the next live rows see them as prior attempts.
    engine_repository
        .resume_from_failure(&run_id, &["fix".to_string()], 70)
        .unwrap();
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[
                NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-fix-0b"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "fix".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: Some(0),
                },
                NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-fix-1b"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "fix".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: Some(1),
                },
            ],
            80,
        )
        .unwrap();
    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-fix-0b"),
            NodeFailure::new(NodeFailureKind::Session, "round 0 failed again"),
            ora_application::FailurePropagation::Composite,
            90,
        )
        .unwrap();
    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-fix-1b"),
            NodeFailure::new(NodeFailureKind::Session, "round 1 failed again"),
            ora_application::FailurePropagation::Run,
            100,
        )
        .unwrap();

    let live = engine_repository.list_node_runs(&run_id).unwrap();
    let attempt_of = |id: &str| {
        let payload = live
            .iter()
            .find(|row| row.id.as_ref() == id)
            .and_then(|row| row.payload.as_deref())
            .expect("payload");
        serde_json::from_str::<serde_json::Value>(payload).unwrap()["error_detail"]["attempt"]
            .clone()
    };
    assert_eq!(attempt_of("nr-fix-0b"), serde_json::json!(2));
    assert_eq!(attempt_of("nr-fix-1b"), serde_json::json!(2));

    engine_repository
        .resume_from_failure(&run_id, &["fix".to_string()], 110)
        .unwrap();
    let round0 = engine_repository
        .find_last_failed_attempt(
            &run_id,
            "fix",
            Some(0),
            &ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
        )
        .unwrap()
        .expect("round 0");
    let round1 = engine_repository
        .find_last_failed_attempt(
            &run_id,
            "fix",
            Some(1),
            &ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
        )
        .unwrap()
        .expect("round 1");
    let parsed0: serde_json::Value =
        serde_json::from_str(round0.payload.as_deref().unwrap()).unwrap();
    let parsed1: serde_json::Value =
        serde_json::from_str(round1.payload.as_deref().unwrap()).unwrap();
    assert_eq!(parsed0["error_detail"]["attempt"], 2);
    assert_eq!(parsed1["error_detail"]["attempt"], 2);
    assert_eq!(round0.iteration, Some(0));
    assert_eq!(round1.iteration, Some(1));
    assert_eq!(
        engine_repository
            .find_last_failed_attempt(
                &run_id,
                "fix",
                /*iteration*/ None,
                &ora_domain::WorkflowScopeId::new(format!("root:{run_id}"))
            )
            .unwrap(),
        None
    );
    // The synthetic unbound rows above establish the legacy attempt-number behavior. Once a
    // foreach owner exists, those old member rows cannot demonstrate the owner generation and
    // must not be used as a previous failure for a fresh execution.
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-foreach"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "foreach".to_string(),
                node_type: "iteration".to_string(),
                input: None,
                iteration: None,
            }],
            120,
        )
        .unwrap();
    assert_eq!(
        engine_repository
            .find_last_failed_attempt(
                &run_id,
                "fix",
                Some(0),
                &ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
            )
            .unwrap(),
        None
    );
}

/// `record_node_checkpoint` merges `checkpoint` into an existing payload and leaves other keys.
#[test]
fn record_node_checkpoint_merges_into_existing_payload() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-review"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "review".to_string(),
                node_type: "agent".to_string(),
                input: None,
                iteration: None,
            }],
            40,
        )
        .unwrap();
    pool.with_connection(|connection| {
        connection.execute(
            "UPDATE workflow_node_runs SET payload = ?2 WHERE id = ?1",
            rusqlite::params!["nr-review", r#"{"stop_reason":"end_turn"}"#],
        )?;
        Ok(())
    })
    .unwrap();
    engine_repository
        .record_node_checkpoint(
            &WorkflowNodeRunId::new("nr-review"),
            "snapshot-1",
            Some("abc123"),
            None,
            50,
        )
        .unwrap();

    let nodes = engine_repository.list_node_runs(&run_id).unwrap();
    let node = nodes.iter().find(|node| node.node_id == "review").unwrap();
    let parsed: serde_json::Value = serde_json::from_str(node.payload.as_deref().unwrap()).unwrap();
    assert_eq!(parsed["stop_reason"], "end_turn");
    assert_eq!(parsed["checkpoint"], "abc123");
    assert_eq!(parsed["snapshot_id"], "snapshot-1");
    assert!(parsed.get("checkpoint_error").is_none());
}

/// `record_node_injected_failure` merges the rendered prompt block and keeps existing keys.
#[test]
fn record_node_injected_failure_merges_into_existing_payload() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-review"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "review".to_string(),
                node_type: "agent".to_string(),
                input: None,
                iteration: None,
            }],
            40,
        )
        .unwrap();
    pool.with_connection(|connection| {
        connection.execute(
            "UPDATE workflow_node_runs SET payload = ?2 WHERE id = ?1",
            rusqlite::params![
                "nr-review",
                r#"{"checkpoint":"abc123","snapshot_id":"snapshot-1"}"#
            ],
        )?;
        Ok(())
    })
    .unwrap();
    engine_repository
        .record_node_injected_failure(
            &WorkflowNodeRunId::new("nr-review"),
            "## 上一次尝试（第 1 次）失败信息\n...",
        )
        .unwrap();

    let nodes = engine_repository.list_node_runs(&run_id).unwrap();
    let node = nodes.iter().find(|node| node.node_id == "review").unwrap();
    let parsed: serde_json::Value = serde_json::from_str(node.payload.as_deref().unwrap()).unwrap();
    assert_eq!(
        parsed,
        serde_json::json!({
            "checkpoint": "abc123",
            "snapshot_id": "snapshot-1",
            "injected_failure_context": "## 上一次尝试（第 1 次）失败信息\n...",
        })
    );
}

/// `record_node_ai_diagnosis` merges `ai_diagnosis` into an existing payload and overwrites only that key.
#[test]
fn record_node_ai_diagnosis_merges_into_existing_payload() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-review"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "review".to_string(),
                node_type: "agent".to_string(),
                input: None,
                iteration: None,
            }],
            40,
        )
        .unwrap();
    pool.with_connection(|connection| {
        connection.execute(
            "UPDATE workflow_node_runs SET payload = ?2 WHERE id = ?1",
            rusqlite::params![
                "nr-review",
                r#"{"error_detail":{"kind":"session","message":"boom"}}"#
            ],
        )?;
        Ok(())
    })
    .unwrap();
    engine_repository
        .record_node_ai_diagnosis(
            &WorkflowNodeRunId::new("nr-review"),
            r#"{"text":"first","agent_cli":"open_code","model":"m","generated_at":1}"#,
            50,
        )
        .unwrap();
    let nodes = engine_repository.list_node_runs(&run_id).unwrap();
    let node = nodes.iter().find(|node| node.node_id == "review").unwrap();
    let parsed: serde_json::Value = serde_json::from_str(node.payload.as_deref().unwrap()).unwrap();
    assert_eq!(parsed["error_detail"]["kind"], "session");
    assert_eq!(parsed["ai_diagnosis"]["text"], "first");
    engine_repository
        .record_node_ai_diagnosis(
            &WorkflowNodeRunId::new("nr-review"),
            r#"{"text":"second","agent_cli":"open_code","model":"m","generated_at":2}"#,
            60,
        )
        .unwrap();
    let nodes = engine_repository.list_node_runs(&run_id).unwrap();
    let node = nodes.iter().find(|node| node.node_id == "review").unwrap();
    let parsed: serde_json::Value = serde_json::from_str(node.payload.as_deref().unwrap()).unwrap();
    assert_eq!(parsed["error_detail"]["kind"], "session");
    assert_eq!(
        parsed["ai_diagnosis"],
        serde_json::json!({
            "text": "second",
            "agent_cli": "open_code",
            "model": "m",
            "generated_at": 2,
        })
    );
}

/// A failed snapshot writes `checkpoint: null` and `checkpoint_error` without dropping other keys.
#[test]
fn record_node_checkpoint_writes_null_and_error_when_snapshot_fails() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-review"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "review".to_string(),
                node_type: "agent".to_string(),
                input: None,
                iteration: None,
            }],
            40,
        )
        .unwrap();
    pool.with_connection(|connection| {
        connection.execute(
            "UPDATE workflow_node_runs SET payload = ?2 WHERE id = ?1",
            rusqlite::params!["nr-review", r#"{"stop_reason":"end_turn"}"#],
        )?;
        Ok(())
    })
    .unwrap();
    engine_repository
        .record_node_checkpoint(
            &WorkflowNodeRunId::new("nr-review"),
            "snapshot-1",
            None,
            Some("not a git repository"),
            50,
        )
        .unwrap();

    let nodes = engine_repository.list_node_runs(&run_id).unwrap();
    let node = nodes.iter().find(|node| node.node_id == "review").unwrap();
    let parsed: serde_json::Value = serde_json::from_str(node.payload.as_deref().unwrap()).unwrap();
    assert_eq!(parsed["stop_reason"], "end_turn");
    assert_eq!(parsed["checkpoint"], serde_json::Value::Null);
    assert_eq!(parsed["checkpoint_error"], "not a git repository");
}

/// `fail_node` writes `payload.file_changes` in the same shape as a succeeded node.
#[test]
fn fail_node_writes_file_changes_in_the_same_shape_as_complete_node() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[
                NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-ok"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "ok".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: None,
                },
                NodeRunToStart {
                    id: WorkflowNodeRunId::new("nr-fail"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "fail".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: None,
                },
            ],
            40,
        )
        .unwrap();
    engine_repository
        .record_node_checkpoint(
            &WorkflowNodeRunId::new("nr-fail"),
            "snapshot-1",
            Some("def456"),
            None,
            45,
        )
        .unwrap();
    let file_changes = vec![
        FileChange {
            path: "src/a.ts".to_string(),
            additions: 3,
            deletions: 1,
        },
        FileChange {
            path: "src/b.ts".to_string(),
            additions: 0,
            deletions: 2,
        },
    ];
    engine_repository
        .complete_node(
            &WorkflowNodeRunId::new("nr-ok"),
            Some("done".to_string()),
            None,
            Some("end_turn".to_string()),
            file_changes.clone(),
            /*payload_patch*/ None,
            50,
        )
        .unwrap();
    engine_repository
        .fail_node(
            &WorkflowNodeRunId::new("nr-fail"),
            NodeFailure::new(NodeFailureKind::Session, "review failed")
                .with_file_changes(file_changes),
            ora_application::FailurePropagation::Run,
            60,
        )
        .unwrap();

    let nodes = engine_repository.list_node_runs(&run_id).unwrap();
    let succeeded = nodes.iter().find(|node| node.node_id == "ok").unwrap();
    let failed = nodes.iter().find(|node| node.node_id == "fail").unwrap();
    let succeeded_payload: serde_json::Value =
        serde_json::from_str(succeeded.payload.as_deref().unwrap()).unwrap();
    let failed_payload: serde_json::Value =
        serde_json::from_str(failed.payload.as_deref().unwrap()).unwrap();
    println!("payload={}", failed.payload.as_deref().unwrap());
    assert_eq!(
        failed_payload["file_changes"],
        succeeded_payload["file_changes"]
    );
    assert_eq!(
        failed_payload["file_changes"],
        serde_json::json!([
            {"path": "src/a.ts", "additions": 3, "deletions": 1},
            {"path": "src/b.ts", "additions": 0, "deletions": 2},
        ])
    );
    assert_eq!(failed_payload["checkpoint"], "def456");
}

/// `complete_node` keeps checkpoint keys when merging stop_reason and file_changes.
#[test]
fn complete_node_merges_stop_reason_into_existing_checkpoint_payload() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-review"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "review".to_string(),
                node_type: "agent".to_string(),
                input: None,
                iteration: None,
            }],
            40,
        )
        .unwrap();
    engine_repository
        .record_node_checkpoint(
            &WorkflowNodeRunId::new("nr-review"),
            "snapshot-1",
            Some("abc123"),
            None,
            50,
        )
        .unwrap();
    engine_repository
        .complete_node(
            &WorkflowNodeRunId::new("nr-review"),
            Some("done".to_string()),
            None,
            Some("end_turn".to_string()),
            vec![FileChange {
                path: "src/a.ts".to_string(),
                additions: 1,
                deletions: 0,
            }],
            /*payload_patch*/ None,
            60,
        )
        .unwrap();

    let nodes = engine_repository.list_node_runs(&run_id).unwrap();
    let node = nodes.iter().find(|node| node.node_id == "review").unwrap();
    let parsed: serde_json::Value = serde_json::from_str(node.payload.as_deref().unwrap()).unwrap();
    assert_eq!(
        parsed,
        serde_json::json!({
            "checkpoint": "abc123",
            "snapshot_id": "snapshot-1",
            "stop_reason": "end_turn",
            "file_changes": [{"path": "src/a.ts", "additions": 1, "deletions": 0}],
        })
    );
}

/// Crash recovery writes `interrupted_by_restart` error detail on orphaned in-flight nodes.
#[test]
fn fail_orphaned_node_runs_writes_interrupted_by_restart_error_detail() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_repository = SqliteWorkflowRunRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);
    engine_repository
        .start_run(
            &run_id,
            &NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-start"),
                scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                node_id: "start".to_string(),
                node_type: "start".to_string(),
                input: None,
                iteration: None,
            },
            40,
        )
        .unwrap();
    engine_repository
        .fail_orphaned_node_runs(&[run_id.clone()], 80)
        .unwrap();

    let run = run_repository.find_run(&run_id).unwrap().unwrap();
    assert_eq!(run.status, WorkflowRunStatus::Failed);
    assert_eq!(
        run.error.as_deref(),
        Some(r#"{"reason":"interrupted_by_restart"}"#)
    );
    let nodes = engine_repository.list_node_runs(&run_id).unwrap();
    let node = nodes.iter().find(|node| node.node_id == "start").unwrap();
    assert_eq!(node.status, WorkflowNodeStatus::Failed);
    assert_eq!(
        node.error.as_deref(),
        Some(r#"{"reason":"interrupted_by_restart"}"#)
    );
    let parsed: serde_json::Value = serde_json::from_str(node.payload.as_deref().unwrap()).unwrap();
    assert_eq!(parsed["error_detail"]["kind"], "interrupted_by_restart");
    assert_eq!(parsed["error_detail"]["resumable"], true);
    assert_eq!(parsed["error_detail"]["injects_previous_failure"], false);
    assert_eq!(parsed["error_detail"]["attempt"], 1);
    assert_eq!(parsed["error_detail"]["recorded_at"], 80);
}

/// Verifies deleting a run preserves the workspace and its independent session aggregate.
#[test]
fn deleting_workflow_run_does_not_delete_workspace_or_session() {
    let (temp_dir, pool) = bootstrapped_pool();
    let workspace_path = existing_workspace_path(&temp_dir);
    let project_repository = SqliteProjectRepository::new(pool.clone());
    let workspace_repository = SqliteWorkspaceRepository::new(pool.clone());
    let session_repository = SqliteSessionRepository::new(pool.clone());
    let workflow_repository = SqliteWorkflowRepository::new(pool.clone());
    let run_repository = SqliteWorkflowRunRepository::new(pool);
    project_repository
        .create_project(
            Project::new(
                ProjectId::new("project-1"),
                "Demo",
                AuditFields::new(10, 10, false),
            ),
            WorkspaceLocation::local_filesystem(workspace_path.to_string_lossy()),
        )
        .unwrap();
    let workspace = workspace_repository
        .find_main_workspace(&ProjectId::new("project-1"))
        .unwrap()
        .unwrap();
    let session = Session::new(
        SessionId::new("session-1"),
        workspace.id.clone(),
        AgentRef::parse("ora-space.opencode").unwrap(),
        "provider-session-1",
        SessionStatus::Stopped,
        ora_domain::SessionMcpSelection::Automatic,
        ora_domain::AuditFields::new(20, 20, false),
    );
    session_repository.create_session(session.clone()).unwrap();
    let workflow_id = WorkflowId::new("workflow-1");
    let snapshot_id = WorkflowSnapshotId::new("snapshot-1");
    workflow_repository
        .create_workflow(
            Workflow::new(
                workflow_id.clone(),
                Namespace::local(),
                "Review",
                None,
                ora_domain::AuditFields::new(10, 10, false),
            )
            .unwrap(),
            WorkflowSnapshot::new(
                snapshot_id.clone(),
                workflow_id.clone(),
                "draft",
                "{}",
                10,
                Some(10),
                false,
            ),
        )
        .unwrap();
    run_repository
        .create_run(WorkflowRun::new(
            WorkflowRunId::new("run-1"),
            workspace.id.clone(),
            workflow_id,
            snapshot_id,
            "Review run",
            WorkflowRunStatus::Succeeded,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(30),
            ora_domain::AuditFields::new(20, 30, false),
        ))
        .unwrap();

    assert_eq!(
        run_repository
            .soft_delete_run(&WorkflowRunId::new("run-1"), 40)
            .unwrap(),
        ora_application::DeleteWorkflowRunResult::Deleted,
    );
    assert_eq!(
        workspace_repository.find_workspace(&workspace.id).unwrap(),
        Some(workspace),
    );
    assert_eq!(
        session_repository.find_session(&session.id).unwrap(),
        Some(session)
    );
}

/// Verifies a created-but-never-started Pending run can be discarded.
#[test]
fn not_started_pending_run_can_be_deleted() {
    let (temp_dir, pool) = bootstrapped_pool();
    let run_repository = SqliteWorkflowRunRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);

    assert_eq!(
        run_repository.soft_delete_run(&run_id, 40).unwrap(),
        ora_application::DeleteWorkflowRunResult::Deleted,
    );
    assert_eq!(run_repository.find_run(&run_id).unwrap(), None);
}

/// Verifies an executing run stays protected until it reaches a terminal status.
#[test]
fn running_run_cannot_be_deleted() {
    let (temp_dir, pool) = bootstrapped_pool();
    let run_repository = SqliteWorkflowRunRepository::new(pool.clone());
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);

    assert_eq!(
        engine_repository
            .start_run(
                &run_id,
                &NodeRunToStart {
                    id: WorkflowNodeRunId::new("node-run-1"),
                    scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run_id}")),
                    node_id: "agent-1".to_string(),
                    node_type: "agent".to_string(),
                    input: None,
                    iteration: None,
                },
                40,
            )
            .unwrap(),
        StartWorkflowRunResult::Started
    );
    assert_eq!(
        run_repository.soft_delete_run(&run_id, 50).unwrap(),
        ora_application::DeleteWorkflowRunResult::ActiveRun,
    );
}

/// Verifies the library lists newest workflows first so a just-created row is on top.
#[test]
fn list_workflows_returns_newest_first() {
    let (_temp_dir, pool) = bootstrapped_pool();
    let workflow_repository = SqliteWorkflowRepository::new(pool);
    for (id, created_at) in [("workflow-old", 10i64), ("workflow-new", 20i64)] {
        workflow_repository
            .create_workflow(
                Workflow::new(
                    WorkflowId::new(id),
                    Namespace::local(),
                    id,
                    None,
                    AuditFields::new(created_at, created_at, false),
                )
                .unwrap(),
                WorkflowSnapshot::new(
                    WorkflowSnapshotId::new(format!("snap-{id}")),
                    WorkflowId::new(id),
                    "draft",
                    "{}",
                    created_at,
                    Some(created_at),
                    false,
                ),
            )
            .unwrap();
    }
    let listed = workflow_repository.list_workflows().unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec!["workflow-new", "workflow-old"],
    );
}

/// Verifies `list_workflows` derives `source_plugin_id` solely from `'imported'` source records,
/// keeps it across renames, omits soft-deleted workflows, and returns `None` for manual or
/// conflict-skipped rows.
#[test]
fn list_workflows_derives_source_plugin_id_from_imported_records() {
    let (_temp_dir, pool) = bootstrapped_pool();
    let workflow_repository = SqliteWorkflowRepository::new(pool.clone());
    let source_repository = SqliteWorkflowDocumentSourceRepository::new(pool);

    workflow_repository
        .create_workflow(
            Workflow::new(
                WorkflowId::new("manual-wf"),
                Namespace::local(),
                "Manual",
                None,
                AuditFields::new(10, 10, false),
            )
            .unwrap(),
            WorkflowSnapshot::new(
                WorkflowSnapshotId::new("snap-manual"),
                WorkflowId::new("manual-wf"),
                "draft",
                "{}",
                10,
                Some(10),
                false,
            ),
        )
        .unwrap();
    // Conflict-skipped records store `workflow_id = NULL` and must never attribute the existing
    // user workflow to the marketplace package.
    assert_eq!(
        source_repository
            .record_conflict_skip(
                &WorkflowDocumentSource {
                    namespace: "official".to_string(),
                    identifier: "ora.conflict-pack".to_string(),
                    document_path: "assets/workflows/manual.json".to_string(),
                },
                &SourcePrecondition::Unrecorded,
                15,
            )
            .unwrap(),
        ConflictSkipCommit::Recorded
    );

    for (wf_id, name, created_at, path) in [
        (
            "imported-keep",
            "Imported Keep",
            20i64,
            "assets/workflows/keep.json",
        ),
        (
            "imported-delete",
            "Imported Delete",
            30i64,
            "assets/workflows/delete.json",
        ),
    ] {
        let wf_id_obj = WorkflowId::new(wf_id);
        let pub_id = WorkflowSnapshotId::new(format!("pub-{wf_id}"));
        source_repository
            .commit_import(
                NewImportedWorkflow {
                    source: WorkflowDocumentSource {
                        namespace: "official".to_string(),
                        identifier: "ora.cdase-workflow".to_string(),
                        document_path: path.to_string(),
                    },
                    workflow: Workflow::new(
                        wf_id_obj.clone(),
                        Namespace::local(),
                        name,
                        Some(pub_id.clone()),
                        AuditFields::new(created_at, created_at, false),
                    )
                    .unwrap(),
                    draft: WorkflowSnapshot::new(
                        WorkflowSnapshotId::new(format!("draft-{wf_id}")),
                        wf_id_obj.clone(),
                        "draft",
                        "{}",
                        created_at,
                        Some(created_at),
                        false,
                    ),
                    published: WorkflowSnapshot::new(
                        pub_id,
                        wf_id_obj,
                        "1.0.0",
                        "{}",
                        created_at,
                        Some(created_at),
                        false,
                    ),
                },
                &SourcePrecondition::Unrecorded,
            )
            .unwrap();
    }

    // Renaming the copy keeps its source association; deleting it removes it from the library.
    workflow_repository
        .update_workflow(
            &WorkflowId::new("imported-keep"),
            "Renamed Copy".to_string(),
            40,
        )
        .unwrap();
    workflow_repository
        .soft_delete_workflow(&WorkflowId::new("imported-delete"), 50)
        .unwrap();

    let listed = workflow_repository.list_workflows().unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|item| (
                item.id.as_str(),
                item.name.as_str(),
                item.source_plugin_id.as_deref()
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                "imported-keep",
                "Renamed Copy",
                Some("official/ora.cdase-workflow")
            ),
            ("manual-wf", "Manual", None),
        ],
    );
}

/// Opens a file-backed repository so pooled adapters exercise the production connection path.
fn bootstrapped_pool() -> (TempDir, RepositoryPool) {
    let temp_dir = TempDir::new().expect("create temporary database directory");
    let database_path = temp_dir.path().join("repositories.sqlite3");
    let pool = with_trace_logging(|| {
        DatabaseBootstrapper::new(FixedTimestampSource)
            .bootstrap_repository_pool(
                &DatabaseLocation::path(database_path),
                &default_migration_catalog().expect("build migration catalog"),
            )
            .expect("bootstrap repository pool")
    });
    (temp_dir, pool)
}

/// Seeds a run with an explicit status and payload for engine-repository fixtures.
fn seed_run(
    temp_dir: &TempDir,
    pool: &RepositoryPool,
    status: WorkflowRunStatus,
    payload: Option<String>,
    error: Option<String>,
    started_at: Option<i64>,
    finished_at: Option<i64>,
) -> WorkflowRunId {
    let workspace_path = existing_workspace_path(temp_dir);
    let project_repository = SqliteProjectRepository::new(pool.clone());
    let workspace_repository = SqliteWorkspaceRepository::new(pool.clone());
    let workflow_repository = SqliteWorkflowRepository::new(pool.clone());
    let run_repository = SqliteWorkflowRunRepository::new(pool.clone());
    project_repository
        .create_project(
            Project::new(
                ProjectId::new("project-1"),
                "Demo",
                AuditFields::new(10, 10, false),
            ),
            WorkspaceLocation::local_filesystem(workspace_path.to_string_lossy()),
        )
        .unwrap();
    let workspace = workspace_repository
        .find_main_workspace(&ProjectId::new("project-1"))
        .unwrap()
        .unwrap();
    let workflow_id = WorkflowId::new("workflow-1");
    let snapshot_id = WorkflowSnapshotId::new("snapshot-1");
    workflow_repository
        .create_workflow(
            Workflow::new(
                workflow_id.clone(),
                Namespace::local(),
                "Review",
                None,
                AuditFields::new(10, 10, false),
            )
            .unwrap(),
            WorkflowSnapshot::new(
                snapshot_id.clone(),
                workflow_id.clone(),
                "draft",
                "{}",
                10,
                Some(10),
                false,
            ),
        )
        .unwrap();
    let run_id = WorkflowRunId::new("run-1");
    run_repository
        .create_run(WorkflowRun::new(
            run_id.clone(),
            workspace.id,
            workflow_id,
            snapshot_id,
            "Review run",
            status,
            Some(r#"{"current_nodes":[]}"#.to_string()),
            Some("新任务".to_string()),
            None,
            error,
            payload,
            started_at,
            finished_at,
            AuditFields::new(20, 30, false),
        ))
        .unwrap();
    run_id
}

/// Creates a workspace session owned by the given run's workspace so bind can succeed.
fn create_run_workspace_session(pool: &RepositoryPool, run_id: &WorkflowRunId) -> SessionId {
    let run = SqliteWorkflowRunRepository::new(pool.clone())
        .find_run(run_id)
        .unwrap()
        .unwrap();
    let session_id = SessionId::new("session-bind");
    SqliteSessionRepository::new(pool.clone())
        .create_session(Session::new(
            session_id.clone(),
            run.workspace_id,
            AgentRef::parse("ora-space.opencode").unwrap(),
            "provider-bind",
            SessionStatus::Running,
            ora_domain::SessionMcpSelection::Automatic,
            AuditFields::new(20, 20, false),
        ))
        .unwrap();
    session_id
}

/// Seeds a created-but-never-started Pending run for deletion-policy fixtures.
fn seed_pending_run(temp_dir: &TempDir, pool: &RepositoryPool) -> WorkflowRunId {
    let workspace_path = existing_workspace_path(temp_dir);
    let project_repository = SqliteProjectRepository::new(pool.clone());
    let workspace_repository = SqliteWorkspaceRepository::new(pool.clone());
    let workflow_repository = SqliteWorkflowRepository::new(pool.clone());
    let run_repository = SqliteWorkflowRunRepository::new(pool.clone());
    project_repository
        .create_project(
            Project::new(
                ProjectId::new("project-1"),
                "Demo",
                AuditFields::new(10, 10, false),
            ),
            WorkspaceLocation::local_filesystem(workspace_path.to_string_lossy()),
        )
        .unwrap();
    let workspace = workspace_repository
        .find_main_workspace(&ProjectId::new("project-1"))
        .unwrap()
        .unwrap();
    let workflow_id = WorkflowId::new("workflow-1");
    let snapshot_id = WorkflowSnapshotId::new("snapshot-1");
    workflow_repository
        .create_workflow(
            Workflow::new(
                workflow_id.clone(),
                Namespace::local(),
                "Review",
                None,
                ora_domain::AuditFields::new(10, 10, false),
            )
            .unwrap(),
            WorkflowSnapshot::new(
                snapshot_id.clone(),
                workflow_id.clone(),
                "draft",
                "{}",
                10,
                Some(10),
                false,
            ),
        )
        .unwrap();
    let run_id = WorkflowRunId::new("run-1");
    run_repository
        .create_run(WorkflowRun::new(
            run_id.clone(),
            workspace.id,
            workflow_id,
            snapshot_id,
            "Review run",
            WorkflowRunStatus::Pending,
            Some(r#"{"current_nodes":[]}"#.to_string()),
            None,
            None,
            None,
            None,
            None,
            None,
            ora_domain::AuditFields::new(20, 20, false),
        ))
        .unwrap();
    run_id
}

/// Creates the existing local directory required for an admitted main Workspace fixture.
fn existing_workspace_path(temp_dir: &TempDir) -> std::path::PathBuf {
    let path = temp_dir.path().join("repository");
    std::fs::create_dir_all(&path).expect("create workspace directory");
    path
}

/// System-observed facts see every scope of the run plus the Agent and Script attempts of other
/// runs sharing its workspace, and never another workspace's runs.
#[test]
fn shared_worktree_attempts_span_the_workspace_and_exclude_other_workspaces() {
    let (temp_dir, pool) = bootstrapped_pool();
    let engine_repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let run_repository = SqliteWorkflowRunRepository::new(pool.clone());
    let workspace_repository = SqliteWorkspaceRepository::new(pool.clone());
    let run_id = seed_pending_run(&temp_dir, &pool);
    let workspace = workspace_repository
        .find_main_workspace(&ProjectId::new("project-1"))
        .unwrap()
        .unwrap();

    let start_node = |run: &WorkflowRunId, id: &str| NodeRunToStart {
        id: WorkflowNodeRunId::new(id),
        scope_id: ora_domain::WorkflowScopeId::new(format!("root:{run}")),
        node_id: "start".to_string(),
        node_type: "start".to_string(),
        input: None,
        iteration: None,
    };
    engine_repository
        .start_run(&run_id, &start_node(&run_id, "nr-start"), 100)
        .unwrap();
    engine_repository
        .start_ready_nodes(
            &run_id,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-a"),
                scope_id: ora_domain::WorkflowScopeId::new("root:run-1"),
                node_id: "a".to_string(),
                node_type: "agent".to_string(),
                input: None,
                iteration: None,
            }],
            110,
        )
        .unwrap();

    // A second run of the same workspace shares the worktree.
    let other_run = WorkflowRunId::new("run-2");
    run_repository
        .create_run(WorkflowRun::new(
            other_run.clone(),
            workspace.id.clone(),
            WorkflowId::new("workflow-1"),
            WorkflowSnapshotId::new("snapshot-1"),
            "Concurrent run",
            WorkflowRunStatus::Pending,
            Some(r#"{"current_nodes":[]}"#.to_string()),
            None,
            None,
            None,
            None,
            None,
            None,
            AuditFields::new(20, 20, false),
        ))
        .unwrap();
    engine_repository
        .start_run(&other_run, &start_node(&other_run, "nr-start-2"), 120)
        .unwrap();
    engine_repository
        .start_ready_nodes(
            &other_run,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-b"),
                scope_id: ora_domain::WorkflowScopeId::new("root:run-2"),
                node_id: "b".to_string(),
                node_type: "script".to_string(),
                input: None,
                iteration: None,
            }],
            130,
        )
        .unwrap();

    // A run of another workspace never shares this worktree.
    let other_project_path = temp_dir.path().join("other-project");
    std::fs::create_dir_all(&other_project_path).unwrap();
    SqliteProjectRepository::new(pool.clone())
        .create_project(
            Project::new(
                ProjectId::new("project-2"),
                "Other",
                AuditFields::new(10, 10, false),
            ),
            WorkspaceLocation::local_filesystem(other_project_path.to_string_lossy()),
        )
        .unwrap();
    let other_workspace = workspace_repository
        .find_main_workspace(&ProjectId::new("project-2"))
        .unwrap()
        .unwrap();
    let elsewhere_run = WorkflowRunId::new("run-3");
    run_repository
        .create_run(WorkflowRun::new(
            elsewhere_run.clone(),
            other_workspace.id.clone(),
            WorkflowId::new("workflow-1"),
            WorkflowSnapshotId::new("snapshot-1"),
            "Elsewhere run",
            WorkflowRunStatus::Pending,
            Some(r#"{"current_nodes":[]}"#.to_string()),
            None,
            None,
            None,
            None,
            None,
            None,
            AuditFields::new(20, 20, false),
        ))
        .unwrap();
    engine_repository
        .start_run(
            &elsewhere_run,
            &start_node(&elsewhere_run, "nr-start-3"),
            120,
        )
        .unwrap();
    engine_repository
        .start_ready_nodes(
            &elsewhere_run,
            &[NodeRunToStart {
                id: WorkflowNodeRunId::new("nr-elsewhere"),
                scope_id: ora_domain::WorkflowScopeId::new("root:run-3"),
                node_id: "c".to_string(),
                node_type: "agent".to_string(),
                input: None,
                iteration: None,
            }],
            130,
        )
        .unwrap();

    let ids: Vec<String> = engine_repository
        .list_shared_worktree_attempts(&workspace.id, &run_id)
        .unwrap()
        .into_iter()
        .map(|row| row.id.to_string())
        .collect();
    assert!(ids.contains(&"nr-a".to_string()), "{ids:?}");
    assert!(ids.contains(&"nr-b".to_string()), "{ids:?}");
    assert!(
        !ids.contains(&"nr-elsewhere".to_string()),
        "another workspace's run must stay out: {ids:?}"
    );
}

/// Provides a running foreach, its current blocked-capable member, and an independent root Agent.
fn seed_foreach_task_block_fixture(
    temp: &TempDir,
    pool: &RepositoryPool,
    start_sibling: bool,
) -> (WorkflowRunId, ora_domain::WorkflowScopeId) {
    use serde_json::json;
    let run = seed_run(
        temp,
        pool,
        WorkflowRunStatus::Running,
        Some(serde_json::to_string(&WorkflowRunPayload::default()).unwrap()),
        None,
        Some(20),
        None,
    );
    let graph = json!({
        "nodes": [
            {"id":"start","data":{"kind":"start","inputVariables":[{"name":"prs","valueType":"array[object]"}]}},
            {"id":"iter","data":{"kind":"iteration","iterationConfig":{"iteratorSelector":["start","prs"],"collectSelector":["fix","output"]}}},
            {"id":"fix","parentId":"iter","data":{"kind":"agent","agentConfig":{"schemaVersion":8,"executor":{"agentCli":"c","modelId":"m"},"prompt":"fix","failureBlock":{"criteria":"checks pass"}}}},
            {"id":"sibling","parentId":"iter","data":{"kind":"agent","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"prompt":"sibling"}}},
            {"id":"outside","data":{"kind":"agent","agentConfig":{"executor":{"agentCli":"c","modelId":"m"},"prompt":"outside"}}},
            {"id":"out","data":{"kind":"output"}}
        ],
        "edges":[{"source":"start","target":"iter"},{"source":"start","target":"outside"},{"source":"iter","target":"fix"},{"source":"iter","target":"sibling"},{"source":"iter","target":"out"}]
    });
    assert!(ora_application::WorkflowGraph::parse(&graph.to_string()).is_ok());
    pool.with_connection(|db| {
        db.execute(
            "UPDATE workflow_snapshots SET graph=?1 WHERE id='snapshot-1'",
            [graph.to_string()],
        )?;
        Ok(())
    })
    .unwrap();
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let scope = ora_domain::WorkflowScopeId::new(format!("root:{run}"));
    let node = |name: &str, kind: &str, iteration| NodeRunToStart {
        id: WorkflowNodeRunId::new(name),
        scope_id: scope.clone(),
        node_id: name.to_owned(),
        node_type: kind.to_owned(),
        input: None,
        iteration,
    };
    let mut nodes = vec![
        node("iter", "iteration", None),
        node("fix", "agent", Some(0)),
        node("outside", "agent", None),
    ];
    if start_sibling {
        nodes.push(node("sibling", "agent", Some(0)));
    }
    repository.start_ready_nodes(&run, &nodes, 21).unwrap();
    (run, scope)
}

/// Scoped verdict retry keeps the item's position and a failed sibling retires both parked and late verdicts.
#[test]
fn foreach_task_block_retry_and_failed_sibling_settle_only_current_item() {
    use ora_application::FailurePropagation;
    use serde_json::json;
    for park_first in [true, false] {
        let (temp, pool) = bootstrapped_pool();
        let (run, scope) = seed_foreach_task_block_fixture(&temp, &pool, true);
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let fix = WorkflowNodeRunId::new("fix");
        let next = WorkflowNodeRunId::new("fix-retry");
        let candidate = json!({"taskVerdict":{"status":"failed","reason":"checks failed"}, "blockedOutcome":{"output":"candidate","structuredOutput":null,"stopReason":"completed","outputContractSatisfied":true,"fileChanges":[]}});
        repository.park_node_run(&fix, &candidate, 22).unwrap();
        assert!(repository.active_task_block_position(&fix).unwrap());
        let retry = repository
            .retry_blocked_agent(&run, &fix, &next, Some("fix it"), 23)
            .unwrap()
            .unwrap();
        assert_eq!(
            (retry.scope_id, retry.iteration, retry.status),
            (scope, Some(0), WorkflowNodeStatus::Running)
        );
        if park_first {
            repository.park_node_run(&next, &candidate, 24).unwrap();
        }
        repository
            .fail_node(
                &WorkflowNodeRunId::new("sibling"),
                NodeFailure::new(NodeFailureKind::Session, "failed"),
                FailurePropagation::Composite,
                25,
            )
            .unwrap();
        if !park_first {
            repository.park_node_run(&next, &candidate, 26).unwrap();
        }
        let retired = repository.find_node_run_by_id(&next).unwrap().unwrap();
        assert_eq!(retired.status, WorkflowNodeStatus::Cancelled);
        assert!(!repository.active_task_block_position(&next).unwrap());
        assert_eq!(
            repository
                .find_node_run_by_id(&WorkflowNodeRunId::new("iter"))
                .unwrap()
                .unwrap()
                .status,
            WorkflowNodeStatus::Running
        );
        assert!(
            repository
                .retry_blocked_agent(&run, &next, &WorkflowNodeRunId::new("stale"), None, 27)
                .unwrap()
                .is_none()
        );
    }
}

/// Provides an active Loop and unrelated root Agent for scoped task-verdict transactions.
fn seed_while_task_block_fixture(
    temp: &TempDir,
    pool: &RepositoryPool,
) -> (WorkflowRunId, ora_domain::WorkflowScopeId) {
    use ora_application::{LoopRoundExecutionState, LoopRoundToStart};
    use serde_json::json;
    let run = seed_run(
        temp,
        pool,
        WorkflowRunStatus::Running,
        Some(serde_json::to_string(&WorkflowRunPayload::default()).unwrap()),
        None,
        Some(20),
        None,
    );
    let graph = json!({"schemaVersion":2,"nodes":[
        {"id":"start","data":{"kind":"start"}},
        {"id":"loop","data":{"kind":"loop","loopConfig":{"maxIterations":5,"variables":[{"name":"draft","valueType":"string","initial":{"kind":"constant","value":""},"feedback":["writer","output"]}],"until":{"logic":"and","conditions":[{"variableSelector":["writer","output"],"operator":"equals","value":"done"}]},"outputs":[{"name":"result","variableSelector":["writer","output"]}]}}},
        {"id":"entry","parentId":"loop","data":{"kind":"start","containerId":"loop"}},
        {"id":"writer","data":{"kind":"agent","containerId":"loop","agentConfig":{"schemaVersion":8,"executor":{"agentCli":"claude","modelId":"model"},"prompt":"Write","failureBlock":{"criteria":"done"}}}},
        {"id":"leave","data":{"kind":"loopExit","containerId":"loop"}},
        {"id":"worker","data":{"kind":"agent","containerId":"loop","agentConfig":{"executor":{"agentCli":"claude","modelId":"model"},"prompt":"Work"}}},
        {"id":"outside","data":{"kind":"agent","agentConfig":{"executor":{"agentCli":"claude","modelId":"model"},"prompt":"Outside"}}}
    ],"edges":[{"source":"start","target":"loop"},{"source":"start","target":"outside"},{"source":"entry","target":"writer"},{"source":"entry","target":"leave"},{"source":"entry","target":"worker"}]});
    assert!(ora_application::WorkflowGraph::parse(&graph.to_string()).is_ok());
    pool.with_connection(|db| {
        db.execute(
            "UPDATE workflow_snapshots SET graph=?1 WHERE id='snapshot-1'",
            [graph.to_string()],
        )?;
        Ok(())
    })
    .unwrap();
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    let root = ora_domain::WorkflowScopeId::new(format!("root:{run}"));
    let round = ora_domain::WorkflowScopeId::new("round-1");
    repository
        .start_ready_nodes(
            &run,
            &[
                while_test_node("loop", "loop", &root),
                while_test_node("outside", "agent", &root),
            ],
            21,
        )
        .unwrap();
    repository
        .start_loop_round(
            &run,
            &LoopRoundToStart {
                id: round.clone(),
                parent_loop_node_run_id: WorkflowNodeRunId::new("loop"),
                round_index: 1,
                state: serde_json::to_string(&LoopRoundExecutionState::default()).unwrap(),
                start_node_run: while_test_node("entry", "start", &round),
            },
            22,
        )
        .unwrap();
    repository
        .complete_node(
            &WorkflowNodeRunId::new("entry"),
            None,
            None,
            None,
            Vec::new(),
            None,
            22,
        )
        .unwrap();
    (run, round)
}

/// Names a fixture node with the identity of its actual scope.
fn while_test_node(name: &str, kind: &str, scope: &ora_domain::WorkflowScopeId) -> NodeRunToStart {
    NodeRunToStart {
        id: WorkflowNodeRunId::new(name),
        scope_id: scope.clone(),
        node_id: name.into(),
        node_type: kind.into(),
        input: None,
        iteration: None,
    }
}

/// An early exit fences the exact round and preserves its blocked sibling even after callback races.
#[test]
fn while_task_block_retry_and_loop_exit_preserve_candidate() {
    use ora_application::LoopRoundAdvance;
    use serde_json::json;
    use std::collections::BTreeMap;
    let (temp, pool) = bootstrapped_pool();
    let (run, round) = seed_while_task_block_fixture(&temp, &pool);
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    repository
        .start_scope_ready_nodes(
            &round,
            &[
                while_test_node("writer", "agent", &round),
                while_test_node("leave", "loopExit", &round),
            ],
            23,
        )
        .unwrap();
    let writer = WorkflowNodeRunId::new("writer");
    let next = WorkflowNodeRunId::new("writer-retry");
    let candidate = json!({"taskVerdict":{"status":"missing"},"blockedOutcome":{"output":"candidate","structuredOutput":null,"stopReason":"completed","outputContractSatisfied":true,"fileChanges":[{"path":"file.txt","additions":1,"deletions":0}]}});
    repository.park_node_run(&writer, &candidate, 24).unwrap();
    assert!(repository.active_task_block_position(&writer).unwrap());
    let retry = repository
        .retry_blocked_agent(&run, &writer, &next, None, 25)
        .unwrap()
        .unwrap();
    assert_eq!((retry.scope_id, retry.iteration), (round.clone(), None));
    repository.park_node_run(&next, &candidate, 26).unwrap();
    repository
        .advance_loop_round(
            &round,
            &LoopRoundAdvance::RequestExit {
                node_run_id: WorkflowNodeRunId::new("leave"),
                result: Ok(BTreeMap::new()),
            },
            27,
        )
        .unwrap();
    let cancelled = repository.find_node_run_by_id(&next).unwrap().unwrap();
    assert_eq!(cancelled.status, WorkflowNodeStatus::Cancelled);
    let payload: serde_json::Value =
        serde_json::from_str(cancelled.payload.as_deref().unwrap()).unwrap();
    assert_eq!(
        payload["file_changes"],
        candidate["blockedOutcome"]["fileChanges"]
    );
    assert!(!repository.active_task_block_position(&next).unwrap());
    assert!(
        repository
            .retry_blocked_agent(&run, &next, &WorkflowNodeRunId::new("stale"), None, 28)
            .unwrap()
            .is_none()
    );
}

/// A persisted exit intent rejects task-block admission independently of the attempt's status.
#[test]
fn committed_loop_exit_rejects_a_stale_pending_task_block_position() {
    use ora_application::{AdvanceWorkflowRunResult, LoopExitState, LoopRoundExecutionState};
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};

    let (temp, pool) = bootstrapped_pool();
    let (run, round) = seed_while_task_block_fixture(&temp, &pool);
    let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
    repository
        .start_scope_ready_nodes(
            &round,
            &[
                while_test_node("writer", "agent", &round),
                while_test_node("leave", "loopExit", &round),
            ],
            23,
        )
        .unwrap();
    let writer = WorkflowNodeRunId::new("writer");
    let candidate = json!({"taskVerdict":{"status":"missing"},"blockedOutcome":{"output":"candidate","structuredOutput":null,"stopReason":"completed","outputContractSatisfied":true,"fileChanges":[]}});
    repository.park_node_run(&writer, &candidate, 24).unwrap();
    assert!(repository.active_task_block_position(&writer).unwrap());
    let parked = repository.find_node_run_by_id(&writer).unwrap().unwrap();

    // Seed a deliberately inconsistent legacy snapshot: the exit intent committed but its
    // targeted attempt still says Pending. Using normal loopExit would cancel the row and
    // test only the node-status guard, which cannot prove the round-level exclusion.
    let owner = WorkflowNodeRunId::new("loop");
    let scope = repository.find_active_loop_round(&owner).unwrap().unwrap();
    let mut state: LoopRoundExecutionState = serde_json::from_str(&scope.state).unwrap();
    state.exit = Some(LoopExitState {
        node_run_id: "leave".into(),
        requested_at: 25,
        cancelled_attempts: Some(BTreeSet::from(["writer".into()])),
        cleanup_result: None,
        result: Ok(BTreeMap::new()),
    });
    pool.with_connection(|db| {
        db.execute(
            "UPDATE workflow_execution_scopes SET state=?2 WHERE id=?1",
            rusqlite::params![round.as_ref(), serde_json::to_string(&state)?],
        )?;
        Ok(())
    })
    .unwrap();

    assert_eq!(
        repository.find_node_run_by_id(&writer).unwrap(),
        Some(parked.clone())
    );
    assert!(!repository.active_task_block_position(&writer).unwrap());
    assert!(
        repository
            .retry_blocked_agent(
                &run,
                &writer,
                &WorkflowNodeRunId::new("invalid-retry"),
                None,
                26
            )
            .unwrap()
            .is_none()
    );
    let force = json!({"completion_forced":{"by":"human","output_source":"blocked_outcome"}});
    assert_eq!(
        repository
            .complete_node(
                &writer,
                Some("candidate".into()),
                None,
                Some("completed".into()),
                Vec::new(),
                Some(&force),
                27
            )
            .unwrap(),
        AdvanceWorkflowRunResult::NotRunning
    );
    assert_eq!(
        repository.find_node_run_by_id(&writer).unwrap(),
        Some(parked)
    );
    assert_eq!(
        repository
            .find_active_loop_round(&owner)
            .unwrap()
            .unwrap()
            .state,
        serde_json::to_string(&state).unwrap()
    );
}

/// A root failure settles a parked Loop immediately, but an already executing sibling may drain.
#[test]
fn outer_failure_settles_task_blocked_loop_on_last_executor() {
    use ora_application::FailurePropagation;
    use ora_domain::WorkflowScopeStatus;
    use serde_json::json;
    for (sibling_running, interrupted) in [(false, false), (true, false), (true, true)] {
        let (temp, pool) = bootstrapped_pool();
        let (run, round) = seed_while_task_block_fixture(&temp, &pool);
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let writer = WorkflowNodeRunId::new("writer");
        let owner = WorkflowNodeRunId::new("loop");
        let sibling = WorkflowNodeRunId::new("worker");
        let mut rows = vec![while_test_node("writer", "agent", &round)];
        if sibling_running {
            rows.push(while_test_node("worker", "agent", &round));
        }
        repository
            .start_scope_ready_nodes(&round, &rows, 23)
            .unwrap();
        let candidate = json!({"taskVerdict":{"status":"missing"},"blockedOutcome":{"output":"candidate","structuredOutput":null,"stopReason":"completed","outputContractSatisfied":true,"fileChanges":[{"path":"file.txt","additions":1,"deletions":0}]}});
        repository.park_node_run(&writer, &candidate, 24).unwrap();
        assert!(repository.active_task_block_position(&writer).unwrap());
        repository
            .fail_node(
                &WorkflowNodeRunId::new("outside"),
                NodeFailure::new(NodeFailureKind::Session, "outside failed"),
                FailurePropagation::Run,
                25,
            )
            .unwrap();
        assert_eq!(
            SqliteWorkflowRunRepository::new(pool.clone())
                .find_run(&run)
                .unwrap()
                .unwrap()
                .status,
            WorkflowRunStatus::Failed
        );
        let blocked = repository.find_node_run_by_id(&writer).unwrap().unwrap();
        assert_eq!(blocked.status, WorkflowNodeStatus::Failed);
        let payload: serde_json::Value =
            serde_json::from_str(blocked.payload.as_deref().unwrap()).unwrap();
        assert_eq!(
            payload["file_changes"],
            candidate["blockedOutcome"]["fileChanges"]
        );
        assert!(!repository.active_task_block_position(&writer).unwrap());
        if sibling_running {
            assert_eq!(
                repository
                    .find_node_run_by_id(&owner)
                    .unwrap()
                    .unwrap()
                    .status,
                WorkflowNodeStatus::Running
            );
            assert_eq!(
                repository
                    .find_active_loop_round(&owner)
                    .unwrap()
                    .unwrap()
                    .status,
                WorkflowScopeStatus::Running
            );
            assert_eq!(
                repository
                    .find_node_run_by_id(&sibling)
                    .unwrap()
                    .unwrap()
                    .status,
                WorkflowNodeStatus::Running
            );
            if interrupted {
                repository
                    .fail_interrupted_node_runs(&run, std::slice::from_ref(&sibling), 26)
                    .unwrap();
            } else {
                repository
                    .complete_node(
                        &sibling,
                        Some("done".into()),
                        None,
                        None,
                        Vec::new(),
                        None,
                        26,
                    )
                    .unwrap();
            }
            assert_eq!(
                repository
                    .find_node_run_by_id(&sibling)
                    .unwrap()
                    .unwrap()
                    .status,
                if interrupted {
                    WorkflowNodeStatus::Failed
                } else {
                    WorkflowNodeStatus::Succeeded
                }
            );
        }
        assert_eq!(
            repository
                .find_node_run_by_id(&owner)
                .unwrap()
                .unwrap()
                .status,
            WorkflowNodeStatus::Failed
        );
        assert!(repository.find_active_loop_round(&owner).unwrap().is_none());
        let scope_status: i64 = pool
            .with_connection(|db| {
                Ok(db.query_row(
                    "SELECT status FROM workflow_execution_scopes WHERE id=?1",
                    [round.as_ref()],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(scope_status, WorkflowScopeStatus::Failed.database_value());
        assert!(
            repository
                .retry_blocked_agent(
                    &run,
                    &writer,
                    &WorkflowNodeRunId::new("invalid-retry"),
                    None,
                    27
                )
                .unwrap()
                .is_none()
        );
    }
}

/// An externally failed run closes only the drained current foreach owner without booking an item.
#[test]
fn outer_failure_settles_task_blocked_foreach_on_last_executor() {
    use ora_application::FailurePropagation;
    use serde_json::json;
    for (sibling_succeeds, interrupted) in [
        (None, false),
        (Some(true), false),
        (Some(false), false),
        (Some(false), true),
    ] {
        let (temp, pool) = bootstrapped_pool();
        let (run, _) = seed_foreach_task_block_fixture(&temp, &pool, sibling_succeeds.is_some());
        let repository = SqliteWorkflowRunEngineRepository::new(pool.clone());
        let blocked = WorkflowNodeRunId::new("fix");
        let owner = WorkflowNodeRunId::new("iter");
        let sibling = WorkflowNodeRunId::new("sibling");
        let candidate = json!({"taskVerdict":{"status":"missing"},"blockedOutcome":{"output":"candidate","structuredOutput":null,"stopReason":"completed","outputContractSatisfied":true,"fileChanges":[{"path":"file.txt","additions":1,"deletions":0}]}});
        repository.park_node_run(&blocked, &candidate, 22).unwrap();
        assert!(repository.active_task_block_position(&blocked).unwrap());
        repository
            .fail_node(
                &WorkflowNodeRunId::new("outside"),
                NodeFailure::new(NodeFailureKind::Session, "outside failed"),
                FailurePropagation::Run,
                23,
            )
            .unwrap();
        assert_eq!(
            repository
                .find_node_run_by_id(&blocked)
                .unwrap()
                .unwrap()
                .status,
            WorkflowNodeStatus::Failed
        );
        if let Some(succeeds) = sibling_succeeds {
            assert_eq!(
                repository
                    .find_node_run_by_id(&owner)
                    .unwrap()
                    .unwrap()
                    .status,
                WorkflowNodeStatus::Running
            );
            assert_eq!(
                repository
                    .find_node_run_by_id(&sibling)
                    .unwrap()
                    .unwrap()
                    .status,
                WorkflowNodeStatus::Running
            );
            if interrupted {
                repository
                    .fail_interrupted_node_runs(&run, std::slice::from_ref(&sibling), 24)
                    .unwrap();
            } else if succeeds {
                repository
                    .complete_node(
                        &sibling,
                        Some("done".into()),
                        None,
                        None,
                        Vec::new(),
                        None,
                        24,
                    )
                    .unwrap();
            } else {
                repository
                    .fail_node(
                        &sibling,
                        NodeFailure::new(NodeFailureKind::Session, "late failed"),
                        FailurePropagation::Run,
                        24,
                    )
                    .unwrap();
            }
            assert_eq!(
                repository
                    .find_node_run_by_id(&sibling)
                    .unwrap()
                    .unwrap()
                    .status,
                if succeeds {
                    WorkflowNodeStatus::Succeeded
                } else {
                    WorkflowNodeStatus::Failed
                }
            );
        }
        assert_eq!(
            repository
                .find_node_run_by_id(&owner)
                .unwrap()
                .unwrap()
                .status,
            WorkflowNodeStatus::Failed
        );
        let run = SqliteWorkflowRunRepository::new(pool.clone())
            .find_run(&run)
            .unwrap()
            .unwrap();
        assert_eq!(run.status, WorkflowRunStatus::Failed);
        assert_eq!(run.error.as_deref(), Some("outside failed"));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(run.state.as_deref().unwrap()).unwrap()["current_nodes"],
            json!(["outside"])
        );
        let payload: WorkflowRunPayload =
            serde_json::from_str(run.payload.as_deref().unwrap()).unwrap();
        assert!(payload.iteration_ledger("iter").is_none());
    }
}

#[test]
fn session_entry_deletion_rechecks_acceptance_and_reserves_numbers() {
    let (temp_dir, pool) = bootstrapped_pool();
    let workspace_path = existing_workspace_path(&temp_dir);
    let project_repository = SqliteProjectRepository::new(pool.clone());
    let workspace_repository = SqliteWorkspaceRepository::new(pool.clone());
    let session_repository = SqliteSessionRepository::new(pool);
    project_repository
        .create_project(
            Project::new(
                ProjectId::new("project-1"),
                "Demo",
                AuditFields::new(10, 10, false),
            ),
            WorkspaceLocation::local_filesystem(workspace_path.to_string_lossy()),
        )
        .unwrap();
    let workspace = workspace_repository
        .find_main_workspace(&ProjectId::new("project-1"))
        .unwrap()
        .unwrap();
    let parent = Session::new(
        SessionId::new("parent-session"),
        workspace.id.clone(),
        AgentRef::parse("ora-space.opencode").unwrap(),
        "provider-parent",
        SessionStatus::Running,
        ora_domain::SessionMcpSelection::Automatic,
        AuditFields::new(20, 20, false),
    );
    session_repository.create_session(parent.clone()).unwrap();
    let lineage = SessionLineage {
        fork_turn: None,
        title_turn: None,
        root_session_id: parent.id.to_string(),
        parent_session_id: parent.id.to_string(),
        fork_from_seq: 4,
        cutoff_seq: 4,
        fork_mode: SessionForkMode::TranscriptRebuild,
        fork_kind: SessionForkKind::Edit,
        source_ranges: vec![
            SessionSourceRange {
                source_session_id: "root-session".to_string(),
                start_seq: 1,
                end_seq: 3,
            },
            SessionSourceRange {
                source_session_id: parent.id.to_string(),
                start_seq: 3,
                end_seq: 5,
            },
        ],
    };
    let child = Session::new(
        SessionId::new("child-session"),
        workspace.id.clone(),
        AgentRef::parse("ora-space.opencode").unwrap(),
        "provider-child",
        SessionStatus::Running,
        ora_domain::SessionMcpSelection::Explicit(std::collections::BTreeSet::from([
            PluginId::parse("official/github").unwrap(),
        ])),
        AuditFields::new(21, 21, false),
    )
    .with_lineage(lineage);

    let mut child = child;
    child.entry_id = Some(parent.id.to_string());
    child.edited_from_id = Some(parent.id.to_string());
    child.edit_accepted = Some(false);
    session_repository.create_session(child.clone()).unwrap();
    let branch = |id: &str| {
        let mut b = parent.clone();
        b.id = SessionId::new(id);
        b.agent_session_id = id.to_string();
        let mut l = child.lineage.clone().unwrap();
        l.fork_kind = SessionForkKind::AfterTurn;
        b.lineage = Some(l);
        session_repository.create_session(b).unwrap()
    };
    let one = branch("branch-1");
    assert_eq!(one.branch_number, Some(1));
    let mut expected = vec![
        (child.id.to_string(), false),
        (parent.id.to_string(), false),
    ];
    let title = ora_domain::SessionTitle::parse("New question").unwrap();
    let accepted = session_repository
        .accept_version(&child.id, Some(&title))
        .unwrap();
    assert_eq!(accepted.title, Some(title.clone()));
    let manual = ora_domain::SessionTitle::parse("Pinned").unwrap();
    session_repository
        .update_session_title(&child.id, &manual, 25)
        .unwrap();
    let root = session_repository
        .update_automatic_title(&parent.id, &title, 26)
        .unwrap();
    assert_eq!(root.title, Some(manual.clone()));
    assert_eq!(
        session_repository
            .find_session(&child.id)
            .unwrap()
            .unwrap()
            .title,
        Some(manual)
    );
    assert!(
        !session_repository
            .delete_versions(parent.id.as_ref(), &expected, 30)
            .unwrap()
    );
    assert!(
        session_repository
            .pending_history_cleanup()
            .unwrap()
            .is_empty()
    );
    expected[0].1 = true;
    assert!(
        session_repository
            .delete_versions(parent.id.as_ref(), &expected, 31)
            .unwrap()
    );
    assert_eq!(
        session_repository.pending_history_cleanup().unwrap().len(),
        2
    );
    assert_eq!(
        session_repository.list_sessions().unwrap(),
        vec![one.clone()]
    );
    session_repository.soft_delete_session(&one.id, 32).unwrap();
    assert_eq!(branch("branch-2").branch_number, Some(2));
}
