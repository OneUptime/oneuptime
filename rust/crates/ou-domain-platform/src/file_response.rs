//! A stored file sent as Node's `Response.sendFileResponse` sends one, after
//! `Response.setNoCacheHeaders`: what every attachment route answers with.

use crate::state::StoredFile;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

/// Raster images, shown in the page (Node's `SAFE_IMAGE_MIME_TYPES`).
const SAFE_IMAGE_MIME_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/x-icon",
    "image/bmp",
    "image/tiff",
    "image/avif",
    "image/heic",
    "image/jpg",
    "image/pjpeg",
    "image/vnd.microsoft.icon",
    "image/x-ms-bmp",
];

/// Browser-playable videos, shown in the page as raster images are (Node's
/// `SAFE_VIDEO_MIME_TYPES`).
const SAFE_VIDEO_MIME_TYPES: &[&str] = &[
    "video/mp4",
    "video/webm",
    "video/quicktime",
    "video/ogg",
    "video/x-m4v",
];

/// The other types Node knows (its `MimeType` enum): sent back as they are,
/// but always downloaded.
const DOWNLOADED_MIME_TYPES: &[&str] = &[
    "audio/aac",
    "image/svg+xml",
    "application/pdf",
    "application/msword",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "text/plain",
    "text/markdown",
    "text/csv",
    "application/rtf",
    "application/vnd.oasis.opendocument.text",
    "application/json",
    "application/zip",
    "application/vnd.ms-excel",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.oasis.opendocument.spreadsheet",
    "application/vnd.ms-powerpoint",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.oasis.opendocument.presentation",
    "application/vnd.tcpdump.pcap",
];

/// What a type Node does not know goes out as: opaque bytes, never a page.
const FALLBACK_MIME_TYPE: &str = "application/octet-stream";

/// What every served file carries so that, opened on its own, it has no
/// origin, runs no script and cannot be framed.
const FILE_CONTENT_SECURITY_POLICY: &str =
    "sandbox; script-src 'none'; object-src 'none'; frame-ancestors 'none'";

/// Node cuts a file's name at 100 UTF-16 code units.
const MAX_FILE_NAME_UNITS: usize = 100;

/// The type a stored file goes out as (`Response.getSafeFileType`): only a
/// type Node knows, so an uploaded "text/html" never runs as a page.
pub fn safe_file_type(stored: &str) -> &'static str {
    let normalized = stored.trim().to_ascii_lowercase();
    SAFE_IMAGE_MIME_TYPES
        .iter()
        .chain(SAFE_VIDEO_MIME_TYPES)
        .chain(DOWNLOADED_MIME_TYPES)
        .find(|known| **known == normalized)
        .copied()
        .unwrap_or(FALLBACK_MIME_TYPE)
}

/// `disposition; filename="…"; filename*=UTF-8''…` as Node's
/// `Response.getContentDisposition` writes it: the name trimmed and cut at
/// 100 UTF-16 units, or "download"; once as ASCII, every character but
/// letters, digits, `.`, `_` and `-` an underscore for each of its UTF-16
/// units; and once whole, percent-encoded.
pub fn content_disposition(disposition: &str, name: &str) -> String {
    let mut file_name = String::new();
    let mut units = 0;
    for c in name.trim().chars() {
        units += c.len_utf16();
        if units > MAX_FILE_NAME_UNITS {
            break;
        }
        file_name.push(c);
    }
    if file_name.is_empty() {
        file_name.push_str("download");
    }
    let ascii: String = file_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c.to_string()
            } else {
                "_".repeat(c.len_utf16())
            }
        })
        .collect();
    let encoded: String = file_name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    format!("{disposition}; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

/// What a `Range` header asks of a file `total` bytes long
/// (`parseByteRangeHeader`): one range of it, nothing it can give, or the
/// whole file - for no header, several ranges or anything not understood.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    /// Bytes `start..=end`.
    Valid {
        /// First byte.
        start: usize,
        /// Last byte.
        end: usize,
    },
    /// A range the file cannot satisfy.
    Unsatisfiable,
    /// The whole file.
    Ignore,
}

/// A decimal Node's `Number` reads as a safe integer.
fn safe_integer(digits: &str) -> Option<usize> {
    const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
    digits
        .parse::<u64>()
        .ok()
        .filter(|value| *value <= MAX_SAFE_INTEGER)
        .and_then(|value| usize::try_from(value).ok())
}

/// Reads one `bytes=start-end` range of a file `total` bytes long.
pub fn parse_byte_range(range: Option<&str>, total: usize) -> ByteRange {
    let Some(trimmed) = range.map(str::trim).filter(|r| !r.is_empty()) else {
        return ByteRange::Ignore;
    };
    if trimmed.contains(',') {
        return ByteRange::Ignore;
    }
    let Some(spec) = trimmed
        .get(..6)
        .filter(|prefix| prefix.eq_ignore_ascii_case("bytes="))
        .map(|_| &trimmed[6..])
    else {
        return ByteRange::Ignore;
    };
    let Some((start, end)) = spec.split_once('-') else {
        return ByteRange::Ignore;
    };
    let is_digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if !is_digits(start) || !is_digits(end) || (start.is_empty() && end.is_empty()) {
        return ByteRange::Ignore;
    }
    if total == 0 {
        return ByteRange::Unsatisfiable;
    }
    if start.is_empty() {
        return match safe_integer(end).filter(|suffix| *suffix > 0) {
            Some(suffix) => ByteRange::Valid {
                start: total.saturating_sub(suffix),
                end: total - 1,
            },
            None => ByteRange::Unsatisfiable,
        };
    }
    let Some(first) = safe_integer(start).filter(|first| *first < total) else {
        return ByteRange::Unsatisfiable;
    };
    if end.is_empty() {
        return ByteRange::Valid {
            start: first,
            end: total - 1,
        };
    }
    match safe_integer(end).filter(|last| *last >= first) {
        Some(last) => ByteRange::Valid {
            start: first,
            end: last.min(total - 1),
        },
        None => ByteRange::Unsatisfiable,
    }
}

/// A header value from text that is visible ASCII by construction.
fn ascii_value(text: &str) -> HeaderValue {
    HeaderValue::from_str(text).unwrap_or(HeaderValue::from_static(""))
}

/// Minimal valid 1x1 green (`#2ab57d`) PNG used as the default status page
/// favicon when a page has not uploaded one (matching Node's fallback to
/// `status-green.png`).
pub const DEFAULT_STATUS_GREEN_FAVICON_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0x50, 0xD2, 0x76, 0x03,
    0x00, 0x01, 0x20, 0x01, 0x5D, 0x8F, 0xAA, 0xF8, 0x4B, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

/// Computes a quoted 32-hex SHA-256 ETag matching Node's `Response.sendCachedFileResponse`
/// and `StatusPageAPI` badge/image caching.
pub fn compute_etag(bytes: &[u8]) -> String {
    let digest = hex::encode(Sha256::digest(bytes));
    format!("\"{}\"", &digest[..32])
}

/// Returns `true` when `If-None-Match` carries `*` or a tag matching `etag`
/// (stripping optional weak `W/` prefix as RFC 9110 weak comparison requires).
pub fn is_etag_matched(request_headers: &HeaderMap, etag: &str) -> bool {
    let Some(raw) = request_headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    fn normalize(tag: &str) -> &str {
        let t = tag.trim();
        t.strip_prefix("W/")
            .or_else(|| t.strip_prefix("w/"))
            .unwrap_or(t)
    }
    let target = normalize(etag);
    raw.split(',').any(|part| {
        let p = part.trim();
        p == "*" || normalize(p) == target
    })
}

/// Resolves a safe image `Content-Type` for branding assets (`logo`, `dark-theme-logo`,
/// `cover-image`, `favicon`), permitting SVG (`image/svg+xml`) alongside raster image
/// types (always sandboxed with `Content-Security-Policy` and `X-Content-Type-Options: nosniff`).
pub fn safe_image_content_type(raw: Option<&str>, fallback: &'static str) -> &'static str {
    let Some(stored) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback;
    };
    let safe = safe_file_type(stored);
    if SAFE_IMAGE_MIME_TYPES.contains(&safe) || safe == "image/svg+xml" {
        safe
    } else {
        fallback
    }
}

/// Serves a branding image (`favicon`, `logo`, `dark-theme-logo`, `cover-image`)
/// with dynamic safe `Content-Type`, SHA-256 `ETag`, conditional `304 Not Modified`,
/// `Cache-Control`, `X-Content-Type-Options: nosniff`, and sandbox CSP
/// (`Response.sendCachedFileResponse`).
pub fn cached_image_response(
    bytes: Vec<u8>,
    file_type: Option<&str>,
    fallback_content_type: &'static str,
    cache_control: &'static str,
    request_headers: &HeaderMap,
) -> Response {
    let ct = safe_image_content_type(file_type, fallback_content_type);
    let etag = compute_etag(&bytes);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    headers.insert(header::ETAG, ascii_value(&etag));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(FILE_CONTENT_SECURITY_POLICY),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    if is_etag_matched(request_headers, &etag) {
        return (StatusCode::NOT_MODIFIED, headers, Vec::new()).into_response();
    }
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
    (StatusCode::OK, headers, bytes).into_response()
}

/// `file` as an attachment route sends it: Node's no-cache headers; its
/// type made safe, nosniff, a sandboxing policy and no framing; shown in the
/// page when it is a raster image or a playable video, downloaded otherwise;
/// and the one range of it a `Range` header asks for.
pub fn attachment_response(file: &StoredFile, request_headers: &HeaderMap) -> Response {
    let file_type = safe_file_type(&file.file_type);
    let shows_inline =
        SAFE_IMAGE_MIME_TYPES.contains(&file_type) || SAFE_VIDEO_MIME_TYPES.contains(&file_type);
    let disposition = content_disposition(
        if shows_inline { "inline" } else { "attachment" },
        &file.name,
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(file_type));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(FILE_CONTENT_SECURITY_POLICY),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(header::CONTENT_DISPOSITION, ascii_value(&disposition));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    let total = file.bytes.len();
    let range = request_headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok());
    match parse_byte_range(range, total) {
        ByteRange::Unsatisfiable => {
            headers.insert(
                header::CONTENT_RANGE,
                ascii_value(&format!("bytes */{total}")),
            );
            (StatusCode::RANGE_NOT_SATISFIABLE, headers, Vec::new()).into_response()
        }
        ByteRange::Valid { start, end } => {
            let chunk = file.bytes[start..=end].to_vec();
            headers.insert(
                header::CONTENT_RANGE,
                ascii_value(&format!("bytes {start}-{end}/{total}")),
            );
            (StatusCode::PARTIAL_CONTENT, headers, chunk).into_response()
        }
        ByteRange::Ignore => (StatusCode::OK, headers, file.bytes.clone()).into_response(),
    }
}
