//! Exercise policy with real checkout, archive, SQLite, lifecycle and runtime reconciliation.
use super::*;
use crate::plugin::defaults::{Batch, Rule, candidates};
use ora_plugin_registry::{RegistryIndex, RegistrySourceFailure};
use pretty_assertions::assert_eq;

const NAME: &str = "example.agent";
const ID: &str = "official/example.agent";
const RULE: Rule = Rule {
    repository_sha256: "ae04c83cb15bd49c1e9400117530afd6653bd6c8a0241dc34a997346b15b4778",
    branch: "main",
    identifiers: &[NAME, NAME, "example.skill"],
};

/// The archive never contains a release URL or a self-referential checksum.
fn fixture(root: &Path) -> (RegistrySource, PathBuf) {
    let archive = root.join("agent.orax");
    let manifest = "resolver = 1\nidentifier = \"example.agent\"\nkind = \"agent\"\nversion = \"2.3.4\"\ndescription = \"Default agent\"\n";
    write_orax_zip(
        &archive,
        &[
            ("orax.toml", manifest.as_bytes()),
            ("main.js", b"export {};"),
        ],
    );
    let digest = ora_utils::hash::sha256_file(&archive).unwrap();
    let listing =
        format!("{manifest}url = \"https://example.com/agent.orax\"\nsha256 = \"{digest}\"\n");
    stage_marketplace_checkout(
        root,
        &[
            (NAME, listing),
            (
                "example.skill",
                skill_listing("example.skill", &digest, true),
            ),
        ],
    );
    let source = RegistrySource::try_from_git(
        SOURCE_URL,
        ora_domain::PluginNamespace::official(),
        "main",
        root.join("plugins").join("sources"),
    )
    .unwrap();
    run_git(
        source.checkout_dir(),
        &root.join("gitconfig"),
        &["remote", "set-url", "origin", SOURCE_URL],
    );
    (source, archive)
}

/// Simulate one successful refresh without reaching a live marketplace.
fn publish(host: &PluginApi, source: &RegistrySource) -> Arc<Batch> {
    let index = RegistryIndex::build_all(&[source], 1);
    let items = candidates(&[RULE, RULE], std::slice::from_ref(source), index.index());
    assert_eq!(
        items.len(),
        1,
        "one agent despite duplicate rules and a skill"
    );
    let batch = Arc::new(Batch { items });
    host.defaults.0.send_replace(batch.clone());
    batch
}

#[test]
fn default_installs_reject_failed_cache_untrusted_source_and_wrong_branch() {
    let _trace = trace_guard();
    let root = TempDir::new().unwrap();
    let (source, _) = fixture(root.path());
    let index = RegistryIndex::build_all(&[&source], 1);
    let sources = std::slice::from_ref(&source);
    assert_eq!(candidates(&[RULE], sources, index.index()).len(), 1);
    for rules in [
        vec![],
        vec![Rule {
            branch: "other",
            ..RULE
        }],
        vec![Rule {
            repository_sha256: "wrong",
            ..RULE
        }],
    ] {
        assert!(candidates(&rules, sources, index.index()).is_empty());
    }
    let stale = RegistryIndex::build_with_failures(
        &[&source],
        &[RegistrySourceFailure::new(SOURCE_URL, "offline")],
        Some(index.index()),
        2,
    );
    assert!(!stale.index().plugins().is_empty());
    assert!(candidates(&[RULE], sources, stale.index()).is_empty());
}

#[tokio::test]
async fn default_installs_once_then_respects_uninstall_across_reopen() {
    let _trace = trace_guard();
    for data_disposition in [PluginDataDisposition::Retain, PluginDataDisposition::Delete] {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let (source, archive) = fixture(root);
        let pool = test_pool(root);
        {
            let (plugins, host) = pack_test_plugins(root, &pool);
            host.use_local_marketplace_release(ID, archive.clone());
            let batch = publish(&host, &source);
            let item = &batch.items[0];
            assert!(plugins.install_default(&batch, item).await.unwrap());
            assert_eq!(
                host.lifecycle
                    .installed_plugin(&item.id)
                    .unwrap()
                    .version
                    .to_string(),
                "2.3.4"
            );
            assert!(!plugins.install_default(&batch, item).await.unwrap());
            plugins
                .uninstall(UninstallPluginRequest {
                    plugin_id: ID.into(),
                    data_disposition,
                    hook_execution_acknowledged: false,
                })
                .await
                .unwrap();
            assert!(host.lifecycle.installed_plugin(&item.id).is_none());
            plugins
                .delete_source(ora_contracts::DeleteMarketplaceSourceRequest {
                    url: SOURCE_URL.into(),
                })
                .unwrap();
            plugins
                .add_source(ora_contracts::AddMarketplaceSourceRequest {
                    url: SOURCE_URL.into(),
                    branch: "main".into(),
                    use_proxy: false,
                })
                .unwrap();
        }
        let (plugins, host) = pack_test_plugins(root, &pool);
        host.use_local_marketplace_release(ID, archive);
        let batch = publish(&host, &source);
        assert!(
            !plugins
                .install_default(&batch, &batch.items[0])
                .await
                .unwrap()
        );
        plugins
            .install(InstallPluginRequest {
                plugin_id: ID.into(),
                hook_execution_acknowledged: false,
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn default_installs_suppress_verified_invalid_packages_until_digest_changes() {
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let (source, archive) = fixture(root);
    let (plugins, host) = pack_test_plugins(root, &test_pool(root));
    let corrupt = root.join("corrupt.orax");
    fs::write(&corrupt, b"broken").unwrap();
    let manifest = "resolver = 1\nidentifier = \"example.agent\"\nkind = \"agent\"\nversion = \"2.3.4\"\ndescription = \"Fixed\"\n";
    let publish_digest = |replacement: &Path| {
        let digest = ora_utils::hash::sha256_file(replacement).unwrap();
        stage_listing(
            source.checkout_dir(),
            NAME,
            &format!("{manifest}url = \"https://example.com/agent.orax\"\nsha256 = \"{digest}\"\n"),
        );
        let git_config = root.join("gitconfig");
        run_git(
            source.checkout_dir(),
            &git_config,
            &["commit", "-am", "replace release"],
        );
        run_git(
            source.checkout_dir(),
            &git_config,
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        );
    };
    publish_digest(&corrupt);
    let batch = publish(&host, &source);
    let item = &batch.items[0];
    host.use_local_marketplace_release(ID, corrupt);
    assert!(plugins.install_default(&batch, item).await.is_err());
    assert!(host.lifecycle.installed_plugin(&item.id).is_none());
    host.use_local_marketplace_release(ID, archive);
    let next = publish(&host, &source);
    assert!(!plugins.install_default(&batch, item).await.unwrap());
    let guard = plugins.begin_mutation(vec![ID.to_owned()]).unwrap();
    assert!(
        plugins
            .install_default(&next, &next.items[0])
            .await
            .is_err()
    );
    drop(guard);
    assert!(
        !plugins
            .install_default(&next, &next.items[0])
            .await
            .unwrap()
    );
    // Publish a new digest for the same version. Only the rejected bytes are suppressed.
    let replacement = root.join("replacement.orax");
    let manifest = "resolver = 1\nidentifier = \"example.agent\"\nkind = \"agent\"\nversion = \"2.3.4\"\ndescription = \"Fixed\"\n";
    write_orax_zip(
        &replacement,
        &[
            ("orax.toml", manifest.as_bytes()),
            ("main.js", b"export {};"),
        ],
    );
    publish_digest(&replacement);
    host.use_local_marketplace_release(ID, replacement);
    let fixed = publish(&host, &source);
    assert!(
        plugins
            .install_default(&fixed, &fixed.items[0])
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn default_installs_skip_local_import_before_and_after_explicit_uninstall() {
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let (source, archive) = fixture(root);
    let (plugins, host) = pack_test_plugins(root, &test_pool(root));
    let batch = publish(&host, &source);
    host.use_local_marketplace_release(ID, archive.clone());
    plugins
        .import(ImportPluginRequest {
            path: archive.to_string_lossy().into_owned(),
            hook_execution_acknowledged: false,
        })
        .await
        .unwrap();
    assert!(
        !plugins
            .install_default(&batch, &batch.items[0])
            .await
            .unwrap()
    );
    plugins
        .uninstall(UninstallPluginRequest {
            plugin_id: format!("local/{NAME}"),
            data_disposition: PluginDataDisposition::Delete,
            hook_execution_acknowledged: false,
        })
        .await
        .unwrap();
    assert!(
        !plugins
            .install_default(&batch, &batch.items[0])
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn default_installs_leave_unrecognized_trees_intact_and_skip_revoked_sources() {
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let (source, archive) = fixture(root);
    let (plugins, host) = pack_test_plugins(root, &test_pool(root));
    host.use_local_marketplace_release(ID, archive);
    let batch = publish(&host, &source);
    let tree = ora_plugin_manager::installed_root(root)
        .join("official")
        .join(NAME)
        .join("2.3.4");
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join("orax.toml"), "corrupt").unwrap();
    assert!(
        !plugins
            .install_default(&batch, &batch.items[0])
            .await
            .unwrap()
    );
    assert_eq!(
        fs::read_to_string(tree.join("orax.toml")).unwrap(),
        "corrupt"
    );
    let other = publish(&host, &source);
    host.defaults.invalidate();
    assert!(
        !plugins
            .install_default(&other, &other.items[0])
            .await
            .unwrap()
    );
}

#[test]
fn default_installs_reject_changed_origin_or_modified_checkout() {
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let (source, _) = fixture(dir.path());
    let index = RegistryIndex::build_all(&[&source], 1);
    let selected = || candidates(&[RULE], std::slice::from_ref(&source), index.index());
    assert_eq!(selected().len(), 1);
    let config = dir.path().join("gitconfig");
    run_git(
        source.checkout_dir(),
        &config,
        &[
            "remote",
            "set-url",
            "origin",
            "https://example.org/marketplace",
        ],
    );
    assert!(selected().is_empty());
    run_git(
        source.checkout_dir(),
        &config,
        &["remote", "set-url", "origin", SOURCE_URL],
    );
    assert_eq!(selected().len(), 1);
    run_git(
        source.checkout_dir(),
        &config,
        &["commit", "--allow-empty", "-m", "local commit"],
    );
    assert!(selected().is_empty());
    run_git(
        source.checkout_dir(),
        &config,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    assert_eq!(selected().len(), 1);
    fs::write(source.registry_dir().join("untracked"), "x").unwrap();
    assert!(selected().is_empty());
}

#[tokio::test]
async fn default_installs_worker_notifies_once_and_retries_checksum_mismatch() {
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let (source, archive) = fixture(root);
    let (plugins, host) = pack_test_plugins(root, &test_pool(root));
    let proxy_error = root.join("proxy-error.orax");
    fs::write(&proxy_error, b"proxy error").unwrap();
    host.use_local_marketplace_release(ID, proxy_error);
    let batch = publish(&host, &source);
    assert!(
        plugins
            .install_default(&batch, &batch.items[0])
            .await
            .is_err()
    );
    host.use_local_marketplace_release(ID, archive);
    let next = publish(&host, &source);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let worker = plugins.run_default_installs(move |id| tx.send(id).unwrap());
    tokio::select! {
        ()=worker=>panic!("worker exited early"),
        value=tokio::time::timeout(std::time::Duration::from_secs(10),rx.recv())=>assert_eq!(value.unwrap(),Some(NAME.to_string())),
    }
    assert!(
        !plugins
            .install_default(&next, &next.items[0])
            .await
            .unwrap()
    );
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn default_installs_remember_explicit_uninstall_even_when_package_is_missing() {
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let (source, archive) = fixture(root);
    let (plugins, host) = pack_test_plugins(root, &test_pool(root));
    host.use_local_marketplace_release(ID, archive);
    plugins
        .uninstall(UninstallPluginRequest {
            plugin_id: ID.into(),
            data_disposition: PluginDataDisposition::Retain,
            hook_execution_acknowledged: false,
        })
        .await
        .unwrap();
    let batch = publish(&host, &source);
    assert!(
        !plugins
            .install_default(&batch, &batch.items[0])
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn default_installs_recover_pending_intent_on_either_side_of_removal() {
    let _trace = trace_guard();
    for removed in [false, true] {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let (source, archive) = fixture(root);
        let pool = test_pool(root);
        let marker = root
            .join("plugins")
            .join("default-install-exclusions")
            .join(ora_utils::hash::sha256_hex(ID.as_bytes()));
        {
            // Construct the two crash snapshots directly. A live Agent can hold its
            // package directory open on Windows and is not part of restart recovery.
            let (plugins, _host) = pack_test_plugins(root, &pool);
            let package = ora_plugin_manager::installed_root(root)
                .join("official")
                .join(NAME);
            fs::create_dir_all(&package).unwrap();
            drop(plugins.record_uninstall(ID).unwrap());
            assert!(marker.with_extension("pending").is_file());
            if removed {
                fs::remove_dir(package).unwrap();
            }
        }
        let (plugins, host) = pack_test_plugins(root, &pool);
        host.use_local_marketplace_release(ID, archive);
        let batch = publish(&host, &source);
        assert!(
            !plugins
                .install_default(&batch, &batch.items[0])
                .await
                .unwrap()
        );
        assert_eq!(marker.is_file(), removed);
        assert!(!marker.with_extension("pending").exists());
    }
}

#[tokio::test]
async fn default_installs_discard_staging_when_user_wins_during_transfer() {
    let _trace = trace_guard();
    for action in [
        "edit-source",
        "delete-source",
        "uninstall",
        "install",
        "busy",
    ] {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let (source, archive) = fixture(root);
        let (plugins, host) = pack_test_plugins(root, &test_pool(root));
        let batch = publish(&host, &source);
        let item = &batch.items[0];
        let release = host.select_marketplace_release(&item.manifest).unwrap();
        let transfer = crate::plugin::marketplace::local_release_source(release, archive.clone());
        let staged = Installer::new(ora_utils::http::LocalFileDownloader)
            .stage_marketplace_release(&item.manifest, source.namespace(), transfer, root)
            .await
            .unwrap();
        let mut guard = None;
        match action {
            "edit-source" => {
                plugins
                    .update_source(ora_contracts::UpdateMarketplaceSourceRequest {
                        url: SOURCE_URL.into(),
                        new_url: SOURCE_URL.into(),
                        branch: "release".into(),
                        enabled: true,
                        use_proxy: false,
                        artifact_retrieval:
                            ora_contracts::MarketplaceArtifactRetrievalUpdate::DirectHttps,
                    })
                    .unwrap();
            }
            "delete-source" => {
                plugins
                    .delete_source(ora_contracts::DeleteMarketplaceSourceRequest {
                        url: SOURCE_URL.into(),
                    })
                    .unwrap();
            }
            "uninstall" => {
                plugins
                    .uninstall(UninstallPluginRequest {
                        plugin_id: ID.into(),
                        data_disposition: PluginDataDisposition::Delete,
                        hook_execution_acknowledged: false,
                    })
                    .await
                    .unwrap();
            }
            "install" => {
                host.use_local_marketplace_release(ID, archive);
                plugins
                    .install(InstallPluginRequest {
                        plugin_id: ID.into(),
                        hook_execution_acknowledged: false,
                    })
                    .await
                    .unwrap();
            }
            _ => guard = Some(plugins.begin_mutation(vec![ID.into()]).unwrap()),
        }
        let result = plugins.commit_default(&batch, item, &source, staged).await;
        if guard.is_some() {
            assert!(result.is_err())
        } else {
            assert!(!result.unwrap())
        }
        assert_eq!(
            host.lifecycle.installed_plugin(&item.id).is_some(),
            action == "install"
        );
        assert!(
            !fs::read_dir(root.join("plugins/background-staging"))
                .unwrap()
                .flatten()
                .any(|file| {
                    file.file_name()
                        .to_string_lossy()
                        .starts_with(".ora-release-")
                })
        );
    }
}

#[test]
fn default_installs_multiple_sources_and_identifiers_isolate_partial_failure() {
    let _trace = trace_guard();
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    let (source, _) = fixture(first.path());
    let (checkout, _) = fixture(second.path());
    let other_url = "https://example.org/other";
    let other = RegistrySource::new(
        other_url,
        ora_domain::PluginNamespace::derive_from_canonical_url(other_url),
        gitlancer::BranchName::new("main"),
        checkout.checkout_dir(),
    );
    let config = second.path().join("gitconfig");
    run_git(
        other.checkout_dir(),
        &config,
        &["remote", "set-url", "origin", other_url],
    );
    let listing =
        fs::read_to_string(other.registry_dir().join("e").join(NAME).join("orax.toml")).unwrap();
    stage_listing(
        other.checkout_dir(),
        "example.second",
        &listing.replace(NAME, "example.second"),
    );
    run_git(other.checkout_dir(), &config, &["add", "."]);
    run_git(
        other.checkout_dir(),
        &config,
        &["commit", "-m", "second agent"],
    );
    run_git(
        other.checkout_dir(),
        &config,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    let rules = [
        RULE,
        Rule {
            repository_sha256: "55208e33e68eaa69ce61eacc899c0279079b3f390655393ed99d025115be584a",
            branch: "main",
            identifiers: &[NAME, "example.second"],
        },
    ];
    let sources = [source, other];
    let refs = [&sources[0], &sources[1]];
    let all = RegistryIndex::build_all(&refs, 1);
    assert_eq!(candidates(&rules, &sources, all.index()).len(), 3);
    let mixed = RegistryIndex::build_with_failures(
        &refs,
        &[RegistrySourceFailure::new(SOURCE_URL, "offline")],
        Some(all.index()),
        2,
    );
    let fresh = candidates(&rules, &sources, mixed.index());
    assert_eq!(fresh.len(), 2);
    assert!(fresh.iter().all(|item| item.url == other_url));
}

/// Route network operations only to the test repository. Git still fetches and fast-forwards
/// the checkout and the production verifier sees its independently configured HTTPS origin.
struct OfflineMarket(PathBuf);

impl gitlancer::GitRunner for OfflineMarket {
    fn run(
        &self,
        command: &gitlancer::GitCommand,
    ) -> Result<gitlancer::GitOutput, gitlancer::GitExecError> {
        let mut local = command.clone();
        let origin = url::Url::from_directory_path(&self.0).unwrap();
        local.env = local
            .env
            .with_variable("GIT_ALLOW_PROTOCOL", "file")
            .with_config(format!("url.{origin}.insteadOf"), SOURCE_URL);
        gitlancer::CliGitRunner.run(&local)
    }
}

/// Exercise the trusted profile boundary even when the user's home is reached through a link.
fn linked_profile(root: &Path) -> PathBuf {
    let target = root.join("profile");
    let link = root.join("alias");
    fs::create_dir(&target).unwrap();
    link_directory(&target, &link);
    link
}

/// Exercise directory indirection without requiring Windows symlink privileges.
fn link_directory(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    assert!(
        Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn default_installs_reject_indirection_inside_registry() {
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let (source, _) = fixture(dir.path());
    let index = RegistryIndex::build_all(&[&source], 1);
    let items = candidates(&[RULE], std::slice::from_ref(&source), index.index());
    assert_eq!(items.len(), 1);
    let entry = source.registry_dir().join("e").join(NAME);
    let external = dir.path().join("external");
    fs::rename(&entry, &external).unwrap();
    link_directory(&external, &entry);
    assert!(
        RegistryIndex::resolve_manifest(&source, &items[0].id)
            .unwrap()
            .is_some()
    );
    assert!(!items[0].matches(&source));
}

#[tokio::test]
async fn default_installs_offline_git_refresh_to_worker_and_linked_profile_restart() {
    let _trace = trace_guard();
    const IDENTIFIER: &str = "ora-space.codeagent";
    const PLUGIN: &str = "official/ora-space.codeagent";
    const POLICY: Rule = Rule {
        identifiers: &[IDENTIFIER],
        ..RULE
    };
    let dir = TempDir::new().unwrap();
    let alias = linked_profile(dir.path());
    let root = alias.as_path();
    let (checkout, _) = fixture(root);
    let origin = root.join("marketplace-origin");
    let config = root.join("gitconfig");
    let archive = root.join("fixture.orax");
    // Deliberately inert agent fixture. No vendor binary, credentials or live service.
    let publish_version = |version: &str| {
        let manifest = format!(
            "resolver = 1\nidentifier = \"{IDENTIFIER}\"\nkind = \"agent\"\nversion = \"{version}\"\ndescription = \"Offline test fixture\"\n"
        );
        write_orax_zip(
            &archive,
            &[
                ("orax.toml", manifest.as_bytes()),
                ("main.js", b"export {};"),
            ],
        );
        let digest = ora_utils::hash::sha256_file(&archive).unwrap();
        stage_listing(
            &origin,
            IDENTIFIER,
            &format!(
                "{manifest}url = \"https://example.invalid/test.orax\"\nsha256 = \"{digest}\"\n"
            ),
        );
        run_git(&origin, &config, &["add", "."]);
        run_git(&origin, &config, &["commit", "-m", version]);
    };
    let sync = |host: &PluginApi, rules: &[Rule]| {
        let result = host
            .rebuild_with(OfflineMarket(origin.clone()), rules)
            .unwrap();
        assert_eq!(result.failed_sources, vec![]);
        host.defaults.0.borrow().clone()
    };
    let pool = test_pool(root);
    {
        let (_, host) = pack_test_plugins(root, &pool);
        publish_version("1.0.0");
        assert!(sync(&host, &[]).items.is_empty());
        assert!(
            !ora_plugin_manager::installed_root(root)
                .join("official")
                .join(IDENTIFIER)
                .exists()
        );
    }
    // Upgrade an existing profile with a source but no uninstall history.
    publish_version("2.0.0");
    {
        let (plugins, host) = pack_test_plugins(root, &pool);
        host.use_local_marketplace_release(PLUGIN, archive.clone());
        let batch = sync(&host, &[POLICY]);
        assert_eq!(batch.items.len(), 1);
        let item = &batch.items[0];
        assert_eq!(item.id.canonical(), PLUGIN);
        assert_eq!(item.manifest.version().to_string(), "2.0.0");
        assert!(item.matches(&checkout));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::select! {
            ()=plugins.run_default_installs(move |id|tx.send(id).unwrap())=>panic!("worker stopped"),
            notice=tokio::time::timeout(std::time::Duration::from_secs(20),rx.recv())=>assert_eq!(notice.unwrap(),Some(IDENTIFIER.into())),
        }
        let installed = host.lifecycle.installed_plugin(&item.id).unwrap();
        assert_eq!(installed.version.to_string(), "2.0.0");
        assert!(installed.package_root.join("orax.toml").is_file());
        let again = sync(&host, &[POLICY]);
        assert!(
            !plugins
                .install_default(&again, &again.items[0])
                .await
                .unwrap()
        );
        plugins
            .uninstall(UninstallPluginRequest {
                plugin_id: PLUGIN.into(),
                data_disposition: PluginDataDisposition::Delete,
                hook_execution_acknowledged: false,
            })
            .await
            .unwrap();
        assert!(!installed.package_root.exists());
    }
    publish_version("3.0.0");
    let (plugins, host) = pack_test_plugins(root, &pool);
    host.use_local_marketplace_release(PLUGIN, archive);
    let batch = sync(&host, &[POLICY]);
    assert_eq!(batch.items[0].manifest.version().to_string(), "3.0.0");
    assert!(
        !plugins
            .install_default(&batch, &batch.items[0])
            .await
            .unwrap()
    );
    assert!(
        host.lifecycle
            .installed_plugin(&batch.items[0].id)
            .is_none()
    );
}

#[tokio::test]
async fn default_installs_sweep_only_owned_abandoned_transfers() {
    let _trace = trace_guard();
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let stage = root.join("plugins").join("background-staging");
    let lost = stage.join(".ora-release-orphan");
    let other = stage.join("unrelated");
    let external = root.join(".ora-release-user");
    for path in [&lost, &other, &external] {
        fs::create_dir_all(path).unwrap();
        fs::write(path.join("payload"), b"data").unwrap();
    }
    link_directory(&external, &stage.join(".ora-release-link"));
    let _host = pack_test_plugins(root, &test_pool(root));
    assert!(!lost.exists());
    assert!(other.join("payload").exists());
    assert!(external.join("payload").exists());
}
