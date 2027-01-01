//! Streaming Content-Encoding decompression & wire/decompressed payload caps.
//!
//! Enforces:
//! - Single coding only: absent / `identity`, `gzip` / `x-gzip`,
//!   `deflate` / `zlib` (auto-detecting RFC 1950 zlib vs RFC 1951 raw deflate),
//!   and `zstd` (max window log 24 / 16 MiB).
//! - Rejects multiple or unknown codings with HTTP `415 Unsupported Media Type`
//!   + `Accept-Encoding: gzip, deflate, zstd`.
//! - Enforces `MAX_OTLP_REQUEST_BYTES` (50 MiB wire) and
//!   `MAX_DECOMPRESSED_OTLP_BODY_BYTES` (64 MiB decompressed) -> HTTP `413`.

use flate2::bufread::GzDecoder;
use flate2::read::{DeflateDecoder, ZlibDecoder};
use http::{HeaderMap, StatusCode};
use ou_config::limits::MAX_GZIP_STREAMS;
use ou_runtime::turns::{out_of_the_way, BYTES_IN_PLACE};
use ruzstd::decoding::StreamingDecoder;
use std::io::Read;
use thiserror::Error;

/// Maximum wire (compressed) OTLP request size: 50 MiB.
pub const MAX_OTLP_REQUEST_BYTES: usize = 50 * 1024 * 1024;
/// Maximum decompressed OTLP body size: 64 MiB.
pub const MAX_DECOMPRESSED_OTLP_BODY_BYTES: usize = 64 * 1024 * 1024;
/// Maximum permitted zstd window log (`2^24` = 16 MiB).
pub const MAX_ZSTD_WINDOW_LOG: u8 = 24;
/// Maximum permitted zstd window size in bytes (`16 MiB`).
pub const MAX_ZSTD_WINDOW_BYTES: u64 = 1u64 << MAX_ZSTD_WINDOW_LOG;
/// Supported encodings announced in `Accept-Encoding` on `415` refusals.
pub const SUPPORTED_CONTENT_ENCODINGS: &str = "gzip, deflate, zstd";

const ZSTD_MAGIC: u32 = 0xFD2F_B528;
const ZSTD_SKIPPABLE_MAGIC_MASK: u32 = 0xFFFF_FFF0;
const ZSTD_SKIPPABLE_MAGIC_BASE: u32 = 0x184D_2A50;

/// Supported single Content-Encoding codings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentEncoding {
    /// Absent or `identity`.
    Identity,
    /// `gzip` or `x-gzip`.
    Gzip,
    /// `deflate` or `zlib` (RFC 1950 zlib or RFC 1951 raw deflate).
    Deflate,
    /// `zstd` (RFC 8878, window capped at 16 MiB).
    Zstd,
}

/// Errors surfaced during Content-Encoding validation, size checks, or decompression.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum DecompressError {
    /// Unknown or stacked (`gzip, deflate`) Content-Encoding -> HTTP 415.
    #[error("Unsupported Content-Encoding \"{received}\". OTLP/HTTP request bodies must be uncompressed or compressed with exactly one of: {SUPPORTED_CONTENT_ENCODINGS}. Set the exporter's compression to one of these.")]
    UnsupportedEncoding {
        /// Echoed (capped at 100 chars) Content-Encoding value.
        received: String,
    },
    /// Wire payload exceeded `MAX_OTLP_REQUEST_BYTES` -> HTTP 413.
    #[error("An OTLP ingest request may not exceed {limit} bytes. Received at least {received}.")]
    WirePayloadTooLarge {
        /// Maximum permitted wire size.
        limit: usize,
        /// Observed wire size.
        received: usize,
    },
    /// Decompressed payload exceeded `MAX_DECOMPRESSED_OTLP_BODY_BYTES` -> HTTP 413.
    #[error("Decompressed OTLP body exceeded maximum allowed size of {limit} bytes.")]
    DecompressedTooLarge {
        /// Maximum permitted decompressed size.
        limit: usize,
    },
    /// Declared zstd frame window exceeds `2^24` (16 MiB) -> HTTP 400.
    #[error("zstd frame declares window size {declared_bytes} bytes, exceeding maximum {MAX_ZSTD_WINDOW_BYTES} bytes (windowLog {MAX_ZSTD_WINDOW_LOG}).")]
    ZstdWindowTooLarge {
        /// Window size declared by the zstd frame header.
        declared_bytes: u64,
    },
    /// Corrupt or truncated compressed stream -> HTTP 400.
    #[error("Invalid compressed payload: {0}")]
    InvalidStream(String),
}

impl DecompressError {
    /// Maps this error to its HTTP status code (`415`, `413`, or `400`).
    pub fn status_code(&self) -> StatusCode {
        match self {
            Self::UnsupportedEncoding { .. } => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::WirePayloadTooLarge { .. } | Self::DecompressedTooLarge { .. } => {
                StatusCode::PAYLOAD_TOO_LARGE
            }
            Self::ZstdWindowTooLarge { .. } | Self::InvalidStream(_) => StatusCode::BAD_REQUEST,
        }
    }

    /// Stable machine-readable JSON error slug.
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::UnsupportedEncoding { .. } => "unsupported-content-encoding",
            Self::WirePayloadTooLarge { .. } | Self::DecompressedTooLarge { .. } => {
                "payload-too-large"
            }
            Self::ZstdWindowTooLarge { .. } | Self::InvalidStream(_) => "invalid-compressed-body",
        }
    }

    /// Formats the JSON error body matching OneUptime's exact contract.
    pub fn to_json_body(&self) -> serde_json::Value {
        serde_json::json!({
            "error": self.error_code(),
            "message": self.to_string(),
        })
    }
}

/// Parses `Content-Encoding` from an HTTP `HeaderMap`.
///
/// Rejects multiple codings (either comma-separated or repeated headers) and
/// unknown codings with `DecompressError::UnsupportedEncoding`.
pub fn parse_content_encoding(headers: &HeaderMap) -> Result<ContentEncoding, DecompressError> {
    let mut parts: Vec<String> = Vec::new();
    for val in headers.get_all(http::header::CONTENT_ENCODING) {
        let Ok(s) = val.to_str() else {
            return Err(DecompressError::UnsupportedEncoding {
                received: "<non-utf8>".to_string(),
            });
        };
        for piece in s.split(',') {
            let trimmed = piece.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
        }
    }

    if parts.is_empty() {
        return Ok(ContentEncoding::Identity);
    }
    if parts.len() > 1 {
        let joined: String = parts.join(", ").chars().take(100).collect();
        return Err(DecompressError::UnsupportedEncoding { received: joined });
    }

    parse_single_encoding(&parts[0])
}

/// Parses a single Content-Encoding token (case-insensitive).
pub fn parse_single_encoding(raw: &str) -> Result<ContentEncoding, DecompressError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(ContentEncoding::Identity);
    }
    if trimmed.contains(',') {
        let capped: String = trimmed.chars().take(100).collect();
        return Err(DecompressError::UnsupportedEncoding { received: capped });
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "identity" => Ok(ContentEncoding::Identity),
        "gzip" | "x-gzip" => Ok(ContentEncoding::Gzip),
        "deflate" | "zlib" => Ok(ContentEncoding::Deflate),
        "zstd" => Ok(ContentEncoding::Zstd),
        _ => {
            let capped: String = trimmed.chars().take(100).collect();
            Err(DecompressError::UnsupportedEncoding { received: capped })
        }
    }
}

/// Checks wire payload length against `max_wire_bytes` (default `MAX_OTLP_REQUEST_BYTES`).
pub fn check_wire_length(len: usize, max_wire_bytes: usize) -> Result<(), DecompressError> {
    if len > max_wire_bytes {
        return Err(DecompressError::WirePayloadTooLarge {
            limit: max_wire_bytes,
            received: len,
        });
    }
    Ok(())
}

/// Checks an advisory `Content-Length` header against `max_wire_bytes` before reading a body.
pub fn check_content_length_header(
    headers: &HeaderMap,
    max_wire_bytes: usize,
) -> Result<(), DecompressError> {
    if let Some(val) = headers
        .get(http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
    {
        if let Ok(declared) = val.trim().parse::<usize>() {
            check_wire_length(declared, max_wire_bytes)?;
        }
    }
    Ok(())
}

/// RFC 1950 zlib header check matching `OtelPayloadDecompression.ts`:
/// - low nibble of CMF is 8 (deflate)
/// - high nibble of CMF <= 7 (window <= 32 KiB)
/// - `(CMF * 256 + FLG) % 31 == 0`
pub fn is_zlib_wrapped(raw: &[u8]) -> bool {
    if raw.len() < 2 {
        return false;
    }
    let cmf = raw[0];
    let flg = raw[1];
    (cmf & 0x0f) == 8 && (cmf >> 4) <= 7 && (u16::from(cmf) * 256 + u16::from(flg)) % 31 == 0
}

/// Maximum total Zstd frames (data + skippable) accepted in a single compressed stream.
/// Prevents CPU / async-worker exhaustion from payloads packed with thousands of 9-byte empty frames.
pub const MAX_ZSTD_FRAMES: usize = 64;

/// Checks that the first zstd data frame in `raw` (after any skippable frames)
/// declares a window of at most `max_window_bytes` (`2^24` = 16 MiB). The zstd
/// decoder runs it on each data frame before decoding that frame, as libzstd's
/// `ZSTD_d_windowLogMax` does.
#[cfg(any(test, feature = "testkit"))]
pub fn validate_zstd_window(raw: &[u8], max_window_bytes: u64) -> Result<(), DecompressError> {
    let mut frames_seen = 0usize;
    validate_zstd_window_bounded(raw, max_window_bytes, &mut frames_seen)
}

fn validate_zstd_window_bounded(
    raw: &[u8],
    max_window_bytes: u64,
    frames_seen: &mut usize,
) -> Result<(), DecompressError> {
    if raw.is_empty() {
        return Err(DecompressError::InvalidStream(
            "empty zstd stream".to_string(),
        ));
    }

    let mut rest = raw;

    while let Some(magic) = leading_magic(rest) {
        if is_skippable_magic(magic) {
            *frames_seen += 1;
            if *frames_seen > MAX_ZSTD_FRAMES {
                return Err(DecompressError::InvalidStream(
                    "zstd stream exceeded maximum frame count".to_string(),
                ));
            }
            rest = after_skippable_frame(rest)?;
            continue;
        }

        if magic != ZSTD_MAGIC {
            return Err(DecompressError::InvalidStream(
                "invalid zstd magic number".to_string(),
            ));
        }

        let Some(&fhd) = rest.get(4) else {
            return Err(DecompressError::InvalidStream(
                "truncated zstd frame header descriptor".to_string(),
            ));
        };
        let fcs_flag = fhd >> 6;
        let single_segment = (fhd & 0x20) != 0;
        let dict_id_flag = fhd & 0x03;

        let mut hdr_pos = 5;
        let declared_window: u64 = if !single_segment {
            if hdr_pos >= rest.len() {
                return Err(DecompressError::InvalidStream(
                    "truncated zstd window descriptor".to_string(),
                ));
            }
            let wd = rest[hdr_pos];
            let exponent = wd >> 3;
            let mantissa = wd & 0x07;
            // A 5-bit exponent: the window log is at most 41, so the shift cannot overflow.
            let window_log = 10u32 + u32::from(exponent);
            let base = 1u64 << window_log;
            let add = (base / 8) * u64::from(mantissa);
            base.saturating_add(add)
        } else {
            // Single-segment frame: window size equals Frame_Content_Size
            let dict_id_bytes: usize = match dict_id_flag {
                0 => 0,
                1 => 1,
                2 => 2,
                _ => 4,
            };
            hdr_pos += dict_id_bytes;
            let fcs_size: usize = match fcs_flag {
                0 => 1,
                1 => 2,
                2 => 4,
                _ => 8,
            };
            if hdr_pos + fcs_size > rest.len() {
                return Err(DecompressError::InvalidStream(
                    "truncated zstd frame content size".to_string(),
                ));
            }
            match fcs_size {
                1 => u64::from(rest[hdr_pos]),
                2 => u64::from(u16::from_le_bytes([rest[hdr_pos], rest[hdr_pos + 1]])) + 256,
                4 => u64::from(u32::from_le_bytes([
                    rest[hdr_pos],
                    rest[hdr_pos + 1],
                    rest[hdr_pos + 2],
                    rest[hdr_pos + 3],
                ])),
                _ => u64::from_le_bytes([
                    rest[hdr_pos],
                    rest[hdr_pos + 1],
                    rest[hdr_pos + 2],
                    rest[hdr_pos + 3],
                    rest[hdr_pos + 4],
                    rest[hdr_pos + 5],
                    rest[hdr_pos + 6],
                    rest[hdr_pos + 7],
                ]),
            }
        };

        if declared_window > max_window_bytes {
            return Err(DecompressError::ZstdWindowTooLarge {
                declared_bytes: declared_window,
            });
        }

        return Ok(());
    }

    Err(DecompressError::InvalidStream(
        "no zstd data frame found".to_string(),
    ))
}

/// Decompresses `raw` according to `encoding`, enforcing `MAX_DECOMPRESSED_OTLP_BODY_BYTES`
/// and `MAX_ZSTD_WINDOW_BYTES`.
#[cfg(any(test, feature = "testkit"))]
pub fn decompress_payload(
    raw: &[u8],
    encoding: ContentEncoding,
) -> Result<Vec<u8>, DecompressError> {
    decompress_payload_with_limit(
        raw,
        encoding,
        MAX_DECOMPRESSED_OTLP_BODY_BYTES,
        MAX_ZSTD_WINDOW_BYTES,
    )
}

/// Decompresses `raw` with explicit output and zstd window byte caps.
pub fn decompress_payload_with_limit(
    raw: &[u8],
    encoding: ContentEncoding,
    max_decompressed_bytes: usize,
    max_zstd_window_bytes: u64,
) -> Result<Vec<u8>, DecompressError> {
    match encoding {
        ContentEncoding::Identity => {
            if raw.len() > max_decompressed_bytes {
                return Err(DecompressError::DecompressedTooLarge {
                    limit: max_decompressed_bytes,
                });
            }
            Ok(raw.to_vec())
        }
        ContentEncoding::Gzip => {
            if raw.is_empty() {
                return Ok(Vec::new());
            }
            gunzip(raw, max_decompressed_bytes)
        }
        ContentEncoding::Deflate => {
            if raw.is_empty() {
                return Ok(Vec::new());
            }
            let mut out = Vec::new();
            if is_zlib_wrapped(raw) {
                read_bounded(&mut ZlibDecoder::new(raw), &mut out, max_decompressed_bytes)?;
            } else {
                read_bounded(
                    &mut DeflateDecoder::new(raw),
                    &mut out,
                    max_decompressed_bytes,
                )?;
            }
            Ok(out)
        }
        ContentEncoding::Zstd => {
            if raw.is_empty() {
                return Ok(Vec::new());
            }
            decompress_zstd_frames(raw, max_decompressed_bytes, max_zstd_window_bytes)
        }
    }
}

/// How long a packed body is at most that comes to [`BYTES_IN_PLACE`], as telemetry is packed.
const PACKED_BYTES_IN_PLACE: usize = BYTES_IN_PLACE / 8;

/// Unpacks a body that was sent as `packed_bytes`, to `max_bytes` at most, with `unpack`, which is
/// told to how many. A body may come to thousands of times what it was sent as: only one that is
/// short and comes to little is unpacked in place, any other out of the way of other requests.
pub async fn unpack_out_of_the_way<T, E>(
    packed_bytes: usize,
    max_bytes: usize,
    unpack: impl Fn(usize) -> Result<T, E>,
) -> Result<T, E> {
    if packed_bytes <= PACKED_BYTES_IN_PLACE && max_bytes > BYTES_IN_PLACE {
        if let Ok(unpacked) = unpack(BYTES_IN_PLACE) {
            return Ok(unpacked);
        }
    }
    out_of_the_way(max_bytes, || unpack(max_bytes)).await
}

/// Unpacks gzip, to `limit` bytes at most. It may be several streams, one after another: all are
/// read, as zlib does, up to zeros that only fill it up.
pub fn gunzip(packed: &[u8], limit: usize) -> Result<Vec<u8>, DecompressError> {
    let mut out = Vec::new();
    gunzip_into(&mut out, packed, limit)?;
    Ok(out)
}

/// [`gunzip`] into `out`, which is empty. What was unpacked of a stream that breaks off is in it.
pub fn gunzip_into(out: &mut Vec<u8>, packed: &[u8], limit: usize) -> Result<(), DecompressError> {
    let mut rest = packed;
    for _ in 0..MAX_GZIP_STREAMS {
        let mut stream = GzDecoder::new(rest);
        read_bounded(&mut stream, out, limit)?;
        rest = stream.into_inner();
        if rest.first().is_none_or(|next| *next == 0) {
            return Ok(());
        }
    }
    Err(DecompressError::DecompressedTooLarge { limit })
}

/// Undoes a zstd body as libzstd does under Node's `zlib.zstdDecompress`
/// (`OtelPayloadDecompression.ts`): every frame is decoded, one after another,
/// into one output under one cap; skippable frames are passed over; each data
/// frame's window is checked before it is decoded, and its checksum, when it
/// has one, after. Once a frame has been read,
/// decoding stops before bytes that start no frame (fewer than four, or neither
/// magic number) and leaves them unread, as libzstd's `ZSTD_isFrame` does.
fn decompress_zstd_frames(
    raw: &[u8],
    limit: usize,
    max_window_bytes: u64,
) -> Result<Vec<u8>, DecompressError> {
    let mut out = Vec::new();
    let mut rest = raw;
    let mut frames_seen = 0usize;
    loop {
        frames_seen += 1;
        if frames_seen > MAX_ZSTD_FRAMES {
            return Err(DecompressError::InvalidStream(
                "zstd stream exceeded maximum frame count".to_string(),
            ));
        }
        if leading_magic(rest).is_some_and(is_skippable_magic) {
            rest = after_skippable_frame(rest)?;
        } else {
            let mut probe_frames = frames_seen.saturating_sub(1);
            validate_zstd_window_bounded(rest, max_window_bytes, &mut probe_frames)?;
            let mut decoder =
                StreamingDecoder::new_with_max_window_size(&mut rest, max_window_bytes)
                    .map_err(invalid_stream)?;
            read_bounded(&mut decoder, &mut out, limit)?;
            // ruzstd reads a frame's checksum but leaves checking it to the caller.
            let frame = decoder.into_frame_decoder();
            let declared = frame.get_checksum_from_data();
            if declared.is_some() && declared != frame.get_calculated_checksum() {
                return Err(DecompressError::InvalidStream(
                    "zstd frame checksum does not match its content".to_string(),
                ));
            }
        }
        if !leading_magic(rest).is_some_and(|m| m == ZSTD_MAGIC || is_skippable_magic(m)) {
            return Ok(out);
        }
    }
}

fn leading_magic(bytes: &[u8]) -> Option<u32> {
    match bytes {
        [a, b, c, d, ..] => Some(u32::from_le_bytes([*a, *b, *c, *d])),
        _ => None,
    }
}

fn is_skippable_magic(magic: u32) -> bool {
    (magic & ZSTD_SKIPPABLE_MAGIC_MASK) == ZSTD_SKIPPABLE_MAGIC_BASE
}

/// The bytes after the skippable frame `frame` starts with.
fn after_skippable_frame(frame: &[u8]) -> Result<&[u8], DecompressError> {
    let [_, _, _, _, a, b, c, d, payload @ ..] = frame else {
        return Err(DecompressError::InvalidStream(
            "truncated zstd skippable frame".to_string(),
        ));
    };
    let skip_len = u32::from_le_bytes([*a, *b, *c, *d]) as usize;
    payload.get(skip_len..).ok_or_else(|| {
        DecompressError::InvalidStream("truncated zstd skippable frame payload".to_string())
    })
}

fn invalid_stream(err: impl std::fmt::Display) -> DecompressError {
    DecompressError::InvalidStream(err.to_string())
}

/// Reads `reader` to its end onto `out`, refusing to let `out` pass `limit` bytes.
fn read_bounded(
    reader: &mut dyn Read,
    out: &mut Vec<u8>,
    limit: usize,
) -> Result<(), DecompressError> {
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(invalid_stream)?;
        if n == 0 {
            return Ok(());
        }
        if out.len().saturating_add(n) > limit {
            return Err(DecompressError::DecompressedTooLarge { limit });
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// Builds a valid uncompressed (raw-block) RFC 8878 zstd frame with an explicit
/// `window_log` (`10..=30`) — useful for testing zstd decompression and window-log
/// enforcement without requiring a C zstd encoder.
#[cfg(any(test, feature = "testkit"))]
pub fn build_raw_zstd_frame(payload: &[u8], window_log: Option<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 32);
    out.extend_from_slice(&ZSTD_MAGIC.to_le_bytes());

    match window_log {
        Some(wl) => {
            // Single_Segment_Flag = 0, FCS_Flag = 0 -> explicit Window_Descriptor byte
            out.push(0x00);
            let exp = wl.saturating_sub(10).min(31);
            out.push(exp << 3);
        }
        None => {
            // Single_Segment_Flag = 1, FCS_Flag = 2 (4-byte FCS) -> 0xA0
            out.push(0xA0);
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        }
    }

    // Emit raw blocks (max 128 KiB per block per RFC 8878 section 3.1.1.2)
    const MAX_BLOCK: usize = 128 * 1024;
    if payload.is_empty() {
        // Last_Block = 1, Block_Type = 0 (Raw), Block_Size = 0
        out.extend_from_slice(&[0x01, 0x00, 0x00]);
    } else {
        let mut offset = 0usize;
        while offset < payload.len() {
            let end = (offset + MAX_BLOCK).min(payload.len());
            let chunk = &payload[offset..end];
            let is_last = u32::from(end == payload.len());
            let header = is_last | ((chunk.len() as u32) << 3);
            out.push((header & 0xff) as u8);
            out.push(((header >> 8) & 0xff) as u8);
            out.push(((header >> 16) & 0xff) as u8);
            out.extend_from_slice(chunk);
            offset = end;
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use ou_runtime::testing::OtherWork;
    use parking_lot::Mutex;
    use std::io::Write as _;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    const MAX_BYTES: usize = 64 * 1024 * 1024;

    fn gzip(body: &[u8]) -> std::io::Result<Vec<u8>> {
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(body)?;
        gzip.finish()
    }

    #[tokio::test]
    async fn what_comes_to_much_is_unpacked_to_the_end_and_a_little_once() -> TestResult {
        let little = gzip(&[b'a'; BYTES_IN_PLACE])?;
        let much = gzip(&[b'a'; BYTES_IN_PLACE + 1])?;
        let long = [little.as_slice(), &[0; PACKED_BYTES_IN_PLACE]].concat();
        assert!(much.len() < 200, "{}", much.len());
        for (packed, comes_to, limits) in [
            (&little, Ok(BYTES_IN_PLACE), &[BYTES_IN_PLACE][..]),
            (&much, Ok(BYTES_IN_PLACE + 1), &[BYTES_IN_PLACE, MAX_BYTES]),
            (&long, Ok(BYTES_IN_PLACE), &[MAX_BYTES]),
            (&b"broken".to_vec(), Err(()), &[BYTES_IN_PLACE, MAX_BYTES]),
        ] {
            let tried = Mutex::new(Vec::new());
            let unpack = |limit| {
                tried.lock().push(limit);
                gunzip(packed, limit)
            };
            let unpacked = unpack_out_of_the_way(packed.len(), MAX_BYTES, unpack).await;
            assert_eq!(unpacked.map(|body| body.len()).map_err(drop), comes_to);
            assert_eq!(*tried.lock(), limits);
        }

        // Of a body that may not come to so much, no more is unpacked.
        let unpack = |limit| gunzip(&little, limit);
        let unpacked = unpack_out_of_the_way(little.len(), 1_000, unpack).await;
        let refused = DecompressError::DecompressedTooLarge { limit: 1_000 };
        assert_eq!(
            unpacked.map_err(|error| error.to_string()),
            Err(refused.to_string())
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn others_go_on_while_a_body_that_comes_to_much_is_unpacked() -> TestResult {
        let unpacks = async {
            let others = OtherWork::begin();
            for (length, goes_on) in [(BYTES_IN_PLACE, false), (4 * 1024 * 1024, true)] {
                // Packed, either is short.
                let packed = gzip(&vec![b'a'; length])?;
                assert!(packed.len() < PACKED_BYTES_IN_PLACE);
                let unpack = |limit| gunzip(&packed, limit);
                let unpacks = || unpack_out_of_the_way(packed.len(), MAX_BYTES, unpack);
                assert_eq!(others.goes_on_during(unpacks).await, goes_on, "{length}");
            }
            TestResult::Ok(())
        };
        tokio::spawn(unpacks).await?
    }
}
