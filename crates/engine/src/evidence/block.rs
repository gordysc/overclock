//! Block files: one compressed message with a header and a checksum.
//!
//! A file is the text `OCBLOCK1`, the length of the header as a 32-bit little-endian number, the
//! header as JSON, the message as JSON in a zstd frame, and the SHA-256 of everything before it. The
//! file therefore proves its own content, also when its capture has no manifest yet. The header names
//! the capture, so a file of another capture is never correct.

use overclock_protocol::frame::MAX_PAYLOAD_BYTES;
use overclock_protocol::ids::{CaptureId, WorkspaceId};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::error::{Damage, EvidenceError};
use super::files::PrivateFiles;
use super::range::TimeRange;

#[cfg(test)]
mod tests;

/// The first bytes of each block file.
const MAGIC: &[u8] = b"OCBLOCK1";

/// The version of the header, the compression and the message.
const CODEC: u32 = 1;

/// The largest block file. zstd adds less than 1% to content that it cannot compress.
pub(super) const MAX_BLOCK_BYTES: usize = 2 * MAX_PAYLOAD_BYTES;

/// Names a capture. Two workspaces can have a capture with the same ID.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CaptureKey {
    /// The workspace that can read the capture.
    pub workspace: WorkspaceId,
    /// The capture in that workspace.
    pub capture_id: CaptureId,
}

impl CaptureKey {
    /// Returns the directory of the capture in `staging`, `captures` or `quarantine`.
    pub(super) fn directory(&self, parent: &str) -> String {
        format!("{parent}/{}/{}", self.workspace, self.capture_id)
    }
}

/// The header in a file. A manifest names the capture only one time, so a [`BlockHeader`] does not.
#[derive(Serialize, Deserialize)]
struct FileHeader<Key, Header> {
    /// The capture.
    #[serde(flatten)]
    capture: Key,
    /// The other facts.
    #[serde(flatten)]
    header: Header,
}

/// What a block holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    /// Frames and stacks.
    Dictionary,
    /// Samples.
    Samples,
    /// Live counters and gaps from the time around the recording.
    Context,
}

impl BlockKind {
    /// Returns the name in the catalog.
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Dictionary => "dictionary",
            Self::Samples => "samples",
            Self::Context => "context",
        }
    }
}

/// The facts about a block that a reader needs before it decompresses the block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockHeader {
    /// The version of the format.
    pub format: u32,
    /// The content.
    pub kind: BlockKind,
    /// The index of the member in the capture.
    pub member: usize,
    /// The position in the member. The first block has 1. A lost block leaves a hole.
    pub sequence: u64,
    /// The time from the first sample or interval to just after the last one. A dictionary has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extent: Option<TimeRange>,
    /// The number of samples or of counter values.
    pub samples: usize,
    /// The bytes of the message without compression.
    pub raw_length: usize,
}

/// A block file in a manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockEntry {
    /// The header of the file.
    pub header: BlockHeader,
    /// The size of the file.
    pub byte_length: usize,
    /// The checksum at the end of the file, in hexadecimal digits.
    pub sha256: String,
}

impl BlockHeader {
    /// Returns the name of the file in the directory of the capture. Only this function and
    /// [`position`] have this rule.
    pub(super) fn file_name(&self) -> String {
        format!("{}-{:06}.block", self.member, self.sequence)
    }
}

/// Returns the member and the sequence in the name of a block file.
pub(super) fn position(file_name: &str) -> Option<(usize, u64)> {
    let (member, sequence) = file_name.strip_suffix(".block")?.split_once('-')?;
    Some((member.parse().ok()?, sequence.parse().ok()?))
}

/// Reads JSON that has the version of its format in the field `format`.
pub(super) fn parse<T: DeserializeOwned>(json: &[u8], format: u32) -> Result<T, Damage> {
    /// The field that every version has.
    #[derive(Deserialize)]
    struct Version {
        /// The version of the format.
        format: u32,
    }
    let version: Version = serde_json::from_slice(json).map_err(|_| Damage::Corrupt)?;
    if version.format != format {
        return Err(Damage::UnsupportedFormat);
    }
    serde_json::from_slice(json).map_err(|_| Damage::Corrupt)
}

/// Returns the SHA-256 of `content`.
pub(super) fn sha256(content: &[u8]) -> [u8; 32] {
    Sha256::digest(content).into()
}

/// Returns `bytes` as hexadecimal digits.
pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Creates the content of a block file. Sets the version and the length in `header`.
pub(super) fn encode<T: Serialize>(
    capture: &CaptureKey,
    mut header: BlockHeader,
    message: &T,
) -> Result<(BlockEntry, Vec<u8>), EvidenceError> {
    let raw = serde_json::to_vec(message).map_err(|_| EvidenceError::Invalid("no JSON form"))?;
    if raw.len() > MAX_PAYLOAD_BYTES {
        return Err(EvidenceError::Invalid("a message is larger than a frame"));
    }
    (header.format, header.raw_length) = (CODEC, raw.len());
    let file_header = FileHeader {
        capture,
        header: &header,
    };
    let header_json = serde_json::to_vec(&file_header).expect("a header has a JSON form");
    let header_length = u32::try_from(header_json.len()).expect("a header is small");
    let compressed = zstd::bulk::compress(&raw, zstd::DEFAULT_COMPRESSION_LEVEL)
        .map_err(|error| EvidenceError::io("block".as_ref(), error))?;

    let length = header_length.to_le_bytes();
    let mut file = [MAGIC, &length, &header_json, &compressed].concat();
    let checksum = sha256(&file);
    file.extend(checksum);
    let entry = BlockEntry {
        header,
        byte_length: file.len(),
        sha256: hex(&checksum),
    };
    Ok((entry, file))
}

/// Checks a block file of `capture` and returns its facts and its message as JSON.
///
/// The function trusts no length in the file. It allocates at most [`MAX_PAYLOAD_BYTES`] for the
/// message.
pub(super) fn decode(capture: &CaptureKey, file: &[u8]) -> Result<(BlockEntry, Vec<u8>), Damage> {
    let corrupt = Damage::Corrupt;
    let (content, checksum) = file.split_last_chunk::<32>().ok_or(corrupt)?;
    if sha256(content) != *checksum {
        return Err(corrupt);
    }
    let rest = content.strip_prefix(MAGIC).ok_or(corrupt)?;
    let (length, rest) = rest.split_first_chunk().ok_or(corrupt)?;
    let length = u32::from_le_bytes(*length) as usize;
    let (header, compressed) = rest.split_at_checked(length).ok_or(corrupt)?;
    let found: FileHeader<CaptureKey, BlockHeader> = parse(header, CODEC)?;
    let header = found.header;
    if found.capture != *capture || header.raw_length > MAX_PAYLOAD_BYTES {
        return Err(corrupt);
    }
    // This call stops when the message is longer than the header says.
    let raw = zstd::bulk::decompress(compressed, header.raw_length).map_err(|_| corrupt)?;
    if raw.len() != header.raw_length {
        return Err(corrupt);
    }
    let entry = BlockEntry {
        header,
        byte_length: file.len(),
        sha256: hex(checksum),
    };
    Ok((entry, raw))
}

/// Reads the block with a name from the directory of its capture.
pub(super) fn open(
    files: &PrivateFiles,
    capture: &CaptureKey,
    parent: &str,
    name: &str,
) -> Result<(BlockEntry, Vec<u8>), Damage> {
    let path = format!("{}/{name}", capture.directory(parent));
    let (entry, raw) = decode(capture, &files.read_file(&path, MAX_BLOCK_BYTES)?)?;
    let is_here = entry.header.file_name() == name;
    is_here.then_some((entry, raw)).ok_or(Damage::Corrupt)
}

/// Reads the message of a committed block. The file must be exactly the one of the manifest.
pub(super) fn load<T: DeserializeOwned>(
    files: &PrivateFiles,
    capture: &CaptureKey,
    entry: &BlockEntry,
) -> Result<T, Damage> {
    let (found, raw) = open(files, capture, "captures", &entry.header.file_name())?;
    if found != *entry {
        return Err(Damage::Corrupt);
    }
    serde_json::from_slice(&raw).map_err(|_| Damage::Corrupt)
}
