use super::*;
use ora_application::SkillRepository;
use ora_db::PackMemberOwnership;
use pretty_assertions::assert_eq;

const OTHER: &str = "official/surviving-pack";
const LATER: &str = "official/aaa-later-pack";

/// The oldest matching reference wins adoption even when a later Pack sorts first by ID.
#[tokio::test]
async fn shared_skill_adoption_prefers_earliest_reference_then_reclaims() {
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    let member = install_shared(dir.path(), &plugins, &host).await;
    plugins
        .install(InstallPluginRequest {
            plugin_id: LATER.into(),
            hook_execution_acknowledged: false,
        })
        .await
        .unwrap();
    // Fix creation order explicitly to avoid relying on wall-clock resolution or scheduling.
    {
        let connection = rusqlite::Connection::open(dir.path().join("test.sqlite")).unwrap();
        connection
            .execute(
                "UPDATE pack_installation_member SET created_at = 10 WHERE pack_id = ?1",
                [OTHER],
            )
            .unwrap();
        connection
            .execute(
                "UPDATE pack_installation_member SET created_at = 20 WHERE pack_id = ?1",
                [LATER],
            )
            .unwrap();
    }
    let journal = SqlitePackInstallationRepository::new(pool);
    let first = uninstall_test_pack(&plugins).await.unwrap();
    assert_eq!(first.failed, None);
    assert_eq!(
        first.preserved_members,
        vec![ora_contracts::PackPreservedMember {
            member_id: member.clone(),
            adopted_by_pack_id: Some(OTHER.into())
        }]
    );
    assert_eq!(
        journal
            .load_member(OTHER, &member)
            .unwrap()
            .unwrap()
            .ownership,
        PackMemberOwnership::Adopted
    );
    assert_eq!(
        journal
            .load_member(LATER, &member)
            .unwrap()
            .unwrap()
            .ownership,
        PackMemberOwnership::PreExisting
    );
    let later_plan = plugins
        .pack_uninstall_plan(PackUninstallPlanRequest {
            plugin_id: LATER.into(),
        })
        .unwrap()
        .plan
        .unwrap();
    assert!(later_plan.remove.is_empty());
    assert_eq!(
        later_plan.preserve,
        vec![ora_contracts::PackUninstallPreservation {
            member_id: member.clone(),
            reason: ora_contracts::PackUninstallPreservationReason::SharedByOtherPack,
            state: ora_contracts::PackMemberReconciliationState::ExpectedAndPresent,
        }]
    );
    let next = plugins
        .uninstall_pack(UninstallPackRequest {
            pack_id: LATER.into(),
            data_disposition: PluginDataDisposition::Delete,
            expected_remove_member_ids: vec![],
            force_remove_member_ids: vec![],
            force_remove_data_disposition: PluginDataDisposition::Retain,
            acknowledged_hooks: vec![],
        })
        .await
        .unwrap();
    assert_eq!(next.failed, None);
    assert_eq!(
        next.preserved_members,
        vec![ora_contracts::PackPreservedMember {
            member_id: member.clone(),
            adopted_by_pack_id: None
        }]
    );
    assert_eq!(
        journal
            .load_member(OTHER, &member)
            .unwrap()
            .unwrap()
            .ownership,
        PackMemberOwnership::Adopted
    );
    assert!(member_installed(dir.path(), HIDDEN_MEMBER, "1.0.0"));
    let last = plugins
        .uninstall_pack(UninstallPackRequest {
            pack_id: OTHER.into(),
            data_disposition: PluginDataDisposition::Delete,
            expected_remove_member_ids: vec![member.clone()],
            force_remove_member_ids: vec![],
            force_remove_data_disposition: PluginDataDisposition::Retain,
            acknowledged_hooks: vec![],
        })
        .await
        .unwrap();
    assert_eq!(last.failed, None);
    assert_eq!(last.removed_member_ids, vec![member]);
    assert!(!member_installed(dir.path(), HIDDEN_MEMBER, "1.0.0"));
    assert!(host.pack_installation(OTHER).unwrap().is_none());
}

/// Restoring an externally removed member through another Pack may leave two reclamation owners.
/// Releasing the original Pack must not transfer ownership to a third, pre-existing reference.
#[tokio::test]
async fn shared_restored_skill_does_not_adopt_when_another_pack_owns_it() {
    let _trace = trace_guard();
    for drifted in [false, true] {
        let dir = TempDir::new().unwrap();
        let pool = test_pool(dir.path());
        let (plugins, host) = pack_test_plugins(dir.path(), &pool);
        let member = install_shared(dir.path(), &plugins, &host).await;
        let journal = SqlitePackInstallationRepository::new(pool.clone());
        fs::remove_dir_all(
            ora_plugin_manager::installed_root(dir.path())
                .join("official")
                .join(HIDDEN_MEMBER),
        )
        .unwrap();
        plugins
            .install(InstallPluginRequest {
                plugin_id: LATER.into(),
                hook_execution_acknowledged: false,
            })
            .await
            .unwrap();
        let source = journal.load_member(PACK_ID, &member).unwrap().unwrap();
        let candidate = journal.load_member(OTHER, &member).unwrap().unwrap();
        let owner = journal.load_member(LATER, &member).unwrap().unwrap();
        assert_eq!(source.ownership, PackMemberOwnership::ManagedByPack);
        assert_eq!(candidate.ownership, PackMemberOwnership::PreExisting);
        assert_eq!(owner.ownership, PackMemberOwnership::ManagedByPack);
        assert_eq!(source.version_at_install, "1.0.0");
        assert_eq!(candidate.version_at_install, "1.0.0");
        let version = if drifted {
            install_member_version(dir.path(), HIDDEN_MEMBER, "2.0.0").await;
            "2.0.0"
        } else {
            "1.0.0"
        };
        assert!(member_installed(dir.path(), HIDDEN_MEMBER, version));
        let outcome = uninstall_test_pack(&plugins).await.unwrap();
        assert_eq!(outcome.failed, None);
        assert_eq!(
            outcome.preserved_members,
            vec![ora_contracts::PackPreservedMember {
                member_id: member.clone(),
                adopted_by_pack_id: None,
            }]
        );
        assert!(host.pack_installation(PACK_ID).unwrap().is_none());
        assert_eq!(
            journal.load_member(OTHER, &member).unwrap(),
            Some(candidate)
        );
        assert_eq!(journal.load_member(LATER, &member).unwrap(), Some(owner));
        assert!(member_installed(dir.path(), HIDDEN_MEMBER, version));
    }
}

/// A Pack that adopted a shared member before external loss keeps its reclamation rights
/// when a different Pack restores the same member and is later removed.
#[tokio::test]
async fn shared_restored_skill_does_not_adopt_when_another_pack_adopted_it() {
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    let member = install_shared(dir.path(), &plugins, &host).await;
    let journal = SqlitePackInstallationRepository::new(pool.clone());
    let first = uninstall_test_pack(&plugins).await.unwrap();
    assert_eq!(first.failed, None);
    let owner = journal.load_member(OTHER, &member).unwrap().unwrap();
    assert_eq!(owner.ownership, PackMemberOwnership::Adopted);
    fs::remove_dir_all(
        ora_plugin_manager::installed_root(dir.path())
            .join("official")
            .join(HIDDEN_MEMBER),
    )
    .unwrap();
    for pack in [LATER, PACK_ID] {
        plugins
            .install(InstallPluginRequest {
                plugin_id: pack.into(),
                hook_execution_acknowledged: false,
            })
            .await
            .unwrap();
    }
    let source = journal.load_member(LATER, &member).unwrap().unwrap();
    assert_eq!(source.ownership, PackMemberOwnership::ManagedByPack);
    assert_eq!(source.version_at_install, "1.0.0");
    let candidate = journal.load_member(PACK_ID, &member).unwrap().unwrap();
    assert_eq!(candidate.ownership, PackMemberOwnership::PreExisting);
    assert_eq!(candidate.version_at_install, "1.0.0");
    assert_eq!(
        journal.load_member(OTHER, &member).unwrap(),
        Some(owner.clone())
    );
    let outcome = plugins
        .uninstall_pack(UninstallPackRequest {
            pack_id: LATER.into(),
            data_disposition: PluginDataDisposition::Delete,
            expected_remove_member_ids: vec![],
            force_remove_member_ids: vec![],
            force_remove_data_disposition: PluginDataDisposition::Retain,
            acknowledged_hooks: vec![],
        })
        .await
        .unwrap();
    assert_eq!(outcome.failed, None);
    assert_eq!(
        outcome.preserved_members,
        vec![ora_contracts::PackPreservedMember {
            member_id: member.clone(),
            adopted_by_pack_id: None,
        }]
    );
    assert!(host.pack_installation(LATER).unwrap().is_none());
    assert_eq!(
        journal.load_member(PACK_ID, &member).unwrap(),
        Some(candidate)
    );
    assert_eq!(journal.load_member(OTHER, &member).unwrap(), Some(owner));
    assert!(member_installed(dir.path(), HIDDEN_MEMBER, "1.0.0"));
}

/// Independent upgrades do not make a shared member eligible for forced removal or adoption.
#[tokio::test]
async fn shared_upgraded_skill_preserves_preexisting_relationship() {
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    let member = install_shared(dir.path(), &plugins, &host).await;
    install_member_version(dir.path(), HIDDEN_MEMBER, "2.0.0").await;
    let plan = plugins
        .pack_uninstall_plan(PackUninstallPlanRequest {
            plugin_id: PACK_ID.into(),
        })
        .unwrap()
        .plan
        .unwrap();
    assert!(plan.remove.is_empty());
    assert_eq!(
        plan.preserve[0].reason,
        ora_contracts::PackUninstallPreservationReason::SharedByOtherPack
    );
    let other_plan = plugins
        .pack_uninstall_plan(PackUninstallPlanRequest {
            plugin_id: OTHER.into(),
        })
        .unwrap()
        .plan
        .unwrap();
    assert_eq!(
        other_plan.preserve[0].reason,
        ora_contracts::PackUninstallPreservationReason::SharedByOtherPack
    );
    let source_before = host.pack_installation(PACK_ID).unwrap();
    let survivor_before = host.pack_installation(OTHER).unwrap();
    let mut forced = current_pack_request(&plugins).unwrap();
    forced.force_remove_member_ids = vec![member.clone()];
    assert_eq!(
        plugins
            .uninstall_pack(forced)
            .await
            .unwrap_err()
            .public_error()
            .code(),
        "pack_uninstall_plan_changed"
    );
    assert_eq!(host.pack_installation(PACK_ID).unwrap(), source_before);
    assert_eq!(host.pack_installation(OTHER).unwrap(), survivor_before);
    assert!(member_installed(dir.path(), HIDDEN_MEMBER, "2.0.0"));
    let outcome = uninstall_test_pack(&plugins).await.unwrap();
    assert_eq!(outcome.failed, None);
    assert_eq!(
        outcome.preserved_members,
        vec![ora_contracts::PackPreservedMember {
            member_id: member.clone(),
            adopted_by_pack_id: None
        }]
    );
    assert!(member_installed(dir.path(), HIDDEN_MEMBER, "2.0.0"));
    assert_eq!(
        SqlitePackInstallationRepository::new(pool)
            .load_member(OTHER, &member)
            .unwrap()
            .unwrap(),
        ora_db::PackInstallationMemberRecord {
            member_id: member,
            version_at_install: "1.0.0".into(),
            ownership: PackMemberOwnership::PreExisting
        }
    );
}

/// Installs two Packs through the public entry point, sharing a real marketplace Skill.
async fn install_shared(root: &Path, plugins: &Plugins, host: &PluginApi) -> String {
    let artifact = root.join("skill.orax");
    let digest = write_skill_orax(&artifact, HIDDEN_MEMBER);
    stage_marketplace_checkout(
        root,
        &[
            (
                HIDDEN_MEMBER,
                skill_listing(HIDDEN_MEMBER, &digest, /*marketplace_visible*/ false),
            ),
            (
                PACK_IDENTIFIER,
                pack_listing(PACK_IDENTIFIER, &member_table(HIDDEN_MEMBER)),
            ),
            (
                "surviving-pack",
                pack_listing("surviving-pack", &member_table(HIDDEN_MEMBER)),
            ),
            (
                "aaa-later-pack",
                pack_listing("aaa-later-pack", &member_table(HIDDEN_MEMBER)),
            ),
        ],
    );
    let member = format!("official/{HIDDEN_MEMBER}");
    host.use_local_marketplace_release(&member, artifact);
    for pack in [PACK_ID, OTHER] {
        plugins
            .install(InstallPluginRequest {
                plugin_id: pack.into(),
                hook_execution_acknowledged: false,
            })
            .await
            .unwrap();
    }
    member
}

/// A missing shared Skill clears its projection and source relationship without adoption.
#[tokio::test]
async fn shared_missing_skill_releases_only_source_across_restart() {
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    let member = install_shared(dir.path(), &plugins, &host).await;
    let journal = SqlitePackInstallationRepository::new(pool.clone());
    let before = journal.load_member(OTHER, &member).unwrap().unwrap();
    assert_eq!(before.ownership, PackMemberOwnership::PreExisting);
    assert_eq!(
        ora_db::SqliteSkillRepository::new(pool.clone())
            .list_skills()
            .unwrap()
            .len(),
        1
    );
    fs::remove_dir_all(
        ora_plugin_manager::installed_root(dir.path())
            .join("official")
            .join(HIDDEN_MEMBER),
    )
    .unwrap();
    let outcome = uninstall_test_pack(&plugins).await.unwrap();
    assert_eq!(outcome.failed, None);
    assert_eq!(outcome.already_missing_member_ids, vec![member.clone()]);
    assert!(outcome.removed_member_ids.is_empty());
    assert!(
        ora_db::SqliteSkillRepository::new(pool.clone())
            .list_skills()
            .unwrap()
            .is_empty()
    );
    assert!(host.pack_installation(PACK_ID).unwrap().is_none());
    assert_eq!(
        journal.load_member(OTHER, &member).unwrap(),
        Some(before.clone())
    );
    drop((plugins, host, journal, pool));

    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    let journal = SqlitePackInstallationRepository::new(pool.clone());
    assert_eq!(journal.load_member(OTHER, &member).unwrap(), Some(before));
    let outcome = plugins
        .uninstall_pack(UninstallPackRequest {
            pack_id: OTHER.into(),
            data_disposition: PluginDataDisposition::Delete,
            expected_remove_member_ids: vec![],
            force_remove_member_ids: vec![],
            force_remove_data_disposition: PluginDataDisposition::Retain,
            acknowledged_hooks: vec![],
        })
        .await
        .unwrap();
    assert_eq!(outcome.failed, None);
    assert!(host.pack_installation(OTHER).unwrap().is_none());
    assert!(
        ora_db::SqliteSkillRepository::new(pool)
            .list_skills()
            .unwrap()
            .is_empty()
    );
}

/// Real Windows sharing violations retain both Pack relations until the member is readable.
#[cfg(windows)]
#[tokio::test]
async fn shared_unreadable_skill_can_retry_and_adopt() {
    use std::os::windows::fs::OpenOptionsExt;
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    let member = install_shared(dir.path(), &plugins, &host).await;
    let request = current_pack_request(&plugins).unwrap();
    let manifest = ora_plugin_manager::installed_root(dir.path())
        .join("official")
        .join(HIDDEN_MEMBER)
        .join("1.0.0")
        .join("orax.toml");
    let guard = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&manifest)
        .unwrap();
    let source = host.pack_installation(PACK_ID).unwrap();
    let survivor = host.pack_installation(OTHER).unwrap();
    let skills = ora_db::SqliteSkillRepository::new(pool.clone());
    let before = skills.list_skills().unwrap();
    assert_eq!(
        current_pack_request(&plugins)
            .unwrap_err()
            .public_error()
            .code(),
        "pack_member_unreadable"
    );
    assert_eq!(
        plugins
            .uninstall_pack(request)
            .await
            .unwrap_err()
            .public_error()
            .code(),
        "pack_member_unreadable"
    );
    assert_eq!(host.pack_installation(PACK_ID).unwrap(), source);
    assert_eq!(host.pack_installation(OTHER).unwrap(), survivor);
    assert_eq!(skills.list_skills().unwrap(), before);
    drop((guard, plugins, host, skills, pool));
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    assert_eq!(host.pack_installation(PACK_ID).unwrap(), source);
    assert_eq!(host.pack_installation(OTHER).unwrap(), survivor);
    assert_eq!(
        ora_db::SqliteSkillRepository::new(pool.clone())
            .list_skills()
            .unwrap(),
        before
    );
    let outcome = uninstall_test_pack(&plugins).await.unwrap();
    assert_eq!(outcome.failed, None);
    assert_eq!(
        outcome.preserved_members,
        vec![ora_contracts::PackPreservedMember {
            member_id: member.clone(),
            adopted_by_pack_id: Some(OTHER.into()),
        }]
    );
    assert!(manifest.is_file());
    assert_eq!(
        SqlitePackInstallationRepository::new(pool)
            .load_member(OTHER, &member)
            .unwrap()
            .unwrap()
            .ownership,
        PackMemberOwnership::Adopted
    );
}
