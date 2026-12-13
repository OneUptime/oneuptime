//! Phase 3.4 (#13718): Session Replay Ingest, Exact Envelope Parser (wire v1 /
//! schema v1), Config/Validate/Recorder Endpoints, and `ou-blob` Large Chunk
//! Offload with Transparent Legacy ClickHouse/Inline Base64 Fallback.

use crate::auth::{
    authenticate_telemetry_token, read_oneuptime_token, stamp_key_use, thrown_refusal, KeyType,
    TelemetryIngestSurface, TelemetryKeyStore,
};
use crate::wire::{gunzip_bounded, header_str, write_ch_rows, WireCodecError};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::Utc;
use ou_blob::{BlobError, BlobStore};
use ou_db_ch::IngestBuffer;
use ou_telemetry::auth::{
    extract_ingestion_token, is_mobile_key_pinned_to_app, parse_session_replay_recorder_kind,
    OriginAllowList, DISABLED_INGESTION_KEY_MESSAGE, EXPIRED_INGESTION_KEY_MESSAGE,
    HEADER_SESSION_REPLAY_APP_ID, HEADER_SESSION_REPLAY_MOBILE_APP_ID,
    HEADER_SESSION_REPLAY_RECORDER_KIND, MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE,
};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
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
// 3. Session Replay Gate Policy, State & Axum Router
// ============================================================================

/// Per-application session replay recording policy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionReplayAppPolicy {
    /// Owning project ID.
    pub project_id: String,
    /// Application identifier.
    pub app_identifier: String,
    /// Whether replay recording is enabled.
    pub enabled: bool,
    /// Monotonic policy epoch returned to recorders.
    pub config_epoch: u64,
    /// Sampling rate (`0.0..=1.0`; `0.0` -> unsampled 204 stop).
    pub sample_rate: f64,
    /// Whether daily storage budget is exhausted (true -> 204 stop).
    pub budget_exhausted: bool,
    /// Whether user consent is required (Unknown -> 204 continue).
    pub require_consent: bool,
    /// Allowed browser origins (empty allows all).
    pub allowed_origins: Vec<String>,
    /// Per-minute request limit for rate limiting (0 = unlimited).
    pub max_requests_per_minute: u32,
    /// Masking mode advertised in `/config`.
    pub masking_mode: String,
}

impl SessionReplayAppPolicy {
    /// Creates an enabled default replay policy.
    pub fn enabled(project_id: impl Into<String>, app_identifier: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
            app_identifier: app_identifier.into(),
            enabled: true,
            config_epoch: 1,
            sample_rate: 1.0,
            budget_exhausted: false,
            require_consent: false,
            allowed_origins: Vec::new(),
            max_requests_per_minute: 0,
            masking_mode: "Balanced".to_string(),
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
    /// Per-application policies keyed by lowercase `appIdentifier`.
    pub policies: Arc<RwLock<HashMap<String, SessionReplayAppPolicy>>>,
    /// Per-project/app rate-limit counter windows `(window_start, count)`.
    rate_windows: Arc<Mutex<HashMap<(String, i64), u32>>>,
    /// Loader script served at `GET /session-replay/v1/recorder.js`.
    pub loader_js: String,
    /// Versioned recorder script served at `/session-replay/latest/recorder.{hash}.js` and `recorder.js`.
    pub recorder_js: String,
    /// Content hash for the immutable recorder artifact.
    pub recorder_hash: String,
}

impl SessionReplayState {
    /// Constructs a `SessionReplayState`.
    pub fn new(
        key_store: Arc<dyn TelemetryKeyStore>,
        chunk_storage: SessionReplayChunkStorage,
    ) -> Self {
        let recorder_js =
            "/* OneUptime Session Replay Recorder v1 */\nwindow.__ouRecorder=true;\n".to_string();
        let hash = hex::encode(&Sha256::digest(recorder_js.as_bytes())[..8]);
        Self {
            key_store,
            chunk_storage,
            policies: Arc::new(RwLock::new(HashMap::new())),
            rate_windows: Arc::new(Mutex::new(HashMap::new())),
            loader_js: "/* OneUptime Session Replay Loader v1 */\nwindow.__ouLoader=true;\n"
                .to_string(),
            recorder_js,
            recorder_hash: hash,
        }
    }

    /// Registers or updates an application's replay policy.
    pub fn upsert_policy(&self, policy: SessionReplayAppPolicy) {
        self.policies
            .write()
            .insert(policy.app_identifier.to_ascii_lowercase(), policy);
    }

    /// Counts a chunk request against `limit` per wall-clock minute, as
    /// Node's SessionReplayRateLimiter counts, and answers the seconds to
    /// wait when it is over: the rest of the minute plus 0-14 s of jitter, so
    /// refused recorders do not all return on the minute. (Node counts
    /// chunks per project against SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE
    /// in Valkey, with daily and monthly byte budgets; this counts requests
    /// per application against its policy, in this process.)
    fn consume_rate_limit(&self, key: &str, limit: u32) -> Option<u64> {
        if limit == 0 {
            return None;
        }
        let now_ms = Utc::now().timestamp_millis();
        let minute = now_ms.div_euclid(60_000);
        let mut guard = self.rate_windows.lock();
        guard.retain(|(_, counted), _| *counted == minute);
        let count = guard.entry((key.to_string(), minute)).or_insert(0);
        if *count >= limit {
            let seconds_into_window = now_ms.rem_euclid(60_000) / 1000;
            let jitter = u64::from(Uuid::new_v4().as_bytes()[0] % 15);
            return Some((60 - seconds_into_window).max(1).unsigned_abs() + jitter);
        }
        *count += 1;
        None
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
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
}

fn replay_204(directive: &'static str, config_epoch: u64, reason: &'static str) -> Response {
    let mut resp = StatusCode::NO_CONTENT.into_response();
    let headers = resp.headers_mut();
    headers.insert(
        "x-oneuptime-replay-directive",
        HeaderValue::from_static(directive),
    );
    headers.insert(
        "x-oneuptime-replay-config-epoch",
        HeaderValue::from(config_epoch),
    );
    headers.insert(
        "x-oneuptime-replay-reason",
        HeaderValue::from_static(reason),
    );
    resp
}

/// Node's sendChunkDirective for a chunk to send again later: the
/// "throttle" directive, why, and when, in the body and in Retry-After.
fn replay_throttle(
    status: StatusCode,
    config_epoch: u64,
    reason: &str,
    retry_after_seconds: u64,
) -> Response {
    let body = json!({
        "directive": "throttle",
        "configEpoch": config_epoch,
        "reason": reason,
        "retryAfterSeconds": retry_after_seconds,
    });
    let mut resp = (status, Json(body)).into_response();
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(retry_after_seconds));
    resp
}

async fn session_replay_chunk(
    State(state): State<SessionReplayState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let token = read_oneuptime_token(&headers);
    let origin = header_str(&headers, "origin");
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

    if body.len() > MAX_SESSION_REPLAY_CHUNK_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({
                "error": "payload-too-large",
                "message": format!(
                    "A session replay chunk request may not exceed {MAX_SESSION_REPLAY_CHUNK_BYTES} bytes. Received at least {}.",
                    body.len()
                ),
            })),
        )
            .into_response();
    }

    let (app_id, recorder_kind) = match read_replay_headers(&headers) {
        Ok(read) => read,
        Err((error, message)) => return deterministic_rejection(error, &message),
    };

    let app_policy = state
        .policies
        .read()
        .get(&app_id.to_ascii_lowercase())
        .cloned()
        .unwrap_or_else(|| SessionReplayAppPolicy::enabled(&key_policy.project_id, app_id));

    if !app_policy.allowed_origins.is_empty() {
        if let Some(req_origin) = origin.map(str::trim).filter(|o| !o.is_empty()) {
            if !app_policy
                .allowed_origins
                .iter()
                .any(|o| o.eq_ignore_ascii_case(req_origin) || o == "*")
            {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "directive": "stop", "reason": "origin-refused" })),
                )
                    .into_response();
            }
        }
    }

    if let Some(retry_after) = state.consume_rate_limit(
        &format!("{}:{app_id}", key_policy.project_id),
        app_policy.max_requests_per_minute,
    ) {
        return replay_throttle(
            StatusCode::TOO_MANY_REQUESTS,
            app_policy.config_epoch,
            "rate-limited",
            retry_after,
        );
    }

    if !app_policy.enabled {
        return replay_204("stop", app_policy.config_epoch, "disabled");
    }
    if app_policy.budget_exhausted {
        return replay_204("stop", app_policy.config_epoch, "budget-exhausted");
    }
    if app_policy.sample_rate <= 0.0 {
        return replay_204("stop", app_policy.config_epoch, "not-sampled");
    }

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

    if app_policy.require_consent
        && parsed
            .frames
            .iter()
            .any(|f| f.envelope.consent_state == "Unknown")
    {
        return replay_204("continue", app_policy.config_epoch, "consent-required");
    }

    let mut hit_cap = false;
    let mut stored_count = 0usize;
    for frame in &parsed.frames {
        if frame.envelope.chunk_index >= MAX_SESSION_REPLAY_CHUNKS_PER_SESSION {
            hit_cap = true;
            continue;
        }
        let stored = state
            .chunk_storage
            .store_frame(&key_policy.project_id, frame)
            .await;
        if stored.is_err() {
            // Node stages the chunk on a queue and a worker stores it; here it
            // is stored before answering, and a chunk that could not be is
            // answered as Node answers one it could not stage.
            return replay_throttle(
                StatusCode::SERVICE_UNAVAILABLE,
                app_policy.config_epoch,
                "staging-failed",
                30,
            );
        }
        stored_count += 1;
    }

    if stored_count == 0 && hit_cap {
        return replay_204("stop", app_policy.config_epoch, "session-chunk-cap");
    }

    let (directive, reason) = if hit_cap {
        ("stop", "session-chunk-cap")
    } else {
        ("continue", "accepted")
    };

    (
        StatusCode::ACCEPTED,
        Json(json!({
            "directive": directive,
            "configEpoch": app_policy.config_epoch,
            "reason": reason,
        })),
    )
        .into_response()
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

    let (app_id, _) = match read_replay_headers(&headers) {
        Ok(read) => read,
        Err((error, message)) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": error, "message": message })),
            )
                .into_response()
        }
    };

    let app_policy = state
        .policies
        .read()
        .get(&app_id.to_ascii_lowercase())
        .cloned()
        .unwrap_or_else(|| SessionReplayAppPolicy::enabled(&key_policy.project_id, app_id));

    let config_body = json!({
        "enabled": app_policy.enabled && !app_policy.budget_exhausted,
        "configEpoch": app_policy.config_epoch,
        "sampleRate": app_policy.sample_rate,
        "maskingMode": app_policy.masking_mode,
        "requireConsent": app_policy.require_consent,
        "recorderUrl": format!("/session-replay/latest/recorder.{}.js", state.recorder_hash),
    });

    let serialized = config_body.to_string();
    let digest = Sha256::digest(serialized.as_bytes());
    let etag = format!("W/\"{}\"", URL_SAFE_NO_PAD.encode(digest));
    // Base64url text in quotes: always a valid header value.
    let etag_header = HeaderValue::from_str(&etag).ok().map(|v| (header::ETAG, v));

    let if_none_match = header_str(&headers, "if-none-match").unwrap_or("").trim();
    if !if_none_match.is_empty()
        && if_none_match
            .split(',')
            .map(str::trim)
            .any(|tag| tag == etag || tag == "*")
    {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        resp.headers_mut().extend(etag_header.clone());
        resp.headers_mut().insert(
            header::VARY,
            HeaderValue::from_static(SESSION_REPLAY_CONFIG_VARY),
        );
        return resp;
    }

    let mut resp = (StatusCode::OK, Json(config_body)).into_response();
    resp.headers_mut().extend(etag_header);
    resp.headers_mut().insert(
        header::VARY,
        HeaderValue::from_static(SESSION_REPLAY_CONFIG_VARY),
    );
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=60"),
    );
    resp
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

    // An application is made on first sight, so only one switched off has
    // replay off.
    let enabled = !app_id.is_empty()
        && state
            .policies
            .read()
            .get(&app_id.to_ascii_lowercase())
            .is_none_or(|p| p.enabled);
    let disabled_detail = (!app_id.is_empty() && !enabled).then_some("application-not-enabled");

    (
        StatusCode::OK,
        Json(json!({
            "tokenProvided": true,
            "valid": true,
            "projectId": key.project_id,
            "appIdentifierProvided": !app_id.is_empty(),
            "isSessionReplayEnabled": enabled,
            "sessionReplayDisabledDetail": disabled_detail,
            "isIngestEnabledOnThisInstance": true,
            "keyType": key.key_type,
            "message": "Ingestion token is valid.",
        })),
    )
        .into_response()
}

/// A request the recorder should give up on (Node's
/// `sendDeterministicRejection`): 400, with a stop and why.
fn deterministic_rejection(error: &str, message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": error,
            "message": message,
            "directive": "stop",
            "reason": error,
            // No policy was resolved; 0 is "unknown" to the recorder.
            "configEpoch": 0,
        })),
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

async fn session_replay_loader_js(State(state): State<SessionReplayState>) -> Response {
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                "application/javascript; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "public, max-age=300"),
        ],
        state.loader_js,
    )
        .into_response()
}

async fn session_replay_latest_asset(
    State(state): State<SessionReplayState>,
    Path(filename): Path<String>,
) -> Response {
    if filename == "recorder.js" {
        return (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    "application/javascript; charset=utf-8",
                ),
                (header::CACHE_CONTROL, "no-store"),
            ],
            state.recorder_js,
        )
            .into_response();
    }

    let expected_immutable = format!("recorder.{}.js", state.recorder_hash);
    if filename == expected_immutable {
        return (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    "application/javascript; charset=utf-8",
                ),
                (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
            ],
            state.recorder_js,
        )
            .into_response();
    }

    StatusCode::NOT_FOUND.into_response()
}
