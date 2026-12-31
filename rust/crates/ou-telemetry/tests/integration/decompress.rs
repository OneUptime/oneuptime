use std::io::Write;

use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
use flate2::Compression;
use http::{HeaderMap, HeaderValue, StatusCode};
use ou_config::limits::MAX_GZIP_STREAMS;
use ou_telemetry::decompress::{
    build_raw_zstd_frame, check_content_length_header, check_wire_length, decompress_payload,
    decompress_payload_with_limit, is_zlib_wrapped, parse_content_encoding, parse_single_encoding,
    validate_zstd_window, ContentEncoding, DecompressError, MAX_DECOMPRESSED_OTLP_BODY_BYTES,
    MAX_OTLP_REQUEST_BYTES, MAX_ZSTD_FRAMES, MAX_ZSTD_WINDOW_BYTES, MAX_ZSTD_WINDOW_LOG,
    SUPPORTED_CONTENT_ENCODINGS,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn parse_content_encoding_single_multiple_and_unknown() -> TestResult {
    assert_eq!(
        parse_content_encoding(&HeaderMap::new())?,
        ContentEncoding::Identity
    );
    assert_eq!(parse_single_encoding("")?, ContentEncoding::Identity);
    assert_eq!(
        parse_single_encoding("identity")?,
        ContentEncoding::Identity
    );
    assert_eq!(parse_single_encoding("GZIP")?, ContentEncoding::Gzip);
    assert_eq!(parse_single_encoding("x-gzip")?, ContentEncoding::Gzip);
    assert_eq!(parse_single_encoding("deflate")?, ContentEncoding::Deflate);
    assert_eq!(parse_single_encoding("zlib")?, ContentEncoding::Deflate);
    assert_eq!(parse_single_encoding("zstd")?, ContentEncoding::Zstd);

    // Reject multiple comma-separated codings
    let mut h_multi = HeaderMap::new();
    h_multi.insert(
        "content-encoding",
        HeaderValue::from_static("gzip, deflate"),
    );
    let err = parse_content_encoding(&h_multi)
        .err()
        .ok_or("expected multi-coding err")?;
    assert_eq!(err.status_code(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(err.error_code(), "unsupported-content-encoding");
    assert_eq!(err.to_json_body()["error"], "unsupported-content-encoding");

    // Reject duplicate Content-Encoding headers
    let mut h_dup = HeaderMap::new();
    h_dup.append("content-encoding", HeaderValue::from_static("gzip"));
    h_dup.append("content-encoding", HeaderValue::from_static("zstd"));
    let err = parse_content_encoding(&h_dup)
        .err()
        .ok_or("expected dup-header err")?;
    assert_eq!(err.status_code(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

    // Reject unknown coding (br)
    let err = parse_single_encoding("br").err().ok_or("expected br err")?;
    assert_eq!(err.status_code(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(SUPPORTED_CONTENT_ENCODINGS, "gzip, deflate, zstd");

    // Non-ASCII header value
    let mut h_bad = HeaderMap::new();
    h_bad.insert("content-encoding", HeaderValue::from_bytes(&[0xff, 0xfe])?);
    let err = parse_content_encoding(&h_bad)
        .err()
        .ok_or("expected bad header err")?;
    assert_eq!(err.status_code(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

    Ok(())
}

#[test]
fn wire_length_and_content_length_checks() -> TestResult {
    assert_eq!(MAX_OTLP_REQUEST_BYTES, 52_428_800);
    assert_eq!(MAX_DECOMPRESSED_OTLP_BODY_BYTES, 67_108_864);
    assert_eq!(MAX_ZSTD_WINDOW_LOG, 24);
    assert_eq!(MAX_ZSTD_WINDOW_BYTES, 16 * 1024 * 1024);

    assert!(check_wire_length(MAX_OTLP_REQUEST_BYTES, MAX_OTLP_REQUEST_BYTES).is_ok());
    let err = check_wire_length(MAX_OTLP_REQUEST_BYTES + 1, MAX_OTLP_REQUEST_BYTES)
        .err()
        .ok_or("expected wire cap err")?;
    assert_eq!(err.status_code(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(err.error_code(), "payload-too-large");

    let mut h = HeaderMap::new();
    h.insert(
        "content-length",
        HeaderValue::from_str(&(MAX_OTLP_REQUEST_BYTES + 1).to_string())?,
    );
    let err = check_content_length_header(&h, MAX_OTLP_REQUEST_BYTES)
        .err()
        .ok_or("expected content-length cap err")?;
    assert_eq!(err.status_code(), StatusCode::PAYLOAD_TOO_LARGE);

    h.insert("content-length", HeaderValue::from_static("1024"));
    assert!(check_content_length_header(&h, MAX_OTLP_REQUEST_BYTES).is_ok());

    Ok(())
}

#[test]
fn decompress_identity_gzip_zlib_raw_deflate_and_zstd() -> TestResult {
    let payload = b"{\"resourceLogs\":[{\"scopeLogs\":[]}]}".repeat(200);

    // 1. Identity
    let out = decompress_payload(&payload, ContentEncoding::Identity)?;
    assert_eq!(out, payload);

    // 2. Gzip
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&payload)?;
    let gz_bytes = gz.finish()?;
    let out_gz = decompress_payload(&gz_bytes, ContentEncoding::Gzip)?;
    assert_eq!(out_gz, payload);

    // 3. RFC 1950 Zlib-wrapped deflate
    let mut zl = ZlibEncoder::new(Vec::new(), Compression::default());
    zl.write_all(&payload)?;
    let zl_bytes = zl.finish()?;
    assert!(is_zlib_wrapped(&zl_bytes));
    let out_zl = decompress_payload(&zl_bytes, ContentEncoding::Deflate)?;
    assert_eq!(out_zl, payload);

    // 4. RFC 1951 Raw deflate
    let mut rd = DeflateEncoder::new(Vec::new(), Compression::default());
    rd.write_all(&payload)?;
    let rd_bytes = rd.finish()?;
    assert!(!is_zlib_wrapped(&rd_bytes));
    let out_rd = decompress_payload(&rd_bytes, ContentEncoding::Deflate)?;
    assert_eq!(out_rd, payload);
    assert!(!is_zlib_wrapped(&[0x78]));

    // 5. Zstd (non-single-segment with window_log=16 AND single-segment)
    let zstd_win = build_raw_zstd_frame(&payload, Some(16));
    let out_z1 = decompress_payload(&zstd_win, ContentEncoding::Zstd)?;
    assert_eq!(out_z1, payload);

    let zstd_single = build_raw_zstd_frame(&payload, None);
    let out_z2 = decompress_payload(&zstd_single, ContentEncoding::Zstd)?;
    assert_eq!(out_z2, payload);

    // Empty body passes cleanly across encodings
    for enc in [
        ContentEncoding::Identity,
        ContentEncoding::Gzip,
        ContentEncoding::Deflate,
        ContentEncoding::Zstd,
    ] {
        assert!(decompress_payload(&[], enc)?.is_empty());
    }

    Ok(())
}

#[test]
fn zstd_window_log_limit_and_skippable_frame_validation() -> TestResult {
    // Window log 24 (16 MiB) allowed
    let ok_frame = build_raw_zstd_frame(b"hello", Some(24));
    assert!(validate_zstd_window(&ok_frame, MAX_ZSTD_WINDOW_BYTES).is_ok());

    // Window log 25 (32 MiB) REJECTED with 400 invalid-compressed-body!
    let big_frame = build_raw_zstd_frame(b"hello", Some(25));
    let err = decompress_payload(&big_frame, ContentEncoding::Zstd)
        .err()
        .ok_or("expected zstd window error")?;
    assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);
    assert_eq!(err.error_code(), "invalid-compressed-body");

    // Skippable frame followed by valid frame
    let mut with_skip = Vec::new();
    with_skip.extend_from_slice(&0x184D_2A50u32.to_le_bytes()); // skippable magic
    with_skip.extend_from_slice(&4u32.to_le_bytes()); // skip size = 4
    with_skip.extend_from_slice(b"SKIP");
    with_skip.extend_from_slice(&ok_frame);
    assert!(validate_zstd_window(&with_skip, MAX_ZSTD_WINDOW_BYTES).is_ok());

    // Single-segment frames with FCS_Flag = 0 (1-byte), 1 (2-byte), 2 (4-byte), 3 (8-byte)
    // FCS_Flag=0, single_segment=1 => fhd = 0x20, 1-byte FCS = 5
    let mut f0 = 0xFD2F_B528u32.to_le_bytes().to_vec();
    f0.push(0x20);
    f0.push(5);
    assert!(validate_zstd_window(&f0, MAX_ZSTD_WINDOW_BYTES).is_ok());

    // FCS_Flag=1, single_segment=1 => fhd = 0x60, 2-byte FCS
    let mut f1 = 0xFD2F_B528u32.to_le_bytes().to_vec();
    f1.push(0x60);
    f1.extend_from_slice(&100u16.to_le_bytes());
    assert!(validate_zstd_window(&f1, MAX_ZSTD_WINDOW_BYTES).is_ok());

    // FCS_Flag=3, single_segment=1 => fhd = 0xE0, 8-byte FCS = 32 MiB -> rejected!
    let mut f3 = 0xFD2F_B528u32.to_le_bytes().to_vec();
    f3.push(0xE0);
    f3.extend_from_slice(&(32u64 * 1024 * 1024).to_le_bytes());
    assert!(matches!(
        validate_zstd_window(&f3, MAX_ZSTD_WINDOW_BYTES),
        Err(DecompressError::ZstdWindowTooLarge { .. })
    ));

    // Truncated / bad magic errors
    assert!(matches!(
        validate_zstd_window(&[1, 2], MAX_ZSTD_WINDOW_BYTES),
        Err(DecompressError::InvalidStream(_))
    ));
    assert!(matches!(
        validate_zstd_window(&[0, 0, 0, 0, 0], MAX_ZSTD_WINDOW_BYTES),
        Err(DecompressError::InvalidStream(_))
    ));
    // Truncated skippable frame
    assert!(matches!(
        validate_zstd_window(&0x184D_2A50u32.to_le_bytes(), MAX_ZSTD_WINDOW_BYTES),
        Err(DecompressError::InvalidStream(_))
    ));
    // Truncated window descriptor
    let mut f_trunc_wd = 0xFD2F_B528u32.to_le_bytes().to_vec();
    f_trunc_wd.push(0x00);
    assert!(matches!(
        validate_zstd_window(&f_trunc_wd, MAX_ZSTD_WINDOW_BYTES),
        Err(DecompressError::InvalidStream(_))
    ));
    // Truncated FCS
    let mut f_trunc_fcs = 0xFD2F_B528u32.to_le_bytes().to_vec();
    f_trunc_fcs.push(0xA0); // single_segment=1, fcs_flag=2 (4 bytes)
    assert!(matches!(
        validate_zstd_window(&f_trunc_fcs, MAX_ZSTD_WINDOW_BYTES),
        Err(DecompressError::InvalidStream(_))
    ));

    Ok(())
}

#[test]
fn a_gzip_body_of_several_streams_is_read_as_the_api_reads_it() -> TestResult {
    let packed = |text: &str| {
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(text.as_bytes())?;
        gz.finish()
    };
    let read = |body: &[u8], limit| {
        decompress_payload_with_limit(body, ContentEncoding::Gzip, limit, MAX_ZSTD_WINDOW_BYTES)
    };
    let (first, second) = (packed("first\n")?, packed("second\n")?);
    let both = [first.as_slice(), &second].concat();
    let filled_up = [both.as_slice(), &[0; 10]].concat();
    for body in [&both, &filled_up] {
        assert_eq!(read(body, 13)?, b"first\nsecond\n");
        let too_large = DecompressError::DecompressedTooLarge { limit: 12 };
        assert_eq!(read(body, 12), Err(too_large));
    }
    let goes_on = [both.as_slice(), b"no gzip at all"].concat();
    for broken in [&both[..both.len() - 4], goes_on.as_slice()] {
        let refused = read(broken, 13);
        let is_invalid = matches!(refused, Err(DecompressError::InvalidStream(_)));
        assert!(is_invalid, "{refused:?}");
    }

    let empty = packed("")?;
    assert_eq!(read(&empty.repeat(MAX_GZIP_STREAMS), 13)?, b"");
    let too_large = DecompressError::DecompressedTooLarge { limit: 13 };
    let more = empty.repeat(MAX_GZIP_STREAMS + 1);
    assert_eq!(read(&more, 13), Err(too_large));
    Ok(())
}

#[test]
fn decompression_bomb_cap_and_corrupt_streams() -> TestResult {
    // Highly compressible payload exceeding a small decompressed cap
    let big = vec![b'A'; 128 * 1024];
    let mut gz = GzEncoder::new(Vec::new(), Compression::best());
    gz.write_all(&big)?;
    let gz_bytes = gz.finish()?;
    assert!(gz_bytes.len() < 4096);

    let err = decompress_payload_with_limit(
        &gz_bytes,
        ContentEncoding::Gzip,
        4096,
        MAX_ZSTD_WINDOW_BYTES,
    )
    .err()
    .ok_or("expected decompressed bomb error")?;
    assert_eq!(err.status_code(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(err.error_code(), "payload-too-large");

    // Identity exceeding limit
    let err_id =
        decompress_payload_with_limit(&big, ContentEncoding::Identity, 1024, MAX_ZSTD_WINDOW_BYTES)
            .err()
            .ok_or("expected identity limit error")?;
    assert_eq!(err_id.status_code(), StatusCode::PAYLOAD_TOO_LARGE);

    // Corrupt gzip stream -> 400 invalid-compressed-body
    let err_corrupt = decompress_payload(b"not-a-gzip-stream", ContentEncoding::Gzip)
        .err()
        .ok_or("expected corrupt gzip error")?;
    assert_eq!(err_corrupt.status_code(), StatusCode::BAD_REQUEST);
    assert_eq!(err_corrupt.error_code(), "invalid-compressed-body");

    // Corrupt deflate stream -> 400
    let err_def = decompress_payload(&[0x78, 0x9c, 0xff, 0xff, 0xff], ContentEncoding::Deflate)
        .err()
        .ok_or("expected corrupt deflate error")?;
    assert_eq!(err_def.status_code(), StatusCode::BAD_REQUEST);

    Ok(())
}

#[test]
fn decompress_remaining_edge_cases() -> TestResult {
    // Empty Content-Encoding header value -> Identity
    let mut h_empty = HeaderMap::new();
    h_empty.insert("content-encoding", HeaderValue::from_static("   "));
    assert_eq!(parse_content_encoding(&h_empty)?, ContentEncoding::Identity);

    // Invalid Content-Length header is ignored cleanly
    let mut h_cl = HeaderMap::new();
    h_cl.insert("content-length", HeaderValue::from_static("not-a-number"));
    assert!(check_content_length_header(&h_cl, 100).is_ok());

    // validate_zstd_window edge cases:
    // 1. Empty slice
    assert!(matches!(
        validate_zstd_window(&[], MAX_ZSTD_WINDOW_BYTES),
        Err(DecompressError::InvalidStream(_))
    ));
    // 2. Truncated skippable payload
    let mut trunc_skip = 0x184D_2A50u32.to_le_bytes().to_vec();
    trunc_skip.extend_from_slice(&100u32.to_le_bytes());
    trunc_skip.extend_from_slice(b"only4");
    assert!(matches!(
        validate_zstd_window(&trunc_skip, MAX_ZSTD_WINDOW_BYTES),
        Err(DecompressError::InvalidStream(_))
    ));
    // 3. Truncated frame header descriptor (only 4-byte magic)
    assert!(matches!(
        validate_zstd_window(&0xFD2F_B528u32.to_le_bytes(), MAX_ZSTD_WINDOW_BYTES),
        Err(DecompressError::InvalidStream(_))
    ));
    // 4. Single-segment frames with dict_id_flag = 1, 2, 3
    for (dict_flag, dict_bytes) in [(1u8, 1usize), (2, 2), (3, 4)] {
        let mut frame = 0xFD2F_B528u32.to_le_bytes().to_vec();
        frame.push(0x20 | dict_flag); // single_segment=1, fcs_flag=0 (1-byte), dict_id_flag
        frame.extend(std::iter::repeat_n(0u8, dict_bytes));
        frame.push(16); // FCS = 16 bytes
        assert!(validate_zstd_window(&frame, MAX_ZSTD_WINDOW_BYTES).is_ok());
    }
    // 5. Multi-frame zstd buffer with trailing bytes stops cleanly after first frame
    let mut multi = build_raw_zstd_frame(b"hi", Some(12));
    multi.extend_from_slice(&[0x01, 0x02, 0x03, 0x04]);
    assert!(validate_zstd_window(&multi, MAX_ZSTD_WINDOW_BYTES).is_ok());

    // 6. Concatenated empty zstd data frames and skippable frames exceeding MAX_ZSTD_FRAMES fail closed.
    let empty_frame = build_raw_zstd_frame(b"", Some(12));
    let mut too_many_data = Vec::new();
    for _ in 0..=(MAX_ZSTD_FRAMES) {
        too_many_data.extend_from_slice(&empty_frame);
    }
    assert!(matches!(
        decompress_payload(&too_many_data, ContentEncoding::Zstd),
        Err(DecompressError::InvalidStream(_))
    ));

    let mut skippable = Vec::new();
    skippable.extend_from_slice(&0x184D_2A50u32.to_le_bytes());
    skippable.extend_from_slice(&0u32.to_le_bytes());
    let mut too_many_skippable = Vec::new();
    for _ in 0..=(MAX_ZSTD_FRAMES) {
        too_many_skippable.extend_from_slice(&skippable);
    }
    too_many_skippable.extend_from_slice(&empty_frame);
    assert!(matches!(
        validate_zstd_window(&too_many_skippable, MAX_ZSTD_WINDOW_BYTES),
        Err(DecompressError::InvalidStream(_))
    ));
    assert!(matches!(
        decompress_payload(&too_many_skippable, ContentEncoding::Zstd),
        Err(DecompressError::InvalidStream(_))
    ));
    // 6. Corrupt zstd payload after valid header -> InvalidStream
    let mut bad_zstd = 0xFD2F_B528u32.to_le_bytes().to_vec();
    bad_zstd.push(0x20); // single_segment=1, 1-byte FCS
    bad_zstd.push(10); // claims 10 bytes
    bad_zstd.extend_from_slice(&[0xff, 0xff, 0xff]); // invalid block
    assert!(matches!(
        decompress_payload(&bad_zstd, ContentEncoding::Zstd),
        Err(DecompressError::InvalidStream(_))
    ));
    // 7. Large multi-block raw zstd frame (>128 KiB payload to exercise chunk loop)
    let large = vec![b'Z'; 150 * 1024];
    let z_large = build_raw_zstd_frame(&large, Some(18));
    let out_large = decompress_payload(&z_large, ContentEncoding::Zstd)?;
    assert_eq!(out_large.len(), large.len());

    Ok(())
}

#[test]
fn decompress_empty_zstd_frame_reserved_bit_and_single_encoding_multi() -> TestResult {
    // Multi-coding passed directly to parse_single_encoding -> 415
    assert!(matches!(
        parse_single_encoding("gzip, zstd"),
        Err(DecompressError::UnsupportedEncoding { .. })
    ));
    // Empty payload wrapped in valid raw zstd frame roundtrips to empty vec
    let empty_z = build_raw_zstd_frame(&[], Some(12));
    assert!(decompress_payload(&empty_z, ContentEncoding::Zstd)?.is_empty());
    // Zstd frame header with reserved bit (0x08) set fails StreamingDecoder::new -> 400
    let mut bad_fhd = 0xFD2F_B528u32.to_le_bytes().to_vec();
    bad_fhd.push(0x28); // single_segment=1 + reserved bit 3 set!
    bad_fhd.push(0x00);
    assert!(matches!(
        decompress_payload(&bad_fhd, ContentEncoding::Zstd),
        Err(DecompressError::InvalidStream(_))
    ));
    Ok(())
}

/*
 * Frames Node's `zlib.zstdCompressSync` wrote (libzstd), and what Node's
 * `zlib.zstdDecompress` - which `OtelPayloadDecompression.ts` undoes a zstd
 * body with, `ZSTD_d_windowLogMax` 24 - makes of bodies built from them.
 */
const NODE_ZSTD_HELLO: &str = "28b52ffd200631000068656c6c6f20"; // "hello "
const NODE_ZSTD_WORLD: &str = "28b52ffd2005290000776f726c64"; // "world"

fn node_frame(hex_text: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    Ok(hex::decode(hex_text)?)
}

fn skippable_frame(payload: &[u8]) -> Vec<u8> {
    let mut frame = 0x184D_2A50u32.to_le_bytes().to_vec();
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(payload);
    frame
}

fn unzstd(body: &[u8]) -> Result<Vec<u8>, DecompressError> {
    decompress_payload(body, ContentEncoding::Zstd)
}

#[test]
fn zstd_body_of_several_frames_decodes_every_frame_as_node_does() -> TestResult {
    let hello = node_frame(NODE_ZSTD_HELLO)?;
    let world = node_frame(NODE_ZSTD_WORLD)?;
    let skip = skippable_frame(b"abc");

    // Node: "hello world" - libzstd decodes concatenated frames one after another.
    assert_eq!(
        unzstd(&[hello.clone(), world.clone()].concat())?,
        b"hello world"
    );
    // A skippable frame before, between or after frames is passed over.
    assert_eq!(unzstd(&[skip.clone(), hello.clone()].concat())?, b"hello ");
    assert_eq!(
        unzstd(&[hello.clone(), skip.clone(), world.clone()].concat())?,
        b"hello world"
    );
    // A body of skippable frames only decodes to nothing, as in Node.
    assert_eq!(unzstd(&skip)?, b"");

    // Once a frame was read, bytes that start no frame are left unread:
    // garbage, a partial magic number, or garbage before another frame.
    assert_eq!(
        unzstd(&[hello.clone(), b"garbage!".to_vec()].concat())?,
        b"hello "
    );
    assert_eq!(unzstd(&[skip.clone(), b"garbage!".to_vec()].concat())?, b"");
    assert_eq!(
        unzstd(&[hello.clone(), vec![0x28, 0xb5, 0x2f]].concat())?,
        b"hello "
    );
    assert_eq!(
        unzstd(&[hello.clone(), b"xx".to_vec(), world.clone()].concat())?,
        b"hello "
    );
    assert_eq!(
        unzstd(&[hello.clone(), world.clone(), b"garbage".to_vec()].concat())?,
        b"hello world"
    );

    // Bytes that do start a frame must hold all of it (Node: "unexpected end of file").
    for truncated_tail in [
        skip[..6].to_vec(),
        skip[..9].to_vec(),
        0xFD2F_B528u32.to_le_bytes().to_vec(),
        world[..6].to_vec(),
    ] {
        assert!(matches!(
            unzstd(&[hello.clone(), truncated_tail].concat()),
            Err(DecompressError::InvalidStream(_))
        ));
    }
    // A body that starts with no frame at all is refused (Node: "Unknown frame descriptor").
    assert!(matches!(
        unzstd(b"garbage!"),
        Err(DecompressError::InvalidStream(_))
    ));

    // Every frame's window is held to 2^24, not just the first one's.
    let wide = build_raw_zstd_frame(b"x", Some(MAX_ZSTD_WINDOW_LOG + 1));
    assert!(matches!(
        unzstd(&[hello.clone(), wide].concat()),
        Err(DecompressError::ZstdWindowTooLarge { .. })
    ));

    // A frame that names a dictionary cannot be decoded (Node: "Dictionary mismatch").
    let dict_frame = [0x28, 0xb5, 0x2f, 0xfd, 0x21, 0x07, 0x01, 0x01, 0x00, 0x00];
    let err = unzstd(&dict_frame)
        .err()
        .ok_or("a frame naming a dictionary decoded")?;
    assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);

    // The output cap holds for the frames together: 6 + 5 bytes.
    let both = [hello, world].concat();
    assert_eq!(
        decompress_payload_with_limit(&both, ContentEncoding::Zstd, 10, MAX_ZSTD_WINDOW_BYTES),
        Err(DecompressError::DecompressedTooLarge { limit: 10 })
    );
    assert_eq!(
        decompress_payload_with_limit(&both, ContentEncoding::Zstd, 11, MAX_ZSTD_WINDOW_BYTES)?,
        b"hello world"
    );
    Ok(())
}

#[test]
fn zstd_frame_whose_checksum_does_not_match_is_refused_as_in_node() -> TestResult {
    // Node's zstdCompressSync with ZSTD_c_checksumFlag 1: each frame ends in
    // the low 32 bits of the XXH64 of its content.
    let hello = node_frame("28b52ffd240631000068656c6c6f20d23be1a9")?;
    let world = node_frame("28b52ffd2405290000776f726c64ef51ee66")?;
    // A compressed (not raw) block: 86 bytes from 35.
    let repeated = node_frame("28b52ffd24568d0000586162632d74686520656e64010028ea86767cf903")?;

    assert_eq!(
        unzstd(&[hello.clone(), world.clone()].concat())?,
        b"hello world"
    );
    let mut expected = b"abc".repeat(26);
    expected.extend_from_slice(b"-the end");
    assert_eq!(unzstd(&repeated)?, expected);

    // Node: "Restored data doesn't match checksum".
    let mut corrupt = hello;
    if let Some(last) = corrupt.last_mut() {
        *last ^= 0xff;
    }
    for body in [corrupt.clone(), [corrupt, world].concat()] {
        let err = unzstd(&body)
            .err()
            .ok_or("a frame with a wrong checksum decoded")?;
        assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);
        assert!(matches!(err, DecompressError::InvalidStream(_)));
    }
    Ok(())
}
