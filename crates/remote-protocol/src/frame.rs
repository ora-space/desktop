//! The byte envelope: a 4-byte big-endian length, a 1-byte type tag, and the payload. The length
//! counts the tag and the payload. Version 1 of the protocol only uses JSON payloads.

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io::{self, Read, Write};
use thiserror::Error;
#[cfg(feature = "tokio")]
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Frame tag identifying a JSON payload.
pub const JSON_FRAME_TYPE: u8 = 0x01;
/// Largest complete frame, including its type tag. It leaves room for a file of the largest
/// editable size after JSON escaping.
pub const MAX_FRAME_LENGTH: usize = 64 * 1024 * 1024;
/// Length prefix plus type tag.
const HEADER_LENGTH: usize = 5;

/// Why a frame could not be exchanged. Every variant except `Io` means the peer does not speak
/// this protocol or the stream lost its frame boundaries, so the stream cannot be used further.
#[derive(Debug, Error)]
pub enum FrameError {
    #[error("frame I/O failed")]
    Io(#[from] io::Error),
    #[error("frame length {length} is outside the supported range")]
    InvalidLength { length: usize },
    #[error("unsupported frame type {frame_type}")]
    UnsupportedType { frame_type: u8 },
    #[error("failed to encode a message as JSON")]
    Encode(#[source] serde_json::Error),
    #[error("failed to decode a message from JSON")]
    Decode(#[source] serde_json::Error),
}

/// Encodes one message as a complete frame. A message too large for a frame is refused before a
/// single byte is sent, so the peer cannot have acted on it.
pub fn encode_frame<Message: Serialize>(message: &Message) -> Result<Vec<u8>, FrameError> {
    let mut frame = vec![0, 0, 0, 0, JSON_FRAME_TYPE];
    serde_json::to_writer(&mut frame, message).map_err(FrameError::Encode)?;
    let length = frame.len() - (HEADER_LENGTH - 1);
    let prefix = u32::try_from(length)
        .ok()
        .filter(|_| length <= MAX_FRAME_LENGTH)
        .ok_or(FrameError::InvalidLength { length })?;
    frame[..4].copy_from_slice(&prefix.to_be_bytes());
    Ok(frame)
}

/// Writes one message and flushes it.
pub fn write_frame<Message: Serialize>(
    writer: &mut impl Write,
    message: &Message,
) -> Result<(), FrameError> {
    writer.write_all(&encode_frame(message)?)?;
    writer.flush()?;
    Ok(())
}

/// Reads one message, returning `None` only when the stream ends between two frames.
pub fn read_frame<Message: DeserializeOwned>(
    reader: &mut impl Read,
) -> Result<Option<Message>, FrameError> {
    let mut header = [0; HEADER_LENGTH];
    loop {
        match reader.read(&mut header[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
    reader.read_exact(&mut header[1..])?;
    let mut payload = vec![0; payload_length(header)?];
    reader.read_exact(&mut payload)?;
    serde_json::from_slice(&payload)
        .map(Some)
        .map_err(FrameError::Decode)
}

/// Checks a header before the payload is allocated and returns the payload length.
fn payload_length(header: [u8; HEADER_LENGTH]) -> Result<usize, FrameError> {
    let [first, second, third, fourth, frame_type] = header;
    let length = u32::from_be_bytes([first, second, third, fourth]) as usize;
    if !(1..=MAX_FRAME_LENGTH).contains(&length) {
        return Err(FrameError::InvalidLength { length });
    }
    if frame_type != JSON_FRAME_TYPE {
        return Err(FrameError::UnsupportedType { frame_type });
    }
    Ok(length - 1)
}

/// [`write_frame`] for an async stream.
#[cfg(feature = "tokio")]
pub async fn write_frame_async<Message: Serialize>(
    writer: &mut (impl AsyncWrite + Unpin),
    message: &Message,
) -> Result<(), FrameError> {
    writer.write_all(&encode_frame(message)?).await?;
    writer.flush().await?;
    Ok(())
}

/// [`read_frame`] for an async stream. It is not cancel safe: a dropped read loses the frame
/// boundary, so one task must own the reading side.
#[cfg(feature = "tokio")]
pub async fn read_frame_async<Message: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
) -> Result<Option<Message>, FrameError> {
    let mut header = [0; HEADER_LENGTH];
    if reader.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..]).await?;
    let mut payload = vec![0; payload_length(header)?];
    reader.read_exact(&mut payload).await?;
    serde_json::from_slice(&payload)
        .map(Some)
        .map_err(FrameError::Decode)
}
