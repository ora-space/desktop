use crate::BackendPaths;
use std::path::{Path, PathBuf};

/// Installs a test-thread TRACE subscriber for the lifetime of an awaited async test body.
///
/// `tracing` caches callsite interest, so every test that can emit a shared structured-log
/// callsite must keep it observable. The `set_default` dispatcher guard spans awaited code on the
/// current-thread runtime the backend tests use.
pub(crate) fn trace_logging_guard() -> tracing::dispatcher::DefaultGuard {
    use tracing_subscriber::layer::SubscriberExt;
    let subscriber =
        tracing_subscriber::registry().with(tracing_subscriber::filter::LevelFilter::TRACE);
    tracing::dispatcher::set_default(&tracing::Dispatch::new(subscriber))
}

/// Builds Backend paths with independently selectable application-data and Ora-home roots.
pub(crate) fn backend_paths(app_data_directory: &Path, home_directory: &Path) -> BackendPaths {
    ora_logging::initialize_test_clock();
    BackendPaths {
        app_data_directory: app_data_directory.to_path_buf(),
        home_directory: home_directory.to_path_buf(),
        deno_path: PathBuf::from("deno"),
        relative_path_base: app_data_directory.to_path_buf(),
        timezone: chrono_tz::UTC,
    }
}
