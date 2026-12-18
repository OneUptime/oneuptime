//! Phase 3.4 (#13718): Session Replay Ingest, Exact Envelope Parser (wire v1 /
//! schema v1), Config/Validate/Recorder Endpoints, and `ou-blob` Large Chunk
//! Offload with Transparent Legacy ClickHouse/Inline Base64 Fallback.
//!
//! The routes answer as Node's `SessionReplayIngest` does: a chunk's key is
//! checked before its body is read, the applications' policies are
//! Node's `RumApplication` rows (`replay_policy`), and the recorder is the
//! BrowserRecorder build the image carries (`replay_artifacts`).

use crate::auth::{
    authenticate_telemetry_token, ingestion_disabled_ok_response, read_oneuptime_token,
    stamp_key_use, thrown_refusal, KeyType, TelemetryIngestSurface, TelemetryKeyPolicy,
    TelemetryKeyStore,
};
use crate::product_analytics::product_analytics_events;
use crate::replay_artifacts::{
    not_found_no_store, requested_recorder_hash, send_artifact, RecorderArtifacts,
    DEFAULT_RECORDER_PUBLIC_DIR, IMMUTABLE_RECORDER_CACHE_CONTROL, LOADER_CACHE_CONTROL,
    RECORDER_CACHE_CONTROL,
};
use crate::replay_liveness::{ApplicationLiveness, InMemoryApplicationLiveness};
use crate::replay_policy::{
    frustration_signals_config, is_origin_allowed, is_sampled, normalize_frustration_settings,
    FrustrationSignalsConfig, InMemorySessionReplayPolicySource, SessionReplayGate,
    SessionReplayGatePolicy, SessionReplayPageRules, SessionReplayPolicyRefusal,
};
use crate::replay_valkey::{
    consume_target, daily_project_byte_key, decode_uri_component, is_session_erased,
    is_usable_user_ref, monthly_application_byte_key, read_byte_counter, ChargeError,
    InMemoryReplayValkey, ReplayCounter, ReplayValkey,
};
use crate::rum_metrics::{
    Application, Counted, IngestRumMetricStore, RumMetrics, SIGNAL_ID_ATTRIBUTE,
    SIGNAL_NAME_ATTRIBUTE, SIGNAL_SESSIONS,
};
use crate::session_replay_scrub::{
    scrub_replay_events, scrub_replay_tags, ReplayFormFieldNames, ReplayScrubRules,
};
use crate::wire::{capture_request_id, gunzip_bounded, header_str, write_ch_rows, WireCodecError};
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveDate, NaiveTime, Utc};
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use ou_blob::{BlobError, BlobStore};
use ou_config::{ConfigWarning, EnvSource};
use ou_db_ch::IngestBuffer;
use ou_runtime::app_metrics::telemetry_ingest::{self, IngestRoute};
use ou_runtime::ingest_metrics::{ingest_metrics_middleware, route_ending, IngestRoutes};
use ou_telemetry::auth::{
    extract_ingestion_token, is_mobile_key_pinned_to_app, parse_session_replay_recorder_kind,
    resolve_telemetry_client_origin, OriginAllowList, DISABLED_INGESTION_KEY_MESSAGE,
    EXPIRED_INGESTION_KEY_MESSAGE, HEADER_SESSION_REPLAY_APP_ID,
    HEADER_SESSION_REPLAY_MOBILE_APP_ID, HEADER_SESSION_REPLAY_RECORDER_KIND,
    MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE,
};
use ou_telemetry::pipelines::{
    replay_scrub_rules, CompiledScrubRule, LogScrubRuleService, ScrubRuleStore,
    ScrubRulesUnreadableError,
};
use ou_telemetry::ttl_cache::SystemClock;
use ou_tz::later;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;
use unicode_normalization::UnicodeNormalization;
use url::Url;
use uuid::Uuid;

/// Supported session replay wire protocol version.
pub const SESSION_REPLAY_WIRE_VERSION: u32 = 1;
/// Maximum envelope JSON line size in bytes (8 KiB).
pub const MAX_ENVELOPE_JSON_BYTES: usize = 8 * 1024;
/// Maximum wire size of a session replay chunk request (2 MiB).
pub const MAX_SESSION_REPLAY_CHUNK_BYTES: usize = 2 * 1024 * 1024;
/// Maximum concatenated frames per HTTP request.
pub const MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST: usize = 8;
/// Maximum decompressed payload bytes per frame (8 MiB).
pub const MAX_SESSION_REPLAY_DECOMPRESSED_BYTES: usize = 8 * 1024 * 1024;
/// Maximum stored chunks per session.
pub const MAX_SESSION_REPLAY_CHUNKS_PER_SESSION: u32 = 480;
/// Maximum plausible chunk index accepted by the envelope parser.
pub const MAX_PLAUSIBLE_CHUNK_INDEX: u32 = 1_000_000;
/// Maximum chunk start/end offset from session start (3 days + 4 hours = 273,600,000 ms).
pub const MAX_SESSION_REPLAY_CHUNK_OFFSET_MS: u64 = 273_600_000;
/// Default byte threshold above which chunk payloads offload to `ou-blob` (64 KiB).
pub const BLOB_OFFLOAD_THRESHOLD_BYTES: usize = 64 * 1024;
/// Maximum chunks accepted per project per UTC minute (`SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE`).
pub const MAX_SESSION_REPLAY_CHUNKS_PER_PROJECT_PER_MINUTE: i64 = 20_000;
/// Key prefix for the per-project per-minute chunk rate counter (`CHUNK_RATE_KEY_PREFIX`).
pub const CHUNK_RATE_KEY_PREFIX: &str = "replay:rate:chunks:";
/// TTL for per-minute chunk rate counters (seconds).
const CHUNK_RATE_TTL_SECONDS: u64 = 120;
/// TTL for per-day project byte counters (seconds).
const DAILY_BYTE_BUDGET_TTL_SECONDS: u64 = 2 * 24 * 60 * 60;
/// TTL for per-month application byte counters (seconds).
const MONTHLY_BYTE_BUDGET_TTL_SECONDS: u64 = 40 * 24 * 60 * 60;
/// Maximum length of a user reference (`SESSION_REPLAY_MAX_USER_REF_LENGTH`).
const MAX_USER_REF_LEN: usize = 512;
/// Maximum routes carried on provisional session headers.
const PROVISIONAL_HEADER_MAX_ROUTES: usize = 100;
/// Maximum trace IDs carried on provisional session headers.
const PROVISIONAL_HEADER_MAX_TRACE_IDS: usize = 100;
/// The signals a session has counted: project and session follow
/// (`SESSION_REPLAY_SIGNAL_SET_KEY_PREFIX`).
const COUNTED_SIGNALS_KEY_PREFIX: &str = "replay:signals:";
/// How long they are kept after the session's last chunk that named one
/// (`SESSION_REPLAY_SIGNAL_SET_TTL_SECONDS`).
const COUNTED_SIGNALS_TTL_SECONDS: u64 = 24 * 60 * 60;
/// Maximum custom signal names carried on a session.
const MAX_CUSTOM_SIGNAL_NAMES: usize = 32;
/// Maximum remembered sessions in the in-process header carry & form field caches.
const MAX_IN_PROCESS_SESSIONS: usize = 2_000;
/// Maximum remembered sensitive form field node IDs per session.
const MAX_FORM_FIELDS_PER_SESSION: usize = 10_000;
/// Maximum clock-lateness window before clamping a client-reported session start (4h + 3d).
const MAX_SESSION_START_AGE_MS: i64 = 4 * 60 * 60 * 1000 + 3 * 24 * 60 * 60 * 1000;
/// Maximum future clock skew allowed on client-reported session start (5 min).
const MAX_SESSION_START_FUTURE_MS: i64 = 5 * 60 * 1000;
/// Default retention days when `store_frame` is invoked without a policy.
const FALLBACK_RETENTION_DAYS: i64 = 7;

/// Vary header attached to `GET /session-replay/v1/config`.
pub const SESSION_REPLAY_CONFIG_VARY: &str = "Origin, x-oneuptime-token, x-oneuptime-service-token, x-oneuptime-ingestion-key, x-oneuptime-app-identifier, x-oneuptime-user-ref, x-oneuptime-replay-recorder-kind, x-oneuptime-mobile-app-identifier";

/// Structured parse error codes emitted by `SessionReplayEnvelopeParser`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionReplayEnvelopeError {
    /// Body was empty.
    EmptyBody,
    /// Frame had no `\n` separator.
    MissingEnvelope,
    /// Envelope JSON line exceeded 8 KiB.
    EnvelopeTooLarge,
    /// Envelope JSON syntax or required field invalid.
    MalformedEnvelope,
    /// Unsupported wire version `v`.
    UnsupportedWireVersion,
    /// Frame declared more `payloadBytes` than remaining request body.
    TruncatedPayload,
    /// More than 8 frames in a single request.
    TooManyFrames,
    /// Single frame payload (wire or decompressed) exceeded cap (HTTP 422).
    SnapshotTooLarge,
    /// Envelope `appIdentifier` disagreed with `x-oneuptime-app-identifier`.
    AppIdentifierMismatch,
    /// `chunkIndex` missing, negative, or past ceiling.
    ChunkIndexMalformed,
    /// `chunkStartOffsetMs` or `chunkEndOffsetMs` past 273,600,000 ms.
    ChunkOffsetOutOfBounds,
}

impl SessionReplayEnvelopeError {
    /// Kebab-case wire error code.
    pub fn as_code(self) -> &'static str {
        match self {
            Self::EmptyBody => "empty-body",
            Self::MissingEnvelope => "missing-envelope",
            Self::EnvelopeTooLarge => "envelope-too-large",
            Self::MalformedEnvelope => "malformed-envelope",
            Self::UnsupportedWireVersion => "unsupported-wire-version",
            Self::TruncatedPayload => "truncated-payload",
            Self::TooManyFrames => "too-many-frames",
            Self::SnapshotTooLarge => "snapshot-too-large",
            Self::AppIdentifierMismatch => "app-identifier-mismatch",
            Self::ChunkIndexMalformed => "chunk-index-malformed",
            Self::ChunkOffsetOutOfBounds => "chunk-offset-out-of-bounds",
        }
    }

    /// HTTP status code for this parse error (`422` for per-chunk fidelity caps, `400` otherwise).
    pub fn status_code(self) -> StatusCode {
        match self {
            Self::SnapshotTooLarge | Self::ChunkOffsetOutOfBounds => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            _ => StatusCode::BAD_REQUEST,
        }
    }
}

/// Per-chunk signal counts carried in `envelope.signals`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionReplaySignalCounts {
    /// Client/console errors observed in this chunk.
    pub error_count: i32,
    /// Rage clicks observed in this chunk.
    pub rage_click_count: i32,
    /// Dead clicks observed in this chunk.
    pub dead_click_count: i32,
    /// Error clicks observed in this chunk.
    pub error_click_count: i32,
    /// Refresh rage events observed in this chunk.
    pub refresh_rage_count: i32,
    /// Route transitions observed in this chunk.
    pub route_count: i32,
    /// Click events observed in this chunk.
    pub click_count: i32,
    /// Custom events observed in this chunk.
    pub custom_event_count: i32,
    /// Total application-defined custom signal hits in this chunk.
    pub custom_signal_count: i32,
    /// Frustration custom signal hits in this chunk.
    pub custom_signal_frustration_count: i32,
    /// Distinct custom signal names fired in this chunk.
    pub custom_signal_names: Vec<String>,
}

/// Optional session-level metadata carried on chunk 0, final chunks, and after identify/setTags.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionReplayChunkMeta {
    /// Where the session began (URL).
    pub entry_url: String,
    /// Browser name (e.g. `"Chrome"`).
    pub browser_name: String,
    /// Browser version.
    pub browser_version: String,
    /// Operating system name.
    pub os_name: String,
    /// Device type (`"desktop"`, `"mobile"`, `"tablet"`).
    pub device_type: String,
    /// Viewport width in CSS pixels.
    pub viewport_width: i32,
    /// Viewport height in CSS pixels.
    pub viewport_height: i32,
    /// Host-page supplied end-user reference.
    pub identified_user_ref: Option<String>,
    /// Recorder-minted 32-hex anonymous visitor ID.
    pub visitor_id: Option<String>,
    /// Sanitized end-user traits.
    pub identified_user_traits: BTreeMap<String, String>,
    /// Sanitized session tags.
    pub tags: BTreeMap<String, String>,
    /// Host application version string.
    pub app_version: Option<String>,
}

/// Parsed envelope metadata of a single session replay frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionReplayChunkEnvelope {
    /// Wire protocol version (`1`).
    pub v: u32,
    /// RUM application identifier.
    pub app_identifier: String,
    /// Session identifier.
    pub session_id: String,
    /// Browser tab / screen identifier.
    pub tab_id: String,
    /// Zero-based chunk index within the session.
    pub chunk_index: u32,
    /// Session start epoch milliseconds.
    pub session_start_unix_ms: u64,
    /// Client wall-clock timestamp when the chunk was flushed (ms).
    #[serde(default)]
    pub client_send_unix_ms: u64,
    /// Chunk start offset from session start (ms).
    pub chunk_start_offset_ms: u64,
    /// Chunk end offset from session start (ms).
    pub chunk_end_offset_ms: u64,
    /// Number of events in chunk.
    pub event_count: u32,
    /// Whether this chunk carries a full DOM/view-tree snapshot.
    pub has_full_snapshot: bool,
    /// Whether this is the final chunk of the session.
    pub is_final: bool,
    /// Recorder kind (`"dom"` or `"rn-view-tree"`).
    pub recorder_kind: String,
    /// Schema version (`1`).
    pub schema_version: u32,
    /// Consent state (`"Granted"`, `"NotRequired"`, `"Unknown"`).
    pub consent_state: String,
    /// Why the recorder uploads (`"error"`, `"frustration"`, `"manual"`,
    /// `"performance"`, else `"sampled"`).
    pub trigger_reason: String,
    /// Payload encoding (`"gzip"` or `"identity"`).
    pub payload_encoding: String,
    /// Exact payload byte length following the `\n`.
    pub payload_bytes: usize,
    /// Page URL.
    pub url: String,
    /// Ordered URLs visited during this chunk.
    #[serde(default)]
    pub routes: Vec<String>,
    /// Trace IDs observed during this chunk.
    #[serde(default)]
    pub trace_ids: Vec<String>,
    /// Recorder fidelity notices.
    #[serde(default)]
    pub fidelity_notices: Vec<String>,
    /// Capabilities advertised by the recorder on chunk 0.
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Masking mode reported by the recorder.
    #[serde(default)]
    pub masking_mode: String,
    /// Recorder build version string.
    #[serde(default)]
    pub recorder_version: String,
    /// rrweb version string.
    #[serde(default)]
    pub rrweb_version: String,
    /// Split-snapshot part index (0 when unsplit).
    #[serde(default)]
    pub snapshot_part_index: u8,
    /// Split-snapshot total parts (0 when unsplit).
    #[serde(default)]
    pub snapshot_part_total: u8,
    /// Per-chunk signal counts.
    #[serde(default)]
    pub signals: SessionReplaySignalCounts,
    /// Optional session-level metadata block.
    #[serde(default)]
    pub meta: Option<SessionReplayChunkMeta>,
}

/// One validated frame extracted from a session replay POST body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSessionReplayFrame {
    /// Parsed envelope fields.
    pub envelope: SessionReplayChunkEnvelope,
    /// Exact raw payload bytes (gzip or identity).
    pub payload: Vec<u8>,
}

/// Frame excluded due to out-of-bounds chunk offsets while sibling frames survive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedSessionReplayFrame {
    /// Refusal reason.
    pub reason: SessionReplayEnvelopeError,
    /// Session ID.
    pub session_id: String,
    /// Tab ID.
    pub tab_id: String,
    /// Chunk index.
    pub chunk_index: u32,
}

/// Successful parse result from `SessionReplayEnvelopeParser::parse`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionReplayParseOk {
    /// Validated frames (at least one).
    pub frames: Vec<ParsedSessionReplayFrame>,
    /// Frames skipped due to out-of-bounds offset.
    pub refused_frames: Vec<RefusedSessionReplayFrame>,
    /// Total wire payload bytes across `frames`.
    pub total_payload_bytes: usize,
}

/// Parse failure from `SessionReplayEnvelopeParser::parse`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionReplayParseErr {
    /// Structured error code.
    pub error: SessionReplayEnvelopeError,
    /// Human-readable message.
    pub message: String,
}

/// Exact decoder for `<envelope JSON>\n<payload bytes>` concatenated session replay streams.
#[derive(Debug)]
pub struct SessionReplayEnvelopeParser;

impl SessionReplayEnvelopeParser {
    /// Parses a session replay POST body and validates every frame against
    /// `expected_app_identifier`, wire limits, and per-frame decompression ceilings.
    pub fn parse(
        body: &[u8],
        expected_app_identifier: &str,
    ) -> Result<SessionReplayParseOk, SessionReplayParseErr> {
        if body.is_empty() {
            return Err(SessionReplayParseErr {
                error: SessionReplayEnvelopeError::EmptyBody,
                message: "Request body is empty.".to_string(),
            });
        }

        let expected_app_lower = expected_app_identifier.trim().to_ascii_lowercase();
        let mut frames = Vec::new();
        let mut refused_frames = Vec::new();
        let mut offset = 0usize;
        let mut total_payload_bytes = 0usize;

        while offset < body.len() {
            if frames.len() + refused_frames.len() >= MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST {
                return Err(SessionReplayParseErr {
                    error: SessionReplayEnvelopeError::TooManyFrames,
                    message: format!(
                        "A request may carry at most {MAX_SESSION_REPLAY_CHUNKS_PER_REQUEST} frames."
                    ),
                });
            }

            let scan_end = body.len().min(offset + MAX_ENVELOPE_JSON_BYTES + 1);
            let Some(rel_nl) = body[offset..scan_end].iter().position(|&b| b == b'\n') else {
                let err = if scan_end == body.len() {
                    SessionReplayEnvelopeError::MissingEnvelope
                } else {
                    SessionReplayEnvelopeError::EnvelopeTooLarge
                };
                let msg = if scan_end == body.len() {
                    "Frame is missing the newline separating its envelope from its payload."
                        .to_string()
                } else {
                    format!("Frame envelope exceeds {MAX_ENVELOPE_JSON_BYTES} bytes.")
                };
                return Err(SessionReplayParseErr {
                    error: err,
                    message: msg,
                });
            };

            let nl_idx = offset + rel_nl;
            let raw_val: Value = serde_json::from_slice(&body[offset..nl_idx]).map_err(|_| {
                SessionReplayParseErr {
                    error: SessionReplayEnvelopeError::MalformedEnvelope,
                    message: "Frame envelope is not valid JSON.".to_string(),
                }
            })?;
            let Some(obj) = raw_val.as_object() else {
                return Err(SessionReplayParseErr {
                    error: SessionReplayEnvelopeError::MalformedEnvelope,
                    message: "Frame envelope must be a JSON object.".to_string(),
                });
            };

            let wire_v = obj.get("v").and_then(Value::as_u64).unwrap_or(0);
            if wire_v < 1 || wire_v > u64::from(SESSION_REPLAY_WIRE_VERSION) {
                return Err(SessionReplayParseErr {
                    error: SessionReplayEnvelopeError::UnsupportedWireVersion,
                    message: format!("Unsupported session replay wire version: {wire_v}."),
                });
            }

            let Some(declared_u64) = obj.get("payloadBytes").and_then(Value::as_u64) else {
                return Err(SessionReplayParseErr {
                    error: SessionReplayEnvelopeError::MalformedEnvelope,
                    message: "payloadBytes must be a non-negative integer.".to_string(),
                });
            };
            let declared_bytes =
                usize::try_from(declared_u64).unwrap_or(MAX_SESSION_REPLAY_CHUNK_BYTES + 1);
            if declared_bytes > MAX_SESSION_REPLAY_CHUNK_BYTES {
                return Err(SessionReplayParseErr {
                    error: SessionReplayEnvelopeError::SnapshotTooLarge,
                    message: format!(
                        "A single frame may not exceed {MAX_SESSION_REPLAY_CHUNK_BYTES} bytes."
                    ),
                });
            }

            let payload_start = nl_idx + 1;
            let payload_end = payload_start.saturating_add(declared_bytes);
            if payload_end > body.len() {
                return Err(SessionReplayParseErr {
                    error: SessionReplayEnvelopeError::TruncatedPayload,
                    message: "Frame declares more payload bytes than the request body contains."
                        .to_string(),
                });
            }

            let app_id = read_trimmed_str(obj.get("appIdentifier"), 64);
            if app_id.to_ascii_lowercase() != expected_app_lower {
                return Err(SessionReplayParseErr {
                    error: SessionReplayEnvelopeError::AppIdentifierMismatch,
                    message: "Frame appIdentifier does not match x-oneuptime-app-identifier."
                        .to_string(),
                });
            }

            let session_id = read_trimmed_str(obj.get("sessionId"), 64);
            let tab_id = read_trimmed_str(obj.get("tabId"), 64);
            if session_id.is_empty() || tab_id.is_empty() {
                return Err(SessionReplayParseErr {
                    error: SessionReplayEnvelopeError::MalformedEnvelope,
                    message: "sessionId and tabId are required.".to_string(),
                });
            }

            let Some(chunk_idx_u64) = obj.get("chunkIndex").and_then(Value::as_u64) else {
                return Err(SessionReplayParseErr {
                    error: SessionReplayEnvelopeError::ChunkIndexMalformed,
                    message: "chunkIndex must be a non-negative integer.".to_string(),
                });
            };
            if chunk_idx_u64 > u64::from(MAX_PLAUSIBLE_CHUNK_INDEX) {
                return Err(SessionReplayParseErr {
                    error: SessionReplayEnvelopeError::ChunkIndexMalformed,
                    message: format!(
                        "chunkIndex must be no greater than {MAX_PLAUSIBLE_CHUNK_INDEX}."
                    ),
                });
            }
            let chunk_index = chunk_idx_u64 as u32;

            let start_off_oob = obj
                .get("chunkStartOffsetMs")
                .and_then(Value::as_f64)
                .is_some_and(|v| v > MAX_SESSION_REPLAY_CHUNK_OFFSET_MS as f64);
            let end_off_oob = obj
                .get("chunkEndOffsetMs")
                .and_then(Value::as_f64)
                .is_some_and(|v| v > MAX_SESSION_REPLAY_CHUNK_OFFSET_MS as f64);
            if start_off_oob || end_off_oob {
                refused_frames.push(RefusedSessionReplayFrame {
                    reason: SessionReplayEnvelopeError::ChunkOffsetOutOfBounds,
                    session_id,
                    tab_id,
                    chunk_index,
                });
                offset = payload_end;
                continue;
            }

            let payload_encoding = match obj.get("payloadEncoding").and_then(Value::as_str) {
                Some("identity") => "identity".to_string(),
                _ => "gzip".to_string(),
            };
            let payload_slice = &body[payload_start..payload_end];
            if payload_encoding == "gzip" && !payload_slice.is_empty() {
                match gunzip_bounded(payload_slice, MAX_SESSION_REPLAY_DECOMPRESSED_BYTES) {
                    Ok(_) => {}
                    Err(WireCodecError::TooLarge { .. }) => {
                        return Err(SessionReplayParseErr {
                            error: SessionReplayEnvelopeError::SnapshotTooLarge,
                            message: format!(
                                "Decompressed frame exceeds {MAX_SESSION_REPLAY_DECOMPRESSED_BYTES} bytes."
                            ),
                        });
                    }
                    Err(_) => {
                        return Err(SessionReplayParseErr {
                            error: SessionReplayEnvelopeError::MalformedEnvelope,
                            message: "Frame gzip payload could not be decompressed.".to_string(),
                        });
                    }
                }
            }

            let recorder_kind = match obj.get("recorderKind").and_then(Value::as_str) {
                Some("rn-view-tree") => "rn-view-tree".to_string(),
                _ => "dom".to_string(),
            };
            let consent_state = match obj.get("consentState").and_then(Value::as_str) {
                Some("Granted") => "Granted".to_string(),
                Some("NotRequired") => "NotRequired".to_string(),
                _ => "Unknown".to_string(),
            };
            // `readTriggerReason`: anything else was sampled.
            let trigger_reason = obj
                .get("triggerReason")
                .and_then(Value::as_str)
                .filter(|reason| {
                    matches!(*reason, "error" | "frustration" | "manual" | "performance")
                })
                .unwrap_or("sampled")
                .to_string();

            let masking_mode = match obj.get("maskingMode").and_then(Value::as_str) {
                Some("MaskAllText") => "MaskAllText".to_string(),
                Some("MaskAllInputs") => "MaskAllInputs".to_string(),
                Some("MaskSensitiveInputsOnly") => "MaskSensitiveInputsOnly".to_string(),
                _ => "MaskSensitiveInputsOnly".to_string(),
            };
            let snapshot_part = obj.get("snapshotPart").and_then(Value::as_object);
            let snapshot_part_index = snapshot_part
                .and_then(|p| p.get("index"))
                .and_then(Value::as_u64)
                .and_then(|v| u8::try_from(v).ok())
                .unwrap_or(0);
            let snapshot_part_total = snapshot_part
                .and_then(|p| p.get("total"))
                .and_then(Value::as_u64)
                .and_then(|v| u8::try_from(v).ok())
                .unwrap_or(0);

            let signals = parse_signal_counts(obj.get("signals"));
            let meta = parse_chunk_meta(obj.get("meta"));

            let envelope = SessionReplayChunkEnvelope {
                v: wire_v as u32,
                app_identifier: app_id,
                session_id,
                tab_id,
                chunk_index,
                session_start_unix_ms: obj
                    .get("sessionStartUnixMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                client_send_unix_ms: obj
                    .get("clientSendUnixMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                chunk_start_offset_ms: obj
                    .get("chunkStartOffsetMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                chunk_end_offset_ms: obj
                    .get("chunkEndOffsetMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                event_count: obj
                    .get("eventCount")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(0),
                has_full_snapshot: obj
                    .get("hasFullSnapshot")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                is_final: obj.get("isFinal").and_then(Value::as_bool).unwrap_or(false),
                recorder_kind,
                schema_version: obj
                    .get("schemaVersion")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(1),
                consent_state,
                trigger_reason,
                payload_encoding,
                payload_bytes: declared_bytes,
                url: read_trimmed_str(obj.get("url"), 2048),
                routes: read_string_array(obj.get("routes"), 64, 2048),
                trace_ids: read_string_array(obj.get("traceIds"), 64, 64),
                fidelity_notices: read_string_array(obj.get("fidelityNotices"), 32, 128),
                capabilities: read_string_array(obj.get("capabilities"), 32, 64),
                masking_mode,
                recorder_version: read_trimmed_str(obj.get("recorderVersion"), 32),
                rrweb_version: read_trimmed_str(obj.get("rrwebVersion"), 32),
                snapshot_part_index,
                snapshot_part_total,
                signals,
                meta,
            };

            frames.push(ParsedSessionReplayFrame {
                envelope,
                payload: payload_slice.to_vec(),
            });
            total_payload_bytes = total_payload_bytes.saturating_add(declared_bytes);
            offset = payload_end;
        }

        if frames.is_empty() && !refused_frames.is_empty() {
            return Err(SessionReplayParseErr {
                error: SessionReplayEnvelopeError::ChunkOffsetOutOfBounds,
                message: format!(
                    "chunkStartOffsetMs and chunkEndOffsetMs may be at most {MAX_SESSION_REPLAY_CHUNK_OFFSET_MS} ms."
                ),
            });
        }

        Ok(SessionReplayParseOk {
            frames,
            refused_frames,
            total_payload_bytes,
        })
    }
}

fn read_trimmed_str(val: Option<&Value>, max_len: usize) -> String {
    val.and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .chars()
        .take(max_len)
        .collect()
}

fn read_string_array(val: Option<&Value>, max_entries: usize, max_len: usize) -> Vec<String> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len().min(max_entries));
    for item in arr {
        if out.len() >= max_entries {
            break;
        }
        let s = read_trimmed_str(Some(item), max_len);
        if !s.is_empty() {
            out.push(s);
        }
    }
    out
}

fn read_non_neg_i32(val: Option<&Value>) -> i32 {
    val.and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f as i64))
    })
    .map(|n| n.clamp(0, i64::from(i32::MAX)) as i32)
    .unwrap_or(0)
}

fn read_sanitized_string_map(
    val: Option<&Value>,
    max_keys: usize,
    max_key_len: usize,
    max_val_len: usize,
) -> BTreeMap<String, String> {
    let Some(obj) = val.and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        if out.len() >= max_keys {
            break;
        }
        let key: String = k.trim().chars().take(max_key_len).collect();
        if key.is_empty() {
            continue;
        }
        let val_str: String = match v {
            Value::String(s) => s.trim().chars().take(max_val_len).collect(),
            Value::Number(n) => n.to_string().chars().take(max_val_len).collect(),
            Value::Bool(b) => b.to_string(),
            _ => continue,
        };
        if !val_str.is_empty() {
            out.insert(key, val_str);
        }
    }
    out
}

/// A visitor's id as a recorder makes one (`SESSION_REPLAY_VISITOR_ID_PATTERN`).
pub(crate) fn is_valid_visitor_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn parse_signal_counts(val: Option<&Value>) -> SessionReplaySignalCounts {
    let Some(obj) = val.and_then(Value::as_object) else {
        return SessionReplaySignalCounts::default();
    };
    let mut custom_signal_count: i32 = 0;
    let mut custom_signal_frustration_count: i32 = 0;
    let mut custom_signal_names: Vec<String> = Vec::new();
    if let Some(arr) = obj.get("customSignals").and_then(Value::as_array) {
        for entry in arr.iter().take(MAX_CUSTOM_SIGNAL_NAMES) {
            let Some(eobj) = entry.as_object() else {
                continue;
            };
            let name = read_trimmed_str(eobj.get("name"), 128);
            let count = read_non_neg_i32(eobj.get("count"));
            if name.is_empty() || count <= 0 {
                continue;
            }
            custom_signal_count = custom_signal_count.saturating_add(count);
            if eobj
                .get("isFrustration")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                custom_signal_frustration_count =
                    custom_signal_frustration_count.saturating_add(count);
            }
            if !custom_signal_names.contains(&name) {
                custom_signal_names.push(name);
            }
        }
    }
    SessionReplaySignalCounts {
        error_count: read_non_neg_i32(obj.get("errorCount")),
        rage_click_count: read_non_neg_i32(obj.get("rageClickCount")),
        dead_click_count: read_non_neg_i32(obj.get("deadClickCount")),
        error_click_count: read_non_neg_i32(obj.get("errorClickCount")),
        refresh_rage_count: read_non_neg_i32(obj.get("refreshRageCount")),
        route_count: read_non_neg_i32(obj.get("routeCount")),
        click_count: read_non_neg_i32(obj.get("clickCount")),
        custom_event_count: read_non_neg_i32(obj.get("customEventCount")),
        custom_signal_count,
        custom_signal_frustration_count,
        custom_signal_names,
    }
}

fn parse_chunk_meta(val: Option<&Value>) -> Option<SessionReplayChunkMeta> {
    let obj = val.and_then(Value::as_object)?;
    let identified_user_ref = {
        let s = read_trimmed_str(obj.get("identifiedUserRef"), MAX_USER_REF_LEN);
        (!s.is_empty()).then_some(s)
    };
    let visitor_id = obj
        .get("visitorId")
        .and_then(Value::as_str)
        .filter(|s| is_valid_visitor_id(s))
        .map(ToString::to_string);
    let app_version = obj
        .get("appVersion")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        .map(|s| s.chars().take(64).collect());
    Some(SessionReplayChunkMeta {
        entry_url: read_trimmed_str(obj.get("entryUrl"), 2048),
        browser_name: read_trimmed_str(obj.get("browserName"), 128),
        browser_version: read_trimmed_str(obj.get("browserVersion"), 128),
        os_name: read_trimmed_str(obj.get("osName"), 128),
        device_type: read_trimmed_str(obj.get("deviceType"), 128),
        viewport_width: read_non_neg_i32(obj.get("viewportWidth")),
        viewport_height: read_non_neg_i32(obj.get("viewportHeight")),
        identified_user_ref,
        visitor_id,
        identified_user_traits: read_sanitized_string_map(
            obj.get("identifiedUserTraits"),
            16,
            64,
            256,
        ),
        tags: read_sanitized_string_map(obj.get("tags"), 16, 64, 256),
        app_version,
    })
}

// ============================================================================
// 1b. URL Scrubbing, Identity Derivation & Payload Masking (`UrlScrubber` /
//     `SessionReplayIdentity` / `SessionReplayScrub` / `SessionReplayFormFields`)
// ============================================================================

const REDACTED: &str = "[redacted]";

fn is_uuid_segment(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &c) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if c != b'-' {
                return false;
            }
        } else if !c.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn is_object_id_segment(s: &str) -> bool {
    s.len() == 24 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_email_segment(s: &str) -> bool {
    let Some((local, rest)) = s.split_once('@') else {
        return false;
    };
    if local.is_empty() || local.len() > 64 || local.contains(char::is_whitespace) {
        return false;
    }
    let Some((domain, tld)) = rest.rsplit_once('.') else {
        return false;
    };
    !domain.is_empty()
        && domain.len() <= 253
        && !domain.contains('@')
        && !domain.contains(char::is_whitespace)
        && !tld.is_empty()
        && tld.len() <= 63
        && !tld.contains('@')
        && !tld.contains(char::is_whitespace)
}

fn is_long_digit_segment(s: &str) -> bool {
    s.len() >= 9 && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_opaque_token_segment(s: &str) -> bool {
    let stripped = s
        .strip_suffix("==")
        .or_else(|| s.strip_suffix('='))
        .unwrap_or(s);
    stripped.len() >= 32
        && stripped
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'/' | b'-'))
}

fn is_jwt_segment(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("eyJ") else {
        return false;
    };
    let mut parts = rest.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.len() < 8
        || !first
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return false;
    }
    let tail: Vec<&str> = parts.collect();
    if tail.is_empty() || tail.len() > 4 {
        return false;
    }
    tail.iter().all(|part| {
        part.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

fn should_redact_segment(segment: &str) -> bool {
    let mut decoded = segment.to_string();
    for _ in 0..2 {
        if let Some(d) = decode_uri_component(&decoded) {
            decoded = d;
        }
        if is_uuid_segment(&decoded)
            || is_object_id_segment(&decoded)
            || is_email_segment(&decoded)
            || is_long_digit_segment(&decoded)
            || is_opaque_token_segment(&decoded)
            || is_jwt_segment(&decoded)
        {
            return true;
        }
    }
    false
}

/// A path in the one spelling the URL parser writes for its words
/// (`UrlScrubber.normalizePathSpelling`): escapes in upper-case hex, and
/// escaped characters beyond ASCII composed (NFC), so "/caf%c3%a9",
/// "/cafe%CC%81" and "/café" are all "/caf%C3%A9", one page. Every other
/// escape keeps its place: "/a%2Fb" is not "/a/b". Running it over its own
/// result changes nothing.
fn normalize_path_spelling(path: &str) -> String {
    let bytes = path.as_bytes();
    if !bytes.iter().any(|b| *b == b'%' || !b.is_ascii()) {
        return path.to_string();
    }
    let escaped = |at: usize| -> Option<u8> {
        let hex = path.get(at + 1..at + 3)?;
        (bytes.get(at) == Some(&b'%') && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| u8::from_str_radix(hex, 16).ok())
            .flatten()
    };
    let escape = |into: &mut String, byte: u8| into.push_str(&format!("%{byte:02X}"));
    let spell = |words: &str, into: &mut String| {
        for ch in words.nfc() {
            if ch.is_ascii() {
                into.push(ch);
            } else {
                ch.encode_utf8(&mut [0; 4])
                    .bytes()
                    .for_each(|byte| escape(into, byte));
            }
        }
    };
    let mut spelled = String::new();
    // The words since the last escape kept as written, decoded.
    let mut words = String::new();
    let mut at = 0;
    while let Some(ch) = path.get(at..).and_then(|rest| rest.chars().next()) {
        let Some(lead) = escaped(at) else {
            words.push(ch);
            at += ch.len_utf8();
            continue;
        };
        // A character's escapes: 2 to 4 bytes, as many as its first says.
        let width = match lead {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => 0,
        };
        let character = (0..width)
            .map(|byte| escaped(at + 3 * byte))
            .collect::<Option<Vec<u8>>>()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            // One that would be composed into ASCII stays escaped.
            .filter(|text| !text.is_empty() && text.nfc().all(|c| !c.is_ascii()));
        if let Some(character) = character {
            words.push_str(&character);
            at += 3 * width;
            continue;
        }
        spell(&words, &mut spelled);
        words.clear();
        escape(&mut spelled, lead);
        at += 3;
    }
    spell(&words, &mut spelled);
    spelled
}

/// A path with its identifier-shaped segments redacted, in its one spelling
/// (`UrlScrubber.scrubPath`).
pub(crate) fn scrub_path(pathname: &str) -> String {
    if pathname.is_empty() || pathname == "/" {
        return "/".to_string();
    }
    normalize_path_spelling(pathname)
        .split('/')
        .map(|seg| {
            if seg.is_empty() {
                ""
            } else if should_redact_segment(seg) {
                REDACTED
            } else {
                seg
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// The path of a hash router's route, without the query a route can carry:
/// "#/orders/42?tab=open" and "#!/orders/42" are "/orders/42"; none when the
/// fragment is no route (`UrlScrubber.getHashRoute`).
pub(crate) fn hash_route(hash: &str) -> Option<&str> {
    let fragment = hash.strip_prefix('#')?;
    let route = fragment.strip_prefix('!').unwrap_or(fragment);
    route
        .starts_with('/')
        .then(|| route.split('?').next().unwrap_or(route))
}

/// A hash router's route scrubbed as a path is, after its "#"; empty for any
/// other fragment, given without its "#" (`UrlScrubber.scrubHashRoute`).
pub(crate) fn scrub_hash_route(fragment: Option<&str>) -> String {
    let Some(frag) = fragment else {
        return String::new();
    };
    let (prefix, rest) = if let Some(r) = frag.strip_prefix("!/") {
        ("#!", r)
    } else if let Some(r) = frag.strip_prefix('/') {
        ("#", r)
    } else {
        return String::new();
    };
    let path_only = rest.split('?').next().unwrap_or(rest);
    let route = format!("/{path_only}");
    format!("{prefix}{}", scrub_path(&route))
}

/// Scrubs a URL identically to `Common/Utils/Rum/UrlScrubber.ts::scrub`: drops
/// query strings and non-route fragments, and redacts UUIDs, ObjectIDs, emails,
/// 9+ digit runs, opaque tokens, and JWTs from path segments.
pub fn scrub_replay_url(raw_url: &str) -> String {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let sentinel = "https://redacted.invalid";
    let (parsed, is_relative) = match Url::parse(trimmed) {
        Ok(u) => (u, false),
        Err(_) => match Url::parse(sentinel).and_then(|base| base.join(trimmed)) {
            // One without its scheme ("//cdn.example.com/a") names a site too.
            Ok(u) => {
                let is_relative = u.host_str() == Some("redacted.invalid");
                (u, is_relative)
            }
            Err(_) => return REDACTED.to_string(),
        },
    };
    let hash_route = scrub_hash_route(parsed.fragment());
    let path = scrub_path(parsed.path());
    if is_relative {
        return format!("{path}{hash_route}");
    }
    let scheme = parsed.scheme();
    let base = if matches!(scheme, "http" | "https" | "ws" | "wss") {
        let host = parsed.host_str().unwrap_or("");
        let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
        format!("{scheme}://{host}{port}{path}")
    } else if let Some(host) = parsed.host_str() {
        let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
        format!("{scheme}://{host}{port}{path}")
    } else if !parsed.path().starts_with('/') {
        format!("{scheme}:{REDACTED}")
    } else {
        format!("{scheme}:{path}")
    };
    format!("{base}{hash_route}")
}

/// Derives `identifiedUserKey` identically to `SessionReplayIdentity.buildUserKey`:
/// `HMAC-SHA256(key = "{encryption_secret}:{project_id}", message = user_ref.trim())`.
pub fn derive_identified_user_key(
    encryption_secret: &str,
    project_id: &str,
    user_ref: &str,
) -> String {
    let key = format!("{encryption_secret}:{project_id}");
    Hmac::<Sha256>::new_from_slice(key.as_bytes())
        .map(|mut mac| {
            mac.update(user_ref.trim().as_bytes());
            hex::encode(mac.finalize().into_bytes())
        })
        .unwrap_or_default()
}

fn is_sensitive_field_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    const SENSITIVE_SUBSTRINGS: &[&str] = &[
        "password",
        "passwd",
        "pwd",
        "passcode",
        "secret",
        "token",
        "apikey",
        "api_key",
        "api-key",
        "authorization",
        "auth",
        "credit",
        "card",
        "cc-number",
        "cc-csc",
        "cc-exp",
        "cvv",
        "cvc",
        "ssn",
        "social_security",
        "social-security",
        "iban",
        "routing",
        "account_number",
        "account-number",
        "pin",
        "private_key",
        "private-key",
        "phone",
        "tel",
        "email",
    ];
    SENSITIVE_SUBSTRINGS.iter().any(|pat| lower.contains(pat))
}

fn scrub_inline_sensitive_text(text: &str) -> String {
    // Mask bearer tokens, JWTs, SSNs (NNN-NN-NNNN), and 13..=19 digit card runs.
    let mut out = text.to_string();
    if let Some(pos) = out.to_ascii_lowercase().find("bearer ") {
        let start = pos + 7;
        let end = out[start..]
            .find(char::is_whitespace)
            .map_or(out.len(), |i| start + i);
        if end > start + 8 {
            out.replace_range(start..end, REDACTED);
        }
    }
    // Check for SSN (###-##-####) or long digit runs (>= 13 digits ignoring spaces/hyphens).
    let digits_only: usize = out.bytes().filter(u8::is_ascii_digit).count();
    if (13..=19).contains(&digits_only) {
        let non_card_chars = out
            .bytes()
            .any(|b| !b.is_ascii_digit() && !matches!(b, b' ' | b'-'));
        if !non_card_chars {
            return "***".to_string();
        }
    }
    let bytes = out.as_bytes();
    if bytes.len() == 11
        && bytes[3] == b'-'
        && bytes[6] == b'-'
        && bytes[..3].iter().all(u8::is_ascii_digit)
        && bytes[4..6].iter().all(u8::is_ascii_digit)
        && bytes[7..].iter().all(u8::is_ascii_digit)
    {
        return "***-**-****".to_string();
    }
    if is_jwt_segment(out.trim()) {
        return REDACTED.to_string();
    }
    out
}

fn mask_value_text(text: &str) -> String {
    if text.is_empty() {
        String::new()
    } else {
        "*".repeat(text.chars().count().clamp(3, 32))
    }
}

fn inspect_and_scrub_dom_node(
    node: &mut Value,
    masking_mode: &str,
    sensitive_nodes: &mut HashSet<i64>,
) {
    let Some(obj) = node.as_object_mut() else {
        return;
    };
    let node_type = obj.get("type").and_then(Value::as_i64).unwrap_or(-1);
    let node_id = obj.get("id").and_then(Value::as_i64);

    if node_type == 3 && masking_mode == "MaskAllText" {
        if let Some(Value::String(text)) = obj.get_mut("textContent") {
            if !text.trim().is_empty() {
                *text = mask_value_text(text);
            }
        }
    }

    if node_type == 2 {
        let tag = obj
            .get("tagName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_form_field = matches!(tag.as_str(), "input" | "textarea" | "select");
        if is_form_field {
            let mut is_sensitive = false;
            if let Some(attrs) = obj.get("attributes").and_then(Value::as_object) {
                for key in [
                    "type",
                    "name",
                    "id",
                    "autocomplete",
                    "placeholder",
                    "aria-label",
                    "data-testid",
                ] {
                    if let Some(v) = attrs.get(key).and_then(Value::as_str) {
                        if (key == "type" && v.eq_ignore_ascii_case("password"))
                            || is_sensitive_field_name(v)
                        {
                            is_sensitive = true;
                            break;
                        }
                    }
                }
            }
            if is_sensitive {
                if let Some(id) = node_id {
                    if sensitive_nodes.len() < MAX_FORM_FIELDS_PER_SESSION {
                        sensitive_nodes.insert(id);
                    }
                }
            }
            let mask_input =
                is_sensitive || masking_mode == "MaskAllInputs" || masking_mode == "MaskAllText";
            if mask_input {
                if let Some(attrs) = obj.get_mut("attributes").and_then(Value::as_object_mut) {
                    if let Some(Value::String(v)) = attrs.get_mut("value") {
                        if !v.is_empty() {
                            *v = mask_value_text(v);
                        }
                    }
                }
            }
        }
    }

    if let Some(children) = obj.get_mut("childNodes").and_then(Value::as_array_mut) {
        for child in children {
            inspect_and_scrub_dom_node(child, masking_mode, sensitive_nodes);
        }
    }
}

/// Scrubs an rrweb event array in place according to `masking_mode` and the
/// session's remembered sensitive form field node IDs.
fn scrub_rrweb_events(
    events: &mut [Value],
    masking_mode: &str,
    sensitive_nodes: &mut HashSet<i64>,
) {
    for ev in events {
        let Some(obj) = ev.as_object_mut() else {
            continue;
        };
        let ev_type = obj.get("type").and_then(Value::as_i64).unwrap_or(-1);
        match ev_type {
            // FullSnapshot: inspect DOM tree for form fields & mask according to policy.
            2 => {
                if let Some(node) = obj.get_mut("data").and_then(|d| d.get_mut("node")) {
                    inspect_and_scrub_dom_node(node, masking_mode, sensitive_nodes);
                }
            }
            // IncrementalSnapshot: mutations (source=0) and inputs (source=5).
            3 => {
                let Some(data) = obj.get_mut("data").and_then(Value::as_object_mut) else {
                    continue;
                };
                let source = data.get("source").and_then(Value::as_i64).unwrap_or(-1);
                if source == 0 {
                    if let Some(adds) = data.get_mut("adds").and_then(Value::as_array_mut) {
                        for add in adds {
                            if let Some(node) = add.get_mut("node") {
                                inspect_and_scrub_dom_node(node, masking_mode, sensitive_nodes);
                            }
                        }
                    }
                    if masking_mode == "MaskAllText" {
                        if let Some(texts) = data.get_mut("texts").and_then(Value::as_array_mut) {
                            for t in texts {
                                if let Some(Value::String(v)) = t.get_mut("value") {
                                    if !v.trim().is_empty() {
                                        *v = mask_value_text(v);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(attrs) = data.get_mut("attributes").and_then(Value::as_array_mut) {
                        for entry in attrs {
                            let id = entry.get("id").and_then(Value::as_i64);
                            let mask_input = masking_mode == "MaskAllInputs"
                                || masking_mode == "MaskAllText"
                                || id.is_some_and(|nid| sensitive_nodes.contains(&nid));
                            if mask_input {
                                if let Some(map) =
                                    entry.get_mut("attributes").and_then(Value::as_object_mut)
                                {
                                    if let Some(Value::String(v)) = map.get_mut("value") {
                                        if !v.is_empty() {
                                            *v = mask_value_text(v);
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else if source == 5 {
                    let id = data.get("id").and_then(Value::as_i64);
                    let mask_input = masking_mode == "MaskAllInputs"
                        || masking_mode == "MaskAllText"
                        || id.is_some_and(|nid| sensitive_nodes.contains(&nid));
                    if let Some(Value::String(text)) = data.get_mut("text") {
                        if mask_input {
                            *text = mask_value_text(text);
                        } else {
                            *text = scrub_inline_sensitive_text(text);
                        }
                    }
                }
            }
            // Meta: scrub href URL.
            4 => {
                if let Some(Value::String(href)) =
                    obj.get_mut("data").and_then(|d| d.get_mut("href"))
                {
                    *href = scrub_replay_url(href);
                }
            }
            // Custom event: scrub URLs in network & route events.
            5 => {
                let Some(data) = obj.get_mut("data").and_then(Value::as_object_mut) else {
                    continue;
                };
                let tag = data
                    .get("tag")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(payload) = data.get_mut("payload").and_then(Value::as_object_mut) {
                    if tag == "oneuptime.network" {
                        if let Some(Value::String(u)) = payload.get_mut("url") {
                            *u = scrub_replay_url(u);
                        }
                    } else if tag == "oneuptime.route" {
                        if let Some(Value::String(u)) = payload.get_mut("from") {
                            *u = scrub_replay_url(u);
                        }
                        if let Some(Value::String(u)) = payload.get_mut("to") {
                            *u = scrub_replay_url(u);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Monotonic provisional session header carry across chunks of one session
/// (matches Node's `SessionHeaderCarry` in `SessionReplayIngestService.ts`).
#[derive(Debug, Clone, Default)]
struct SessionHeaderCarry {
    error_count: i32,
    rage_click_count: i32,
    dead_click_count: i32,
    error_click_count: i32,
    refresh_rage_count: i32,
    custom_signal_count: i32,
    custom_signal_frustration_count: i32,
    custom_signal_names: Vec<String>,
    page_count: i32,
    click_count: i32,
    custom_event_count: i32,
    event_count: i64,
    payload_bytes: i64,
    chunk_count: i32,
    max_chunk_index: i32,
    chunk_end_offset_ms: u64,
    routes: Vec<String>,
    trace_ids: Vec<String>,
    fidelity_notices: Vec<String>,
    full_snapshot_chunk_indexes: Vec<i32>,
    entry_url: String,
    exit_url: String,
    browser_name: String,
    browser_version: String,
    os_name: String,
    device_type: String,
    viewport_width: i32,
    viewport_height: i32,
    app_version: String,
    trigger_reason: String,
    visitor_id: String,
    identified_user_key: String,
    identified_user_label: String,
    identified_user_traits: BTreeMap<String, String>,
    tags: BTreeMap<String, String>,
    capabilities: Vec<String>,
    session_start: Option<DateTime<Utc>>,
}

#[derive(Debug, Default)]
struct SessionReplayRuntimeMemo {
    carries: HashMap<String, SessionHeaderCarry>,
    form_fields: HashMap<String, HashSet<i64>>,
    /// Each session's form fields and the names their values are read under by the project's
    /// scrub rules (`SessionReplayFormFields`, #11563).
    rule_form_fields: HashMap<String, ReplayFormFieldNames>,
}

// ============================================================================
// 2. `ou-blob` Chunk Offload & Real ClickHouse Persistence Storage
// ============================================================================

/// Stored representation of a session replay chunk row (either `ou-blob` offloaded
/// or legacy inline ClickHouse base64 payload).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredChunkRecord {
    /// Owning project ID.
    pub project_id: String,
    /// Session ID.
    pub session_id: String,
    /// Tab ID.
    pub tab_id: String,
    /// Zero-based chunk index.
    pub chunk_index: u32,
    /// Payload encoding (`"gzip"` or `"identity"`).
    pub payload_encoding: String,
    /// Payload byte length.
    pub payload_bytes: usize,
    /// `ou-blob` object key (`session-replay/{projectId}/{sessionId}/{tabId}/{chunkIndex}`) when offloaded.
    pub blob_key: Option<String>,
    /// Legacy inline ClickHouse base64 payload (empty when offloaded to `ou-blob`).
    pub legacy_payload_base64: Option<String>,
}

/// Computes the canonical tab-scoped `ou-blob` key for a session replay chunk.
pub fn session_replay_blob_key(
    project_id: &str,
    session_id: &str,
    tab_id: &str,
    chunk_index: u32,
) -> String {
    format!("session-replay/{project_id}/{session_id}/{tab_id}/{chunk_index}")
}

/// Manages session replay chunk persistence: scrubs and writes real ClickHouse
/// `RumSessionChunkV1` + `RumSessionV1` rows, offloads large raw payloads to
/// tab-scoped `ou-blob` keys, and maintains bounded per-session carry, form-field
/// memory, and per-project rate/budget counters.
#[derive(Clone)]
pub struct SessionReplayChunkStorage {
    blob_store: BlobStore,
    ingest_buffer: Arc<dyn IngestBuffer>,
    offload_threshold_bytes: usize,
    offload_all_chunks: bool,
    max_chunks_per_minute: i64,
    memo: Arc<Mutex<SessionReplayRuntimeMemo>>,
}

impl std::fmt::Debug for SessionReplayChunkStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionReplayChunkStorage")
            .field("blob_store", &self.blob_store)
            .field("buffered_bytes", &self.ingest_buffer.buffered_bytes())
            .field("offload_threshold_bytes", &self.offload_threshold_bytes)
            .field("offload_all_chunks", &self.offload_all_chunks)
            .field("max_chunks_per_minute", &self.max_chunks_per_minute)
            .finish()
    }
}

impl SessionReplayChunkStorage {
    /// Writes rows of another table the recorders fill.
    pub(crate) async fn write_rows(&self, table: &str, rows: &[Value]) -> Result<(), String> {
        write_ch_rows(self.ingest_buffer.as_ref(), table, rows)
            .await
            .map_err(|error| error.to_string())
    }

    /// Creates a `SessionReplayChunkStorage` offloading chunks `> 64 KiB` (or all
    /// chunks when `offload_all_chunks` is true).
    pub fn new(
        blob_store: BlobStore,
        ingest_buffer: Arc<dyn IngestBuffer>,
        offload_all_chunks: bool,
    ) -> Self {
        let max_chunks_per_minute =
            std::env::var("SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE")
                .ok()
                .and_then(|v| v.trim().parse::<i64>().ok())
                .filter(|&v| v > 0)
                .unwrap_or(MAX_SESSION_REPLAY_CHUNKS_PER_PROJECT_PER_MINUTE);
        Self {
            blob_store,
            ingest_buffer,
            offload_threshold_bytes: BLOB_OFFLOAD_THRESHOLD_BYTES,
            offload_all_chunks,
            max_chunks_per_minute,
            memo: Arc::new(Mutex::new(SessionReplayRuntimeMemo::default())),
        }
    }

    /// Sets a custom byte threshold for `ou-blob` offload.
    pub fn with_threshold(mut self, threshold_bytes: usize) -> Self {
        self.offload_threshold_bytes = threshold_bytes;
        self
    }

    /// Overrides the per-project per-minute chunk cap (defaults to `20_000`).
    pub fn with_max_chunks_per_minute(mut self, max_chunks: i64) -> Self {
        self.max_chunks_per_minute = max_chunks.max(1);
        self
    }

    /// Stores a parsed frame using default fallback policy (7-day retention,
    /// `MaskSensitiveInputsOnly`). Prefer [`Self::store_frame_with_policy`] on
    /// the authenticated HTTP ingest path.
    pub async fn store_frame(
        &self,
        project_id: &str,
        frame: &ParsedSessionReplayFrame,
    ) -> Result<StoredChunkRecord, String> {
        self.store_frame_inner(
            project_id,
            &frame.envelope.app_identifier,
            FALLBACK_RETENTION_DAYS,
            "MaskSensitiveInputsOnly",
            true,
            100.0,
            "",
            "",
            &Arc::new(Vec::new()),
            frame,
        )
        .await?
        .ok_or_else(|| "chunk dropped".to_string())
    }

    /// Stores a parsed frame using the resolved `RumApplication` policy:
    /// decompresses gzip payloads, scrubs URLs and sensitive form inputs,
    /// offloads large frames to tab-scoped `ou-blob` keys, and writes both the
    /// real `RumSessionChunkV1` row and provisional `RumSessionV1` header row
    /// with valid `retentionDate` and `primaryEntityId`. The header's
    /// `countryCode` is `country_code` where the application captures the
    /// visitor's country (`captureGeo`), else empty.
    pub async fn store_frame_with_policy(
        &self,
        project_id: &str,
        policy: &SessionReplayGatePolicy,
        encryption_secret: &str,
        country_code: &str,
        frame: &ParsedSessionReplayFrame,
    ) -> Result<StoredChunkRecord, String> {
        self.store_frame_scrubbed(
            project_id,
            policy,
            encryption_secret,
            country_code,
            &Arc::new(Vec::new()),
            frame,
        )
        .await?
        .ok_or_else(|| "chunk dropped".to_string())
    }

    /// [`Self::store_frame_with_policy`], with the project's log scrub rules for the
    /// application, `rules` ([`replay_scrub_rules`]), run over the recording before anything of
    /// it is kept (`SessionReplayScrubService`): every text a person may have written, a value
    /// under a key that looks secret, and the session's tags. A chunk the rules could not read
    /// whole - past the walk's depth or node ceiling, or no event array at all - is dropped,
    /// `None`, rather than stored with part of it never read.
    pub async fn store_frame_scrubbed(
        &self,
        project_id: &str,
        policy: &SessionReplayGatePolicy,
        encryption_secret: &str,
        country_code: &str,
        rules: &Arc<Vec<CompiledScrubRule>>,
        frame: &ParsedSessionReplayFrame,
    ) -> Result<Option<StoredChunkRecord>, String> {
        let country_code = if policy.capture_geo { country_code } else { "" };
        self.store_frame_inner(
            project_id,
            &policy.rum_application_id,
            policy.retention_in_days,
            policy.masking_mode,
            policy.capture_user_identity,
            policy.sample_percentage,
            encryption_secret,
            country_code,
            rules,
            frame,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn store_frame_inner(
        &self,
        project_id: &str,
        rum_application_id: &str,
        retention_days: i64,
        masking_mode: &str,
        capture_user_identity: bool,
        sample_percentage: f64,
        encryption_secret: &str,
        country_code: &str,
        rules: &Arc<Vec<CompiledScrubRule>>,
        frame: &ParsedSessionReplayFrame,
    ) -> Result<Option<StoredChunkRecord>, String> {
        let env = &frame.envelope;
        let now = Utc::now();
        let scrub = ReplayScrubRules {
            rules: rules.as_slice(),
            project_id,
            rum_application_id,
            secret: encryption_secret,
        };

        // 1. Decompress wire payload if gzipped, then scrub rrweb JSON events.
        let raw_bytes: Vec<u8> = if env.payload_encoding == "gzip" && !frame.payload.is_empty() {
            gunzip_bounded(&frame.payload, MAX_SESSION_REPLAY_DECOMPRESSED_BYTES)
                .map_err(|e| format!("chunk gunzip failed: {e}"))?
        } else {
            frame.payload.clone()
        };

        let form_key = format!("{project_id}:{}", env.session_id);
        let scrubbed_payload_text: String = match serde_json::from_slice::<Value>(&raw_bytes) {
            Ok(Value::Array(mut events)) => {
                {
                    let mut guard = self.memo.lock();
                    if guard.form_fields.len() >= MAX_IN_PROCESS_SESSIONS
                        && !guard.form_fields.contains_key(&form_key)
                    {
                        guard.form_fields.clear();
                    }
                    let sensitive = guard.form_fields.entry(form_key.clone()).or_default();
                    scrub_rrweb_events(&mut events, masking_mode, sensitive);
                }
                if !rules.is_empty()
                    && !self
                        .scrub_with_rules(&mut events, rules, scrub, &form_key)
                        .await
                {
                    tracing::warn!(
                        project_id,
                        session_id = %env.session_id,
                        chunk_index = env.chunk_index,
                        "Dropped a session replay chunk: the project's scrub rules could not read all of it."
                    );
                    return Ok(None);
                }
                serde_json::to_string(&events)
                    .map_err(|e| format!("chunk payload serialization failed: {e}"))?
            }
            // A chunk that is no event array cannot be read by the rules, so it is dropped
            // rather than stored as it came (`payload-undecodable`, `payload-not-an-event-array`).
            Ok(_) | Err(_) if !rules.is_empty() => {
                tracing::warn!(
                    project_id,
                    session_id = %env.session_id,
                    chunk_index = env.chunk_index,
                    "Dropped a session replay chunk that is no event array the project's scrub rules can read."
                );
                return Ok(None);
            }
            Ok(other) => other.to_string(),
            Err(_) => String::from_utf8(raw_bytes.clone())
                .unwrap_or_else(|_| BASE64_STD.encode(&raw_bytes)),
        };

        // 2. Tab-scoped ou-blob offload when over threshold or offload_all_chunks: of the
        // recording as it is kept - masked, and scrubbed by the project's rules - never the
        // payload as it came.
        let should_offload =
            self.offload_all_chunks || frame.payload.len() > self.offload_threshold_bytes;
        let kept_payload = if rules.is_empty() {
            frame.payload.clone()
        } else {
            scrubbed_payload_text.clone().into_bytes()
        };
        let (blob_key, legacy_payload_base64) = if should_offload {
            let key =
                session_replay_blob_key(project_id, &env.session_id, &env.tab_id, env.chunk_index);
            self.blob_store
                .put(&key, Bytes::from(kept_payload))
                .await
                .map_err(|e| format!("blob offload failed: {e}"))?;
            (Some(key), None)
        } else {
            (None, Some(BASE64_STD.encode(&kept_payload)))
        };

        // 3. Compute server-clamped timestamps and valid retentionDate (never 1970).
        let now_ms = now.timestamp_millis();
        let client_start_ms = i64::try_from(env.session_start_unix_ms).unwrap_or(0);
        let effective_start_ms = if client_start_ms <= 0
            || client_start_ms > now_ms + MAX_SESSION_START_FUTURE_MS
            || client_start_ms < now_ms - MAX_SESSION_START_AGE_MS
        {
            now_ms
        } else {
            client_start_ms
        };
        let session_start_dt =
            DateTime::<Utc>::from_timestamp_millis(effective_start_ms).unwrap_or(now);
        let client_reported_dt = if client_start_ms > 0 {
            DateTime::<Utc>::from_timestamp_millis(client_start_ms).unwrap_or(session_start_dt)
        } else {
            session_start_dt
        };
        let clock_skew_ms = if env.client_send_unix_ms > 0 {
            i64::try_from(env.client_send_unix_ms)
                .unwrap_or(now_ms)
                .saturating_sub(now_ms)
        } else {
            0
        };
        let chunk_start_ms = i64::try_from(env.chunk_start_offset_ms).unwrap_or(0);
        let chunk_end_ms = i64::try_from(env.chunk_end_offset_ms).unwrap_or(chunk_start_ms);
        let chunk_start_dt = later(
            session_start_dt,
            ChronoDuration::try_milliseconds(chunk_start_ms),
        );
        let chunk_end_dt = later(
            session_start_dt,
            ChronoDuration::try_milliseconds(chunk_end_ms),
        );
        let retention_days_clamped = retention_days.clamp(1, 365);
        let retention_dt = now + ChronoDuration::days(retention_days_clamped);
        let version = u64::try_from(now_ms.max(1)).unwrap_or(1);

        let chunk_url = scrub_replay_url(&env.url);
        let mut chunk_routes: Vec<String> = Vec::new();
        for route in &env.routes {
            let scrubbed = scrub_replay_url(route);
            if !scrubbed.is_empty() && chunk_routes.last().map(String::as_str) != Some(&scrubbed) {
                chunk_routes.push(scrubbed);
            }
        }
        if !chunk_url.is_empty() && chunk_routes.last().map(String::as_str) != Some(&chunk_url) {
            chunk_routes.push(chunk_url.clone());
        }

        let created_at_str = now.format("%Y-%m-%d %H:%M:%S").to_string();
        let retention_str = retention_dt.format("%Y-%m-%d %H:%M:%S").to_string();
        let session_start_str = session_start_dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
        let chunk_start_str = chunk_start_dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
        let chunk_end_str = chunk_end_dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string();

        // 4. Write the REAL RumSessionChunkV1 row matching schema.sql column-for-column.
        let mut cm = Map::new();
        cm.insert("_id".into(), json!(Uuid::new_v4().to_string()));
        cm.insert("createdAt".into(), json!(created_at_str));
        cm.insert("projectId".into(), json!(project_id));
        cm.insert("sessionId".into(), json!(env.session_id));
        cm.insert("tabId".into(), json!(env.tab_id));
        cm.insert(
            "chunkIndex".into(),
            json!(i32::try_from(env.chunk_index).unwrap_or(i32::MAX)),
        );
        cm.insert("version".into(), json!(version));
        cm.insert("rumApplicationId".into(), json!(rum_application_id));
        cm.insert("primaryEntityId".into(), json!(rum_application_id));
        cm.insert("primaryEntityType".into(), json!("RealUserMonitor"));
        cm.insert("sessionStartTime".into(), json!(session_start_str));
        cm.insert(
            "chunkStartOffsetMs".into(),
            json!(i32::try_from(env.chunk_start_offset_ms).unwrap_or(i32::MAX)),
        );
        cm.insert(
            "chunkEndOffsetMs".into(),
            json!(i32::try_from(env.chunk_end_offset_ms).unwrap_or(i32::MAX)),
        );
        cm.insert("chunkStartTime".into(), json!(chunk_start_str));
        cm.insert("chunkEndTime".into(), json!(chunk_end_str));
        cm.insert(
            "eventCount".into(),
            json!(i32::try_from(env.event_count).unwrap_or(i32::MAX)),
        );
        cm.insert("hasFullSnapshot".into(), json!(env.has_full_snapshot));
        cm.insert("isFinal".into(), json!(env.is_final));
        cm.insert("isPinnedCopy".into(), json!(false));
        cm.insert("snapshotPartIndex".into(), json!(env.snapshot_part_index));
        cm.insert("snapshotPartTotal".into(), json!(env.snapshot_part_total));
        cm.insert("recorderKind".into(), json!(env.recorder_kind));
        cm.insert("payloadEncoding".into(), json!("identity"));
        cm.insert("schemaVersion".into(), json!(env.schema_version.min(255)));
        cm.insert("payload".into(), json!(scrubbed_payload_text));
        cm.insert("payloadBytes".into(), json!(env.payload_bytes as u64));
        cm.insert("errorCount".into(), json!(env.signals.error_count));
        cm.insert("rageClickCount".into(), json!(env.signals.rage_click_count));
        cm.insert("deadClickCount".into(), json!(env.signals.dead_click_count));
        cm.insert(
            "errorClickCount".into(),
            json!(env.signals.error_click_count),
        );
        cm.insert(
            "refreshRageCount".into(),
            json!(env.signals.refresh_rage_count),
        );
        cm.insert("routeCount".into(), json!(env.signals.route_count));
        cm.insert("clickCount".into(), json!(env.signals.click_count));
        cm.insert(
            "customEventCount".into(),
            json!(env.signals.custom_event_count),
        );
        cm.insert(
            "customSignalCount".into(),
            json!(env.signals.custom_signal_count),
        );
        cm.insert(
            "customSignalFrustrationCount".into(),
            json!(env.signals.custom_signal_frustration_count),
        );
        cm.insert("url".into(), json!(chunk_url));
        cm.insert("routes".into(), json!(chunk_routes));
        cm.insert(
            "customSignalNames".into(),
            json!(env.signals.custom_signal_names),
        );
        cm.insert("retentionDate".into(), json!(retention_str));
        let chunk_row = Value::Object(cm);
        write_ch_rows(
            self.ingest_buffer.as_ref(),
            "RumSessionChunkV1",
            &[chunk_row],
        )
        .await
        .map_err(|e| format!("chunk metadata write failed: {e}"))?;

        // 5. Update monotonic SessionHeaderCarry and write provisional RumSessionV1 header row.
        // The session's tags as the project's rules leave them, before they reach the carry
        // or a row (#11458).
        let scrubbed_tags = env
            .meta
            .as_ref()
            .map(|meta| scrub_replay_tags(&meta.tags, scrub));
        let header_row = self.build_and_update_provisional_header(
            project_id,
            rum_application_id,
            scrubbed_tags.as_ref(),
            capture_user_identity,
            sample_percentage,
            encryption_secret,
            country_code,
            env,
            &chunk_url,
            &chunk_routes,
            session_start_dt,
            client_reported_dt,
            clock_skew_ms,
            &created_at_str,
            &retention_str,
            version,
        );
        write_ch_rows(self.ingest_buffer.as_ref(), "RumSessionV1", &[header_row])
            .await
            .map_err(|e| format!("session header write failed: {e}"))?;

        Ok(Some(StoredChunkRecord {
            project_id: project_id.to_string(),
            session_id: env.session_id.clone(),
            tab_id: env.tab_id.clone(),
            chunk_index: env.chunk_index,
            payload_encoding: "identity".to_string(),
            payload_bytes: env.payload_bytes,
            blob_key,
            legacy_payload_base64,
        }))
    }

    /// Runs the project's rules over `events` off the request's thread, with the session's form
    /// fields (#11563): whether the walk read the whole chunk.
    async fn scrub_with_rules(
        &self,
        events: &mut Vec<Value>,
        rules: &Arc<Vec<CompiledScrubRule>>,
        scrub: ReplayScrubRules<'_>,
        form_key: &str,
    ) -> bool {
        let mut fields = self
            .memo
            .lock()
            .rule_form_fields
            .remove(form_key)
            .unwrap_or_default();
        let rules = Arc::clone(rules);
        let project_id = scrub.project_id.to_string();
        let rum_application_id = scrub.rum_application_id.to_string();
        let secret = scrub.secret.to_string();
        let mut owned = std::mem::take(events);
        let walked = tokio::task::spawn_blocking(move || {
            let rules = ReplayScrubRules {
                rules: &rules,
                project_id: &project_id,
                rum_application_id: &rum_application_id,
                secret: &secret,
            };
            let result = scrub_replay_events(&mut owned, rules, &mut fields);
            (owned, fields, result)
        })
        .await;
        let Ok((walked_events, fields, result)) = walked else {
            return false;
        };
        *events = walked_events;
        let mut guard = self.memo.lock();
        if guard.rule_form_fields.len() >= MAX_IN_PROCESS_SESSIONS {
            guard.rule_form_fields.clear();
        }
        guard.rule_form_fields.insert(form_key.to_string(), fields);
        result.is_complete
    }

    #[allow(clippy::too_many_arguments)]
    fn build_and_update_provisional_header(
        &self,
        project_id: &str,
        rum_application_id: &str,
        scrubbed_tags: Option<&BTreeMap<String, String>>,
        capture_user_identity: bool,
        sample_percentage: f64,
        encryption_secret: &str,
        country_code: &str,
        env: &SessionReplayChunkEnvelope,
        chunk_url: &str,
        chunk_routes: &[String],
        session_start_dt: DateTime<Utc>,
        client_reported_dt: DateTime<Utc>,
        clock_skew_ms: i64,
        created_at_str: &str,
        retention_str: &str,
        version: u64,
    ) -> Value {
        let carry_key = format!("{project_id}:{rum_application_id}:{}", env.session_id);
        let carry = {
            let mut guard = self.memo.lock();
            if guard.carries.len() >= MAX_IN_PROCESS_SESSIONS
                && !guard.carries.contains_key(&carry_key)
            {
                guard.carries.clear();
            }
            let c = guard.carries.entry(carry_key).or_default();
            if c.session_start.is_none() {
                c.session_start = Some(session_start_dt);
            }
            c.chunk_count = c.chunk_count.saturating_add(1);
            c.max_chunk_index = c
                .max_chunk_index
                .max(i32::try_from(env.chunk_index).unwrap_or(i32::MAX));
            c.event_count = c.event_count.saturating_add(i64::from(env.event_count));
            c.payload_bytes = c
                .payload_bytes
                .saturating_add(i64::try_from(env.payload_bytes).unwrap_or(0));
            c.error_count = c.error_count.saturating_add(env.signals.error_count);
            c.rage_click_count = c
                .rage_click_count
                .saturating_add(env.signals.rage_click_count);
            c.dead_click_count = c
                .dead_click_count
                .saturating_add(env.signals.dead_click_count);
            c.error_click_count = c
                .error_click_count
                .saturating_add(env.signals.error_click_count);
            c.refresh_rage_count = c
                .refresh_rage_count
                .saturating_add(env.signals.refresh_rage_count);
            c.click_count = c.click_count.saturating_add(env.signals.click_count);
            c.custom_event_count = c
                .custom_event_count
                .saturating_add(env.signals.custom_event_count);
            c.custom_signal_count = c
                .custom_signal_count
                .saturating_add(env.signals.custom_signal_count);
            c.custom_signal_frustration_count = c
                .custom_signal_frustration_count
                .saturating_add(env.signals.custom_signal_frustration_count);
            for name in &env.signals.custom_signal_names {
                if c.custom_signal_names.len() < MAX_CUSTOM_SIGNAL_NAMES
                    && !c.custom_signal_names.contains(name)
                {
                    c.custom_signal_names.push(name.clone());
                }
            }
            c.chunk_end_offset_ms = c.chunk_end_offset_ms.max(env.chunk_end_offset_ms);
            for route in chunk_routes {
                if c.routes.len() < PROVISIONAL_HEADER_MAX_ROUTES && !c.routes.contains(route) {
                    c.routes.push(route.clone());
                }
            }
            c.page_count = (c.routes.len() as i32).max(c.page_count).max(1);
            for tid in &env.trace_ids {
                if c.trace_ids.len() < PROVISIONAL_HEADER_MAX_TRACE_IDS
                    && !c.trace_ids.contains(tid)
                {
                    c.trace_ids.push(tid.clone());
                }
            }
            for notice in &env.fidelity_notices {
                if c.fidelity_notices.len() < 32 && !c.fidelity_notices.contains(notice) {
                    c.fidelity_notices.push(notice.clone());
                }
            }
            if env.has_full_snapshot {
                let idx = i32::try_from(env.chunk_index).unwrap_or(i32::MAX);
                if !c.full_snapshot_chunk_indexes.contains(&idx) {
                    c.full_snapshot_chunk_indexes.push(idx);
                    c.full_snapshot_chunk_indexes.sort_unstable();
                }
            }
            if !env.capabilities.is_empty() {
                c.capabilities = env.capabilities.clone();
            }
            if !chunk_url.is_empty() {
                c.exit_url = chunk_url.to_string();
            }
            if c.trigger_reason.is_empty()
                || (c.trigger_reason == "sampled" && env.trigger_reason != "sampled")
            {
                c.trigger_reason = env.trigger_reason.clone();
            }

            if let Some(ref meta) = env.meta {
                if c.entry_url.is_empty() && !meta.entry_url.is_empty() {
                    c.entry_url = scrub_replay_url(&meta.entry_url);
                }
                if !meta.browser_name.is_empty() {
                    c.browser_name = meta.browser_name.clone();
                }
                if !meta.browser_version.is_empty() {
                    c.browser_version = meta.browser_version.clone();
                }
                if !meta.os_name.is_empty() {
                    c.os_name = meta.os_name.clone();
                }
                if !meta.device_type.is_empty() {
                    c.device_type = meta.device_type.clone();
                }
                if meta.viewport_width > 0 {
                    c.viewport_width = meta.viewport_width;
                }
                if meta.viewport_height > 0 {
                    c.viewport_height = meta.viewport_height;
                }
                if let Some(ref ver) = meta.app_version {
                    c.app_version = ver.clone();
                }
                if let Some(ref vid) = meta.visitor_id {
                    c.visitor_id = vid.clone();
                }
                if !meta.tags.is_empty() {
                    c.tags = scrubbed_tags.cloned().unwrap_or_else(|| meta.tags.clone());
                }
                if capture_user_identity {
                    if let Some(ref user_ref) = meta.identified_user_ref {
                        if is_usable_user_ref(user_ref) {
                            let key =
                                derive_identified_user_key(encryption_secret, project_id, user_ref);
                            let label: String =
                                user_ref.trim().chars().take(MAX_USER_REF_LEN).collect();
                            let same_person = c.identified_user_key == key;
                            c.identified_user_key = key;
                            c.identified_user_label = label;
                            if !meta.identified_user_traits.is_empty() {
                                c.identified_user_traits = meta.identified_user_traits.clone();
                            } else if !same_person {
                                c.identified_user_traits.clear();
                            }
                        }
                    } else if !meta.identified_user_traits.is_empty()
                        && !c.identified_user_key.is_empty()
                    {
                        c.identified_user_traits = meta.identified_user_traits.clone();
                    }
                }
            }
            if c.entry_url.is_empty() {
                c.entry_url = c
                    .routes
                    .first()
                    .cloned()
                    .unwrap_or_else(|| chunk_url.to_string());
            }
            if c.exit_url.is_empty() {
                c.exit_url = c.entry_url.clone();
            }
            c.clone()
        };

        let start_dt = carry.session_start.unwrap_or(session_start_dt);
        let duration_ms = i64::try_from(carry.chunk_end_offset_ms).unwrap_or(0);
        let end_dt = later(start_dt, ChronoDuration::try_milliseconds(duration_ms));
        let mut attributes = Map::new();
        if !carry.capabilities.is_empty() {
            if let Ok(caps_json) = serde_json::to_string(&carry.capabilities) {
                attributes.insert(
                    "recorder.capabilities".to_string(),
                    Value::String(caps_json),
                );
            }
        }
        let attribute_keys: Vec<String> = attributes.keys().cloned().collect();

        let mut hm = Map::new();
        hm.insert("_id".into(), json!(Uuid::new_v4().to_string()));
        hm.insert("createdAt".into(), json!(created_at_str));
        hm.insert("projectId".into(), json!(project_id));
        hm.insert("rumApplicationId".into(), json!(rum_application_id));
        hm.insert("primaryEntityId".into(), json!(rum_application_id));
        hm.insert("primaryEntityType".into(), json!("RealUserMonitor"));
        hm.insert(
            "startTime".into(),
            json!(start_dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string()),
        );
        hm.insert("sessionId".into(), json!(env.session_id));
        hm.insert("version".into(), json!(version));
        hm.insert("isFinalized".into(), json!(false));
        hm.insert("sealedReason".into(), json!(""));
        hm.insert(
            "endTime".into(),
            json!(end_dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string()),
        );
        hm.insert(
            "clientReportedStartTime".into(),
            json!(client_reported_dt
                .format("%Y-%m-%d %H:%M:%S%.9f")
                .to_string()),
        );
        hm.insert("durationMs".into(), json!(duration_ms));
        hm.insert("chunkCount".into(), json!(carry.chunk_count));
        hm.insert("maxChunkIndex".into(), json!(carry.max_chunk_index));
        hm.insert("missingChunkCount".into(), json!(0));
        hm.insert("eventCount".into(), json!(carry.event_count));
        hm.insert("payloadBytes".into(), json!(carry.payload_bytes));
        hm.insert("viewportWidth".into(), json!(carry.viewport_width));
        hm.insert("viewportHeight".into(), json!(carry.viewport_height));
        hm.insert("clockSkewMs".into(), json!(clock_skew_ms));
        hm.insert("firstErrorOffsetMs".into(), json!(0));
        hm.insert("activeMs".into(), json!(0));
        hm.insert("errorCount".into(), json!(carry.error_count));
        hm.insert("rageClickCount".into(), json!(carry.rage_click_count));
        hm.insert("deadClickCount".into(), json!(carry.dead_click_count));
        hm.insert("errorClickCount".into(), json!(carry.error_click_count));
        hm.insert("refreshRageCount".into(), json!(carry.refresh_rage_count));
        hm.insert("pageCount".into(), json!(carry.page_count));
        hm.insert("clickCount".into(), json!(carry.click_count));
        hm.insert("customEventCount".into(), json!(carry.custom_event_count));
        hm.insert("customSignalCount".into(), json!(carry.custom_signal_count));
        hm.insert(
            "customSignalFrustrationCount".into(),
            json!(carry.custom_signal_frustration_count),
        );
        hm.insert("hasError".into(), json!(carry.error_count > 0));
        hm.insert("triggerReason".into(), json!(carry.trigger_reason));
        hm.insert(
            "samplePercentageAtCapture".into(),
            json!(sample_percentage.clamp(0.0, 100.0)),
        );
        hm.insert("entryUrl".into(), json!(carry.entry_url));
        hm.insert("exitUrl".into(), json!(carry.exit_url));
        hm.insert("routes".into(), json!(carry.routes));
        hm.insert("customSignalNames".into(), json!(carry.custom_signal_names));
        hm.insert("browserName".into(), json!(carry.browser_name));
        hm.insert("browserVersion".into(), json!(carry.browser_version));
        hm.insert("osName".into(), json!(carry.os_name));
        hm.insert("deviceType".into(), json!(carry.device_type));
        hm.insert("maskingMode".into(), json!(env.masking_mode));
        hm.insert("consentState".into(), json!(env.consent_state));
        hm.insert("recorderKind".into(), json!(env.recorder_kind));
        hm.insert("recorderVersion".into(), json!(env.recorder_version));
        hm.insert("rrwebVersion".into(), json!(env.rrweb_version));
        hm.insert("appVersion".into(), json!(carry.app_version));
        hm.insert("countryCode".into(), json!(country_code));
        hm.insert("identifiedUserKey".into(), json!(carry.identified_user_key));
        hm.insert(
            "identifiedUserLabel".into(),
            json!(carry.identified_user_label),
        );
        hm.insert(
            "identifiedUserTraits".into(),
            json!(carry.identified_user_traits),
        );
        hm.insert("visitorId".into(), json!(carry.visitor_id));
        hm.insert("tags".into(), json!(carry.tags));
        hm.insert("traceIds".into(), json!(carry.trace_ids));
        hm.insert("exceptionFingerprints".into(), json!(Vec::<String>::new()));
        hm.insert("fidelityNotices".into(), json!(carry.fidelity_notices));
        hm.insert(
            "fullSnapshotChunkIndexes".into(),
            json!(carry.full_snapshot_chunk_indexes),
        );
        hm.insert("schemaVersion".into(), json!(env.schema_version.min(255)));
        hm.insert("wireVersion".into(), json!(env.v.min(255)));
        hm.insert("isLegalHold".into(), json!(false));
        hm.insert("isPinnedCopy".into(), json!(false));
        hm.insert("attributes".into(), Value::Object(attributes));
        hm.insert("attributeKeys".into(), json!(attribute_keys));
        hm.insert("entityKeys".into(), json!(Vec::<String>::new()));
        hm.insert("retentionDate".into(), json!(retention_str));
        Value::Object(hm)
    }

    /// Charges a request to its project's chunks this minute and bytes today,
    /// and to its application's bytes this month where it has a budget of its
    /// own (`SessionReplayRateLimiter.consumeChunk`), before anything is
    /// stored: the answer to one a limit refuses. Without the counters no
    /// limit can be kept, so the recorder is told to try again.
    #[allow(clippy::too_many_arguments)]
    async fn consume_chunk_limits(
        &self,
        valkey: Option<&dyn ReplayValkey>,
        project_id: &str,
        policy: &SessionReplayGatePolicy,
        chunk_count: i64,
        bytes: i64,
        max_daily_bytes: i64,
        now: DateTime<Utc>,
    ) -> Result<(), GateDecision> {
        let mut counters = vec![
            ReplayCounter {
                key: format!(
                    "{CHUNK_RATE_KEY_PREFIX}{project_id}:{}",
                    now.timestamp().div_euclid(60)
                ),
                amount: chunk_count,
                seconds: CHUNK_RATE_TTL_SECONDS,
                most: self.max_chunks_per_minute,
                is_budget: false,
            },
            ReplayCounter {
                key: daily_project_byte_key(project_id, now),
                amount: bytes,
                seconds: DAILY_BYTE_BUDGET_TTL_SECONDS,
                most: max_daily_bytes,
                is_budget: true,
            },
        ];
        if let Some(monthly_gb) = policy.monthly_budget_in_gb.filter(|gb| *gb > 0.0) {
            counters.push(ReplayCounter {
                key: monthly_application_byte_key(project_id, &policy.rum_application_id, now),
                amount: bytes,
                seconds: MONTHLY_BYTE_BUDGET_TTL_SECONDS,
                most: (monthly_gb * 1024.0 * 1024.0 * 1024.0).floor() as i64,
                is_budget: true,
            });
        }
        let throttled = |outcome, reason, seconds| GateDecision {
            outcome,
            directive: "throttle",
            config_epoch: policy.config_epoch,
            retry_after_seconds: Some(seconds),
            reason,
            policy: Some(Arc::new(policy.clone())),
            policy_refusal: None,
        };
        let charged = match valkey {
            Some(valkey) => valkey.charge(&counters).await,
            None => Err(ChargeError {
                place: 0,
                error: "there is no Valkey".to_string(),
            }),
        };
        match charged {
            Ok(None) => Ok(()),
            Ok(Some(0)) => {
                // The rest of the minute, and a few seconds more, not the same
                // for all: every recorder would come back on the minute.
                let rest = u64::try_from(60 - now.timestamp().rem_euclid(60)).unwrap_or(60);
                let spread = rand::random::<u64>() % 15;
                Err(throttled(
                    GateOutcome::RateLimited,
                    "rate-limited",
                    rest + spread,
                ))
            }
            Ok(Some(place)) => Err(GateDecision::stop(
                if place == 1 {
                    BUDGET_EXHAUSTED_DISABLED_REASON
                } else {
                    "app-monthly-budget-exhausted"
                },
                Some(Arc::new(policy.clone())),
            )),
            Err(err) => {
                tracing::warn!(
                    "SessionReplayRateLimiter: could not charge the replay counters of project {project_id}: {err}"
                );
                Err(throttled(
                    GateOutcome::StorageUnavailable,
                    if err.place == 0 {
                        "rate-counter-unavailable"
                    } else {
                        "budget-counter-unavailable"
                    },
                    30,
                ))
            }
        }
    }

    /// Reads chunk payload bytes transparently from `ou-blob`, falling back to
    /// legacy inline ClickHouse base64 payloads if `blob_key` is absent or missing.
    pub async fn read_chunk_payload(
        &self,
        record: &StoredChunkRecord,
    ) -> Result<Vec<u8>, BlobError> {
        if let Some(ref key) = record.blob_key {
            if !key.is_empty() {
                match self.blob_store.get(key).await {
                    Ok(bytes) => return Ok(bytes.to_vec()),
                    Err(BlobError::NotFound(_)) if record.legacy_payload_base64.is_some() => {}
                    Err(err) => return Err(err),
                }
            }
        }

        if let Some(ref b64) = record.legacy_payload_base64 {
            let decoded = BASE64_STD
                .decode(b64.trim())
                .map_err(|e| BlobError::Storage(format!("invalid legacy base64 payload: {e}")))?;
            return Ok(decoded);
        }

        Err(BlobError::NotFound(session_replay_blob_key(
            &record.project_id,
            &record.session_id,
            &record.tab_id,
            record.chunk_index,
        )))
    }
}

// ============================================================================
// 3. Settings, State & Axum Router
// ============================================================================

/// A project's daily replay bytes when the instance sets none
/// (`DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`).
pub const DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY: i64 = 1024 * 1024 * 1024;
/// How long a product analytics batch's id is remembered when the instance
/// sets nothing else (`DEFAULT_PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS`).
pub const DEFAULT_PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS: u64 = 10 * 60;
/// The header a recorder names its user by (`SESSION_REPLAY_USER_REF_HEADER`).
pub const SESSION_REPLAY_USER_REF_HEADER: &str = "x-oneuptime-user-ref";
/// A config a browser may keep (`SESSION_REPLAY_CONFIG_CACHE_CONTROL`).
pub const SESSION_REPLAY_CONFIG_CACHE_CONTROL: &str = "private, max-age=60";
/// A config no one keeps (`SESSION_REPLAY_CONFIG_NO_STORE`).
pub const SESSION_REPLAY_CONFIG_NO_STORE: &str = "no-store";
/// The config's pause for a spent budget (`SESSION_REPLAY_BUDGET_EXHAUSTED_DISABLED_REASON`).
const BUDGET_EXHAUSTED_DISABLED_REASON: &str = "budget-exhausted";
/// A session's seal hint: project and session follow (`SEAL_HINT_KEY_PREFIX`).
/// The finalizers read the reason the gate cut a session off for there.
pub const SEAL_HINT_KEY_PREFIX: &str = "replay:seal:";
/// How long a session's sidecar keys are kept (`SESSION_SIDECAR_TTL_SECONDS`).
const SESSION_SIDECAR_TTL_SECONDS: u64 = 6 * 60 * 60;
/// JavaScript's largest exact integer: a setting past it is not taken.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// The instance's session replay settings, as Node's App reads them
/// (`FeatureSet/Telemetry/Config.ts`, `DISABLE_TELEMETRY_INGESTION`).
#[derive(Clone)]
pub struct SessionReplaySettings {
    /// `DISABLE_TELEMETRY_INGESTION`: chunks are answered `200 {}` and dropped.
    pub telemetry_ingestion_disabled: bool,
    /// `SESSION_REPLAY_INGEST_ENABLED`: whether this instance takes replays.
    pub ingest_enabled: bool,
    /// `SESSION_REPLAY_ENABLED_BY_DEFAULT`: whether this instance offers
    /// replay at all.
    pub enabled_by_default: bool,
    /// `SESSION_REPLAY_DEBUG`: whether recorders are told to say what they do.
    pub debug: bool,
    /// `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`.
    pub max_bytes_per_project_per_day: i64,
    /// `ENCRYPTION_SECRET`: what targets' keys are signed with.
    pub encryption_secret: String,
    /// `SESSION_REPLAY_TRUSTED_GEO_HEADER`: the one request header, lowercased,
    /// whose two-letter country code a session is recorded from (a CDN's
    /// `cf-ipcountry`); none records no country.
    pub trusted_geo_header: Option<String>,
    /// `PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS`: how long a product
    /// analytics batch's id is remembered, so a batch whose answer its
    /// recorder lost is filed once.
    pub product_analytics_batch_claim_ttl_seconds: u64,
}

impl std::fmt::Debug for SessionReplaySettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionReplaySettings")
            .field(
                "telemetry_ingestion_disabled",
                &self.telemetry_ingestion_disabled,
            )
            .field("ingest_enabled", &self.ingest_enabled)
            .field("enabled_by_default", &self.enabled_by_default)
            .field("debug", &self.debug)
            .field(
                "max_bytes_per_project_per_day",
                &self.max_bytes_per_project_per_day,
            )
            .field("trusted_geo_header", &self.trusted_geo_header)
            .field(
                "product_analytics_batch_claim_ttl_seconds",
                &self.product_analytics_batch_claim_ttl_seconds,
            )
            .finish_non_exhaustive()
    }
}

impl Default for SessionReplaySettings {
    /// Node's defaults: ingest on, replay not offered, no debug, 1 GiB a
    /// project a day, no secret, and a batch remembered 10 minutes.
    fn default() -> Self {
        Self {
            telemetry_ingestion_disabled: false,
            ingest_enabled: true,
            enabled_by_default: false,
            debug: false,
            max_bytes_per_project_per_day: DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY,
            encryption_secret: String::new(),
            trusted_geo_header: None,
            product_analytics_batch_claim_ttl_seconds:
                DEFAULT_PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS,
        }
    }
}

impl SessionReplaySettings {
    /// The settings `env` gives, with Node's defaults and its warnings for
    /// values it does not take; targets signed with `encryption_secret`.
    pub fn from_env(
        env: &EnvSource,
        encryption_secret: &str,
        warnings: &mut Vec<ConfigWarning>,
    ) -> Self {
        Self {
            telemetry_ingestion_disabled: env.parse_switch(
                "DISABLE_TELEMETRY_INGESTION",
                false,
                false,
                warnings,
            ),
            ingest_enabled: env.parse_switch(
                "SESSION_REPLAY_INGEST_ENABLED",
                true,
                false,
                warnings,
            ),
            enabled_by_default: env.parse_switch(
                "SESSION_REPLAY_ENABLED_BY_DEFAULT",
                false,
                false,
                warnings,
            ),
            debug: env.parse_switch("SESSION_REPLAY_DEBUG", false, false, warnings),
            max_bytes_per_project_per_day: env.parse_int(
                "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
                DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY,
                Some(1),
                Some(MAX_SAFE_INTEGER),
                warnings,
            ),
            encryption_secret: encryption_secret.to_string(),
            trusted_geo_header: env
                .get_non_empty("SESSION_REPLAY_TRUSTED_GEO_HEADER")
                .map(|header| header.to_ascii_lowercase()),
            // A whole number of seconds of 1 or more (Node's
            // `getProductAnalyticsBatchClaimTtlSeconds`).
            product_analytics_batch_claim_ttl_seconds: u64::try_from(
                env.parse_int(
                    "PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS",
                    i64::try_from(DEFAULT_PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS)
                        .unwrap_or(i64::MAX),
                    Some(1),
                    None,
                    warnings,
                ),
            )
            .unwrap_or(DEFAULT_PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS),
        }
    }
}

/// The visitor's country as the trusted proxy's header `trusted_header`
/// says it (Node's `readCountryCode`): its value, trimmed and in capitals,
/// when it is two letters and not Cloudflare's `XX` (unknown) or `T1` (Tor);
/// else empty, as it is without a header named.
pub fn trusted_country_code(headers: &HeaderMap, trusted_header: Option<&str>) -> String {
    let Some(name) = trusted_header.filter(|name| !name.is_empty()) else {
        return String::new();
    };
    let value = headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().to_ascii_uppercase())
        .unwrap_or_default();
    let is_country = value.len() == 2 && value.bytes().all(|b| b.is_ascii_uppercase());
    if is_country && value != "XX" && value != "T1" {
        value
    } else {
        String::new()
    }
}

/// Shared state for Session Replay HTTP routes.
#[derive(Debug, Clone)]
pub struct SessionReplayState {
    /// Telemetry key lookup store.
    pub key_store: Arc<dyn TelemetryKeyStore>,
    /// Chunk storage (`ou-blob` + ClickHouse metadata buffer).
    pub chunk_storage: SessionReplayChunkStorage,
    /// The applications' policies.
    pub gate: Arc<SessionReplayGate>,
    /// Where an application seen alive is recorded.
    pub liveness: Arc<dyn ApplicationLiveness>,
    /// The shared Valkey: byte counters and targets. None without Valkey.
    pub valkey: Option<Arc<dyn ReplayValkey>>,
    /// The recorder build served.
    pub artifacts: Arc<RecorderArtifacts>,
    /// The instance's settings.
    pub settings: Arc<SessionReplaySettings>,
    /// What is written to the metric store of the applications.
    pub rum_metrics: Arc<RumMetrics>,
    /// Where the projects' log scrub rules are read, which every recording is run through
    /// before it is kept (`SessionReplayScrubService`). None: no rules are read.
    pub scrub_rules: Option<ReplayScrubRuleSource>,
}

/// Where the projects' log scrub rules are read for the recordings.
#[derive(Clone)]
pub struct ReplayScrubRuleSource(pub Arc<dyn ScrubRuleStore>);

impl std::fmt::Debug for ReplayScrubRuleSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReplayScrubRuleSource")
    }
}

impl SessionReplayState {
    /// The routes' state: keys checked in `key_store`, chunks kept in
    /// `chunk_storage`, policies read through `gate`, applications seen
    /// alive written to `liveness`, counters and targets read in `valkey`,
    /// the recorder in `artifacts`, under `settings`.
    ///
    /// `ou-app` builds it from its datastores:
    /// `SessionReplayGate::new(Arc::new(PgSessionReplayPolicySource::new(pool)),
    /// valkey, clock)`, `RumApplicationLiveness::new(pool, valkey, clock)`,
    /// `ValkeyReplay::new(cache.client().clone())`,
    /// `RecorderArtifacts::new(DEFAULT_RECORDER_PUBLIC_DIR)` and
    /// `SessionReplaySettings::from_env(env, encryption_secret, warnings)`.
    pub fn new(
        key_store: Arc<dyn TelemetryKeyStore>,
        chunk_storage: SessionReplayChunkStorage,
        gate: SessionReplayGate,
        liveness: Arc<dyn ApplicationLiveness>,
        valkey: Option<Arc<dyn ReplayValkey>>,
        artifacts: RecorderArtifacts,
        settings: SessionReplaySettings,
    ) -> Self {
        let metric_store = IngestRumMetricStore::new(chunk_storage.ingest_buffer.clone(), None);
        Self {
            key_store,
            chunk_storage,
            gate: Arc::new(gate),
            liveness,
            valkey,
            artifacts: Arc::new(artifacts),
            settings: Arc::new(settings),
            rum_metrics: Arc::new(RumMetrics::new(Arc::new(metric_store))),
            scrub_rules: None,
        }
    }

    /// The same routes, running every recording through the projects' log scrub rules read in
    /// `scrub_rules` before it is kept.
    pub fn with_scrub_rules(self, scrub_rules: Arc<dyn ScrubRuleStore>) -> Self {
        Self {
            scrub_rules: Some(ReplayScrubRuleSource(scrub_rules)),
            ..self
        }
    }

    /// The project's log scrub rules for the application `rum_application_id`, compiled
    /// (`SessionReplayScrubService.loadRules`): none without a store. A failure to read them is
    /// handed back, never taken as no rules - a recording of a real person is not kept unscrubbed
    /// because PostgreSQL was briefly unreachable.
    async fn replay_scrub_rules(
        &self,
        project_id: &str,
        rum_application_id: &str,
    ) -> Result<Arc<Vec<CompiledScrubRule>>, ScrubRulesUnreadableError> {
        let Some(ReplayScrubRuleSource(store)) = self.scrub_rules.as_ref() else {
            return Ok(Arc::new(Vec::new()));
        };
        let rules = LogScrubRuleService::load_compiled(store.as_ref(), project_id).await?;
        Ok(Arc::new(replay_scrub_rules(rules, rum_application_id)))
    }

    /// The same routes, the applications' metrics written through
    /// `rum_metrics`, whose minutes the server writes as they end
    /// ([`RumMetrics::run`]).
    pub fn with_rum_metrics(self, rum_metrics: Arc<RumMetrics>) -> Self {
        Self {
            rum_metrics,
            ..self
        }
    }

    /// The routes over in-memory policies, liveness and Valkey, with Node's
    /// default settings, and the recorder where the image puts it; the
    /// policies and liveness are returned to be filled and read.
    pub fn in_memory(
        key_store: Arc<dyn TelemetryKeyStore>,
        chunk_storage: SessionReplayChunkStorage,
    ) -> (
        Self,
        Arc<InMemorySessionReplayPolicySource>,
        Arc<InMemoryApplicationLiveness>,
    ) {
        let policies = Arc::new(InMemorySessionReplayPolicySource::new());
        let liveness = Arc::new(InMemoryApplicationLiveness::new());
        let state = Self::new(
            key_store,
            chunk_storage,
            SessionReplayGate::new(policies.clone(), None, Arc::new(SystemClock)),
            liveness.clone(),
            Some(Arc::new(InMemoryReplayValkey::default())),
            RecorderArtifacts::new(DEFAULT_RECORDER_PUBLIC_DIR),
            SessionReplaySettings::default(),
        );
        (state, policies, liveness)
    }

    /// Records the application seen alive, without waiting for the write
    /// (`markApplicationAlive`).
    fn mark_application_alive(&self, rum_application_id: &str) {
        let liveness = self.liveness.clone();
        let id = rum_application_id.to_string();
        tokio::spawn(async move {
            if let Err(err) = liveness.update_last_seen(&id).await {
                let message = format!(
                    "Could not refresh RUM application liveness from session replay: {err}"
                );
                tracing::warn!("{message}");
            }
        });
    }
}

/// Builds the Axum router mounting Session Replay routes under `["/telemetry", "/"]`.
pub fn router(state: SessionReplayState) -> Router {
    let prefixed = Router::new()
        .route("/session-replay/v1/chunk", post(session_replay_chunk))
        .route("/session-replay/v1/events", post(product_analytics_events))
        .route("/session-replay/v1/config", get(session_replay_config))
        .route("/session-replay/v1/validate", get(session_replay_validate))
        .route(
            "/session-replay/v1/recorder.js",
            get(session_replay_loader_js),
        )
        .route(
            "/session-replay/latest/{filename}",
            get(session_replay_latest_asset),
        )
        .with_state(state.clone());

    Router::new()
        .nest("/telemetry", prefixed.clone())
        .merge(prefixed)
        .layer(axum::middleware::from_fn_with_state(
            state.key_store,
            stamp_key_use,
        ))
        .layer(axum::middleware::from_fn(capture_request_id))
        .layer(axum::middleware::from_fn_with_state(
            session_replay_ingest_route as IngestRoutes,
            ingest_metrics_middleware,
        ))
}

/// Product analytics events are counted in the telemetry ingestion metrics as Node counted them
/// (`ingestMetricsMiddleware("events", SessionReplay)`). A replay chunk is counted by its route
/// itself, by the replay's own outcomes ([`record_replay_answer`]).
fn session_replay_ingest_route(method: &axum::http::Method, path: &str) -> Option<IngestRoute> {
    if method != axum::http::Method::POST {
        return None;
    }
    route_ending(
        path,
        &[(
            "/session-replay/v1/events",
            IngestRoute::new("events", TelemetryIngestSurface::SessionReplay.as_slug()),
        )],
    )
}

/// The route a replay chunk is counted under.
fn replay_chunk_route() -> IngestRoute {
    IngestRoute::new(
        "session-replay",
        TelemetryIngestSurface::SessionReplay.as_slug(),
    )
}

/// Why a chunk request was answered as it was, for its metrics (Node's
/// `res.locals.replayGateReason` and `replayGateReasonDetail`): the gate's reason, or the code
/// of the refusal, and which "not enabled" switch it was.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReplayGateReason {
    reason: String,
    detail: Option<&'static str>,
}

/// A replay chunk request's outcome, by the replay's own vocabulary: 202 `accepted`, 204
/// `refused` (the gate chose not to record it: no failure, and no stored chunk either), 4xx
/// `rejected`, 5xx `error`, and anything else `other`.
fn replay_outcome(status: StatusCode) -> &'static str {
    match status.as_u16() {
        202 => "accepted",
        204 => "refused",
        400..=499 => "rejected",
        500..=599 => "error",
        _ => "other",
    }
}

/// Counts one chunk request, answered with `response`, as Node's replay metrics counted it:
/// by outcome, with the gate's reason and the switch that refused it.
fn record_replay_answer(response: &Response, started: Instant) {
    let found = response.extensions().get::<ReplayGateReason>();
    let mut more: Vec<(&str, &str)> = Vec::new();
    if let Some(found) = found.filter(|found| !found.reason.is_empty()) {
        more.push(("reason", found.reason.as_str()));
    }
    if let Some(detail) = found.and_then(|found| found.detail) {
        more.push(("reason.detail", detail));
    }
    telemetry_ingest::record_answer(
        replay_chunk_route(),
        replay_outcome(response.status()),
        started.elapsed().as_secs_f64() * 1000.0,
        &more,
    );
}

/// Counts a chunk taken in and then dropped, with why (`SessionReplayIngestService.recordDrop`).
fn record_replay_drop(reason: &str) {
    telemetry_ingest::REQUEST_COUNT.add(
        1.0,
        &[
            ("telemetry.signal", "session-replay"),
            ("outcome", "dropped"),
            ("drop.reason", reason),
        ],
    );
}

/// `response` with why it was given, for its metrics.
fn with_gate_reason(
    mut response: Response,
    reason: &str,
    detail: Option<&'static str>,
) -> Response {
    response.extensions_mut().insert(ReplayGateReason {
        reason: reason.to_string(),
        detail,
    });
    response
}

// ============================================================================
// 4. The Chunk Route
// ============================================================================

/// What the chunk gate decided (`SessionReplayGateOutcome`).
#[derive(Clone, Copy)]
enum GateOutcome {
    Accepted,
    Stop,
    Refused,
    OriginRefused,
    RateLimited,
    StorageUnavailable,
}

/// The chunk gate's decision (`SessionReplayGateDecision`).
#[derive(Clone)]
struct GateDecision {
    outcome: GateOutcome,
    directive: &'static str,
    config_epoch: i64,
    retry_after_seconds: Option<u64>,
    reason: &'static str,
    policy: Option<Arc<SessionReplayGatePolicy>>,
    /// Which switch refused replay, when it is not enabled (`policyRefusal`).
    policy_refusal: Option<&'static str>,
}

impl GateDecision {
    fn stop(reason: &'static str, policy: Option<Arc<SessionReplayGatePolicy>>) -> Self {
        Self {
            outcome: GateOutcome::Stop,
            directive: "stop",
            config_epoch: policy.as_ref().map_or(0, |p| p.config_epoch),
            retry_after_seconds: None,
            reason,
            policy,
            policy_refusal: None,
        }
    }
}

/// The frames a chunk request is judged by (`SessionReplayGateInput`).
struct GateInput<'a> {
    project_id: &'a str,
    app_identifier: &'a str,
    origin: Option<String>,
    session_ids: Vec<&'a str>,
    trigger_reasons: Vec<&'a str>,
    consent_states: Vec<&'a str>,
    max_chunk_index: u32,
    over_cap_chunk_count: usize,
}

/// Node's `decideChunkRequest`, before its rate and budget limits: whether
/// this instance and the application take the chunks, from where, and of
/// which sessions.
async fn decide_chunk_request(state: &SessionReplayState, input: &GateInput<'_>) -> GateDecision {
    let settings = &state.settings;
    if !settings.ingest_enabled {
        return GateDecision::stop("ingest-disabled", None);
    }
    if !settings.enabled_by_default {
        return GateDecision::stop("instance-not-offering-replay", None);
    }
    let resolution = match state
        .gate
        .resolve_policy(input.project_id, input.app_identifier)
        .await
    {
        Ok(resolution) => resolution,
        Err(err) => {
            tracing::error!("SessionReplayIngestService: policy lookup failed: {err}");
            return GateDecision {
                outcome: GateOutcome::StorageUnavailable,
                directive: "throttle",
                config_epoch: 0,
                retry_after_seconds: Some(30),
                reason: "policy-unavailable",
                policy: None,
                policy_refusal: None,
            };
        }
    };
    let Some(policy) = resolution.policy else {
        return GateDecision {
            policy_refusal: Some(
                resolution
                    .refusal
                    .unwrap_or(SessionReplayPolicyRefusal::ApplicationUnknown)
                    .as_str(),
            ),
            ..GateDecision::stop("not-enabled", None)
        };
    };
    if !is_origin_allowed(&policy, input.origin.as_deref()) {
        return GateDecision {
            outcome: GateOutcome::OriginRefused,
            ..GateDecision::stop("origin-not-allowed", Some(policy))
        };
    }
    if input.max_chunk_index >= MAX_SESSION_REPLAY_CHUNKS_PER_SESSION {
        return GateDecision::stop("session-chunk-cap", Some(policy));
    }
    if policy.consent_mode == "RequireExplicit" && !input.consent_states.contains(&"Granted") {
        return GateDecision {
            outcome: GateOutcome::Refused,
            directive: "continue",
            ..GateDecision::stop("consent-required", Some(policy))
        };
    }
    let sample_triggered = input
        .trigger_reasons
        .iter()
        .all(|reason| *reason == "sampled");
    if !input.session_ids.is_empty()
        && sample_triggered
        && policy.sample_percentage < 100.0
        && !input
            .session_ids
            .iter()
            .any(|session_id| is_sampled(session_id, policy.sample_percentage))
    {
        return GateDecision::stop("not-sampled", Some(policy));
    }
    if input.over_cap_chunk_count > 0 {
        return GateDecision {
            outcome: GateOutcome::Accepted,
            ..GateDecision::stop("session-chunk-cap", Some(policy))
        };
    }
    GateDecision {
        outcome: GateOutcome::Accepted,
        directive: "continue",
        ..GateDecision::stop("accepted", Some(policy))
    }
}

/// A chunk request's answer (`sendChunkDirective`): a 204's in headers,
/// any other's in a body.
fn send_chunk_directive(status: StatusCode, decision: &GateDecision) -> Response {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ChunkResponse<'a> {
        directive: &'a str,
        config_epoch: i64,
        reason: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        retry_after_seconds: Option<u64>,
    }
    let mut response = if status == StatusCode::NO_CONTENT {
        let mut response = StatusCode::NO_CONTENT.into_response();
        let headers = response.headers_mut();
        headers.insert(
            "x-oneuptime-replay-directive",
            HeaderValue::from_static(decision.directive),
        );
        headers.insert(
            "x-oneuptime-replay-config-epoch",
            HeaderValue::from(decision.config_epoch),
        );
        headers.insert(
            "x-oneuptime-replay-reason",
            HeaderValue::from_static(decision.reason),
        );
        response
    } else {
        (
            status,
            Json(ChunkResponse {
                directive: decision.directive,
                config_epoch: decision.config_epoch,
                reason: decision.reason,
                retry_after_seconds: decision.retry_after_seconds,
            }),
        )
            .into_response()
    };
    if let Some(retry_after) = decision.retry_after_seconds {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(retry_after));
    }
    with_gate_reason(response, decision.reason, decision.policy_refusal)
}

/// A chunk request too big to take (`rejectTooLarge`).
fn payload_too_large(bytes: u64) -> Response {
    (
        StatusCode::PAYLOAD_TOO_LARGE,
        Json(json!({
            "error": "payload-too-large",
            "message": format!(
                "A session replay chunk request may not exceed {MAX_SESSION_REPLAY_CHUNK_BYTES} bytes. Received at least {bytes}."
            ),
        })),
    )
        .into_response()
}

/// The chunk request's body, read only once its key was taken
/// (`SessionReplayRequestMiddleware.parseBody`): refused by its declared
/// length, or as soon as more arrives than a request may carry.
async fn read_replay_body(headers: &HeaderMap, mut body: Body) -> Result<Vec<u8>, Response> {
    let cap = MAX_SESSION_REPLAY_CHUNK_BYTES as u64;
    if let Some(declared) = header_str(headers, "content-length").and_then(parse_int_prefix) {
        if declared > cap {
            drain_in_background(body);
            return Err(payload_too_large(declared));
        }
    }
    let mut received: Vec<u8> = Vec::new();
    while let Some(frame) = body.frame().await {
        let Ok(frame) = frame else {
            // A request that broke off goes to Node's error handler; its
            // client is not there to read the answer.
            return Err(StatusCode::BAD_REQUEST.into_response());
        };
        if let Ok(data) = frame.into_data() {
            received.extend_from_slice(&data);
            if received.len() as u64 > cap {
                drain_in_background(body);
                return Err(payload_too_large(received.len() as u64));
            }
        }
    }
    Ok(received)
}

/// How long the rest of a refused body is read for: as long as Node's
/// server waits for a request (`requestTimeout`).
const REFUSED_BODY_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// Cap for draining an unauthenticated refused body in O(1) memory: slightly
/// above Nginx's 4 MiB `client_max_body_size` so upstream keep-alive writes
/// finish cleanly and the proxy forwards the `401` rather than turning a TCP
/// reset into `502 Bad Gateway`, while still bounding unauthenticated I/O.
const UNAUTH_REFUSED_BODY_DRAIN_LIMIT: usize = 5 * 1024 * 1024;

/// Maximum time spent draining an unauthenticated refused body.
const UNAUTH_REFUSED_BODY_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Reads what is left of a refused body and drops it, as Node's
/// `req.resume()` does once its 413 is sent: the connection stays usable,
/// and the recorder reads the 413 rather than a reset it would retry.
fn drain_in_background(mut body: Body) {
    tokio::spawn(async move {
        let drain = async { while let Some(Ok(_)) = body.frame().await {} };
        let _ = tokio::time::timeout(REFUSED_BODY_DRAIN_TIMEOUT, drain).await;
    });
}

/// Drops up to `max_bytes` of an early-refused body in O(1) memory without
/// buffering so reverse proxies (Nginx) finishing a large `writev()` read the
/// HTTP `401`/`200` status instead of hitting TCP RST (`502 Bad Gateway`).
fn drain_in_background_bounded(mut body: Body, max_bytes: usize) {
    tokio::spawn(async move {
        let drain = async {
            let mut drained: usize = 0;
            while let Some(Ok(frame)) = body.frame().await {
                if let Some(data) = frame.data_ref() {
                    drained = drained.saturating_add(data.len());
                    if drained >= max_bytes {
                        break;
                    }
                }
            }
        };
        let _ = tokio::time::timeout(UNAUTH_REFUSED_BODY_DRAIN_TIMEOUT, drain).await;
    });
}

/// `parseInt(value, 10)` of a length: its leading digits, when it has any.
fn parse_int_prefix(value: &str) -> Option<u64> {
    let trimmed = ou_config::js::trim(value);
    let digits: String = trimmed
        .strip_prefix('+')
        .unwrap_or(trimmed)
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    (!digits.is_empty()).then(|| digits.parse::<u64>().unwrap_or(u64::MAX))
}

/// A recorder's request past what every one is held to: its key, checked
/// before its body is read. Without one, the answer it gets.
pub(crate) async fn admit_recorder(
    state: &SessionReplayState,
    headers: &HeaderMap,
    body: Body,
) -> Result<(TelemetryKeyPolicy, Vec<u8>), Box<Response>> {
    if state.settings.telemetry_ingestion_disabled {
        drain_in_background_bounded(body, UNAUTH_REFUSED_BODY_DRAIN_LIMIT);
        return Err(Box::new(ingestion_disabled_ok_response()));
    }
    let token = read_oneuptime_token(headers);
    let key = match authenticate_telemetry_token(
        state.key_store.as_ref(),
        headers,
        token.as_deref(),
        TelemetryIngestSurface::SessionReplay,
    )
    .await
    {
        Ok(key) => key,
        Err(refusal) => {
            drain_in_background_bounded(body, UNAUTH_REFUSED_BODY_DRAIN_LIMIT);
            return Err(Box::new(refusal.into_response()));
        }
    };
    let body = read_replay_body(headers, body).await.map_err(Box::new)?;
    Ok((key, body))
}

async fn session_replay_chunk(
    State(state): State<SessionReplayState>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let (key_policy, body) = match admit_recorder(&state, &headers, body).await {
        Ok(admitted) => admitted,
        Err(response) => return *response,
    };
    // Counted from here, as Node mounted the replay's metrics after the key check and the body
    // read: the payload as it came, and the answer by the replay's own outcomes.
    let started = Instant::now();
    telemetry_ingest::record_payload(replay_chunk_route(), body.len() as u64);
    let response = answer_chunk(&state, &headers, key_policy, body).await;
    record_replay_answer(&response, started);
    response
}

/// The answer to a chunk request a recorder was admitted with (`body`, as read).
async fn answer_chunk(
    state: &SessionReplayState,
    headers: &HeaderMap,
    key_policy: TelemetryKeyPolicy,
    body: Vec<u8>,
) -> Response {
    let received_at = Utc::now();

    let (app_id, recorder_kind) = match read_replay_headers(headers) {
        Ok(read) => read,
        Err((error, message)) => return deterministic_rejection(error, &message),
    };

    let parsed = match SessionReplayEnvelopeParser::parse(&body, app_id) {
        Ok(ok) => ok,
        // One chunk too big, or placed past any session: the next is fine.
        Err(err) if err.error.status_code() == StatusCode::UNPROCESSABLE_ENTITY => {
            let response = (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({ "error": err.error.as_code(), "message": err.message })),
            )
                .into_response();
            return with_gate_reason(response, err.error.as_code(), None);
        }
        Err(err) => return deterministic_rejection(err.error.as_code(), &err.message),
    };

    // Every frame is the recorder the key check admitted: a request let in
    // as one trust boundary is never stored as the other.
    if parsed
        .frames
        .iter()
        .any(|frame| frame.envelope.recorder_kind != recorder_kind)
    {
        return deterministic_rejection(
            "recorder-kind-mismatch",
            &format!(
                "Every replay frame recorderKind must match the {HEADER_SESSION_REPLAY_RECORDER_KIND} request header ({recorder_kind})."
            ),
        );
    }

    // Frames past a session's last chunk are not kept; a request of only
    // those is judged by them.
    let (staged, over_cap): (Vec<_>, Vec<_>) = parsed
        .frames
        .iter()
        .partition(|frame| frame.envelope.chunk_index < MAX_SESSION_REPLAY_CHUNKS_PER_SESSION);
    let gated = if staged.is_empty() {
        &over_cap
    } else {
        &staged
    };
    let mut session_ids: Vec<&str> = Vec::new();
    for frame in gated {
        if !session_ids.contains(&frame.envelope.session_id.as_str()) {
            session_ids.push(&frame.envelope.session_id);
        }
    }
    // Node falls back to the Origin header when no origin was resolved;
    // one is resolved whenever there is an Origin header.
    let origin = resolve_telemetry_client_origin(
        headers,
        TelemetryIngestSurface::SessionReplay,
        key_policy.key_type != KeyType::Server,
    );
    let decision = decide_chunk_request(
        state,
        &GateInput {
            project_id: &key_policy.project_id,
            app_identifier: app_id,
            origin,
            session_ids,
            trigger_reasons: gated
                .iter()
                .map(|f| f.envelope.trigger_reason.as_str())
                .collect(),
            consent_states: gated
                .iter()
                .map(|f| f.envelope.consent_state.as_str())
                .collect(),
            max_chunk_index: gated
                .iter()
                .map(|f| f.envelope.chunk_index)
                .max()
                .unwrap_or(0),
            over_cap_chunk_count: over_cap.len(),
        },
    )
    .await;

    // An accepted decision always holds its application's policy.
    let accepted = match (decision.outcome, &decision.policy) {
        (GateOutcome::Accepted, Some(policy)) => policy.clone(),
        (GateOutcome::OriginRefused, _) => {
            return send_chunk_directive(StatusCode::FORBIDDEN, &decision)
        }
        (GateOutcome::RateLimited, _) => {
            return send_chunk_directive(StatusCode::TOO_MANY_REQUESTS, &decision)
        }
        (GateOutcome::StorageUnavailable, _) => {
            return send_chunk_directive(StatusCode::SERVICE_UNAVAILABLE, &decision)
        }
        _ => return send_chunk_directive(StatusCode::NO_CONTENT, &decision),
    };

    // Enforce 20k chunks/min rate limit (429) and project daily / app monthly byte budgets (204 stop).
    let staged_chunk_count = i64::try_from(staged.len()).unwrap_or(0);
    let staged_payload_bytes: i64 = staged
        .iter()
        .map(|f| i64::try_from(f.envelope.payload_bytes).unwrap_or(0))
        .fold(0i64, i64::saturating_add);
    if staged_chunk_count > 0 {
        if let Err(limit_decision) = state
            .chunk_storage
            .consume_chunk_limits(
                state.valkey.as_deref(),
                &key_policy.project_id,
                &accepted,
                staged_chunk_count,
                staged_payload_bytes,
                state.settings.max_bytes_per_project_per_day,
                Utc::now(),
            )
            .await
        {
            // A session cut off by a byte budget is sealed "budget" by the
            // finalizer, which cannot see budgets: leave it a hint. Best effort.
            if matches!(
                limit_decision.reason,
                BUDGET_EXHAUSTED_DISABLED_REASON | "app-monthly-budget-exhausted"
            ) {
                if let Some(valkey) = state.valkey.as_deref() {
                    let mut hinted: Vec<&str> = Vec::new();
                    for frame in &staged {
                        let session_id = frame.envelope.session_id.as_str();
                        if session_id.is_empty() || hinted.contains(&session_id) {
                            continue;
                        }
                        hinted.push(session_id);
                        let key = format!(
                            "{SEAL_HINT_KEY_PREFIX}{}:{session_id}",
                            key_policy.project_id
                        );
                        if let Err(err) = valkey
                            .set_if_absent(&key, "budget", SESSION_SIDECAR_TTL_SECONDS)
                            .await
                        {
                            tracing::warn!(
                                "SessionReplayIngestService: could not record the budget seal hint for project {}: {err}",
                                key_policy.project_id
                            );
                        }
                    }
                }
            }
            return match limit_decision.outcome {
                GateOutcome::RateLimited => {
                    send_chunk_directive(StatusCode::TOO_MANY_REQUESTS, &limit_decision)
                }
                GateOutcome::StorageUnavailable => {
                    send_chunk_directive(StatusCode::SERVICE_UNAVAILABLE, &limit_decision)
                }
                _ => send_chunk_directive(StatusCode::NO_CONTENT, &limit_decision),
            };
        }
    }

    let country_code = trusted_country_code(headers, state.settings.trusted_geo_header.as_deref());
    // The project's scrub rules for the application, read once for the request: rules that
    // cannot be read keep every chunk unwritten, and the recorder sends them again.
    let Ok(scrub_rules) = state
        .replay_scrub_rules(&key_policy.project_id, &accepted.rum_application_id)
        .await
    else {
        return send_chunk_directive(
            StatusCode::SERVICE_UNAVAILABLE,
            &GateDecision {
                outcome: GateOutcome::StorageUnavailable,
                directive: "throttle",
                retry_after_seconds: Some(30),
                reason: "staging-failed",
                ..decision.clone()
            },
        );
    };
    for frame in &staged {
        // A chunk of a session erasure took is dropped, never written: it
        // would bring part of an erased recording back (`isSessionErased`).
        if let Some(valkey) = state.valkey.as_deref() {
            match is_session_erased(valkey, &key_policy.project_id, &frame.envelope.session_id)
                .await
            {
                Ok(false) => {}
                Ok(true) => {
                    record_replay_drop("session-erased");
                    continue;
                }
                Err(_) => {
                    return send_chunk_directive(
                        StatusCode::SERVICE_UNAVAILABLE,
                        &GateDecision {
                            outcome: GateOutcome::StorageUnavailable,
                            directive: "throttle",
                            retry_after_seconds: Some(30),
                            reason: "staging-failed",
                            ..decision.clone()
                        },
                    );
                }
            }
        }
        let stored = state
            .chunk_storage
            .store_frame_scrubbed(
                &key_policy.project_id,
                &accepted,
                &state.settings.encryption_secret,
                &country_code,
                &scrub_rules,
                frame,
            )
            .await;
        // A chunk the rules could not read whole is dropped, and counts nothing.
        if matches!(stored, Ok(None)) {
            record_replay_drop("scrub-incomplete");
            continue;
        }
        if stored.is_err() {
            return send_chunk_directive(
                StatusCode::SERVICE_UNAVAILABLE,
                &GateDecision {
                    outcome: GateOutcome::StorageUnavailable,
                    directive: "throttle",
                    retry_after_seconds: Some(30),
                    reason: "staging-failed",
                    ..decision.clone()
                },
            );
        }
        // Only now that it is stored: a chunk sent again counts nothing twice.
        count_signals(state, &accepted, &frame.envelope, received_at).await;
    }

    state.mark_application_alive(&accepted.rum_application_id);
    send_chunk_directive(StatusCode::ACCEPTED, &decision)
}

/// Counts the session in each of the application's own signals the chunk
/// names that it had not counted yet (`SessionReplaySignalMetrics.countChunk`):
/// once a signal, whatever its chunks and tabs, in the minute the chunk
/// arrived. The session's counted signals are a set in Valkey; when that
/// cannot be read nothing is counted, since a gap in the series only resolves
/// its alerts, and a session counted for every chunk would open them.
async fn count_signals(
    state: &SessionReplayState,
    policy: &SessionReplayGatePolicy,
    envelope: &SessionReplayChunkEnvelope,
    received_at: DateTime<Utc>,
) {
    let mut names: Vec<&str> = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    for name in &envelope.signals.custom_signal_names {
        let key = name.to_lowercase();
        if !keys.contains(&key) {
            names.push(name);
            keys.push(key);
        }
    }
    let Some(valkey) = state.valkey.as_deref().filter(|_| !keys.is_empty()) else {
        return;
    };
    let set = format!(
        "{COUNTED_SIGNALS_KEY_PREFIX}{}:{}",
        policy.project_id, envelope.session_id
    );
    let is_new = match valkey
        .add_members(&set, &keys, COUNTED_SIGNALS_TTL_SECONDS)
        .await
    {
        Ok(is_new) => is_new,
        Err(error) => {
            tracing::warn!(%error, "could not read which signals session {} has counted", envelope.session_id);
            return;
        }
    };
    let application = Application {
        project_id: policy.project_id.clone(),
        id: policy.rum_application_id.clone(),
    };
    let counted: Vec<Counted> = names
        .into_iter()
        .zip(&keys)
        .zip(is_new)
        .filter(|(_, is_new)| *is_new)
        .map(|((name, key), _)| {
            let id = policy.custom_signal_ids.get(key).cloned();
            let attributes = [
                (SIGNAL_NAME_ATTRIBUTE, Some(name.to_string())),
                (SIGNAL_ID_ATTRIBUTE, id),
            ];
            Counted::new(
                &application,
                SIGNAL_SESSIONS,
                attributes
                    .into_iter()
                    .filter_map(|(attribute, value)| Some((attribute, value?))),
                received_at,
            )
        })
        .collect();
    state.rum_metrics.count(counted).await;
}

// ============================================================================
// 5. The Config and Validate Routes
// ============================================================================

/// A number as JavaScript writes it in JSON: a whole one without a point.
fn js_json_number<S: serde::Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

/// What product analytics a recorder runs.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProductAnalyticsConfig<'a> {
    enabled: bool,
    user_property_keys: &'a [String],
}

/// The config of a recorder told to record (`SessionReplayConfigResponse`),
/// its keys in Node's order: its ETag is a digest of these bytes.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EnabledConfig<'a> {
    enabled: bool,
    recorder_version: &'a str,
    masking_mode: &'a str,
    capture_trigger: &'a str,
    consent_mode: &'a str,
    #[serde(serialize_with = "js_json_number")]
    sample_percentage: f64,
    mask_selectors: &'a [String],
    block_selectors: &'a [String],
    url_allowlist: [&'a str; 0],
    ignore_error_patterns: &'a [String],
    trace_propagation_origins: &'a [String],
    same_origin_trace_propagation: bool,
    #[serde(serialize_with = "js_json_number")]
    lcp_budget_ms: f64,
    #[serde(serialize_with = "js_json_number")]
    long_task_budget_ms: f64,
    #[serde(serialize_with = "js_json_number")]
    slow_request_budget_ms: f64,
    is_targeted: bool,
    frustration_signals: &'a FrustrationSignalsConfig,
    product_analytics: ProductAnalyticsConfig<'a>,
    page_rules: &'a SessionReplayPageRules,
    readable_event_property_keys: &'a [String],
    record_canvas: bool,
    capture_user_identity: bool,
    respect_do_not_track: bool,
    config_epoch: i64,
    directive: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    debug: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recorder_integrity: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recorder_artifact_hash: Option<&'a str>,
}

/// The config of a recorder told to stop, and why (`sendDisabledConfig`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DisabledConfig<'a> {
    enabled: bool,
    recorder_version: &'a str,
    masking_mode: &'a str,
    capture_trigger: &'a str,
    consent_mode: &'a str,
    sample_percentage: i64,
    mask_selectors: [&'a str; 0],
    block_selectors: [&'a str; 0],
    url_allowlist: [&'a str; 0],
    ignore_error_patterns: [&'a str; 0],
    trace_propagation_origins: [&'a str; 0],
    same_origin_trace_propagation: bool,
    lcp_budget_ms: i64,
    long_task_budget_ms: i64,
    slow_request_budget_ms: i64,
    is_targeted: bool,
    frustration_signals: FrustrationSignalsConfig,
    record_canvas: bool,
    capture_user_identity: bool,
    respect_do_not_track: bool,
    config_epoch: i64,
    directive: &'a str,
    disabled_reason: &'a str,
    debug: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    disabled_detail: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    budget_resets_at: Option<String>,
}

impl<'a> DisabledConfig<'a> {
    fn new(recorder_version: &'a str, reason: &'a str, debug: bool) -> Self {
        Self {
            enabled: false,
            recorder_version,
            masking_mode: "MaskAllText",
            capture_trigger: "OnErrorOrFrustration",
            consent_mode: "RequireExplicit",
            sample_percentage: 0,
            mask_selectors: [],
            block_selectors: [],
            url_allowlist: [],
            ignore_error_patterns: [],
            trace_propagation_origins: [],
            same_origin_trace_propagation: false,
            lcp_budget_ms: 0,
            long_task_budget_ms: 0,
            slow_request_budget_ms: 0,
            is_targeted: false,
            frustration_signals: frustration_signals_config(&normalize_frustration_settings(None)),
            record_canvas: false,
            capture_user_identity: false,
            respect_do_not_track: true,
            config_epoch: 0,
            directive: "stop",
            disabled_reason: reason,
            debug,
            disabled_detail: None,
            budget_resets_at: None,
        }
    }
}

/// A spent budget a config is paused for (`SessionReplayBudgetPause`).
struct BudgetPause {
    detail: &'static str,
    resets_at: DateTime<Utc>,
}

/// Whether the project's day or the application's month has used its
/// bytes (`resolveBudgetPause`): counters that cannot be read pause nothing.
async fn resolve_budget_pause(
    state: &SessionReplayState,
    project_id: &str,
    policy: &SessionReplayGatePolicy,
) -> Option<BudgetPause> {
    let now = Utc::now();
    let valkey = state.valkey.as_deref();
    let daily_limit = state.settings.max_bytes_per_project_per_day;
    let used_today = read_byte_counter(valkey, &daily_project_byte_key(project_id, now)).await;
    if used_today.is_some_and(|used| used >= daily_limit) {
        return Some(BudgetPause {
            detail: "project-daily-budget-exhausted",
            resets_at: (now.date_naive() + chrono::Days::new(1))
                .and_time(NaiveTime::MIN)
                .and_utc(),
        });
    }
    let monthly_budget = policy.monthly_budget_in_gb.filter(|gb| *gb > 0.0)?;
    let key = monthly_application_byte_key(project_id, &policy.rum_application_id, now);
    let used_this_month = read_byte_counter(valkey, &key).await?;
    let monthly_limit = (monthly_budget * 1024.0 * 1024.0 * 1024.0).floor();
    if (used_this_month as f64) < monthly_limit {
        return None;
    }
    let next_month = now.year() * 12 + now.month0() as i32 + 1;
    let resets_at = NaiveDate::from_ymd_opt(
        next_month.div_euclid(12),
        next_month.rem_euclid(12) as u32 + 1,
        1,
    )
    .map_or(now, |first| first.and_time(NaiveTime::MIN).and_utc());
    Some(BudgetPause {
        detail: "app-monthly-budget-exhausted",
        resets_at,
    })
}

/// A header's value as Node reads it: its bytes, each a character.
fn latin1_header(headers: &HeaderMap, name: &str) -> String {
    headers
        .get(name)
        .map(|value| value.as_bytes().iter().map(|&b| char::from(b)).collect())
        .unwrap_or_default()
}

/// Whether a target waited for the user the request names
/// (`resolveIsTargeted`), consuming it.
async fn resolve_is_targeted(
    state: &SessionReplayState,
    headers: &HeaderMap,
    project_id: &str,
    app_identifier: &str,
) -> bool {
    let raw = latin1_header(headers, SESSION_REPLAY_USER_REF_HEADER);
    if raw.is_empty() {
        return false;
    }
    let user_ref = decode_uri_component(&raw).unwrap_or(raw);
    consume_target(
        state.valkey.as_deref(),
        &state.settings.encryption_secret,
        project_id,
        app_identifier,
        &user_ref,
    )
    .await
}

/// Whether the request's copy of a config is current (`isETagMatched`).
fn is_etag_matched(headers: &HeaderMap, etag: &str) -> bool {
    let value = latin1_header(headers, "if-none-match");
    let value = ou_config::js::trim(&value);
    if value.is_empty() {
        return false;
    }
    if value == "*" {
        return true;
    }
    let opaque = |tag: &str| -> String {
        let trimmed = ou_config::js::trim(tag);
        match trimmed.strip_prefix("W/") {
            Some(rest) => ou_config::js::trim(rest).to_string(),
            None => trimmed.to_string(),
        }
    };
    let wanted = opaque(etag);
    value.split(',').any(|tag| opaque(tag) == wanted)
}

/// A JSON answer of the config route: never kept, varied by who asks.
fn config_response(status: StatusCode, body: impl Serialize) -> Response {
    let mut response = (status, Json(body)).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::VARY,
        HeaderValue::from_static(SESSION_REPLAY_CONFIG_VARY),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(SESSION_REPLAY_CONFIG_NO_STORE),
    );
    response
}

async fn session_replay_config(
    State(state): State<SessionReplayState>,
    headers: HeaderMap,
) -> Response {
    let token = read_oneuptime_token(&headers);
    let key_policy = match authenticate_telemetry_token(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::SessionReplay,
    )
    .await
    {
        Ok(p) => p,
        Err(refusal) => return refusal.into_response(),
    };
    let project_id = key_policy.project_id.as_str();

    let (app_id, recorder_kind) = match read_replay_headers(&headers) {
        Ok(read) => read,
        Err((error, message)) => {
            return config_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": error, "message": message }),
            )
        }
    };

    let settings = &state.settings;
    let published = if recorder_kind == "dom" {
        state.artifacts.recorder_version()
    } else {
        None
    };
    let recorder_version = published.unwrap_or("");
    let disabled =
        |reason: &'static str| DisabledConfig::new(recorder_version, reason, settings.debug);
    if !settings.ingest_enabled {
        return config_response(StatusCode::OK, disabled("ingest-disabled"));
    }
    if !settings.enabled_by_default {
        return config_response(StatusCode::OK, disabled("disabled-by-default"));
    }
    if recorder_kind == "dom" && published.is_none() {
        return config_response(StatusCode::OK, disabled("recorder-not-built"));
    }

    let resolution = match state.gate.resolve_policy(project_id, app_id).await {
        Ok(resolution) => resolution,
        Err(err) => {
            tracing::error!("Error resolving the session replay config policy: {err}");
            return config_response(StatusCode::OK, disabled("policy-unavailable"));
        }
    };
    let Some(policy) = resolution.policy else {
        let refusal = resolution
            .refusal
            .unwrap_or(SessionReplayPolicyRefusal::ApplicationUnknown);
        return config_response(
            StatusCode::OK,
            DisabledConfig {
                disabled_detail: Some(refusal.as_str()),
                ..disabled("not-enabled-for-application")
            },
        );
    };

    state.mark_application_alive(&policy.rum_application_id);

    if let Some(pause) = resolve_budget_pause(&state, project_id, &policy).await {
        return config_response(
            StatusCode::OK,
            DisabledConfig {
                disabled_detail: Some(pause.detail),
                budget_resets_at: Some(
                    pause.resets_at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
                ),
                ..disabled(BUDGET_EXHAUSTED_DISABLED_REASON)
            },
        );
    }

    let is_targeted = resolve_is_targeted(&state, &headers, project_id, app_id).await;
    let is_dom = recorder_kind == "dom";
    let artifact_hash = if is_dom {
        state.artifacts.recorder_content_hash()
    } else {
        None
    };
    let empty: [String; 0] = [];
    let config = EnabledConfig {
        enabled: true,
        recorder_version,
        masking_mode: policy.masking_mode,
        capture_trigger: policy.capture_trigger,
        consent_mode: policy.consent_mode,
        sample_percentage: policy.sample_percentage,
        mask_selectors: &policy.mask_selectors,
        block_selectors: &policy.block_selectors,
        url_allowlist: [],
        ignore_error_patterns: &policy.ignore_error_patterns,
        trace_propagation_origins: &policy.trace_propagation_origins,
        same_origin_trace_propagation: policy.same_origin_trace_propagation,
        lcp_budget_ms: policy.lcp_budget_ms,
        long_task_budget_ms: policy.long_task_budget_ms,
        slow_request_budget_ms: policy.slow_request_budget_ms,
        is_targeted,
        frustration_signals: &policy.frustration_signals,
        product_analytics: ProductAnalyticsConfig {
            enabled: policy.is_product_analytics_enabled,
            user_property_keys: if policy.capture_user_identity {
                &policy.product_analytics_user_property_keys
            } else {
                &empty
            },
        },
        page_rules: &policy.page_rules,
        readable_event_property_keys: &policy.readable_event_property_keys,
        record_canvas: policy.record_canvas,
        capture_user_identity: policy.capture_user_identity,
        respect_do_not_track: true,
        config_epoch: policy.config_epoch,
        directive: "continue",
        debug: settings.debug.then_some(true),
        recorder_integrity: if is_dom {
            state.artifacts.recorder_integrity()
        } else {
            None
        },
        recorder_artifact_hash: artifact_hash.as_deref(),
    };

    // `getSessionReplayConfigCacheControl`: only a DOM recorder's config,
    // the same for every visitor of the application, may be kept a minute.
    let kept = is_dom
        && latin1_header(&headers, SESSION_REPLAY_USER_REF_HEADER).is_empty()
        && !is_targeted
        && artifact_hash.is_some();
    let mut response = config_response(StatusCode::OK, &config);
    if kept {
        let digest = Sha256::digest(
            serde_json::to_string(&config)
                .unwrap_or_default()
                .as_bytes(),
        );
        let etag = format!("W/\"{}\"", URL_SAFE_NO_PAD.encode(digest));
        let matched = is_etag_matched(&headers, &etag);
        if matched {
            response = StatusCode::NOT_MODIFIED.into_response();
            response.headers_mut().insert(
                header::VARY,
                HeaderValue::from_static(SESSION_REPLAY_CONFIG_VARY),
            );
        }
        let headers = response.headers_mut();
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(SESSION_REPLAY_CONFIG_CACHE_CONTROL),
        );
        // Base64url text in quotes: always a valid header value.
        headers.extend(HeaderValue::from_str(&etag).ok().map(|v| (header::ETAG, v)));
    }
    response
}

/// Node's key-validity probe, mirroring `/otlp/v1/validate`: whether the
/// chunk route would take this key, for an install script or a "Test your
/// installation" panel. The key is held to what the ingest guard holds it
/// to (`TelemetryIngestionKeyGuard.getRefusal`), but not to its origins:
/// the probe is run from curl, CI or a settings page, none of which sends
/// the recorder's Origin. A mobile key is held to the app it is pinned to.
async fn session_replay_validate(
    State(state): State<SessionReplayState>,
    headers: HeaderMap,
) -> Response {
    let refused = |body: Value| (StatusCode::UNAUTHORIZED, Json(body)).into_response();
    let Some(token) = extract_ingestion_token(&headers) else {
        return refused(json!({
            "tokenProvided": false,
            "valid": false,
            "message": "No ingestion token provided. Send it in the x-oneuptime-token header.",
        }));
    };
    let found = match state.key_store.find_key_by_secret(&token).await {
        Ok(found) => found,
        Err(err) => return thrown_refusal(&err),
    };
    let Some(key) = found else {
        return refused(json!({
            "tokenProvided": true,
            "valid": false,
            "message": "This ingestion token is unknown or has been revoked. Create or copy a live key from Project Settings > Telemetry & APM > Ingestion Keys, then update the recorder snippet.",
        }));
    };
    let refusal = if !key.enabled {
        Some(("disabled", DISABLED_INGESTION_KEY_MESSAGE))
    } else if key.expired {
        Some(("expired", EXPIRED_INGESTION_KEY_MESSAGE))
    } else {
        None
    };
    if let Some((reason, message)) = refusal {
        return refused(json!({
            "tokenProvided": true,
            "valid": false,
            "keyType": key.key_type,
            "reason": reason,
            "message": message,
        }));
    }

    let app_id = header_str(&headers, HEADER_SESSION_REPLAY_APP_ID)
        .unwrap_or("")
        .trim();
    if key.key_type == KeyType::Mobile
        && !app_id.is_empty()
        && !is_mobile_key_pinned_to_app(key.pinned_service_name.as_deref(), Some(app_id))
    {
        return refused(json!({
            "tokenProvided": true,
            "valid": false,
            "keyType": key.key_type,
            "reason": "surface-not-allowed-for-mobile-key",
            "message": MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE,
        }));
    }

    let mut is_enabled = false;
    let mut disabled_detail: Option<&'static str> = None;
    if !app_id.is_empty() {
        match state.gate.resolve_policy(&key.project_id, app_id).await {
            Ok(resolution) => {
                is_enabled = resolution.policy.is_some();
                disabled_detail = resolution.refusal.map(SessionReplayPolicyRefusal::as_str);
            }
            Err(err) => {
                let message =
                    format!("Error resolving the session replay policy during validation: {err}");
                tracing::warn!("{message}");
            }
        }
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Valid<'a> {
        token_provided: bool,
        valid: bool,
        project_id: &'a str,
        app_identifier_provided: bool,
        is_session_replay_enabled: bool,
        session_replay_disabled_detail: Option<&'a str>,
        is_ingest_enabled_on_this_instance: bool,
        key_type: KeyType,
        message: &'a str,
    }
    (
        StatusCode::OK,
        Json(Valid {
            token_provided: true,
            valid: true,
            project_id: &key.project_id,
            app_identifier_provided: !app_id.is_empty(),
            is_session_replay_enabled: is_enabled,
            session_replay_disabled_detail: disabled_detail,
            is_ingest_enabled_on_this_instance: state.settings.ingest_enabled,
            key_type: key.key_type,
            message: "Ingestion token is valid.",
        }),
    )
        .into_response()
}

/// A request the recorder should give up on (Node's
/// `sendDeterministicRejection`): 400, with a stop and why.
fn deterministic_rejection(error: &str, message: &str) -> Response {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Rejection<'a> {
        error: &'a str,
        message: &'a str,
        directive: &'a str,
        reason: &'a str,
        config_epoch: i64,
    }
    let response = (
        StatusCode::BAD_REQUEST,
        Json(Rejection {
            error,
            message,
            directive: "stop",
            reason: error,
            // No policy was resolved; 0 is "unknown" to the recorder.
            config_epoch: 0,
        }),
    )
        .into_response();
    with_gate_reason(response, error, None)
}

/// The application and recorder a replay request names, as Node's chunk
/// and config routes read them, or the refusal's code and words.
pub(crate) fn read_replay_headers(
    headers: &HeaderMap,
) -> Result<(&str, &'static str), (&'static str, String)> {
    let app_id = header_str(headers, HEADER_SESSION_REPLAY_APP_ID)
        .unwrap_or("")
        .trim();
    if app_id.is_empty() {
        return Err((
            "missing-app-identifier",
            format!(
                "Send the RUM application identifier in the {HEADER_SESSION_REPLAY_APP_ID} header."
            ),
        ));
    }
    let Some(recorder_kind) = parse_session_replay_recorder_kind(headers) else {
        return Err((
            "unsupported-recorder-kind",
            format!(
                "The {HEADER_SESSION_REPLAY_RECORDER_KIND} header must be omitted, \"dom\", or \"rn-view-tree\"."
            ),
        ));
    };
    if recorder_kind == "rn-view-tree"
        && header_str(headers, HEADER_SESSION_REPLAY_MOBILE_APP_ID)
            .and_then(OriginAllowList::mobile_app_origin)
            .is_none()
    {
        return Err((
            "invalid-mobile-app-identifier",
            format!(
                "Send a valid Android package name or iOS bundle identifier in the {HEADER_SESSION_REPLAY_MOBILE_APP_ID} header."
            ),
        ));
    }
    Ok((app_id, recorder_kind))
}

// ============================================================================
// 6. The Recorder Artifacts
// ============================================================================

async fn session_replay_loader_js(
    State(state): State<SessionReplayState>,
    headers: HeaderMap,
) -> Response {
    match state.artifacts.artifact_file_path("loader.js") {
        Some(path) => send_artifact(&headers, &path, LOADER_CACHE_CONTROL).await,
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn session_replay_latest_asset(
    State(state): State<SessionReplayState>,
    Path(filename): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (path, cache_control) = if filename == "recorder.js" {
        (
            state.artifacts.artifact_file_path("recorder.js"),
            RECORDER_CACHE_CONTROL,
        )
    } else if let Some(hash) = requested_recorder_hash(&filename) {
        (
            state.artifacts.immutable_recorder_path(hash),
            IMMUTABLE_RECORDER_CACHE_CONTROL,
        )
    } else {
        // No route of Node's is named so.
        return StatusCode::NOT_FOUND.into_response();
    };
    match path {
        Some(path) => send_artifact(&headers, &path, cache_control).await,
        None => not_found_no_store(),
    }
}
