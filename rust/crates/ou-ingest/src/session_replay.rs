//! Phase 3.4 (#13718): Session Replay Ingest, Exact Envelope Parser (wire v1 /
//! schema v1), Config/Validate/Recorder Endpoints, and `ou-blob` Large Chunk
//! Offload with Transparent Legacy ClickHouse/Inline Base64 Fallback.
//!
//! The routes answer as Node's `SessionReplayIngest` does: a chunk's key is
//! checked before its body is read, the applications' policies are
//! Node's `RumApplication` rows (`replay_policy`), and the recorder is the
//! BrowserRecorder build the image carries (`replay_artifacts`).

use crate::auth::{
    authenticate_telemetry_token, read_oneuptime_token, stamp_key_use, thrown_refusal, KeyType,
    TelemetryIngestSurface, TelemetryKeyStore,
};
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
    consume_target, daily_project_byte_key, decode_uri_component, monthly_application_byte_key,
    read_byte_counter, ReplayValkey,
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
use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, Utc};
use http_body_util::BodyExt;
use ou_blob::{BlobError, BlobStore};
use ou_config::{ConfigWarning, EnvSource};
use ou_db_ch::IngestBuffer;
use ou_telemetry::auth::{
    extract_ingestion_token, is_mobile_key_pinned_to_app, parse_session_replay_recorder_kind,
    resolve_telemetry_client_origin, OriginAllowList, DISABLED_INGESTION_KEY_MESSAGE,
    EXPIRED_INGESTION_KEY_MESSAGE, HEADER_SESSION_REPLAY_APP_ID,
    HEADER_SESSION_REPLAY_MOBILE_APP_ID, HEADER_SESSION_REPLAY_RECORDER_KIND,
    MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE,
};
use ou_telemetry::ttl_cache::SystemClock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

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

// ============================================================================
// 2. `ou-blob` Chunk Offload & Transparent Legacy Fallback Storage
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
    /// `ou-blob` object key (`session-replay/{projectId}/{sessionId}/{chunkIndex}`) when offloaded.
    pub blob_key: Option<String>,
    /// Legacy inline ClickHouse base64 payload (empty when offloaded to `ou-blob`).
    pub legacy_payload_base64: Option<String>,
}

/// Computes the canonical `ou-blob` key for a session replay chunk.
pub fn session_replay_blob_key(project_id: &str, session_id: &str, chunk_index: u32) -> String {
    format!("session-replay/{project_id}/{session_id}/{chunk_index}")
}

/// Manages session replay chunk persistence with `ou-blob` offload and transparent
/// legacy ClickHouse inline base64 readback.
#[derive(Clone)]
pub struct SessionReplayChunkStorage {
    blob_store: BlobStore,
    ingest_buffer: Arc<dyn IngestBuffer>,
    offload_threshold_bytes: usize,
    offload_all_chunks: bool,
}

impl std::fmt::Debug for SessionReplayChunkStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionReplayChunkStorage")
            .field("blob_store", &self.blob_store)
            .field("buffered_bytes", &self.ingest_buffer.buffered_bytes())
            .field("offload_threshold_bytes", &self.offload_threshold_bytes)
            .field("offload_all_chunks", &self.offload_all_chunks)
            .finish()
    }
}

impl SessionReplayChunkStorage {
    /// Creates a `SessionReplayChunkStorage` offloading chunks `> 64 KiB` (or all
    /// chunks when `offload_all_chunks` is true).
    pub fn new(
        blob_store: BlobStore,
        ingest_buffer: Arc<dyn IngestBuffer>,
        offload_all_chunks: bool,
    ) -> Self {
        Self {
            blob_store,
            ingest_buffer,
            offload_threshold_bytes: BLOB_OFFLOAD_THRESHOLD_BYTES,
            offload_all_chunks,
        }
    }

    /// Sets a custom byte threshold for `ou-blob` offload.
    pub fn with_threshold(mut self, threshold_bytes: usize) -> Self {
        self.offload_threshold_bytes = threshold_bytes;
        self
    }

    /// Stores a parsed frame: offloads to `ou-blob` when `offload_all_chunks` or
    /// `payload.len() > offload_threshold_bytes`, otherwise writes inline base64 to
    /// `RumSessionChunkV1` in `ou_db_ch::IngestBuffer`.
    pub async fn store_frame(
        &self,
        project_id: &str,
        frame: &ParsedSessionReplayFrame,
    ) -> Result<StoredChunkRecord, String> {
        let env = &frame.envelope;
        let should_offload =
            self.offload_all_chunks || frame.payload.len() > self.offload_threshold_bytes;

        let (blob_key, legacy_payload_base64) = if should_offload {
            let key = session_replay_blob_key(project_id, &env.session_id, env.chunk_index);
            self.blob_store
                .put(&key, Bytes::copy_from_slice(&frame.payload))
                .await
                .map_err(|e| format!("blob offload failed: {e}"))?;
            (Some(key), None)
        } else {
            (None, Some(BASE64_STD.encode(&frame.payload)))
        };

        let row = json!({
            "projectId": project_id,
            "sessionId": env.session_id,
            "tabId": env.tab_id,
            "chunkIndex": env.chunk_index,
            "appIdentifier": env.app_identifier,
            "payloadEncoding": env.payload_encoding,
            "payloadBytes": env.payload_bytes,
            "blobKey": blob_key.clone().unwrap_or_default(),
            "payloadBase64": legacy_payload_base64.clone().unwrap_or_default(),
            "eventCount": env.event_count,
            "hasFullSnapshot": env.has_full_snapshot,
            "isFinal": env.is_final,
            "version": Utc::now().timestamp_millis(),
        });
        write_ch_rows(self.ingest_buffer.as_ref(), "RumSessionChunkV1", &[row])
            .await
            .map_err(|e| format!("chunk metadata write failed: {e}"))?;

        Ok(StoredChunkRecord {
            project_id: project_id.to_string(),
            session_id: env.session_id.clone(),
            tab_id: env.tab_id.clone(),
            chunk_index: env.chunk_index,
            payload_encoding: env.payload_encoding.clone(),
            payload_bytes: env.payload_bytes,
            blob_key,
            legacy_payload_base64,
        })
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
/// The header a recorder names its user by (`SESSION_REPLAY_USER_REF_HEADER`).
pub const SESSION_REPLAY_USER_REF_HEADER: &str = "x-oneuptime-user-ref";
/// A config a browser may keep (`SESSION_REPLAY_CONFIG_CACHE_CONTROL`).
pub const SESSION_REPLAY_CONFIG_CACHE_CONTROL: &str = "private, max-age=60";
/// A config no one keeps (`SESSION_REPLAY_CONFIG_NO_STORE`).
pub const SESSION_REPLAY_CONFIG_NO_STORE: &str = "no-store";
/// The config's pause for a spent budget (`SESSION_REPLAY_BUDGET_EXHAUSTED_DISABLED_REASON`).
const BUDGET_EXHAUSTED_DISABLED_REASON: &str = "budget-exhausted";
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
            .finish_non_exhaustive()
    }
}

impl Default for SessionReplaySettings {
    /// Node's defaults: ingest on, replay not offered, no debug, 1 GiB a
    /// project a day, and no secret.
    fn default() -> Self {
        Self {
            telemetry_ingestion_disabled: false,
            ingest_enabled: true,
            enabled_by_default: false,
            debug: false,
            max_bytes_per_project_per_day: DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY,
            encryption_secret: String::new(),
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
        }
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
        Self {
            key_store,
            chunk_storage,
            gate: Arc::new(gate),
            liveness,
            valkey,
            artifacts: Arc::new(artifacts),
            settings: Arc::new(settings),
        }
    }

    /// The routes over in-memory policies and liveness, with Node's default
    /// settings, no Valkey, and the recorder where the image puts it; the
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
            None,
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
            };
        }
    };
    let Some(policy) = resolution.policy else {
        return GateDecision::stop("not-enabled", None);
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
    response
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

async fn session_replay_chunk(
    State(state): State<SessionReplayState>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if state.settings.telemetry_ingestion_disabled {
        drain_in_background_bounded(body, UNAUTH_REFUSED_BODY_DRAIN_LIMIT);
        return (StatusCode::OK, Json(json!({}))).into_response();
    }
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
        Err(refusal) => {
            drain_in_background_bounded(body, UNAUTH_REFUSED_BODY_DRAIN_LIMIT);
            return refusal.into_response();
        }
    };
    let body = match read_replay_body(&headers, body).await {
        Ok(body) => body,
        Err(response) => return response,
    };

    let (app_id, recorder_kind) = match read_replay_headers(&headers) {
        Ok(read) => read,
        Err((error, message)) => return deterministic_rejection(error, &message),
    };

    let parsed = match SessionReplayEnvelopeParser::parse(&body, app_id) {
        Ok(ok) => ok,
        // One chunk too big, or placed past any session: the next is fine.
        Err(err) if err.error.status_code() == StatusCode::UNPROCESSABLE_ENTITY => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({ "error": err.error.as_code(), "message": err.message })),
            )
                .into_response();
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
        &headers,
        TelemetryIngestSurface::SessionReplay,
        key_policy.key_type != KeyType::Server,
    );
    let decision = decide_chunk_request(
        &state,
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
        (GateOutcome::StorageUnavailable, _) => {
            return send_chunk_directive(StatusCode::SERVICE_UNAVAILABLE, &decision)
        }
        _ => return send_chunk_directive(StatusCode::NO_CONTENT, &decision),
    };

    for frame in &staged {
        if state
            .chunk_storage
            .store_frame(&key_policy.project_id, frame)
            .await
            .is_err()
        {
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

    state.mark_application_alive(&accepted.rum_application_id);
    send_chunk_directive(StatusCode::ACCEPTED, &decision)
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
    (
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
        .into_response()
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
