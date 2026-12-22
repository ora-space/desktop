//! Joint marketplace document and user workflow persistence regression through the production APIs.

use super::{
    SECOND_WORKFLOW_DOCUMENT, WORKFLOW_DOCUMENT, build_workflow_artifact, pack_test_plugins,
    publish_listing, stage_marketplace_checkout, test_pool, trace_guard, workflow_listing,
};
use crate::clock::SystemClock;
use crate::workflow::WorkflowApi;
use ora_contracts::{
    CreateWorkflowRequest, DeleteWorkflowRequest, GetVersionRequest, GetWorkflowRequest,
    GetWorkflowResponse, InstallPluginRequest, ListInstalledPluginsRequest, ListVersionsRequest,
    ListWorkflowsRequest, MarketplaceWorkflowOutcome, PluginDataDisposition,
    PublishWorkflowRequest, RetryWorkflowImportRequest, SyncAvailablePluginsRequest,
    UninstallPluginRequest, UpdateDraftRequest, UpdatePluginRequest, UpdateWorkflowRequest,
    WorkflowSnapshot,
};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

const IDENTIFIER: &str = "ora-space.lifecycle-workflow";
const PLUGIN_ID: &str = "official/ora-space.lifecycle-workflow";

/// Reads the current user draft, published pointer, and every published version's full graph.
fn workflow_state(
    workflows: &WorkflowApi,
    workflow_id: &str,
) -> (GetWorkflowResponse, Vec<WorkflowSnapshot>) {
    let detail = workflows
        .get(GetWorkflowRequest {
            workflow_id: workflow_id.into(),
        })
        .expect("load the workflow");
    let versions = workflows
        .list_versions(ListVersionsRequest {
            workflow_id: workflow_id.into(),
        })
        .expect("list published versions")
        .versions
        .into_iter()
        .map(|version| {
            workflows
                .get_version(GetVersionRequest {
                    workflow_id: workflow_id.into(),
                    version: version.version,
                })
                .expect("load historical snapshot")
                .snapshot
        })
        .collect();
    (detail, versions)
}

/// A user's edited copy survives upgrade and uninstall; a copy deleted while uninstalled can
/// recover across reopen and name conflict without duplicating the surviving copy or blocker.
#[tokio::test]
async fn workflow_import_lifecycle_recovers_deleted_copy_after_uninstall_and_reopen() {
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data directory");
    let root = data_dir.path();
    let pool = test_pool(root);
    let (plugins, host) = pack_test_plugins(root, &pool);
    let third_document = SECOND_WORKFLOW_DOCUMENT.replace("发布流程", "独立恢复流程");
    let (v1, sha_v1) = build_workflow_artifact(
        root,
        IDENTIFIER,
        "0.1.0",
        &[
            ("1.0.0.json", WORKFLOW_DOCUMENT),
            ("2.0.0.json", SECOND_WORKFLOW_DOCUMENT),
            ("3.0.0.json", &third_document),
        ],
    );
    stage_marketplace_checkout(
        root,
        &[(IDENTIFIER, workflow_listing(IDENTIFIER, "0.1.0", &sha_v1))],
    );
    host.use_local_marketplace_release(PLUGIN_ID, v1);
    let installed = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.into(),
        })
        .await
        .expect("install the three documents");
    assert!(matches!(
        installed.workflows.as_slice(),
        [
            MarketplaceWorkflowOutcome::Imported { .. },
            MarketplaceWorkflowOutcome::Imported { .. },
            MarketplaceWorkflowOutcome::Imported { .. }
        ]
    ));

    let workflows = WorkflowApi::new(pool.clone(), SystemClock);
    let copies = workflows
        .list(ListWorkflowsRequest {})
        .expect("list imported copies")
        .workflows;
    assert_eq!(copies.len(), 3);
    let survivor = copies
        .iter()
        .find(|item| item.name == "导入流程")
        .expect("first copy");
    let deleted = copies
        .iter()
        .find(|item| item.name == "发布流程")
        .expect("second copy");
    assert_eq!(survivor.source_plugin_id.as_deref(), Some(PLUGIN_ID));
    assert_eq!(deleted.source_plugin_id.as_deref(), Some(PLUGIN_ID));
    let survivor_id = survivor.id.clone();
    let deleted_id = deleted.id.clone();
    let free_deleted_id = copies
        .iter()
        .find(|item| item.name == "独立恢复流程")
        .expect("third copy")
        .id
        .clone();
    workflows
        .update(UpdateWorkflowRequest {
            workflow_id: survivor_id.clone(),
            name: "用户修改流程".into(),
        })
        .expect("rename user's copy");
    workflows
        .update_draft(UpdateDraftRequest {
            workflow_id: survivor_id.clone(),
            graph: WORKFLOW_DOCUMENT.replace("\"zoom\":1", "\"zoom\":1.5"),
        })
        .expect("edit the imported draft");
    workflows
        .publish(PublishWorkflowRequest {
            workflow_id: survivor_id.clone(),
            version: Some("3.0.0".into()),
        })
        .expect("publish the user's version");
    workflows
        .update_draft(UpdateDraftRequest {
            workflow_id: survivor_id.clone(),
            graph: WORKFLOW_DOCUMENT.replace("\"zoom\":1", "\"zoom\":3"),
        })
        .expect("edit the new unsaved draft");
    let before = workflow_state(&workflows, &survivor_id);
    assert_eq!(before.1.len(), 2);

    let changed = WORKFLOW_DOCUMENT.replace("\"zoom\":1", "\"zoom\":2");
    let (v2, sha_v2) = build_workflow_artifact(
        root,
        IDENTIFIER,
        "0.2.0",
        &[
            ("1.0.0.json", &changed),
            ("2.0.0.json", SECOND_WORKFLOW_DOCUMENT),
            ("3.0.0.json", &third_document),
        ],
    );
    publish_listing(
        root,
        IDENTIFIER,
        &workflow_listing(IDENTIFIER, "0.2.0", &sha_v2),
        "publish workflow upgrade",
    );
    plugins
        .sync_available(SyncAvailablePluginsRequest {})
        .expect("sync upgrade");
    host.use_local_marketplace_release(PLUGIN_ID, v2.clone());
    let upgraded = plugins
        .update(UpdatePluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.into(),
        })
        .await
        .expect("upgrade installed package");
    assert!(matches!(
        upgraded.workflows.as_slice(),
        [
            MarketplaceWorkflowOutcome::SkippedProcessed { .. },
            MarketplaceWorkflowOutcome::SkippedProcessed { .. },
            MarketplaceWorkflowOutcome::SkippedProcessed { .. }
        ]
    ));
    assert_eq!(workflow_state(&workflows, &survivor_id), before);

    plugins
        .uninstall(UninstallPluginRequest {
            plugin_id: PLUGIN_ID.into(),
            data_disposition: PluginDataDisposition::Retain,
            hook_execution_acknowledged: false,
        })
        .await
        .expect("uninstall source package");
    assert_eq!(workflow_state(&workflows, &survivor_id), before);
    workflows
        .get(GetWorkflowRequest {
            workflow_id: deleted_id.clone(),
        })
        .expect("second copy survives source uninstall");
    workflows
        .delete(DeleteWorkflowRequest {
            workflow_id: deleted_id.clone(),
        })
        .expect("delete the copy only after source uninstall");
    workflows
        .delete(DeleteWorkflowRequest {
            workflow_id: free_deleted_id.clone(),
        })
        .expect("delete another copy after uninstall");
    let blocker = workflows
        .create(CreateWorkflowRequest {
            name: "发布流程".into(),
            graph: None,
            source_workflow_id: None,
        })
        .expect("create an independent same-name workflow");
    let blocker_id = blocker.workflow.id;
    let blocker_before = workflow_state(&workflows, &blocker_id);
    drop(workflows);
    drop(plugins);
    drop(host);
    drop(pool);

    // Reopen the persistent database and the plugin host instead of reusing either instance.
    let pool = test_pool(root);
    let (plugins, host) = pack_test_plugins(root, &pool);
    let workflows = WorkflowApi::new(pool.clone(), SystemClock);
    assert_eq!(workflow_state(&workflows, &survivor_id), before);
    let listed = workflows
        .list(ListWorkflowsRequest {})
        .expect("list persisted copies")
        .workflows;
    assert_eq!(listed.len(), 2);
    assert!(
        listed
            .iter()
            .any(|item| item.id == survivor_id
                && item.source_plugin_id.as_deref() == Some(PLUGIN_ID))
    );
    assert!(
        listed
            .iter()
            .any(|item| item.id == blocker_id && item.source_plugin_id.is_none())
    );
    host.use_local_marketplace_release(PLUGIN_ID, v2);
    let reinstalled = plugins
        .install(InstallPluginRequest {
            hook_execution_acknowledged: false,
            plugin_id: PLUGIN_ID.into(),
        })
        .await
        .expect("reinstall with the same name occupied");
    assert!(
        matches!(reinstalled.workflows.as_slice(), [MarketplaceWorkflowOutcome::SkippedProcessed { source_file: first, .. }, MarketplaceWorkflowOutcome::SkippedConflict { source_file: second, name, known_conflict: false, .. }, MarketplaceWorkflowOutcome::Imported { source_file: third, name: restored, .. }] if first == "assets/workflows/1.0.0.json" && second == "assets/workflows/2.0.0.json" && name == "发布流程" && third == "assets/workflows/3.0.0.json" && restored == "独立恢复流程"),
        "{:?}",
        reinstalled.workflows
    );
    assert_eq!(workflow_state(&workflows, &survivor_id), before);
    let after_reinstall = workflows
        .list(ListWorkflowsRequest {})
        .expect("list after reinstall")
        .workflows;
    assert_eq!(after_reinstall.len(), 3);
    let restored = after_reinstall
        .iter()
        .find(|item| item.name == "独立恢复流程")
        .expect("unoccupied deleted document is recovered immediately");
    assert_ne!(restored.id, free_deleted_id);
    assert_eq!(restored.source_plugin_id.as_deref(), Some(PLUGIN_ID));
    let restored_id = restored.id.clone();
    assert!(
        matches!(&reinstalled.workflows[2], MarketplaceWorkflowOutcome::Imported { workflow_id, .. } if workflow_id == &restored_id)
    );
    assert!(
        plugins
            .list_installed(ListInstalledPluginsRequest {})
            .expect("list packages")
            .plugins
            .iter()
            .any(|item| item.id == PLUGIN_ID)
    );
    assert_eq!(workflow_state(&workflows, &blocker_id), blocker_before);
    drop(workflows);
    drop(plugins);
    drop(host);
    drop(pool);

    let pool = test_pool(root);
    let (plugins, _host) = pack_test_plugins(root, &pool);
    let workflows = WorkflowApi::new(pool.clone(), SystemClock);
    let still_blocked = plugins
        .retry_workflow_import(RetryWorkflowImportRequest {
            plugin_id: PLUGIN_ID.into(),
        })
        .expect("retry while the name is still occupied after reopen");
    assert_eq!(
        still_blocked.workflows.get(1),
        Some(&MarketplaceWorkflowOutcome::SkippedConflict {
            plugin_id: PLUGIN_ID.into(),
            source_file: "assets/workflows/2.0.0.json".into(),
            name: "发布流程".into(),
            known_conflict: true,
        })
    );
    assert_eq!(workflow_state(&workflows, &blocker_id), blocker_before);
    workflows
        .update(UpdateWorkflowRequest {
            workflow_id: blocker_id.clone(),
            name: "用户冲突流程".into(),
        })
        .expect("free the document's name");
    let renamed_blocker = workflows
        .get(GetWorkflowRequest {
            workflow_id: blocker_id.clone(),
        })
        .expect("read renamed blocker");
    assert_eq!(renamed_blocker.draft, blocker_before.0.draft);
    let retried = plugins
        .retry_workflow_import(RetryWorkflowImportRequest {
            plugin_id: PLUGIN_ID.into(),
        })
        .expect("retry the persisted conflict after reopen");
    assert!(
        matches!(retried.workflows.as_slice(), [MarketplaceWorkflowOutcome::SkippedProcessed { .. }, MarketplaceWorkflowOutcome::Imported { source_file, name, .. }, MarketplaceWorkflowOutcome::SkippedProcessed { .. }] if source_file == "assets/workflows/2.0.0.json" && name == "发布流程"),
        "{:?}",
        retried.workflows
    );
    let listed = workflows
        .list(ListWorkflowsRequest {})
        .expect("list recovered copies")
        .workflows;
    assert_eq!(listed.len(), 4);
    assert!(
        listed
            .iter()
            .any(|item| item.id == restored_id
                && item.source_plugin_id.as_deref() == Some(PLUGIN_ID))
    );
    let recovered = listed
        .iter()
        .find(|item| item.name == "发布流程")
        .expect("recovered document");
    assert_ne!(recovered.id, deleted_id);
    assert_eq!(recovered.namespace, "local");
    assert_eq!(recovered.published_version.as_deref(), Some("2.0.0"));
    let (recovered_detail, history) = workflow_state(&workflows, &recovered.id);
    assert_eq!(recovered_detail.draft.graph, SECOND_WORKFLOW_DOCUMENT);
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].graph, SECOND_WORKFLOW_DOCUMENT);
    assert_eq!(recovered_detail.published, Some(history[0].clone()));
    assert_eq!(
        retried.workflows[1],
        MarketplaceWorkflowOutcome::Imported {
            plugin_id: PLUGIN_ID.into(),
            source_file: "assets/workflows/2.0.0.json".into(),
            workflow_id: recovered.id.clone(),
            name: recovered.name.clone(),
            version: "2.0.0".into(),
        }
    );
    assert_eq!(recovered.source_plugin_id.as_deref(), Some(PLUGIN_ID));
    assert_eq!(
        workflows
            .get(GetWorkflowRequest {
                workflow_id: blocker_id
            })
            .expect("blocker survives"),
        renamed_blocker
    );
    assert_eq!(workflow_state(&workflows, &survivor_id), before);
    let retry_again = plugins
        .retry_workflow_import(RetryWorkflowImportRequest {
            plugin_id: PLUGIN_ID.into(),
        })
        .expect("retry already delivered copies");
    assert!(matches!(
        retry_again.workflows.as_slice(),
        [
            MarketplaceWorkflowOutcome::SkippedProcessed { .. },
            MarketplaceWorkflowOutcome::SkippedProcessed { .. },
            MarketplaceWorkflowOutcome::SkippedProcessed { .. }
        ]
    ));
    assert_eq!(
        workflows
            .list(ListWorkflowsRequest {})
            .expect("list after repeated retry")
            .workflows,
        listed
    );
}

/// Equal identifiers and package-relative paths in two marketplace namespaces keep independent
/// source records, so reinstalling either package cannot suppress or recreate the other's copy.
#[tokio::test]
async fn workflow_import_lifecycle_isolates_same_path_across_marketplace_namespaces() {
    use ora_contracts::AddMarketplaceSourceRequest;
    use ora_domain::PluginNamespace;
    use ora_plugin_registry::RegistrySource;
    use std::fs;

    const OTHER_URL: &str = "https://github.com/acme/workflow-marketplace";
    const DOCUMENT_PATH: &str = "assets/workflows/1.0.0.json";
    let _trace = trace_guard();
    let data_dir = TempDir::new().expect("data directory");
    let root = data_dir.path();
    let pool = test_pool(root);
    let (plugins, host) = pack_test_plugins(root, &pool);
    let (official_artifact, official_sha) = build_workflow_artifact(
        root,
        IDENTIFIER,
        "0.1.0",
        &[("1.0.0.json", WORKFLOW_DOCUMENT)],
    );
    stage_marketplace_checkout(
        root,
        &[(
            IDENTIFIER,
            workflow_listing(IDENTIFIER, "0.1.0", &official_sha),
        )],
    );
    let other_root = root.join("other-marketplace");
    let (other_artifact, other_sha) = build_workflow_artifact(
        &other_root,
        IDENTIFIER,
        "0.1.0",
        &[("1.0.0.json", SECOND_WORKFLOW_DOCUMENT)],
    );
    stage_marketplace_checkout(
        &other_root,
        &[(
            IDENTIFIER,
            workflow_listing(IDENTIFIER, "0.1.0", &other_sha),
        )],
    );
    plugins
        .add_source(AddMarketplaceSourceRequest {
            url: OTHER_URL.into(),
            branch: "main".into(),
            use_proxy: false,
        })
        .expect("configure the second marketplace source");
    let namespace = PluginNamespace::derive_from_canonical_url(OTHER_URL);
    let other_plugin_id = format!("{namespace}/{IDENTIFIER}");
    let source = RegistrySource::try_from_git(
        OTHER_URL,
        namespace,
        "main",
        &root.join("plugins").join("sources"),
    )
    .expect("derive the second source checkout");
    let checkout = source.checkout_dir();
    fs::create_dir_all(checkout.parent().expect("checkout parent")).expect("create parent");
    super::run_git(
        &other_root.join("marketplace-origin"),
        &other_root.join("gitconfig"),
        &[
            "clone",
            "--branch",
            "main",
            ".",
            &checkout.to_string_lossy(),
        ],
    );
    host.use_local_marketplace_release(PLUGIN_ID, official_artifact);
    host.use_local_marketplace_release(&other_plugin_id, other_artifact.clone());
    let workflows = WorkflowApi::new(pool.clone(), SystemClock);
    for (plugin_id, name) in [
        (PLUGIN_ID, "导入流程"),
        (other_plugin_id.as_str(), "发布流程"),
    ] {
        let installed = plugins
            .install(InstallPluginRequest {
                plugin_id: plugin_id.into(),
                hook_execution_acknowledged: false,
            })
            .await
            .expect("install source-specific document");
        assert!(matches!(
            installed.workflows.as_slice(),
            [MarketplaceWorkflowOutcome::Imported { plugin_id: actual, source_file, name: actual_name, .. }]
                if actual == plugin_id && source_file == DOCUMENT_PATH && actual_name == name
        ));
    }
    let listed = workflows
        .list(ListWorkflowsRequest {})
        .expect("list copies")
        .workflows;
    assert_eq!(listed.len(), 2);
    let official = listed
        .iter()
        .find(|item| item.name == "导入流程")
        .expect("official copy");
    let other = listed
        .iter()
        .find(|item| item.name == "发布流程")
        .expect("other copy");
    assert_eq!(official.source_plugin_id.as_deref(), Some(PLUGIN_ID));
    assert_eq!(
        other.source_plugin_id.as_deref(),
        Some(other_plugin_id.as_str())
    );
    let official_before = workflow_state(&workflows, &official.id);
    plugins
        .uninstall(UninstallPluginRequest {
            plugin_id: other_plugin_id.clone(),
            data_disposition: PluginDataDisposition::Retain,
            hook_execution_acknowledged: false,
        })
        .await
        .expect("uninstall only the second source");
    workflows
        .delete(DeleteWorkflowRequest {
            workflow_id: other.id.clone(),
        })
        .expect("delete only the second source's copy");
    host.use_local_marketplace_release(&other_plugin_id, other_artifact);
    let reinstalled = plugins
        .install(InstallPluginRequest {
            plugin_id: other_plugin_id.clone(),
            hook_execution_acknowledged: false,
        })
        .await
        .expect("reinstall only the second source");
    assert!(matches!(
        reinstalled.workflows.as_slice(),
        [MarketplaceWorkflowOutcome::Imported { plugin_id, source_file, workflow_id, .. }]
            if plugin_id == &other_plugin_id && source_file == DOCUMENT_PATH && workflow_id != &other.id
    ));
    assert_eq!(workflow_state(&workflows, &official.id), official_before);
    let listed = workflows
        .list(ListWorkflowsRequest {})
        .expect("list after reinstall")
        .workflows;
    assert_eq!(listed.len(), 2);
    assert!(
        listed
            .iter()
            .any(|item| item.id == official.id
                && item.source_plugin_id.as_deref() == Some(PLUGIN_ID))
    );
    let restored = listed
        .iter()
        .find(|item| {
            item.id != other.id
                && item.name == other.name
                && item.source_plugin_id.as_deref() == Some(other_plugin_id.as_str())
        })
        .expect("find the restored copy from the second source");
    assert!(matches!(
        reinstalled.workflows.as_slice(),
        [MarketplaceWorkflowOutcome::Imported { workflow_id, .. }]
            if workflow_id == &restored.id
    ));
    for plugin_id in [PLUGIN_ID, other_plugin_id.as_str()] {
        let retry = plugins
            .retry_workflow_import(RetryWorkflowImportRequest {
                plugin_id: plugin_id.into(),
            })
            .expect("retry both sources");
        assert_eq!(
            retry.workflows,
            vec![MarketplaceWorkflowOutcome::SkippedProcessed {
                plugin_id: plugin_id.into(),
                source_file: DOCUMENT_PATH.into()
            }]
        );
    }
    assert_eq!(
        workflows
            .list(ListWorkflowsRequest {})
            .expect("list after retries")
            .workflows,
        listed
    );
}
