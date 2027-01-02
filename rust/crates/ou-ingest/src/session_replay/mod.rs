//! Phase 3.4 (#13718): Session Replay Ingest, Exact Envelope Parser (wire v1 /
//! schema v1), Config/Validate/Recorder Endpoints, and `ou-blob` Large Chunk
//! Offload with Transparent Legacy ClickHouse/Inline Base64 Fallback.
//!
//! The routes answer as Node's `SessionReplayIngest` does: a chunk's key is
//! checked before its body is read, the applications' policies are
//! Node's `RumApplication` rows (`replay_policy`), and the recorder is the
//! BrowserRecorder build the image carries (`replay_artifacts`).

mod events;
mod routes;
mod scrub;
mod session_memory;
mod session_span;
mod storage;

pub(crate) use routes::*;
pub use scrub::*;
pub use storage::*;

pub(super) use crate::auth::{
    authenticate_telemetry_token, ingestion_disabled_ok_response, read_oneuptime_token,
    stamp_key_use, thrown_refusal, AuthRefusal, KeyType, TelemetryIngestSurface,
    TelemetryKeyPolicy, TelemetryKeyStore,
};
pub(super) use crate::product_analytics::product_analytics_events;
#[cfg(any(test, feature = "testkit"))]
pub(super) use crate::replay_artifacts::DEFAULT_RECORDER_PUBLIC_DIR;
pub(super) use crate::replay_artifacts::{
    not_found_no_store, requested_recorder_hash, send_artifact, RecorderArtifacts,
    IMMUTABLE_RECORDER_CACHE_CONTROL, LOADER_CACHE_CONTROL, RECORDER_CACHE_CONTROL,
};
#[cfg(any(test, feature = "testkit"))]
pub(super) use crate::replay_liveness::InMemoryApplicationLiveness;
pub(super) use crate::replay_liveness::{ApplicationLiveness, ReplayMark};
#[cfg(any(test, feature = "testkit"))]
pub(super) use crate::replay_policy::InMemorySessionReplayPolicySource;
pub(super) use crate::replay_policy::{
    frustration_signals_config, is_origin_allowed, is_sampled, normalize_frustration_settings,
    FrustrationSignalsConfig, SessionReplayGate, SessionReplayGatePolicy, SessionReplayPageRules,
    SessionReplayPolicyRefusal,
};
use crate::replay_string_map::{string_map, TAG_LIMITS, TRAIT_LIMITS};
#[cfg(any(test, feature = "testkit"))]
pub(super) use crate::replay_valkey::InMemoryReplayValkey;
pub(super) use crate::replay_valkey::{
    consume_target, daily_project_byte_key, decode_uri_component, is_session_erased,
    is_usable_user_ref, monthly_application_byte_key, read_byte_counter, record_health_drop,
    record_health_refusal, ChargeError, ReplayCounter, ReplayValkey,
    UNRESOLVED_APPLICATION_COUNTER_SCOPE,
};
pub(super) use crate::rum_metrics::{
    Application, Counted, IngestRumMetricStore, RumMetrics, SIGNAL_ID_ATTRIBUTE,
    SIGNAL_NAME_ATTRIBUTE, SIGNAL_SESSIONS,
};
pub(super) use crate::session_replay_scrub::{
    scrub_replay_events, NodeValue, ReplayFormFields, ReplayScrubRules,
};
pub(super) use crate::wire::{
    capture_request_id, gunzip_bounded, header_str, hold_share, json_refusal_with_retry_after,
    write_ch_rows, WireCodecError, NO_ROOM_RETRY_AFTER_SECONDS,
};
pub(super) use axum::body::{Body, Bytes};
pub(super) use axum::extract::{Path, State};
pub(super) use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::routing::{get, post};
pub(super) use axum::{Json, Router};
pub(super) use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD};
pub(super) use base64::Engine as _;
pub(super) use chrono::{
    DateTime, Datelike, Duration as ChronoDuration, NaiveDate, NaiveTime, Utc,
};
pub(super) use hmac::{Hmac, Mac};
pub(super) use http_body_util::BodyExt;
#[cfg(any(test, feature = "testkit"))]
pub(super) use ou_blob::BlobError;
pub(super) use ou_blob::BlobStore;
pub(super) use ou_config::{js_json, ConfigWarning, EnvSource};
pub(super) use ou_db_ch::IngestBuffer;
use ou_model_hooks::rum_application::replay_settings::parse_masking_mode;
pub(super) use ou_runtime::app_metrics::telemetry_ingest::{self, IngestRoute};
pub(super) use ou_runtime::ingest_metrics::{
    ingest_metrics_middleware, route_ending, IngestRoutes,
};
pub(super) use ou_telemetry::auth::{
    extract_ingestion_token, is_browser_key_pinned_to_another_app, is_mobile_key_pinned_to_app,
    parse_session_replay_recorder_kind, resolve_telemetry_client_origin, OriginAllowList,
    BROWSER_KEY_OTHER_APP_MESSAGE, DISABLED_INGESTION_KEY_MESSAGE, EXPIRED_INGESTION_KEY_MESSAGE,
    HEADER_SESSION_REPLAY_APP_ID, HEADER_SESSION_REPLAY_MOBILE_APP_ID,
    HEADER_SESSION_REPLAY_RECORDER_KIND, MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE,
};
pub(super) use ou_telemetry::ingest_refusals::TelemetryIngestRefusalReason;
pub(super) use ou_telemetry::pipelines::{
    replay_scrub_rules, CompiledScrubRule, LogScrubRuleService, ScrubRuleStore,
    ScrubRulesUnreadableError,
};
#[cfg(any(test, feature = "testkit"))]
pub(super) use ou_telemetry::ttl_cache::SystemClock;
pub(super) use ou_telemetry::unpacked::Unpacked;
pub(super) use ou_tz::later;
pub(super) use serde::{Deserialize, Serialize};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sha2::{Digest, Sha256};
pub(super) use std::collections::BTreeMap;
pub(super) use std::sync::Arc;
pub(super) use std::time::Instant;
pub(super) use unicode_normalization::UnicodeNormalization;
pub(super) use url::Url;
pub(super) use uuid::Uuid;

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
/// Maximum aggregate decompressed payload bytes across all frames in one
/// HTTP request (32 MiB, matching Node `MAX_DECOMPRESSED_JOB_BYTES`).
pub const MAX_SESSION_REPLAY_DECOMPRESSED_REQUEST_BYTES: usize = 32 * 1024 * 1024;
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
pub(super) const CHUNK_RATE_TTL_SECONDS: u64 = 120;
/// TTL for per-day project byte counters (seconds).
pub(super) const DAILY_BYTE_BUDGET_TTL_SECONDS: u64 = 2 * 24 * 60 * 60;
/// TTL for per-month application byte counters (seconds).
pub(super) const MONTHLY_BYTE_BUDGET_TTL_SECONDS: u64 = 40 * 24 * 60 * 60;
/// Maximum length of a user reference (`SESSION_REPLAY_MAX_USER_REF_LENGTH`).
pub(super) const MAX_USER_REF_LEN: usize = 512;
/// Maximum routes carried on provisional session headers.
pub(super) const PROVISIONAL_HEADER_MAX_ROUTES: usize = 100;
/// Maximum trace IDs carried on provisional session headers.
pub(super) const PROVISIONAL_HEADER_MAX_TRACE_IDS: usize = 100;
/// The signals a session has counted: project and session follow
/// (`SESSION_REPLAY_SIGNAL_SET_KEY_PREFIX`).
pub(super) const COUNTED_SIGNALS_KEY_PREFIX: &str = "replay:signals:";
/// How long they are kept after the session's last chunk that named one
/// (`SESSION_REPLAY_SIGNAL_SET_TTL_SECONDS`).
pub(super) const COUNTED_SIGNALS_TTL_SECONDS: u64 = 24 * 60 * 60;
/// Maximum custom signal names carried on a session.
pub(super) const MAX_CUSTOM_SIGNAL_NAMES: usize = 32;
/// The most sessions, and pages of sessions, that a server remembers in its own process.
pub(super) const MAX_REMEMBERED_IN_PROCESS: u64 = 4_000;
/// When a session began and until when it is kept: its project, application and id follow
/// (`SESSION_START_KEY_PREFIX`).
pub const SESSION_START_KEY_PREFIX: &str = "replay:session-start:";
/// Default retention days when `store_frame` is invoked without a policy.
#[cfg(any(test, feature = "testkit"))]
pub(super) const FALLBACK_RETENTION_DAYS: i64 = 7;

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
    /// Single frame payload (wire or decompressed), or what its events take once they are read,
    /// exceeded cap (HTTP 422).
    SnapshotTooLarge,
    /// Aggregate decompressed payload across all frames in one request exceeded 32 MiB (HTTP 413).
    PayloadTooLarge,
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
            Self::PayloadTooLarge => "payload-too-large",
            Self::AppIdentifierMismatch => "app-identifier-mismatch",
            Self::ChunkIndexMalformed => "chunk-index-malformed",
            Self::ChunkOffsetOutOfBounds => "chunk-offset-out-of-bounds",
        }
    }

    /// HTTP status code for this parse error (`413` for aggregate decompressed
    /// budget overflow, `422` for per-chunk fidelity caps, `400` otherwise).
    pub fn status_code(self) -> StatusCode {
        match self {
            Self::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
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
    /// Whether the recorder says that it hid the texts of the page itself, all but those that the
    /// page shows with the class `oneuptime-unmask`.
    #[serde(default)]
    pub has_hidden_texts: bool,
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
    /// Already-decompressed payload bytes populated during `SessionReplayEnvelopeParser::parse`
    /// for gzipped frames so downstream storage never decompresses the same frame twice.
    pub decompressed_payload: Option<Vec<u8>>,
    /// Exact uploaded wire length of this frame (envelope JSON line + newline + payload bytes).
    pub wire_bytes: usize,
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
    /// What the events of `frames` take once they are read.
    pub events_bytes: usize,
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
        let mut events_bytes = 0;
        let mut remaining_decompressed_bytes = MAX_SESSION_REPLAY_DECOMPRESSED_REQUEST_BYTES;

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
            let raw_val: Value =
                js_json::from_slice(&body[offset..nl_idx]).map_err(|_| SessionReplayParseErr {
                    error: SessionReplayEnvelopeError::MalformedEnvelope,
                    message: "Frame envelope is not valid JSON.".to_string(),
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
            let decompressed_payload = decode_replay_frame_payload(
                &payload_encoding,
                payload_slice,
                &mut remaining_decompressed_bytes,
            )?;
            events_bytes +=
                count_replay_events(decompressed_payload.as_deref().unwrap_or(payload_slice))?;

            let envelope = build_replay_chunk_envelope(
                obj,
                ReplayChunkEnvelopeHeader {
                    v: wire_v as u32,
                    app_identifier: app_id,
                    session_id,
                    tab_id,
                    chunk_index,
                    payload_encoding,
                    payload_bytes: declared_bytes,
                },
            );

            frames.push(ParsedSessionReplayFrame {
                envelope,
                payload: payload_slice.to_vec(),
                decompressed_payload,
                wire_bytes: payload_end.saturating_sub(offset),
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
            events_bytes,
        })
    }
}

/// What the events of a frame take once they are read. Those of a frame that breaks off are counted
/// too, as they are read until there. One that takes more than is read at once is refused.
fn count_replay_events(payload: &[u8]) -> Result<usize, SessionReplayParseErr> {
    let mut events = Unpacked::decoded();
    let counted = events.json(payload);
    counted
        .map(|()| events.bytes())
        .map_err(|_| SessionReplayParseErr {
            error: SessionReplayEnvelopeError::SnapshotTooLarge,
            message: "The events of a frame take more than is read at once.".to_string(),
        })
}

fn decode_replay_frame_payload(
    payload_encoding: &str,
    payload_slice: &[u8],
    remaining_decompressed_bytes: &mut usize,
) -> Result<Option<Vec<u8>>, SessionReplayParseErr> {
    if payload_encoding == "gzip" && !payload_slice.is_empty() {
        let frame_cap = MAX_SESSION_REPLAY_DECOMPRESSED_BYTES.min(*remaining_decompressed_bytes);
        match gunzip_bounded(payload_slice, frame_cap) {
            Ok(decoded) => {
                *remaining_decompressed_bytes =
                    remaining_decompressed_bytes.saturating_sub(decoded.len());
                Ok(Some(decoded))
            }
            Err(WireCodecError::TooLarge { .. }) => {
                if frame_cap < MAX_SESSION_REPLAY_DECOMPRESSED_BYTES {
                    return Err(SessionReplayParseErr {
                        error: SessionReplayEnvelopeError::PayloadTooLarge,
                        message: format!(
                            "Aggregate decompressed replay request exceeds {MAX_SESSION_REPLAY_DECOMPRESSED_REQUEST_BYTES} bytes."
                        ),
                    });
                }
                Err(SessionReplayParseErr {
                    error: SessionReplayEnvelopeError::SnapshotTooLarge,
                    message: format!(
                        "Decompressed frame exceeds {MAX_SESSION_REPLAY_DECOMPRESSED_BYTES} bytes."
                    ),
                })
            }
            Err(_) => Err(SessionReplayParseErr {
                error: SessionReplayEnvelopeError::MalformedEnvelope,
                message: "Frame gzip payload could not be decompressed.".to_string(),
            }),
        }
    } else {
        if payload_slice.len() > *remaining_decompressed_bytes {
            return Err(SessionReplayParseErr {
                error: SessionReplayEnvelopeError::PayloadTooLarge,
                message: format!(
                    "Aggregate decompressed replay request exceeds {MAX_SESSION_REPLAY_DECOMPRESSED_REQUEST_BYTES} bytes."
                ),
            });
        }
        *remaining_decompressed_bytes =
            remaining_decompressed_bytes.saturating_sub(payload_slice.len());
        Ok(None)
    }
}

struct ReplayChunkEnvelopeHeader {
    v: u32,
    app_identifier: String,
    session_id: String,
    tab_id: String,
    chunk_index: u32,
    payload_encoding: String,
    payload_bytes: usize,
}

fn build_replay_chunk_envelope(
    obj: &Map<String, Value>,
    header: ReplayChunkEnvelopeHeader,
) -> SessionReplayChunkEnvelope {
    let ReplayChunkEnvelopeHeader {
        v,
        app_identifier,
        session_id,
        tab_id,
        chunk_index,
        payload_encoding,
        payload_bytes,
    } = header;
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
        .filter(|reason| matches!(*reason, "error" | "frustration" | "manual" | "performance"))
        .unwrap_or("sampled")
        .to_string();

    let said_mode = obj.get("maskingMode").and_then(Value::as_str);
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

    SessionReplayChunkEnvelope {
        v,
        app_identifier,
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
        payload_bytes,
        url: read_trimmed_str(obj.get("url"), 2048),
        routes: read_string_array(obj.get("routes"), 64, 2048),
        trace_ids: read_string_array(obj.get("traceIds"), 64, 64),
        fidelity_notices: read_string_array(obj.get("fidelityNotices"), 32, 128),
        capabilities: read_string_array(obj.get("capabilities"), 32, 64),
        masking_mode: parse_masking_mode(said_mode).to_string(),
        has_hidden_texts: said_mode == Some("MaskAllText"),
        recorder_version: read_trimmed_str(obj.get("recorderVersion"), 32),
        rrweb_version: read_trimmed_str(obj.get("rrwebVersion"), 32),
        snapshot_part_index,
        snapshot_part_total,
        signals,
        meta,
    }
}

pub(super) fn read_trimmed_str(val: Option<&Value>, max_len: usize) -> String {
    val.and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .chars()
        .take(max_len)
        .collect()
}

pub(super) fn read_string_array(
    val: Option<&Value>,
    max_entries: usize,
    max_len: usize,
) -> Vec<String> {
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

pub(super) fn read_non_neg_i32(val: Option<&Value>) -> i32 {
    val.and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f as i64))
    })
    .map(|n| n.clamp(0, i64::from(i32::MAX)) as i32)
    .unwrap_or(0)
}

/// A visitor's id as a recorder makes one (`SESSION_REPLAY_VISITOR_ID_PATTERN`).
pub(crate) fn is_valid_visitor_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn parse_signal_counts(val: Option<&Value>) -> SessionReplaySignalCounts {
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

pub(super) fn parse_chunk_meta(val: Option<&Value>) -> Option<SessionReplayChunkMeta> {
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
        identified_user_traits: string_map(
            obj.get("identifiedUserTraits"),
            &TRAIT_LIMITS,
            str::to_string,
        ),
        tags: string_map(obj.get("tags"), &TAG_LIMITS, str::to_string),
        app_version,
    })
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
pub(super) const BUDGET_EXHAUSTED_DISABLED_REASON: &str = "budget-exhausted";
/// A session's seal hint: project and session follow (`SEAL_HINT_KEY_PREFIX`).
/// The finalizers read the reason the gate cut a session off for there.
pub const SEAL_HINT_KEY_PREFIX: &str = "replay:seal:";
/// How long a session's sidecar keys are kept (`SESSION_SIDECAR_TTL_SECONDS`).
pub(super) const SESSION_SIDECAR_TTL_SECONDS: u64 = 6 * 60 * 60;
/// JavaScript's largest exact integer: a setting past it is not taken.
pub(super) const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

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
    /// cache, clock)`, `RumApplicationLiveness::new(pool, valkey, clock)`,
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
    pub(super) async fn replay_scrub_rules(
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
    #[cfg(any(test, feature = "testkit"))]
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
    /// (`markApplicationAlive`), and then what came of its chunks (`mark`).
    pub(super) fn mark_application_alive(
        &self,
        rum_application_id: &str,
        mark: Option<ReplayMark>,
    ) {
        let liveness = self.liveness.clone();
        let id = rum_application_id.to_string();
        ou_runtime::requests::spawn(async move {
            if let Err(err) = liveness.update_last_seen(&id).await {
                let message = format!(
                    "Could not refresh RUM application liveness from session replay: {err}"
                );
                tracing::warn!("{message}");
            }
            // After it, not beside it: both write the application's row.
            if let Some(mark) = mark {
                mark_replay(liveness.as_ref(), &id, mark).await;
            }
        });
    }

    /// Records that a chunk of the application was refused for a used-up budget, without waiting
    /// for the write.
    pub(super) fn mark_budget_used_up(&self, rum_application_id: &str) {
        let liveness = self.liveness.clone();
        let id = rum_application_id.to_string();
        tokio::spawn(async move {
            mark_replay(liveness.as_ref(), &id, ReplayMark::BudgetUsedUp).await;
        });
    }
}

async fn mark_replay(liveness: &dyn ApplicationLiveness, id: &str, mark: ReplayMark) {
    if let Err(error) = liveness.mark_replay(id, mark).await {
        tracing::warn!(%error, ?mark, "a RUM application's replay health was not written");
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
        .layer(axum::middleware::from_fn(hold_share))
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
pub(super) fn session_replay_ingest_route(
    method: &axum::http::Method,
    path: &str,
) -> Option<IngestRoute> {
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
pub(super) fn replay_chunk_route() -> IngestRoute {
    IngestRoute::new(
        "session-replay",
        TelemetryIngestSurface::SessionReplay.as_slug(),
    )
}

/// Why a chunk request was answered as it was, for its metrics (Node's
/// `res.locals.replayGateReason` and `replayGateReasonDetail`): the gate's reason, or the code
/// of the refusal, and which "not enabled" switch it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ReplayGateReason {
    pub(super) reason: String,
    pub(super) detail: Option<&'static str>,
}

/// A replay chunk request's outcome, by the replay's own vocabulary: 202 `accepted`, 204
/// `refused` (the gate chose not to record it: no failure, and no stored chunk either), 4xx
/// `rejected`, 5xx `error`, and anything else `other`.
pub(super) fn replay_outcome(status: StatusCode) -> &'static str {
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
pub(super) fn record_replay_answer(response: &Response, started: Instant) {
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
pub(super) fn record_replay_drop(reason: &str) {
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
pub(super) fn with_gate_reason(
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;
    use axum::response::IntoResponse;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write as _;

    fn frame(header: Value, payload: &[u8]) -> Vec<u8> {
        let mut out = header.to_string().into_bytes();
        out.push(b'\n');
        out.extend_from_slice(payload);
        out
    }

    /// The recorders send up to 20 tags and 20 traits, as the guide says: all are kept, as long
    /// as they may be.
    #[test]
    fn a_session_keeps_every_tag_and_trait_a_page_may_give() -> Result<(), String> {
        let full = |key_length: usize, value_length: usize| -> Value {
            let entry = |n: usize| {
                let key = format!("{n:02}{}", "k".repeat(key_length - 2));
                (key, json!("v".repeat(value_length)))
            };
            Value::Object((0..20).map(entry).collect())
        };
        let (tags, traits) = (full(32, 128), full(40, 200));
        let sent = json!({ "tags": tags, "identifiedUserTraits": traits });
        let meta = parse_chunk_meta(Some(&sent)).ok_or("expected meta")?;
        assert_eq!(json!(meta.tags), tags);
        assert_eq!(json!(meta.identified_user_traits), traits);
        Ok(())
    }

    /// Its events are read whole, so what they take is counted before they are. Those of a frame
    /// that breaks off are read as far as it goes.
    #[test]
    fn a_frame_whose_events_take_too_much_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let too_large = Some(SessionReplayEnvelopeError::SnapshotTooLarge);
        for (events, end, refused) in [
            (2, "]", None),
            (2, "", None),
            (2_100_000, "]", too_large),
            (2_100_000, "", too_large),
        ] {
            let events = format!("[{{}}{}{end}", ",{}".repeat(events - 1));
            assert!(events.len() < MAX_SESSION_REPLAY_DECOMPRESSED_BYTES);
            let mut packed = GzEncoder::new(Vec::new(), Compression::fast());
            packed.write_all(events.as_bytes())?;
            let packed = packed.finish()?;
            let header = json!({
                "v": 1, "appIdentifier": "app-1", "sessionId": "s1", "tabId": "t1",
                "chunkIndex": 0, "payloadEncoding": "gzip", "payloadBytes": packed.len()
            });
            let parsed = SessionReplayEnvelopeParser::parse(&frame(header, &packed), "app-1");
            let error = parsed.err().map(|err| err.error);
            assert_eq!(error, refused, "{} bytes, then {end:?}", events.len());
        }
        Ok(())
    }

    #[test]
    fn parser_helpers_caps_and_metrics_cover_all_edge_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. Single gzipped frame > 8 MiB -> SnapshotTooLarge (422)
        let over_8m = vec![b'x'; MAX_SESSION_REPLAY_DECOMPRESSED_BYTES + 1];
        let mut gz_over = GzEncoder::new(Vec::new(), Compression::fast());
        gz_over.write_all(&over_8m)?;
        let gz_over_bytes = gz_over.finish()?;
        let body_big = frame(
            json!({
                "v": 1, "appIdentifier": "app-1", "sessionId": "s1", "tabId": "t1",
                "chunkIndex": 0, "payloadEncoding": "gzip", "payloadBytes": gz_over_bytes.len()
            }),
            &gz_over_bytes,
        );
        let err = SessionReplayEnvelopeParser::parse(&body_big, "app-1")
            .err()
            .ok_or("expected SnapshotTooLarge")?;
        assert_eq!(err.error, SessionReplayEnvelopeError::SnapshotTooLarge);

        // 2. Corrupted gzip frame -> MalformedEnvelope (400)
        let body_bad_gz = frame(
            json!({
                "v": 1, "appIdentifier": "app-1", "sessionId": "s1", "tabId": "t1",
                "chunkIndex": 0, "payloadEncoding": "gzip", "payloadBytes": 8
            }),
            b"not-gzip",
        );
        let err_gz = SessionReplayEnvelopeParser::parse(&body_bad_gz, "app-1")
            .err()
            .ok_or("expected MalformedEnvelope")?;
        assert_eq!(err_gz.error, SessionReplayEnvelopeError::MalformedEnvelope);

        // 3. Mixed gzip + identity aggregate > 32 MiB -> PayloadTooLarge (413):
        //    4 gzipped frames of 8 MiB exact (= 32 MiB) + 1 identity frame ("[]") -> 0 remaining budget!
        let eight_mib = vec![b'a'; MAX_SESSION_REPLAY_DECOMPRESSED_BYTES];
        let mut gz_8m = GzEncoder::new(Vec::new(), Compression::fast());
        gz_8m.write_all(&eight_mib)?;
        let gz_8m_bytes = gz_8m.finish()?;
        let mut mixed_over = Vec::new();
        for idx in 0..4u32 {
            mixed_over.extend_from_slice(&frame(
                json!({
                    "v": 1, "appIdentifier": "app-1", "sessionId": "s1", "tabId": "t1",
                    "chunkIndex": idx, "payloadEncoding": "gzip", "payloadBytes": gz_8m_bytes.len()
                }),
                &gz_8m_bytes,
            ));
        }
        mixed_over.extend_from_slice(&frame(
            json!({
                "v": 1, "appIdentifier": "app-1", "sessionId": "s1", "tabId": "t1",
                "chunkIndex": 4, "payloadEncoding": "identity", "payloadBytes": 2
            }),
            b"[]",
        ));
        let err_agg = SessionReplayEnvelopeParser::parse(&mixed_over, "app-1")
            .err()
            .ok_or("expected PayloadTooLarge")?;
        assert_eq!(err_agg.error, SessionReplayEnvelopeError::PayloadTooLarge);

        // 4. All optional enum variants & meta/signal edge cases
        let rich = frame(
            json!({
                "v": 1, "appIdentifier": "app-1", "sessionId": "s2", "tabId": "t1",
                "chunkIndex": 0, "payloadEncoding": "identity", "payloadBytes": 2,
                "recorderKind": "rn-view-tree",
                "consentState": "Other",
                "triggerReason": "frustration",
                "maskingMode": "MaskInputsOnly",
                "snapshotPart": { "index": 1, "total": 2 },
                "signals": {
                    "errorCount": 2.9,
                    "customSignals": [
                        "not-an-object",
                        { "name": "  ", "count": 1 },
                        { "name": "checkout_drop", "count": 0 },
                        { "name": "checkout_drop", "count": 3, "isFrustration": true },
                        { "name": "checkout_drop", "count": 1, "isFrustration": false }
                    ]
                },
                "meta": {
                    "identifiedUserRef": "user-123",
                    "visitorId": "0123456789abcdef0123456789abcdef",
                    "appVersion": "1.2.3",
                    "tags": { " ": "skip", "num": 42, "flag": true, "null": null, "str": "ok" }
                }
            }),
            b"[]",
        );
        let parsed = SessionReplayEnvelopeParser::parse(&rich, "app-1")
            .map_err(|e| format!("unexpected parse err: {e:?}"))?;
        let env = &parsed.frames[0].envelope;
        assert_eq!(env.recorder_kind, "rn-view-tree");
        assert_eq!(env.consent_state, "Unknown");
        assert_eq!(env.trigger_reason, "frustration");
        assert_eq!(env.masking_mode, "MaskInputsOnly");
        assert_eq!((env.snapshot_part_index, env.snapshot_part_total), (1, 2));
        assert_eq!(env.signals.error_count, 2);
        assert_eq!(env.signals.custom_signal_count, 4);
        assert_eq!(env.signals.custom_signal_frustration_count, 3);
        assert_eq!(env.signals.custom_signal_names, vec!["checkout_drop"]);
        let meta = env.meta.as_ref().ok_or("expected meta")?;
        assert_eq!(meta.app_version.as_deref(), Some("1.2.3"));
        assert_eq!(meta.tags.get("num").map(String::as_str), Some("42"));
        assert_eq!(meta.tags.get("flag").map(String::as_str), Some("true"));

        // Helpers: array cap, non-neg i32, invalid visitor/version, metrics
        assert_eq!(
            read_string_array(Some(&json!(["a", "", "b", "c"])), 2, 16),
            vec!["a", "b"]
        );
        assert_eq!(read_non_neg_i32(Some(&json!(-5))), 0);
        assert_eq!(read_non_neg_i32(Some(&json!(12.7))), 12);
        assert!(parse_chunk_meta(Some(
            &json!({"appVersion": "bad\nver", "visitorId": "short"})
        ))
        .and_then(|m| m.app_version)
        .is_none());
        assert_eq!(replay_outcome(StatusCode::ACCEPTED), "accepted");
        assert_eq!(replay_outcome(StatusCode::NO_CONTENT), "refused");
        assert_eq!(replay_outcome(StatusCode::BAD_REQUEST), "rejected");
        assert_eq!(replay_outcome(StatusCode::INTERNAL_SERVER_ERROR), "error");
        assert_eq!(replay_outcome(StatusCode::FOUND), "other");
        assert!(session_replay_ingest_route(&Method::GET, "/session-replay/v1/events").is_none());
        assert!(session_replay_ingest_route(&Method::POST, "/session-replay/v1/events").is_some());
        let resp = with_gate_reason(
            StatusCode::NO_CONTENT.into_response(),
            "not-enabled",
            Some("project-disabled"),
        );
        record_replay_answer(&resp, Instant::now());
        Ok(())
    }
}
