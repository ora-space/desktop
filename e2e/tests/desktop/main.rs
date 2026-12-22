//! Desktop integration test crate.

mod core;
#[path = "../support/git_fixture.rs"]
mod git_fixture;
mod setup;

/// Cross-version test probe: open an already populated isolated data root with the historical Backend.
#[test]
#[ignore]
fn v32_open_historical_backend() -> Result<(), Box<dyn std::error::Error>> {
    use ora_backend::{Backend, BackendPaths};
    use ora_logging::{LogLevel, LogOutput, LoggingConfig, init_logging};
    let root =
        std::path::PathBuf::from(std::env::var_os("ORA_V32_TEST_ROOT").ok_or("missing root")?);
    let _log = init_logging(LoggingConfig::new(
        LogLevel::Warn,
        LogOutput::Stdout,
        chrono_tz::Asia::Shanghai,
    ))?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let backend = Backend::open(BackendPaths {
                app_data_directory: root.join("app_data"),
                home_directory: root.join("home"),
                deno_path: "deno".into(),
                relative_path_base: root,
                timezone: chrono_tz::Asia::Shanghai,
            })?;
            drop(backend);
            Ok(())
        })
}
