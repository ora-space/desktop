//! Windows child output whose pending read can be cancelled by dropping the server.
use std::fs::OpenOptions;
use std::io;
use std::process::Stdio;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

/// Creates an overlapped read end and a synchronous writer suitable for inherited child stdio.
/// A random single-instance local pipe avoids both name collisions and remote connections.
pub(crate) async fn create_output_pipe() -> io::Result<(NamedPipeServer, Stdio)> {
    let name = format!(r"\\.\pipe\ora-child-output-{}", uuid::Uuid::new_v4());
    let reader = ServerOptions::new()
        .access_inbound(true)
        .access_outbound(false)
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(&name)?;
    let writer = OpenOptions::new().write(true).open(&name)?;
    reader.connect().await?;
    Ok((reader, Stdio::from(writer)))
}
