use std::io::Write;

use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
use flate2::Compression;
use http::{HeaderMap, HeaderValue, StatusCode};
use ou_telemetry::decompress::{
    build_raw_zstd_frame, check_content_length_header, check_wire_length, decompress_payload,
    decompress_payload_with_limit, is_zlib_wrapped, parse_content_encoding, parse_single_encoding,
    validate_zstd_window, ContentEncoding, DecompressError, MAX_DECOMPRESSED_OTLP_BODY_BYTES,
    MAX_OTLP_REQUEST_BYTES, MAX_ZSTD_WINDOW_BYTES, MAX_ZSTD_WINDOW_LOG,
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
