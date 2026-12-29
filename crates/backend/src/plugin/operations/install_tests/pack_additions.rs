//! Exercise marketplace additions through the cached index, real journal and install endpoint.
use super::*;
use ora_contracts::{ListAvailablePluginsRequest, PluginUpdateStatus};
use ora_plugin_registry::RegistryIndex;
use pretty_assertions::assert_eq;

/// Publish an unchanged pack version with a different membership, including hidden members.
fn publish(root: &Path, host: &PluginApi, members: &str) {
    let fixture = stage_pack_fixture(root, members);
    for (name, artifact) in fixture.member_artifacts {
        host.use_local_marketplace_release(&format!("official/{name}"), artifact);
    }
    let source = host
        .registry_sources()
        .unwrap()
        .into_iter()
        .find(|source| source.namespace().as_str() == "official")
        .unwrap();
    fs::create_dir_all(host.registry_index_path.parent().unwrap()).unwrap();
    RegistryIndex::build_all(&[&source], 1)
        .index()
        .write(&host.registry_index_path)
        .unwrap();
}

/// Read the public listing again after every change to installed agents or members.
fn offers_update(plugins: &Plugins) -> bool {
    let response = plugins
        .list_available(ListAvailablePluginsRequest {})
        .unwrap();
    response
        .plugins
        .iter()
        .find(|plugin| plugin.id == PACK_ID)
        .unwrap()
        .update_status
        == PluginUpdateStatus::UpdateAvailable
}

/// The UI's update action uses the same idempotent installer as an initial pack install.
async fn install(plugins: &Plugins) {
    let response = plugins
        .install(InstallPluginRequest {
            plugin_id: PACK_ID.into(),
            hook_execution_acknowledged: false,
        })
        .await
        .unwrap();
    assert!(matches!(
        response.outcome,
        InstallOutcome::PackInstalled { failed: None, .. }
    ));
}

/// Unmatched members stay silent until their Agent appears, then disappear from updates on success.
#[tokio::test]
async fn additions_follow_agent_preflight_and_survive_restart() {
    let _trace = trace_guard();
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let pool = test_pool(root);
    let (plugins, host) = pack_test_plugins(root, &pool);
    let base = member_table(VISIBLE_MEMBER);
    publish(root, &host, &base);
    assert!(!offers_update(&plugins));
    install(&plugins).await;
    let expanded = format!(
        "{base}{}",
        member_table_with_agents(HIDDEN_MEMBER, r#""official/ora-space.codex""#)
    );
    publish(root, &host, &expanded);
    assert!(!offers_update(&plugins));
    stage_codex_agent(root);
    assert!(offers_update(&plugins));
    install(&plugins).await;
    assert!(member_installed(root, HIDDEN_MEMBER, "1.0.0"));
    assert!(!offers_update(&plugins));
    let (reopened, _) = pack_test_plugins(root, &pool);
    assert!(!offers_update(&reopened));
    assert_eq!(
        host.pack_installation(PACK_ID)
            .unwrap()
            .unwrap()
            .members
            .len(),
        2
    );
}

/// A universal addition works without any Agent and skips independently installed members.
#[tokio::test]
async fn additions_skip_existing_members_and_preserve_versions() {
    let _trace = trace_guard();
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let pool = test_pool(root);
    let (plugins, host) = pack_test_plugins(root, &pool);
    let base = member_table(HIDDEN_MEMBER);
    publish(root, &host, &base);
    install(&plugins).await;
    install_member_version(root, VISIBLE_MEMBER, "2.0.0").await;
    let expanded = format!("{base}{}", member_table(VISIBLE_MEMBER));
    publish(root, &host, &expanded);
    assert!(!offers_update(&plugins));
    publish(
        root,
        &host,
        &format!("{expanded}{}", member_table(TRAILING_MEMBER)),
    );
    assert!(offers_update(&plugins));
    install(&plugins).await;
    assert!(member_installed(root, VISIBLE_MEMBER, "2.0.0"));
    assert!(!member_installed(root, VISIBLE_MEMBER, "1.0.0"));
    assert!(member_installed(root, TRAILING_MEMBER, "1.0.0"));
    assert!(!offers_update(&plugins));
}

/// A journaled member lost on disk can be repaired but is never a new addition.
#[tokio::test]
async fn missing_journaled_member_is_repair_only() {
    let _trace = trace_guard();
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let pool = test_pool(root);
    let (plugins, host) = pack_test_plugins(root, &pool);
    publish(root, &host, &member_table(VISIBLE_MEMBER));
    install(&plugins).await;
    assert!(member_installed(root, VISIBLE_MEMBER, "1.0.0"));
    fs::rename(
        root.join("plugins/installed/official").join(VISIBLE_MEMBER),
        root.join("backup"),
    )
    .unwrap();
    let (reopened, reopened_host) = pack_test_plugins(root, &pool);
    publish(root, &reopened_host, &member_table(VISIBLE_MEMBER));
    assert!(!member_installed(root, VISIBLE_MEMBER, "1.0.0"));
    assert!(!offers_update(&reopened));
    install(&reopened).await;
    assert!(member_installed(root, VISIBLE_MEMBER, "1.0.0"));
    assert!(!offers_update(&reopened));
}
