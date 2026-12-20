//! Runs the frame codec against `contracts/frames/vectors.json` and at its limits.

use allocation_counter::measure;
use overclock_protocol::frame::{FrameError, MAX_PAYLOAD_BYTES, read_frame, write_frame};
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncWriteExt, duplex};
use tokio::runtime::Builder;

/// One byte stream and the result that a reader must give.
#[derive(Deserialize)]
struct Vector {
    /// The rule that the vector shows.
    name: String,
    /// The bytes of the stream.
    stream: Vec<Bytes>,
    /// The payloads that the reader returns.
    frames: Vec<Bytes>,
    /// The reason that the reader stops.
    end: String,
    /// The bytes that the reader leaves in the stream.
    unread: usize,
}

/// A run of bytes.
#[derive(Deserialize)]
struct Bytes {
    /// The bytes in hexadecimal.
    hex: String,
    /// The number of times that the bytes repeat.
    #[serde(default = "once")]
    count: usize,
}

/// The repeat count of a run that does not give one.
fn once() -> usize {
    1
}

impl Bytes {
    /// Returns the bytes.
    fn expand(&self) -> Vec<u8> {
        (0..self.hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&self.hex[at..at + 2], 16).expect("valid hexadecimal"))
            .collect::<Vec<u8>>()
            .repeat(self.count)
    }
}

/// Reads frames until the stream ends or fails. Returns the payloads and the reason to stop.
async fn read_all(mut stream: impl AsyncRead + Unpin) -> (Vec<Vec<u8>>, &'static str) {
    let mut frames = Vec::new();
    let end = loop {
        match read_frame(&mut stream).await {
            Ok(Some(payload)) => frames.push(payload),
            Ok(None) => break "clean",
            Err(FrameError::Empty) => break "empty",
            Err(FrameError::TooLarge(_)) => break "too_large",
            Err(FrameError::Truncated) => break "truncated",
            Err(FrameError::Io(error)) => panic!("unexpected stream failure: {error}"),
        }
    };
    (frames, end)
}

/// Sends `bytes` through a pipe that holds one byte, so that each read gets one byte.
async fn read_one_byte_at_a_time(bytes: &[u8]) -> (Vec<Vec<u8>>, &'static str) {
    let (mut writer, reader) = duplex(1);
    let write = async move {
        // The reader can stop before the end of the stream. The write then fails, as expected.
        let _ = writer.write_all(bytes).await;
    };
    tokio::join!(read_all(reader), write).0
}

#[tokio::test]
async fn vectors_have_the_expected_result() {
    let vectors: Vec<Vector> =
        serde_json::from_str(include_str!("../../../contracts/frames/vectors.json"))
            .expect("the vector file should match `Vector`");

    for vector in vectors {
        let name = &vector.name;
        let bytes = vector
            .stream
            .iter()
            .flat_map(Bytes::expand)
            .collect::<Vec<u8>>();
        let frames = vector.frames.iter().map(Bytes::expand).collect::<Vec<_>>();
        let expected = (frames, vector.end.as_str());

        // A `&[u8]` is a stream that returns all bytes at once. It shrinks as the reader takes them.
        let mut stream = bytes.as_slice();
        // `assert!` and not `assert_eq!`, because a failure would print a payload of 1 MiB.
        assert!(read_all(&mut stream).await == expected, "{name}");
        assert_eq!(stream.len(), vector.unread, "{name}: unread bytes");
        if bytes.len() < 1024 {
            let result = read_one_byte_at_a_time(&bytes).await;
            assert!(result == expected, "{name}: one byte at a time");
        }
        if vector.end == "clean" {
            let mut written = Vec::new();
            for frame in &expected.0 {
                write_frame(&mut written, frame)
                    .await
                    .expect("a valid frame");
            }
            assert!(written == bytes, "{name}: written bytes");
        }
    }
}

#[tokio::test]
async fn every_cut_inside_a_frame_is_truncated() {
    let mut frame = Vec::new();
    write_frame(&mut frame, br#"{"a":1}"#)
        .await
        .expect("a valid frame");

    for length in 0..frame.len() {
        let end = if length == 0 { "clean" } else { "truncated" };
        let cut = &frame[..length];
        assert_eq!(read_all(cut).await, (vec![], end), "{length} bytes");
        assert_eq!(
            read_one_byte_at_a_time(cut).await,
            (vec![], end),
            "{length} bytes"
        );
    }
}

#[tokio::test]
async fn writer_refuses_a_payload_outside_the_limits_before_it_writes() {
    let mut written = Vec::new();

    let empty = write_frame(&mut written, &[]).await;
    assert!(matches!(empty, Err(FrameError::Empty)), "{empty:?}");
    let large = write_frame(&mut written, &vec![b' '; MAX_PAYLOAD_BYTES + 1]).await;
    assert!(
        matches!(large, Err(FrameError::TooLarge(1_048_577))),
        "{large:?}"
    );
    assert!(written.is_empty(), "{} bytes written", written.len());
}

/// A refused length must not reserve memory, not even for a moment.
#[test]
fn reader_refuses_a_length_before_it_allocates() {
    let runtime = Builder::new_current_thread().build().expect("a runtime");

    for length in [1_048_577, u32::MAX] {
        let header = length.to_le_bytes();
        let allocated = measure(|| {
            let result = runtime.block_on(read_frame(&mut header.as_slice()));
            assert!(matches!(result, Err(FrameError::TooLarge(_))), "{result:?}");
        });
        assert!(allocated.bytes_max < 1024, "length {length}: {allocated:?}");
    }
}
