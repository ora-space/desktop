use super::{
    OraInfo, PackageError, PackageKind, PackagePlan, PluginPlan, SessionPlan, UnreadablePlugin,
    write_package,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Lays out an Ora log directory, a plugin log tree and a session history under one temp root.
struct Fixture {
    temp: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            temp: TempDir::new().unwrap(),
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.temp.path().join(relative)
    }

    fn write(&self, relative: &str, content: &str) {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn plan(&self, kind: PackageKind, session: Option<SessionPlan>) -> PackagePlan {
        PackagePlan {
            kind,
            exported_at: "2026-12-03T10:00:00+08:00".to_owned(),
            ora: OraInfo {
                version: "1.2.3".to_owned(),
                build: "release",
                os: "linux",
                arch: "aarch64",
                runtime_log_level: "info".to_owned(),
            },
            data_directory: self.path("data"),
            plugin_home: self.path("home"),
            ora_log_directory: self.path("data/logs"),
            plugins: vec![
                plugin(self, "ora", "claude", "Debug"),
                plugin(self, "ora", "fresh", "Info"),
            ],
            unreadable_plugins: Vec::new(),
            session,
        }
    }

    fn session_plan(&self, id: &str) -> SessionPlan {
        SessionPlan {
            session_id: id.to_owned(),
            agent_ref: Some("ora.claude".to_owned()),
            agent_session_id: Some("provider-1".to_owned()),
            prompt_inactivity: "wait",
            history_path: self.path(&format!("data/sessions/ab/cd/{id}.jsonl")),
        }
    }
}

fn plugin(fixture: &Fixture, namespace: &str, name: &str, level: &str) -> PluginPlan {
    PluginPlan {
        id: format!("{namespace}.{name}"),
        namespace: namespace.to_owned(),
        name: name.to_owned(),
        version: "0.1.0".to_owned(),
        log_level: level.to_owned(),
        log_directory: fixture.path(&format!("home/plugins/logs/{namespace}/{name}")),
    }
}

fn read_archive(path: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut archive = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    (0..archive.len())
        .map(|index| {
            let mut entry = archive.by_index(index).unwrap();
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            (entry.name().to_owned(), content)
        })
        .collect()
}

fn manifest(entries: &BTreeMap<String, Vec<u8>>) -> Value {
    serde_json::from_slice(&entries["manifest.json"]).unwrap()
}

/// Only dated Ora logs, installed plugins' active and recovered logs go in; locks, temporary
/// files and a malformed date stay out, and a plugin with no log yet is listed as skipped.
#[test]
fn the_logs_package_holds_only_allowlisted_files_and_lists_what_was_skipped() {
    let fixture = Fixture::new();
    fixture.write("data/logs/ora.log.2026-12-02", "yesterday\n");
    fixture.write("data/logs/ora.log.2026-12-03", "today\n");
    fixture.write("data/logs/ora.log.tomorrow", "bad name");
    fixture.write("data/logs/other.txt", "unrelated");
    fixture.write("home/plugins/logs/ora/claude/plugin.log", "plugin\n");
    fixture.write(
        "home/plugins/logs/ora/claude/plugin.recovered-1.log",
        "torn",
    );
    fixture.write("home/plugins/logs/ora/claude/plugin.lock", "lock");
    fixture.write("home/plugins/logs/ora/claude/notes.txt", "notes");
    fs::create_dir_all(fixture.path("home/plugins/logs/ora/fresh")).unwrap();
    let out = fixture.path("out.zip");

    write_package(&fixture.plan(PackageKind::Logs, None), &out, || Ok(())).unwrap();

    let entries = read_archive(&out);
    assert_eq!(
        entries.keys().cloned().collect::<Vec<_>>(),
        vec![
            "manifest.json",
            "ora/ora.log.2026-12-02",
            "ora/ora.log.2026-12-03",
            "plugins/ora/claude/plugin.log",
            "plugins/ora/claude/plugin.recovered-1.log",
        ]
    );
    assert_eq!(
        manifest(&entries),
        json!({
            "format": 1,
            "kind": "logs",
            "exportedAt": "2026-12-03T10:00:00+08:00",
            "ora": {
                "version": "1.2.3", "build": "release", "os": "linux",
                "arch": "aarch64", "runtimeLogLevel": "info"
            },
            "plugins": [
                {"id": "ora.claude", "version": "0.1.0", "logLevel": "Debug"},
                {"id": "ora.fresh", "version": "0.1.0", "logLevel": "Info"}
            ],
            "files": [
                {"path": "ora/ora.log.2026-12-02", "category": "ora", "bytes": 10, "truncated": false},
                {"path": "ora/ora.log.2026-12-03", "category": "ora", "bytes": 6, "truncated": false},
                {"path": "plugins/ora/claude/plugin.log", "category": "plugin", "bytes": 7, "truncated": false},
                {"path": "plugins/ora/claude/plugin.recovered-1.log", "category": "plugin", "bytes": 4, "truncated": false}
            ],
            "skipped": [
                {"source": "plugins/ora/fresh/plugin.log", "reason": "the plugin has not written a log yet"}
            ]
        })
    );
}

/// The session package adds the raw history cut at its last newline and records the session
/// facts, including the prompt-inactivity policy; a broken but newline-terminated line stays.
#[test]
fn the_session_package_adds_whole_history_lines_and_session_facts() {
    let fixture = Fixture::new();
    fixture.write("data/logs/ora.log.2026-12-03", "today\n");
    fixture.write(
        "data/sessions/ab/cd/abcd-1.jsonl",
        "{\"seq\":0}\n{ broken\n{\"seq\":1}\n{\"seq\":",
    );
    let out = fixture.path("out.zip");
    let plan = fixture.plan(PackageKind::Session, Some(fixture.session_plan("abcd-1")));

    write_package(&plan, &out, || Ok(())).unwrap();

    let entries = read_archive(&out);
    let document = manifest(&entries);
    assert_eq!(
        String::from_utf8(entries["session/abcd-1.jsonl"].clone()).unwrap(),
        "{\"seq\":0}\n{ broken\n{\"seq\":1}\n"
    );
    assert_eq!(
        (document["kind"].clone(), document["session"].clone()),
        (
            json!("session"),
            json!({
                "id": "abcd-1", "agentRef": "ora.claude",
                "agentSessionId": "provider-1", "promptInactivity": "wait"
            })
        )
    );
    assert!(
        document["files"].as_array().unwrap().contains(&json!({
            "path": "session/abcd-1.jsonl", "category": "session", "bytes": 29, "truncated": true
        })),
        "{document}"
    );
}

/// A session that has never recorded history is skipped, not an error, and the package is
/// still published.
#[test]
fn a_session_without_history_is_skipped_and_the_package_still_publishes() {
    let fixture = Fixture::new();
    fixture.write("data/logs/ora.log.2026-12-03", "today\n");
    let out = fixture.path("out.zip");
    let plan = fixture.plan(PackageKind::Session, Some(fixture.session_plan("abcd-2")));

    write_package(&plan, &out, || Ok(())).unwrap();

    let skipped = manifest(&read_archive(&out))["skipped"].clone();
    assert!(
        skipped
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["source"] == "session/abcd-2.jsonl"),
        "{skipped}"
    );
}

/// A missing Ora log directory is listed as skipped instead of failing the export.
#[test]
fn a_missing_log_directory_is_skipped() {
    let fixture = Fixture::new();
    let out = fixture.path("out.zip");

    write_package(&fixture.plan(PackageKind::Logs, None), &out, || Ok(())).unwrap();

    let skipped = manifest(&read_archive(&out))["skipped"].clone();
    assert!(
        skipped
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["source"] == "ora")
    );
}

/// A symlinked plugin log is never packaged and a file outside its root is never read.
#[cfg(unix)]
#[test]
fn a_linked_plugin_log_is_skipped_and_its_target_is_never_packaged() {
    let fixture = Fixture::new();
    fixture.write("data/logs/ora.log.2026-12-03", "today\n");
    fixture.write("secret/target.log", "TOP-SECRET");
    fs::create_dir_all(fixture.path("home/plugins/logs/ora/claude")).unwrap();
    std::os::unix::fs::symlink(
        fixture.path("secret/target.log"),
        fixture.path("home/plugins/logs/ora/claude/plugin.log"),
    )
    .unwrap();
    let out = fixture.path("out.zip");

    write_package(&fixture.plan(PackageKind::Logs, None), &out, || Ok(())).unwrap();

    let entries = read_archive(&out);
    assert!(
        entries
            .values()
            .all(|bytes| !String::from_utf8_lossy(bytes).contains("TOP-SECRET"))
    );
    assert!(!entries.contains_key("plugins/ora/claude/plugin.log"));
}

/// A log directory replaced by a link to another directory is the same attack one level up: its
/// files must not be packaged under an Ora or plugin name, and the rest of the export goes on.
#[cfg(unix)]
#[test]
fn a_linked_log_directory_is_never_packaged() {
    let fixture = Fixture::new();
    fixture.write("elsewhere/ora.log.2026-12-01", "EXTERNAL-SECRET");
    fixture.write("elsewhere-plugin/plugin.log", "EXTERNAL-SECRET");
    fixture.write("home/plugins/logs/ora/fresh/plugin.log", "fresh\n");
    fs::create_dir_all(fixture.path("data")).unwrap();
    std::os::unix::fs::symlink(fixture.path("elsewhere"), fixture.path("data/logs")).unwrap();
    fs::create_dir_all(fixture.path("home/plugins/logs/ora")).unwrap();
    std::os::unix::fs::symlink(
        fixture.path("elsewhere-plugin"),
        fixture.path("home/plugins/logs/ora/claude"),
    )
    .unwrap();
    let out = fixture.path("out.zip");

    write_package(&fixture.plan(PackageKind::Logs, None), &out, || Ok(())).unwrap();

    let entries = read_archive(&out);
    assert_eq!(
        entries.keys().cloned().collect::<Vec<_>>(),
        vec!["manifest.json", "plugins/ora/fresh/plugin.log"]
    );
    assert!(
        entries
            .values()
            .all(|bytes| !String::from_utf8_lossy(bytes).contains("EXTERNAL-SECRET"))
    );
    // Neither linked directory is listed, so nothing from outside the tree reaches the manifest,
    // and both are recorded as skipped instead of being left out silently.
    let manifest = manifest(&entries);
    let skipped: Vec<&str> = manifest["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["source"].as_str().unwrap())
        .collect();
    assert_eq!(skipped, vec!["ora", "plugins/ora/claude/plugin.log"]);
}

/// The Ora data directory itself may be a link (a relocated data directory), so its logs are
/// still exported.
#[cfg(unix)]
#[test]
fn a_linked_data_directory_is_still_exported() {
    let fixture = Fixture::new();
    fixture.write("real/logs/ora.log.2026-12-03", "today\n");
    let mut plan = fixture.plan(PackageKind::Logs, None);
    plan.plugins.clear();
    std::os::unix::fs::symlink(fixture.path("real"), fixture.path("linked")).unwrap();
    plan.data_directory = fixture.path("linked");
    plan.ora_log_directory = fixture.path("linked/logs");
    let out = fixture.path("out.zip");

    write_package(&plan, &out, || Ok(())).unwrap();

    assert!(read_archive(&out).contains_key("ora/ora.log.2026-12-03"));
}

/// The plugin home may be a link too, and plugin logs still go in: they live under it, not under
/// the data directory.
#[cfg(unix)]
#[test]
fn a_linked_plugin_home_still_exports_plugin_logs() {
    let fixture = Fixture::new();
    fixture.write("real-home/plugins/logs/ora/claude/plugin.log", "plugin\n");
    let mut plan = fixture.plan(PackageKind::Logs, None);
    plan.plugins = vec![plugin(&fixture, "ora", "claude", "Debug")];
    std::os::unix::fs::symlink(fixture.path("real-home"), fixture.path("home")).unwrap();
    let out = fixture.path("out.zip");

    write_package(&plan, &out, || Ok(())).unwrap();

    assert!(read_archive(&out).contains_key("plugins/ora/claude/plugin.log"));
}

/// A directory holding only a recovered log, because the active one was renamed away and not yet
/// recreated, still exports the recovered file and records the missing active log.
#[test]
fn a_plugin_with_only_a_recovered_log_records_the_missing_active_log() {
    let fixture = Fixture::new();
    fixture.write("data/logs/ora.log.2026-12-03", "today\n");
    fixture.write(
        "home/plugins/logs/ora/claude/plugin.recovered-1.log",
        "torn",
    );
    let mut plan = fixture.plan(PackageKind::Logs, None);
    plan.plugins = vec![plugin(&fixture, "ora", "claude", "Debug")];
    let out = fixture.path("out.zip");

    write_package(&plan, &out, || Ok(())).unwrap();

    let entries = read_archive(&out);
    assert!(entries.contains_key("plugins/ora/claude/plugin.recovered-1.log"));
    assert_eq!(
        manifest(&entries)["skipped"],
        json!([{
            "source": "plugins/ora/claude/plugin.log",
            "reason": "the active plugin log is missing"
        }])
    );
}

/// A plugin whose metadata could not be read is listed as skipped and the export still succeeds.
#[test]
fn an_unreadable_plugin_is_skipped_and_the_export_continues() {
    let fixture = Fixture::new();
    fixture.write("data/logs/ora.log.2026-12-03", "today\n");
    let mut plan = fixture.plan(PackageKind::Logs, None);
    plan.plugins.clear();
    plan.unreadable_plugins = vec![UnreadablePlugin {
        id: "ora.broken".to_owned(),
        reason: "the plugin log level could not be read: boom".to_owned(),
    }];
    let out = fixture.path("out.zip");

    write_package(&plan, &out, || Ok(())).unwrap();

    let entries = read_archive(&out);
    assert!(entries.contains_key("ora/ora.log.2026-12-03"));
    assert_eq!(
        manifest(&entries)["skipped"],
        json!([{
            "source": "plugins/ora.broken",
            "reason": "the plugin log level could not be read: boom"
        }])
    );
}

/// A failure after the first entry was written (here a duplicate entry) keeps the existing
/// destination and leaves no temporary file behind.
#[test]
fn a_failed_export_leaves_the_existing_destination_alone() {
    let fixture = Fixture::new();
    fixture.write("data/logs/ora.log.2026-12-03", "today\n");
    fixture.write("home/plugins/logs/ora/claude/plugin.log", "plugin\n");
    fixture.write("out.zip", "previous");
    let out = fixture.path("out.zip");
    let mut plan = fixture.plan(PackageKind::Logs, None);
    // A duplicate archive entry fails after the first copy has been written.
    let duplicate = plan.plugins[0].clone();
    plan.plugins.push(duplicate);
    let entries_before = fs::read_dir(fixture.temp.path()).unwrap().count();

    let error = write_package(&plan, &out, || Ok(())).unwrap_err();

    assert!(matches!(error, PackageError::Entry(_)));
    assert_eq!(fs::read_to_string(&out).unwrap(), "previous");
    assert_eq!(
        fs::read_dir(fixture.temp.path()).unwrap().count(),
        entries_before
    );
}

/// A destination that stops being acceptable while the package is written is not replaced.
#[test]
fn a_rejected_pre_publish_check_leaves_the_existing_destination_alone() {
    let fixture = Fixture::new();
    fixture.write("data/logs/ora.log.2026-12-03", "today\n");
    fixture.write("out.zip", "previous");
    let out = fixture.path("out.zip");
    let mut plan = fixture.plan(PackageKind::Logs, None);
    plan.plugins.clear();

    let error = write_package(&plan, &out, || {
        Err(std::io::Error::other("the destination moved"))
    })
    .unwrap_err();

    assert!(matches!(error, PackageError::Archive(_)));
    assert_eq!(fs::read_to_string(&out).unwrap(), "previous");
}
