//! Checks that no block file can make the reader fail or allocate too much.

use allocation_counter::measure;
use overclock_protocol::units::MonotonicNanos;

use super::*;

/// The capture `c` of a workspace.
fn capture(workspace: &str) -> CaptureKey {
    CaptureKey {
        workspace: WorkspaceId::new(workspace).expect("a valid ID"),
        capture_id: CaptureId::new("c").expect("a valid ID"),
    }
}

fn header() -> BlockHeader {
    let time = |nanos| MonotonicNanos::new(nanos).expect("a valid time");
    BlockHeader {
        format: 0,
        kind: BlockKind::Samples,
        member: 3,
        sequence: 7,
        extent: TimeRange::new(time(0), time(i64::MAX)).ok(),
        samples: 2,
        raw_length: 0,
    }
}

/// Creates a file with a correct checksum from any header and any compressed content.
fn file(header: &str, compressed: &[u8]) -> Vec<u8> {
    let length = u32::try_from(header.len()).expect("a small header");
    seal(&[MAGIC, &length.to_le_bytes(), header.as_bytes(), compressed].concat())
}

/// Adds the checksum.
fn seal(content: &[u8]) -> Vec<u8> {
    [content, &sha256(content)].concat()
}

#[test]
fn a_block_keeps_its_header_and_its_message() {
    let (entry, file) =
        encode(&capture("w"), header(), &["first", "second"]).expect("a small message");
    assert_eq!(entry.byte_length, file.len());
    assert_eq!((entry.header.format, entry.header.raw_length), (1, 18));
    assert_eq!(entry.header.file_name(), "3-000007.block");
    let raw = br#"["first","second"]"#.to_vec();
    assert_eq!(decode(&capture("w"), &file), Ok((entry, raw)));
    assert_eq!(decode(&capture("W"), &file), Err(Damage::Corrupt));

    let large = encode(&capture("w"), header(), &"x".repeat(MAX_PAYLOAD_BYTES - 1));
    assert!(
        matches!(large, Err(EvidenceError::Invalid(_))),
        "the quotes are too much"
    );
    encode(&capture("w"), header(), &"x".repeat(MAX_PAYLOAD_BYTES - 2))
        .expect("the largest message");
}

#[test]
fn no_damage_passes_the_check() {
    let (_, file) = encode(&capture("w"), header(), &["first", "second"]).expect("a small message");
    for length in 0..file.len() {
        assert_eq!(
            decode(&capture("w"), &file[..length]),
            Err(Damage::Corrupt),
            "{length} bytes"
        );
        // The checksum can be correct when somebody made the file on purpose. This must not panic.
        // Without its own checksum, the file is complete again.
        if length == file.len() - 32 {
            continue;
        }
        let sealed = decode(&capture("w"), &seal(&file[..length]));
        assert!(
            sealed.is_err(),
            "{length} bytes with a checksum: {sealed:?}"
        );
    }
    let content = file.len() - 32;
    for (index, bit) in (0..file.len()).flat_map(|index| (0..8).map(move |bit| (index, bit))) {
        let mut changed = file.clone();
        changed[index] ^= 1 << bit;
        assert_eq!(
            decode(&capture("w"), &changed),
            Err(Damage::Corrupt),
            "bit {bit} of byte {index}"
        );
        let _ = decode(&capture("w"), &seal(&changed[..content]));
    }
}

#[test]
fn a_false_header_is_refused_before_the_allocation() {
    let json = |format: u32, raw_length: usize| {
        format!(
            r#"{{"workspace":"w","capture_id":"c","format":{format},"kind":"samples","member":0,"sequence":1,"samples":1,"raw_length":{raw_length}}}"#
        )
    };
    let content = vec![b' '; 10_000_000];
    let compressed = zstd::bulk::compress(&content, 0).expect("a compression");
    let mut long_header = file(&json(1, 1), &[]);
    long_header.truncate(long_header.len() - 32);
    long_header[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    let cases = [
        (file(&json(1, usize::MAX), &compressed), Damage::Corrupt),
        (
            file(&json(1, MAX_PAYLOAD_BYTES + 1), &compressed),
            Damage::Corrupt,
        ),
        // The content is longer, and then shorter, than the header says.
        (file(&json(1, 1000), &compressed), Damage::Corrupt),
        (file(&json(1, 1000), &compressed[..0]), Damage::Corrupt),
        (seal(&long_header), Damage::Corrupt),
        (
            file(&json(2, 1000), b"another compression"),
            Damage::UnsupportedFormat,
        ),
        (file(r#"{"format":2}"#, &[]), Damage::UnsupportedFormat),
    ];
    for (index, (file, expected)) in cases.into_iter().enumerate() {
        let used =
            measure(|| assert_eq!(decode(&capture("w"), &file), Err(expected), "case {index}"));
        assert!(used.bytes_max < 10_000, "case {index}: {used:?}");
    }
}
