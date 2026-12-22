mod identity;
mod reaper;
mod spec;
mod tokio_process;
mod traits;
mod tree;
#[cfg(windows)]
mod windows_output_pipe;

pub use identity::ProcessIdentity;
pub use reaper::{
    initialize_reaper, initialize_reaper_with_generation, previous_reaper_generations,
    reaper_has_exited, run_reaper, shutdown_reaper, shutdown_reaper_within,
};
pub use spec::{ProcessSpec, ProcessStdio};
pub use tokio_process::{ProcessEnvironment, TokioManagedProcess, TokioProcessSpawner};
pub use traits::{ManagedProcess, ProcessSpawner};
