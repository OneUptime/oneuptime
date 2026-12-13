//! The frontends' built files, as Node serves them: its `PrecompressedFiles`
//! (the `.br` or `.gz` beside a file, when the browser takes it) in front of
//! `express.static` (the file as it is), with `ETag`, `Last-Modified` and
//! the answers to conditional requests that `send` gives.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE, ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH,
    LAST_MODIFIED, VARY,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Utc};
use percent_encoding::percent_decode_str;

/// A content-hashed build file, kept for a year (Node's `IMMUTABLE_CACHE_CONTROL`).
pub const IMMUTABLE_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";

/// Any other frontend file, checked each time (Node's `REVALIDATED_CACHE_CONTROL`).
pub const REVALIDATED_CACHE_CONTROL: &str = "public, max-age=0, must-revalidate";

/// What Express's `res.sendFile` says of a file by default.
pub const SEND_FILE_CACHE_CONTROL: &str = "public, max-age=0";

/// The files a build writes `.br` and `.gz` copies of (Node's
/// `PrecompressedFiles.COMPRESSIBLE_EXTENSIONS`).
pub const COMPRESSIBLE_EXTENSIONS: &[&str] = &[
    "js",
    "mjs",
    "css",
    "json",
    "map",
    "svg",
    "wasm",
    "html",
    "txt",
    "xml",
    "webmanifest",
];

const IMMUTABLE_CHUNK_EXTENSIONS: &[&str] = &[
    "js", "css", "png", "jpg", "jpeg", "gif", "svg", "woff", "woff2", "eot", "ttf", "otf",
];

/// How long a frontend file may be kept (Node's `setFrontendStaticFileHeaders`):
/// a year for a build chunk named by its hash (`/dist/<name>-<HASH>.<ext>`) or
/// a versioned asset (`/assets/js/tailwind-<version>.js`,
/// `/assets/fonts/<name>.woff2`), no time at all for the rest.
pub fn frontend_cache_control(relative: &str) -> &'static str {
    let path = format!("/{}", relative.trim_start_matches('/'));
    if is_hashed_chunk(&path) || is_versioned_asset(&path) {
        IMMUTABLE_CACHE_CONTROL
    } else {
        REVALIDATED_CACHE_CONTROL
    }
}

/// `/[\\/]dist[\\/].+-[A-Z0-9]{8,}\.(js|css|png|jpe?g|gif|svg|woff2?|eot|ttf|otf)$/`
fn is_hashed_chunk(path: &str) -> bool {
    let Some((_, after_dist)) = path.split_once("/dist/") else {
        return false;
    };
    let Some((stem, extension)) = after_dist.rsplit_once('.') else {
        return false;
    };
    let Some((name, hash)) = stem.rsplit_once('-') else {
        return false;
    };
    IMMUTABLE_CHUNK_EXTENSIONS.contains(&extension)
        && !name.is_empty()
        && hash.len() >= 8
        && hash
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// `/[\\/]assets[\\/](js[\\/]tailwind-[0-9.]+\.js|fonts[\\/].+\.woff2)$/`
fn is_versioned_asset(path: &str) -> bool {
    let Some((_, after_assets)) = path.rsplit_once("/assets/") else {
        return false;
    };
    let tailwind = after_assets
        .strip_prefix("js/tailwind-")
        .and_then(|rest| rest.strip_suffix(".js"))
        .is_some_and(|version| {
            !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        });
    let font = after_assets
        .strip_prefix("fonts/")
        .and_then(|rest| rest.strip_suffix(".woff2"))
        .is_some_and(|name| !name.is_empty());
    tailwind || font
}

/// The `Content-Type` Express sends a file with, by its extension.
pub fn content_type(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "js" | "mjs" => "application/javascript; charset=UTF-8",
        "css" => "text/css; charset=UTF-8",
        "json" | "map" => "application/json; charset=UTF-8",
        "webmanifest" => "application/manifest+json",
        "html" | "htm" => "text/html; charset=UTF-8",
        "txt" => "text/plain; charset=UTF-8",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "eot" => "application/vnd.ms-fontobject",
        "wasm" => "application/wasm",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// The encodings a request's `Accept-Encoding` takes, of `br` and `gzip`,
/// best first (Node's `PrecompressedFiles.acceptedEncodings`).
pub fn accepted_encodings(accept_encoding: Option<&str>) -> Vec<&'static str> {
    let mut weights: Vec<(String, f64)> = Vec::new();
    for part in accept_encoding.unwrap_or_default().split(',') {
        let mut pieces = part.split(';');
        let name = pieces
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        let mut weight = 1.0_f64;
        for parameter in pieces {
            let (key, value) = parameter.split_once('=').unwrap_or((parameter, ""));
            if key.trim().eq_ignore_ascii_case("q") {
                weight = value
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|w| w.is_finite())
                    .map_or(0.0, |w| w.clamp(0.0, 1.0));
            }
        }
        let name = if name == "x-gzip" {
            "gzip".to_string()
        } else {
            name
        };
        match weights.iter_mut().find(|(known, _)| *known == name) {
            Some((_, known_weight)) => *known_weight = known_weight.max(weight),
            None => weights.push((name, weight)),
        }
    }
    let weight_of = |name: &str| {
        weights
            .iter()
            .find(|(known, _)| known == name)
            .or_else(|| weights.iter().find(|(known, _)| known == "*"))
            .map_or(0.0, |(_, weight)| *weight)
    };
    let identity = weights
        .iter()
        .find(|(known, _)| known == "identity")
        .map(|(_, weight)| *weight);
    let mut candidates: Vec<(&'static str, f64)> = ["br", "gzip"]
        .into_iter()
        .map(|encoding| (encoding, weight_of(encoding)))
        .filter(|(_, q)| *q > 0.0 && identity.is_none_or(|identity| *q >= identity))
        .collect();
    candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
    candidates
        .into_iter()
        .map(|(encoding, _)| encoding)
        .collect()
}

/// The file under `root` a request path names (`relative`, as the route
/// leaves it): percent-decoded, never a folder, a dotfile, or outside `root`.
pub fn requested_file(root: &Path, relative: &str) -> Option<PathBuf> {
    let decoded = percent_decode_str(relative).decode_utf8().ok()?;
    if decoded.contains('\0') || decoded.ends_with('/') || decoded.ends_with('\\') {
        return None;
    }
    let segments: Vec<&str> = decoded
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.is_empty() || segments.iter().any(|segment| segment.starts_with('.')) {
        return None;
    }
    Some(
        segments
            .iter()
            .fold(root.to_path_buf(), |path, segment| path.join(segment)),
    )
}

/// A file found on disk.
struct Found {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

async fn find(path: PathBuf) -> Option<Found> {
    let metadata = tokio::fs::metadata(&path).await.ok()?;
    if !metadata.is_file() {
        return None;
    }
    Some(Found {
        path,
        size: metadata.len(),
        modified: metadata.modified().unwrap_or(UNIX_EPOCH),
    })
}

/// Serves the file `relative` names under `root`, or `None` when there is
/// none, for the next route to answer. `cache_control` says how long it may
/// be kept, by its path under `root`.
pub async fn serve(
    root: &Path,
    relative: &str,
    request: &HeaderMap,
    cache_control: fn(&str) -> &'static str,
) -> Option<Response> {
    let path = requested_file(root, relative)?;
    let file = find(path.clone()).await?;
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut compressed = Vec::new();
    if COMPRESSIBLE_EXTENSIONS.contains(&extension.as_str()) {
        for (encoding, suffix) in [("br", "br"), ("gzip", "gz")] {
            let mut name = path.clone().into_os_string();
            name.push(format!(".{suffix}"));
            if let Some(copy) = find(PathBuf::from(name)).await {
                if copy.modified >= file.modified {
                    compressed.push((encoding, copy));
                }
            }
        }
    }
    let accept_encoding = request
        .get(axum::http::header::ACCEPT_ENCODING)
        .and_then(|value| value.to_str().ok());
    let varies = !compressed.is_empty();
    let chosen = accepted_encodings(accept_encoding)
        .into_iter()
        .find_map(|wanted| {
            compressed
                .iter()
                .position(|(encoding, _)| *encoding == wanted)
        })
        .map(|index| compressed.swap_remove(index));
    let (encoding, sent) = match chosen {
        Some((encoding, copy)) => (Some(encoding), copy),
        None => (None, file),
    };
    let relative_path = path
        .strip_prefix(root)
        .unwrap_or(&path)
        .to_string_lossy()
        .replace('\\', "/");
    let mut response = if is_fresh(request, &sent) {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        response
    } else {
        Response::new(Body::from(tokio::fs::read(&sent.path).await.ok()?))
    };
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type(&path)));
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static(cache_control(&relative_path)),
    );
    if let Some(encoding) = encoding {
        headers.insert(CONTENT_ENCODING, HeaderValue::from_static(encoding));
    }
    if varies {
        headers.insert(VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    // Both are header-safe text (a quoted hex digest, an HTTP date).
    let etag = HeaderValue::from_str(&etag_of(&sent)).ok();
    headers.extend(etag.map(|etag| (ETAG, etag)));
    let modified = HeaderValue::from_str(&http_date(sent.modified)).ok();
    headers.extend(modified.map(|modified| (LAST_MODIFIED, modified)));
    Some(response)
}

/// `send`'s weak `ETag`: the size and the modification time, in hexadecimal.
fn etag_of(file: &Found) -> String {
    let millis = file
        .modified
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    format!("W/\"{:x}-{:x}\"", file.size, millis)
}

/// An HTTP date (`Tue, 15 Nov 1994 08:12:31 GMT`).
pub fn http_date(time: SystemTime) -> String {
    DateTime::<Utc>::from(time)
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string()
}

/// Whether the browser's copy is current (`fresh`, as `send` asks it): its
/// `If-None-Match` names this `ETag`, or, without one, its
/// `If-Modified-Since` is no older than the file.
fn is_fresh(request: &HeaderMap, file: &Found) -> bool {
    let header = |name| {
        request
            .get(name)
            .and_then(|value: &HeaderValue| value.to_str().ok())
    };
    if header(CACHE_CONTROL).is_some_and(|value| value.contains("no-cache")) {
        return false;
    }
    if let Some(none_match) = header(IF_NONE_MATCH) {
        let etag = etag_of(file);
        let bare = etag.trim_start_matches("W/");
        return none_match
            .split(',')
            .map(str::trim)
            .any(|tag| tag == "*" || tag.trim_start_matches("W/") == bare);
    }
    let Some(since) =
        header(IF_MODIFIED_SINCE).and_then(|value| DateTime::parse_from_rfc2822(value).ok())
    else {
        return false;
    };
    let modified = file
        .modified
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    u64::try_from(since.timestamp()).is_ok_and(|since| modified <= since)
}
