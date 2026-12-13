//! A stored file sent as Node's `Response.sendFileResponse` sends one, after
//! `Response.setNoCacheHeaders`: what every attachment route answers with.

use crate::state::StoredFile;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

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
