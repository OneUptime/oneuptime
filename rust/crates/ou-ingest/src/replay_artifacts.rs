//! The session replay recorder a web page loads: the BrowserRecorder bundle
//! the image builds into `public/dist`, read and served as Node's App reads
//! and serves it (`FeatureSet/BrowserRecorder/Manifest.ts`, the artifact
//! routes of `SessionReplayIngest.ts`, `PrecompressedFiles.sendFile`).
//!
//! The build's `manifest.json` names the version (`latest`) and each file's
//! SHA-384 integrity. It is read once, the first time it is asked for; an
//! image without it serves no recorder (404), and its config says replay is
//! off because the recorder was not built.

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// Where the image puts the BrowserRecorder's public files.
#[cfg(any(test, feature = "testkit"))]
pub const DEFAULT_RECORDER_PUBLIC_DIR: &str = "/usr/src/app/FeatureSet/BrowserRecorder/public";
/// The only recorder version a build publishes (`LATEST_RECORDER_VERSION`).
pub const LATEST_RECORDER_VERSION: &str = "latest";
/// The loader stub's cache: short, at the fixed URL customers paste (`LOADER_CACHE_CONTROL`).
pub const LOADER_CACHE_CONTROL: &str = "public, max-age=300";
/// The mutable `latest` recorder's cache (`RECORDER_CACHE_CONTROL`).
pub const RECORDER_CACHE_CONTROL: &str = "no-store";
/// The content-hashed recorder's cache (`IMMUTABLE_RECORDER_CACHE_CONTROL`).
pub const IMMUTABLE_RECORDER_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";
/// What every artifact is sent as (`ARTIFACT_CONTENT_TYPE`).
pub const ARTIFACT_CONTENT_TYPE: &str = "application/javascript; charset=utf-8";

/// The encodings a file may be stored beside itself in, best first, with
/// their suffixes (`PrecompressedFiles.ENCODINGS`).
const ENCODINGS: [(&str, &str); 2] = [("br", ".br"), ("gzip", ".gz")];

/// One file of a build, as its manifest describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct RecorderArtifact {
    /// Its size.
    pub bytes: f64,
    /// Its SRI hash (`sha384-...`).
    pub integrity: String,
}

/// A build's manifest, as `validateManifest` takes it.
#[derive(Debug, Clone, PartialEq)]
pub struct RecorderManifest {
    /// The published version: always `latest`.
    pub recorder_version: String,
    /// The rrweb version it was built with.
    pub rrweb_version: String,
    /// Its files by name; `recorder.js` and `loader.js` among them.
    pub files: BTreeMap<String, RecorderArtifact>,
}

/// The base64 digest of an SRI hash that is a SHA-384 one
/// (`/^sha384-([A-Za-z0-9+/]{64})$/`).
fn sha384_digest(integrity: &str) -> Option<&str> {
    let digest = integrity.strip_prefix("sha384-")?;
    (digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/'))
    .then_some(digest)
}

/// A manifest Node would serve from, or none (`validateManifest`): version
/// `latest`, an rrweb version, and files of a positive size and a SHA-384
/// integrity, the recorder and the loader among them.
pub fn validate_manifest(parsed: &Value) -> Option<RecorderManifest> {
    if parsed.get("recorderVersion")?.as_str()? != LATEST_RECORDER_VERSION {
        return None;
    }
    let rrweb_version = parsed
        .get("rrwebVersion")?
        .as_str()
        .filter(|v| !v.is_empty())?;
    let mut files = BTreeMap::new();
    for (name, entry) in parsed.get("files")?.as_object()? {
        let bytes = entry.get("bytes")?.as_f64().filter(|b| *b > 0.0)?;
        let integrity = entry.get("integrity")?.as_str()?;
        sha384_digest(integrity)?;
        files.insert(
            name.clone(),
            RecorderArtifact {
                bytes,
                integrity: integrity.to_string(),
            },
        );
    }
    if !files.contains_key("recorder.js") || !files.contains_key("loader.js") {
        return None;
    }
    Some(RecorderManifest {
        recorder_version: LATEST_RECORDER_VERSION.to_string(),
        rrweb_version: rrweb_version.to_string(),
        files,
    })
}

/// The hash in the immutable recorder's name, from its integrity
/// (`deriveRecorderContentHash`): the digest made URL-safe, first 16
/// characters.
pub fn derive_recorder_content_hash(integrity: &str) -> Option<String> {
    let digest = sha384_digest(integrity)?;
    Some(
        digest
            .chars()
            .map(|c| match c {
                '+' => '-',
                '/' => '_',
                other => other,
            })
            .take(16)
            .collect(),
    )
}

/// Whether `hash` could name an immutable recorder (`IMMUTABLE_RECORDER_HASH_PATTERN`).
pub fn is_immutable_recorder_hash(hash: &str) -> bool {
    (12..=64).contains(&hash.len())
        && hash
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The recorder build this server serves.
#[derive(Debug)]
pub struct RecorderArtifacts {
    dist: PathBuf,
    manifest: OnceLock<Option<RecorderManifest>>,
}

impl RecorderArtifacts {
    /// The build under `public_dir` (its `dist`), as the image lays it out
    /// ([`DEFAULT_RECORDER_PUBLIC_DIR`]).
    pub fn new(public_dir: impl AsRef<Path>) -> Self {
        Self {
            dist: public_dir.as_ref().join("dist"),
            manifest: OnceLock::new(),
        }
    }

    /// The build's manifest, read the first time it is asked for
    /// (`getRecorderManifest`): none where there is none, or it does not
    /// read or validate.
    pub fn manifest(&self) -> Option<&RecorderManifest> {
        self.manifest
            .get_or_init(|| {
                let text = std::fs::read_to_string(self.dist.join("manifest.json")).ok()?;
                validate_manifest(&serde_json::from_str(&text).ok()?)
            })
            .as_ref()
    }

    /// The published version (`getRecorderVersion`).
    pub fn recorder_version(&self) -> Option<&str> {
        self.manifest().map(|m| m.recorder_version.as_str())
    }

    /// The recorder's SRI hash (`getRecorderIntegrity`).
    pub fn recorder_integrity(&self) -> Option<&str> {
        self.manifest()
            .and_then(|m| m.files.get("recorder.js"))
            .map(|f| f.integrity.as_str())
    }

    /// The immutable recorder's hash (`getRecorderContentHash`).
    pub fn recorder_content_hash(&self) -> Option<String> {
        self.recorder_integrity()
            .and_then(derive_recorder_content_hash)
    }

    /// Where a file the manifest lists is (`getArtifactFilePath`).
    pub fn artifact_file_path(&self, file_name: &str) -> Option<PathBuf> {
        self.manifest()?.files.get(file_name)?;
        Some(self.dist.join(file_name))
    }

    /// The immutable recorder named by `hash`, when that is the current
    /// build's (`getImmutableRecorderPath`).
    pub fn immutable_recorder_path(&self, hash: &str) -> Option<PathBuf> {
        if !is_immutable_recorder_hash(hash) || self.recorder_content_hash()? != hash {
            return None;
        }
        self.artifact_file_path("recorder.js")
    }
}

/// The hash a request for `recorder.<hash>.js` names, as Express's
/// `recorder.:hash.js` route reads it: one or more characters, none a dot.
pub fn requested_recorder_hash(file_name: &str) -> Option<&str> {
    file_name
        .strip_prefix("recorder.")?
        .strip_suffix(".js")
        .filter(|hash| !hash.is_empty() && !hash.contains('.'))
}

/// A 404 that no cache keeps.
pub fn not_found_no_store() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(header::CACHE_CONTROL, RECORDER_CACHE_CONTROL)],
    )
        .into_response()
}

/// Sends an artifact as Node's `sendArtifact` does: as JavaScript under
/// `cache_control`, to any origin, never sniffed, and stored brotli or gzip
/// when the browser takes that and the build wrote it beside the file
/// (`PrecompressedFiles.sendFile`).
pub async fn send_artifact(
    request: &HeaderMap,
    path: &Path,
    cache_control: &'static str,
) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(ARTIFACT_CONTENT_TYPE),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );

    if let Some(original) = file_modified(path).await {
        let mut available = Vec::new();
        for (encoding, suffix) in ENCODINGS {
            let mut sibling = path.as_os_str().to_os_string();
            sibling.push(suffix);
            let sibling = PathBuf::from(sibling);
            if file_modified(&sibling)
                .await
                .is_some_and(|modified| modified >= original)
            {
                available.push((encoding, sibling));
            }
        }
        if !available.is_empty() {
            headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
            let accepted = accepted_encodings(
                request
                    .get(header::ACCEPT_ENCODING)
                    .and_then(|v| v.to_str().ok()),
            );
            let chosen = accepted
                .iter()
                .find_map(|wanted| available.iter().find(|(encoding, _)| encoding == wanted));
            if let Some((encoding, sibling)) = chosen {
                if let Ok(body) = tokio::fs::read(sibling).await {
                    let mut encoded = headers.clone();
                    encoded.insert(header::CONTENT_ENCODING, HeaderValue::from_static(encoding));
                    return send_file(request, encoded, sibling, body).await;
                }
                // Node sends the file as it is when its stored copy cannot be.
            }
        }
    }

    match tokio::fs::read(path).await {
        Ok(body) => send_file(request, headers, path, body).await,
        Err(err) => {
            tracing::error!("Error sending the session replay artifact: {err}");
            (StatusCode::INTERNAL_SERVER_ERROR, headers).into_response()
        }
    }
}

/// When the file at `path` was last changed, if it is a file.
async fn file_modified(path: &Path) -> Option<SystemTime> {
    let meta = tokio::fs::metadata(path).await.ok()?;
    meta.is_file()
        .then(|| meta.modified().unwrap_or(UNIX_EPOCH))
}

/// `body`, read from `path`, as Express's `res.sendFile` sends it: with its
/// ETag and Last-Modified, and as 304 to a request whose copy is current.
async fn send_file(
    request: &HeaderMap,
    mut headers: HeaderMap,
    path: &Path,
    body: Vec<u8>,
) -> Response {
    let modified = file_modified(path).await.unwrap_or(UNIX_EPOCH);
    let modified_ms = modified
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    let etag = format!("W/\"{:x}-{modified_ms:x}\"", body.len());
    let last_modified = DateTime::<Utc>::from(modified)
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string();
    // A quoted hexadecimal pair and an HTTP date: both header-safe.
    for (name, value) in [
        (header::ETAG, &etag),
        (header::LAST_MODIFIED, &last_modified),
    ] {
        headers.extend(HeaderValue::from_str(value).ok().map(|value| (name, value)));
    }
    if is_fresh(request, &etag, &last_modified) {
        headers.remove(header::CONTENT_TYPE);
        headers.remove(header::CONTENT_ENCODING);
        return (StatusCode::NOT_MODIFIED, headers).into_response();
    }
    (StatusCode::OK, headers, Body::from(body)).into_response()
}

/// Whether the request's copy is current, as the `fresh` package `send`
/// asks it: an `If-None-Match` naming this ETag (or `*`), and an
/// `If-Modified-Since` no older than the file, whichever it sent, and no
/// `Cache-Control: no-cache`. Public for the tests that hold it to `fresh`.
pub fn is_fresh(request: &HeaderMap, etag: &str, last_modified: &str) -> bool {
    let read = |name: header::HeaderName| {
        request
            .get(name)
            .and_then(|v| v.to_str().ok())
            .filter(|v| !v.is_empty())
    };
    let modified_since = read(header::IF_MODIFIED_SINCE);
    let none_match = read(header::IF_NONE_MATCH);
    if modified_since.is_none() && none_match.is_none() {
        return false;
    }
    if read(header::CACHE_CONTROL).is_some_and(|value| {
        value
            .split(',')
            .any(|directive| ou_config::js::trim(directive) == "no-cache")
    }) {
        return false;
    }
    if let Some(none_match) = none_match.filter(|v| *v != "*") {
        // `parseTokenList`: comma-separated, spaces around each dropped.
        let matches = none_match
            .split(',')
            .map(|tag| tag.trim_matches(' '))
            .any(|tag| tag == etag || format!("W/{tag}") == etag || format!("W/{etag}") == tag);
        if !matches {
            return false;
        }
    }
    if let Some(modified_since) = modified_since {
        // `Date.parse` takes the day's name on trust.
        let parse = |text: &str| {
            let dated = text.split_once(", ").map_or(text, |(_, rest)| rest);
            DateTime::parse_from_rfc2822(dated).ok()
        };
        match (parse(last_modified), parse(modified_since)) {
            (Some(modified), Some(since)) if modified <= since => {}
            _ => return false,
        }
    }
    true
}

/// The encodings `accept_encoding` takes, best first, among those a file may
/// be stored in (`PrecompressedFiles.acceptedEncodings`).
pub fn accepted_encodings(accept_encoding: Option<&str>) -> Vec<&'static str> {
    let mut weights: Vec<(String, f64)> = Vec::new();
    for part in accept_encoding.unwrap_or("").split(',') {
        let mut pieces = part.split(';');
        let name = ou_config::js::trim(pieces.next().unwrap_or("")).to_lowercase();
        if name.is_empty() {
            continue;
        }
        let mut weight = 1.0;
        for parameter in pieces {
            let mut sides = parameter.split('=');
            if ou_config::js::trim(sides.next().unwrap_or("")).to_lowercase() != "q" {
                continue;
            }
            let parsed = js_number(sides.next().unwrap_or(""));
            weight = if parsed.is_finite() {
                parsed.clamp(0.0, 1.0)
            } else {
                0.0
            };
        }
        let canonical = if name == "x-gzip" {
            "gzip".to_string()
        } else {
            name
        };
        match weights.iter_mut().find(|(known, _)| *known == canonical) {
            Some((_, known)) => *known = known.max(weight),
            None => weights.push((canonical, weight.max(0.0))),
        }
    }
    let weight_of = |encoding: &str| {
        weights
            .iter()
            .find(|(known, _)| known == encoding)
            .or_else(|| weights.iter().find(|(known, _)| known == "*"))
            .map_or(0.0, |(_, weight)| *weight)
    };
    let identity = weights
        .iter()
        .find(|(known, _)| known == "identity")
        .map(|(_, weight)| *weight);
    let mut candidates: Vec<(&'static str, f64)> = ENCODINGS
        .iter()
        .map(|(encoding, _)| (*encoding, weight_of(encoding)))
        .filter(|(_, q)| *q > 0.0 && identity.is_none_or(|identity| *q >= identity))
        .collect();
    candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
    candidates
        .into_iter()
        .map(|(encoding, _)| encoding)
        .collect()
}

/// What JavaScript's `Number()` reads `text` as: 0 for white space alone, a
/// hexadecimal, octal or binary integer after its prefix, else a decimal,
/// with `Infinity` as itself; NaN for anything else.
pub fn js_number(text: &str) -> f64 {
    let trimmed = ou_config::js::trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    let lower = trimmed.to_ascii_lowercase();
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = lower.strip_prefix(prefix) {
            if digits.is_empty() {
                return f64::NAN;
            }
            return digits
                .chars()
                .try_fold(0.0_f64, |value, c| {
                    c.to_digit(radix)
                        .map(|digit| value * f64::from(radix) + f64::from(digit))
                })
                .unwrap_or(f64::NAN);
        }
    }
    let unsigned = trimmed.trim_start_matches(['+', '-']);
    if unsigned == "Infinity" {
        let infinity = if trimmed.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
        // A sign is allowed once.
        return if trimmed.len() - unsigned.len() <= 1 {
            infinity
        } else {
            f64::NAN
        };
    }
    // Rust reads `inf` and `nan` as numbers; JavaScript only digits.
    if !unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        return f64::NAN;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}
