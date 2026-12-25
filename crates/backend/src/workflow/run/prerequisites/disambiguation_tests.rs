use super::{inspect_workflow_skill_ambiguities, rewrite_workflow_skill_references};
use crate::clock::SystemClock;
use ora_application::{SkillRepository, WorkflowRepository};
use ora_contracts::{
    InspectWorkflowSkillAmbiguitiesRequest, RewriteWorkflowSkillReferencesRequest,
    RewriteWorkflowSkillReferencesStatus, SkillAvailability, SkillReferenceReplacement,
    WorkflowSkillRewriteValidation,
};
use ora_db::{
    DatabaseBootstrapper, DatabaseLocation, PluginSkillProjection, RepositoryPool,
    SqliteSkillRepository, SqliteWorkflowRepository, default_migration_catalog,
};
use ora_domain::{
    AuditFields, Namespace, PluginId, Skill, SkillId, Workflow, WorkflowId, WorkflowSnapshot,
    WorkflowSnapshotId,
};
use pretty_assertions::assert_eq;
use std::path::Path;
use tempfile::TempDir;

fn test_pool(temp: &TempDir) -> RepositoryPool {
    DatabaseBootstrapper::new(crate::test_clock::TestClock)
        .bootstrap_repository_pool(
            &DatabaseLocation::path(temp.path().join("ora.sqlite3")),
            &default_migration_catalog().expect("migration catalog"),
        )
        .expect("bootstrap test database")
}

fn install_local_skill(pool: &RepositoryPool, skills_root: &Path, id: &str, name: &str) {
    let package_dir = skills_root.join(name);
    std::fs::create_dir_all(&package_dir).unwrap();
    std::fs::write(
        package_dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: local skill\n---\n"),
    )
    .unwrap();
    SqliteSkillRepository::new(pool.clone())
        .create_skill(
            Skill::new(
                SkillId::new(id),
                Namespace::local(),
                name,
                "local skill",
                AuditFields::new(1, 1, /*is_deleted*/ false),
            )
            .unwrap(),
        )
        .unwrap();
}

fn install_plugin_skill(
    pool: &RepositoryPool,
    namespace: &str,
    plugin_name: &str,
    package_root: &Path,
    name: &str,
    create_files: bool,
) {
    if create_files {
        std::fs::create_dir_all(package_root).unwrap();
        std::fs::write(
            package_root.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: plugin skill\n---\n"),
        )
        .unwrap();
    }
    SqliteSkillRepository::new(pool.clone())
        .replace_plugin_skills(
            &PluginId::new(namespace, plugin_name).unwrap(),
            "1.0.0",
            &[PluginSkillProjection {
                name: name.to_string(),
                description: "plugin skill".to_string(),
                package_root: package_root.to_path_buf(),
            }],
            1,
        )
        .unwrap();
}

fn seed_published_workflow(pool: &RepositoryPool, workflow_id: &str, graph: &str) -> String {
    let repo = SqliteWorkflowRepository::new(pool.clone());
    let wf_id = WorkflowId::new(workflow_id);
    let draft_id = WorkflowSnapshotId::new(format!("{workflow_id}-draft"));
    let published_id = WorkflowSnapshotId::new(format!("{workflow_id}-v1"));
    let workflow = Workflow::new(
        wf_id.clone(),
        Namespace::local(),
        workflow_id,
        None,
        AuditFields::new(1, 1, /*is_deleted*/ false),
    )
    .unwrap();
    let draft = WorkflowSnapshot::new(
        draft_id,
        wf_id.clone(),
        "draft",
        graph.to_string(),
        1,
        Some(1),
        /*is_deleted*/ false,
    );
    repo.create_workflow(workflow, draft).unwrap();
    repo.publish_snapshot(&wf_id, published_id.clone(), "v1".to_string(), 2)
        .unwrap();
    published_id.to_string()
}

#[test]
fn inspect_collects_all_bare_name_groups_including_disabled_variants_and_excludes_ns_id() {
    let temp = TempDir::new().unwrap();
    let pool = test_pool(&temp);
    let skills_root = temp.path().join("atoms").join("skills");

    install_local_skill(&pool, &skills_root, "local-review", "review");
    install_plugin_skill(
        &pool,
        "official",
        "review-pack",
        &temp
            .path()
            .join("plugins/official/review-pack/skills/review"),
        "review",
        /*create_files*/ false, // unavailable candidate
    );
    install_local_skill(&pool, &skills_root, "local-deploy", "deploy");
    install_plugin_skill(
        &pool,
        "official",
        "deploy-pack",
        &temp
            .path()
            .join("plugins/official/deploy-pack/skills/deploy"),
        "deploy",
        /*create_files*/ true,
    );

    let graph = r#"{
        "viewport":{"x":0,"y":0,"zoom":1},
        "nodes":[
            {"id":"start","data":{"kind":"start"}},
            {"id":"agent-1","data":{"kind":"agent","title":"Review Step","agentConfig":{
                "skills":[
                    {"skillId":"review","enabled":true},
                    {"skillId":"REVIEW","enabled":false},
                    {"skillId":"legacy:Review","enabled":true},
                    {"skillId":"official/review-pack","enabled":true}
                ],
                "mcps":[]
            }}},
            {"id":"agent-2","data":{"kind":"agent","title":"Deploy Step","agentConfig":{
                "skills":[{"skillId":"deploy","enabled":true}],
                "mcps":[]
            }}}
        ],
        "edges":[
            {"source":"start","target":"agent-1"},
            {"source":"agent-1","target":"agent-2"}
        ]
    }"#;
    let published_id = seed_published_workflow(&pool, "wf-1", graph);

    let result = inspect_workflow_skill_ambiguities(
        &skills_root,
        &pool,
        InspectWorkflowSkillAmbiguitiesRequest {
            workflow_id: "wf-1".to_string(),
            snapshot_id: None,
        },
    )
    .unwrap();

    assert_eq!(result.snapshot_id, published_id);
    assert!(result.is_current_published);
    assert!(result.draft_matches_published);
    assert_eq!(result.groups.len(), 2);

    let review_group = &result.groups[0];
    assert_eq!(review_group.group_key, "review");
    assert_eq!(
        review_group.old_references,
        vec![
            "review".to_string(),
            "REVIEW".to_string(),
            "legacy:Review".to_string(),
        ]
    );
    assert_eq!(review_group.candidates.len(), 2);
    assert!(review_group.candidates.iter().any(|c| {
        c.target_reference == "local:review" && c.availability == SkillAvailability::Available
    }));
    assert!(review_group.candidates.iter().any(|c| {
        c.target_reference == "plugin:official/review-pack:review"
            && c.availability == SkillAvailability::Unavailable
    }));

    let deploy_group = &result.groups[1];
    assert_eq!(deploy_group.group_key, "deploy");
    assert_eq!(deploy_group.old_references, vec!["deploy".to_string()]);
    assert!(result.blocking_nodes.is_empty());

    // A multi-Skill plugin namespace is only an ambiguity when its binding is enabled.
    let package_root = temp.path().join("plugins/official/multiple");
    SqliteSkillRepository::new(pool.clone())
        .replace_plugin_skills(
            &PluginId::new("official", "multiple").unwrap(),
            "1.0.0",
            &["first", "second"].map(|name| PluginSkillProjection {
                name: name.to_string(),
                description: "plugin skill".to_string(),
                package_root: package_root.join(name),
            }),
            1,
        )
        .unwrap();
    for enabled in [false, true] {
        let graph = graph.replace(
            r#"{"skillId":"official/review-pack","enabled":true}"#,
            &format!(r#"{{"skillId":"official/multiple","enabled":{enabled}}}"#),
        );
        let workflow_id = format!("wf-multiple-{enabled}");
        seed_published_workflow(&pool, &workflow_id, &graph);
        let result = inspect_workflow_skill_ambiguities(
            &skills_root,
            &pool,
            InspectWorkflowSkillAmbiguitiesRequest {
                workflow_id,
                snapshot_id: None,
            },
        )
        .unwrap();
        assert_eq!(result.groups.len(), 2);
        assert_eq!(result.blocking_nodes.len(), usize::from(enabled));
    }
}

#[test]
fn rewrite_publishes_atomically_preserving_numbers_and_ignoring_viewport_diff() {
    let temp = TempDir::new().unwrap();
    let pool = test_pool(&temp);
    let skills_root = temp.path().join("atoms").join("skills");

    install_local_skill(&pool, &skills_root, "local-review", "review");
    install_plugin_skill(
        &pool,
        "official",
        "review-pack",
        &temp
            .path()
            .join("plugins/official/review-pack/skills/review"),
        "review",
        /*create_files*/ true,
    );

    let published_graph = r#"{
        "viewport":{"x":0,"y":0,"zoom":1},
        "nodes":[
            {"id":"start","data":{"kind":"start","hugeId":184467440737095516159991,"prec":0.123456789012345678901}},
            {"id":"agent-1","data":{"kind":"agent","title":"Review","agentConfig":{
                "skills":[
                    {"skillId":"review","enabled":false},
                    {"skillId":"legacy:Review","enabled":true}
                ],
                "mcps":[]
            }}}
        ],
        "edges":[{"source":"start","target":"agent-1"}]
    }"#;
    let published_id = seed_published_workflow(&pool, "wf-2", published_graph);

    // Move the draft's top-level viewport only — baseline must still match.
    let panned_draft = published_graph.replace(
        r#""viewport":{"x":0,"y":0,"zoom":1}"#,
        r#""viewport":{"x":300,"y":-120,"zoom":1.5}"#,
    );
    SqliteWorkflowRepository::new(pool.clone())
        .update_draft(&WorkflowId::new("wf-2"), panned_draft, 3)
        .unwrap();

    let response = rewrite_workflow_skill_references(
        &skills_root,
        &pool,
        SystemClock,
        RewriteWorkflowSkillReferencesRequest {
            workflow_id: "wf-2".to_string(),
            expected_published_snapshot_id: published_id.clone(),
            replacements: vec![
                SkillReferenceReplacement {
                    old_reference: "review".to_string(),
                    new_reference: "local:review".to_string(),
                },
                SkillReferenceReplacement {
                    old_reference: "legacy:Review".to_string(),
                    new_reference: "local:review".to_string(),
                },
            ],
            validation: WorkflowSkillRewriteValidation::FullSkillPreflight,
        },
    )
    .unwrap();

    assert_eq!(
        response.status,
        RewriteWorkflowSkillReferencesStatus::Published
    );
    let new_snapshot = response.snapshot.expect("new snapshot");
    assert_ne!(new_snapshot.id, published_id);
    assert!(new_snapshot.graph.contains("184467440737095516159991"));
    assert!(new_snapshot.graph.contains("0.123456789012345678901"));
    assert!(new_snapshot.graph.contains("local:review"));

    let detail = SqliteWorkflowRepository::new(pool.clone())
        .get_workflow_detail(&WorkflowId::new("wf-2"))
        .unwrap()
        .unwrap();
    assert_eq!(
        detail.published.as_ref().map(|s| s.id.as_ref()),
        Some(new_snapshot.id.as_str())
    );
    assert_eq!(detail.draft.graph, new_snapshot.graph);

    // Original published snapshot remains immutable.
    let old_snapshot = SqliteWorkflowRepository::new(pool)
        .find_snapshot_by_id(
            &WorkflowId::new("wf-2"),
            &WorkflowSnapshotId::new(&published_id),
        )
        .unwrap()
        .unwrap();
    assert_eq!(old_snapshot.graph, published_graph);
}

#[test]
fn rewrite_rejects_baseline_conflict_unavailable_candidate_and_preflight_failure_without_writing() {
    let temp = TempDir::new().unwrap();
    let pool = test_pool(&temp);
    let skills_root = temp.path().join("atoms").join("skills");

    install_local_skill(&pool, &skills_root, "local-review", "review");
    install_plugin_skill(
        &pool,
        "official",
        "review-pack",
        &temp
            .path()
            .join("plugins/official/review-pack/skills/review"),
        "review",
        /*create_files*/ false, // unavailable
    );

    let graph = r#"{
        "viewport":{"x":0,"y":0,"zoom":1},
        "nodes":[
            {"id":"start","data":{"kind":"start"}},
            {"id":"agent-1","data":{"kind":"agent","title":"Review","agentConfig":{
                "skills":[
                    {"skillId":"review","enabled":true},
                    {"skillId":"local:missing-skill","enabled":true}
                ],
                "mcps":[]
            }}}
        ],
        "edges":[{"source":"start","target":"agent-1"}]
    }"#;
    let published_id = seed_published_workflow(&pool, "wf-3", graph);

    // 1. Selecting an unavailable candidate is refused.
    let unavailable = rewrite_workflow_skill_references(
        &skills_root,
        &pool,
        SystemClock,
        RewriteWorkflowSkillReferencesRequest {
            workflow_id: "wf-3".to_string(),
            expected_published_snapshot_id: published_id.clone(),
            replacements: vec![SkillReferenceReplacement {
                old_reference: "review".to_string(),
                new_reference: "plugin:official/review-pack:review".to_string(),
            }],
            validation: WorkflowSkillRewriteValidation::FullSkillPreflight,
        },
    )
    .unwrap();
    assert_eq!(
        unavailable.status,
        RewriteWorkflowSkillReferencesStatus::CandidateUnavailable
    );

    // 2. Selecting an available candidate when another skill is missing fails full preflight.
    let preflight_failed = rewrite_workflow_skill_references(
        &skills_root,
        &pool,
        SystemClock,
        RewriteWorkflowSkillReferencesRequest {
            workflow_id: "wf-3".to_string(),
            expected_published_snapshot_id: published_id.clone(),
            replacements: vec![SkillReferenceReplacement {
                old_reference: "review".to_string(),
                new_reference: "local:review".to_string(),
            }],
            validation: WorkflowSkillRewriteValidation::FullSkillPreflight,
        },
    )
    .unwrap();
    assert_eq!(
        preflight_failed.status,
        RewriteWorkflowSkillReferencesStatus::PreflightFailed
    );
    assert_eq!(
        preflight_failed.error_code.as_deref(),
        Some("workflow_skill_not_found")
    );

    // 3. Unpublished draft edits trigger BaselineConflict.
    let edited_draft = graph.replace("Review", "Edited Review");
    SqliteWorkflowRepository::new(pool.clone())
        .update_draft(&WorkflowId::new("wf-3"), edited_draft.clone(), 4)
        .unwrap();
    let conflict = rewrite_workflow_skill_references(
        &skills_root,
        &pool,
        SystemClock,
        RewriteWorkflowSkillReferencesRequest {
            workflow_id: "wf-3".to_string(),
            expected_published_snapshot_id: published_id.clone(),
            replacements: vec![SkillReferenceReplacement {
                old_reference: "review".to_string(),
                new_reference: "local:review".to_string(),
            }],
            validation: WorkflowSkillRewriteValidation::NewReferencesOnly,
        },
    )
    .unwrap();
    assert_eq!(
        conflict.status,
        RewriteWorkflowSkillReferencesStatus::BaselineConflict
    );

    // None of the rejected operations published a new version or overwrote the draft.
    let detail = SqliteWorkflowRepository::new(pool)
        .get_workflow_detail(&WorkflowId::new("wf-3"))
        .unwrap()
        .unwrap();
    assert_eq!(
        detail.published.as_ref().map(|s| s.id.as_ref()),
        Some(published_id.as_str())
    );
    assert_eq!(detail.draft.graph, edited_draft);
}

#[test]
fn upper_case_plugin_name_in_v3_snapshot_uses_catalog_id_and_publishes() {
    let temp = TempDir::new().unwrap();
    let pool = test_pool(&temp);
    let skills_root = temp.path().join("atoms").join("skills");
    install_local_skill(&pool, &skills_root, "local-review", "review");
    install_plugin_skill(
        &pool,
        "official",
        "review-pack",
        &temp.path().join("plugins/review-pack/Review"),
        "Review",
        /*create_files*/ true,
    );
    let graph = r#"{"schemaVersion":3,"graph":{"nodes":[{"id":"start","data":{"kind":"start"}},{"id":"agent","data":{"kind":"agent","agentConfig":{"skills":[{"skillId":"Review","enabled":true}],"mcps":[]}}}],"edges":[{"source":"start","target":"agent"}]}}"#;
    let snapshot = seed_published_workflow(&pool, "wf-uppercase", graph);
    let result = inspect_workflow_skill_ambiguities(
        &skills_root,
        &pool,
        InspectWorkflowSkillAmbiguitiesRequest {
            workflow_id: "wf-uppercase".into(),
            snapshot_id: Some(snapshot.clone()),
        },
    )
    .unwrap();
    let group = &result.groups[0];
    let candidate = group
        .candidates
        .iter()
        .find(|candidate| candidate.catalog_skill_id == "plugin:official/review-pack:review")
        .unwrap();
    assert_eq!(candidate.target_reference, candidate.catalog_skill_id);
    assert_eq!(candidate.availability, SkillAvailability::Available);
    assert_eq!(group.old_references, vec!["Review".to_string()]);
    let response = rewrite_workflow_skill_references(
        &skills_root,
        &pool,
        SystemClock,
        RewriteWorkflowSkillReferencesRequest {
            workflow_id: "wf-uppercase".into(),
            expected_published_snapshot_id: snapshot,
            replacements: vec![SkillReferenceReplacement {
                old_reference: "Review".into(),
                new_reference: candidate.target_reference.clone(),
            }],
            validation: WorkflowSkillRewriteValidation::FullSkillPreflight,
        },
    )
    .unwrap();
    assert_eq!(
        response.status,
        RewriteWorkflowSkillReferencesStatus::Published
    );
    let parsed: serde_json::Value =
        serde_json::from_str(&response.snapshot.unwrap().graph).unwrap();
    assert_eq!(
        parsed["graph"]["nodes"][1]["data"]["agentConfig"]["skills"][0]["skillId"],
        "plugin:official/review-pack:review"
    );
}

#[test]
fn inspect_reports_retired_local_skill_bindings_including_disabled_and_matching_candidates() {
    let temp = TempDir::new().unwrap();
    let pool = test_pool(&temp);
    let skills_root = temp.path().join("atoms").join("skills");
    let repo = SqliteSkillRepository::new(pool.clone());

    install_local_skill(&pool, &skills_root, "uuid-old", "review");
    repo.soft_delete_skill(&SkillId::new("uuid-old"), 2)
        .unwrap();
    install_local_skill(&pool, &skills_root, "uuid-new", "review");
    install_local_skill(&pool, &skills_root, "uuid-gone", "gone");
    repo.soft_delete_skill(&SkillId::new("uuid-gone"), 3)
        .unwrap();
    install_plugin_skill(
        &pool,
        "official",
        "disabled-pack",
        &temp.path().join("plugins/disabled-pack/plugin-skill"),
        "plugin-skill",
        /*create_files*/ true,
    );
    repo.remove_plugin_skills(&PluginId::new("official", "disabled-pack").unwrap(), 4)
        .unwrap();

    let graph = r#"{
        "viewport":{"x":0,"y":0,"zoom":1},
        "nodes":[
            {"id":"start","data":{"kind":"start"}},
            {"id":"agent-1","data":{"kind":"agent","title":"First","agentConfig":{
                "skills":[{"skillId":"uuid-old","enabled":true}],
                "mcps":[]
            }}},
            {"id":"agent-2","data":{"kind":"agent","title":"Second","agentConfig":{
                "skills":[
                    {"skillId":"uuid-old","enabled":false},
                    {"skillId":"uuid-gone","enabled":true},
                    {"skillId":"plugin:official/disabled-pack:plugin-skill","enabled":true}
                ],
                "mcps":[]
            }}}
        ],
        "edges":[
            {"source":"start","target":"agent-1"},
            {"source":"agent-1","target":"agent-2"}
        ]
    }"#;
    seed_published_workflow(&pool, "wf-stale", graph);

    let result = inspect_workflow_skill_ambiguities(
        &skills_root,
        &pool,
        InspectWorkflowSkillAmbiguitiesRequest {
            workflow_id: "wf-stale".to_string(),
            snapshot_id: None,
        },
    )
    .unwrap();

    assert!(result.groups.is_empty());
    assert!(result.is_current_published);
    assert!(result.draft_matches_published);
    assert_eq!(result.stale_local_skills.len(), 2);

    let review = &result.stale_local_skills[0];
    assert_eq!(review.old_reference, "uuid-old");
    assert_eq!(review.local_skill_name, "review");
    assert_eq!(
        review
            .affected_nodes
            .iter()
            .map(|node| node.node_id.as_str())
            .collect::<Vec<_>>(),
        vec!["agent-1", "agent-2"]
    );
    let candidate = review
        .candidate
        .as_ref()
        .expect("same-name local candidate");
    assert_eq!(candidate.catalog_skill_id, "uuid-new");
    assert_eq!(candidate.target_reference, "local:review");
    assert_eq!(candidate.availability, SkillAvailability::Available);

    let gone = &result.stale_local_skills[1];
    assert_eq!(gone.old_reference, "uuid-gone");
    assert_eq!(gone.local_skill_name, "gone");
    assert_eq!(gone.affected_nodes.len(), 1);
    assert_eq!(gone.affected_nodes[0].node_id, "agent-2");
    assert!(gone.candidate.is_none());
}

#[test]
fn inspect_reports_retired_local_bindings_on_unreachable_agent_nodes() {
    let temp = TempDir::new().unwrap();
    let pool = test_pool(&temp);
    let skills_root = temp.path().join("atoms").join("skills");
    let repo = SqliteSkillRepository::new(pool.clone());

    install_local_skill(&pool, &skills_root, "uuid-old", "review");
    repo.soft_delete_skill(&SkillId::new("uuid-old"), 2)
        .unwrap();
    install_local_skill(&pool, &skills_root, "uuid-new", "review");

    install_local_skill(&pool, &skills_root, "uuid-spare", "spare");
    repo.soft_delete_skill(&SkillId::new("uuid-spare"), 3)
        .unwrap();

    let graph = r#"{
        "viewport":{"x":0,"y":0,"zoom":1},
        "nodes":[
            {"id":"start","data":{"kind":"start"}},
            {"id":"agent-1","data":{"kind":"agent","title":"Reachable","agentConfig":{
                "skills":[{"skillId":"uuid-old","enabled":true}],
                "mcps":[]
            }}},
            {"id":"agent-spare","data":{"kind":"agent","title":"Spare","agentConfig":{
                "skills":[{"skillId":"uuid-spare","enabled":false}],
                "mcps":[]
            }}}
        ],
        "edges":[
            {"source":"start","target":"agent-1"}
        ]
    }"#;
    seed_published_workflow(&pool, "wf-spare", graph);

    let result = inspect_workflow_skill_ambiguities(
        &skills_root,
        &pool,
        InspectWorkflowSkillAmbiguitiesRequest {
            workflow_id: "wf-spare".to_string(),
            snapshot_id: None,
        },
    )
    .unwrap();

    assert_eq!(result.stale_local_skills.len(), 2);
    let review = &result.stale_local_skills[0];
    assert_eq!(review.old_reference, "uuid-old");
    assert_eq!(review.local_skill_name, "review");
    assert_eq!(review.affected_nodes.len(), 1);
    assert_eq!(review.affected_nodes[0].node_id, "agent-1");
    assert!(review.candidate.is_some());

    let spare = &result.stale_local_skills[1];
    assert_eq!(spare.old_reference, "uuid-spare");
    assert_eq!(spare.local_skill_name, "spare");
    assert_eq!(spare.affected_nodes.len(), 1);
    assert_eq!(spare.affected_nodes[0].node_id, "agent-spare");
    assert_eq!(spare.affected_nodes[0].node_title, "Spare");
    assert!(spare.candidate.is_none());
}

#[test]
fn new_references_only_publishes_while_unrelated_missing_and_ambiguous_bindings_remain() {
    let temp = TempDir::new().unwrap();
    let pool = test_pool(&temp);
    let skills_root = temp.path().join("atoms").join("skills");
    install_local_skill(&pool, &skills_root, "local-review", "review");
    install_plugin_skill(
        &pool,
        "official",
        "deploy-pack",
        &temp.path().join("plugins/deploy-pack/deploy"),
        "deploy",
        /*create_files*/ true,
    );
    install_local_skill(&pool, &skills_root, "local-deploy", "deploy");
    let graph = r#"{"nodes":[{"id":"start","data":{"kind":"start"}},{"id":"agent","data":{"kind":"agent","agentConfig":{"skills":[{"skillId":"local:old","enabled":true},{"skillId":"local:missing","enabled":true},{"skillId":"deploy","enabled":true}],"mcps":[]}}}],"edges":[{"source":"start","target":"agent"}]}"#;
    let snapshot = seed_published_workflow(&pool, "wf-scope", graph);
    let result = rewrite_workflow_skill_references(
        &skills_root,
        &pool,
        SystemClock,
        RewriteWorkflowSkillReferencesRequest {
            workflow_id: "wf-scope".into(),
            expected_published_snapshot_id: snapshot,
            replacements: vec![SkillReferenceReplacement {
                old_reference: "local:old".into(),
                new_reference: "local:review".into(),
            }],
            validation: WorkflowSkillRewriteValidation::NewReferencesOnly,
        },
    )
    .unwrap();
    assert_eq!(
        result.status,
        RewriteWorkflowSkillReferencesStatus::Published
    );
    let published: serde_json::Value =
        serde_json::from_str(&result.snapshot.unwrap().graph).unwrap();
    assert_eq!(
        published["nodes"][1]["data"]["agentConfig"]["skills"],
        serde_json::json!([
            {"skillId":"local:review","enabled":true},{"skillId":"local:missing","enabled":true},{"skillId":"deploy","enabled":true}
        ])
    );
}

#[test]
fn full_skill_preflight_rejects_rewrite_when_another_missing_skill_remains() {
    let temp = TempDir::new().unwrap();
    let pool = test_pool(&temp);
    let skills_root = temp.path().join("atoms").join("skills");
    install_local_skill(&pool, &skills_root, "local-review", "review");
    let graph = r#"{"nodes":[{"id":"start","data":{"kind":"start"}},{"id":"agent","data":{"kind":"agent","agentConfig":{"skills":[{"skillId":"local:old","enabled":true},{"skillId":"local:missing","enabled":true}],"mcps":[]}}}],"edges":[{"source":"start","target":"agent"}]}"#;
    let snapshot = seed_published_workflow(&pool, "wf-preflight", graph);
    let result = rewrite_workflow_skill_references(
        &skills_root,
        &pool,
        SystemClock,
        RewriteWorkflowSkillReferencesRequest {
            workflow_id: "wf-preflight".into(),
            expected_published_snapshot_id: snapshot,
            replacements: vec![SkillReferenceReplacement {
                old_reference: "local:old".into(),
                new_reference: "local:review".into(),
            }],
            validation: WorkflowSkillRewriteValidation::FullSkillPreflight,
        },
    )
    .unwrap();
    assert_eq!(
        result.status,
        RewriteWorkflowSkillReferencesStatus::PreflightFailed
    );
    assert_eq!(
        result.error_code.as_deref(),
        Some("workflow_skill_not_found")
    );
    assert!(result.snapshot.is_none());
}
