use super::{
    Fixture, ResumeRollbackMode, RollbackBackupFailureReason, WorkflowNodeRunId, WorkflowRunId,
    checkpoint, inline_script_graph, run_test,
};
use pretty_assertions::assert_eq;
use serde_json::json;

#[derive(Clone, Copy)]
enum AttributePlan {
    HistoricalLossyRule,
    ActualLossyRule,
    RepeatedAttribute,
    SeparateAncestors,
}

/// Starts the public workflow and waits until both script nodes can supply rollback steps.
async fn two_failed_scripts() -> Fixture {
    let mut graph: serde_json::Value = serde_json::from_str(&inline_script_graph(
        "javascript",
        "async function main() { await new Promise(resolve => setTimeout(resolve, 100)); throw new Error('failed'); }",
        /*working_dir*/ None,
        json!({}),
        /*timeout_ms*/ 60000,
        /*retry_enabled*/ false,
    )).unwrap();
    let mut second = graph["nodes"][1].clone();
    second["id"] = json!("s2");
    graph["nodes"].as_array_mut().unwrap().push(second);
    graph["edges"].as_array_mut().unwrap().extend([
        json!({"source":"start","target":"s2"}),
        json!({"source":"s2","target":"out"}),
    ]);
    let f = Fixture::with_graph(&graph.to_string()).await;
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            if f.detail()
                .nodes
                .iter()
                .filter(|node| {
                    matches!(node.node_id.as_str(), "s1" | "s2")
                        && matches!(
                            node.status,
                            ora_contracts::WorkflowNodeStatus::Failed
                                | ora_contracts::WorkflowNodeStatus::Cancelled
                        )
                })
                .count()
                == 2
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    f
}

/// Records the later node's exact checkpoint and changed paths so the plan is ordered s2, s1.
fn record_later(f: &Fixture, oid: &str, paths: &[&str]) {
    let conn = rusqlite::Connection::open(f.temp.path().join("ora.sqlite3")).unwrap();
    let changes = paths
        .iter()
        .map(|path| json!({"path":path,"additions":1,"deletions":1}))
        .collect::<Vec<_>>();
    assert_eq!(conn.execute("UPDATE workflow_node_runs SET started_at=10 WHERE run_id=?1 AND node_id='s1' AND is_deleted=0",[&f.id]).unwrap(),1);
    assert_eq!(conn.execute("UPDATE workflow_node_runs SET started_at=20,payload=json_set(COALESCE(payload,'{}'),'$.checkpoint',?2,'$.file_changes',json(?3)) WHERE run_id=?1 AND node_id='s2' AND is_deleted=0",rusqlite::params![f.id,oid,serde_json::to_string(&changes).unwrap()]).unwrap(),1);
}

/// Only the actual attribute write changes checkout semantics, even when another
/// recorded node checkpoint contains different rules for the same path.
#[test]
fn node_files_checks_only_attribute_contexts_reached_by_rollback() {
    run_test(async {
        for plan in [
            AttributePlan::HistoricalLossyRule,
            AttributePlan::ActualLossyRule,
            AttributePlan::RepeatedAttribute,
            AttributePlan::SeparateAncestors,
        ] {
            let mut f = two_failed_scripts().await;

            let attrs = f.root.join(".gitattributes");
            let file = f.root.join("README.md");
            let nested_attrs = f.root.join("nested").join(".gitattributes");
            let lossy = b"README.md text eol=crlf\n";
            let safe = b"# no conversion\n";
            let current = b"# current attributes\n";
            if matches!(plan, AttributePlan::SeparateAncestors) {
                std::fs::create_dir(f.root.join("nested")).unwrap();
                std::fs::write(&nested_attrs, current).unwrap();
            }
            // The earlier checkpoint is the source of the actual attribute write.
            std::fs::write(
                &attrs,
                if matches!(plan, AttributePlan::ActualLossyRule) {
                    lossy.as_slice()
                } else {
                    safe.as_slice()
                },
            )
            .unwrap();
            f.origin = checkpoint::take_checkpoint(
                &f.root,
                &WorkflowRunId::new(&f.id),
                "s1",
                &WorkflowNodeRunId::new("actual-attributes"),
            )
            .commit_oid
            .unwrap();
            f.record_changes(&[".gitattributes"]);

            // The later checkpoint supplies ordinary files and only selected attribute entries.
            std::fs::write(
                &attrs,
                match plan {
                    AttributePlan::ActualLossyRule => safe.as_slice(),
                    AttributePlan::SeparateAncestors => current.as_slice(),
                    AttributePlan::HistoricalLossyRule | AttributePlan::RepeatedAttribute => {
                        lossy.as_slice()
                    }
                },
            )
            .unwrap();
            if matches!(plan, AttributePlan::SeparateAncestors) {
                std::fs::write(&nested_attrs, safe).unwrap();
            }
            std::fs::write(&file, b"node checkpoint\n").unwrap();
            let later = checkpoint::take_checkpoint(
                &f.root,
                &WorkflowRunId::new(&f.id),
                "s2",
                &WorkflowNodeRunId::new("ordinary-files"),
            )
            .commit_oid
            .unwrap();
            let mut changes = vec!["AAA.bin", "README.md"];
            if matches!(plan, AttributePlan::RepeatedAttribute) {
                changes.push(".gitattributes");
            }
            if matches!(plan, AttributePlan::SeparateAncestors) {
                changes.push("nested/.gitattributes");
            }
            record_later(&f, &later, &changes);

            std::fs::write(&attrs, current).unwrap();
            if matches!(plan, AttributePlan::SeparateAncestors) {
                std::fs::write(&nested_attrs, current).unwrap();
            }
            std::fs::write(&file, b"original user bytes\n").unwrap();
            std::fs::write(f.root.join("AAA.bin"), [0, 255, 1]).unwrap();
            if !f.supports_attribute_source() && !matches!(plan, AttributePlan::RepeatedAttribute) {
                let attribute = if matches!(plan, AttributePlan::SeparateAncestors) {
                    "nested/.gitattributes"
                } else {
                    ".gitattributes"
                };
                f.assert_unsupported_attributes(
                    ResumeRollbackMode::NodeFiles,
                    attribute,
                    &[
                        ".gitattributes",
                        "nested/.gitattributes",
                        "README.md",
                        "AAA.bin",
                    ],
                );
                continue;
            }
            if matches!(plan, AttributePlan::SeparateAncestors) {
                f.assert_refused(
                    ResumeRollbackMode::NodeFiles,
                    "nested/.gitattributes",
                    RollbackBackupFailureReason::AttributeContext,
                );
                assert_eq!(std::fs::read(&attrs).unwrap(), current);
                assert_eq!(std::fs::read(&file).unwrap(), b"original user bytes\n");
            } else if matches!(plan, AttributePlan::RepeatedAttribute) {
                f.assert_refused(
                    ResumeRollbackMode::NodeFiles,
                    ".gitattributes",
                    RollbackBackupFailureReason::AttributeContext,
                );
                assert_eq!(std::fs::read(&file).unwrap(), b"original user bytes\n");
            } else if matches!(plan, AttributePlan::ActualLossyRule) {
                f.assert_refused(
                    ResumeRollbackMode::NodeFiles,
                    "README.md",
                    RollbackBackupFailureReason::TransformedBytes,
                );
                assert_eq!(std::fs::read(&attrs).unwrap(), b"# current attributes\n");
            } else {
                let index = std::fs::read(f.root.join(".git/index")).unwrap();
                let result = f.resume(ResumeRollbackMode::NodeFiles).unwrap();
                assert!(result.pre_rollback_checkpoint.is_some());
                assert_eq!(std::fs::read(&attrs).unwrap(), safe);
                assert_eq!(std::fs::read(&file).unwrap(), b"node checkpoint\n");
                assert!(!f.root.join("AAA.bin").exists());
                assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
            }
        }
    });
}

/// Repeated attribute entries still require the existing conservative rejection, even when
/// the first occurrence alone would qualify as an absent-path no-op.
#[test]
fn node_files_rejects_repeated_absent_attribute_paths() {
    run_test(async {
        let f = two_failed_scripts().await;
        f.record_changes(&[".gitattributes"]);
        record_later(&f, &f.origin, &["README.md", ".gitattributes"]);
        let file = f.root.join("README.md");
        std::fs::write(&file, b"original user bytes\n").unwrap();
        let before = f.detail();
        let index = std::fs::read(f.root.join(".git/index")).unwrap();
        let error = f.resume(ResumeRollbackMode::NodeFiles).unwrap_err();
        assert!(
            matches!(error.public_error(), ora_contracts::PublicError::InternalError(params)
                if params.unbacked_path.as_deref() == Some(".gitattributes")
                && params.unbacked_reason == Some(RollbackBackupFailureReason::AttributeContext)
                && params.pre_rollback_checkpoint.is_none()),
            "{error:?}"
        );
        assert!(!f.root.join(".gitattributes").exists());
        assert_eq!(std::fs::read(&file).unwrap(), b"original user bytes\n");
        assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
        assert_eq!(f.detail(), before);
    });
}

/// A selected attribute deletion can expose a staged rule. A nested attribute
/// change can independently create a mixed context after a partial rollback.
#[test]
fn node_files_refuses_unverified_ancestor_combinations_and_index_fallback() {
    run_test(async {
        let f = Fixture::new().await;
        let root_attrs = f.root.join(".gitattributes");
        std::fs::write(&root_attrs, b"# root rules\n").unwrap();
        std::fs::write(f.root.join("AAA.bin"), [0, 255, 1]).unwrap();
        f.git(&["add", ".gitattributes"]);
        f.record_changes(&["AAA.bin", ".gitattributes", "README.md"]);
        if !f.supports_attribute_source() {
            f.assert_unsupported_attributes(
                ResumeRollbackMode::NodeFiles,
                ".gitattributes",
                &[".gitattributes", "README.md", "AAA.bin"],
            );
            return;
        }
        f.assert_refused(
            ResumeRollbackMode::NodeFiles,
            ".gitattributes",
            RollbackBackupFailureReason::AttributeContext,
        );

        f.git(&["rm", "--cached", ".gitattributes"]);
        std::fs::create_dir(f.root.join("nested")).unwrap();
        let nested_attrs = f.root.join("nested").join(".gitattributes");
        let nested_file = f.root.join("nested").join("file.txt");
        std::fs::write(&nested_attrs, b"# nested rules\n").unwrap();
        std::fs::write(&nested_file, b"nested user bytes\n").unwrap();
        f.record_changes(&[
            "AAA.bin",
            ".gitattributes",
            "nested/.gitattributes",
            "nested/file.txt",
        ]);
        f.assert_refused(
            ResumeRollbackMode::NodeFiles,
            "nested/.gitattributes",
            RollbackBackupFailureReason::AttributeContext,
        );
        assert_eq!(std::fs::read(&root_attrs).unwrap(), b"# root rules\n");
        assert_eq!(std::fs::read(&nested_file).unwrap(), b"nested user bytes\n");
    });
}

/// Attribute writes in sibling directories have independent governing contexts.
#[test]
fn node_files_accepts_independent_attribute_writes_in_different_steps() {
    run_test(async {
        let mut f = two_failed_scripts().await;
        let first = f.root.join("first");
        let second = f.root.join("second");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        let first_attrs = first.join(".gitattributes");
        let second_attrs = second.join(".gitattributes");
        let first_file = first.join("file.txt");
        let second_file = second.join("file.txt");
        let safe = b"# no conversion\n";
        let historical = b"file.txt text eol=crlf\n";
        let current = b"# current rules\n";
        std::fs::write(&first_attrs, safe).unwrap();
        std::fs::write(&second_attrs, historical).unwrap();
        std::fs::write(&first_file, b"first checkpoint\n").unwrap();
        std::fs::write(&second_file, b"unused second checkpoint\n").unwrap();
        f.origin = checkpoint::take_checkpoint(
            &f.root,
            &WorkflowRunId::new(&f.id),
            "s1",
            &WorkflowNodeRunId::new("first-directory"),
        )
        .commit_oid
        .unwrap();
        f.record_changes(&["first/.gitattributes", "first/file.txt"]);

        std::fs::write(&first_attrs, historical).unwrap();
        std::fs::write(&second_attrs, safe).unwrap();
        std::fs::write(&second_file, b"second checkpoint\n").unwrap();
        let later = checkpoint::take_checkpoint(
            &f.root,
            &WorkflowRunId::new(&f.id),
            "s2",
            &WorkflowNodeRunId::new("second-directory"),
        )
        .commit_oid
        .unwrap();
        record_later(&f, &later, &["second/.gitattributes", "second/file.txt"]);

        std::fs::write(&first_attrs, current).unwrap();
        std::fs::write(&second_attrs, current).unwrap();
        std::fs::write(&first_file, b"first user bytes\n").unwrap();
        std::fs::write(&second_file, b"second user bytes\n").unwrap();
        if !f.supports_attribute_source() {
            f.assert_unsupported_attributes(
                ResumeRollbackMode::NodeFiles,
                "second/.gitattributes",
                &[
                    "first/.gitattributes",
                    "second/.gitattributes",
                    "first/file.txt",
                    "second/file.txt",
                ],
            );
            return;
        }
        let index = std::fs::read(f.root.join(".git/index")).unwrap();
        let result = f.resume(ResumeRollbackMode::NodeFiles).unwrap();
        assert!(result.pre_rollback_checkpoint.is_some());
        assert_eq!(std::fs::read(&first_attrs).unwrap(), safe);
        assert_eq!(std::fs::read(&second_attrs).unwrap(), safe);
        assert_eq!(std::fs::read(&first_file).unwrap(), b"first checkpoint\n");
        assert_eq!(std::fs::read(&second_file).unwrap(), b"second checkpoint\n");
        assert_eq!(std::fs::read(f.root.join(".git/index")).unwrap(), index);
    });
}
