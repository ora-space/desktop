mod chat_document;
mod chat_drop;
mod cli;
mod cloud_connection;
mod commands;
mod desktop_toast;
mod diagnostic_export;
mod diagnostic_logs;
mod error;
mod instance;
mod main_window;
mod marketplace_sync;
mod network_proxy;
mod open_external;
mod open_location;
mod remote_connection;
mod secure_storage;
mod startup_failure;
mod state;
mod stream_forwarding;
mod stream_registry;
mod surface;
mod update;
mod workspace_files;

use crate::error::DesktopBootstrapError;
use crate::state::{BundledBinaryPaths, DesktopRuntimeGuard, DesktopState};
use crate::update::DesktopUpdateMode;
use ora_backend::{Backend, BackendPaths, Settings};
use ora_logging::{
    FileLoggingConfig, LogLevel, LogOutput, LoggingConfig, RotationPolicy, init_logging, ora_error,
    ora_info, ora_warn, register_gitlancer_logger,
};
use ora_runtime_settings::RuntimeLogLevelManager;
use std::cell::Cell;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use tauri::{Emitter, Manager, webview::PageLoadEvent};

/// Expands the shared command registry (`app_commands.rs`) into the Tauri invoke handler.
///
/// The build script reads the same file to produce the ACL manifest, so a command cannot be
/// registered here without also entering ACL enforcement.
macro_rules! desktop_command_registry {
    (@stream $stream:path, $($command:path),* $(,)?) => {{
        let fallback: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool =
            tauri::generate_handler![$($command),*];
        move |invoke: tauri::ipc::Invoke<tauri::Wry>| {
            if invoke.message.command() == commands::stream::STREAM_CONTRACT_COMMAND {
                $stream(invoke)
            } else {
                fallback(invoke)
            }
        }
    }};
}

/// Logs emitted before storage opens use the same explicit default as an unset preference.
const DEFAULT_DESKTOP_LOG_LEVEL: LogLevel = LogLevel::Debug;

/// The directory name under the user home where Ora-owned plugins and worktrees live.
const ORA_HOME_DIRECTORY_NAME: &str = ".ora";

/// Shares the backend's persisted settings with Tauri commands that only need Settings.
fn register_settings_state<R: tauri::Runtime>(app: &tauri::AppHandle<R>, backend: &Backend) {
    app.manage(backend.settings().clone());
}

/// Starts the Tauri application with the persisted shared Backend and command adapters.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Help and version must not build a window or open the database. A second
    // `ora-desktop --version` used to boot the whole application and mark live
    // workflow runs as interrupted by a restart.
    match cli::classify_args(std::env::args_os()) {
        cli::CliAction::Help => {
            cli::print_help();
            std::process::exit(0);
        }
        cli::CliAction::Version => {
            cli::print_version();
            std::process::exit(0);
        }
        cli::CliAction::Run => {}
    }
    let builder = surface::register_workbench_protocol(tauri::Builder::default())
        // Reveal the main window only once its splash has painted, so the logo is
        // centered from the moment the interface opens instead of showing a blank
        // window while the shell (and backend) initialize.
        .on_page_load(|webview, payload| {
            if webview.label() == "main"
                && payload.event() == PageLoadEvent::Started
                && let Some(state) = webview.app_handle().try_state::<DesktopState>()
            {
                state.streams.replace_document();
            }
            if webview.label() == "main"
                && webview
                    .app_handle()
                    .try_state::<startup_failure::StartupFailed>()
                    .is_none()
            {
                let _ = webview.window().show();
            }
        });
    let run_result = builder
        // The plugin exits a second process during its own setup, before this
        // process reaches backend bootstrap. The callback runs in the process
        // that already owns the window. An `ora://` link the browser opens is
        // such a second launch; its arguments are ignored on purpose: the
        // protocol only raises the window and is never an input channel.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if app.try_state::<startup_failure::StartupFailed>().is_none() {
                main_window::raise(app);
            }
        }))
        // Registers the `ora` scheme declared in tauri.conf.json; Ora handles no
        // links itself beyond the window raise above.
        .plugin(tauri_plugin_deep_link::init())
        // Regaining focus is when someone may have just revoked or re-approved access elsewhere,
        // so the Cloud token is re-checked then (the service throttles it).
        .manage(chat_drop::Drops::default())
        .on_window_event(|window, event| {
            chat_drop::capture(window, event);
            if window.label() == "main"
                && matches!(event, tauri::WindowEvent::Focused(true))
                && let Some(state) = window.app_handle().try_state::<DesktopState>()
            {
                state.cloud_connection.window_focused();
            }
        })
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .manage(desktop_toast::DesktopToasts::default())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            // Defer the heavy bootstrap (Backend open, SQLite, migrations) to a
            // background thread so `setup` returns immediately. The WebView then
            // paints the inline splash right away instead of holding a blank
            // window while the database initializes. The shell is revealed only
            // once the backend is ready (`ora-app-ready`), so there is no white
            // gap before or after the logo either.
            let handle = app.handle().clone();
            spawn_desktop_bootstrap(move || match bootstrap_desktop(&handle) {
                Ok(DesktopBootstrap::Ready(ready)) => {
                    let (state, guard) = *ready;
                    ora_info!(
                        message = "bundled binary paths registered",
                        ripgrep_path = %state.binary_paths.ripgrep_path().display(),
                        deno_path = %state.binary_paths.deno_path().display(),
                        reaper_path = %state.binary_paths.reaper_path().display(),
                    );
                    surface::install(&handle, &state.surfaces, &state.backend);
                    register_settings_state(&handle, &state.backend);
                    handle.manage(state);
                    handle.manage(guard);
                    let _ = handle.emit_to("main", "ora-app-ready", ());
                }
                Ok(DesktopBootstrap::AlreadyRunning) => {
                    // The database was not opened. Leave through Tauri so
                    // RunEvent::Exit still runs. AppHandle::exit falls back to
                    // process::exit when the runtime cannot accept the request,
                    // which is what keeps this process from staying up with no
                    // backend if the event loop is not ready yet.
                    handle.exit(0);
                }
                Err(error) => startup_failure::show(&handle, &error),
            });
            Ok(())
        })
        .invoke_handler(include!("app_commands.rs"))
        .build(tauri::generate_context!())
        .map(|app| {
            let requested_exit_code = Rc::new(Cell::new(None));
            let event_exit_code = Rc::clone(&requested_exit_code);
            let runtime_exit_code = app.run_return(move |handle, event| match event {
                tauri::RunEvent::ExitRequested {
                    code: Some(code), ..
                } => {
                    event_exit_code.set(Some(code));
                }
                tauri::RunEvent::Exit => {
                    if let Some(state) = handle.try_state::<DesktopState>() {
                        state.backend.native_sessions().shutdown();
                        state.streams.shutdown();
                        remote_connection::shut_down(&state.remote_connections);
                    }
                }
                _ => {}
            });
            // Wry emits the requested code but returns its event loop's own status.
            requested_exit_code.get().unwrap_or(runtime_exit_code)
        });
    // Tauri has released managed backend state at this point, so process owners already had an
    // opportunity to shut down gracefully. Give the independent reaper a bounded additional
    // wait; an old generation's lock still excludes destructive admission until it is stopped.
    if let Err(error) = ora_process::shutdown_reaper_within(Duration::from_secs(5)) {
        if error.kind() == std::io::ErrorKind::TimedOut {
            ora_warn!(error = %error, "Desktop exiting while reaper cleanup remains outstanding");
        } else {
            ora_error!(
                message = "process reaper failed during Desktop shutdown",
                error = %error,
            );
        }
    }
    std::process::exit(run_result.expect("error while running tauri application"));
}

/// Runs blocking startup off the UI thread. Recovery may dispatch async agent work.
fn spawn_desktop_bootstrap(bootstrap: impl FnOnce() + Send + 'static) {
    tauri::async_runtime::spawn_blocking(bootstrap);
}

/// Startup either owns the data directory or must leave because another process does.
///
/// `Ready` is boxed so the exit result is not the size of the whole desktop state.
/// `AlreadyRunning` carries nothing, and the state is built only on the path that
/// opens the backend.
enum DesktopBootstrap {
    /// This process holds the instance lock and may serve the window.
    Ready(Box<(DesktopState, DesktopRuntimeGuard)>),
    /// Another live process holds the lock. The database was not opened.
    AlreadyRunning,
}

/// Resolves Desktop paths and constructs configuration, logging, and Backend state.
///
/// [`DesktopBootstrap::AlreadyRunning`] has not opened the database. The caller
/// exits through Tauri instead of continuing into the boot sweep.
fn bootstrap_desktop(app: &tauri::AppHandle) -> Result<DesktopBootstrap, DesktopBootstrapError> {
    let app_data_directory = desktop_data_directory(app)?;
    // Take the instance lock before logging, plugins, or SQLite. The boot sweep
    // inside Backend::open assumes the previous process is dead; the lock is that
    // proof. A busy lock means a live owner, so this process must not open the
    // database or mark its runs interrupted.
    let instance_lock = match instance::acquire_desktop_instance(&app_data_directory) {
        Ok(instance::DesktopInstance::Acquired(lock)) => lock,
        Ok(instance::DesktopInstance::AlreadyRunning { path }) => {
            // A GUI-subsystem build has no stderr, so eprintln would vanish for a
            // terminal launch. This is the same stdout / parent-console path as
            // --version. Returning here must not open SQLite.
            cli::write_parent_console(&format!(
                "Ora Desktop is already running (lock {}); this process will exit without opening the database.",
                path.display()
            ));
            return Ok(DesktopBootstrap::AlreadyRunning);
        }
        Err(error) => return Err(DesktopBootstrapError::InstanceLock(error)),
    };
    let home_directory = desktop_home_directory(app)?;
    let resolved_timezone = read_system_timezone();
    let logging = initialize_desktop_logging(&app_data_directory, resolved_timezone.timezone)?;
    let (logging_guard, level_control) = logging.into_parts();
    // Keep the writer alive even if later startup stages fail and must report the error.
    app.manage(logging_guard);
    match &resolved_timezone.warning {
        Some(DesktopTimezoneWarning::SystemRead { error }) => {
            ora_warn!(
                message = "failed to read the system timezone, falling back to UTC",
                source = "system_timezone",
                error = %error,
                fallback_timezone = %resolved_timezone.timezone,
            );
        }
        Some(DesktopTimezoneWarning::InvalidTimezone { timezone }) => {
            ora_warn!(
                message = "invalid IANA system timezone, falling back to UTC",
                source = "system_timezone",
                timezone,
                fallback_timezone = %resolved_timezone.timezone,
            );
        }
        None => {}
    }
    register_gitlancer_logger();
    let binary_paths = match BundledBinaryPaths::resolve() {
        Ok(paths) => paths,
        Err(error) => {
            ora_error!(
                message = "required bundled binary is unavailable; stopping Desktop startup",
                error = %error,
            );
            return Err(error.into());
        }
    };
    ora_process::initialize_reaper_with_generation(binary_paths.reaper_path(), &app_data_directory)
        .map_err(DesktopBootstrapError::ProcessReaper)?;
    let backend_paths = BackendPaths {
        app_data_directory: app_data_directory.clone(),
        home_directory: home_directory.clone(),
        deno_path: binary_paths.deno_path().to_path_buf(),
        relative_path_base: desktop_relative_path_base(&app_data_directory),
        timezone: resolved_timezone.timezone,
    };
    let home_directory = backend_paths.home_directory.clone();
    let backend = Backend::open(backend_paths)?;
    let configured_log_level = tauri::async_runtime::block_on(restore_desktop_log_level(
        backend.settings(),
        &level_control,
    ))?;
    ora_info!(
        message = "logging initialized",
        timezone = %resolved_timezone.timezone,
        timezone_source = "system_timezone",
        log_level = %configured_log_level,
    );
    let workspace_files = Arc::new(workspace_files::WorkspaceFileApi::new(
        binary_paths.ripgrep_path().to_path_buf(),
    ));
    let surfaces = surface::SurfaceService::new(app.clone(), backend.plugins().gateway());
    let update = update::UpdateService::start(
        app.clone(),
        backend.settings().clone(),
        &home_directory,
        resolved_timezone.timezone,
        if cfg!(debug_assertions) {
            DesktopUpdateMode::Disabled
        } else {
            DesktopUpdateMode::Enabled
        },
    )
    .map_err(DesktopBootstrapError::Update)?;
    // Unlike release updates, a marketplace refresh only rebuilds a cached listing, so it runs in
    // development builds too rather than staying untested until a packaged release.
    let marketplace_sync = marketplace_sync::MarketplaceSyncService::start(
        app.clone(),
        backend.plugins(),
        resolved_timezone.timezone,
    )
    .map_err(DesktopBootstrapError::MarketplaceSync)?;
    let cloud_connection = cloud_connection::start(app.clone(), backend.settings().clone());
    let remote_connections = remote_connection::open(&backend, &app_data_directory);
    let remote_projects = backend.remote_projects(remote_connections.clone());
    let remote_agents = backend.remote_agents();
    tauri::async_runtime::spawn(remote_agents.clone().watch());
    let runtime_log_level = RuntimeLogLevelManager::new(
        level_control,
        backend.settings().preferred_log_level_store(),
        configured_log_level,
    );
    Ok(DesktopBootstrap::Ready(Box::new((
        DesktopState {
            backend,
            update,
            cloud_connection,
            remote_connections,
            remote_agents,
            remote_projects,
            runtime_log_level,
            workspace_files,
            binary_paths,
            streams: stream_registry::StreamRegistry::default(),
            export_write_locks: ora_utils::fs::PathWriteLocks::default(),
            surfaces,
        },
        DesktopRuntimeGuard {
            _marketplace_sync: marketplace_sync,
            _instance_lock: instance_lock,
        },
    ))))
}

/// Resolves the Ora home (`~/.ora`) that holds plugins, the marketplace cache and worktrees.
fn desktop_home_directory(
    app: &tauri::AppHandle,
) -> Result<std::path::PathBuf, DesktopBootstrapError> {
    // Native smoke tests launch the debug app against a disposable plugin and worktree store.
    #[cfg(debug_assertions)]
    if let Some(home_directory) = std::env::var_os("ORA_DESKTOP_TEST_HOME") {
        return Ok(home_directory.into());
    }
    let user_home_directory = app
        .path()
        .home_dir()
        .map_err(DesktopBootstrapError::OraHomeDirectory)?;
    Ok(user_home_directory.join(ORA_HOME_DIRECTORY_NAME))
}

/// Resolves the configured Desktop data root or falls back to Tauri's application data directory.
fn desktop_data_directory(
    app: &tauri::AppHandle,
) -> Result<std::path::PathBuf, DesktopBootstrapError> {
    if let Some(configured) = std::env::var_os("ORA_DATA_DIR") {
        let configured = std::path::PathBuf::from(configured);
        if configured.is_absolute() {
            return Ok(configured);
        }

        return Ok(std::env::current_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .join(configured));
    }

    app.path()
        .app_data_dir()
        .map_err(DesktopBootstrapError::AppDataDirectory)
}

/// Resolves relative local Workspace locations against a stable directory, not process cwd.
///
/// `task run:desktop` points `ORA_DATA_DIR` at the repo `.data` directory shared
/// with the Desktop development environment. Workspace locations in that database are stored relative to
/// the repo root (the data directory's parent). Tauri starts in `src-tauri`, so
/// joining against live `current_dir()` would miss those roots.
fn desktop_relative_path_base(app_data_directory: &Path) -> PathBuf {
    if std::env::var_os("ORA_DATA_DIR").is_some() {
        return app_data_directory
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| app_data_directory.to_path_buf());
    }
    std::env::current_dir().unwrap_or_else(|_| app_data_directory.to_path_buf())
}

/// Carries the startup timezone selected from the operating system and any deferred warning.
#[derive(Clone, Debug, Eq, PartialEq)]
struct ResolvedDesktopTimezone {
    timezone: chrono_tz::Tz,
    warning: Option<DesktopTimezoneWarning>,
}

/// Describes a recoverable Desktop system-timezone failure.
#[derive(Clone, Debug, Eq, PartialEq)]
enum DesktopTimezoneWarning {
    SystemRead { error: String },
    InvalidTimezone { timezone: String },
}

/// Installs Desktop's real process logger before storage is opened, with an explicit default.
fn initialize_desktop_logging(
    app_data_directory: &Path,
    timezone: chrono_tz::Tz,
) -> Result<ora_logging::InitializedLogging, ora_logging::LoggingInitError> {
    init_logging(desktop_logging_config(
        app_data_directory,
        timezone,
        DEFAULT_DESKTOP_LOG_LEVEL,
    ))
}

/// Restores storage before startup proceeds; read failures must not become default preferences.
async fn restore_desktop_log_level(
    settings: &Settings,
    control: &ora_logging::LogLevelControl,
) -> Result<LogLevel, DesktopBootstrapError> {
    let level = settings
        .preferred_log_level()
        .await
        .map_err(|error| DesktopBootstrapError::RuntimePreference(Box::new(error)))?;
    control.set_level(level)?;
    Ok(level)
}

/// Reads the operating system's IANA timezone once for the Desktop process lifetime.
fn read_system_timezone() -> ResolvedDesktopTimezone {
    resolve_system_timezone(iana_time_zone::get_timezone().map_err(|error| error.to_string()))
}

/// Validates an injected system-timezone result so failure branches remain unit-testable.
fn resolve_system_timezone(system_timezone: Result<String, String>) -> ResolvedDesktopTimezone {
    match system_timezone {
        Ok(timezone_name) => {
            let timezone_name = timezone_name.trim().to_string();
            match timezone_name.parse::<chrono_tz::Tz>() {
                Ok(timezone) => ResolvedDesktopTimezone {
                    timezone,
                    warning: None,
                },
                Err(_) => ResolvedDesktopTimezone {
                    timezone: chrono_tz::UTC,
                    warning: Some(DesktopTimezoneWarning::InvalidTimezone {
                        timezone: timezone_name,
                    }),
                },
            }
        }
        Err(error) => ResolvedDesktopTimezone {
            timezone: chrono_tz::UTC,
            warning: Some(DesktopTimezoneWarning::SystemRead { error }),
        },
    }
}

/// Builds the Desktop logging topology rooted in the stable system application directory.
fn desktop_logging_config(
    app_data_directory: &std::path::Path,
    timezone: chrono_tz::Tz,
    level: LogLevel,
) -> LoggingConfig {
    let file = FileLoggingConfig::new(
        app_data_directory.join("logs").join("ora.log"),
        RotationPolicy::Daily,
        NonZeroUsize::new(3).unwrap_or(NonZeroUsize::MIN),
    );
    let output = if cfg!(debug_assertions) {
        LogOutput::StdoutAndFile(file)
    } else {
        LogOutput::File(file)
    };

    LoggingConfig::new(level, output, timezone)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use std::num::NonZeroUsize;

    use ora_backend::{Backend, BackendPaths};
    use ora_logging::{FileLoggingConfig, LogLevel, LogOutput, LoggingConfig, RotationPolicy};
    use tempfile::TempDir;

    use super::{
        DesktopTimezoneWarning, ResolvedDesktopTimezone, desktop_logging_config,
        initialize_desktop_logging, resolve_system_timezone, restore_desktop_log_level,
    };

    /// Boot recovery spawns the agent driver before DesktopState is published.
    #[test]
    fn desktop_bootstrap_can_dispatch_an_async_driver() {
        let (sender, receiver) = std::sync::mpsc::channel();
        super::spawn_desktop_bootstrap(move || {
            tokio::spawn(async move { sender.send(()).unwrap() });
        });
        receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the recovered driver should run on the desktop runtime");
    }

    /// Runs the real startup logger in fresh processes for both first launch and restart.
    #[test]
    fn legacy_log_level_environment_does_not_affect_startup() {
        for value in ["trace", " DEBUG ", "error", "verbose", ""] {
            let directory = TempDir::new().unwrap();
            for expected in ["debug", "warn"] {
                let output = std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "tests::desktop_logging_startup_child",
                        "--ignored",
                        "--nocapture",
                    ])
                    .env("ORA_LOG_LEVEL", value)
                    .env("ORA_TEST_LOGGING_DIRECTORY", directory.path())
                    .env("ORA_TEST_EXPECTED_LOG_LEVEL", expected)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "startup failed for legacy value {value:?}, expected {expected}:\n{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr),
                );
                assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            }
        }
    }

    /// Exercises production initialization without sharing its process-global clock or subscriber.
    #[test]
    #[ignore = "run only by the parent test in an isolated subprocess"]
    fn desktop_logging_startup_child() {
        let directory =
            std::path::PathBuf::from(std::env::var_os("ORA_TEST_LOGGING_DIRECTORY").unwrap());
        let expected = std::env::var("ORA_TEST_EXPECTED_LOG_LEVEL")
            .unwrap()
            .parse::<LogLevel>()
            .unwrap();
        // This child runs only this test. Its real global subscriber must remain active so
        // neither a test clock nor a scoped test dispatcher bypasses production initialization.
        let logging = initialize_desktop_logging(&directory, chrono_tz::Asia::Shanghai).unwrap();
        let (_guard, control) = logging.into_parts();
        assert_eq!(control.current_level().unwrap(), LogLevel::Debug);

        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let backend = Backend::open(test_backend_paths(&directory)).unwrap();
            let restored = restore_desktop_log_level(backend.settings(), &control)
                .await
                .unwrap();
            assert_eq!(
                (restored, control.current_level().unwrap()),
                (expected, expected)
            );
            let manager = ora_runtime_settings::RuntimeLogLevelManager::new(
                control.clone(),
                backend.settings().preferred_log_level_store(),
                restored,
            );
            assert_eq!(
                manager.set_level(LogLevel::Warn).await.unwrap(),
                ora_runtime_settings::RuntimeLogLevelState {
                    configured_level: LogLevel::Warn,
                    effective_level: LogLevel::Warn,
                },
            );
            assert_eq!(control.current_level().unwrap(), LogLevel::Warn);
        });
    }

    /// Distinguishes invalid preferences and real storage failures from an unset preference.
    #[test]
    fn rejects_unreadable_persisted_desktop_log_level() {
        ora_logging::with_trace_logging(|| {
            tokio::runtime::Runtime::new().unwrap().block_on(async {
                for statement in [
                    "INSERT INTO user_config(key, value) VALUES ('log_level', 'verbose')",
                    "DROP TABLE user_config",
                ] {
                    let temp_dir = TempDir::new().unwrap();
                    let backend = Backend::open(test_backend_paths(temp_dir.path())).unwrap();
                    rusqlite::Connection::open(temp_dir.path().join("ora.sqlite3"))
                        .unwrap()
                        .execute(statement, [])
                        .unwrap();
                    let control = ora_logging::test_log_level_control(LogLevel::Debug);
                    assert!(matches!(
                        restore_desktop_log_level(backend.settings(), &control).await,
                        Err(super::DesktopBootstrapError::RuntimePreference(_))
                    ));
                    assert_eq!(control.current_level().unwrap(), LogLevel::Debug);
                }
            })
        });
    }

    /// Verifies the resolved level is preserved in Desktop's fixed output topology.
    #[test]
    fn builds_desktop_logging_config_with_the_resolved_level() {
        let app_data_directory = std::env::temp_dir().join("ora-data");
        let config = desktop_logging_config(
            &app_data_directory,
            chrono_tz::Asia::Shanghai,
            LogLevel::Trace,
        );
        let file = FileLoggingConfig::new(
            app_data_directory.join("logs").join("ora.log"),
            RotationPolicy::Daily,
            NonZeroUsize::new(3).unwrap(),
        );
        let output = if cfg!(debug_assertions) {
            LogOutput::StdoutAndFile(file)
        } else {
            LogOutput::File(file)
        };

        assert_eq!(
            config,
            LoggingConfig::new(LogLevel::Trace, output, chrono_tz::Asia::Shanghai)
        );
    }

    /// Verifies Desktop accepts and trims a system-provided IANA timezone.
    #[test]
    fn resolves_valid_system_timezone() {
        assert_eq!(
            resolve_system_timezone(Ok("  Europe/London  ".to_string())),
            ResolvedDesktopTimezone {
                timezone: chrono_tz::Europe::London,
                warning: None,
            }
        );
    }

    /// Verifies an invalid system timezone remains visible while Desktop safely selects UTC.
    #[test]
    fn falls_back_when_system_timezone_is_invalid() {
        assert_eq!(
            resolve_system_timezone(Ok("London".to_string())),
            ResolvedDesktopTimezone {
                timezone: chrono_tz::UTC,
                warning: Some(DesktopTimezoneWarning::InvalidTimezone {
                    timezone: "London".to_string(),
                }),
            }
        );
    }

    /// Verifies an operating-system lookup failure remains visible while Desktop safely selects UTC.
    #[test]
    fn falls_back_when_system_timezone_lookup_fails() {
        assert_eq!(
            resolve_system_timezone(Err("timezone unavailable".to_string())),
            ResolvedDesktopTimezone {
                timezone: chrono_tz::UTC,
                warning: Some(DesktopTimezoneWarning::SystemRead {
                    error: "timezone unavailable".to_string(),
                }),
            }
        );
    }

    /// Builds a complete Backend path set rooted in one isolated Desktop data directory.
    pub(super) fn test_backend_paths(root: &std::path::Path) -> BackendPaths {
        ora_logging::initialize_test_clock();
        BackendPaths {
            app_data_directory: root.to_path_buf(),
            home_directory: root.to_path_buf(),
            deno_path: std::path::PathBuf::from("deno"),
            relative_path_base: root.to_path_buf(),
            timezone: chrono_tz::UTC,
        }
    }
}
