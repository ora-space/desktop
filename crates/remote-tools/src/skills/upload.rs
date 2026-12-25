//! Copying a skill to a server.

use futures_util::{StreamExt, TryStreamExt, stream};
use ora_remote::{CallError, HelperLink};
use ora_remote_protocol::{
    Bytes, CommitPackage, OpenPackage, OpenPackageReply, RemotePath, UploadChunk, UploadId,
};

use tokio::sync::watch;

use super::{SkillPackage, UploadProgress};

/// Small enough that other calls get their turn in between on a slow line.
const CHUNK_BYTES: usize = 32 * 1024;
/// Files on their way at the same time, so that a skill of many small files does not take one round
/// trip for each.
const FILES_IN_FLIGHT: usize = 32;

/// Makes sure that the server has a complete copy of the skill, and returns its directory there.
///
/// An unmodified copy is used again, which also counts as a use of it. Repeating an interrupted
/// upload is always safe: a copy becomes visible only when it is complete.
pub async fn upload(
    link: &HelperLink,
    package: &SkillPackage,
    progress: &watch::Sender<Option<UploadProgress>>,
) -> Result<RemotePath, CallError> {
    let open = OpenPackage {
        name: package.name.clone(),
        manifest: package.manifest().clone(),
    };
    let upload = match link.call(&open).await? {
        OpenPackageReply::Ready(ready) => return Ok(ready.directory),
        OpenPackageReply::Upload(upload) => upload,
    };
    let total = package.contents().map(|content| content.len() as u64).sum();
    progress.send_replace(Some(UploadProgress { sent: 0, total }));
    let files: Vec<_> = (0_u32..)
        .zip(package.contents())
        .map(|(file, content)| send_file(link, &upload, file, content, progress))
        .collect();
    stream::iter(files)
        .buffer_unordered(FILES_IN_FLIGHT)
        .try_for_each(|()| async { Ok(()) })
        .await?;
    Ok(link.call(&CommitPackage { upload }).await?.directory)
}

/// Sends the pieces of one file; an empty file has none.
///
/// The server takes them only in order, and requests that wait for the line at the same time may
/// leave in another one. So each piece waits for the answer to the one before.
async fn send_file(
    link: &HelperLink,
    upload: &UploadId,
    file: u32,
    content: &[u8],
    progress: &watch::Sender<Option<UploadProgress>>,
) -> Result<(), CallError> {
    for (offset, data) in (0_u64..)
        .step_by(CHUNK_BYTES)
        .zip(content.chunks(CHUNK_BYTES))
    {
        let chunk = UploadChunk {
            upload: upload.clone(),
            file,
            offset,
            data: Bytes(data.to_vec()),
        };
        link.call(&chunk).await?;
        progress.send_modify(|progress| {
            if let Some(progress) = progress {
                progress.sent += data.len() as u64;
            }
        });
    }
    Ok(())
}
