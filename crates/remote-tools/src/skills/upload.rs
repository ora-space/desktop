//! Copying a skill to a server.

use futures_util::{StreamExt, TryStreamExt, stream};
use ora_remote::{CallError, HelperLink};
use ora_remote_protocol::{
    Bytes, CommitPackage, OpenPackage, OpenPackageReply, RemotePath, UploadChunk, UploadId,
};

use super::SkillPackage;

/// Small enough that other calls get their turn in between on a slow line.
const CHUNK_BYTES: usize = 32 * 1024;
/// Pieces on their way at the same time, so that a skill of many small files does not take one
/// round trip for each.
const CHUNKS_IN_FLIGHT: usize = 32;

/// Makes sure that the server has a complete copy of the skill, and returns its directory there.
///
/// An unmodified copy is used again, which also counts as a use of it. Repeating an interrupted
/// upload is always safe: a copy becomes visible only when it is complete.
pub async fn upload(link: &HelperLink, package: &SkillPackage) -> Result<RemotePath, CallError> {
    let open = OpenPackage {
        name: package.name.clone(),
        manifest: package.manifest().clone(),
    };
    let upload = match link.call(&open).await? {
        OpenPackageReply::Ready(ready) => return Ok(ready.directory),
        OpenPackageReply::Upload(upload) => upload,
    };
    // The requests leave in the order of the stream, as the server needs the pieces of a file.
    stream::iter(chunks(&upload, package.contents()))
        .map(|chunk| async move { link.call(&chunk).await })
        .buffered(CHUNKS_IN_FLIGHT)
        .try_for_each(|_| async { Ok(()) })
        .await?;
    Ok(link.call(&CommitPackage { upload }).await?.directory)
}

/// The pieces of all files. Empty files have none.
fn chunks<'a>(
    upload: &'a UploadId,
    contents: impl Iterator<Item = &'a [u8]>,
) -> impl Iterator<Item = UploadChunk> {
    (0_u32..).zip(contents).flat_map(move |(file, content)| {
        (0_u64..)
            .step_by(CHUNK_BYTES)
            .zip(content.chunks(CHUNK_BYTES))
            .map(move |(offset, data)| UploadChunk {
                upload: upload.clone(),
                file,
                offset,
                data: Bytes(data.to_vec()),
            })
    })
}
