use tracing_subscriber::Registry;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::Layer;
use tracing_subscriber::prelude::*;

use crate::{LogLevel, LogLevelControl};

/// Initializes the clock prerequisite for integration tests that compose production adapters.
///
/// Subscriber installation remains test-scoped. Repeated callers retain the first configured
/// timezone, just as production does; deterministic timestamp tests should inject their own clock.
pub fn initialize_test_clock() {
    let _ = crate::clock::initialize(chrono_tz::Asia::Shanghai);
}

/// Creates an isolated reload control for higher-level state and adapter tests.
#[doc(hidden)]
pub fn test_log_level_control(level: LogLevel) -> LogLevelControl {
    LogLevelControl::scoped_for_tests(level)
}

/// Runs one test body under a TRACE-enabled subscriber so shared callsites stay observable.
pub fn with_trace_logging<R>(action: impl FnOnce() -> R) -> R {
    let subscriber = tracing_subscriber::registry().with(LevelFilter::TRACE);

    tracing::subscriber::with_default(subscriber, action)
}

/// Runs one test body under a TRACE-enabled subscriber that records structured logging events.
pub fn with_recorded_trace_logging<L, R>(layer: L, action: impl FnOnce() -> R) -> R
where
    L: Layer<Registry> + Send + Sync + 'static,
{
    let subscriber = tracing_subscriber::registry()
        .with(layer)
        .with(LevelFilter::TRACE);

    tracing::subscriber::with_default(subscriber, action)
}

/// Runs one test body under a TRACE-enabled subscriber and returns everything it logged as text.
///
/// For asserting that a value never reaches the log: the text holds every event's message and
/// fields exactly as a log line would render them.
pub fn capture_trace_logging<R>(action: impl FnOnce() -> R) -> (R, String) {
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    /// Appends every write to a shared buffer so the test can read it back afterwards.
    struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let buffer = Arc::new(Mutex::new(Vec::new()));
    let writer = Arc::clone(&buffer);
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || SharedBuffer(Arc::clone(&writer)))
        .finish();
    let result = tracing::subscriber::with_default(subscriber, action);
    let logged = buffer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    (result, String::from_utf8_lossy(&logged).into_owned())
}
