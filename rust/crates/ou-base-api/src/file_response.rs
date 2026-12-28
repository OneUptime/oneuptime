//! Stored file HTTP responses matching Node's `Response.sendFileResponse`:
//! safe `Content-Type`, sandbox `Content-Security-Policy`, `X-Content-Type-Options: nosniff`,
//! `X-Frame-Options: DENY`, RFC 6266 `Content-Disposition` with `filename` and `filename*`,
//! and single-range HTTP `Range` / `206 Partial Content` / `416 Range Not Satisfiable`.

use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

/// Raster images, which carry no script: sent back as their type and shown
/// inline when the route allows it (Node's `SAFE_IMAGE_MIME_TYPES`).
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

/// Browser-playable videos, shown inline as raster images are (Node's
/// `SAFE_VIDEO_MIME_TYPES`).
const SAFE_VIDEO_MIME_TYPES: &[&str] = &[
    "video/mp4",
    "video/webm",
    "video/quicktime",
    "video/ogg",
    "video/x-m4v",
];

/// Other known types (Node's `MimeType` enum): sent back as they are,
/// but always downloaded as `attachment`.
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

/// Fallback type for any stored MIME type outside the allow-list: opaque bytes, never a page.
const FALLBACK_MIME_TYPE: &str = "application/octet-stream";

/// Content-Security-Policy applied to every served file so that, opened on its own,
/// it gets an opaque origin, cannot execute script, and cannot be framed.
pub const FILE_CONTENT_SECURITY_POLICY: &str =
    "sandbox; script-src 'none'; object-src 'none'; frame-ancestors 'none'";

/// Node cuts a file's name at 100 UTF-16 code units.
const MAX_FILE_NAME_UNITS: usize = 100;

/// Reduces a stored MIME type to a known safe value (`Response.getSafeFileType`),
/// falling back to `application/octet-stream` for unknown or active document types.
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

/// Returns `true` when `file_type` is one of the safe raster image MIME types.
pub fn is_safe_image_type(file_type: &str) -> bool {
    SAFE_IMAGE_MIME_TYPES.contains(&file_type)
}

/// Formats `disposition; filename="..."; filename*=UTF-8''...` matching Node's
/// `Response.getContentDisposition`: trims and truncates to 100 UTF-16 code units
/// (defaulting to `"download"`), writes an ASCII fallback with `_` per UTF-16 unit
/// of disallowed characters, and percent-encodes the UTF-8 filename.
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

/// Result of parsing a single-range HTTP `Range` header (`parseByteRangeHeader`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    /// Inclusive byte range `start..=end`.
    Valid {
        /// First byte index.
        start: usize,
        /// Last byte index (inclusive).
        end: usize,
    },
    /// Syntactically valid `bytes=` range that cannot be satisfied for the file length (`416`).
    Unsatisfiable,
    /// Missing, multi-range, or unrecognized `Range` header: serve the full file (`200`).
    Ignore,
}

/// Parses a non-negative integer within JavaScript's `Number.MAX_SAFE_INTEGER`.
fn safe_integer(digits: &str) -> Option<usize> {
    const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
    digits
        .parse::<u64>()
        .ok()
        .filter(|value| *value <= MAX_SAFE_INTEGER)
        .and_then(|value| usize::try_from(value).ok())
}

/// Parses one `bytes=start-end` range for a file `total` bytes long.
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

/// Converts ASCII header text into a `HeaderValue`.
fn ascii_value(text: &str) -> HeaderValue {
    HeaderValue::from_str(text).unwrap_or(HeaderValue::from_static(""))
}

/// Cache and disposition options for [`send_file_response`].
#[derive(Debug, Clone, Copy)]
pub struct FileResponseOptions {
    /// When `true`, forces `Content-Disposition: attachment` even for raster images and videos.
    pub force_attachment: bool,
    /// `Cache-Control` header value.
    pub cache_control: &'static str,
    /// When `true`, also emits `Pragma: no-cache` and `Expires: 0` (matching Node's `setNoCacheHeaders`).
    pub legacy_no_cache: bool,
}

/// Builds a full HTTP file response with safe `Content-Type`, sandbox headers,
/// `Content-Disposition`, `Accept-Ranges: bytes`, and HTTP `Range` handling.
pub fn send_file_response(
    name: &str,
    stored_file_type: &str,
    bytes: &[u8],
    options: FileResponseOptions,
    request_headers: &HeaderMap,
) -> Response {
    let file_type = safe_file_type(stored_file_type);
    let shows_inline = !options.force_attachment
        && (SAFE_IMAGE_MIME_TYPES.contains(&file_type)
            || SAFE_VIDEO_MIME_TYPES.contains(&file_type));
    let disposition = content_disposition(if shows_inline { "inline" } else { "attachment" }, name);

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(options.cache_control),
    );
    if options.legacy_no_cache {
        headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
        headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
    }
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

    let total = bytes.len();
    let range = request_headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok());
    match parse_byte_range(range, total) {
        ByteRange::Unsatisfiable => {
            headers.insert(
                header::CONTENT_RANGE,
                ascii_value(&format!("bytes */{total}")),
            );
            (StatusCode::RANGE_NOT_SATISFIABLE, headers, Vec::<u8>::new()).into_response()
        }
        ByteRange::Valid { start, end } => {
            let chunk = bytes[start..=end].to_vec();
            headers.insert(
                header::CONTENT_RANGE,
                ascii_value(&format!("bytes {start}-{end}/{total}")),
            );
            headers.insert(
                header::CONTENT_LENGTH,
                ascii_value(&chunk.len().to_string()),
            );
            (StatusCode::PARTIAL_CONTENT, headers, chunk).into_response()
        }
        ByteRange::Ignore => {
            headers.insert(header::CONTENT_LENGTH, ascii_value(&total.to_string()));
            (StatusCode::OK, headers, bytes.to_vec()).into_response()
        }
    }
}

/// Builds an attachment response matching Node's `setNoCacheHeaders` + `sendFileResponse`:
/// raster images and browser-playable videos are served `inline` (with sandbox CSP and
/// byte-range support), and all other types (including SVG, PDF, text, and unknown types)
/// are served as `attachment` downloads with their sanitized filename.
pub fn attachment_file_response(
    name: &str,
    stored_file_type: &str,
    bytes: &[u8],
    request_headers: &HeaderMap,
) -> Response {
    send_file_response(
        name,
        stored_file_type,
        bytes,
        FileResponseOptions {
            force_attachment: false,
            cache_control: "no-store, no-cache, must-revalidate",
            legacy_no_cache: true,
        },
        request_headers,
    )
}
