use super::*;
use pretty_assertions::assert_eq;

const RETAINED: &str = "zz.shared-hook";
const OTHER_PACK: &str = "surviving-hook-pack";
const TAIL: &str = "zz.pack-tail";

/// A blocked later member preserves the failure report in the response and can be removed
/// after reopening SQLite and the host without calling the already-released Hook again.
#[cfg(windows)]
#[tokio::test]
async fn pack_hook_partial_uninstall_reopens_and_retries_only_retained_member() {
    use ora_application::SkillRepository;
    use std::os::windows::fs::OpenOptionsExt;
    let _trace = trace_guard();
    let Some(target) = hook_host_target() else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    const BLOCKED: &str = "zz.pack-blocked";
    let blocked_id = format!("official/{BLOCKED}");
    let (artifact, digest) = write_hook_artifact(dir.path(), HOOK_MEMBER, target.as_str());
    let skill = dir.path().join("artifacts").join("blocked.orax");
    let skill_digest = write_skill_orax(&skill, BLOCKED);
    stage_marketplace_checkout(
        dir.path(),
        &[
            (HOOK_MEMBER, hook_listing(HOOK_MEMBER, &digest)),
            (
                BLOCKED,
                skill_listing(BLOCKED, &skill_digest, /*marketplace_visible*/ false),
            ),
            (
                PACK_IDENTIFIER,
                pack_listing(
                    PACK_IDENTIFIER,
                    &format!("{}{}", member_table(HOOK_MEMBER), member_table(BLOCKED)),
                ),
            ),
        ],
    );
    host.use_local_marketplace_release(HOOK_ID, artifact);
    host.use_local_marketplace_release(&blocked_id, skill);
    let runner = Arc::new(TimeoutRunner::default());
    runner.release.notify_one();
    host.install_hook_command_runner(Arc::clone(&runner));
    plugins
        .install(InstallPluginRequest {
            plugin_id: PACK_ID.into(),
            hook_execution_acknowledged: false,
        })
        .await
        .unwrap();
    let skills = ora_db::SqliteSkillRepository::new(pool.clone());
    let projected = skills.list_skills().unwrap();
    assert_eq!(projected.len(), 1);
    let log_dir = ora_plugin_lifecycle::PluginLogDirectories::new(dir.path())
        .path_for(&ora_domain::PluginId::parse(&blocked_id).unwrap());
    fs::create_dir_all(&log_dir).unwrap();
    let log = log_dir.join("plugin.log");
    fs::write(&log, "{}").unwrap();
    let guard = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&log)
        .unwrap();
    let outcome = uninstall_test_pack(&plugins).await.unwrap();
    assert_eq!(outcome.removed_member_ids, vec![HOOK_ID.to_owned()]);
    assert_eq!(
        outcome.failed,
        Some(ora_contracts::PackUninstallFailure {
            member_id: blocked_id.clone(),
            error_code: "plugin_uninstall_directory_occupied".into()
        })
    );
    assert_eq!(outcome.hook_deinit_reports.len(), 1);
    assert_eq!(outcome.hook_deinit_reports[0].plugin_id, HOOK_ID);
    assert!(matches!(&outcome.hook_deinit_reports[0].outcome,
        HookLifecycleOutcome::Failed { exit_code: None, reason, .. } if reason.contains("120 seconds")));
    assert_eq!(outcome.hook_deinit_reports[0].output, "e".repeat(4096));
    assert!(outcome.hook_deinit_reports[0].output_truncated);
    assert_eq!(runner.calls.lock().unwrap().len(), 1);
    assert_eq!(skills.list_skills().unwrap(), projected);
    let survivor = host.pack_installation(PACK_ID).unwrap().unwrap();
    assert_eq!(
        survivor
            .members
            .iter()
            .map(|member| member.member_id.as_str())
            .collect::<Vec<_>>(),
        vec![blocked_id.as_str()]
    );
    drop((guard, plugins, host, skills, pool));

    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    let no_calls = Arc::new(ScriptedHookRunner::new([]));
    host.install_hook_command_runner(Arc::clone(&no_calls));
    assert_eq!(host.pack_installation(PACK_ID).unwrap(), Some(survivor));
    let skills = ora_db::SqliteSkillRepository::new(pool);
    assert_eq!(skills.list_skills().unwrap(), projected);
    let request = current_pack_request(&plugins).unwrap();
    assert_eq!(request.expected_remove_member_ids, vec![blocked_id.clone()]);
    assert!(request.acknowledged_hooks.is_empty());
    let retry = plugins.uninstall_pack(request).await.unwrap();
    assert_eq!(retry.failed, None);
    assert_eq!(retry.removed_member_ids, vec![blocked_id]);
    assert!(retry.hook_deinit_reports.is_empty());
    assert!(no_calls.calls().is_empty());
    assert!(host.pack_installation(PACK_ID).unwrap().is_none());
    assert!(skills.list_skills().unwrap().is_empty());
    assert!(!member_installed(dir.path(), HOOK_MEMBER, "0.1.0"));
    assert!(!member_installed(dir.path(), BLOCKED, "1.0.0"));
}

/// Uses a real executable and the production process runner, advancing the host's 120-second
/// timer only after the child has signaled that it is alive.
#[cfg(unix)]
#[tokio::test]
async fn real_pack_hook_timeout_kills_child_and_releases_ownership() {
    let _trace = trace_guard();
    let Some(target) = hook_host_target() else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    let (artifact, digest) = write_hook_artifact(dir.path(), HOOK_MEMBER, target.as_str());
    stage_marketplace_checkout(
        dir.path(),
        &[
            (HOOK_MEMBER, hook_listing(HOOK_MEMBER, &digest)),
            (
                PACK_IDENTIFIER,
                pack_listing(PACK_IDENTIFIER, &member_table(HOOK_MEMBER)),
            ),
        ],
    );
    host.use_local_marketplace_release(HOOK_ID, artifact);
    plugins
        .install(InstallPluginRequest {
            plugin_id: PACK_ID.into(),
            hook_execution_acknowledged: false,
        })
        .await
        .unwrap();
    let executable = installed_executable(dir.path(), HOOK_MEMBER, "0.1.0");
    fs::write(
        &executable,
        "#!/bin/sh\nprintf timeout-stderr >&2\nprintf '%s' \"$$\" > pack-hook-timeout-pid\nexec sleep 300\n",
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    let pid_file = dir.path().join("pack-hook-timeout-pid");
    let request = current_pack_request(&plugins).unwrap();
    let timeout_child = async {
        let pid = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Ok(pid) = fs::read_to_string(&pid_file)
                    && !pid.is_empty()
                {
                    break pid;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("real Hook process must signal readiness");
        assert!(
            Command::new("kill")
                .args(["-0", &pid])
                .status()
                .unwrap()
                .success()
        );
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(121)).await;
        tokio::time::resume();
        pid
    };
    let (outcome, pid) = tokio::time::timeout(std::time::Duration::from_secs(150), async {
        tokio::join!(plugins.uninstall_pack(request), timeout_child)
    })
    .await
    .expect("real process timeout and Pack removal must complete");
    let outcome = outcome.unwrap();
    assert_eq!(outcome.failed, None);
    assert_eq!(outcome.removed_member_ids, vec![HOOK_ID.to_owned()]);
    assert_eq!(outcome.hook_deinit_reports.len(), 1);
    assert!(
        matches!(&outcome.hook_deinit_reports[0].outcome, HookLifecycleOutcome::Failed { exit_code: None, reason, .. } if reason.contains("120 seconds"))
    );
    assert_eq!(outcome.hook_deinit_reports[0].output, "timeout-stderr");
    assert!(!outcome.hook_deinit_reports[0].output_truncated);
    // Process kill acknowledges signal submission; the lifecycle task reaps asynchronously.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while Command::new("kill")
            .args(["-0", &pid])
            .output()
            .unwrap()
            .status
            .success()
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the terminated Hook process must be reaped");
    assert!(!executable.exists());
    assert!(host.pack_installation(PACK_ID).unwrap().is_none());
}

/// Injects the result of a terminated process, retaining the actual command and its output.
#[derive(Default)]
struct TimeoutRunner {
    calls: Mutex<Vec<PathBuf>>,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

impl HookCommandRunner for Arc<TimeoutRunner> {
    async fn run(&self, spec: &HookCommandSpec) -> Result<HookCommandExecution, HookCommandError> {
        assert_eq!(spec.args, vec!["--deinit"]);
        assert!(spec.program.is_file());
        self.calls.lock().unwrap().push(spec.program.clone());
        self.entered.notify_one();
        self.release.notified().await;
        Ok(HookCommandExecution {
            finished: HookCommandFinished::TimedOut,
            stderr: HookCommandOutput {
                text: "e".repeat(8192),
                truncated: false,
            },
        })
    }
}

/// The Pack operation reports a timeout, continues deleting other eligible members, and never
/// invokes deinit for the Hook shared with a surviving Pack.
#[tokio::test]
async fn pack_hook_timeout_continues_without_touching_shared_hook() {
    let _trace = trace_guard();
    let Some(target) = hook_host_target() else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let pool = test_pool(dir.path());
    let (plugins, host) = pack_test_plugins(dir.path(), &pool);
    let (hook, digest) = write_hook_artifact(dir.path(), HOOK_MEMBER, target.as_str());
    let (retained, retained_digest) = write_hook_artifact(dir.path(), RETAINED, target.as_str());
    let skill = dir.path().join("artifacts").join("tail.orax");
    let skill_digest = write_skill_orax(&skill, TAIL);
    stage_marketplace_checkout(
        dir.path(),
        &[
            (HOOK_MEMBER, hook_listing(HOOK_MEMBER, &digest)),
            (RETAINED, hook_listing(RETAINED, &retained_digest)),
            (
                TAIL,
                skill_listing(TAIL, &skill_digest, /*marketplace_visible*/ false),
            ),
            (
                PACK_IDENTIFIER,
                pack_listing(
                    PACK_IDENTIFIER,
                    &format!(
                        "{}{}{}",
                        member_table(HOOK_MEMBER),
                        member_table(TAIL),
                        member_table(RETAINED)
                    ),
                ),
            ),
            (
                OTHER_PACK,
                pack_listing(OTHER_PACK, &member_table(RETAINED)),
            ),
        ],
    );
    let shared_id = format!("official/{RETAINED}");
    let tail_id = format!("official/{TAIL}");
    let other_id = format!("official/{OTHER_PACK}");
    host.use_local_marketplace_release(HOOK_ID, hook);
    host.use_local_marketplace_release(&shared_id, retained);
    host.use_local_marketplace_release(&tail_id, skill);
    let runner = Arc::new(TimeoutRunner::default());
    host.install_hook_command_runner(Arc::clone(&runner));
    for id in [PACK_ID, &other_id] {
        plugins
            .install(InstallPluginRequest {
                plugin_id: id.into(),
                hook_execution_acknowledged: false,
            })
            .await
            .unwrap();
    }
    assert!(runner.calls.lock().unwrap().is_empty());
    let executable = installed_executable(dir.path(), HOOK_MEMBER, "0.1.0");
    let shared_executable = installed_executable(dir.path(), RETAINED, "0.1.0");
    let request = current_pack_request(&plugins).unwrap();
    assert_eq!(
        request
            .acknowledged_hooks
            .iter()
            .map(|hook| hook.member_id.as_str())
            .collect::<Vec<_>>(),
        vec![HOOK_ID]
    );
    // A cancelled caller drops the in-flight command and its operation admission before any
    // package deletion. The next confirmation must re-run the idempotent cleanup.
    let source_before = host.pack_installation(PACK_ID).unwrap();
    {
        let operation = plugins.uninstall_pack(request.clone());
        tokio::pin!(operation);
        tokio::select! {
            outcome = &mut operation => panic!("cleanup returned before the gate: {outcome:?}"),
            entered = tokio::time::timeout(std::time::Duration::from_secs(10), runner.entered.notified()) => entered.expect("deinit must enter before cancellation"),
        }
    }
    assert_eq!(host.pack_installation(PACK_ID).unwrap(), source_before);
    assert!(executable.is_file());
    assert!(shared_executable.is_file());
    assert_eq!(
        runner.calls.lock().unwrap().as_slice(),
        &[executable.clone()]
    );
    let survivor_before = host.pack_installation(&other_id).unwrap();
    let probe = async {
        runner.entered.notified().await;
        let error = plugins
            .uninstall_pack(UninstallPackRequest {
                pack_id: other_id.clone(),
                data_disposition: PluginDataDisposition::Delete,
                expected_remove_member_ids: vec![],
                force_remove_member_ids: vec![],
                force_remove_data_disposition: PluginDataDisposition::Retain,
                acknowledged_hooks: vec![],
            })
            .await
            .unwrap_err();
        assert_eq!(error.public_error().code(), "plugin_operation_busy");
        assert_eq!(host.pack_installation(&other_id).unwrap(), survivor_before);
        assert!(shared_executable.is_file());
        runner.release.notify_one();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(plugins.uninstall_pack(request), probe)
    })
    .await
    .expect("overlapping Pack uninstall and timeout must complete");
    let result = result.unwrap();
    assert_eq!(result.failed, None);
    assert!(result.removed_member_ids.contains(&HOOK_ID.to_owned()));
    assert!(result.removed_member_ids.contains(&tail_id));
    assert_eq!(
        *runner.calls.lock().unwrap(),
        vec![executable.clone(), executable]
    );
    assert!(!member_installed(dir.path(), HOOK_MEMBER, "0.1.0"));
    assert!(!member_installed(dir.path(), TAIL, "1.0.0"));
    assert!(shared_executable.is_file());
    assert_eq!(result.hook_deinit_reports.len(), 1);
    let report = &result.hook_deinit_reports[0];
    assert_eq!(report.plugin_id, HOOK_ID);
    assert_eq!(report.phase, HookLifecyclePhase::Deinit);
    let HookLifecycleOutcome::Failed {
        exit_code, reason, ..
    } = &report.outcome
    else {
        panic!("expected timeout: {report:?}")
    };
    assert_eq!(*exit_code, None);
    assert!(reason.contains("120 seconds"));
    assert_eq!(report.output, "e".repeat(4096));
    assert!(report.output_truncated);
    assert!(host.pack_installation(PACK_ID).unwrap().is_none());
    assert_eq!(
        SqlitePackInstallationRepository::new(pool)
            .load_member(&other_id, &shared_id)
            .unwrap()
            .unwrap()
            .ownership,
        ora_db::PackMemberOwnership::Adopted
    );
}
