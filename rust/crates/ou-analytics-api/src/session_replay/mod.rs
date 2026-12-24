//! RUM Session Replay routes requiring PostgreSQL and Valkey (`#14250`):
//! - `POST /telemetry/rum/session-replay/views` (`RumSessionReplayViewService.getViewsForSession`)
//! - `POST /telemetry/rum/session-replay/for-exception` (`SessionReplayReadService.getSessionsForException`)
//! - `POST /telemetry/rum/session-replay/target` (`SessionReplayTargeting` via Valkey / `CacheBackend`)
//! - `POST /telemetry/{logs,traces,exceptions}/hashed-address-search` (`HashedAddressSearch`)

pub(crate) mod access;
pub(crate) mod body;
mod chunks_flow_status;
mod list_manifest;
mod view_log;
mod views_exceptions;

pub(crate) use chunks_flow_status::*;
pub(crate) use list_manifest::*;
pub(crate) use views_exceptions::*;

pub(super) use crate::caller::RequestCaller;
pub(super) use crate::hashed_address::{
    extract_matched_addresses, holds_any_scrubbed_address, project_is_hashing_addresses,
    HashedAddressSignal, MAX_HASHED_ADDRESS_SEARCH_TEXTS, MAX_HASHED_ADDRESS_SEARCH_TEXT_LENGTH,
};
pub(super) use crate::scope::{held_permissions_for_caller, CallerContext, TelemetryReadScope};
pub(super) use crate::telemetry_api::authorize_guarded_read;
pub(super) use crate::{AnalyticsApiError, AnalyticsApiState};
pub(super) use axum::extract::State;
pub(super) use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::Json;
pub(super) use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, TimeZone, Utc};
pub(super) use ou_config::EnvSource;
use ou_crypto::hmac_sha256_bytes;
pub(super) use ou_db_ch::{
    format_clickhouse_datetime, parse_datetime_value, to_array_text, ChParamType, ParamOptions,
    QuerySettings, Statement,
};
use ou_telemetry::pinned_replays::pinned_recording_expires_at;
pub(super) use ou_wire::copy_safe_json_value;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Row};
use std::collections::HashSet;
pub(super) use std::collections::{BTreeMap, BTreeSet, HashMap};
pub(super) use std::path::Path;
pub(super) use std::sync::{Arc, OnceLock};
pub(super) use std::time::Duration;
pub(super) use uuid::Uuid;

/// Prefix shared with `ou-ingest/src/replay_valkey.rs` and Node's `SessionReplayTargeting.ts`.
pub const TARGET_KEY_PREFIX: &str = "session-replay:target:";
/// 24-hour TTL for targeted capture keys (`SESSION_REPLAY_TARGET_TTL_SECONDS`).
pub const SESSION_REPLAY_TARGET_TTL_SECONDS: u64 = 24 * 60 * 60;
/// Maximum UTF-16 code units allowed for a `userRef` (`SESSION_REPLAY_MAX_USER_REF_LENGTH`).
pub const SESSION_REPLAY_MAX_USER_REF_LENGTH: usize = 512;
/// Maximum session length used to bound exception-replay lookups (`4h`).
pub const SESSION_REPLAY_MAX_SESSION_MS: i64 = 4 * 60 * 60 * 1000;
/// Clock skew padding around an exception timestamp (`5m`).
pub const SESSION_REPLAY_EXCEPTION_WINDOW_PADDING_MS: i64 = 5 * 60 * 1000;
/// Default exception-replay lookback window when neither dates nor `errorTimeUnixMs` are given.
pub(super) const DEFAULT_FOR_EXCEPTION_WINDOW_DAYS: i64 = 30;
/// Maximum rows returned by `/telemetry/rum/session-replay/views`.
pub(super) const MAX_VIEWS_LIMIT: u32 = 100;
/// Maximum rows returned by `/telemetry/rum/session-replay/for-exception`, and how many it
/// returns to a request that does not say.
pub(super) const MAX_FOR_EXCEPTION_LIMIT: u32 = 20;

/// Default per-project daily byte cap (`DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`).
pub(super) const DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY: u64 = 1024 * 1024 * 1024;
/// Maximum chunks returned per `/chunks` request (`MAX_SESSION_REPLAY_CHUNKS_PER_READ`).
pub(super) const MAX_SESSION_REPLAY_CHUNKS_PER_READ: usize = 8;
/// Maximum response bytes per `/chunks` request (`MAX_SESSION_REPLAY_READ_BYTES`).
pub(super) const MAX_SESSION_REPLAY_READ_BYTES: usize = 8 * 1024 * 1024;
/// Hard chunk cap per tab (`MAX_SESSION_REPLAY_CHUNKS_PER_SESSION`).
pub(super) const MAX_SESSION_REPLAY_CHUNKS_PER_SESSION: i64 = 480;
/// Grace period after every tab has ended before marking `hasRecordingEnded = true` (60s).
pub(super) const SESSION_REPLAY_ENDED_FINALIZE_GRACE_MS: i64 = 60 * 1000;
/// How long after the piece that closed a tab another one may have begun and the tab still be
/// closed: a flush interval and ten seconds (`SESSION_REPLAY_ENDED_TRAILING_CHUNK_TOLERANCE_MS`).
/// Recorders of older releases send what they saw as the page was left once more after it. The
/// job that finishes sessions waits as long (`waiting_sessions` in ou-workers).
const TRAILING_CHUNK_TOLERANCE_MS: i64 = 25 * 1000;
/// Row ceiling on one manifest (`MAX_MANIFEST_ROWS`).
pub(super) const MAX_MANIFEST_ROWS: usize = 4096;
/// The longest search text, in the UTF-16 code units its page counts
/// (`SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH`).
pub(super) const SESSION_REPLAY_LIST_SEARCH_MAX_LENGTH: usize = 200;
/// Maximum search window in days (`SESSION_REPLAY_LIST_SEARCH_MAX_WINDOW_DAYS`).
pub(super) const SESSION_REPLAY_LIST_SEARCH_MAX_WINDOW_DAYS: i64 = 30;
/// User Flows default / max sessions per request.
pub(super) const USER_FLOW_DEFAULT_MAX_SESSIONS: u32 = 5000;
pub(super) const USER_FLOW_MAX_SESSIONS: u32 = 10_000;
/// Maximum pages retained per session journey (`USER_FLOW_MAX_PAGES_PER_JOURNEY`).
pub(super) const USER_FLOW_MAX_PAGES_PER_JOURNEY: usize = 100;
/// Response header listing requested chunks omitted due to the 8 MiB read cap.
pub(super) const SESSION_REPLAY_OMITTED_CHUNKS_HEADER: &str = "X-OneUptime-Replay-Omitted-Chunks";
/// Default directory where the BrowserRecorder manifest is published.
pub(super) const DEFAULT_RECORDER_PUBLIC_DIR: &str =
    "/usr/src/app/FeatureSet/BrowserRecorder/public";

/// What an exception may belong to, `primaryEntityType` of `for-exception`: every kind of
/// `packages/Common/Types/Telemetry/ServiceType.ts`. A service's is `OpenTelemetry`.
pub(super) const VALID_PRIMARY_ENTITY_TYPES: &[&str] = &[
    "OpenTelemetry",
    "Monitor",
    "NetworkDevice",
    "Alert",
    "Incident",
    "ScheduledMaintenance",
    "ServiceLevelObjective",
    "Host",
    "DockerHost",
    "PodmanHost",
    "KubernetesCluster",
    "ProxmoxCluster",
    "OpenStackCloud",
    "CephCluster",
    "StorageArray",
    "DockerSwarmCluster",
    "VMwareVCenter",
    "XcpNgPool",
    "IoTDevice",
    "ServerlessFunction",
    "CloudResource",
    "RealUserMonitor",
    "DatabaseServer",
    "DataStore",
    "DataPipeline",
    "DataProduct",
    "DataReconciliation",
    "DataBiConnection",
    "DeviceManagementConnection",
    "Unknown",
];

/// Whether `user_ref` is non-empty after trim and within 512 UTF-16 code units
/// (`SessionReplayTargeting.isUsableUserRef`).
pub fn is_usable_user_ref(user_ref: &str) -> bool {
    !user_ref.trim().is_empty()
        && user_ref.encode_utf16().count() <= SESSION_REPLAY_MAX_USER_REF_LENGTH
}

/// Computes the exact Valkey key consumed by `ou-ingest/src/replay_valkey.rs` and
/// Node's `SessionReplayTargeting.buildTargetKey`.
pub fn build_replay_target_key(
    encryption_secret: &str,
    project_id: &str,
    app_identifier: &str,
    user_ref: &str,
) -> String {
    let message = format!(
        "{project_id}:{}:{}",
        app_identifier.trim().to_lowercase(),
        user_ref.trim()
    );
    let digest = hmac_sha256_bytes(encryption_secret.as_bytes(), message.as_bytes());
    format!("{TARGET_KEY_PREFIX}{project_id}:{}", hex::encode(digest))
}

/// What the recorder of a session said it can capture, of the `recorder.capabilities` of its
/// header: names with commas between them, or, in headers of the first Rust servers, a JSON list.
pub(super) fn recorder_capabilities(stored: &str) -> Vec<String> {
    let names = serde_json::from_str::<Vec<String>>(stored)
        .unwrap_or_else(|_| stored.split(',').map(ToString::to_string).collect());
    names
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// The JSON object a request carried, or an empty one.
pub(super) fn body_of(raw_body: &Value) -> Map<String, Value> {
    copy_safe_json_value(raw_body)
        .as_object()
        .cloned()
        .unwrap_or_default()
}

/// The time a read covers: the last 7 days when the request does not say, and never one that ends
/// before it starts, which would find nothing and look like there was nothing.
pub(super) fn read_window(
    body: &Map<String, Value>,
) -> Result<(DateTime<Utc>, DateTime<Utc>), AnalyticsApiError> {
    let end = read_optional_datetime(body, "endTime")?.unwrap_or_else(Utc::now);
    let start =
        read_optional_datetime(body, "startTime")?.unwrap_or_else(|| end - ChronoDuration::days(7));
    if start > end {
        return Err(AnalyticsApiError::BadData(
            "startTime must not be after endTime".into(),
        ));
    }
    Ok((start, end))
}

/// The rows of `table` that belong to one application of the project and are not past their
/// retention: what follows `FROM`. Every read of a recording is held to the application its
/// reader was let into, as two applications can hold the same browser-made session id.
pub(super) fn push_application_rows(
    stmt: &mut Statement,
    state: &AnalyticsApiState,
    table: &str,
    project_id: &str,
    rum_application_id: &str,
) {
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".");
    stmt.push_identifier(table);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND rumApplicationId = ");
    stmt.push_param(ChParamType::String, rum_application_id.to_string());
    stmt.push_sql(" AND retentionDate >= now()");
}

/// Those of an application's sessions `session_ids` that the server still has a recording of.
pub(crate) async fn kept_recordings(
    state: &AnalyticsApiState,
    project_id: &str,
    rum_application_id: &str,
    session_ids: &[String],
) -> Result<HashSet<String>, AnalyticsApiError> {
    if session_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let mut stmt = Statement::from_sql("SELECT DISTINCT sessionId FROM ");
    let table = "RumSessionV1";
    push_application_rows(&mut stmt, state, table, project_id, rum_application_id);
    stmt.push_sql(" AND sessionId IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(session_ids));
    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let ids = rows.iter().filter_map(|row| row["sessionId"].as_str());
    Ok(ids.map(str::to_string).collect())
}

/// [`push_application_rows`] of `RumSessionV1`, for the sessions that started in a window.
pub(super) fn push_sessions_started(
    stmt: &mut Statement,
    state: &AnalyticsApiState,
    project_id: &str,
    rum_application_id: &str,
    (start, end): (DateTime<Utc>, DateTime<Utc>),
) {
    push_application_rows(stmt, state, "RumSessionV1", project_id, rum_application_id);
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
}

pub(super) fn read_optional_datetime(
    body: &Map<String, Value>,
    key: &str,
) -> Result<Option<DateTime<Utc>>, AnalyticsApiError> {
    let Some(val) = body.get(key) else {
        return Ok(None);
    };
    if val.is_null() || val.as_str().is_some_and(|s| s.trim().is_empty()) {
        return Ok(None);
    }
    parse_datetime_value(val)
        .map(Some)
        .map_err(AnalyticsApiError::from)
}

pub(super) fn pg_pool_required(state: &AnalyticsApiState) -> Result<&PgPool, AnalyticsApiError> {
    state.pg_pool().ok_or_else(|| {
        AnalyticsApiError::Internal("PostgreSQL pool is not configured for analytics API".into())
    })
}

// ============================================================================
// 5. Session Replay Read & Playback Endpoints (#14441)
//    - POST /telemetry/rum/session-replay/list
//    - POST /telemetry/rum/session-replay/summaries
//    - POST /telemetry/rum/session-replay/resolve
//    - POST /telemetry/rum/session-replay/users
//    - POST /telemetry/rum/session-replay/user-flow
//    - POST /telemetry/rum/session-replay/manifest
//    - POST /telemetry/rum/session-replay/chunks
//    - POST /telemetry/rum/session-replay/heartbeat
//    - POST /telemetry/rum/session-replay/ingest-status
// ============================================================================

/// Derives every HMAC-SHA256 `identifiedUserKey` for `(project_id, user_ref)` under
/// `ENCRYPTION_SECRET` (and `previous`, `ENCRYPTION_SECRET_PREVIOUS`, during key
/// rotation), matching Node's `SessionReplayIdentity.buildUserKeys` and `ou-ingest`'s
/// `derive_identified_user_key`. Both keys are used as they are set, as Node used them.
pub fn build_identified_user_keys(
    secret: &str,
    previous: Option<&str>,
    project_id: &str,
    user_ref: &str,
) -> Vec<String> {
    let trimmed = user_ref.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let derive = |sec: &str| {
        let project_key = format!("{sec}:{project_id}");
        hex::encode(hmac_sha256_bytes(
            project_key.as_bytes(),
            trimmed.as_bytes(),
        ))
    };
    let mut keys = vec![derive(secret)];
    if let Some(prev) = previous.filter(|prev| !prev.is_empty() && *prev != secret) {
        let k = derive(prev);
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys
}

pub(super) fn json_i64(obj: &Map<String, Value>, key: &str) -> i64 {
    obj.get(key)
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                .or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f as i64))
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                .or_else(|| {
                    v.as_str()
                        .and_then(|s| s.parse::<f64>().ok())
                        .filter(|f| f.is_finite())
                        .map(|f| f as i64)
                })
        })
        .unwrap_or(0)
}

pub(super) fn json_f64(obj: &Map<String, Value>, key: &str) -> f64 {
    obj.get(key)
        .and_then(|v| {
            v.as_f64().filter(|f| f.is_finite()).or_else(|| {
                v.as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|f| f.is_finite())
            })
        })
        .unwrap_or(0.0)
}

pub(super) fn json_bool(obj: &Map<String, Value>, key: &str) -> bool {
    obj.get(key)
        .and_then(|v| {
            v.as_bool()
                .or_else(|| v.as_i64().map(|n| n != 0))
                .or_else(|| {
                    v.as_str()
                        .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
                })
        })
        .unwrap_or(false)
}

pub(super) fn json_str(obj: &Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

pub(super) fn json_string_vec(obj: &Map<String, Value>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn json_i64_vec(obj: &Map<String, Value>, key: &str) -> Vec<i64> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    v.as_i64()
                        .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn json_string_map(obj: &Map<String, Value>, key: &str) -> Map<String, Value> {
    obj.get(key)
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(k, v)| {
                    let s = v
                        .as_str()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| v.to_string());
                    (k.clone(), Value::String(s))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn parse_ch_timestamp_ms(val: Option<&Value>) -> (String, i64) {
    let Some(v) = val else {
        return (String::new(), 0);
    };
    if let Ok(dt) = parse_datetime_value(v) {
        return (
            dt.to_rfc3339_opts(SecondsFormat::Millis, true),
            dt.timestamp_millis(),
        );
    }
    if let Some(n) = v
        .as_i64()
        .or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f as i64))
        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
    {
        if let Some(dt) = Utc.timestamp_millis_opt(n).single() {
            return (dt.to_rfc3339_opts(SecondsFormat::Millis, true), n);
        }
    }
    (String::new(), 0)
}

pub(super) fn unix_ms_to_iso(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_default()
}

pub(super) fn read_opt_string_array(obj: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    obj.get(key).and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(|v| {
                v.as_str().or_else(|| {
                    v.as_object()
                        .and_then(|o| o.get("value"))
                        .and_then(Value::as_str)
                })
            })
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect()
    })
}

/// What the stored pieces of a tab say of whether its recording ended. Each is the greatest of
/// the pieces', so one that is stored twice changes nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TabEnd {
    /// When the newest piece that closed the tab ended, if one did, by the visitor's clock.
    pub closed_at_ms: Option<i64>,
    /// When the newest piece began, by the same clock.
    pub last_start_ms: i64,
    pub max_chunk_index: i64,
}

/// Whether a tab records no more: it was closed, or it stored as many pieces as it may
/// (`hasTabRecordingEnded`). One that somebody left and opened again with the Back button may go
/// on after the piece that closed it: recorders of older releases do.
pub fn has_tab_recording_ended(tab: &TabEnd) -> bool {
    tab.max_chunk_index >= MAX_SESSION_REPLAY_CHUNKS_PER_SESSION - 1
        || tab.closed_at_ms.is_some_and(|closed_at| {
            tab.last_start_ms <= closed_at.saturating_add(TRAILING_CHUNK_TOLERANCE_MS)
        })
}

/// Computes `hasSessionRecordingEnded`: true when the session is not yet finalized,
/// has at least one tab, every tab has ended, and at least 60s have elapsed since
/// the newest chunk was written.
pub fn has_session_recording_ended(
    is_finalized: bool,
    tabs: &[TabEnd],
    newest_chunk_created_ms: i64,
    now_unix_ms: i64,
) -> bool {
    if is_finalized || tabs.is_empty() {
        return false;
    }
    if !tabs.iter().all(has_tab_recording_ended) {
        return false;
    }
    newest_chunk_created_ms > 0
        && now_unix_ms.saturating_sub(newest_chunk_created_ms)
            >= SESSION_REPLAY_ENDED_FINALIZE_GRACE_MS
}

/// Floors `seconds_watched` to the 15-second heartbeat cadence, clamped to `[0, 86400]`.
pub fn normalize_seconds_watched(seconds_watched: f64) -> i32 {
    if !seconds_watched.is_finite() || seconds_watched <= 0.0 {
        return 0;
    }
    let clamped = seconds_watched.min(86_400.0);
    ((clamped / 15.0).floor() as i32) * 15
}

/// Encodes `(chunk_index, payload_utf8)` pairs into the little-endian binary frame
/// stream expected by `Dashboard`'s `ChunkLoader.ts`, enforcing `max_bytes` and
/// returning `(encoded_bytes, omitted_chunk_indexes)`.
pub fn encode_replay_chunk_frames(chunks: &[(u32, &str)], max_bytes: usize) -> (Vec<u8>, Vec<u32>) {
    let mut out = Vec::new();
    let mut omitted = Vec::new();
    for &(chunk_index, payload) in chunks {
        let bytes = payload.as_bytes();
        let framed_len = bytes.len().saturating_add(8);
        if !out.is_empty()
            && (out.len().saturating_add(framed_len) > max_bytes || !omitted.is_empty())
        {
            omitted.push(chunk_index);
            continue;
        }
        out.extend_from_slice(&chunk_index.to_le_bytes());
        let len_u32 = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&len_u32.to_le_bytes());
        out.extend_from_slice(bytes);
    }
    (out, omitted)
}

/// Reads `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` from `env`,
/// defaulting to [`DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`].
pub(crate) fn session_replay_daily_byte_limit_from_env(env: &EnvSource) -> u64 {
    let default_i64 =
        i64::try_from(DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY).unwrap_or(i64::MAX);
    let mut warnings = Vec::new();
    let parsed = env.parse_int(
        "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
        default_i64,
        Some(1),
        None,
        &mut warnings,
    );
    u64::try_from(parsed).unwrap_or(DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY)
}

pub(super) fn detect_published_recorder_version_from_env(env: &EnvSource) -> Option<String> {
    let root = env.get_non_empty("ONEUPTIME_FILES_ROOT");
    let candidates = [
        root.as_ref().map(|d| {
            format!("{d}/packages/App/FeatureSet/BrowserRecorder/public/dist/manifest.json")
        }),
        root.as_ref()
            .map(|d| format!("{d}/FeatureSet/BrowserRecorder/public/dist/manifest.json")),
        root.as_ref().map(|d| format!("{d}/dist/manifest.json")),
        Some(format!("{DEFAULT_RECORDER_PUBLIC_DIR}/dist/manifest.json")),
        Some("packages/App/FeatureSet/BrowserRecorder/public/dist/manifest.json".into()),
        Some("FeatureSet/BrowserRecorder/public/dist/manifest.json".into()),
    ];
    for path_str in candidates.into_iter().flatten() {
        if let Ok(raw) = std::fs::read_to_string(Path::new(&path_str)) {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                if let Some(ver) = val
                    .get("recorderVersion")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    return Some(ver.to_string());
                }
            }
        }
    }
    None
}

pub(super) fn detect_published_recorder_version() -> Option<String> {
    static CACHED: OnceLock<Option<String>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let env = EnvSource::from_process_env().unwrap_or_default();
            detect_published_recorder_version_from_env(&env)
        })
        .clone()
}

/// The columns of a session's newest header row. Who the user was is named only for a reader who
/// may see it (`canReadIdentifiedUserLabel`).
pub(super) fn build_session_header_projection_stmt(include_identity: bool) -> Statement {
    let mut stmt = Statement::from_sql(
        "SELECT \
         sessionId, \
         argMax(rumApplicationId, version) AS sRumApplicationId, \
         argMax(startTime, version) AS sStartTime, \
         argMax(endTime, version) AS sEndTime, \
         argMax(clientReportedStartTime, version) AS sClientReportedStartTime, \
         argMax(durationMs, version) AS sDurationMs, \
         argMax(isFinalized, version) AS sIsFinalized, \
         argMax(sealedReason, version) AS sSealedReason, \
         argMax(chunkCount, version) AS sChunkCount, \
         argMax(maxChunkIndex, version) AS sMaxChunkIndex, \
         argMax(missingChunkCount, version) AS sMissingChunkCount, \
         argMax(eventCount, version) AS sEventCount, \
         argMax(payloadBytes, version) AS sPayloadBytes, \
         argMax(hasError, version) AS sHasError, \
         argMax(errorCount, version) AS sErrorCount, \
         argMax(rageClickCount, version) AS sRageClickCount, \
         argMax(deadClickCount, version) AS sDeadClickCount, \
         argMax(errorClickCount, version) AS sErrorClickCount, \
         argMax(refreshRageCount, version) AS sRefreshRageCount, \
         argMax(pageCount, version) AS sPageCount, \
         argMax(clickCount, version) AS sClickCount, \
         argMax(customEventCount, version) AS sCustomEventCount, \
         argMax(customSignalCount, version) AS sCustomSignalCount, \
         argMax(customSignalFrustrationCount, version) AS sCustomSignalFrustrationCount, \
         argMax(customSignalNames, version) AS sCustomSignalNames, \
         argMax(activeMs, version) AS sActiveMs, \
         argMax(firstErrorOffsetMs, version) AS sFirstErrorOffsetMs, \
         argMax(triggerReason, version) AS sTriggerReason, \
         argMax(maskingMode, version) AS sMaskingMode, \
         argMax(consentState, version) AS sConsentState, \
         argMax(recorderKind, version) AS sRecorderKind, \
         argMax(recorderVersion, version) AS sRecorderVersion, \
         argMax(rrwebVersion, version) AS sRrwebVersion, \
         argMax(schemaVersion, version) AS sSchemaVersion, \
         argMax(wireVersion, version) AS sWireVersion, \
         argMax(entryUrl, version) AS sEntryUrl, \
         argMax(exitUrl, version) AS sExitUrl, \
         argMax(routes, version) AS sRoutes, \
         argMax(browserName, version) AS sBrowserName, \
         argMax(browserVersion, version) AS sBrowserVersion, \
         argMax(osName, version) AS sOsName, \
         argMax(deviceType, version) AS sDeviceType, \
         argMax(countryCode, version) AS sCountryCode, \
         argMax(viewportWidth, version) AS sViewportWidth, \
         argMax(viewportHeight, version) AS sViewportHeight, \
         argMax(fidelityNotices, version) AS sFidelityNotices, \
         argMax(fullSnapshotChunkIndexes, version) AS sFullSnapshotChunkIndexes, \
         argMax(traceIds, version) AS sTraceIds, \
         argMax(exceptionFingerprints, version) AS sExceptionFingerprints, \
         argMax(clockSkewMs, version) AS sClockSkewMs, \
         argMax(identifiedUserKey, version) AS sIdentifiedUserKey, \
         argMax(visitorId, version) AS sVisitorId, \
         argMax(samplePercentageAtCapture, version) AS sSamplePercentageAtCapture, \
         argMax(tags, version) AS sTags, \
         argMax(attributes, version) AS sAttributes, \
         argMax(retentionDate, version) AS sRetentionDate, \
         argMax(isPinnedCopy, version) AS sIsPinnedCopy",
    );
    if include_identity {
        stmt.push_sql(
            ", argMax(identifiedUserLabel, version) AS sIdentifiedUserLabel, \
             argMax(identifiedUserTraits, version) AS sIdentifiedUserTraits",
        );
    }
    stmt
}

/// When the recording of a header goes, in Unix milliseconds; `None` while a pin keeps it that
/// has no end.
pub(super) fn expires_at_ms(header: &Map<String, Value>) -> Option<i64> {
    let (_, kept_until) = parse_ch_timestamp_ms(header.get("sRetentionDate"));
    if json_bool(header, "sIsPinnedCopy") {
        pinned_recording_expires_at(kept_until / 1000).map(|at| at * 1000)
    } else {
        Some(kept_until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A kind that is left out is refused, and the exception's page shows an error instead of its
    /// session replays.
    #[test]
    fn an_exception_may_belong_to_every_kind_there_is() {
        let kinds = include_str!("../../../../../packages/Common/Types/Telemetry/ServiceType.ts");
        let kinds: Vec<&str> = kinds
            .lines()
            .filter_map(|line| line.trim().strip_suffix("\",")?.split_once(" = \""))
            .map(|(_, kind)| kind)
            .collect();
        assert!(kinds.contains(&"OpenTelemetry"), "{kinds:?}");
        assert_eq!(VALID_PRIMARY_ENTITY_TYPES, kinds);
    }

    #[test]
    fn a_recorders_capabilities_are_read_as_both_servers_wrote_them() {
        for (stored, names) in [
            ("tags,mousemove-50ms", &["tags", "mousemove-50ms"][..]),
            (r#"["tags","mousemove-50ms"]"#, &["tags", "mousemove-50ms"]),
            (" tags , ,visitor-id,", &["tags", "visitor-id"]),
            ("tags", &["tags"]),
            ("[]", &[]),
            ("", &[]),
        ] {
            assert_eq!(recorder_capabilities(stored), names, "{stored:?}");
        }
    }

    #[test]
    fn session_replay_json_and_time_helpers_cover_all_coercions() {
        let keys = build_identified_user_keys("secret-new", Some("secret-old"), "proj-1", "user-1");
        assert_eq!(keys.len(), 2);
        let keys_same =
            build_identified_user_keys("secret-new", Some("secret-new"), "proj-1", "user-1");
        assert_eq!(keys_same.len(), 1);

        let obj: Map<String, Value> = json!({
            "i": -7,
            "u": 42u64,
            "f": 12.9,
            "si": "99",
            "sf": "15.5",
            "bad": "nope",
            "bt": true,
            "bi": 1,
            "bi0": 0,
            "bs1": "1",
            "bst": "TRUE",
            "bsf": "false",
            "s": "hello",
            "sarr": ["a", 1, "b"],
            "iarr": [1, 2u64, "3", "bad"],
            "smap": { "a": "x", "b": 42, "c": true }
        })
        .as_object()
        .cloned()
        .unwrap_or_default();

        assert_eq!(json_i64(&obj, "i"), -7);
        assert_eq!(json_i64(&obj, "u"), 42);
        assert_eq!(json_i64(&obj, "f"), 12);
        assert_eq!(json_i64(&obj, "si"), 99);
        assert_eq!(json_i64(&obj, "sf"), 15);
        assert_eq!(json_i64(&obj, "bad"), 0);
        assert_eq!(json_i64(&obj, "missing"), 0);

        assert!((json_f64(&obj, "f") - 12.9).abs() < 1e-9);
        assert!((json_f64(&obj, "sf") - 15.5).abs() < 1e-9);
        assert_eq!(json_f64(&obj, "bad"), 0.0);

        assert!(json_bool(&obj, "bt"));
        assert!(json_bool(&obj, "bi"));
        assert!(!json_bool(&obj, "bi0"));
        assert!(json_bool(&obj, "bs1"));
        assert!(json_bool(&obj, "bst"));
        assert!(!json_bool(&obj, "bsf"));
        assert!(!json_bool(&obj, "missing"));

        assert_eq!(json_str(&obj, "s"), "hello");
        assert_eq!(json_str(&obj, "missing"), "");
        assert_eq!(json_string_vec(&obj, "sarr"), vec!["a", "b"]);
        assert_eq!(json_i64_vec(&obj, "iarr"), vec![1, 2, 3]);
        let smap = json_string_map(&obj, "smap");
        assert_eq!(smap.get("a").and_then(Value::as_str), Some("x"));
        assert_eq!(smap.get("b").and_then(Value::as_str), Some("42"));
        assert_eq!(smap.get("c").and_then(Value::as_str), Some("true"));

        let (iso1, ms1) = parse_ch_timestamp_ms(Some(&json!("2026-06-01T12:00:00.000Z")));
        assert!(iso1.starts_with("2026-06-01T12:00:00"));
        assert!(ms1 > 0);
        let (iso2, ms2) = parse_ch_timestamp_ms(Some(&json!(1_700_000_000_000i64)));
        assert!(!iso2.is_empty());
        assert_eq!(ms2, 1_700_000_000_000);
        let (_, ms3) = parse_ch_timestamp_ms(Some(&json!("1700000000000")));
        assert_eq!(ms3, 1_700_000_000_000);
        assert_eq!(parse_ch_timestamp_ms(None), (String::new(), 0));
        assert_eq!(
            parse_ch_timestamp_ms(Some(&json!("invalid"))),
            (String::new(), 0)
        );

        assert_eq!(unix_ms_to_iso(0), "");
        assert_eq!(unix_ms_to_iso(-5), "");
        assert!(!unix_ms_to_iso(1_700_000_000_000).is_empty());

        let arr_obj: Map<String, Value> = json!({
            "ok": [" a ", "", { "value": "c" }, "b"],
            "empty": [""]
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert_eq!(
            read_opt_string_array(&arr_obj, "ok"),
            Some(vec![" a ".to_string(), "c".to_string(), "b".to_string()])
        );
        assert_eq!(read_opt_string_array(&arr_obj, "empty"), Some(Vec::new()));
        assert!(read_opt_string_array(&arr_obj, "missing").is_none());

        for (include_identity, column) in [
            (true, "sIdentifiedUserLabel"),
            (true, "sIdentifiedUserTraits"),
        ] {
            let stmt = build_session_header_projection_stmt(include_identity);
            assert!(stmt.sql.contains(column), "{}", stmt.sql);
        }
        let without = build_session_header_projection_stmt(false);
        assert!(!without.sql.contains("identifiedUserLabel"));
        assert!(!without.sql.contains("identifiedUserTraits"));
    }

    #[test]
    fn env_source_helpers_read_daily_limit_and_recorder_manifest(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            session_replay_daily_byte_limit_from_env(&EnvSource::new()),
            DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY
        );
        assert_eq!(
            session_replay_daily_byte_limit_from_env(&EnvSource::from_pairs([(
                "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
                "2097152"
            )])),
            2_097_152
        );
        for invalid in ["0", "-10", "not-a-number"] {
            assert_eq!(
                session_replay_daily_byte_limit_from_env(&EnvSource::from_pairs([(
                    "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
                    invalid
                )])),
                DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY
            );
        }

        let dir = std::env::temp_dir().join(format!("ou-recorder-manifest-{}", Uuid::new_v4()));
        let dist = dir.join("dist");
        std::fs::create_dir_all(&dist)?;
        std::fs::write(
            dist.join("manifest.json"),
            r#"{"recorderVersion":"9.8.7-test"}"#,
        )?;
        let env = EnvSource::from_pairs([("ONEUPTIME_FILES_ROOT", dir.to_string_lossy().as_ref())]);
        let found = detect_published_recorder_version_from_env(&env);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found.as_deref(), Some("9.8.7-test"));
        Ok(())
    }
}
