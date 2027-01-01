//! Wire-format primitives for `ou-ingest`:
//! - Pure-Rust bounded Snappy block decoder (Prometheus Remote Write & Loki)
//! - Pure-Rust zero-unsafe Protobuf wire reader & writer
//! - Bounded gzip/deflate decompression
//! - RFC 7578 `multipart/form-data` parser
//! - Constant-time HMAC-SHA1 / HMAC-SHA256 / SHA-256 helpers
//! - ClickHouse `JSONEachRow` batch writer helper

use axum::body::Body;
use axum::extract::{ConnectInfo, FromRequestParts, MatchedPath, Request};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
#[cfg(any(test, feature = "testkit"))]
use base64::engine::general_purpose::STANDARD as BASE64_STD;
#[cfg(any(test, feature = "testkit"))]
use base64::Engine as _;
use brotli::Decompressor as BrotliDecompressor;
use flate2::read::ZlibDecoder;
use hmac::{Hmac, Mac};
use http_body_util::BodyExt as _;
use ou_config::js_json;
use ou_db_ch::insert_partitions::day_column;
use ou_db_ch::{ClickHouseError, IngestBuffer, WalRecord};
use ou_runtime::turns::out_of_the_way;
use ou_security::{is_private_network_address, ClientIpResolver};
use ou_telemetry::decode_budget;
use ou_telemetry::decode_share::{in_its_share, share_is_of, unpack_in_share, wait_for_share};
use ou_telemetry::decompress::{
    decompress_payload_with_limit, gunzip_into, unpack_out_of_the_way, ContentEncoding,
    DecompressError,
};
use ou_telemetry::past_days::{open_past_days, TooManyPastDays};
use ou_telemetry::unpacked::{note_request_refused, Unpacked, UnpackedTooLarge};
use serde::de::IgnoredAny;
use serde_json::{Map, Value};
use sha1::Sha1;
use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::convert::Infallible;
use std::future::Future;
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::rc::Rc;
use thiserror::Error;

/// Header name carrying the caller's or ingress's request identifier
/// (`ou_wire::HEADER_REQUEST_ID`).
pub const HEADER_REQUEST_ID: &str = "x-request-id";

tokio::task_local! {
    // Validated `X-Request-Id` for the request currently being handled.
    static CURRENT_REQUEST_ID: Option<String>;
    // The project the request being handled belongs to, once its key is taken.
    static CURRENT_PROJECT: OnceCell<String>;
}

/// Validates an incoming `X-Request-Id` header matching
/// `/^[0-9A-Fa-f]{8}[0-9A-Za-z._:-]{0,120}$/` (same rule as `ou_wire::is_valid_request_id`).
pub fn is_valid_request_id(candidate: &str) -> bool {
    let bytes = candidate.as_bytes();
    if bytes.len() < 8 || bytes.len() > 128 {
        return false;
    }
    if !bytes[..8].iter().all(u8::is_ascii_hexdigit) {
        return false;
    }
    bytes[8..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// Extracts and validates `X-Request-Id` from `headers`.
pub fn extract_request_id(headers: &HeaderMap) -> Option<String> {
    header_str(headers, HEADER_REQUEST_ID)
        .map(str::trim)
        .filter(|candidate| is_valid_request_id(candidate))
        .map(ToString::to_string)
}

/// Extracts the first 8 lowercase hex characters from `request_id`
/// (same rule as `ou_wire::to_error_reference`).
pub fn to_error_reference(request_id: &str) -> Option<String> {
    let mut out = String::with_capacity(8);
    for ch in request_id.chars() {
        if ch.is_ascii_hexdigit() {
            out.push(ch.to_ascii_lowercase());
            if out.len() == 8 {
                return Some(out);
            }
        }
    }
    None
}

/// Returns the validated `X-Request-Id` scoped to the current HTTP request, if any.
pub fn current_request_id() -> Option<String> {
    CURRENT_REQUEST_ID.try_with(Clone::clone).ok().flatten()
}

/// Axum middleware that validates `X-Request-Id` from request headers and scopes it
/// for the request so unexplained 500 responses automatically include `"reference"`.
pub async fn capture_request_id(request: Request, next: Next) -> Response {
    let req_id = extract_request_id(request.headers());
    CURRENT_REQUEST_ID.scope(req_id, next.run(request)).await
}

/// Notes the project the request being handled belongs to, for [`log_requests_too_large`] and
/// for the memory that all requests of a project may take.
pub(crate) fn note_project(project_id: &str) {
    share_is_of(project_id);
    let _ = CURRENT_PROJECT.try_with(|project| project.set(project_id.to_string()));
}

/// The layer that logs where a project's request was refused for its size, and what its sender
/// was told.
pub(crate) async fn log_requests_too_large(request: Request, next: Next) -> Response {
    let route = request.extensions().get::<MatchedPath>().cloned();
    let answered = CURRENT_PROJECT.scope(OnceCell::new(), async {
        let response = next.run(request).await;
        let project = CURRENT_PROJECT.with(|project| project.get().cloned());
        (response, project)
    });
    let (response, project) = answered.await;
    let refused = project.filter(|_| response.status() == StatusCode::PAYLOAD_TOO_LARGE);
    let Some(project) = refused else {
        return response;
    };
    let (parts, body) = response.into_parts();
    // An answer of this server's own, which it has whole.
    let said = body.collect().await.map(|said| said.to_bytes());
    let said = said.unwrap_or_default();
    let route = route.as_ref().map_or("", MatchedPath::as_str);
    let refusal = format!("{route}: {}", String::from_utf8_lossy(&said));
    note_request_refused(&project, &refusal);
    Response::from_parts(parts, Body::from(said))
}

/// The layer that gives each request its share of the memory for those that are read at the same
/// time (`TELEMETRY_DECODE_MAX_INFLIGHT_BYTES`). One that is refused because there is no room for
/// it is to come again, whatever its route answers one that is too large.
pub(crate) async fn hold_share(request: Request, next: Next) -> Response {
    let budget = decode_budget::global();
    let (mut response, has_no_room) = in_its_share(&budget, next.run(request)).await;
    if has_no_room && response.status().is_client_error() {
        *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
        let retry_after = HeaderValue::from(NO_ROOM_RETRY_AFTER_SECONDS);
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, retry_after);
    }
    response
}

/// Formats Node's unexplained 500 error message and optional 8-hex `"reference"`
/// matching `ou_wire::build_error_response(ExceptionCode::ServerException, "", ...)`.
pub fn unexplained_server_error_parts(request_id: Option<&str>) -> (String, Option<String>) {
    let reference = request_id.and_then(to_error_reference);
    let message = match &reference {
        Some(r) => format!(
            "The server ran into a problem it could not explain, so this did not finish. Try again, and if it keeps failing, give this reference to your administrator or OneUptime support: {r}."
        ),
        None => UNEXPLAINED_SERVER_ERROR_MESSAGE.to_string(),
    };
    (message, reference)
}

fn build_json_error_body(
    field: &str,
    status: StatusCode,
    message: String,
    request_id: Option<&str>,
) -> Value {
    let mut body = Map::new();
    if matches!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR | StatusCode::SERVICE_UNAVAILABLE
    ) && message == UNEXPLAINED_SERVER_ERROR_MESSAGE
    {
        let (msg, reference) = unexplained_server_error_parts(request_id);
        body.insert(field.to_string(), Value::String(msg));
        if let Some(r) = reference {
            body.insert("reference".to_string(), Value::String(r));
        }
        return Value::Object(body);
    }
    body.insert(field.to_string(), Value::String(message));
    if (500..=599).contains(&status.as_u16()) {
        if let Some(r) = request_id.and_then(to_error_reference) {
            body.insert("reference".to_string(), Value::String(r));
        }
    }
    Value::Object(body)
}

/// Maximum recursion depth for nested protobuf messages.
pub const MAX_PROTO_DEPTH: usize = 64;

/// Maximum copy length of a single Snappy element (2- or 4-byte offset copy).
const SNAPPY_MAX_COPY_LENGTH: usize = 64;

/// Errors returned by wire-format decoders and encoders.
#[derive(Debug, Error)]
pub enum WireCodecError {
    /// Snappy compressed block is malformed.
    #[error("invalid snappy block: {0}")]
    InvalidSnappy(String),
    /// Decompressed output exceeded configured ceiling.
    #[error("payload exceeds maximum size of {max_bytes} bytes")]
    TooLarge {
        /// Configured byte ceiling.
        max_bytes: usize,
    },
    /// More than is accepted once its rows are counted.
    #[error(transparent)]
    UnpackedTooLarge(#[from] UnpackedTooLarge),
    /// More files than one form may hold.
    #[error(
        "At most {max_files} files can be uploaded in one request. Split the upload across requests."
    )]
    TooManyFiles {
        /// How many it may hold.
        max_files: usize,
    },
    /// More text fields than one form may hold, or a longer one.
    #[error("A form can hold at most {MAX_FORM_FIELDS} text fields of at most {MAX_FORM_FIELD_MB} MB each.")]
    TooMuchFormText,
    /// Unsupported `Content-Encoding`.
    #[error("unsupported content encoding: {0}")]
    UnsupportedEncoding(String),
    /// Gzip or deflate decompression failed.
    #[error("decompression failed: {0}")]
    Decompression(String),
    /// Malformed protobuf wire input.
    #[error("invalid protobuf wire format: {0}")]
    InvalidProtobuf(String),
    /// Malformed multipart/form-data request.
    #[error("invalid multipart body: {0}")]
    InvalidMultipart(String),
    /// ClickHouse ingest buffer write error.
    #[error("ingest buffer error: {0}")]
    Buffer(#[from] ClickHouseError),
    /// It was read, but cannot be stored now.
    #[error("{0}")]
    NotStored(String),
}

// ============================================================================
// 1. Bounded Snappy Block Decompressor (matches SnappyBlock.ts)
// ============================================================================

/// Reads the 32-bit varint uncompressed length preamble of a Snappy block.
fn read_snappy_preamble(input: &[u8]) -> Result<(usize, usize), WireCodecError> {
    let mut length: u64 = 0;
    let mut shift: u32 = 0;
    let mut pos: usize = 0;

    loop {
        let Some(&byte) = input.get(pos) else {
            return Err(WireCodecError::InvalidSnappy(
                "uncompressed length truncated".to_string(),
            ));
        };
        if pos >= 5 {
            return Err(WireCodecError::InvalidSnappy(
                "uncompressed length exceeds 32-bit varint".to_string(),
            ));
        }
        pos += 1;
        length |= u64::from(byte & 0x7f) << shift;
        shift += 7;
        if (byte & 0x80) == 0 {
            break;
        }
    }

    if length > u64::from(u32::MAX) {
        return Err(WireCodecError::InvalidSnappy(
            "uncompressed length exceeds u32::MAX".to_string(),
        ));
    }

    // A u32 always fits a usize on the targets OneUptime builds for; were it
    // not to, the length saturates and is refused as too large.
    Ok((usize::try_from(length).unwrap_or(usize::MAX), pos))
}

/// Decompresses a Snappy block-format buffer with strict pre-allocation bounds.
pub fn snappy_decompress(input: &[u8], max_output_bytes: usize) -> Result<Vec<u8>, WireCodecError> {
    let (declared_len, mut in_pos) = read_snappy_preamble(input)?;
    if declared_len > max_output_bytes {
        return Err(WireCodecError::TooLarge {
            max_bytes: max_output_bytes,
        });
    }

    // No element emits more than 64 bytes per 3 input bytes (2-byte copy).
    let remaining = input.len().saturating_sub(in_pos);
    let max_possible = remaining.div_ceil(3).saturating_mul(SNAPPY_MAX_COPY_LENGTH);
    if declared_len > max_possible {
        return Err(WireCodecError::InvalidSnappy(
            "declared length exceeds maximum representable output".to_string(),
        ));
    }

    let mut output = vec![0u8; declared_len];
    let mut out_pos: usize = 0;

    while in_pos < input.len() {
        let tag = input[in_pos];
        in_pos += 1;
        match tag & 0x03 {
            0 => {
                // Literal
                let mut len = usize::from(tag >> 2);
                if len >= 60 {
                    let extra = len - 59;
                    if in_pos.saturating_add(extra) > input.len() {
                        return Err(WireCodecError::InvalidSnappy(
                            "literal length truncated".to_string(),
                        ));
                    }
                    let mut val: usize = 0;
                    for i in 0..extra {
                        val |= usize::from(input[in_pos + i]) << (8 * i);
                    }
                    in_pos += extra;
                    len = val;
                }
                len = len.saturating_add(1);
                if in_pos.saturating_add(len) > input.len() {
                    return Err(WireCodecError::InvalidSnappy(
                        "literal runs past end of input".to_string(),
                    ));
                }
                if out_pos.saturating_add(len) > output.len() {
                    return Err(WireCodecError::InvalidSnappy(
                        "literal exceeds declared length".to_string(),
                    ));
                }
                output[out_pos..out_pos + len].copy_from_slice(&input[in_pos..in_pos + len]);
                in_pos += len;
                out_pos += len;
            }
            1 => {
                // Copy with 1-byte offset
                let Some(&lo) = input.get(in_pos) else {
                    return Err(WireCodecError::InvalidSnappy(
                        "1-byte copy offset truncated".to_string(),
                    ));
                };
                in_pos += 1;
                let len = 4 + usize::from((tag >> 2) & 0x07);
                let offset = (usize::from(tag >> 5) << 8) | usize::from(lo);
                snappy_apply_copy(&mut output, &mut out_pos, offset, len)?;
            }
            2 => {
                // Copy with 2-byte offset
                if in_pos + 2 > input.len() {
                    return Err(WireCodecError::InvalidSnappy(
                        "2-byte copy offset truncated".to_string(),
                    ));
                }
                let len = 1 + usize::from(tag >> 2);
                let offset = usize::from(u16::from_le_bytes([input[in_pos], input[in_pos + 1]]));
                in_pos += 2;
                snappy_apply_copy(&mut output, &mut out_pos, offset, len)?;
            }
            _ => {
                // Copy with 4-byte offset
                if in_pos + 4 > input.len() {
                    return Err(WireCodecError::InvalidSnappy(
                        "4-byte copy offset truncated".to_string(),
                    ));
                }
                let len = 1 + usize::from(tag >> 2);
                let offset_u32 = u32::from_le_bytes([
                    input[in_pos],
                    input[in_pos + 1],
                    input[in_pos + 2],
                    input[in_pos + 3],
                ]);
                // Saturates where a u32 would not fit a usize: such an offset
                // points before the output's start, and is refused there.
                let offset = usize::try_from(offset_u32).unwrap_or(usize::MAX);
                in_pos += 4;
                snappy_apply_copy(&mut output, &mut out_pos, offset, len)?;
            }
        }
    }

    if out_pos != output.len() {
        return Err(WireCodecError::InvalidSnappy(format!(
            "decoded {out_pos} bytes, expected {}",
            output.len()
        )));
    }

    Ok(output)
}

fn snappy_apply_copy(
    output: &mut [u8],
    out_pos: &mut usize,
    offset: usize,
    len: usize,
) -> Result<(), WireCodecError> {
    if offset == 0 || offset > *out_pos {
        return Err(WireCodecError::InvalidSnappy(
            "copy points before start of output".to_string(),
        ));
    }
    if out_pos.saturating_add(len) > output.len() {
        return Err(WireCodecError::InvalidSnappy(
            "copy exceeds declared length".to_string(),
        ));
    }
    let from = *out_pos - offset;
    for i in 0..len {
        let byte = output[from + i];
        output[*out_pos + i] = byte;
    }
    *out_pos += len;
    Ok(())
}

/// Encodes raw bytes into a valid Snappy block (literal chunks) — useful for
/// wire-format round trips and protocol tests.
#[cfg(any(test, feature = "testkit"))]
pub fn snappy_compress_block(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() + 16);
    // Write 32-bit varint uncompressed length
    let mut len = input.len() as u64;
    loop {
        let mut byte = (len & 0x7f) as u8;
        len >>= 7;
        if len != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if len == 0 {
            break;
        }
    }

    if input.is_empty() {
        return out;
    }

    let mut pos = 0;
    while pos < input.len() {
        let chunk_len = (input.len() - pos).min(65_536);
        let len_minus_one = chunk_len - 1;
        if len_minus_one < 60 {
            out.push((len_minus_one as u8) << 2);
        } else if len_minus_one <= 0xff {
            out.push(60u8 << 2);
            out.push(len_minus_one as u8);
        } else {
            out.push(61u8 << 2);
            out.extend_from_slice(&(len_minus_one as u16).to_le_bytes());
        }
        out.extend_from_slice(&input[pos..pos + chunk_len]);
        pos += chunk_len;
    }
    out
}

// ============================================================================
// 2. Bounded Gzip / Deflate / HTTP Content-Encoding Decoding
// ============================================================================

/// Decompresses gzip, in one stream or several, up to `max_bytes`, failing fast with `TooLarge`.
pub fn gunzip_bounded(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, WireCodecError> {
    gunzip_part(input, max_bytes, &mut 0)
}

/// [`gunzip_bounded`] of one of the parts of a request. Adds to `unpacked` what it came to, also
/// of a part that breaks off: to unpack that one took as long.
pub(crate) fn gunzip_part(
    part: &[u8],
    max_bytes: usize,
    unpacked: &mut usize,
) -> Result<Vec<u8>, WireCodecError> {
    let mut out = Vec::new();
    let read = gunzip_into(&mut out, part, max_bytes);
    *unpacked += out.len();
    read.map(|()| out).map_err(|refusal| match refusal {
        DecompressError::DecompressedTooLarge { limit } => {
            WireCodecError::TooLarge { max_bytes: limit }
        }
        DecompressError::InvalidStream(why) => WireCodecError::Decompression(why),
        other => WireCodecError::Decompression(other.to_string()),
    })
}

/// Decompresses a zlib/deflate stream up to `max_bytes`.
pub fn inflate_bounded(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, WireCodecError> {
    let decoder = ZlibDecoder::new(input);
    read_bounded(decoder, max_bytes)
}

/// Decompresses a Brotli (`br`) stream up to `max_bytes`.
pub fn brotli_bounded(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, WireCodecError> {
    let decoder = BrotliDecompressor::new(input, 4096);
    read_bounded(decoder, max_bytes)
}

/// Decompresses a Zstandard (`zstd`) stream up to `max_bytes`.
pub fn zstd_bounded(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, WireCodecError> {
    decompress_payload_with_limit(
        input,
        ContentEncoding::Zstd,
        max_bytes,
        ou_telemetry::MAX_ZSTD_WINDOW_BYTES,
    )
    .map_err(|err| match err {
        DecompressError::DecompressedTooLarge { limit }
        | DecompressError::WirePayloadTooLarge { limit, .. } => {
            WireCodecError::TooLarge { max_bytes: limit }
        }
        DecompressError::UnsupportedEncoding { received } => {
            WireCodecError::UnsupportedEncoding(received)
        }
        other => WireCodecError::Decompression(other.to_string()),
    })
}

fn read_bounded<R: Read>(reader: R, max_bytes: usize) -> Result<Vec<u8>, WireCodecError> {
    let mut out = Vec::new();
    reader
        .take(max_bytes.saturating_add(1) as u64)
        .read_to_end(&mut out)
        .map_err(|e| WireCodecError::Decompression(e.to_string()))?;
    if out.len() > max_bytes {
        return Err(WireCodecError::TooLarge { max_bytes });
    }
    Ok(out)
}

/// Returns true if `bytes` start with the two-byte gzip magic header (`0x1f 0x8b`).
pub fn is_gzip_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b
}

/// What `bytes` say where they are text, with U+FFFD for a letter that is no UTF-8. `None` for
/// what has a zero byte beside such a letter, as protobuf does.
pub(crate) fn text_of_bytes(bytes: &[u8]) -> Option<Cow<'_, str>> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(Cow::Borrowed(text)),
        Err(_) => (!bytes.contains(&0)).then(|| String::from_utf8_lossy(bytes)),
    }
}

/// Decodes an HTTP body according to `Content-Encoding` (`identity`, `gzip`,
/// `deflate`, `zstd`, `br`, or optional `snappy`) while enforcing wire and decoded byte caps.
pub fn decode_http_body(
    headers: &HeaderMap,
    raw: &[u8],
    max_wire_bytes: usize,
    max_decoded_bytes: usize,
    allow_snappy: bool,
) -> Result<Vec<u8>, WireCodecError> {
    if raw.len() > max_wire_bytes {
        return Err(WireCodecError::TooLarge {
            max_bytes: max_wire_bytes,
        });
    }
    let encoding = header_str(headers, "content-encoding")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match encoding.as_str() {
        "" | "identity" => {
            if raw.len() > max_decoded_bytes {
                return Err(WireCodecError::TooLarge {
                    max_bytes: max_decoded_bytes,
                });
            }
            Ok(raw.to_vec())
        }
        "gzip" | "x-gzip" => gunzip_bounded(raw, max_decoded_bytes),
        "deflate" => inflate_bounded(raw, max_decoded_bytes),
        "zstd" | "x-zstd" => zstd_bounded(raw, max_decoded_bytes),
        "br" | "brotli" => brotli_bounded(raw, max_decoded_bytes),
        "snappy" if allow_snappy => snappy_decompress(raw, max_decoded_bytes),
        other => Err(WireCodecError::UnsupportedEncoding(other.to_string())),
    }
}

/// [`decode_http_body`] out of the way of the server's other requests, unless the body is little.
pub async fn unpack_http_body(
    headers: &HeaderMap,
    raw: &[u8],
    max_wire_bytes: usize,
    max_decoded_bytes: usize,
    allow_snappy: bool,
) -> Result<Vec<u8>, WireCodecError> {
    let unpack = |max_decoded_bytes| {
        decode_http_body(
            headers,
            raw,
            max_wire_bytes,
            max_decoded_bytes,
            allow_snappy,
        )
    };
    if is_sent_plain(headers) {
        out_of_the_way(raw.len(), || unpack(max_decoded_bytes)).await
    } else {
        unpack_out_of_the_way(raw.len(), max_decoded_bytes, unpack).await
    }
}

/// Whether the headers of a request say that its body is not packed.
pub(crate) fn is_sent_plain(headers: &HeaderMap) -> bool {
    let encoding = header_str(headers, "content-encoding").unwrap_or("").trim();
    encoding.is_empty() || encoding.eq_ignore_ascii_case("identity")
}

/// Why [`read_body_within`] stopped reading a body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyReadRefusal {
    /// It said it was, or grew to be, more than the read takes.
    TooLarge,
    /// Its stream broke off before all of it came.
    Broken,
}

/// The length a request says its body is (`Content-Length`), when it says one.
pub fn declared_body_length(headers: &HeaderMap) -> Option<u64> {
    header_str(headers, "content-length").and_then(|raw| raw.trim().parse::<u64>().ok())
}

/// Reads `body` as it was sent, at most `max_bytes` of it (Node's `readCloudStreamBody`): a
/// declared length past that is refused before a byte is read, and a body that grows past it -
/// sent with no length, or with more than it said - at the chunk that passes it, with the rest
/// left unread. A route reads its body with this only once it knows who sent it.
pub async fn read_body_within(
    headers: &HeaderMap,
    mut body: axum::body::Body,
    max_bytes: usize,
) -> Result<axum::body::Bytes, BodyReadRefusal> {
    if declared_body_length(headers).is_some_and(|declared| declared > max_bytes as u64) {
        return Err(BodyReadRefusal::TooLarge);
    }
    let mut received: Vec<u8> = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| BodyReadRefusal::Broken)?;
        if let Ok(data) = frame.into_data() {
            if received.len().saturating_add(data.len()) > max_bytes {
                return Err(BodyReadRefusal::TooLarge);
            }
            received.extend_from_slice(&data);
        }
    }
    Ok(received.into())
}

// ============================================================================
// 3. Minimal Zero-Unsafe Protobuf Wire Reader & Writer
// ============================================================================

/// What a message takes once it is read: about as much as the largest record made of one.
const MESSAGE_BYTES: usize = 256;
/// What a text takes beside its letters.
const TEXT_BYTES: usize = 48;
/// What a packed list takes beside its numbers, and each of them.
const LIST_BYTES: usize = 32;
const NUMBER_BYTES: usize = 8;

/// Zero-unsafe bounded Protobuf wire reader. It counts what is read with it, which takes more in
/// memory than it is long.
#[derive(Debug, Clone)]
pub struct ProtoReader<'a> {
    buf: &'a [u8],
    pos: usize,
    depth: usize,
    /// What has been read takes, over all messages of the body.
    taken: Rc<RefCell<Unpacked>>,
}

impl<'a> ProtoReader<'a> {
    /// Creates a new `ProtoReader` over `buf`.
    pub fn new(buf: &'a [u8]) -> Self {
        Self {
            buf,
            pos: 0,
            depth: 0,
            taken: Rc::new(RefCell::new(Unpacked::decoded())),
        }
    }

    /// A reader of `buf`, a part of this one's message.
    fn part(&self, buf: &'a [u8]) -> Result<Self, WireCodecError> {
        let depth = self.depth + 1;
        if depth > MAX_PROTO_DEPTH {
            return Err(WireCodecError::InvalidProtobuf(
                "maximum nesting depth exceeded".to_string(),
            ));
        }
        Ok(Self {
            buf,
            pos: 0,
            depth,
            taken: Rc::clone(&self.taken),
        })
    }

    /// Counts in `unpacked` what has been read with this reader and those of its parts.
    pub(crate) fn count_in(&self, unpacked: &mut Unpacked) -> Result<(), UnpackedTooLarge> {
        unpacked.add_part(&self.taken.borrow())
    }

    /// Counts `bytes` that what is read takes.
    fn take(&self, bytes: usize) -> Result<(), WireCodecError> {
        Ok(self.taken.borrow_mut().add(bytes)?)
    }

    /// Returns true if there are unread bytes remaining.
    pub fn has_remaining(&self) -> bool {
        self.pos < self.buf.len()
    }

    /// Reads an unsigned 64-bit base-128 varint.
    pub fn read_varint(&mut self) -> Result<u64, WireCodecError> {
        let mut value: u64 = 0;
        let mut shift: u32 = 0;
        for _ in 0..10 {
            let Some(&byte) = self.buf.get(self.pos) else {
                return Err(WireCodecError::InvalidProtobuf(
                    "unexpected EOF reading varint".to_string(),
                ));
            };
            self.pos += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if (byte & 0x80) == 0 {
                return Ok(value);
            }
            shift += 7;
        }
        Err(WireCodecError::InvalidProtobuf(
            "varint exceeds 10 bytes".to_string(),
        ))
    }

    /// Reads a protobuf tag `(field_number, wire_type)`.
    pub fn read_tag(&mut self) -> Result<(u32, u8), WireCodecError> {
        let raw = self.read_varint()?;
        let tag = u32::try_from(raw)
            .map_err(|_| WireCodecError::InvalidProtobuf("tag overflows u32".to_string()))?;
        let field = tag >> 3;
        if field == 0 {
            return Err(WireCodecError::InvalidProtobuf(
                "field number 0 is invalid".to_string(),
            ));
        }
        let wire_type = (tag & 0x07) as u8;
        Ok((field, wire_type))
    }

    /// Reads a zigzag-encoded signed 64-bit integer (`sint64`).
    pub fn read_sint64(&mut self) -> Result<i64, WireCodecError> {
        let n = self.read_varint()?;
        Ok(((n >> 1) as i64) ^ (-((n & 1) as i64)))
    }

    /// Reads a zigzag-encoded signed 32-bit integer (`sint32`).
    pub fn read_sint32(&mut self) -> Result<i32, WireCodecError> {
        let n = self.read_varint()? as u32;
        Ok(((n >> 1) as i32) ^ (-((n & 1) as i32)))
    }

    /// Reads a packed list of numbers (`wire_type == 2`), each with `read`.
    fn read_packed<T>(
        &mut self,
        read: impl Fn(&mut Self) -> Result<T, WireCodecError>,
    ) -> Result<Vec<T>, WireCodecError> {
        self.take(LIST_BYTES)?;
        let bytes = self.read_bytes()?;
        let mut sub = self.part(bytes)?;
        let mut out = Vec::new();
        while sub.has_remaining() {
            sub.take(NUMBER_BYTES)?;
            out.push(read(&mut sub)?);
        }
        Ok(out)
    }

    /// Reads a packed repeated varint field (`wire_type == 2`).
    pub fn read_packed_varints(&mut self) -> Result<Vec<u64>, WireCodecError> {
        self.read_packed(Self::read_varint)
    }

    /// Reads a packed repeated zigzag `sint64` field (`wire_type == 2`).
    pub fn read_packed_sint64(&mut self) -> Result<Vec<i64>, WireCodecError> {
        self.read_packed(Self::read_sint64)
    }

    /// Reads a packed repeated `double` (`f64`) field (`wire_type == 2`).
    pub fn read_packed_f64(&mut self) -> Result<Vec<f64>, WireCodecError> {
        self.read_packed(Self::read_f64)
    }

    /// Reads a 64-bit IEEE-754 little-endian double (`wire_type == 1`).
    pub fn read_f64(&mut self) -> Result<f64, WireCodecError> {
        let slice = self.read_exact_slice(8)?;
        Ok(f64::from_le_bytes([
            slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
        ]))
    }

    /// Reads a 64-bit unsigned fixed integer (`wire_type == 1`).
    pub fn read_fixed64(&mut self) -> Result<u64, WireCodecError> {
        let slice = self.read_exact_slice(8)?;
        Ok(u64::from_le_bytes([
            slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
        ]))
    }

    /// Reads a length-delimited byte slice (`wire_type == 2`).
    pub fn read_bytes(&mut self) -> Result<&'a [u8], WireCodecError> {
        let len_u64 = self.read_varint()?;
        // Saturates where a u64 would not fit a usize: no buffer is that long,
        // so the read is refused as running past the end.
        self.read_exact_slice(usize::try_from(len_u64).unwrap_or(usize::MAX))
    }

    /// Reads a UTF-8 string (`wire_type == 2`). A byte that is no UTF-8 is read as U+FFFD, as
    /// JavaScript reads one: it is not worth the rest of what was sent.
    pub fn read_string(&mut self) -> Result<String, WireCodecError> {
        let bytes = self.read_bytes()?;
        self.take(TEXT_BYTES + bytes.len())?;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }

    /// Reads a length-delimited embedded sub-message with incremented nesting depth.
    pub fn read_submessage(&mut self) -> Result<ProtoReader<'a>, WireCodecError> {
        self.take(MESSAGE_BYTES)?;
        let bytes = self.read_bytes()?;
        self.part(bytes)
    }

    /// Gives `read` the number and the wire type of each field of this message, whose value it
    /// has to read or to skip.
    pub fn each_field(
        mut self,
        mut read: impl FnMut(&mut Self, u32, u8) -> Result<(), WireCodecError>,
    ) -> Result<(), WireCodecError> {
        while self.has_remaining() {
            let (field, wire_type) = self.read_tag()?;
            read(&mut self, field, wire_type)?;
        }
        Ok(())
    }

    /// Skips an unknown field according to its wire type.
    pub fn skip_field(&mut self, wire_type: u8) -> Result<(), WireCodecError> {
        match wire_type {
            0 => {
                let _ = self.read_varint()?;
                Ok(())
            }
            1 => {
                let _ = self.read_exact_slice(8)?;
                Ok(())
            }
            2 => {
                let _ = self.read_bytes()?;
                Ok(())
            }
            5 => {
                let _ = self.read_exact_slice(4)?;
                Ok(())
            }
            other => Err(WireCodecError::InvalidProtobuf(format!(
                "unsupported wire type {other}"
            ))),
        }
    }

    fn read_exact_slice(&mut self, len: usize) -> Result<&'a [u8], WireCodecError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| WireCodecError::InvalidProtobuf("buffer offset overflow".to_string()))?;
        if end > self.buf.len() {
            return Err(WireCodecError::InvalidProtobuf(
                "unexpected EOF in length-delimited field".to_string(),
            ));
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }
}

/// Zero-unsafe Protobuf wire encoder.
#[derive(Debug, Default, Clone)]
pub struct ProtoWriter {
    buf: Vec<u8>,
}

impl ProtoWriter {
    /// Creates an empty `ProtoWriter`.
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Consumes the writer and returns the encoded bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    /// Appends a base-128 varint.
    pub fn write_raw_varint(&mut self, mut value: u64) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            self.buf.push(byte);
            if value == 0 {
                break;
            }
        }
    }

    /// Appends a field tag `(field_number, wire_type)`.
    pub fn write_tag(&mut self, field_number: u32, wire_type: u8) {
        let tag = (u64::from(field_number) << 3) | u64::from(wire_type & 0x07);
        self.write_raw_varint(tag);
    }

    /// Appends a varint field (`wire_type = 0`).
    pub fn write_varint_field(&mut self, field_number: u32, value: u64) {
        self.write_tag(field_number, 0);
        self.write_raw_varint(value);
    }

    /// Appends a double field (`wire_type = 1`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn write_f64_field(&mut self, field_number: u32, value: f64) {
        self.write_tag(field_number, 1);
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    /// Appends a length-delimited byte field (`wire_type = 2`).
    pub fn write_bytes_field(&mut self, field_number: u32, bytes: &[u8]) {
        self.write_tag(field_number, 2);
        self.write_raw_varint(bytes.len() as u64);
        self.buf.extend_from_slice(bytes);
    }

    /// Appends a UTF-8 string field (`wire_type = 2`).
    pub fn write_string_field(&mut self, field_number: u32, value: &str) {
        self.write_bytes_field(field_number, value.as_bytes());
    }
}

// ============================================================================
// 4. Pure-Rust RFC 7578 Multipart Form Parser
// ============================================================================

/// The most text fields that one form may hold (Node's `MAX_MULTIPART_FIELDS`).
const MAX_FORM_FIELDS: usize = 200;
/// The most that one of them may hold, in MB (Node's `MAX_MULTIPART_FIELD_BYTES`).
const MAX_FORM_FIELD_MB: usize = 25;

/// A file part extracted from a `multipart/form-data` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultipartFile {
    /// Form field name.
    pub field_name: String,
    /// Original filename reported in `Content-Disposition`.
    pub file_name: String,
    /// Raw file bytes.
    pub bytes: Vec<u8>,
}

/// Parsed fields and file parts of a `multipart/form-data` request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedMultipart {
    /// Non-file text fields `(name, value)`.
    pub fields: Vec<(String, String)>,
    /// Uploaded file parts.
    pub files: Vec<MultipartFile>,
}

impl ParsedMultipart {
    /// The form of these parts, the text of each field as `text` reads it by its name.
    pub(crate) fn of(parts: Vec<MultipartPart<'_>>, text: impl Fn(&str, &[u8]) -> String) -> Self {
        let mut form = Self::default();
        for part in parts {
            let field_name = part.field_name;
            match part.file_name {
                Some(file_name) => form.files.push(MultipartFile {
                    field_name,
                    file_name,
                    bytes: part.payload.to_vec(),
                }),
                None => {
                    let text = text(&field_name, part.payload);
                    form.fields.push((field_name, text));
                }
            }
        }
        form
    }

    /// Returns the first trimmed text value for `name`.
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Extracts the `boundary=` parameter from a `Content-Type: multipart/form-data; ...` header.
pub fn extract_multipart_boundary(content_type: &str) -> Option<String> {
    let lower = content_type.to_ascii_lowercase();
    if !lower.contains("multipart/form-data") {
        return None;
    }
    header_parameters(content_type)
        .into_iter()
        .find(|(name, value)| name == "boundary" && !value.is_empty())
        .map(|(_, boundary)| boundary)
}

/// Parses a `multipart/form-data` payload into text fields and file parts.
pub fn parse_multipart_form(
    content_type: &str,
    body: &[u8],
    max_files: usize,
) -> Result<ParsedMultipart, WireCodecError> {
    let parts = multipart_parts(content_type, body, max_files)?;
    Ok(ParsedMultipart::of(parts, |_, payload| {
        String::from_utf8_lossy(payload).into_owned()
    }))
}

/// A part of a `multipart/form-data` payload, as it was sent.
pub(crate) struct MultipartPart<'a> {
    pub(crate) field_name: String,
    /// What a file is called; none for a field.
    file_name: Option<String>,
    pub(crate) payload: &'a [u8],
}

/// The parts of a `multipart/form-data` payload, at most `max_files` of them files and
/// [`MAX_FORM_FIELDS`] of them text fields.
pub(crate) fn multipart_parts<'a>(
    content_type: &str,
    body: &'a [u8],
    max_files: usize,
) -> Result<Vec<MultipartPart<'a>>, WireCodecError> {
    let boundary = extract_multipart_boundary(content_type).ok_or_else(|| {
        WireCodecError::InvalidMultipart("missing multipart/form-data boundary".to_string())
    })?;

    let delimiter = format!("--{boundary}").into_bytes();
    let mut parts = Vec::new();
    let (mut files, mut fields) = (0, 0);
    let mut pos = find_subsequence(body, &delimiter, 0).ok_or_else(|| {
        WireCodecError::InvalidMultipart("opening boundary not found".to_string())
    })?;

    loop {
        pos += delimiter.len();
        if body.get(pos..pos + 2) == Some(b"--") {
            break;
        }
        if body.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        } else if body.get(pos) == Some(&b'\n') {
            pos += 1;
        } else {
            return Err(WireCodecError::InvalidMultipart(
                "malformed boundary separator".to_string(),
            ));
        }

        let (next_delim, part_end) =
            next_line_delimiter(body, &delimiter, pos).ok_or_else(|| {
                WireCodecError::InvalidMultipart("closing boundary not found".to_string())
            })?;

        let part = &body[pos..part_end];
        let (header_bytes, payload) = if let Some(sep) = find_subsequence(part, b"\r\n\r\n", 0) {
            (&part[..sep], &part[sep + 4..])
        } else if let Some(sep) = find_subsequence(part, b"\n\n", 0) {
            (&part[..sep], &part[sep + 2..])
        } else {
            return Err(WireCodecError::InvalidMultipart(
                "part missing header separator".to_string(),
            ));
        };

        // A file's name may be in any character set.
        let headers = String::from_utf8_lossy(header_bytes);
        let (field_name, file_name) = parse_content_disposition(&headers)?;

        if file_name.is_some() {
            files += 1;
            if files > max_files {
                return Err(WireCodecError::TooManyFiles { max_files });
            }
        } else {
            fields += 1;
            if fields > MAX_FORM_FIELDS || payload.len() > MAX_FORM_FIELD_MB * 1024 * 1024 {
                return Err(WireCodecError::TooMuchFormText);
            }
        }
        parts.push(MultipartPart {
            field_name,
            file_name,
            payload,
        });

        pos = next_delim;
    }

    Ok(parts)
}

/// The next `delimiter` at the start of a line, searching from `part_start`
/// (the start of a part), and where that part ends: before the line break
/// that precedes the delimiter. RFC 2046 puts every boundary after a line
/// break, so the delimiter's text anywhere else in a line is the part's
/// content, as busboy (Node's parser) reads it. A delimiter straight after
/// the previous boundary's line break leaves an empty part: that line break
/// is the boundary's, so the part never ends before it starts.
fn next_line_delimiter(body: &[u8], delimiter: &[u8], part_start: usize) -> Option<(usize, usize)> {
    let mut from = part_start;
    loop {
        let at = find_subsequence(body, delimiter, from)?;
        let before = &body[..at];
        let line_break = if before.ends_with(b"\r\n") {
            2
        } else {
            usize::from(before.ends_with(b"\n"))
        };
        if line_break > 0 {
            return Some((at, (at - line_break).max(part_start)));
        }
        from = at + 1;
    }
}

fn find_subsequence(haystack: &[u8], needle: &[u8], start: usize) -> Option<usize> {
    if needle.is_empty() || start >= haystack.len() {
        return None;
    }
    haystack[start..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|idx| start + idx)
}

/// The name of a part's field, and of its file when it is one.
fn parse_content_disposition(headers: &str) -> Result<(String, Option<String>), WireCodecError> {
    let parameters = headers
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(header, _)| header.trim().eq_ignore_ascii_case("content-disposition"))
        .flat_map(|(_, value)| header_parameters(value));
    let (mut name, mut filename) = (None, None);
    for (parameter, value) in parameters {
        match parameter.as_str() {
            "name" => name = Some(value),
            "filename" => filename = Some(value),
            _ => {}
        }
    }

    let field_name = name.ok_or_else(|| {
        WireCodecError::InvalidMultipart("part missing Content-Disposition name".to_string())
    })?;
    Ok((field_name, filename))
}

/// The parameters of a header such as `form-data; name="map"; filename="page;1.js.map"`, each
/// with its name in small letters. A value in quotes is read whole, a `;` in it too.
fn header_parameters(header: &str) -> Vec<(String, String)> {
    let mut parameters = Vec::new();
    let mut rest = header;
    while let Some((_, parameter)) = rest.split_once(';') {
        rest = parameter;
        let Some(name_end) = rest.find([';', '=']) else {
            break;
        };
        let (name, value) = rest.split_at(name_end);
        // One without a value says nothing here.
        let Some(value) = value.strip_prefix('=').map(str::trim_start) else {
            continue;
        };
        let value = if let Some(quoted) = value.strip_prefix('"') {
            let (text, after) = until_quote(quoted);
            rest = after;
            text
        } else {
            rest = value;
            let end = value.find(';').unwrap_or(value.len());
            value[..end].trim_end().to_string()
        };
        parameters.push((name.trim().to_ascii_lowercase(), value));
    }
    parameters
}

/// The text before the quote that ends it, with `\"` and `\\` in it as the character that each
/// stands for, and what comes after that quote.
fn until_quote(quoted: &str) -> (String, &str) {
    let mut text = String::new();
    let mut chars = quoted.chars();
    while let Some(next) = chars.next() {
        match next {
            '"' => break,
            '\\' if chars.as_str().starts_with(['"', '\\']) => text.extend(chars.next()),
            next => text.push(next),
        }
    }
    (text, chars.as_str())
}

/// The address of the transport peer a request came over, when the server is
/// served with connect info (axum's `ConnectInfo`): Node's
/// `req.socket.remoteAddress`, the client a request is attributed to when no
/// trusted proxy wrote one (`X-Forwarded-For` holds fewer entries than
/// `TRUSTED_PROXY_HOPS` counts, or the hops are 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientPeer(pub Option<IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for ClientPeer {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Infallible> {
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>();
        Ok(Self(peer.map(|ConnectInfo(address)| address.ip())))
    }
}

/// Goes with a request that was given another `X-Request-Id` than it was sent with: the one it
/// was sent with, if any.
#[derive(Debug, Clone)]
pub struct ReplacedRequestId(pub Option<HeaderValue>);

/// The headers that a request was sent with, without what the server put into them.
#[derive(Debug, Clone)]
pub struct SentHeaders(pub HeaderMap);

impl<S: Send + Sync> FromRequestParts<S> for SentHeaders {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Infallible> {
        let mut headers = parts.headers.clone();
        if let Some(ReplacedRequestId(sent)) = parts.extensions.get::<ReplacedRequestId>() {
            headers.remove(HEADER_REQUEST_ID);
            if let Some(id) = sent {
                headers.insert(HEADER_REQUEST_ID, id.clone());
            }
        }
        Ok(Self(headers))
    }
}

/// The client a wrong key is counted for (`WrongKeyLimit.getClientIp`): the
/// address `resolver` attributes the request to, through the proxies
/// `TRUSTED_PROXY_HOPS` counts (never an entry the client wrote ahead of
/// theirs), else the transport `peer`, as Node's `resolveTrustedClientIp`
/// falls back to the socket's address; or "unknown", which every caller
/// that cannot be placed shares. `None` for a private network address, whose
/// keys Node never counts: the bundled probes and an installation's own
/// senders share those.
pub fn wrong_key_client(
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    resolver: &ClientIpResolver,
) -> Option<String> {
    let client = client_address(headers, peer, resolver);
    (!is_private_network_address(&client)).then_some(client)
}

/// The address a request is attributed to (`WrongKeyLimit.getClientIp`): the one `resolver`
/// reads through the proxies `TRUSTED_PROXY_HOPS` counts, else the transport `peer`, else
/// "unknown", which every caller that cannot be placed shares. A private network address is
/// kept: the limit it is handed to never counts one.
pub fn client_address(
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    resolver: &ClientIpResolver,
) -> String {
    resolver
        .resolve(headers, peer)
        .unwrap_or_else(|| "unknown".to_string())
}

// ============================================================================
// 5. Constant-Time Crypto & Signature Verification
// ============================================================================

/// Constant-time equality comparison on arbitrary byte slices.
pub fn ct_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    ou_crypto::constant_time_eq_bytes(a, b)
}

/// Lowercase hex-encoded SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    ou_crypto::sha256_hex(bytes)
}

// HMAC takes a key of any length, so `new_from_slice` never fails for these:
// the helpers below have no separate path for a key it refuses.

/// Lowercase hex-encoded HMAC-SHA1 of `payload` keyed by `secret`.
#[cfg(any(test, feature = "testkit"))]
pub fn hmac_sha1_hex(secret: &[u8], payload: &[u8]) -> String {
    Hmac::<Sha1>::new_from_slice(secret)
        .map(|mac| hex::encode(mac.chain_update(payload).finalize().into_bytes()))
        .unwrap_or_default()
}

/// Constant-time verification of a hex-encoded HMAC-SHA1 signature.
pub fn verify_hmac_sha1_hex(secret: &[u8], payload: &[u8], presented_hex: &str) -> bool {
    let Ok(presented) = hex::decode(presented_hex.trim()) else {
        return false;
    };
    // `verify_slice` compares the lengths, then the bytes in constant time.
    Hmac::<Sha1>::new_from_slice(secret)
        .is_ok_and(|mac| mac.chain_update(payload).verify_slice(&presented).is_ok())
}

/// Lowercase hex-encoded HMAC-SHA256 of `payload` keyed by `secret`.
pub fn hmac_sha256_hex(secret: &[u8], payload: &[u8]) -> String {
    ou_crypto::hmac_sha256_hex(secret, payload)
}

/// Constant-time verification of a hex-encoded HMAC-SHA256 signature (optional `sha256=` prefix).
pub fn verify_hmac_sha256_hex(secret: &[u8], payload: &[u8], presented_sig: &str) -> bool {
    let cleaned = presented_sig.trim();
    let hex_part = cleaned
        .strip_prefix("sha256=")
        .or_else(|| cleaned.strip_prefix("SHA256="))
        .unwrap_or(cleaned);
    let expected = ou_crypto::hmac_sha256_bytes(secret, payload);
    ou_crypto::constant_time_eq_hex_digest(hex_part, &expected)
}

// ============================================================================
// 6. HTTP Header, Auth Extraction & ClickHouse Batch Helpers
// ============================================================================

/// Reads a UTF-8 header value by case-insensitive name.
pub fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// Extracts `<token>` from `Authorization: Bearer <token>`.
pub fn extract_bearer_token(headers: &HeaderMap) -> Option<String> {
    token_after_scheme(headers, "bearer ")
}

/// The credential after `scheme` (lowercase, with its trailing space) in the
/// `Authorization` header. The value is trimmed and longer than the scheme,
/// so what follows the scheme ends in a character that is not a space: the
/// credential is never empty.
fn token_after_scheme(headers: &HeaderMap, scheme: &str) -> Option<String> {
    let auth = header_str(headers, "authorization")?.trim();
    let rest = auth.get(scheme.len()..).filter(|rest| !rest.is_empty())?;
    auth[..scheme.len()]
        .eq_ignore_ascii_case(scheme)
        .then(|| rest.trim().to_string())
}

/// Extracts `(username, password)` from `Authorization: Basic <base64>`.
#[cfg(any(test, feature = "testkit"))]
pub fn extract_basic_credentials(headers: &HeaderMap) -> Option<(String, String)> {
    let encoded = token_after_scheme(headers, "basic ")?;
    let decoded = BASE64_STD.decode(encoded).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let (user, pass) = text.split_once(':')?;
    Some((user.to_string(), pass.to_string()))
}

/// Extracts a token from `Authorization: Splunk <token>`.
#[cfg(any(test, feature = "testkit"))]
pub fn extract_splunk_token(headers: &HeaderMap) -> Option<String> {
    token_after_scheme(headers, "splunk ")
}

/// Writes `rows` as ClickHouse `JSONEachRow` NDJSON into an `ou_db_ch::IngestBuffer`.
pub async fn write_ch_rows(
    buffer: &dyn IngestBuffer,
    table: &str,
    rows: &[Value],
) -> Result<(), ClickHouseError> {
    if rows.is_empty() {
        return Ok(());
    }
    buffer.append(&ndjson_record(table, rows).await).await
}

/// [`write_ch_rows`] of what OneUptime worked out itself from what it was sent: no telemetry a
/// project sent ([`IngestBuffer::append_own`]).
pub(crate) async fn write_own_rows(
    buffer: &dyn IngestBuffer,
    table: &str,
    rows: &[Value],
) -> Result<(), ClickHouseError> {
    if rows.is_empty() {
        return Ok(());
    }
    buffer.append_own(&ndjson_record(table, rows).await).await
}

/// About how much there is to go over in so many rows, which nobody has counted.
pub(crate) fn about_bytes(rows: usize) -> usize {
    rows.saturating_mul(1024)
}

async fn ndjson_record(table: &str, rows: &[Value]) -> WalRecord {
    let lines = || {
        let mut payload = Vec::with_capacity(rows.len() * 128);
        for row in rows {
            // A `Value` always serializes: its Display is its compact JSON.
            payload.extend_from_slice(row.to_string().as_bytes());
            payload.push(b'\n');
        }
        payload
    };
    WalRecord {
        table: table.to_string(),
        payload: out_of_the_way(about_bytes(rows.len()), lines).await,
    }
}

/// Builds a JSON `{ "message": ... }` error response with the given HTTP status.
/// When `status` is 5xx and the current request carries a valid `X-Request-Id`,
/// attaches `"reference"` (and uses Node's support-reference text for unexplained 500s).
pub fn json_error(status: StatusCode, message: impl Into<String>) -> Response {
    let req_id = current_request_id();
    let body = build_json_error_body("message", status, message.into(), req_id.as_deref());
    (status, Json(body)).into_response()
}

/// Builds a JSON `{ "message": ... }` error response with a `Retry-After` header.
pub fn json_error_with_retry_after(
    status: StatusCode,
    message: impl Into<String>,
    retry_after_seconds: u64,
) -> Response {
    let mut resp = json_error(status, message);
    resp.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from(retry_after_seconds.max(1)),
    );
    resp
}

/// What Node answers a failure nothing explains, with no request reference
/// to give (`UNEXPLAINED_ERROR_MESSAGES.server`): the cause stays out of the
/// answer.
pub const UNEXPLAINED_SERVER_ERROR_MESSAGE: &str =
    "The server ran into a problem it could not explain, so this did not finish. Try again in a moment.";

/// A refusal after the key check, answered as Node's error handler answers
/// a route's `next(err)`: `{ "error": ... }`.
/// When `status` is 5xx and the current request carries a valid `X-Request-Id`,
/// attaches `"reference"` (and uses Node's support-reference text for unexplained 500s).
pub fn json_refusal(status: StatusCode, message: impl Into<String>) -> Response {
    let req_id = current_request_id();
    let body = build_json_error_body("error", status, message.into(), req_id.as_deref());
    (status, Json(body)).into_response()
}

/// Builds a JSON `{ "error": ... }` unexplained 500 response carrying `request_id`'s
/// support reference when valid (falling back to the request-scoped `X-Request-Id`).
pub fn unexplained_refusal_response(request_id: Option<&str>) -> Response {
    let scoped = if request_id.is_some() {
        None
    } else {
        current_request_id()
    };
    let effective = request_id.or(scoped.as_deref());
    let body = build_json_error_body(
        "error",
        StatusCode::INTERNAL_SERVER_ERROR,
        UNEXPLAINED_SERVER_ERROR_MESSAGE.to_string(),
        effective,
    );
    (StatusCode::INTERNAL_SERVER_ERROR, Json(body)).into_response()
}

/// [`json_refusal`] with a `Retry-After` header.
pub fn json_refusal_with_retry_after(
    status: StatusCode,
    message: impl Into<String>,
    retry_after_seconds: u64,
) -> Response {
    let mut resp = json_refusal(status, message);
    resp.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from(retry_after_seconds.max(1)),
    );
    resp
}

/// Lets in `rows` for `table`, which ClickHouse is given at once, unless they are of more days long
/// past than their project may send for now.
pub(crate) fn open_past_days_http(
    project_id: &str,
    table: &'static str,
    rows: &[Value],
) -> Result<(), Response> {
    let Some(column) = day_column(table) else {
        return Ok(());
    };
    let times = rows.iter().filter_map(|row| row.get(column)?.as_str());
    open_past_days(project_id, times.map(|time| (table, time)))
        .map_err(|refusal| too_many_past_days(&refusal))
}

/// The refusal of rows of too many days long past, with when to send them again.
pub(crate) fn too_many_past_days(refusal: &TooManyPastDays) -> Response {
    json_refusal_with_retry_after(
        StatusCode::TOO_MANY_REQUESTS,
        refusal.to_string(),
        refusal.seconds,
    )
}

/// Maps a [`WireCodecError`] into the refusal of a body, `{ "error": ... }`
/// as Node's error handler answers its body readers' refusals.
pub fn map_wire_codec_error(err: WireCodecError) -> Response {
    match err {
        WireCodecError::TooLarge { max_bytes } => json_refusal(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("Payload exceeds maximum size of {max_bytes} bytes."),
        ),
        WireCodecError::UnpackedTooLarge(_)
        | WireCodecError::TooManyFiles { .. }
        | WireCodecError::TooMuchFormText => {
            json_refusal(StatusCode::PAYLOAD_TOO_LARGE, err.to_string())
        }
        WireCodecError::UnsupportedEncoding(enc) => json_refusal(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            format!("Unsupported Content-Encoding: {enc}."),
        ),
        WireCodecError::Buffer(_) | WireCodecError::NotStored(_) => {
            json_refusal_with_retry_after(StatusCode::SERVICE_UNAVAILABLE, "Ingest buffer busy.", 5)
        }
        other => json_refusal(StatusCode::BAD_REQUEST, other.to_string()),
    }
}

/// Why a body is refused, in words for the one who sent it.
#[derive(Debug, PartialEq, Eq, Error)]
pub(crate) enum BodyRefusal {
    /// It is not what the endpoint takes.
    #[error("{0}")]
    Unreadable(String),
    #[error(transparent)]
    TooLarge(#[from] UnpackedTooLarge),
}

impl From<String> for BodyRefusal {
    fn from(problem: String) -> Self {
        Self::Unreadable(problem)
    }
}

impl BodyRefusal {
    pub(crate) fn status(&self) -> StatusCode {
        match self {
            Self::Unreadable(_) => StatusCode::BAD_REQUEST,
            Self::TooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
        }
    }
}

/// Counts what `text` takes once it is read as JSON. `false` where it is something else, also JSON
/// that breaks off: nothing of that is counted, and it is not to be read.
pub(crate) fn count_json(text: &[u8], unpacked: &mut Unpacked) -> Result<bool, UnpackedTooLarge> {
    if js_json::from_slice::<IgnoredAny>(text).is_err() {
        return Ok(false);
    }
    unpacked.json(text)?;
    Ok(true)
}

/// `text` read as JSON, `None` where it is something else. What it takes is counted in `unpacked`
/// before it is read.
pub(crate) fn read_json(
    text: &[u8],
    unpacked: &mut Unpacked,
) -> Result<Option<Value>, UnpackedTooLarge> {
    if !count_json(text, unpacked)? {
        return Ok(None);
    }
    Ok(js_json::from_slice(text).ok())
}

/// [`read_json`] of a request's body, out of the way of the server's other requests, with the
/// answer to one that takes too much.
pub(crate) async fn read_json_http(body: &[u8]) -> Result<Option<Value>, Response> {
    let read = || read_json(body, &mut Unpacked::default());
    out_of_the_way(body.len(), read)
        .await
        .map_err(too_large_http)
}

/// The answer to a request that comes to too much.
pub(crate) fn too_large_http(err: UnpackedTooLarge) -> Response {
    map_wire_codec_error(err.into())
}

/// Decodes an HTTP request body (respecting `Content-Encoding` and max sizes),
/// mapping codec errors directly to standard HTTP error responses.
pub async fn decode_body_http(
    headers: &HeaderMap,
    raw: &[u8],
    max_wire_bytes: usize,
    max_decoded_bytes: usize,
    allow_snappy: bool,
) -> Result<Vec<u8>, Response> {
    unpack_http_body(
        headers,
        raw,
        max_wire_bytes,
        max_decoded_bytes,
        allow_snappy,
    )
    .await
    .map_err(map_wire_codec_error)
}

/// How soon a request that there is no room for may come again.
pub(crate) const NO_ROOM_RETRY_AFTER_SECONDS: u64 = 5;
/// What a request takes for each byte of its unpacked body, as far as that can be told before it
/// is read: its JSON or its messages, and the records made of them. What smaller records take
/// beyond that is counted as they are read.
const SHARE_PER_BYTE: usize = 12;

/// Waits until there is room for a request whose unpacked body is `bytes` long.
pub(crate) async fn wait_for_room(bytes: usize) -> Result<(), UnpackedTooLarge> {
    let share = bytes.saturating_mul(SHARE_PER_BYTE);
    Ok(wait_for_share(share).await?)
}

/// Unpacks a body with `unpacking`, which says how long it is then, and waits until there is room
/// for its request.
pub(crate) async fn unpack_in_room<T, E>(
    unpacking: impl Future<Output = Result<(T, usize), E>>,
) -> Result<Result<T, E>, UnpackedTooLarge> {
    let unpacking = async {
        let unpacked = unpacking.await;
        unpacked.map(|(unpacked, bytes)| (unpacked, bytes.saturating_mul(SHARE_PER_BYTE)))
    };
    Ok(unpack_in_share(unpacking).await?)
}

/// An HTTP request's body, unpacked, once there is room for the request, or the answer to one
/// that cannot be read. It may be `max_bytes` long as it is sent and as it is unpacked.
pub(crate) async fn read_body_http(
    headers: &HeaderMap,
    raw: &[u8],
    max_bytes: usize,
    allow_snappy: bool,
) -> Result<Vec<u8>, Response> {
    let unpacking = unpack_http_body(headers, raw, max_bytes, max_bytes, allow_snappy);
    let body = if is_sent_plain(headers) {
        wait_for_room(raw.len()).await.map_err(too_large_http)?;
        unpacking.await
    } else {
        let unpacking = async { unpacking.await.map(with_its_length) };
        unpack_in_room(unpacking).await.map_err(too_large_http)?
    };
    body.map_err(map_wire_codec_error)
}

/// [`read_body_http`] of a body that is packed with snappy though its headers do not say so, or
/// is taken as it is where it is not.
pub(crate) async fn read_snappy_or_raw_http(
    raw: &[u8],
    max_bytes: usize,
) -> Result<Vec<u8>, Response> {
    let unpack = |max_bytes| snappy_decompress(raw, max_bytes);
    let unpacking = async {
        let unpacked = unpack_out_of_the_way(raw.len(), max_bytes, unpack).await;
        Ok(with_its_length(unpacked.unwrap_or_else(|_| raw.to_vec())))
    };
    let body = unpack_in_room(unpacking).await.map_err(too_large_http)?;
    body.map_err(map_wire_codec_error)
}

fn with_its_length(body: Vec<u8>) -> (Vec<u8>, usize) {
    let bytes = body.len();
    (body, bytes)
}

/// Writes ClickHouse `JSONEachRow` records via `IngestBuffer`, returning `503`
/// with `Retry-After: 5` on buffer failure.
pub async fn write_rows_http(
    buffer: &dyn IngestBuffer,
    table: &str,
    rows: &[Value],
) -> Result<(), Response> {
    write_ch_rows(buffer, table, rows)
        .await
        .map_err(|err| map_wire_codec_error(WireCodecError::Buffer(err)))
}

/// [`write_rows_http`] of what OneUptime worked out itself ([`write_own_rows`]).
pub(crate) async fn write_own_rows_http(
    buffer: &dyn IngestBuffer,
    table: &str,
    rows: &[Value],
) -> Result<(), Response> {
    write_own_rows(buffer, table, rows)
        .await
        .map_err(|err| map_wire_codec_error(WireCodecError::Buffer(err)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::HeaderValue;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use ou_runtime::testing::OtherWork;
    use ou_telemetry::decode_budget::TelemetryDecodeByteBudget;
    use serde_json::json;
    use std::io::Write as _;

    #[tokio::test]
    async fn wire_compression_body_limits_protobuf_reader_and_error_responses_cover_edges() {
        // zstd_bounded invalid payload & decode_http_body encoding dispatch
        assert!(matches!(
            zstd_bounded(b"not-zstd", 64),
            Err(WireCodecError::Decompression(_))
        ));
        let mut h = HeaderMap::new();
        h.insert("content-encoding", HeaderValue::from_static("zstd"));
        assert!(decode_http_body(&h, b"bad", 64, 64, false).is_err());
        h.insert("content-encoding", HeaderValue::from_static("br"));
        assert!(decode_http_body(&h, b"bad", 64, 64, false).is_err());
        h.insert("content-encoding", HeaderValue::from_static("deflate"));
        assert!(decode_http_body(&h, b"bad", 64, 64, false).is_err());
        h.insert("content-encoding", HeaderValue::from_static("snappy"));
        assert!(matches!(
            decode_http_body(&h, b"bad", 64, 64, false),
            Err(WireCodecError::UnsupportedEncoding(_))
        ));
        assert!(matches!(
            decode_http_body(&HeaderMap::new(), &[0u8; 10], 5, 10, false),
            Err(WireCodecError::TooLarge { max_bytes: 5 })
        ));
        assert!(matches!(
            decode_http_body(&HeaderMap::new(), &[0u8; 10], 20, 5, false),
            Err(WireCodecError::TooLarge { max_bytes: 5 })
        ));

        // read_body_within declared content-length refusal and streaming overflow
        let mut big_h = HeaderMap::new();
        big_h.insert("content-length", HeaderValue::from_static("100"));
        assert_eq!(
            read_body_within(&big_h, Body::from("hi"), 10).await,
            Err(BodyReadRefusal::TooLarge)
        );
        assert_eq!(
            read_body_within(&HeaderMap::new(), Body::from("0123456789abcdef"), 8).await,
            Err(BodyReadRefusal::TooLarge)
        );
        assert_eq!(
            read_body_within(&HeaderMap::new(), Body::from("ok"), 8).await,
            Ok(axum::body::Bytes::from_static(b"ok"))
        );

        // ProtoReader packed sint64, sint32, f64, f32, fixed64, fixed32, skip_field, errors
        let mut w = ProtoWriter::new();
        // field 1: packed sint64 [-1, 2] -> zigzag [1, 4]
        let mut p_s64 = ProtoWriter::new();
        p_s64.write_raw_varint(1);
        p_s64.write_raw_varint(4);
        w.write_bytes_field(1, &p_s64.into_bytes());
        // field 2: packed sint32 [-2, 3] -> zigzag [3, 6]
        let mut p_s32 = ProtoWriter::new();
        p_s32.write_raw_varint(3);
        p_s32.write_raw_varint(6);
        w.write_bytes_field(2, &p_s32.into_bytes());
        // field 3: packed f64 [1.25, -2.5]
        let mut p_f64 = Vec::new();
        p_f64.extend_from_slice(&1.25f64.to_le_bytes());
        p_f64.extend_from_slice(&(-2.5f64).to_le_bytes());
        w.write_bytes_field(3, &p_f64);
        // field 4: f32 (wire type 5)
        w.write_tag(4, 5);
        w.buf.extend_from_slice(&3.5f32.to_le_bytes());
        // field 5: fixed64 (wire type 1)
        w.write_tag(5, 1);
        w.buf
            .extend_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
        // field 6: fixed32 (wire type 5)
        w.write_tag(6, 5);
        w.buf.extend_from_slice(&0xdead_beefu32.to_le_bytes());
        // unknown fields to skip (wire types 0, 1, 2, 5)
        w.write_varint_field(7, 99);
        w.write_f64_field(8, 1.0);
        w.write_string_field(9, "skip");
        w.write_tag(10, 5);
        w.buf.extend_from_slice(&0u32.to_le_bytes());

        let bytes = w.into_bytes();
        let mut r = ProtoReader::new(&bytes);
        assert_eq!(r.read_tag().ok(), Some((1, 2)));
        assert_eq!(r.read_packed_sint64().ok(), Some(vec![-1, 2]));
        assert_eq!(r.read_tag().ok(), Some((2, 2)));
        assert!(r.skip_field(2).is_ok());
        assert_eq!(r.read_tag().ok(), Some((3, 2)));
        assert_eq!(r.read_packed_f64().ok(), Some(vec![1.25, -2.5]));
        assert_eq!(r.read_tag().ok(), Some((4, 5)));
        assert!(r.skip_field(5).is_ok());
        assert_eq!(r.read_tag().ok(), Some((5, 1)));
        assert_eq!(r.read_fixed64().ok(), Some(0x1122_3344_5566_7788));
        assert_eq!(r.read_tag().ok(), Some((6, 5)));
        assert!(r.skip_field(5).is_ok());
        for expected in [(7, 0), (8, 1), (9, 2), (10, 5)] {
            let (f, wt) = r.read_tag().unwrap_or((0, 99));
            assert_eq!((f, wt), expected);
            assert!(r.skip_field(wt).is_ok());
        }
        assert!(r.skip_field(3).is_err());

        let r3 = unexplained_refusal_response(Some("req-456"));
        assert_eq!(r3.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let r4 = unexplained_refusal_response(None);
        assert_eq!(r4.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            map_wire_codec_error(WireCodecError::TooLarge { max_bytes: 10 }).status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_eq!(
            map_wire_codec_error(WireCodecError::UnsupportedEncoding("lz4".to_string())).status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        assert_eq!(
            map_wire_codec_error(WireCodecError::InvalidProtobuf("bad".to_string())).status(),
            StatusCode::BAD_REQUEST
        );
    }

    /// A body of many brackets is no JSON for that, and is taken as the text it is.
    /// Its share is told by its unpacked body, packed or not.
    #[tokio::test]
    async fn a_request_waits_for_what_its_body_comes_to() -> Result<(), Box<dyn std::error::Error>>
    {
        const MB: usize = 1024 * 1024;
        let budget = TelemetryDecodeByteBudget::new(64 * MB);
        let body = vec![b' '; 3 * MB];
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(&body)?;
        let packed = gzip.finish()?;
        for (encoding, sent) in [("identity", &body), ("gzip", &packed)] {
            let mut headers = HeaderMap::new();
            headers.insert("content-encoding", HeaderValue::from_static(encoding));
            for (max_bytes, answer) in [
                (3 * MB, Ok(3 * MB)),
                (3 * MB - 1, Err(StatusCode::PAYLOAD_TOO_LARGE)),
            ] {
                let request = async {
                    let read = read_body_http(&headers, sent, max_bytes, false).await;
                    if read.is_ok() {
                        assert_eq!(budget.in_flight_bytes(), 3 * MB * SHARE_PER_BYTE);
                    }
                    read.map(|body| body.len())
                        .map_err(|refusal| refusal.status())
                };
                let read = in_its_share(&budget, request).await;
                assert_eq!(read, (answer, false), "{encoding}");
                assert_eq!(budget.in_flight_bytes(), 0);
            }
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn others_go_on_while_a_large_body_is_unpacked(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        const MAX_BYTES: usize = 32 * 1024 * 1024;
        let unpacks = async {
            let others = OtherWork::begin();
            for (length, goes_on) in [(1_000, false), (MAX_BYTES, true)] {
                let body = vec![b' '; length];
                let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
                gzip.write_all(&body)?;
                for (encoding, sent) in [
                    ("", &body),
                    ("identity", &body),
                    ("gzip", &gzip.finish()?),
                    ("snappy", &snappy_compress_block(&body)),
                ] {
                    let mut headers = HeaderMap::new();
                    headers.insert("content-encoding", HeaderValue::from_static(encoding));
                    let unpack =
                        || unpack_http_body(&headers, sent, MAX_BYTES * 2, MAX_BYTES, true);
                    let unpacked = unpack().await.map(|unpacked| unpacked == body);
                    assert_eq!(unpacked.ok(), Some(true), "{length} bytes, {encoding:?}");
                    let went_on = others.goes_on_during(unpack).await;
                    assert_eq!(went_on, goes_on, "{length} bytes, {encoding:?}");
                }
            }
            Ok(())
        };
        tokio::spawn(unpacks).await?
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn others_go_on_while_much_json_is_read_and_many_rows_are_written(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let works = async {
            let others = OtherWork::begin();
            for (count, goes_on) in [(10, false), (20_000, true)] {
                let rows = vec![json!({"name": "a"}); count];
                let body = Value::from(rows.clone()).to_string().into_bytes();
                let read = || read_json_http(&body);
                let is_read = read().await.map_err(|_| "it was refused")?;
                assert_eq!(is_read, Some(Value::from(rows.clone())));
                let went_on = others.goes_on_during(read).await;
                assert_eq!(went_on, goes_on, "{count} objects are read");

                let write = || ndjson_record("LogItemV3", &rows);
                let written = write().await.payload;
                assert_eq!(written, "{\"name\":\"a\"}\n".repeat(count).into_bytes());
                let went_on = others.goes_on_during(write).await;
                assert_eq!(went_on, goes_on, "{count} rows are written");
            }
            Ok(())
        };
        tokio::spawn(works).await?
    }

    #[test]
    fn json_is_counted_before_it_is_read() {
        let read = |text: &str| read_json(text.as_bytes(), &mut Unpacked::default());
        assert_eq!(read(r#"{"a":1}"#), Ok(Some(json!({ "a": 1 }))));

        let objects = "{},".repeat(1_100_000);
        assert_eq!(read(&objects), Ok(None));
        let refusal = read(&format!("[{objects}{{}}]")).map_err(|refusal| refusal.to_string());
        assert!(refusal.is_err_and(|refusal| refusal.contains("more than 256 MB")));
    }

    #[test]
    fn a_reader_of_protobuf_counts_what_it_reads_over_the_whole_body() -> Result<(), WireCodecError>
    {
        let mut label = ProtoWriter::new();
        label.write_string_field(1, "shop");
        let mut body = ProtoWriter::new();
        body.write_bytes_field(1, &label.into_bytes());
        // Three numbers of a byte each.
        body.write_bytes_field(2, &[1, 2, 3]);
        let body = body.into_bytes();

        let mut reader = ProtoReader::new(&body);
        reader.read_tag()?;
        let mut label = reader.read_submessage()?;
        label.read_tag()?;
        assert_eq!(label.read_string()?, "shop");
        reader.read_tag()?;
        assert_eq!(reader.read_packed_varints()?, [1, 2, 3]);
        let read = MESSAGE_BYTES + TEXT_BYTES + "shop".len() + LIST_BYTES + 3 * NUMBER_BYTES;
        for counted in [reader, label] {
            let mut unpacked = Unpacked::default();
            counted.count_in(&mut unpacked)?;
            assert_eq!(unpacked.bytes(), read);
        }

        let messages = [0x0a, 0].repeat(2_200_000);
        let mut reader = ProtoReader::new(&messages);
        let mut read = 0;
        let refusal = loop {
            reader.read_tag()?;
            match reader.read_submessage() {
                Ok(_) => read += 1,
                Err(refusal) => break refusal,
            }
        };
        assert!(matches!(refusal, WireCodecError::UnpackedTooLarge(_)));
        assert_eq!(read, 512 * 1024 * 1024 / MESSAGE_BYTES);
        Ok(())
    }
}
