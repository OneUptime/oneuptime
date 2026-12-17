//! Enterprise governance modules: stealth branding settings & magic-byte image validation,
//! audit log recording & keyset-ordered export with settle lag & backoff, team compliance
//! cross-tenant isolation, session-length preview, help & support links, backup management,
//! custom notification channels, and admin instance health console (`#13755`).

use crate::caller::{thrown, with_callers, Caller, EeAuth, NOT_YOUR_PROJECTS_DATA};
use crate::license::{EnterpriseFeature, LicenseProvider};
use crate::session_length::parse_session_length_preview;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use bytes::Bytes;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::DistributedLock;
use ou_http_kit::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use thiserror::Error;
use uuid::Uuid;

pub use crate::backup_api::build_pg_backup_router;
pub use crate::pg_governance::*;

/// Maximum decoded byte size for branding logo / darkLogo (`512 KiB`).
pub const BRANDING_LOGO_MAX_BYTES: usize = 512 * 1024;

/// Maximum decoded byte size for branding favicon (`128 KiB`).
pub const BRANDING_FAVICON_MAX_BYTES: usize = 128 * 1024;

/// Audit log export settle lag (`60` seconds — never reads entries newer than 60s).
pub const AUDIT_LOG_EXPORT_SETTLE_SECS: i64 = 60;

/// Object-storage flush age threshold (`5` minutes).
pub const AUDIT_LOG_OBJECT_FLUSH_AGE_SECS: i64 = 300;

/// Admin alert threshold when an audit export has been failing continuously (`30` minutes).
pub const AUDIT_LOG_FAILING_ALERT_MINS: i64 = 30;

/// Admin alert horizon before oldest unsent entry reaches `retentionDate` (`24` hours).
pub const AUDIT_LOG_RETENTION_ALERT_HOURS: i64 = 24;

/// Strict sandbox CSP applied to every served branding image response.
pub const BRANDING_IMAGE_CSP: &str =
    "sandbox; script-src 'none'; object-src 'none'; frame-ancestors 'none'";

/// Governance error taxonomy.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum GovernanceError {
    /// Image data URL is malformed, oversized, unsupported, or fails SVG XSS checks.
    #[error("invalid branding image: {0}")]
    InvalidImage(String),
}

// ============================================================================
// Stealth Branding Image Magic-Byte Sniffer & SVG Sanitizer
// ============================================================================

/// Supported branding image formats detected strictly by magic bytes (declared MIME ignored!).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SniffedImageKind {
    /// PNG (`\x89PNG\r\n\x1a\n`).
    Png,
    /// JPEG (`\xFF\xD8\xFF`).
    Jpeg,
    /// GIF (`GIF87a` / `GIF89a`).
    Gif,
    /// WebP (`RIFF....WEBP`).
    Webp,
    /// SVG (text starting with `<` that has an `<svg` element, sanitized).
    Svg,
    /// ICO (`\x00\x00\x01\x00` and a non-zero image count, favicon only).
    Ico,
}

impl SniffedImageKind {
    /// Canonical MIME type emitted on responses and re-encoded data URLs.
    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Svg => "image/svg+xml",
            Self::Ico => "image/x-icon",
        }
    }

    /// Returns `true` iff this format is safe to embed in outbound emails (`png`, `jpeg`, `gif` only).
    pub fn is_email_safe(self) -> bool {
        matches!(self, Self::Png | Self::Jpeg | Self::Gif)
    }

    /// `Content-Disposition` value (`attachment` for SVG, `inline` for raster formats).
    pub fn content_disposition(self) -> &'static str {
        if self == Self::Svg {
            "attachment"
        } else {
            "inline"
        }
    }
}

/// Validated, re-encoded branding image ready for storage and serving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedBrandingImage {
    /// Sniffed image kind.
    pub kind: SniffedImageKind,
    /// Raw decoded image bytes.
    pub bytes: Vec<u8>,
    /// Canonical re-encoded `data:<sniffed-mime>;base64,...` URL.
    pub canonical_data_url: String,
}

/// Sniffs image format strictly from magic bytes, ignoring any caller-declared MIME type.
pub fn sniff_image_magic(bytes: &[u8]) -> Option<SniffedImageKind> {
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some(SniffedImageKind::Png);
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some(SniffedImageKind::Jpeg);
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some(SniffedImageKind::Gif);
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(SniffedImageKind::Webp);
    }
    // An icon directory that names at least one image.
    if bytes.len() >= 6 && &bytes[..4] == b"\x00\x00\x01\x00" && bytes[4..6] != [0, 0] {
        return Some(SniffedImageKind::Ico);
    }
    is_svg_text(bytes).then_some(SniffedImageKind::Svg)
}

/// Whether `bytes` are an SVG as Node's `readSvgText` reads one: UTF-8, any
/// byte that is not replaced, that once the byte-order marks and whitespace
/// JavaScript's `trimStart` drops are gone starts with `<` and has an `<svg` in
/// it (a comment, a doctype or an XML declaration may come first).
fn is_svg_text(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let trimmed =
        text.trim_start_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'));
    trimmed.starts_with('<') && trimmed.to_lowercase().contains("<svg")
}

/// Rejects dangerous SVG constructs: `<script>`, `on*=` event handlers, `<foreignObject>`,
/// `javascript:` URIs, embedded HTML (`<html`, `<iframe`, `<object`, `<embed`), entity
/// declarations (`<!ENTITY`) and stylesheets pulled in by `<?xml-stylesheet`.
///
/// Read as Node's `isUnsafeSvg` reads it: as written, and with its character
/// references (`&#97;`, `&#x61;`) read as the characters they stand for, so
/// `href="jav&#x61;script:..."` is the `javascript:` link it is; a link without
/// the tabs and line breaks a URL parser drops; and an element by its name
/// after any namespace prefix, so `<svg:script>` is a script.
///
/// Deliberately stricter than Node's `isUnsafeSvg`, which it otherwise follows:
/// - a NUL refuses the SVG: XML allows none, and an SVG in UTF-16 (its markup
///   NUL-separated) would hide a `<script>` from a check that reads UTF-8;
/// - so do `<html`, `<body` and `data:text/html`, embedded HTML Node lets by;
/// - an event handler counts after any ASCII whitespace (a form feed too) and
///   at the very start, where Node looks only after a space, tab, CR, LF or `/`.
pub fn is_safe_svg(bytes: &[u8]) -> bool {
    if bytes.contains(&0) {
        return false;
    }
    let text = String::from_utf8_lossy(bytes);
    [
        text.to_lowercase(),
        decode_character_references(&text).to_lowercase(),
    ]
    .iter()
    .all(|lower| !has_active_content(lower))
}

/// What an SVG may not hold anywhere in its lower-cased text, read as a link
/// is read.
const FORBIDDEN_SVG_PARTS: [&str; 4] = [
    "javascript:",
    "data:text/html",
    // Entity expansion and external entities (`isUnsafeSvg`).
    "<!entity",
    // A stylesheet (CSS or XSLT) from anywhere (`isUnsafeSvg`).
    "<?xml-stylesheet",
];

/// The elements an SVG may not hold, by their name after any namespace
/// prefix; a name that starts with one counts.
const FORBIDDEN_SVG_ELEMENTS: [&str; 7] = [
    "script",
    "foreignobject",
    "iframe",
    "object",
    "embed",
    "html",
    "body",
];

/// Whether `lower`, an SVG's text in lower case, holds anything that does
/// more than draw.
fn has_active_content(lower: &str) -> bool {
    // As a URL parser reads a link: it drops tabs and line breaks wherever
    // they are.
    let as_link: String = lower
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    FORBIDDEN_SVG_PARTS
        .iter()
        .any(|part| as_link.contains(part))
        || has_forbidden_element(lower)
        || has_event_handler(lower)
}

/// Whether `lower` has an element that is one of [`FORBIDDEN_SVG_ELEMENTS`],
/// whatever its namespace prefix: `<svg:script>`, with the prefix bound to
/// SVG's namespace, is as much a script element as `<script>`. Each
/// character is read once.
fn has_forbidden_element(lower: &str) -> bool {
    let mut rest = lower;
    while let Some(at) = rest.find('<') {
        let after = &rest[at + 1..];
        let end = after
            .find([' ', '\t', '\n', '\r', '/', '>', '<'])
            .unwrap_or(after.len());
        let name = &after[..end];
        let local_name = name.rsplit_once(':').map_or(name, |(_, local)| local);
        if FORBIDDEN_SVG_ELEMENTS
            .iter()
            .any(|element| local_name.starts_with(element))
        {
            return true;
        }
        rest = &after[end..];
    }
    false
}

/// Whether `lower` has an inline DOM event handler attribute (`on*=`).
fn has_event_handler(lower: &str) -> bool {
    let bytes_lc = lower.as_bytes();
    for i in 0..bytes_lc.len().saturating_sub(3) {
        if bytes_lc[i] == b'o'
            && bytes_lc[i + 1] == b'n'
            && (i == 0 || bytes_lc[i - 1].is_ascii_whitespace() || bytes_lc[i - 1] == b'/')
        {
            let mut j = i + 2;
            while j < bytes_lc.len() && bytes_lc[j].is_ascii_alphabetic() {
                j += 1;
            }
            if j > i + 2 {
                while j < bytes_lc.len() && bytes_lc[j].is_ascii_whitespace() {
                    j += 1;
                }
                if bytes_lc.get(j) == Some(&b'=') {
                    return true;
                }
            }
        }
    }
    false
}

/// One past the largest Unicode code point.
const CODE_POINT_LIMIT: u32 = 0x11_0000;

/// `text` with its character references, decimal (`&#97;`) and hexadecimal
/// (`&#x61;`), read as the characters they stand for, as an SVG's parser
/// reads them in a value. The `;` that ends one may be left out, as HTML
/// reads them; a reference to no Unicode scalar value (past U+10FFFF, or a
/// surrogate) is left as written.
fn decode_character_references(text: &str) -> String {
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("&#") {
        decoded.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let (radix, digits) = match after.strip_prefix(['x', 'X']) {
            Some(hex) => (16, hex),
            None => (10, after),
        };
        let length = digits
            .find(|c: char| !c.is_digit(radix))
            .unwrap_or(digits.len());
        let code_point = digits[..length]
            .chars()
            .filter_map(|c| c.to_digit(radix))
            .fold(0_u32, |value, digit| {
                (value * radix + digit).min(CODE_POINT_LIMIT)
            });
        match char::from_u32(code_point).filter(|_| length > 0) {
            Some(character) => {
                decoded.push(character);
                let tail = &digits[length..];
                rest = tail.strip_prefix(';').unwrap_or(tail);
            }
            None => {
                decoded.push_str("&#");
                rest = after;
            }
        }
    }
    decoded.push_str(rest);
    decoded
}

/// Decodes and validates a `data:` image URL for logo/darkLogo (`allow_ico = false`, `<= 512 KiB`)
/// or favicon (`allow_ico = true`, `<= 128 KiB`).
pub fn validate_branding_image_data_url(
    data_url: &str,
    allow_ico: bool,
) -> Result<ValidatedBrandingImage, GovernanceError> {
    let trimmed = data_url.trim();
    let Some(rest) = trimmed.strip_prefix("data:") else {
        return Err(GovernanceError::InvalidImage(
            "expected data: URL".to_string(),
        ));
    };
    let Some((meta, b64_payload)) = rest.split_once(',') else {
        return Err(GovernanceError::InvalidImage(
            "missing data URL comma separator".to_string(),
        ));
    };
    if !meta.to_ascii_lowercase().ends_with(";base64") {
        return Err(GovernanceError::InvalidImage(
            "data URL must be base64-encoded".to_string(),
        ));
    }
    let clean_b64: String = b64_payload.chars().filter(|c| !c.is_whitespace()).collect();
    let decoded = BASE64_STD
        .decode(clean_b64.as_bytes())
        .map_err(|e| GovernanceError::InvalidImage(format!("base64 decode error: {e}")))?;

    let max_bytes = if allow_ico {
        BRANDING_FAVICON_MAX_BYTES
    } else {
        BRANDING_LOGO_MAX_BYTES
    };
    if decoded.is_empty() || decoded.len() > max_bytes {
        return Err(GovernanceError::InvalidImage(format!(
            "image size {} out of bounds (1..={max_bytes})",
            decoded.len()
        )));
    }

    let kind = sniff_image_magic(&decoded).ok_or_else(|| {
        GovernanceError::InvalidImage("unrecognized image magic bytes".to_string())
    })?;
    if kind == SniffedImageKind::Ico && !allow_ico {
        return Err(GovernanceError::InvalidImage(
            "ICO format is only permitted for favicon".to_string(),
        ));
    }
    if kind == SniffedImageKind::Svg && !is_safe_svg(&decoded) {
        return Err(GovernanceError::InvalidImage(
            "SVG contains forbidden active content".to_string(),
        ));
    }

    let canonical_data_url = format!(
        "data:{};base64,{}",
        kind.mime_type(),
        BASE64_STD.encode(&decoded)
    );
    Ok(ValidatedBrandingImage {
        kind,
        bytes: decoded,
        canonical_data_url,
    })
}

/// Stored installation branding settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrandingSettings {
    /// Custom installation product name.
    pub product_name: Option<String>,
    /// Optional custom website URL (`GlobalConfig.brandingWebsiteUrl`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website_url: Option<String>,
    /// Stored validated light logo (`data:` URL).
    pub logo_data_url: Option<String>,
    /// Stored validated dark logo (`data:` URL).
    pub dark_logo_data_url: Option<String>,
    /// Stored validated favicon (`data:` URL).
    pub favicon_data_url: Option<String>,
    /// Timestamp when branding settings last changed (`GlobalConfig.brandingUpdatedAt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

// ============================================================================
// Audit Log Recording & Keyset-Ordered Exporter
// ============================================================================

/// Secret column names and JSON keys always redacted from recorded audit log payloads.
pub const AUDIT_SECRET_FIELD_NAMES: &[&str] = &[
    "password",
    "secret",
    "token",
    "apikey",
    "api_key",
    "privatekey",
    "private_key",
    "clientsecret",
    "client_secret",
    "accesstoken",
    "access_token",
    "refreshtoken",
    "refresh_token",
    "passphrase",
];

/// Recursively redacts secret keys from a JSON audit payload.
pub fn redact_audit_json(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                let lc = k.to_ascii_lowercase();
                if AUDIT_SECRET_FIELD_NAMES.iter().any(|&s| lc.contains(s)) {
                    out.insert(
                        k.clone(),
                        serde_json::Value::String("[REDACTED]".to_string()),
                    );
                } else {
                    out.insert(k.clone(), redact_audit_json(v));
                }
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(redact_audit_json).collect())
        }
        other => other.clone(),
    }
}

/// One recorded audit log entry stamped with per-row `retention_date` at write time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditLogEntry {
    /// Monotonic/sortable entry identifier (`_id`).
    pub id: String,
    /// Optional project scope (`None` = instance-level).
    pub project_id: Option<String>,
    /// CRUD action (`create` / `update` / `delete`).
    pub action: String,
    /// Model table name.
    pub table_name: String,
    /// Redacted payload snapshot.
    pub payload: serde_json::Value,
    /// Creation timestamp (used for `(created_at, id)` keyset cursor & 60s settle lag).
    pub created_at: DateTime<Utc>,
    /// Per-row retention expiry stamped at write time.
    pub retention_date: DateTime<Utc>,
}

/// Audit log export destination kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuditExportDestinationKind {
    /// Immediate streaming HTTP webhook.
    Webhook,
    /// Immediate streaming Syslog sink.
    Syslog,
    /// Batched S3 object storage.
    S3,
    /// Batched Google Cloud Storage.
    Gcs,
    /// Batched Azure Blob Storage.
    AzureBlobStorage,
}

impl AuditExportDestinationKind {
    /// Streams (`Webhook`, `Syslog`) flush immediately; object storage waits until batch full or 5m old.
    pub fn is_stream(self) -> bool {
        matches!(self, Self::Webhook | Self::Syslog)
    }
}

/// Keyset cursor `(created_at, id)` for crash-safe compare-and-set audit export progression.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditExportCursor {
    /// Creation timestamp of the last exported row.
    pub created_at: DateTime<Utc>,
    /// Entry ID of the last exported row.
    pub id: String,
}

/// Configured audit export sink state.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditLogExportConfig {
    /// Export config ID.
    pub id: String,
    /// Destination type.
    pub destination: AuditExportDestinationKind,
    /// Maximum entries per batch.
    pub batch_size: usize,
    /// Current keyset cursor (never moves backwards!).
    pub cursor: Option<AuditExportCursor>,
    /// Cursor generation counter preventing CAS overwrite of an admin-reset cursor.
    pub cursor_generation: u64,
    /// Consecutive failure count (drives exponential backoff `1m -> 60m`).
    pub consecutive_failures: u32,
    /// When the current continuous failure streak started.
    pub failing_since: Option<DateTime<Utc>>,
}

impl AuditLogExportConfig {
    /// Exponential retry backoff between `1` minute and `60` minutes.
    pub fn retry_backoff_minutes(&self) -> i64 {
        if self.consecutive_failures == 0 {
            return 0;
        }
        let exp = (self.consecutive_failures - 1).min(6);
        (1i64 << exp).min(60)
    }

    /// Compare-and-set cursor advancement: rejects stale generation or backwards movement.
    pub fn advance_cursor_cas(
        &mut self,
        expected_generation: u64,
        next_cursor: AuditExportCursor,
    ) -> bool {
        if self.cursor_generation != expected_generation {
            return false;
        }
        if let Some(ref current) = self.cursor {
            if next_cursor <= *current {
                return false;
            }
        }
        self.cursor = Some(next_cursor);
        true
    }

    /// Resets cursor (bumping `cursor_generation` so any in-flight export cannot overwrite it).
    pub fn reset_cursor(&mut self) {
        self.cursor = None;
        self.cursor_generation = self.cursor_generation.saturating_add(1);
    }

    /// Returns `true` if admins should be alerted for a >= 30m continuous failure streak.
    pub fn should_alert_failing(&self, now: DateTime<Utc>) -> bool {
        self.failing_since
            .is_some_and(|since| (now - since).num_minutes() >= AUDIT_LOG_FAILING_ALERT_MINS)
    }

    /// Returns `true` if `oldest_unsent` is within 24h of its `retention_date`.
    pub fn should_alert_retention_loss(oldest_unsent: &AuditLogEntry, now: DateTime<Utc>) -> bool {
        (oldest_unsent.retention_date - now).num_hours() <= AUDIT_LOG_RETENTION_ALERT_HOURS
    }
}

/// Deterministic batch identifier (`X-OneUptime-Batch-Id` / object filename stem) derived from first entry ID.
pub fn deterministic_audit_batch_id(export_id: &str, entries: &[AuditLogEntry]) -> Option<String> {
    let first = entries.first()?;
    let digest = Sha256::digest(format!("{export_id}:{}", first.id).as_bytes());
    Some(format!("audit-{}-{}", first.id, hex::encode(&digest[..8])))
}

/// Selects settled entries (`created_at <= now - 60s`) strictly after `cursor` in `(created_at, id)`
/// order, deciding whether a flush is due right now (immediately for streams; batch-full OR oldest >= 5m for object storage).
pub fn select_exportable_audit_batch(
    all_entries: &[AuditLogEntry],
    cfg: &AuditLogExportConfig,
    now: DateTime<Utc>,
) -> Vec<AuditLogEntry> {
    let settle_cutoff = now - ChronoDuration::seconds(AUDIT_LOG_EXPORT_SETTLE_SECS);
    let mut eligible: Vec<AuditLogEntry> = all_entries
        .iter()
        .filter(|e| e.created_at <= settle_cutoff)
        .filter(|e| {
            cfg.cursor
                .as_ref()
                .is_none_or(|c| (e.created_at, e.id.as_str()) > (c.created_at, c.id.as_str()))
        })
        .cloned()
        .collect();
    eligible.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    if eligible.is_empty() {
        return Vec::new();
    }
    let batch_cap = cfg.batch_size.max(1);
    if !cfg.destination.is_stream() {
        let oldest_age = (now - eligible[0].created_at).num_seconds();
        if eligible.len() < batch_cap && oldest_age < AUDIT_LOG_OBJECT_FLUSH_AGE_SECS {
            return Vec::new();
        }
    }
    eligible.truncate(batch_cap);
    eligible
}

/// Audit log recorder writing redacted, retention-stamped entries.
#[derive(Debug, Default)]
pub struct AuditLogRecorder {
    entries: RwLock<Vec<AuditLogEntry>>,
    project_retention_days: RwLock<HashMap<String, i64>>,
}

impl AuditLogRecorder {
    /// Invalidates cached per-project retention settings.
    pub fn invalidate_project_settings(&self, project_id: &str) {
        self.project_retention_days.write().remove(project_id);
    }

    /// Configures retention days for `project_id`.
    pub fn set_project_retention_days(&self, project_id: impl Into<String>, days: i64) {
        self.project_retention_days
            .write()
            .insert(project_id.into(), days.max(1));
    }

    /// Records a create/update/delete audit entry with redacted secrets and stamped `retentionDate`.
    pub fn record(
        &self,
        project_id: Option<String>,
        action: &str,
        table_name: &str,
        payload: &serde_json::Value,
        now: DateTime<Utc>,
    ) -> AuditLogEntry {
        let retention_days = project_id
            .as_deref()
            .and_then(|pid| self.project_retention_days.read().get(pid).copied())
            .unwrap_or(90);
        let entry = AuditLogEntry {
            id: Uuid::now_v7().to_string(),
            project_id,
            action: action.to_string(),
            table_name: table_name.to_string(),
            payload: redact_audit_json(payload),
            created_at: now,
            retention_date: now + ChronoDuration::days(retention_days),
        };
        self.entries.write().push(entry.clone());
        entry
    }

    /// Returns a snapshot of recorded entries.
    pub fn entries(&self) -> Vec<AuditLogEntry> {
        self.entries.read().clone()
    }
}

/// Acquires a per-export Valkey lock and runs one export tick with deterministic batch ID and CAS cursor.
pub async fn run_audit_export_tick<F>(
    lock: &dyn DistributedLock,
    cfg: &mut AuditLogExportConfig,
    entries: &[AuditLogEntry],
    now: DateTime<Utc>,
    mut deliver: F,
) -> Result<Option<String>, String>
where
    F: FnMut(&str, &[AuditLogEntry]) -> Result<(), String>,
{
    let lock_key = format!("audit-log-export:{}", cfg.id);
    let lease = lock
        .acquire(&lock_key, Duration::from_secs(60))
        .await
        .map_err(|e| e.to_string())?;
    let Some(lease) = lease else {
        return Ok(None);
    };

    let outcome = (|| {
        let batch = select_exportable_audit_batch(entries, cfg, now);
        // Both or neither: an empty batch has no id and no last entry.
        let (Some(batch_id), Some(last)) =
            (deterministic_audit_batch_id(&cfg.id, &batch), batch.last())
        else {
            return Ok(None);
        };
        let expected_gen = cfg.cursor_generation;

        // Retry transient delivery errors up to 3 attempts
        let mut last_err: Option<String> = None;
        for _attempt in 0..3 {
            match deliver(&batch_id, &batch) {
                Ok(()) => {
                    last_err = None;
                    break;
                }
                Err(err) => {
                    last_err = Some(err);
                }
            }
        }

        if let Some(err) = last_err {
            cfg.consecutive_failures = cfg.consecutive_failures.saturating_add(1);
            if cfg.failing_since.is_none() {
                cfg.failing_since = Some(now);
            }
            return Err(err);
        }

        cfg.consecutive_failures = 0;
        cfg.failing_since = None;
        let next_cursor = AuditExportCursor {
            created_at: last.created_at,
            id: last.id.clone(),
        };
        cfg.advance_cursor_cas(expected_gen, next_cursor);
        Ok(Some(batch_id))
    })();

    let _ = lock.release(&lease).await;
    outcome
}

// ============================================================================
// Governance Shared State & Per-Route Axum Routers
// ============================================================================

/// Stored team metadata for cross-tenant TeamCompliance checks.
#[derive(Debug, Clone)]
pub struct TeamComplianceRecord {
    /// Team UUID.
    pub team_id: Uuid,
    /// Owning project ID.
    pub project_id: String,
    /// Compliance rules summary.
    pub compliant: bool,
    /// Non-compliant member count.
    pub non_compliant_members: usize,
}

/// Help & Support custom links configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelpAndSupportSettings {
    /// Optional documentation link override.
    pub docs_url: Option<String>,
    /// Optional support portal link override.
    pub support_url: Option<String>,
    /// Optional contact email override.
    pub support_email: Option<String>,
}

/// Shared state backing all remaining Enterprise governance & AdminHealth routes.
pub struct GovernanceApiState {
    /// Whether SaaS billing mode is enabled (`IsBillingEnabled`).
    pub is_billing_enabled: bool,
    /// Cached Enterprise license provider.
    pub license: Arc<LicenseProvider>,
    /// Internal service secret verified on `POST /custom-channel/send`.
    pub internal_service_secret: String,
    /// Installation branding settings.
    pub branding: RwLock<BrandingSettings>,
    /// Audit log recorder.
    pub audit_recorder: Arc<AuditLogRecorder>,
    /// Team compliance records (`team_id -> record`).
    pub teams: RwLock<HashMap<Uuid, TeamComplianceRecord>>,
    /// Active sessions (`user_id -> session_age_minutes`) for session-length preview.
    pub active_sessions: RwLock<BTreeMap<String, u64>>,
    /// Help & support link settings.
    pub help_and_support: RwLock<HelpAndSupportSettings>,
    /// Backup runs history.
    pub backup_runs: RwLock<Vec<serde_json::Value>>,
    /// Dispatched custom notification payloads.
    pub custom_channel_sends: RwLock<Vec<serde_json::Value>>,
}

impl fmt::Debug for GovernanceApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GovernanceApiState")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .finish()
    }
}

/// Builds the Governance `/api` router (per-route auth/stealth-gate ONLY, never blanket
/// `.layer`): each route asks the caller layer `auth` backs for its caller, as its Node
/// route's middleware does.
pub fn build_governance_api_router(state: Arc<GovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        // Stealth Branding routes: entitlement gate runs FIRST before auth/parsing!
        .route(
            "/branding/settings",
            get(branding_get_settings).put(branding_put_settings),
        )
        .route("/branding/logo", get(branding_get_logo))
        .route("/branding/dark-logo", get(branding_get_dark_logo))
        .route("/branding/favicon", get(branding_get_favicon))
        // Audit log export management
        .route("/audit-log-export/test", post(audit_export_project_test))
        .route(
            "/audit-log-export/entries-lost-at",
            post(audit_export_project_lost_at),
        )
        .route(
            "/audit-log-export/instance/test",
            post(audit_export_instance_test),
        )
        .route(
            "/audit-log-export/instance/entries-lost-at",
            post(audit_export_instance_lost_at),
        )
        // TeamCompliance
        .route(
            "/team/compliance-status/{team_id}",
            get(team_compliance_status_handler),
        )
        // SessionLength
        .route(
            "/session-length/preview",
            post(session_length_preview_handler),
        )
        // HelpAndSupport
        .route(
            "/global-config/help-and-support/links",
            get(help_and_support_links_handler),
        )
        .route(
            "/global-config/help-and-support",
            get(help_and_support_get_handler).post(help_and_support_post_handler),
        )
        // Backup (MasterAdmin)
        .route("/backup/overview", get(backup_overview_handler))
        .route("/backup/test", post(backup_action_handler))
        .route("/backup/run-now", post(backup_run_now_handler))
        .route("/backup/restore-preview", post(backup_action_handler))
        .route("/backup/restore", post(backup_action_handler))
        .route("/backup/cancel", post(backup_action_handler))
        .route("/backup/delete", post(backup_action_handler))
        .route("/backup/find", post(backup_find_handler))
        // CustomNotificationChannels (internal service auth only)
        .route("/custom-channel/send", post(custom_channel_send_handler))
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the AdminHealth router mounted under `/admin-health` (MasterAdmin per route,
/// from the session the caller layer `auth` backs reads).
pub fn build_admin_health_router(state: Arc<GovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/overview", get(admin_health_overview))
        .route("/queues", get(admin_health_queues))
        .route("/redis", get(admin_health_redis))
        .route(
            "/queues/{queue_name}/failed-jobs",
            get(admin_health_failed_jobs),
        )
        .route("/clickhouse-cluster", get(admin_health_clickhouse_cluster))
        .route(
            "/clickhouse-telemetry-ingestion",
            get(admin_health_clickhouse_ingestion),
        )
        .route(
            "/clickhouse-telemetry-ingestion-by-project",
            get(admin_health_clickhouse_ingestion_by_project),
        )
        .route("/postgres-cluster", get(admin_health_postgres_cluster))
        .route("/postgres-activity", get(admin_health_postgres_activity))
        .route("/query/{engine}", post(admin_health_query_engine))
        .with_state(state);
    with_callers(router, auth)
}

async fn stealth_branding_allowed(state: &GovernanceApiState) -> bool {
    state
        .license
        .is_white_label_allowed(state.is_billing_enabled, Utc::now())
        .await
}

pub(crate) fn stealth_not_found() -> Response {
    (StatusCode::NOT_FOUND, "Not Found").into_response()
}

/// Standard HTTP 402 Payment Required refusal with Node's Enterprise license message
/// (`EnterpriseEdition.assertFeatureAvailable`, `#14478`).
pub(crate) fn license_required_response() -> Response {
    thrown(
        StatusCode::PAYMENT_REQUIRED,
        ou_app::licensing::LICENSE_REQUIRED_MESSAGE,
    )
}

async fn branding_get_settings(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    // Stealth 404 gate runs FIRST — before auth or anything else!
    if !stealth_branding_allowed(&state).await {
        return stealth_not_found();
    }
    if let Err(refusal) = caller.master_admin().await {
        return refusal;
    }
    let cfg = state.branding.read().clone();
    (StatusCode::OK, Json(cfg)).into_response()
}

async fn branding_put_settings(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    raw_body: axum::body::Bytes,
) -> Response {
    // Stealth 404 gate runs FIRST — before auth OR body parsing!
    if !stealth_branding_allowed(&state).await {
        return stealth_not_found();
    }
    if let Err(refusal) = caller.master_admin().await {
        return refusal;
    }
    let Ok(body) = serde_json::from_slice::<BrandingSettings>(&raw_body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "Invalid branding settings JSON"})),
        )
            .into_response();
    };
    let mut validated = BrandingSettings {
        product_name: body.product_name,
        website_url: body.website_url,
        logo_data_url: None,
        dark_logo_data_url: None,
        favicon_data_url: None,
        updated_at: body.updated_at,
    };
    if let Some(ref raw) = body.logo_data_url {
        match validate_branding_image_data_url(raw, false) {
            Ok(img) => validated.logo_data_url = Some(img.canonical_data_url),
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({"error": e.to_string()})),
                )
                    .into_response();
            }
        }
    }
    if let Some(ref raw) = body.dark_logo_data_url {
        match validate_branding_image_data_url(raw, false) {
            Ok(img) => validated.dark_logo_data_url = Some(img.canonical_data_url),
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({"error": e.to_string()})),
                )
                    .into_response();
            }
        }
    }
    if let Some(ref raw) = body.favicon_data_url {
        match validate_branding_image_data_url(raw, true) {
            Ok(img) => validated.favicon_data_url = Some(img.canonical_data_url),
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({"error": e.to_string()})),
                )
                    .into_response();
            }
        }
    }
    *state.branding.write() = validated.clone();
    (StatusCode::OK, Json(validated)).into_response()
}

async fn branding_get_logo(State(state): State<Arc<GovernanceApiState>>) -> Response {
    serve_branding_image(&state, |b| b.logo_data_url.clone(), false).await
}

async fn branding_get_dark_logo(State(state): State<Arc<GovernanceApiState>>) -> Response {
    serve_branding_image(&state, |b| b.dark_logo_data_url.clone(), false).await
}

async fn branding_get_favicon(State(state): State<Arc<GovernanceApiState>>) -> Response {
    serve_branding_image(&state, |b| b.favicon_data_url.clone(), true).await
}

async fn serve_branding_image<F>(
    state: &GovernanceApiState,
    selector: F,
    allow_ico: bool,
) -> Response
where
    F: FnOnce(&BrandingSettings) -> Option<String>,
{
    if !stealth_branding_allowed(state).await {
        return stealth_not_found();
    }
    let Some(data_url) = selector(&state.branding.read()) else {
        return stealth_not_found();
    };
    let Ok(img) = validate_branding_image_data_url(&data_url, allow_ico) else {
        return stealth_not_found();
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(img.kind.mime_type()),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(BRANDING_IMAGE_CSP),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static(img.kind.content_disposition()),
    );
    (StatusCode::OK, headers, img.bytes).into_response()
}

/// `POST /audit-log-export/test` (`AuditLogExportAPI`): a signed-in member of the
/// project the request names (`requireUserAuthentication`,
/// `assertAuthenticatedProjectMember`), while the license lets audit exports be set up.
async fn audit_export_project_test(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let session = match caller.signed_in().await {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    if let Err(refusal) = session.assert_authenticated_project_member() {
        return refusal;
    }
    if !state
        .license
        .can_configure_feature(EnterpriseFeature::AuditLogs, Utc::now())
        .await
    {
        return license_required_response();
    }
    (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response()
}

/// `POST /audit-log-export/entries-lost-at` (`AuditLogExportEntriesLostAt.readProjectExport`):
/// as the test route, a signed-in member of the project the request names, and only of
/// that project's entries. Node reads them for one export of the project, named by
/// `exportId`; this state keeps no exports, so the project's entries stand for its export.
async fn audit_export_project_lost_at(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let session = match caller.signed_in().await {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    let project_id = match session.assert_authenticated_project_member() {
        Ok(project_id) => project_id,
        Err(refusal) => return refusal,
    };
    if !state
        .license
        .is_feature_active(EnterpriseFeature::AuditLogs, Utc::now())
        .await
    {
        return license_required_response();
    }
    // Only the caller's project's entries: a project learns nothing of
    // another's audit log (Node reads the project's own export).
    let oldest = state
        .audit_recorder
        .entries()
        .into_iter()
        .filter(|e| {
            e.project_id
                .as_deref()
                .is_some_and(|project| project.eq_ignore_ascii_case(project_id))
        })
        .map(|e| e.retention_date)
        .min();
    (
        StatusCode::OK,
        Json(serde_json::json!({ "entriesLostAt": oldest })),
    )
        .into_response()
}

async fn audit_export_instance_test(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(refusal) = caller.master_admin_session().await {
        return refusal;
    }
    if !state
        .license
        .can_configure_feature(EnterpriseFeature::AuditLogs, Utc::now())
        .await
    {
        return license_required_response();
    }
    (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response()
}

async fn audit_export_instance_lost_at(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(refusal) = caller.master_admin_session().await {
        return refusal;
    }
    let oldest = state
        .audit_recorder
        .entries()
        .into_iter()
        .map(|e| e.retention_date)
        .min();
    (
        StatusCode::OK,
        Json(serde_json::json!({ "entriesLostAt": oldest })),
    )
        .into_response()
}

/// `GET /team/compliance-status/{teamId}` (`TeamComplianceAPI`): for a signed-in member
/// of the project the request names (`getUserMiddleware`,
/// `assertAuthenticatedProjectMember`), about a team of that project. Reading it is
/// runtime behaviour, not configuration: it answers whatever the license says.
async fn team_compliance_status_handler(
    State(state): State<Arc<GovernanceApiState>>,
    AxumPath(team_id_raw): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let session = match caller.session().await {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    let caller_project_id = match session.assert_authenticated_project_member() {
        Ok(project_id) => project_id,
        Err(refusal) => return refusal,
    };
    // `ObjectID.validateUUID`.
    let Some(team_id) = Uuid::try_parse(&team_id_raw)
        .ok()
        .filter(|_| team_id_raw.len() == 36)
    else {
        let refused = refused_value(&team_id_raw);
        return thrown(
            StatusCode::BAD_REQUEST,
            &format!("Invalid ID format: \"{refused}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")."),
        );
    };
    // A team of another project and a missing one are refused alike
    // (`CommonAPI.assertResourceBelongsToProject`): nobody learns which teams exist.
    let guard = state.teams.read();
    match guard.get(&team_id) {
        Some(rec) if rec.project_id.eq_ignore_ascii_case(caller_project_id) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "teamId": rec.team_id.to_string(),
                "compliant": rec.compliant,
                "nonCompliantMembers": rec.non_compliant_members
            })),
        )
            .into_response(),
        _ => thrown(StatusCode::UNPROCESSABLE_ENTITY, NOT_YOUR_PROJECTS_DATA),
    }
}

/// As much of a refused value as Node's messages repeat (`refusedValue`): its first 80
/// UTF-16 units and "…", never half a character; a shorter value whole.
pub(crate) fn refused_value(value: &str) -> String {
    const MAX_REFUSED_VALUE_LENGTH: usize = 80;
    if value.encode_utf16().count() <= MAX_REFUSED_VALUE_LENGTH {
        return value.to_string();
    }
    let mut used = 0;
    let kept: String = value
        .chars()
        .take_while(|c| {
            used += c.len_utf16();
            used <= MAX_REFUSED_VALUE_LENGTH
        })
        .collect();
    format!("{kept}…")
}

/// `POST /session-length/preview` (`SessionLengthAPI`): for a signed-in master admin,
/// how many people a session length would sign out, and whether the admin is one.
/// Accepts all five optional/nullable `GlobalConfig` columns (or an empty body) and
/// validates bounds with Node's `getSessionLengthSettingProblem` messages.
async fn session_length_preview_handler(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    raw_body: Bytes,
) -> Response {
    let caller_id = match caller.master_admin().await {
        Ok(user_id) => user_id,
        Err(refusal) => return refusal,
    };
    if !state
        .license
        .can_configure_feature(EnterpriseFeature::SessionLength, Utc::now())
        .await
    {
        return license_required_response();
    }
    let lengths = match parse_session_length_preview(&raw_body) {
        Ok(lengths) => lengths,
        Err(problem) => return thrown(StatusCode::BAD_REQUEST, problem),
    };
    let effective_limit = match (
        lengths.standard.length_in_minutes,
        lengths.standard.idle_timeout_in_minutes,
    ) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    };
    let sessions = state.active_sessions.read();
    let mut people_signed_out = 0usize;
    let mut includes_you = false;
    if let Some(limit_mins) = effective_limit {
        let limit_u64 = u64::try_from(limit_mins).unwrap_or(0);
        for (uid, &age_mins) in sessions.iter() {
            if age_mins >= limit_u64 {
                people_signed_out += 1;
                if uid.eq_ignore_ascii_case(&caller_id) {
                    includes_you = true;
                }
            }
        }
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "peopleSignedOut": people_signed_out,
            "includesYou": includes_you
        })),
    )
        .into_response()
}

/// `HelpAndSupportAPI`: the links route is a person's, never an API key's.
pub(crate) const HELP_LINKS_NEED_A_PERSON: &str =
    "Sign in to OneUptime as yourself to see where to get help.";

/// `GET /global-config/help-and-support/links`: for a signed-in person
/// (`getUserMiddleware`, `assertAuthenticatedUser`).
async fn help_and_support_links_handler(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let session = match caller.session().await {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    if let Err(refusal) = session.assert_authenticated_user(HELP_LINKS_NEED_A_PERSON) {
        return refusal;
    }
    if !state
        .license
        .is_feature_active(EnterpriseFeature::HelpAndSupport, Utc::now())
        .await
    {
        return (StatusCode::OK, Json(serde_json::json!({}))).into_response();
    }
    let cfg = state.help_and_support.read().clone();
    (StatusCode::OK, Json(cfg)).into_response()
}

/// `GET /global-config/help-and-support`: a master admin, or the master API key (read-only).
async fn help_and_support_get_handler(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(refusal) = caller.master_admin_or_master_api_key().await {
        return refusal;
    }
    let cfg = state.help_and_support.read().clone();
    (StatusCode::OK, Json(cfg)).into_response()
}

/// `POST /global-config/help-and-support`: a signed-in master admin, never the key.
async fn help_and_support_post_handler(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<HelpAndSupportSettings>,
) -> Response {
    if let Err(refusal) = caller.master_admin().await {
        return refusal;
    }
    if !state
        .license
        .can_configure_feature(EnterpriseFeature::HelpAndSupport, Utc::now())
        .await
    {
        return license_required_response();
    }
    *state.help_and_support.write() = body.clone();
    (StatusCode::OK, Json(body)).into_response()
}

async fn backup_overview_handler(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(refusal) = caller.master_admin_session().await {
        return refusal;
    }
    let runs = state.backup_runs.read().clone();
    (
        StatusCode::OK,
        Json(serde_json::json!({ "runs": runs, "count": runs.len() })),
    )
        .into_response()
}

async fn backup_run_now_handler(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(refusal) = caller.master_admin_session().await {
        return refusal;
    }
    if !state
        .license
        .can_configure_feature(EnterpriseFeature::Backups, Utc::now())
        .await
    {
        return license_required_response();
    }
    let run = serde_json::json!({
        "id": Uuid::new_v4().to_string(),
        "status": "queued",
        "startedAt": Utc::now(),
    });
    state.backup_runs.write().push(run.clone());
    (StatusCode::OK, Json(run)).into_response()
}

async fn backup_action_handler(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(refusal) = caller.master_admin_session().await {
        return refusal;
    }
    if !state
        .license
        .can_configure_feature(EnterpriseFeature::Backups, Utc::now())
        .await
    {
        return license_required_response();
    }
    (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response()
}

async fn backup_find_handler(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(refusal) = caller.master_admin_session().await {
        return refusal;
    }
    let runs = state.backup_runs.read().clone();
    (StatusCode::OK, Json(serde_json::json!({ "backups": runs }))).into_response()
}

async fn custom_channel_send_handler(
    State(state): State<Arc<GovernanceApiState>>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    // A shipped or empty secret (the only one that does not encode)
    // authenticates nobody.
    let Ok(expected) = encode_cluster_key_header_value(&state.internal_service_secret) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let presented = headers
        .get(CLUSTER_KEY_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    // As Node's ClusterKeyAuthorization: the keys' SHA-256 digests, always 32
    // bytes, compared in constant time, so the time taken says nothing of how
    // long the expected key is or where a guess first differs.
    let ok = bool::from(
        Sha256::digest(presented.as_bytes())
            .as_slice()
            .ct_eq(Sha256::digest(expected.as_bytes()).as_slice()),
    );
    if !ok {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    state.custom_channel_sends.write().push(body);
    (StatusCode::OK, Json(serde_json::json!({ "sent": true }))).into_response()
}

// ============================================================================
// AdminHealth Console Routes (/admin-health/*)
// ============================================================================

/// The AdminHealth dashboards (`HealthDashboards`): a master admin or the master API
/// key (`isAuthorizedMasterAdminOrMasterApiKeyMiddleware`), then the license.
async fn require_admin_health_access(
    state: &GovernanceApiState,
    caller: &Caller,
) -> Result<(), Response> {
    caller.master_admin_or_master_api_key().await?;
    require_instance_health(state).await
}

/// `EnterpriseEdition.assertFeatureAvailable(InstanceHealth)`.
async fn require_instance_health(state: &GovernanceApiState) -> Result<(), Response> {
    if !state
        .license
        .is_feature_active(EnterpriseFeature::InstanceHealth, Utc::now())
        .await
    {
        return Err(license_required_response());
    }
    Ok(())
}

async fn admin_health_overview(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(resp) = require_admin_health_access(&state, &caller).await {
        return resp;
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "status": "healthy" })),
    )
        .into_response()
}

async fn admin_health_queues(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(resp) = require_admin_health_access(&state, &caller).await {
        return resp;
    }
    (StatusCode::OK, Json(serde_json::json!({ "queues": [] }))).into_response()
}

async fn admin_health_redis(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(resp) = require_admin_health_access(&state, &caller).await {
        return resp;
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "connected": true })),
    )
        .into_response()
}

async fn admin_health_failed_jobs(
    State(state): State<Arc<GovernanceApiState>>,
    AxumPath(queue_name): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(resp) = require_admin_health_access(&state, &caller).await {
        return resp;
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "queue": queue_name, "failedJobs": [] })),
    )
        .into_response()
}

async fn admin_health_clickhouse_cluster(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(resp) = require_admin_health_access(&state, &caller).await {
        return resp;
    }
    (StatusCode::OK, Json(serde_json::json!({ "nodes": [] }))).into_response()
}

async fn admin_health_clickhouse_ingestion(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(resp) = require_admin_health_access(&state, &caller).await {
        return resp;
    }
    (StatusCode::OK, Json(serde_json::json!({ "series": [] }))).into_response()
}

async fn admin_health_clickhouse_ingestion_by_project(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(resp) = require_admin_health_access(&state, &caller).await {
        return resp;
    }
    (StatusCode::OK, Json(serde_json::json!({ "projects": [] }))).into_response()
}

async fn admin_health_postgres_cluster(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(resp) = require_admin_health_access(&state, &caller).await {
        return resp;
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "connections": 0 })),
    )
        .into_response()
}

/// `GET /postgres-activity` (`HealthDashboards.ts`): JWT-only master admin
/// (never a static master API key) because the live handler returns statement text.
async fn admin_health_postgres_activity(
    State(state): State<Arc<GovernanceApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    if let Err(refusal) = caller.master_admin().await {
        return refusal;
    }
    if let Err(resp) = require_instance_health(&state).await {
        return resp;
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "connected": false,
            "activeQueries": [],
            "blockedSessions": [],
            "statementsAvailable": false,
            "topStatements": [],
            "vacuumProgress": [],
        })),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct AdminHealthQueryBody {
    query: String,
}

/// Defense-in-depth lexical validator for read-only admin health console queries.
///
/// Strips SQL line/block comments and inspects identifier tokens outside quoted
/// string/identifier literals:
/// - Rejects empty queries, stacked statements (`;`), unterminated comments/literals,
///   and dollar-quoted procedural blocks (`$`).
/// - Requires the first token to be `SELECT`, `EXPLAIN`, or `SHOW`.
/// - Rejects `EXPLAIN ANALYZE` / `EXPLAIN (ANALYZE ...)` (which executes mutating plans).
/// - Rejects DML/DDL/session-mutation keywords (including writable CTEs) and dangerous
///   side-effecting PostgreSQL admin functions (`pg_terminate_backend`, `setval`, etc.).
pub fn validate_readonly_query(query: &str) -> Result<String, &'static str> {
    const FORBIDDEN_TOKENS: &[&str] = &[
        "INSERT",
        "UPDATE",
        "DELETE",
        "DROP",
        "ALTER",
        "TRUNCATE",
        "CREATE",
        "GRANT",
        "REVOKE",
        "COPY",
        "CALL",
        "MERGE",
        "VACUUM",
        "REINDEX",
        "CLUSTER",
        "LOCK",
        "SET",
        "RESET",
        "DISCARD",
        "PREPARE",
        "EXECUTE",
        "DEALLOCATE",
        "LISTEN",
        "NOTIFY",
        "LOAD",
        "DO",
        "PG_TERMINATE_BACKEND",
        "PG_CANCEL_BACKEND",
        "PG_RELOAD_CONF",
        "PG_ROTATE_LOGFILE",
        "SET_CONFIG",
        "SETVAL",
        "NEXTVAL",
        "LO_IMPORT",
        "LO_EXPORT",
        "LO_UNLINK",
        "PG_READ_FILE",
        "PG_READ_BINARY_FILE",
        "PG_LS_DIR",
        "PG_FILE_WRITE",
    ];

    let trimmed = query.trim();
    let bytes = trimmed.as_bytes();
    let mut tokens: Vec<String> = Vec::new();
    let mut i = 0usize;
    let mut saw_semicolon = false;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            i += 2;
            while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut depth: usize = 1;
            while i + 1 < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if depth > 0 {
                return Err("Unterminated SQL block comment");
            }
            continue;
        }
        if saw_semicolon {
            return Err("Multiple SQL statements are not permitted");
        }
        if b == b';' {
            saw_semicolon = true;
            i += 1;
            continue;
        }
        if matches!(b, b'E' | b'e') && bytes.get(i + 1) == Some(&b'\'') {
            return Err("PostgreSQL escape string literals are not permitted");
        }
        if matches!(b, b'U' | b'u')
            && bytes.get(i + 1) == Some(&b'&')
            && matches!(bytes.get(i + 2), Some(b'\'' | b'"'))
        {
            return Err("PostgreSQL Unicode escape literals are not permitted");
        }
        if b == b'\'' {
            i += 1;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    if bytes.get(i + 1) == Some(&b'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("Unterminated SQL literal");
            }
            continue;
        }
        if b == b'"' {
            i += 1;
            let mut ident = Vec::new();
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    if bytes.get(i + 1) == Some(&b'"') {
                        ident.push(b'"');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                ident.push(bytes[i]);
                i += 1;
            }
            if !closed {
                return Err("Unterminated SQL identifier");
            }
            let word = std::str::from_utf8(&ident)
                .unwrap_or("")
                .to_ascii_uppercase();
            tokens.push(word);
            continue;
        }
        if b == b'$' {
            return Err("Dollar-quoted SQL blocks are not permitted");
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = std::str::from_utf8(&bytes[start..i])
                .unwrap_or("")
                .to_ascii_uppercase();
            tokens.push(word);
            continue;
        }
        i += 1;
    }

    let first = tokens
        .first()
        .map(String::as_str)
        .ok_or("Only read-only SELECT/EXPLAIN/SHOW queries are permitted")?;
    if !matches!(first, "SELECT" | "EXPLAIN" | "SHOW") {
        return Err("Only read-only SELECT/EXPLAIN/SHOW queries are permitted");
    }
    if first == "EXPLAIN"
        && tokens
            .iter()
            .any(|t| matches!(t.as_str(), "ANALYZE" | "ANALYSE"))
    {
        return Err("EXPLAIN ANALYZE is not permitted in the read-only query console");
    }
    if tokens
        .iter()
        .any(|t| FORBIDDEN_TOKENS.contains(&t.as_str()))
    {
        return Err(
            "Mutating or privileged SQL operations are not permitted in the read-only query console",
        );
    }

    Ok(trimmed.trim_end_matches(';').trim().to_string())
}

/// `POST /query/{engine}` (`QueryConsole`): a signed-in master admin only, never the
/// master API key, so a leaked key runs no query.
async fn admin_health_query_engine(
    State(state): State<Arc<GovernanceApiState>>,
    AxumPath(engine): AxumPath<String>,
    Extension(caller): Extension<Caller>,
    Json(body): Json<AdminHealthQueryBody>,
) -> Response {
    if let Err(refusal) = caller.master_admin().await {
        return refusal;
    }
    if let Err(resp) = require_instance_health(&state).await {
        return resp;
    }
    if !matches!(engine.as_str(), "postgres" | "clickhouse") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if let Err(reason) = validate_readonly_query(&body.query) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": reason })),
        )
            .into_response();
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "engine": engine, "rows": [] })),
    )
        .into_response()
}
