//! Frontend HTTP helpers: primary-host matching, `X-Request-Id` propagation,
//! immutable hashed static-asset cache keys & headers, per-IP edge rate limiting,
//! and precompressed asset serving (`.br` / `.gz` + level-5 gzip fallback)
//! (`#13756`, `#14410`).

use crate::feeds::format_rfc2822_utc;
use crate::tls::normalize_hostname;
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_http_kit::content_negotiation::{
    accepted_encodings_from_headers, etag_for_encoding, if_none_match_matches,
};
use parking_lot::Mutex;
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

/// Default per-IP edge rate limit (`60 req/s`).
pub const DEFAULT_EDGE_RATE_LIMIT_RPS: f64 = 60.0;
/// Default per-IP edge burst size (`120`).
pub const DEFAULT_EDGE_RATE_LIMIT_BURST: f64 = 120.0;

/// Minimum body length in bytes for on-the-fly gzip compression fallback (`1000 B`).
pub const GZIP_MIN_LENGTH_BYTES: usize = 1000;

/// `X-Request-Id` header name.
pub static HEADER_X_REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

// ============================================================================
// Virtual-Host Matching & Request-Id Propagation
// ============================================================================

/// Returns `true` if `host_header` matches the primary virtual host (`localhost`,
/// `ingress`, or normalized `configured_host`).
pub fn is_primary_host(host_header: Option<&str>, configured_host: &str) -> bool {
    let Some(raw) = host_header else {
        return true;
    };
    let normalized = normalize_hostname(raw);
    if normalized.is_empty() || normalized == "localhost" || normalized == "ingress" {
        return true;
    }
    let primary = normalize_hostname(configured_host);
    !primary.is_empty() && normalized == primary
}

/// Validates an inbound `X-Request-Id` against `^[0-9A-Fa-f]{8}[0-9A-Za-z._:-]{0,120}$`.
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

/// Generates a random 32-character lowercase hexadecimal request ID.
pub fn generate_request_id() -> String {
    let mut raw = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut raw);
    hex::encode(raw)
}

/// Accepts `inbound` if valid, else generates a fresh 32-char lowercase hex ID.
pub fn resolve_request_id(inbound: Option<&str>) -> String {
    match inbound.map(str::trim) {
        Some(v) if is_valid_request_id(v) => v.to_string(),
        _ => generate_request_id(),
    }
}

// ============================================================================
// Immutable Hashed Static Asset Key Matching & Security Headers
// ============================================================================

/// Returns the static asset cache key if `path` matches one of the 3 immutable hashed patterns:
/// 1. `^/(accounts|admin|dashboard|public-dashboard|status-page)/dist/.+-[A-Z0-9]{8,}\.(js|css|png|jpe?g|gif|svg|woff2?|eot|ttf|otf)$`
///    (and `/dist/...` on custom domains)
/// 2. `^/(accounts|admin|dashboard|public-dashboard|status-page)/assets/(js/tailwind-[0-9.]+\.js|fonts/.+\.woff2)$`
///    (and `/assets/...` on custom domains)
/// 3. `^/oneuptime-assets/fonts/(?:inter/inter-[a-z-]+|vazirmatn/vazirmatn-arabic)\.[0-9a-f]{10}\.woff2$` (keyed by URI alone across all hosts)
pub fn static_asset_cache_key(host: &str, path: &str) -> Option<String> {
    if is_vendored_font_path(path) {
        return Some(path.to_string());
    }
    if is_immutable_dist_chunk(path) || is_immutable_app_asset(path) {
        return Some(format!("{}:{path}", normalize_hostname(host)));
    }
    None
}

fn strip_spa_prefix(path: &str) -> Option<&str> {
    for prefix in [
        "/accounts/",
        "/admin/",
        "/dashboard/",
        "/public-dashboard/",
        "/status-page/",
    ] {
        if let Some(rest) = path.strip_prefix(prefix) {
            return Some(rest);
        }
    }
    None
}

fn is_immutable_dist_chunk(path: &str) -> bool {
    let dist_rest = if let Some(rest) = strip_spa_prefix(path) {
        rest.strip_prefix("dist/")
    } else {
        path.strip_prefix("/dist/")
    };
    let Some(file_part) = dist_rest else {
        return false;
    };
    let Some((stem, ext)) = file_part.rsplit_once('.') else {
        return false;
    };
    const EXTS: &[&str] = &[
        "js", "css", "png", "jpg", "jpeg", "gif", "svg", "woff", "woff2", "eot", "ttf", "otf",
    ];
    if !EXTS.contains(&ext) {
        return false;
    }
    let Some((prefix, hash)) = stem.rsplit_once('-') else {
        return false;
    };
    !prefix.is_empty()
        && hash.len() >= 8
        && hash
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

fn is_immutable_app_asset(path: &str) -> bool {
    let asset_rest = if let Some(rest) = strip_spa_prefix(path) {
        rest.strip_prefix("assets/")
    } else {
        path.strip_prefix("/assets/")
    };
    let Some(asset_rest) = asset_rest else {
        return false;
    };
    if let Some(tw) = asset_rest.strip_prefix("js/tailwind-") {
        if let Some(ver) = tw.strip_suffix(".js") {
            return !ver.is_empty() && ver.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        }
    }
    if let Some(font) = asset_rest.strip_prefix("fonts/") {
        return font.ends_with(".woff2") && font.len() > ".woff2".len();
    }
    false
}

fn is_vendored_font_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/oneuptime-assets/fonts/") else {
        return false;
    };
    let Some(without_ext) = rest.strip_suffix(".woff2") else {
        return false;
    };
    let Some((name, hash)) = without_ext.rsplit_once('.') else {
        return false;
    };
    if hash.len() != 10
        || !hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return false;
    }
    if let Some(variant) = name.strip_prefix("inter/inter-") {
        !variant.is_empty() && variant.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
    } else {
        name == "vazirmatn/vazirmatn-arabic"
    }
}

/// Applies immutable 1-year `Cache-Control` and security headers to 2xx static asset responses ONLY.
pub fn apply_static_asset_headers(
    status: StatusCode,
    headers: &mut HeaderMap,
    is_primary_host: bool,
) {
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if is_primary_host {
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        headers.insert(
            HeaderName::from_static("x-xss-protection"),
            HeaderValue::from_static("1; mode=block"),
        );
    }
    if status.is_success() {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
}

// ============================================================================
// Per-IP Edge Rate Limiter (60 r/s, burst 120, HTTP 429)
// ============================================================================

#[derive(Debug, Clone)]
struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
}

/// How many clients' buckets are kept at a time.
const MOST_BUCKETS: usize = 100_000;

/// Per-IP token-bucket edge rate limiter protecting public feeds and endpoints.
#[derive(Debug)]
pub struct EdgeRateLimiter {
    rps: f64,
    burst: f64,
    buckets: Mutex<HashMap<IpAddr, TokenBucket>>,
}

impl Default for EdgeRateLimiter {
    fn default() -> Self {
        Self::new(DEFAULT_EDGE_RATE_LIMIT_RPS, DEFAULT_EDGE_RATE_LIMIT_BURST)
    }
}

impl EdgeRateLimiter {
    /// Creates a rate limiter allowing `rps` sustained requests per second with `burst` capacity.
    pub fn new(rps: f64, burst: f64) -> Self {
        Self {
            rps: rps.max(0.1),
            burst: burst.max(1.0),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Returns `true` if `path` is subject to edge rate limiting.
    pub fn applies_to_path(path: &str) -> bool {
        path.starts_with("/status-page-api/") || path.starts_with("/public-dashboard-api/")
    }

    /// Attempts to consume 1 token for `client_ip` at instant `now`. Returns `false` if rate-limited (`429`).
    pub fn check(&self, client_ip: IpAddr, now: Instant) -> bool {
        let mut guard = self.buckets.lock();
        if guard.len() > MOST_BUCKETS {
            // A bucket that had the time to fill up is what a client without one begins with.
            let fills_in = (self.burst / self.rps).min(60.0);
            guard.retain(|_, bucket| {
                now.saturating_duration_since(bucket.last_refill)
                    .as_secs_f64()
                    < fills_in
            });
            // With so many clients at once all of them begin anew, or this would be done again
            // at each of the next requests.
            if guard.len() > MOST_BUCKETS / 2 {
                guard.clear();
            }
        }
        let bucket = guard.entry(client_ip).or_insert(TokenBucket {
            tokens: self.burst,
            last_refill: now,
        });
        let elapsed = now
            .saturating_duration_since(bucket.last_refill)
            .as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * self.rps).min(self.burst);
        bucket.last_refill = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// Standard HTTP `429 Too Many Requests` response.
    pub fn too_many_requests_response() -> Response {
        (
            StatusCode::TOO_MANY_REQUESTS,
            [
                (header::RETRY_AFTER, "1"),
                (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            ],
            r#"{"error":"Too many requests. Please slow down and try again."}"#,
        )
            .into_response()
    }
}

// ============================================================================
// Precompressed Asset Serving (`.br` / `.gz`) & On-The-Fly Gzip Fallback
// ============================================================================

/// Supported precompressed sibling encodings and RFC 9110 `Accept-Encoding`
/// q-weight negotiation (shared via `ou_http_kit::content_negotiation`).
pub use ou_http_kit::content_negotiation::{accepted_encodings, PrecompressedEncoding};

/// Extensions eligible for sibling `.br`/`.gz` precompressed serving (parity with `PrecompressedFiles.ts`).
pub const COMPRESSIBLE_EXTENSIONS: &[&str] = &[
    ".js",
    ".mjs",
    ".css",
    ".json",
    ".map",
    ".svg",
    ".wasm",
    ".html",
    ".txt",
    ".xml",
    ".webmanifest",
];

/// `path` decoded as JavaScript's `decodeURIComponent` decodes it: `None` where that throws - a
/// `%` without two hex digits after it, or bytes that are no UTF-8.
pub(crate) fn decode_uri_component(path: &str) -> Option<std::borrow::Cow<'_, str>> {
    let bytes = path.as_bytes();
    let well_formed = bytes
        .iter()
        .enumerate()
        .filter(|&(_, &b)| b == b'%')
        .all(|(at, _)| {
            bytes
                .get(at + 1..at + 3)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
        });
    well_formed
        .then(|| {
            percent_encoding::percent_decode_str(path)
                .decode_utf8()
                .ok()
        })
        .flatten()
}

/// Validates and resolves `request_path` under `root` for precompressed asset serving, as
/// PrecompressedFiles.getRequestedFile does: rejects an address `decodeURIComponent` cannot
/// decode, NUL bytes, trailing slashes, dotfiles, path traversal, and non-compressible extensions.
pub fn resolve_compressible_file(root: &Path, request_path: &str) -> Option<PathBuf> {
    let decoded = decode_uri_component(request_path)?;
    if decoded.contains('\0') || decoded.ends_with('/') || decoded.ends_with('\\') {
        return None;
    }
    let ext = Path::new(decoded.as_ref())
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))?;
    if !COMPRESSIBLE_EXTENSIONS.iter().any(|&c| c == ext) {
        return None;
    }
    let segments: Vec<&str> = decoded
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    if segments.is_empty() || segments.iter().any(|s| s.starts_with('.')) {
        return None;
    }
    let mut joined = root.to_path_buf();
    for seg in segments {
        joined.push(seg);
    }
    joined.starts_with(root).then_some(joined)
}

/// Infers MIME `Content-Type` from a file extension, as Express gives a file one (`res.type` and
/// `send`, with mime@1): a charset only for text/*, application/javascript and application/json.
pub fn content_type_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("wasm") => "application/wasm",
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("txt") => "text/plain; charset=utf-8",
        Some("xml") => "application/xml",
        Some("webmanifest") => "application/manifest+json",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        _ => "application/octet-stream",
    }
}

/// Resolved precompressed (or uncompressed) file ready to stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrecompressedAsset {
    /// Bytes to send in the HTTP body.
    pub body: Bytes,
    /// Original file's `Content-Type`.
    pub content_type: &'static str,
    /// Chosen `Content-Encoding` (`Some("br")`, `Some("gzip")`, or `None`).
    pub content_encoding: Option<&'static str>,
    /// Whether `Vary: Accept-Encoding` MUST be emitted: whenever `.br`/`.gz` siblings exist, or the
    /// body is one nginx's gzip would compress for a browser that takes gzip.
    pub vary_accept_encoding: bool,
}

fn is_compressible_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .is_some_and(|ext| COMPRESSIBLE_EXTENSIONS.iter().any(|&c| c == ext))
}

fn resolve_safe_static_path(root: &Path, request_path: &str) -> Option<PathBuf> {
    if request_path.contains('\0') {
        return None;
    }
    let segments: Vec<&str> = request_path
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    if segments.is_empty() || segments.iter().any(|s| s.starts_with('.')) {
        return None;
    }
    let mut joined = root.to_path_buf();
    for seg in segments {
        joined.push(seg);
    }
    joined.starts_with(root).then_some(joined)
}

fn load_compressible_asset(
    orig_path: &Path,
    orig_mtime: SystemTime,
    accepted: &[PrecompressedEncoding],
    content_type: &'static str,
) -> Option<PrecompressedAsset> {
    let mut available = Vec::new();
    for enc in [PrecompressedEncoding::Brotli, PrecompressedEncoding::Gzip] {
        let mut sibling = orig_path.as_os_str().to_os_string();
        sibling.push(enc.suffix());
        let sibling_path = PathBuf::from(sibling);
        if let Ok(meta) = std::fs::metadata(&sibling_path) {
            if meta.is_file() {
                let enc_mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                if enc_mtime >= orig_mtime {
                    available.push((enc, sibling_path));
                }
            }
        }
    }

    let chosen = accepted
        .iter()
        .find_map(|wanted| available.iter().find(|(encoding, _)| encoding == wanted));
    match chosen {
        Some((encoding, sibling)) => Some(PrecompressedAsset {
            body: Bytes::from(std::fs::read(sibling).ok()?),
            content_type,
            content_encoding: Some(encoding.as_str()),
            vary_accept_encoding: true,
        }),
        None => {
            let raw = std::fs::read(orig_path).ok()?;
            let gzip_eligible = raw.len() >= GZIP_MIN_LENGTH_BYTES;
            let gzipped = (gzip_eligible && accepted.contains(&PrecompressedEncoding::Gzip))
                .then(|| gzip_bytes_level5(&raw))
                .flatten();
            let vary_accept_encoding = gzip_eligible || !available.is_empty();
            Some(match gzipped {
                Some(gzipped) => PrecompressedAsset {
                    body: Bytes::from(gzipped),
                    content_type,
                    content_encoding: Some("gzip"),
                    vary_accept_encoding: true,
                },
                None => PrecompressedAsset {
                    body: Bytes::from(raw),
                    content_type,
                    content_encoding: None,
                    vary_accept_encoding,
                },
            })
        }
    }
}

/// Serves a file from `root` with sibling `.br` / `.gz` negotiation (`compressed_mtime >= orig_mtime`),
/// falling back to on-the-fly level-5 gzip for compressible bodies `>= 1000` bytes.
pub fn serve_precompressed_file(
    root: &Path,
    request_path: &str,
    accept_encoding: Option<&str>,
    cache_control: &str,
) -> Option<Response> {
    let orig_path = resolve_compressible_file(root, request_path)?;
    let orig_meta = std::fs::metadata(&orig_path).ok()?;
    if !orig_meta.is_file() {
        return None;
    }
    let orig_mtime = orig_meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let content_type = content_type_for_path(&orig_path);
    let accepted = accepted_encodings(accept_encoding);
    let asset = load_compressible_asset(&orig_path, orig_mtime, &accepted, content_type)?;

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(asset.content_type),
    );
    if let Ok(cc) = HeaderValue::from_str(cache_control) {
        headers.insert(header::CACHE_CONTROL, cc);
    }
    if asset.vary_accept_encoding {
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if let Some(enc) = asset.content_encoding {
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static(enc));
    }

    Some((StatusCode::OK, headers, Body::from(asset.body)).into_response())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteRangeParse {
    Ignore,
    Satisfiable(usize, usize),
    Unsatisfiable,
}

fn parse_single_byte_range(raw: &str, total: usize) -> ByteRangeParse {
    let Some((unit, spec)) = raw.trim().split_at_checked("bytes=".len()) else {
        return ByteRangeParse::Ignore;
    };
    let spec = spec.trim();
    if !unit.eq_ignore_ascii_case("bytes=") || spec.is_empty() || spec.contains(',') {
        return ByteRangeParse::Ignore;
    }
    let Some((start_str, end_str)) = spec.split_once('-') else {
        return ByteRangeParse::Ignore;
    };
    let start_str = start_str.trim();
    let end_str = end_str.trim();
    if start_str.is_empty() && end_str.is_empty() {
        return ByteRangeParse::Ignore;
    }
    if start_str.is_empty() {
        let Ok(suffix) = end_str.parse::<usize>() else {
            return ByteRangeParse::Ignore;
        };
        if suffix == 0 || total == 0 {
            return ByteRangeParse::Unsatisfiable;
        }
        return ByteRangeParse::Satisfiable(total.saturating_sub(suffix), total - 1);
    }
    let Ok(start) = start_str.parse::<usize>() else {
        return ByteRangeParse::Ignore;
    };
    if end_str.is_empty() {
        if start >= total {
            return ByteRangeParse::Unsatisfiable;
        }
        return ByteRangeParse::Satisfiable(start, total - 1);
    }
    let Ok(end) = end_str.parse::<usize>() else {
        return ByteRangeParse::Ignore;
    };
    if start > end || start >= total || total == 0 {
        return ByteRangeParse::Unsatisfiable;
    }
    ByteRangeParse::Satisfiable(start, end.min(total - 1))
}

fn static_etag(body: &[u8], encoding: Option<&str>) -> String {
    let digest = hex::encode(Sha256::digest(body));
    let short = &digest[..32];
    match encoding {
        Some("gzip") => etag_for_encoding(short, true),
        Some(enc) => format!("\"{short}-{enc}\""),
        None => etag_for_encoding(short, false),
    }
}

fn request_asks_no_cache(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::CACHE_CONTROL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|directive| directive.trim().eq_ignore_ascii_case("no-cache"))
}

fn is_conditional_not_modified(
    request_headers: &HeaderMap,
    etag: &str,
    last_modified: DateTime<Utc>,
) -> bool {
    if request_asks_no_cache(request_headers) {
        return false;
    }
    let has_if_none_match = request_headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .any(|v| !v.is_empty());
    if has_if_none_match {
        return if_none_match_matches(request_headers, etag);
    }
    let Some(ims_raw) = request_headers
        .get(header::IF_MODIFIED_SINCE)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    DateTime::parse_from_rfc2822(ims_raw.trim())
        .is_ok_and(|ims_dt| last_modified.timestamp() <= ims_dt.timestamp())
}

fn if_range_allows_partial(
    request_headers: &HeaderMap,
    etag: &str,
    last_modified: DateTime<Utc>,
) -> bool {
    let Some(raw) = request_headers
        .get(header::IF_RANGE)
        .and_then(|v| v.to_str().ok())
    else {
        return true;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('"') || trimmed.starts_with("W/") {
        return !trimmed.starts_with("W/") && trimmed == etag;
    }
    DateTime::parse_from_rfc2822(trimmed)
        .is_ok_and(|ir_dt| last_modified.timestamp() == ir_dt.timestamp())
}

/// Serves a static file from `root` with full HTTP static-file semantics:
/// - rejects NUL bytes, path traversal (`..`), and dotfiles (`.foo`),
/// - negotiates precompressed sibling `.br`/`.gz` files (`compressed_mtime >= orig_mtime`) and
///   level-5 on-the-fly gzip fallback for compressible extensions `>= 1000` bytes (disabled while
///   answering a byte `Range` request so byte offsets always match the uncompressed file),
/// - emits RFC 9110 strong encoding-distinct `ETag`, `Last-Modified` (IMF-fixdate `GMT`),
///   `Accept-Ranges: bytes`, `Cache-Control`, and `Vary: Accept-Encoding` when compressible,
/// - answers conditional `If-None-Match` and `If-Modified-Since` with `304 Not Modified`,
/// - honors single byte-range `Range: bytes=...` (and `If-Range`) with `206 Partial Content`
///   or `416 Range Not Satisfiable`.
pub fn serve_static_file_with_headers(
    root: &Path,
    request_path: &str,
    request_headers: &HeaderMap,
    cache_control: &str,
    content_type_override: Option<&'static str>,
) -> Option<Response> {
    let orig_path = resolve_safe_static_path(root, request_path)?;
    let orig_meta = std::fs::metadata(&orig_path).ok()?;
    if !orig_meta.is_file() {
        return None;
    }
    let orig_mtime = orig_meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let last_modified_dt: DateTime<Utc> = orig_mtime.into();
    let last_modified_str = format_rfc2822_utc(last_modified_dt);
    let content_type = content_type_override.unwrap_or_else(|| content_type_for_path(&orig_path));

    let range_header = request_headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok());
    let compressible = is_compressible_path(&orig_path);

    let asset = if range_header.is_none() && compressible {
        let accepted = accepted_encodings_from_headers(request_headers);
        load_compressible_asset(&orig_path, orig_mtime, &accepted, content_type)?
    } else {
        let raw = std::fs::read(&orig_path).ok()?;
        let vary_accept_encoding = compressible
            && (raw.len() >= GZIP_MIN_LENGTH_BYTES
                || [PrecompressedEncoding::Brotli, PrecompressedEncoding::Gzip]
                    .iter()
                    .any(|enc| {
                        let mut sibling = orig_path.as_os_str().to_os_string();
                        sibling.push(enc.suffix());
                        std::fs::metadata(PathBuf::from(sibling)).is_ok_and(|m| m.is_file())
                    }));
        PrecompressedAsset {
            body: Bytes::from(raw),
            content_type,
            content_encoding: None,
            vary_accept_encoding,
        }
    };

    let etag = static_etag(&asset.body, asset.content_encoding);
    let mut headers = HeaderMap::new();
    if let Ok(cc) = HeaderValue::from_str(cache_control) {
        headers.insert(header::CACHE_CONTROL, cc);
    }
    if let Ok(val) = HeaderValue::from_str(&etag) {
        headers.insert(header::ETAG, val);
    }
    if let Ok(val) = HeaderValue::from_str(&last_modified_str) {
        headers.insert(header::LAST_MODIFIED, val);
    }
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if asset.vary_accept_encoding {
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if let Some(enc) = asset.content_encoding {
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static(enc));
    }

    if is_conditional_not_modified(request_headers, &etag, last_modified_dt) {
        return Some((StatusCode::NOT_MODIFIED, headers).into_response());
    }

    if let Some(raw_range) = range_header {
        if if_range_allows_partial(request_headers, &etag, last_modified_dt) {
            let total = asset.body.len();
            match parse_single_byte_range(raw_range, total) {
                ByteRangeParse::Ignore => {}
                ByteRangeParse::Unsatisfiable => {
                    if let Ok(val) = HeaderValue::from_str(&format!("bytes */{total}")) {
                        headers.insert(header::CONTENT_RANGE, val);
                    }
                    return Some((StatusCode::RANGE_NOT_SATISFIABLE, headers).into_response());
                }
                ByteRangeParse::Satisfiable(start, end) => {
                    let slice = asset.body.slice(start..=end);
                    headers.insert(
                        header::CONTENT_TYPE,
                        HeaderValue::from_static(asset.content_type),
                    );
                    if let Ok(val) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total}"))
                    {
                        headers.insert(header::CONTENT_RANGE, val);
                    }
                    if let Ok(val) = HeaderValue::from_str(&slice.len().to_string()) {
                        headers.insert(header::CONTENT_LENGTH, val);
                    }
                    return Some(
                        (StatusCode::PARTIAL_CONTENT, headers, Body::from(slice)).into_response(),
                    );
                }
            }
        }
    }

    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(asset.content_type),
    );
    if let Ok(val) = HeaderValue::from_str(&asset.body.len().to_string()) {
        headers.insert(header::CONTENT_LENGTH, val);
    }
    Some((StatusCode::OK, headers, Body::from(asset.body)).into_response())
}

/// Compresses `data` with gzip at compression level 5.
pub fn gzip_bytes_level5(data: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::new(5));
    encoder.write_all(data).ok()?;
    encoder.finish().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rate_limiter_keeps_so_many_clients_at_most() {
        let limiter = EdgeRateLimiter::default();
        let now = Instant::now();
        let kept = (0..250_000_u32).map(|n| {
            limiter.check(IpAddr::from(n.to_be_bytes()), now);
            limiter.buckets.lock().len()
        });
        assert_eq!(kept.max(), Some(MOST_BUCKETS + 1));
    }

    #[test]
    fn primary_host_and_request_id_rules() {
        assert!(is_primary_host(None, "app.example.com"));
        assert!(is_primary_host(Some("localhost:3000"), "app.example.com"));
        assert!(is_primary_host(Some("ingress"), "app.example.com"));
        assert!(is_primary_host(
            Some("APP.EXAMPLE.COM:443"),
            "app.example.com"
        ));
        assert!(!is_primary_host(
            Some("status.customer.com"),
            "app.example.com"
        ));

        assert_eq!(resolve_request_id(Some("deadbeef-123")), "deadbeef-123");
        let generated = resolve_request_id(Some("invalid!!"));
        assert_eq!(generated.len(), 32);
        assert!(is_valid_request_id(&generated));
        assert!(!is_valid_request_id("abc"));
        assert!(!is_valid_request_id(&"a".repeat(129)));
        assert!(EdgeRateLimiter::applies_to_path("/status-page-api/foo"));
        assert!(EdgeRateLimiter::applies_to_path(
            "/public-dashboard-api/bar"
        ));
        assert!(!EdgeRateLimiter::applies_to_path("/api/other"));

        let root = Path::new("/tmp/fake-static");
        assert!(resolve_compressible_file(root, "/.hidden.js").is_none());
        assert!(resolve_compressible_file(root, "/sub/.dot/app.js").is_none());
        assert!(resolve_safe_static_path(root, "/bad\0file.js").is_none());
        assert!(resolve_safe_static_path(root, "/.secret").is_none());
    }
}
