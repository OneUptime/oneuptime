//! A stored file sent as Node's `Response.sendFileResponse` sends one, after
//! `Response.setNoCacheHeaders`: what every attachment route answers with.

use crate::state::StoredFile;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use ou_base_api::file_response::{
    attachment_file_response, is_safe_image_type, FILE_CONTENT_SECURITY_POLICY,
};
use sha2::{Digest, Sha256};

pub use ou_base_api::file_response::{
    content_disposition, parse_byte_range, safe_file_type, ByteRange,
};

/// A header value from text that is visible ASCII by construction.
fn ascii_value(text: &str) -> HeaderValue {
    HeaderValue::from_str(text).unwrap_or(HeaderValue::from_static(""))
}

/// The icon of a status page that has none of its own: a green square with round corners
/// (Node's `status-green.png`).
pub const DEFAULT_STATUS_GREEN_FAVICON_PNG: &[u8] =
    include_bytes!("file_response/status-green.png");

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
    if is_safe_image_type(safe) || safe == "image/svg+xml" {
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
    attachment_file_response(&file.name, &file.file_type, &file.bytes, request_headers)
}
