//! Length-prefixed frames on a byte stream.
//!
//! A frame is a 32-bit little-endian length and then that many bytes of payload. After any
//! [`FrameError`] the start of the next frame is unknown, so the caller must close the stream.

use std::io::{self, ErrorKind};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The largest payload that a frame can carry. The length prefix is not part of this limit.
pub const MAX_PAYLOAD_BYTES: usize = 1_048_576;

/// The reason that a frame cannot cross the stream.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    /// The payload has no bytes.
    #[error("the frame payload is empty")]
    Empty,
    /// The payload is larger than [`MAX_PAYLOAD_BYTES`]. A sender must split the message.
    #[error("the frame payload has {0} bytes and the limit is {MAX_PAYLOAD_BYTES}")]
    TooLarge(usize),
    /// The stream ended inside a frame.
    #[error("the stream ended inside a frame")]
    Truncated,
    /// The stream failed. `from` lets the `?` operator convert an [`io::Error`] to this variant.
    #[error("the frame stream failed")]
    Io(#[from] io::Error),
}

/// Accepts a payload length from 1 to [`MAX_PAYLOAD_BYTES`].
fn check_length(length: usize) -> Result<usize, FrameError> {
    match length {
        0 => Err(FrameError::Empty),
        1..=MAX_PAYLOAD_BYTES => Ok(length),
        _ => Err(FrameError::TooLarge(length)),
    }
}

/// Reads the payload of the next frame, or returns `None` when the stream ends between two frames.
///
/// The function checks the length before it allocates memory for the payload.
///
/// This function is not cancel safe. If the caller drops the future, the bytes that it read are
/// lost and the caller must close the stream. Give the reader its own task instead of a
/// `tokio::select!` branch.
///
/// # Errors
///
/// Returns a [`FrameError`] when the length is not valid, or the stream fails or ends too early.
pub async fn read_frame<R>(reader: &mut R) -> Result<Option<Vec<u8>>, FrameError>
where
    R: AsyncRead + Unpin,
{
    let mut header = [0; 4];
    let mut filled = 0;
    // A stream can return fewer bytes than requested. Zero bytes means that the stream ended.
    while filled < header.len() {
        match reader.read(&mut header[filled..]).await? {
            0 if filled == 0 => return Ok(None),
            0 => return Err(FrameError::Truncated),
            count => filled += count,
        }
    }

    // A length that does not fit in `usize` is above the limit on every platform.
    let length = usize::try_from(u32::from_le_bytes(header)).unwrap_or(usize::MAX);
    let mut payload = vec![0; check_length(length)?];
    match reader.read_exact(&mut payload).await {
        Ok(_) => Ok(Some(payload)),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => Err(FrameError::Truncated),
        Err(error) => Err(error.into()),
    }
}

/// Writes `payload` as one frame and flushes the stream.
///
/// This function is not cancel safe. If the caller drops the future, a part of the frame can be on
/// the stream and the caller must close it.
///
/// # Errors
///
/// Returns [`FrameError::Empty`] or [`FrameError::TooLarge`] before it writes a byte. Returns
/// [`FrameError::Io`] when the stream fails.
pub async fn write_frame<W>(writer: &mut W, payload: &[u8]) -> Result<(), FrameError>
where
    W: AsyncWrite + Unpin,
{
    let length = check_length(payload.len())?;
    // The limit is far below `u32::MAX`, so the conversion cannot fail.
    let header = u32::try_from(length).map_err(|_| FrameError::TooLarge(length))?;
    writer.write_all(&header.to_le_bytes()).await?;
    writer.write_all(payload).await?;
    writer.flush().await?;
    Ok(())
}
