//! Phase 3.5 (#13719): `ProbeAuthorization` (3 Auth Modes + Anti-Enumeration +
//! Brute-Force Limiting + 30s-Throttled `lastAlive`), Per-Process
//! `ProbeSchedulingLimiter`, All 19 `ProbeIngest/*` Route Groups, and
//! `POST /incoming-email/sendgrid/{secret}`.

#[cfg(any(test, feature = "testkit"))]
use crate::auth::MemoryJobEnqueuer;
use crate::auth::{ingestion_disabled_ok_response, JobEnqueuer, REDACTED};
use crate::probe_heartbeat::ProbeHeartbeatStores;
use crate::probe_scheduling::{
    hold_until_answered, while_answering, PROBE_SCHEDULING_BUSY_MESSAGE,
    PROBE_SCHEDULING_BUSY_RETRY_AFTER_SECS,
};
pub use crate::probe_scheduling::{
    ProbeSchedulingLane, ProbeSchedulingLimiter, ProbeSchedulingReconnect, SchedulingSlot,
};
use crate::probe_syslog_budgets::HeldBatch;
use crate::probe_work::{
    is_canonical_uuid, parse_uuid_list, DevicePollCapabilities, DiagnosticCapabilities,
    PgProbeWorkStore, DEFAULT_NETWORK_DEVICE_POLL_FETCH_LIMIT, GLOBAL_PROBE_PACKET_CAPTURE_MESSAGE,
    HOSTS, MAX_EXCLUDED_SCAN_IDS, MAX_NETWORK_DEVICE_DIAGNOSTIC_CLAIM,
    MAX_RUNNING_PACKET_CAPTURE_IDS, OPENSTACK_CLOUDS, PACKET_CAPTURE_PROBE_CONCURRENCY,
    STORAGE_ARRAYS, VCENTERS, XCP_NG,
};
use crate::secondary::LARGE_BODY_LIMIT;
use crate::secondary_decoders::build_network_flow_rows;
use crate::wire::{
    capture_request_id, client_address, ct_eq_bytes, current_request_id, declared_body_length,
    decode_http_body, header_str, json_error, json_error_with_retry_after, json_refusal,
    json_refusal_with_retry_after, to_error_reference, unexplained_server_error_parts,
    unpack_http_body, write_ch_rows, ClientPeer, WireCodecError, NO_ROOM_RETRY_AFTER_SECONDS,
    UNEXPLAINED_SERVER_ERROR_MESSAGE,
};
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Version};
use axum::middleware::{from_fn, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, SecondsFormat, Utc};
use collection_reports::CollectionReport;
use http_body_util::BodyExt as _;
use key_refusals::KeyRefusals;
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_config::{js_json, ConfigWarning, EnvSource};
use ou_db_ch::{ClickHouseClient, IngestBuffer};
use ou_http_kit::is_shipped_secret_value;
use ou_jobs::EnqueueJob;
use ou_model_hooks::packet_capture::{
    self, CompletionRecordResult, PacketCaptureDbError, NOT_RUNNING_CAPTURE_MESSAGE,
    PACKET_CAPTURE_MAX_UPLOAD_BASE64_LENGTH,
};
use ou_monitor::ingest_jobs::{
    ingest_job, jobs as ingest_jobs, PROBE_REPORTS_ONLY_ITS_OWN_RESULTS_MESSAGE,
};
use ou_monitor::probe_extras::{
    pending_work_feature, ProbeSchedulingLaneState, ProbeSchedulingMetrics,
};
use ou_monitor::probe_flow_syslog::{
    build_network_flow_v1_rows, build_probe_syslog_logs, insert_network_flows_clickhouse,
    insert_syslog_rows_clickhouse, ProbeSyslogLog,
};
use ou_monitor::probe_refusal_alarm::SchedulingOutcome;
use ou_monitor::probe_step_gate::{is_capability_declared, probe_capability};
use ou_monitor::probe_store::{
    claim_limit, monitors_due_header, read_synthetic_limit, reported_version_of,
    GlobalProbeRegistration, PgProbeStore, ProbeHeartbeat, ProbeStoreError, StoredProbe,
};
use ou_monitor::snmp_trap_queue;
use ou_monitor::telemetry_monitor::extra_ingest_jobs;
use ou_runtime::app_metrics::telemetry_ingest::{self, IngestRoute};
use ou_runtime::ingest_metrics::{ingest_metrics_middleware, route_ending, IngestRoutes};
use ou_runtime::requests::end_with_client;
use ou_runtime::turns::out_of_the_way;
use ou_security::http_guards::count_json_values;
use ou_security::wrong_key_limit::MAX_ID_LENGTH;
use ou_security::{
    ClientIpResolver, ComponentKeyKind, GzipBodyError, RequestBodyLimit, WrongComponentKeyLimit,
    WrongKeyRefusal,
};
use ou_telemetry::auth::{IngestionBudgetGate, TelemetryIngestionSwitch};
use ou_telemetry::decode_budget;
use ou_telemetry::decode_share::{in_its_share, unpack_in_share};
use ou_telemetry::named_logs::{NamedLogFiler, NamedLogProcessing, NamedService};
use ou_telemetry::otlp_codec::LogItemV3;
use ou_telemetry::otlp_http::{IngestProcessError, OtlpIngestService};
use ou_telemetry::pipelines::ScrubSidecars;
use ou_telemetry::service_resolution::{ServiceResolutionError, SERVICE_ENTITY_TYPE};
use parking_lot::{Mutex, RwLock};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::Write as _;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

mod collection_reports;
mod key_refusals;

/// Maximum opening bytes inspected for Mode 3 streaming probe credentials.
pub const MAX_REPORT_OPENING_BYTES: usize = 4096;
/// Maximum monitor responses or SNMP traps per batch POST.
pub const MAX_PROBE_BATCH_ITEMS: usize = 200;
/// Maximum network flow records per POST.
pub const MAX_NETWORK_FLOW_RECORDS: usize = 10_000;
/// Standard Retry-After seconds returned on 503 queue/storage unavailability.
pub const PROBE_QUEUE_RETRY_AFTER_SECS: u64 = 5;
/// Throttle window for fire-and-forget `lastAlive` probe heartbeat updates.
pub const PROBE_LAST_ALIVE_THROTTLE: Duration = Duration::from_secs(30);
/// Environment variable controlling when slow probe HTTP requests are logged
/// (`PROBE_INGEST_SLOW_REQUEST_THRESHOLD_IN_MS`, Node's `ProbeAuthorization.ts`).
pub const PROBE_INGEST_SLOW_REQUEST_THRESHOLD_ENV: &str =
    "PROBE_INGEST_SLOW_REQUEST_THRESHOLD_IN_MS";
/// Default threshold (10 seconds) above which a probe HTTP request logs a warning.
pub const DEFAULT_SLOW_PROBE_REQUEST_THRESHOLD_MS: u64 = 10_000;
/// Minimum accepted value for `PROBE_INGEST_SLOW_REQUEST_THRESHOLD_IN_MS` (100 ms).
pub const MIN_SLOW_PROBE_REQUEST_THRESHOLD_MS: i64 = 100;

/// Reads `PROBE_INGEST_SLOW_REQUEST_THRESHOLD_IN_MS` (default 10_000 ms, min 100 ms)
/// matching Node's `ProbeAuthorization.ts` (`#14693`).
pub fn slow_probe_request_threshold(
    env: &EnvSource,
    warnings: &mut Vec<ConfigWarning>,
) -> Duration {
    let ms = env.parse_int(
        PROBE_INGEST_SLOW_REQUEST_THRESHOLD_ENV,
        DEFAULT_SLOW_PROBE_REQUEST_THRESHOLD_MS as i64,
        Some(MIN_SLOW_PROBE_REQUEST_THRESHOLD_MS),
        None,
        warnings,
    );
    Duration::from_millis(u64::try_from(ms).unwrap_or(DEFAULT_SLOW_PROBE_REQUEST_THRESHOLD_MS))
}

/// Identical anti-enumeration error message for unknown probe ID or wrong key.
pub const WRONG_PROBE_ID_OR_KEY_MESSAGE: &str = "No probe has this ID and key. Open the probe under Monitors > Settings > Probes, copy its Probe ID and Probe Key, and set them as PROBE_ID and PROBE_KEY where the probe runs, then restart it.";
/// Error message when a request carries neither probe ID nor probe key.
pub const MISSING_PROBE_ID_OR_KEY_MESSAGE: &str = "The request did not carry a probe ID and key. Open the probe under Monitors > Settings > Probes, copy its Probe ID and Probe Key, and set them as PROBE_ID and PROBE_KEY where the probe runs.";
/// The answer while the database that holds the probes cannot be read.
pub const PROBE_NOT_LOOKED_UP_MESSAGE: &str =
    "OneUptime cannot look this probe up right now. Retry shortly.";
/// Node's answer to an address that sent too many different wrong keys for a
/// probe (`WRONG_PROBE_KEYS_MESSAGE`).
pub const WRONG_PROBE_KEYS_MESSAGE: &str = ou_security::WRONG_PROBE_KEYS_MESSAGE;
/// Node's answer to an address that sent too many different wrong
/// registration keys (`WRONG_PROBE_REGISTRATION_KEYS_MESSAGE`).
pub const WRONG_PROBE_REGISTRATION_KEYS_MESSAGE: &str =
    ou_security::WRONG_PROBE_REGISTRATION_KEYS_MESSAGE;
/// `POST /register` while `REGISTER_PROBE_KEY` is unset or shipped (`REGISTRATION_DISABLED_MESSAGE`).
pub const REGISTRATION_DISABLED_MESSAGE: &str = "Global probe registration is turned off on this installation because REGISTER_PROBE_KEY is unset or still a value shipped in the OneUptime repository. Set REGISTER_PROBE_KEY to a long random value on the OneUptime server, and give each global probe the same value, to register one.";
/// `POST /register` with a missing, shipped or wrong `registerProbeKey`
/// (`INVALID_REGISTER_PROBE_KEY_MESSAGE`).
pub const INVALID_REGISTER_PROBE_KEY_MESSAGE: &str = "Invalid or missing registerProbeKey. Set REGISTER_PROBE_KEY to a long random value on the OneUptime server and give this probe the same value.";
/// `POST /register` without a probe key (`ProbeConnectionRefusals.missingRegistrationProbeKey`).
pub const MISSING_REGISTRATION_PROBE_KEY_MESSAGE: &str = "The registration did not carry a probe key. Give this probe a long random PROBE_KEY (GLOBAL_PROBE_n_KEY in Docker Compose), then start it again.";
/// `POST /register` with a probe key the repository ships (`SHIPPED_PROBE_KEY_MESSAGE`).
pub const SHIPPED_PROBE_KEY_MESSAGE: &str = "The probe key is a value the OneUptime repository ships, which is public, so it is refused. Give this probe a long random PROBE_KEY (GLOBAL_PROBE_n_KEY in Docker Compose).";
/// The answer header saying the synthetic limit a probe sent was applied.
pub const SYNTHETIC_LIMIT_APPLIED_HEADER: &str = "x-oneuptime-synthetic-limit-applied";
/// The answer header saying when the probe's next monitor comes due.
pub const MONITORS_DUE_IN_HEADER: &str = "x-oneuptime-monitors-due-in-ms";
/// Rows a list answer says it was asked for when the request named none (`DEFAULT_LIMIT`).
pub const DEFAULT_LIST_LIMIT: u64 = 10;

// ============================================================================
// 1. Opening-Bytes JSON Credential Parser (Mode 3, <= 4 KiB)
// ============================================================================

/// Credentials extracted from the opening bytes of a probe collection JSON body.
#[derive(Clone, PartialEq, Eq)]
pub struct ProbeOpeningCredentials {
    /// Probe ID string.
    pub probe_id: String,
    /// Probe key string.
    pub probe_key: String,
}

impl std::fmt::Debug for ProbeOpeningCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeOpeningCredentials")
            .field("probe_id", &self.probe_id)
            .field("probe_key", &"[REDACTED]")
            .finish()
    }
}

/// Reads `probeKey` and `probeId` (in either order) from the opening bytes of a
/// JSON object (`<= MAX_REPORT_OPENING_BYTES`) without parsing the full payload.
pub fn parse_probe_report_opening(bytes: &[u8]) -> Option<ProbeOpeningCredentials> {
    let truncated = bytes.len() > MAX_REPORT_OPENING_BYTES;
    let slice = &bytes[..bytes.len().min(MAX_REPORT_OPENING_BYTES)];
    let text = match std::str::from_utf8(slice) {
        Ok(text) => text,
        // A valid multi-byte UTF-8 character may straddle MAX_REPORT_OPENING_BYTES;
        // trim back to the last complete character boundary (at most 3 bytes), while
        // still rejecting invalid UTF-8 bytes or truncated input below the limit.
        Err(err) if truncated && err.error_len().is_none() => {
            std::str::from_utf8(&slice[..err.valid_up_to()]).ok()?
        }
        Err(_) => return None,
    };
    let mut reader = OpeningJsonReader::new(text);

    if !reader.read_char('{') {
        return None;
    }

    let mut probe_id: Option<String> = None;
    let mut probe_key: Option<String> = None;

    for idx in 0..2 {
        if idx > 0 && !reader.read_char(',') {
            return None;
        }
        let name = reader.read_string()?;
        if !reader.read_char(':') {
            return None;
        }
        let val = reader.read_string()?;
        match name.as_str() {
            "probeId" if probe_id.is_none() => probe_id = Some(val),
            "probeKey" if probe_key.is_none() => probe_key = Some(val),
            _ => return None,
        }
    }

    let next = reader.peek_char()?;
    if next != ',' && next != '}' {
        return None;
    }

    Some(ProbeOpeningCredentials {
        probe_id: probe_id?,
        probe_key: probe_key?,
    })
}

/// The probe that a report names in its body.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct NamedProbe {
    probe_id: Option<String>,
    probe_key: Option<String>,
}

impl NamedProbe {
    /// The probe `report` names; the rest of it is passed over. `None` for one that is no JSON.
    fn of(report: &[u8]) -> Option<Self> {
        let named = js_json::from_slice(report);
        // JSON of another shape names none.
        let or_none = |_| js_json::from_slice::<IgnoredAny>(report).map(|_| Self::default());
        named.or_else(or_none).ok()
    }
}

/// The release that a report says its probe runs.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NamedVersion {
    probe_version: Option<String>,
}

struct OpeningJsonReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> OpeningJsonReader<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn read_char(&mut self, expected: char) -> bool {
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&(expected as u8)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn peek_char(&mut self) -> Option<char> {
        self.skip_ws();
        self.bytes.get(self.pos).copied().map(char::from)
    }

    fn read_string(&mut self) -> Option<String> {
        if !self.read_char('"') {
            return None;
        }
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hex_slice = self.bytes.get(self.pos..self.pos + 4)?;
                        let hex_str = std::str::from_utf8(hex_slice).ok()?;
                        let code = u16::from_str_radix(hex_str, 16).ok()?;
                        self.pos += 4;
                        let ch = char::from_u32(u32::from(code))?;
                        out.push(ch);
                    }
                    _ => return None,
                }
                continue;
            }
            if b < 0x20 {
                return None;
            }
            // Advance one UTF-8 character safely
            let remaining = std::str::from_utf8(&self.bytes[self.pos..]).ok()?;
            let ch = remaining.chars().next()?;
            out.push(ch);
            self.pos += ch.len_utf8();
        }
        None
    }
}

/// Reads URI-encoded `x-oneuptime-probe-id` and `x-oneuptime-probe-key` headers (Mode 2).
pub fn read_probe_key_headers(headers: &HeaderMap) -> Option<(Option<String>, Option<String>)> {
    let raw_id = header_str(headers, "x-oneuptime-probe-id");
    let raw_key = header_str(headers, "x-oneuptime-probe-key");
    if raw_id.is_none() && raw_key.is_none() {
        return None;
    }
    // Node's ProbeKeyHeaders.decode: decodeURIComponent, which refuses a `%`
    // not followed by two hex digits and bytes that are not UTF-8. A value
    // that is not empty never decodes to an empty one.
    let decode = |opt: Option<&str>| -> Option<String> {
        let s = opt.filter(|s| !s.is_empty())?;
        let escapes_ok = s.split('%').skip(1).all(|escape| {
            let hex = escape.as_bytes().get(..2);
            hex.is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit))
        });
        let decoded = percent_encoding::percent_decode_str(s).decode_utf8().ok();
        decoded.filter(|_| escapes_ok).map(|d| d.into_owned())
    };
    Some((decode(raw_id), decode(raw_key)))
}

// ============================================================================
// 3. Probe Registry, Inbound Email Config & ProbeIngestState
// ============================================================================

/// Registered probe record (global or project-owned).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeRecord {
    /// Probe UUID (lowercase).
    pub id: String,
    /// Probe secret key.
    pub key: String,
    /// Optional project ID (`None` for global probes).
    pub project_id: Option<String>,
    /// Display name.
    pub name: String,
    /// Optional description.
    pub description: Option<String>,
    /// Whether this is a global probe.
    pub is_global_probe: bool,
    /// Last liveness timestamp.
    pub last_alive: Option<DateTime<Utc>>,
}

/// The probe's key is a credential: never printed.
impl std::fmt::Debug for ProbeRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeRecord")
            .field("id", &self.id)
            .field("key", &REDACTED)
            .field("project_id", &self.project_id)
            .field("name", &self.name)
            .field("is_global_probe", &self.is_global_probe)
            .finish_non_exhaustive()
    }
}

/// Configuration for SendGrid inbound email webhook (`/incoming-email/sendgrid/{secret}`).
#[derive(Clone, Default)]
pub struct InboundEmailConfig {
    /// Configured inbound domain (e.g. `inbound.oneuptime.com`). `None` -> HTTP 400.
    pub domain: Option<String>,
    /// Installation webhook secret. `None` or shipped placeholder -> HTTP 503.
    pub webhook_secret: Option<String>,
}

impl std::fmt::Debug for InboundEmailConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InboundEmailConfig")
            .field("domain", &self.domain)
            .field(
                "webhook_secret",
                &self.webhook_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Shared runtime state for all 19 `ProbeIngest/*` route groups.
#[derive(Clone)]
pub struct ProbeIngestState {
    /// Registered probes indexed by lowercase probe ID.
    pub probes: Arc<RwLock<HashMap<String, ProbeRecord>>>,
    /// Global probe registration secret (`REGISTER_PROBE_KEY`).
    pub register_probe_key: Arc<RwLock<Option<String>>>,
    /// Durable job enqueuer (`PgJobEnqueuer` or `MemoryJobEnqueuer`).
    pub job_enqueuer: Arc<dyn JobEnqueuer>,
    /// ClickHouse ingest buffer (for synchronous `NetworkFlowV1` & `LogItemV3`).
    pub ingest_buffer: Arc<dyn IngestBuffer>,
    /// Per-process scheduling lane concurrency limiter.
    pub scheduling_limiter: Arc<ProbeSchedulingLimiter>,
    /// When the answer to a scheduling request asks the probe's connection to reconnect.
    pub scheduling_reconnect: Arc<ProbeSchedulingReconnect>,
    /// The different wrong probe keys and registration keys each client sent
    /// (`WrongComponentKeyLimit`): in the counter every server shares, in production.
    pub wrong_keys: Arc<WrongComponentKeyLimit>,
    /// The probes whose wrong keys were noted for their pages lately.
    key_refusals: Arc<KeyRefusals>,
    /// Who a wrong key is counted for (`TRUSTED_PROXY_HOPS`).
    pub client_ip: ClientIpResolver,
    /// Last-alive throttle tracker (`probe_id -> Instant` of last stamp).
    last_alive_stamps: Arc<Mutex<HashMap<String, Instant>>>,
    /// Count of actual `lastAlive` updates performed (useful for throttle tests).
    pub last_alive_write_count: Arc<Mutex<HashMap<String, u64>>>,
    /// Inbound email webhook configuration.
    pub inbound_email: Arc<RwLock<InboundEmailConfig>>,
    /// Node's probe tables: with them, probes are authenticated, registered,
    /// kept alive and handed their monitors and monitor tests from PostgreSQL
    /// as Node's are; without them, from `probes` (tests).
    pub probe_store: Option<Arc<PgProbeStore>>,
    /// Heartbeat persistence stores (interface addresses, replica diagnostics,
    /// recent problems, global probe fleet logs & processes, raised log level,
    /// self-monitoring, pending-work hints).
    pub heartbeat_stores: ProbeHeartbeatStores,
    /// PostgreSQL work claim store for non-monitor probe routes (#14020).
    pub work_store: Option<Arc<PgProbeWorkStore>>,
    /// What hands a probe the databases it collects for Data Observability.
    pub data_observability: Option<Arc<dyn ProbeDataObservability>>,
    /// Optional direct ClickHouse client for `NetworkFlowV1` & `LogItemV3` inserts (#14428).
    pub clickhouse: Option<Arc<ClickHouseClient>>,
    /// The ingestion budgets the syslog a probe forwards counts against.
    pub budget_gate: Option<Arc<dyn IngestionBudgetGate>>,
    /// Whether hosted billing is enabled (used for billing-aware flow device attribution).
    pub is_billing_enabled: bool,
    /// Rolling scheduling metrics recorder (#14055).
    pub scheduling_metrics: Arc<ProbeSchedulingMetrics>,
    /// The most network devices one fetch hands a probe, and what a probe
    /// that asks for no number is handed (`NETWORK_DEVICE_POLL_FETCH_LIMIT`).
    pub network_device_poll_fetch_limit: i64,
    /// Each probe's last pending count (`ProbePendingCount`).
    pub pending_counts: PendingCounts,
    /// Where the network devices that each probe claims are counted (`ProbeDevicePollRate`).
    pub device_poll_counts: Option<Arc<dyn AtomicCacheBackend>>,
    /// Whether telemetry ingestion is switched off (`DISABLE_TELEMETRY_INGESTION`): the flows
    /// and the syslog a probe forwards are then answered and dropped, as every other telemetry
    /// route's are (#15347).
    pub ingestion_switch: Arc<TelemetryIngestionSwitch>,
    /// The telemetry ingest whose services, drop filters, scrub rules and pipelines the syslog
    /// a probe forwards is filed under and read by, as every other log is. Without it this
    /// server cannot file a probe's syslog, and refuses it as not stored.
    pub otlp_service: Option<Arc<OtlpIngestService>>,
    /// Duration threshold above which probe requests emit Node's `"Slow probe request: ..."`
    /// warning (`PROBE_INGEST_SLOW_REQUEST_THRESHOLD_IN_MS`, default 10 s, `#14693`).
    pub slow_request_threshold: Duration,
}

/// How long a probe waits for its pending count when its last one is kept
/// (`PENDING_COUNT_ANSWER_WITHIN_MS`).
pub const PENDING_COUNT_ANSWER_WITHIN: Duration = Duration::from_secs(2);
/// How long a probe's last pending count is kept (`LAST_PENDING_COUNT_KEPT_FOR_SECONDS`).
pub const LAST_PENDING_COUNT_KEPT_FOR: Duration = Duration::from_secs(15 * 60);

/// Each probe's last pending count, which every `app` server keeps in Valkey
/// (`ProbePendingCount.ts`): what a probe is answered when a count is refused a slot, fails or
/// is slow. Never 0, which would scale its KEDA autoscaler down: three reads that fail drop it
/// to one replica.
#[derive(Clone, Default)]
pub struct PendingCounts {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for PendingCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingCounts")
            .field("is_kept", &self.cache.is_some())
            .finish()
    }
}

impl PendingCounts {
    /// Counts kept in `cache`.
    pub fn in_cache(cache: Arc<dyn CacheBackend>) -> Self {
        Self { cache: Some(cache) }
    }

    fn key(probe_id: &str) -> String {
        format!("probe-pending-count-{probe_id}")
    }

    /// The probe's last count, when one is kept and is a whole number.
    pub async fn last(&self, probe_id: &str) -> Option<i64> {
        let cache = self.cache.as_ref()?;
        match cache.get(&Self::key(probe_id)).await {
            Ok(Some(value)) if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
                value.parse().ok()
            }
            Ok(_) => None,
            Err(error) => {
                tracing::debug!(%error, "could not read probe {probe_id}'s last pending count");
                None
            }
        }
    }

    /// Keeps the probe's count for [`LAST_PENDING_COUNT_KEPT_FOR`].
    pub async fn keep(&self, probe_id: &str, count: i64) {
        let Some(cache) = &self.cache else {
            return;
        };
        let kept = cache
            .set(
                &Self::key(probe_id),
                count.max(0).to_string(),
                LAST_PENDING_COUNT_KEPT_FOR,
            )
            .await;
        if let Err(error) = kept {
            tracing::debug!(%error, "could not keep probe {probe_id}'s pending count");
        }
    }
}

impl std::fmt::Debug for ProbeIngestState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeIngestState")
            .field("buffered_bytes", &self.ingest_buffer.buffered_bytes())
            .field("scheduling_limiter", &self.scheduling_limiter)
            .field("has_probe_store", &self.probe_store.is_some())
            .field("has_work_store", &self.work_store.is_some())
            .field("has_clickhouse", &self.clickhouse.is_some())
            .finish()
    }
}

impl ProbeIngestState {
    /// Constructs a `ProbeIngestState` with default scheduling & wrong-key limiters.
    pub fn new(job_enqueuer: Arc<dyn JobEnqueuer>, ingest_buffer: Arc<dyn IngestBuffer>) -> Self {
        let scheduling_limiter = Arc::new(ProbeSchedulingLimiter::default());
        observe_scheduling_lanes(&scheduling_limiter);
        Self {
            probes: Arc::new(RwLock::new(HashMap::new())),
            register_probe_key: Arc::new(RwLock::new(None)),
            job_enqueuer,
            ingest_buffer,
            scheduling_limiter,
            scheduling_reconnect: Arc::new(ProbeSchedulingReconnect::default()),
            wrong_keys: Arc::new(WrongComponentKeyLimit::in_memory()),
            key_refusals: Arc::default(),
            client_ip: ClientIpResolver::default(),
            last_alive_stamps: Arc::new(Mutex::new(HashMap::new())),
            last_alive_write_count: Arc::new(Mutex::new(HashMap::new())),
            inbound_email: Arc::new(RwLock::new(InboundEmailConfig::default())),
            probe_store: None,
            heartbeat_stores: ProbeHeartbeatStores::default(),
            work_store: None,
            data_observability: None,
            clickhouse: None,
            budget_gate: None,
            is_billing_enabled: false,
            scheduling_metrics: Arc::new(ProbeSchedulingMetrics::new("oneuptime-app")),
            network_device_poll_fetch_limit: DEFAULT_NETWORK_DEVICE_POLL_FETCH_LIMIT,
            pending_counts: PendingCounts::default(),
            device_poll_counts: None,
            ingestion_switch: Arc::new(TelemetryIngestionSwitch::new(false)),
            otlp_service: None,
            slow_request_threshold: Duration::from_millis(DEFAULT_SLOW_PROBE_REQUEST_THRESHOLD_MS),
        }
        .observing_scheduling_lanes()
    }

    /// Has the scheduling metrics report what the limiter's lanes hold
    /// (`ProbeSchedulingMetrics.observe`): requests running, waiting, and the slots each
    /// lane has, by Node's lane names.
    fn observing_scheduling_lanes(self) -> Self {
        let limiter = Arc::downgrade(&self.scheduling_limiter);
        self.scheduling_metrics.observe(Arc::new(move |name: &str| {
            let Some(lane) = ProbeSchedulingLane::ALL
                .into_iter()
                .find(|lane| lane.name() == name)
            else {
                return ProbeSchedulingLaneState::default();
            };
            limiter
                .upgrade()
                .map(|limiter| ProbeSchedulingLaneState {
                    running: limiter.active_count(lane) as u64,
                    waiting: limiter.waiting_count(lane) as u64,
                    max_concurrent_requests: limiter.limits(lane).max_running as u64,
                })
                .unwrap_or_default()
        }));
        self
    }

    /// Counts the different wrong probe keys and registration keys each client sends in
    /// `limit` (the counter every server shares, in production).
    pub fn with_wrong_component_keys(mut self, limit: Arc<WrongComponentKeyLimit>) -> Self {
        self.wrong_keys = limit;
        self
    }

    /// Serves probes from Node's probe tables.
    pub fn with_probe_store(mut self, store: PgProbeStore) -> Self {
        if self.heartbeat_stores.pending_work_hints.is_none() {
            self.heartbeat_stores.pending_work_hints = store.pending_work_hints().cloned();
        }
        self.probe_store = Some(Arc::new(store));
        self
    }

    /// Attaches heartbeat persistence stores (`ProbeReplicaDiagnosticsStore`,
    /// `ProbeRecentProblemsStore`, `ProbeCheckInLogLines`, `ProbeCheckInProcess`,
    /// `ProbeRaisedLogLevel`, `ProbeSelfMonitoring`, `ProbePendingWorkHints`).
    pub fn with_heartbeat_stores(mut self, stores: ProbeHeartbeatStores) -> Self {
        self.heartbeat_stores = stores;
        self
    }

    /// Attaches the PostgreSQL work claim store for non-monitor probe routes.
    pub fn with_work_store(mut self, work_store: PgProbeWorkStore) -> Self {
        self.work_store = Some(Arc::new(work_store));
        self
    }

    /// Attaches a direct ClickHouse client for synchronous probe flow & syslog inserts.
    pub fn with_clickhouse(mut self, clickhouse: ClickHouseClient) -> Self {
        self.clickhouse = Some(Arc::new(clickhouse));
        self
    }

    /// Reads whether telemetry ingestion is switched off from `switch`.
    #[must_use]
    pub fn with_ingestion_switch(mut self, switch: Arc<TelemetryIngestionSwitch>) -> Self {
        self.ingestion_switch = switch;
        self
    }

    /// Files the syslog a probe forwards under its devices' telemetry services, through
    /// `service`'s drop filters, scrub rules and pipelines, as every other log is filed.
    #[must_use]
    pub fn with_otlp_service(mut self, service: Arc<OtlpIngestService>) -> Self {
        self.otlp_service = Some(service);
        self
    }

    /// Counts the syslog a probe forwards against its projects' ingestion budgets.
    pub fn with_budget_gate(mut self, gate: Arc<dyn IngestionBudgetGate>) -> Self {
        self.budget_gate = Some(gate);
        self
    }

    /// Configures whether hosted billing is enabled for flow attribution.
    pub fn with_billing_enabled(mut self, enabled: bool) -> Self {
        self.is_billing_enabled = enabled;
        self
    }

    /// Attaches a [`ProbeSchedulingMetrics`] recorder.
    pub fn with_scheduling_metrics(mut self, metrics: ProbeSchedulingMetrics) -> Self {
        self.scheduling_metrics = Arc::new(metrics);
        self.observing_scheduling_lanes()
    }

    /// Hands a probe at most `limit` network devices a fetch, and that many
    /// to a probe that asks for none (`NETWORK_DEVICE_POLL_FETCH_LIMIT`).
    pub fn with_network_device_poll_fetch_limit(mut self, limit: i64) -> Self {
        self.network_device_poll_fetch_limit = limit.max(1);
        self
    }

    /// Sets the threshold above which probe requests log Node's slow-request warning
    /// (`PROBE_INGEST_SLOW_REQUEST_THRESHOLD_IN_MS`).
    pub fn with_slow_request_threshold(mut self, threshold: Duration) -> Self {
        self.slow_request_threshold = threshold;
        self
    }

    /// Keeps each probe's last pending count in `cache` (Valkey, or the process's own).
    pub fn with_pending_count_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.pending_counts = PendingCounts::in_cache(cache);
        self
    }

    /// Counts the network devices that each probe claims in `cache`.
    pub fn with_device_poll_counts(mut self, cache: Arc<dyn AtomicCacheBackend>) -> Self {
        self.device_poll_counts = Some(cache);
        self
    }

    /// Holds the probes' requests for work to `limiter`, whose lanes are then read as
    /// OneUptime's own metrics, and by the scheduling view whichever of the two was given first.
    pub fn with_scheduling_limiter(mut self, limiter: ProbeSchedulingLimiter) -> Self {
        let limiter = Arc::new(limiter);
        observe_scheduling_lanes(&limiter);
        self.scheduling_limiter = limiter;
        self.observing_scheduling_lanes()
    }

    /// Whether a heartbeat of this probe was written (or is being written)
    /// within the last 30 seconds, so the next one is not.
    #[cfg(any(test, feature = "testkit"))]
    pub fn is_last_alive_throttled(&self, probe_id: &str) -> bool {
        self.last_alive_stamps
            .lock()
            .get(probe_id)
            .is_some_and(|stamped| stamped.elapsed() < PROBE_LAST_ALIVE_THROTTLE)
    }

    /// Creates an in-memory `ProbeIngestState` for tests.
    #[cfg(any(test, feature = "testkit"))]
    pub fn in_memory() -> (
        Self,
        Arc<MemoryJobEnqueuer>,
        Arc<crate::auth::MemoryIngestBuffer>,
    ) {
        let jobs = Arc::new(MemoryJobEnqueuer::new());
        let buf = Arc::new(crate::auth::MemoryIngestBuffer::new());
        let state = Self::new(jobs.clone(), buf.clone());
        (state, jobs, buf)
    }

    /// Inserts or replaces a probe record.
    #[cfg(any(test, feature = "testkit"))]
    pub fn register_probe(&self, mut probe: ProbeRecord) {
        probe.id = probe.id.trim().to_ascii_lowercase();
        self.probes.write().insert(probe.id.clone(), probe);
    }

    /// Sets `REGISTER_PROBE_KEY`.
    pub fn set_register_probe_key(&self, key: Option<String>) {
        *self.register_probe_key.write() = key;
    }

    /// Configures inbound email domain & secret.
    pub fn set_inbound_email(&self, domain: Option<String>, webhook_secret: Option<String>) {
        *self.inbound_email.write() = InboundEmailConfig {
            domain,
            webhook_secret,
        };
    }

    /// Fire-and-forget 30s-throttled `lastAlive` stamp (`ProbeService.updateLastAlive`):
    /// a heartbeat that fails to be written is logged, and the next request writes it.
    fn stamp_last_alive_throttled(&self, probe_id: &str, heartbeat: ProbeHeartbeat) {
        let now = Instant::now();
        let should_stamp = {
            let mut stamps = self.last_alive_stamps.lock();
            match stamps.get(probe_id) {
                Some(prev) if now.duration_since(*prev) < PROBE_LAST_ALIVE_THROTTLE => false,
                _ => {
                    stamps.insert(probe_id.to_string(), now);
                    true
                }
            }
        };
        if !should_stamp {
            return;
        }
        let writes = Arc::clone(&self.last_alive_write_count);
        let id = probe_id.to_string();
        if let Some(store) = self.probe_store.clone() {
            let stamps = Arc::clone(&self.last_alive_stamps);
            ou_runtime::requests::spawn(async move {
                match store.record_heartbeat(&id, &heartbeat).await {
                    Ok(()) => *writes.lock().entry(id).or_insert(0) += 1,
                    Err(err) => {
                        tracing::error!(error = %err, "Failed to update lastAlive for probe {id}");
                        stamps.lock().remove(&id);
                    }
                }
            });
        } else {
            let probes = Arc::clone(&self.probes);
            ou_runtime::requests::spawn(async move {
                // Probes are never removed, so the one a request
                // authenticated as is still there.
                probes
                    .write()
                    .entry(id.clone())
                    .and_modify(|p| p.last_alive = Some(Utc::now()));
                *writes.lock().entry(id).or_insert(0) += 1;
            });
        }
    }

    /// Writes, throttled, that a probe is alive, where its request came from and which release
    /// the request says it runs, if it says any.
    fn record_request_of(
        &self,
        probe: &ProbeRecord,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
        reported_version: Option<Option<String>>,
    ) {
        let egress_ip_address = self.client_ip.resolve(headers, peer);
        self.stamp_last_alive_throttled(
            &probe.id,
            ProbeHeartbeat {
                reported_version,
                egress_ip_address,
            },
        );
    }

    /// Core constant-time probe authentication with placeholder rejection,
    /// brute-force rate limiting and anti-enumeration 400s. `version` is the release that the
    /// request says the probe runs, asked for when the key is wrong.
    async fn verify_credentials(
        &self,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
        probe_id: Option<&str>,
        probe_key: Option<&str>,
        version: impl FnOnce() -> Option<String> + Send,
    ) -> Result<ProbeRecord, Response> {
        let id_raw = probe_id.map(str::trim).unwrap_or("");
        let key_raw = probe_key.map(str::trim).unwrap_or("");
        if id_raw.is_empty() || key_raw.is_empty() {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                MISSING_PROBE_ID_OR_KEY_MESSAGE,
            ));
        }
        // The log and the notes of refused probes keep the id as it was sent, and anybody can send
        // one. No probe has an id this long.
        if id_raw.len() > MAX_ID_LENGTH {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                WRONG_PROBE_ID_OR_KEY_MESSAGE,
            ));
        }

        let probe_id_norm = id_raw.to_ascii_lowercase();
        record_probe_id_for_timing(&probe_id_norm);
        // A client that sent too many different wrong keys for this probe is refused
        // before its key is looked up (`WrongComponentKeyLimit.checkBeforeLookup`).
        let client = client_address(headers, peer, &self.client_ip);
        let check = self
            .wrong_keys
            .check_before_lookup(ComponentKeyKind::Probe, &client, &probe_id_norm)
            .await
            .map_err(|refusal| wrong_probe_keys_refusal(&refusal))?;

        // Shipped/placeholder keys and mismatched keys all share the exact same
        // anti-enumeration refusal and brute-force accounting path.
        let found = if is_shipped_secret_value(Some(key_raw)) {
            None
        } else if let Some(store) = &self.probe_store {
            // Node compares the key as sent.
            let presented = probe_key.unwrap_or_default();
            store
                .find_probe_by_key(&probe_id_norm, presented)
                .await
                .map_err(|error| probe_not_looked_up(&error))?
                .map(|stored| probe_record(stored, presented))
        } else {
            self.probes.read().get(&probe_id_norm).cloned().filter(|p| {
                !is_shipped_secret_value(Some(&p.key))
                    && ct_eq_bytes(p.key.as_bytes(), key_raw.as_bytes())
            })
        };

        // Too many different wrong keys for this probe from this client: refused, whichever
        // key this request carries. A wrong key is counted only for a probe there is, and a
        // probe that still holds an old key sends that one key, so it is never refused for it.
        let refusal = self
            .wrong_keys
            .check_component_key(&check, probe_key, found.is_some(), || {
                self.has_probe_with_id(&probe_id_norm)
            })
            .await;
        if let Some(refusal) = refusal {
            return Err(wrong_probe_keys_refusal(&refusal));
        }
        found.ok_or_else(|| {
            let key = probe_key.unwrap_or_default().to_string();
            let address = self.client_ip.resolve(headers, peer);
            self.note_refused_key(probe_id_norm, key, address, version);
            json_error(StatusCode::BAD_REQUEST, WRONG_PROBE_ID_OR_KEY_MESSAGE)
        })
    }

    /// Whether a probe of this id exists (`ProbeService.hasProbeWithId`); a probe that
    /// cannot be looked up is counted as one, as its key could be right.
    async fn has_probe_with_id(&self, probe_id: &str) -> bool {
        match &self.probe_store {
            Some(store) => store.has_probe_with_id(probe_id).await.unwrap_or(true),
            None => self.probes.read().contains_key(probe_id),
        }
    }

    /// Authorizes standard JSON probe routes (Mode 2 header OR Mode 1 body).
    async fn authorize_json_request(
        &self,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
        body: &Bytes,
    ) -> Result<(ProbeRecord, Value), Response> {
        // Mode 2: Check headers BEFORE parsing body if headers are present
        let header_probe = if let Some((hid, hkey)) = read_probe_key_headers(headers) {
            Some(
                self.verify_credentials(headers, peer, hid.as_deref(), hkey.as_deref(), || None)
                    .await?,
            )
        } else {
            None
        };

        let (max_wire, max_decoded) = (LARGE_BODY_LIMIT, LARGE_BODY_LIMIT);
        let decoded = match unpack_http_body(headers, body, max_wire, max_decoded, false).await {
            Ok(b) => b,
            Err(WireCodecError::TooLarge { max_bytes }) => {
                return Err(json_error(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!("Probe body exceeds {max_bytes} bytes."),
                ))
            }
            Err(err) => return Err(json_error(StatusCode::BAD_REQUEST, err.to_string())),
        };

        // Counted before it is parsed.
        count_json_values(&decoded, RequestBodyLimit::large())
            .map_err(IntoResponse::into_response)?;
        let not_json = || json_error(StatusCode::BAD_REQUEST, "Probe body must be valid JSON.");
        let probe = if let Some(probe) = header_probe {
            probe
        } else {
            // Mode 1: Body `probeId` + `probeKey`, checked before the rest of it is read.
            let named = NamedProbe::of(&decoded).ok_or_else(not_json)?;
            let (id, key) = (named.probe_id.as_deref(), named.probe_key.as_deref());
            let version = || {
                js_json::from_slice::<NamedVersion>(&decoded)
                    .ok()?
                    .probe_version
            };
            self.verify_credentials(headers, peer, id, key, version)
                .await?
        };
        let mut json_body: Value = js_json::from_slice(&decoded).map_err(|_| not_json())?;
        // The release is in the body, also of a probe that sends its key in the headers.
        self.record_request_of(&probe, headers, peer, reported_version_of(&json_body));
        if let Some(fields) = json_body.as_object_mut() {
            leave_out_the_key(fields);
        }
        Ok((probe, json_body))
    }

    /// Authorizes a collection before its body is read (Node's `PROBE_COLLECTION_MIDDLEWARES`,
    /// #10222, #10260): a probe its headers name is checked before a byte of the body is read,
    /// and then has its body read whole; an older probe, which names itself only at the start of
    /// its report, has its body read no further than that opening until the key there is checked.
    /// A client without the right key is refused after a few kilobytes at most, however large,
    /// compressed or shaped the body it sends; the rest of it is never read.
    async fn authorize_collection_request(
        &self,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
        mut body: Body,
    ) -> Result<(ProbeRecord, Map<String, Value>), Response> {
        let (probe, read_so_far) = if let Some((hid, hkey)) = read_probe_key_headers(headers) {
            let probe = self
                .verify_credentials(headers, peer, hid.as_deref(), hkey.as_deref(), || None)
                .await?;
            (probe, Vec::new())
        } else {
            let opening = read_report_opening(headers, &mut body).await?;
            let credentials = parse_probe_report_opening(&opening.inflated).ok_or_else(|| {
                json_error(StatusCode::BAD_REQUEST, MISSING_PROBE_ID_OR_KEY_MESSAGE)
            })?;
            let probe = self
                .verify_credentials(
                    headers,
                    peer,
                    Some(&credentials.probe_id),
                    Some(&credentials.probe_key),
                    || None,
                )
                .await?;
            (probe, opening.sent)
        };
        // Before the body is read, which takes a while when it is large. The release it names is
        // kept from the probe's other requests.
        self.record_request_of(&probe, headers, peer, None);

        let sent = read_rest_of_collection(headers, body, read_so_far).await?;
        let unpack = || CollectionReport::unpack(headers, sent);
        // What it comes to is not known before.
        let report = unpack_in_share(out_of_the_way(LARGE_BODY_LIMIT, unpack))
            .await
            .map_err(|no_room| {
                json_error_with_retry_after(
                    StatusCode::SERVICE_UNAVAILABLE,
                    no_room.to_string(),
                    NO_ROOM_RETRY_AFTER_SECONDS,
                )
            })??;
        let mut fields = report.into_fields()?;
        leave_out_the_key(&mut fields);
        Ok((probe, fields))
    }
}

/// What is kept or queued of a report says which probe sent it, and not by which key.
fn leave_out_the_key(report: &mut Map<String, Value>) {
    report.remove("probeKey");
}

/// How many of a report's first bytes, as sent, are read for its opening at most
/// (`MAX_BYTES_READ_FOR_OPENING`): what a socket read holds. Any compressor writes an opening of a
/// few kilobytes in a few kilobytes, so only a body made to inflate to nothing reaches it, and its
/// opening is then what those bytes inflated to.
pub const MAX_BYTES_READ_FOR_OPENING: usize = 64 * 1024;

/// Node's refusal of a body compressed in a way it does not inflate (`encodingUnsupported`).
pub const ENCODING_UNSUPPORTED_MESSAGE: &str = "The request body is compressed in a way OneUptime does not read, so this did not finish. Send it uncompressed, or with a Content-Encoding of gzip or deflate.";

/// A collection larger than a probe may send.
fn collection_too_large(max_bytes: usize) -> Response {
    json_error(
        StatusCode::PAYLOAD_TOO_LARGE,
        format!("Collection body exceeds {max_bytes} bytes."),
    )
}

/// A report's opening (`RequestBodyOpening`, its first step): what was read of the body for it,
/// as sent, and what that inflated to, no more than an opening's bytes.
struct ReportOpening {
    sent: Vec<u8>,
    inflated: Vec<u8>,
}

/// Where an opening inflates to: it keeps the first `MAX_REPORT_OPENING_BYTES`, and refuses more,
/// which stops the inflate there.
struct OpeningSink(Vec<u8>);

impl OpeningSink {
    fn is_full(&self) -> bool {
        self.0.len() >= MAX_REPORT_OPENING_BYTES
    }
}

impl std::io::Write for OpeningSink {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let room = MAX_REPORT_OPENING_BYTES.saturating_sub(self.0.len());
        if room == 0 {
            return Err(std::io::Error::other("the opening is read"));
        }
        let taken = data.len().min(room);
        self.0.extend_from_slice(&data[..taken]);
        Ok(taken)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// What an opening is read through, by the body's `Content-Encoding` (`decoderFor`): inflated for
/// gzip (any encoding that names it) and deflate, as it is for none.
enum OpeningInflate {
    Plain(OpeningSink),
    Gzip(flate2::write::GzDecoder<OpeningSink>),
    Deflate(flate2::write::ZlibDecoder<OpeningSink>),
}

impl OpeningInflate {
    /// The inflate for `encoding`, or Node's 415 for one it does not read.
    fn for_encoding(encoding: Option<&str>) -> Result<Self, Response> {
        let encoding = encoding.unwrap_or("").trim().to_ascii_lowercase();
        let sink = OpeningSink(Vec::new());
        if encoding.contains("gzip") {
            return Ok(Self::Gzip(flate2::write::GzDecoder::new(sink)));
        }
        match encoding.as_str() {
            "" | "identity" => Ok(Self::Plain(sink)),
            "deflate" => Ok(Self::Deflate(flate2::write::ZlibDecoder::new(sink))),
            _ => Err((
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                Json(json!({ "error": ENCODING_UNSUPPORTED_MESSAGE })),
            )
                .into_response()),
        }
    }

    fn sink(&self) -> &OpeningSink {
        match self {
            Self::Plain(sink) => sink,
            Self::Gzip(decoder) => decoder.get_ref(),
            Self::Deflate(decoder) => decoder.get_ref(),
        }
    }

    /// Inflates `data` into the opening until it is full; a body that does not inflate is
    /// refused in Node's words (#10597). Bytes past the end of a compressed stream add nothing to
    /// its opening: the whole body is inflated again, and judged, once its probe is known.
    fn take(&mut self, data: &[u8]) -> Result<(), Response> {
        if self.sink().is_full() {
            return Ok(());
        }
        let written = match self {
            Self::Plain(sink) => sink.write_all(data),
            Self::Gzip(decoder) => decoder.write_all(data).and_then(|()| decoder.flush()),
            Self::Deflate(decoder) => decoder.write_all(data).and_then(|()| decoder.flush()),
        };
        match written {
            Ok(()) => Ok(()),
            Err(_) if self.sink().is_full() => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::WriteZero => Ok(()),
            Err(_) => Err(GzipBodyError::CorruptGzip.into_response()),
        }
    }

    /// What the body inflated to so far: at most an opening's bytes.
    fn opening(&self) -> Vec<u8> {
        self.sink().0.clone()
    }
}

/// Reads a report's opening (`RequestBodyOpening`, step 1): its first `MAX_REPORT_OPENING_BYTES`
/// as it inflates - all of it when it is shorter, or what `MAX_BYTES_READ_FOR_OPENING` bytes as
/// sent inflated to - and no further. Nothing is counted or parsed, so neither the shape of the
/// body nor its size costs more.
async fn read_report_opening(
    headers: &HeaderMap,
    body: &mut Body,
) -> Result<ReportOpening, Response> {
    let mut inflate = OpeningInflate::for_encoding(header_str(headers, "content-encoding"))?;
    let mut sent: Vec<u8> = Vec::new();
    while !inflate.sink().is_full() && sent.len() < MAX_BYTES_READ_FOR_OPENING {
        let Some(frame) = body.frame().await else {
            break;
        };
        let Ok(frame) = frame else {
            return Err(StatusCode::BAD_REQUEST.into_response());
        };
        let Ok(data) = frame.into_data() else {
            continue;
        };
        if sent.len().saturating_add(data.len()) > LARGE_BODY_LIMIT {
            return Err(collection_too_large(LARGE_BODY_LIMIT));
        }
        sent.extend_from_slice(&data);
        inflate.take(&data)?;
    }
    Ok(ReportOpening {
        sent,
        inflated: inflate.opening(),
    })
}

/// Reads the rest of a collection whose probe is known, after `read_so_far`, held to a
/// collection's size as sent: a declared length past it is refused before more is read, and a
/// body that grows past it at the chunk that does.
async fn read_rest_of_collection(
    headers: &HeaderMap,
    mut body: Body,
    mut sent: Vec<u8>,
) -> Result<Vec<u8>, Response> {
    if declared_body_length(headers).is_some_and(|declared| declared > LARGE_BODY_LIMIT as u64) {
        return Err(collection_too_large(LARGE_BODY_LIMIT));
    }
    while let Some(frame) = body.frame().await {
        let Ok(frame) = frame else {
            return Err(StatusCode::BAD_REQUEST.into_response());
        };
        if let Ok(data) = frame.into_data() {
            if sent.len().saturating_add(data.len()) > LARGE_BODY_LIMIT {
                return Err(collection_too_large(LARGE_BODY_LIMIT));
            }
            sent.extend_from_slice(&data);
        }
    }
    Ok(sent)
}

/// Builds the Axum router mounting all 19 `ProbeIngest/*` route groups under
/// `["/probe-ingest", "/ingestor", "/"]` and `IncomingEmail` under
/// `["/probe-ingest", "/"]` only.
pub fn router(state: ProbeIngestState) -> Router {
    let probe_routes = Router::new()
        // 1. Register
        .route("/register", post(probe_register))
        // 2. Probe core routes
        .route("/alive", post(probe_alive))
        .route("/probe/pending-work", post(probe_pending_work))
        .route(
            "/probe/status-report/offline",
            post(probe_status_report_offline),
        )
        .route("/probe/response/ingest", post(probe_response_ingest))
        .route(
            "/probe/response/ingest-batch",
            post(probe_response_ingest_batch),
        )
        .route("/probe/snmp-trap", post(probe_snmp_trap))
        .route("/probe/snmp-trap/batch", post(probe_snmp_trap_batch))
        .route(
            "/probe/response/monitor-test-ingest/{testId}",
            post(probe_monitor_test_ingest),
        )
        .route("/metrics/queue-size", post(probe_metrics_queue_size))
        // 3. Monitor routes
        .route("/monitor/pending-count", post(monitor_pending_count))
        // Monitors handed to a probe that left would go unchecked until they are due again.
        .route(
            "/monitor/list",
            post(monitor_list).layer(from_fn(end_with_client)),
        )
        .route("/monitor-test/list", post(monitor_test_list))
        // 4. NetworkDevicePoll
        .route("/probe/network-device/list", post(network_device_list))
        .route(
            "/probe/network-device/response/ingest",
            post(network_device_ingest),
        )
        .route(
            "/probe/network-device/response/ingest-batch",
            post(network_device_ingest_batch),
        )
        // 5. NetworkDeviceDiagnostic
        .route(
            "/probe/network-device-diagnostic/list",
            post(network_device_diagnostic_list),
        )
        .route(
            "/probe/network-device-diagnostic/response/ingest",
            post(network_device_diagnostic_ingest),
        )
        // 6. DiscoveryScan
        .route("/probe/discovery-scan/list", post(discovery_scan_list))
        .route("/probe/discovery-scan/result", post(discovery_scan_result))
        // 7. PacketCapture
        .route(
            "/probe/packet-capture/capability",
            post(packet_capture_capability),
        )
        .route("/probe/packet-capture/list", post(packet_capture_list))
        .route(
            "/probe/packet-capture/response/ingest",
            post(packet_capture_ingest),
        )
        // 8. SnmpTrapReceiver
        .route("/probe/snmp-trap/receiver", post(snmp_trap_receiver))
        // 9. NetworkFlow and 10. Syslog: telemetry, dropped while its ingestion is switched off.
        .route(
            "/probe/network-flow",
            post(probe_network_flow).route_layer(axum::middleware::from_fn_with_state(
                state.ingestion_switch.clone(),
                answer_while_ingestion_is_switched_off,
            )),
        )
        .route(
            "/probe/syslog",
            post(probe_syslog).route_layer(axum::middleware::from_fn_with_state(
                state.ingestion_switch.clone(),
                answer_while_ingestion_is_switched_off,
            )),
        )
        // 11-15. All 5 collection routers: host, vmware, xcp-ng, storage-array, openstack
        .route("/probe/host/work", collection_work(&HOSTS))
        .route("/probe/host/collection", post(host_collection_ingest))
        .route("/probe/host/test", post(host_collection_test))
        .route("/probe/vmware/work", collection_work(&VCENTERS))
        .route("/probe/vmware/collection", post(vmware_collection_ingest))
        .route("/probe/vmware/test", post(vmware_collection_test))
        .route("/probe/xcp-ng/work", collection_work(&XCP_NG))
        .route("/probe/xcp-ng/collection", post(xcpng_collection_ingest))
        .route("/probe/xcp-ng/test", post(xcpng_collection_test))
        .route(
            "/probe/storage-array/work",
            collection_work(&STORAGE_ARRAYS),
        )
        .route(
            "/probe/storage-array/collection",
            post(storage_array_collection_ingest),
        )
        .route(
            "/probe/storage-array/test",
            post(storage_array_collection_test),
        )
        .route("/probe/openstack/work", collection_work(&OPENSTACK_CLOUDS))
        .route(
            "/probe/openstack/collection",
            post(openstack_collection_ingest),
        )
        .route("/probe/openstack/test", post(openstack_collection_test))
        // 16. OpenStackChecks
        .route("/probe/openstack/checks/work", post(openstack_checks_work))
        .route(
            "/probe/openstack/checks/report",
            post(openstack_checks_report),
        )
        // 17. DataSecurity
        .route("/probe/data-security/work", post(data_security_work))
        .route("/probe/data-security/result", post(data_security_result))
        // 18. DataObservability
        .route(
            "/probe/data-observability/work",
            post(data_observability_work),
        )
        .route(
            "/probe/data-observability/result",
            post(data_observability_result),
        )
        .with_state(state.clone())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            answer_scheduled_request,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            observe_probe_request_duration,
        ));

    // 19. IncomingEmail: mounted under ["/probe-ingest", "/"] ONLY (not "/ingestor")
    let email_routes = Router::new()
        .route(
            "/incoming-email/sendgrid/{secret}",
            post(incoming_email_sendgrid),
        )
        .with_state(state);

    Router::new()
        .nest(
            "/probe-ingest",
            probe_routes.clone().merge(email_routes.clone()),
        )
        .nest("/ingestor", probe_routes.clone())
        .merge(probe_routes)
        .merge(email_routes)
        .layer(axum::middleware::from_fn(capture_request_id))
        .layer(axum::middleware::from_fn_with_state(
            probe_ingest_route as IngestRoutes,
            ingest_metrics_middleware,
        ))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
}

/// While telemetry ingestion is switched off, a probe's flows and syslog are answered `200 {}` and
/// dropped before their batch is read or their probe asked for, and counted as refused
/// (`TelemetryIngestionDisabled.middleware`, mounted first on both routes).
async fn answer_while_ingestion_is_switched_off(
    State(switch): State<Arc<TelemetryIngestionSwitch>>,
    request: Request,
    next: Next,
) -> Response {
    if switch.is_disabled() {
        return ingestion_disabled_ok_response();
    }
    next.run(request).await
}

/// The probe routes that take in telemetry, counted in the telemetry ingestion metrics as Node
/// counted them: the flows and the syslog a probe forwards.
fn probe_ingest_route(method: &Method, path: &str) -> Option<IngestRoute> {
    if method != Method::POST {
        return None;
    }
    route_ending(
        path,
        &[
            (
                "/probe/network-flow",
                IngestRoute::new("probe", "probe-network-flow"),
            ),
            ("/probe/syslog", IngestRoute::new("logs", "probe-syslog")),
        ],
    )
}

fn queue_unavailable_503() -> Response {
    json_error_with_retry_after(
        StatusCode::SERVICE_UNAVAILABLE,
        "OneUptime's monitoring queue is temporarily unavailable. Retry shortly.",
        PROBE_QUEUE_RETRY_AFTER_SECS,
    )
}

async fn enqueue_or_503(state: &ProbeIngestState, queue: &str, payload: Value) -> Response {
    enqueue_job_or_503(state, EnqueueJob::new(queue, payload)).await
}

async fn enqueue_job_or_503(state: &ProbeIngestState, job: EnqueueJob) -> Response {
    match state.job_enqueuer.enqueue(&job).await {
        Ok(_) => (StatusCode::OK, Json(json!({}))).into_response(),
        Err(_) => queue_unavailable_503(),
    }
}

/// Queues a batch's jobs together and says how many it held.
async fn enqueue_batch_or_503(state: &ProbeIngestState, jobs: &[EnqueueJob]) -> Response {
    match state.job_enqueuer.enqueue_many(jobs).await {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "result": "processing", "accepted": jobs.len() })),
        )
            .into_response(),
        Err(_) => queue_unavailable_503(),
    }
}

/// Reads the probe requests running in each lane of `limiter`, and those waiting for a slot,
/// as OneUptime's own metrics (`probe.scheduling.running` and `.waiting`).
fn observe_scheduling_lanes(limiter: &Arc<ProbeSchedulingLimiter>) {
    use ou_runtime::app_metrics::probe;
    let lanes_of =
        |limiter: std::sync::Weak<ProbeSchedulingLimiter>,
         read: fn(&ProbeSchedulingLimiter, ProbeSchedulingLane) -> usize| {
            move || {
                limiter
                    .upgrade()
                    .map(|limiter| {
                        ProbeSchedulingLane::ALL
                            .iter()
                            .map(|lane| {
                                (
                                    read(&limiter, *lane) as f64,
                                    vec![("lane".to_string(), lane.name().to_string())],
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }
        };
    probe::SCHEDULING_RUNNING.observe(lanes_of(
        Arc::downgrade(limiter),
        ProbeSchedulingLimiter::active_count,
    ));
    probe::SCHEDULING_WAITING.observe(lanes_of(
        Arc::downgrade(limiter),
        ProbeSchedulingLimiter::waiting_count,
    ));
}

/// How many network devices one fetch may hand a probe
/// (`getDevicePollRequestLimit`): what it asked for, whole, never more than
/// `fetch_limit`; `fetch_limit` when it asked for no number of 1 or more, as
/// a probe from before #9499 does.
fn network_device_poll_request_limit(requested: Option<&Value>, fetch_limit: i64) -> i64 {
    let fetch_limit = fetch_limit.max(1);
    let Some(asked) = requested
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 1.0)
    else {
        return fetch_limit;
    };
    let whole = asked.floor();
    if whole >= fetch_limit as f64 {
        fetch_limit
    } else {
        whole as i64
    }
}

/// A slot in the lane for the probe `probe_id` (`ProbeSchedulingMiddleware.limit`), once one
/// is free, kept until the request's answer is decided ([`answer_scheduled_request`]); or the
/// answer a busy lane gives - its queue full, or the wait too long: 429 with Retry-After to a
/// probe that retries when busy, else `busy_answer`. Either way nothing is claimed for a
/// refused request: what it would have been handed stays due.
async fn scheduling_slot(
    state: &ProbeIngestState,
    lane: ProbeSchedulingLane,
    probe_id: &str,
    body: &Value,
    required_capability: &str,
    busy_answer: Value,
) -> Result<Option<SchedulingSlot>, Response> {
    // From the first probe request this replica schedules, it writes its view for the
    // others to read (`ProbeSchedulingFleetMetrics.ensurePublishing`).
    state.scheduling_metrics.ensure_publishing();
    let asked_at = Instant::now();
    match state.scheduling_limiter.acquire(lane, probe_id).await {
        Ok(slot) => {
            state
                .scheduling_metrics
                .record_slot_wait(lane.name(), asked_at.elapsed().as_secs_f64() * 1000.0);
            state.scheduling_metrics.note_outcome(
                lane.name(),
                SchedulingOutcome::Granted,
                Some(probe_id),
            );
            Ok(hold_until_answered(slot))
        }
        Err(refusal) => {
            state
                .scheduling_metrics
                .record_refusal(lane.name(), refusal.is_queue_full());
            state.scheduling_metrics.note_outcome(
                lane.name(),
                SchedulingOutcome::Refused,
                Some(probe_id),
            );
            state.scheduling_limiter.note_busy(lane);
            if is_capability_declared(body, required_capability) {
                return Err(json_error_with_retry_after(
                    StatusCode::TOO_MANY_REQUESTS,
                    PROBE_SCHEDULING_BUSY_MESSAGE,
                    PROBE_SCHEDULING_BUSY_RETRY_AFTER_SECS,
                ));
            }
            Err((StatusCode::OK, Json(busy_answer)).into_response())
        }
    }
}

tokio::task_local! {
    static PROBE_ID_FOR_TIMING: Arc<Mutex<Option<String>>>;
}

fn record_probe_id_for_timing(probe_id: &str) {
    let _ = PROBE_ID_FOR_TIMING.try_with(|cell| {
        let mut slot = cell.lock();
        if slot.is_none() {
            *slot = Some(probe_id.to_string());
        }
    });
}

struct ProbeRequestTimingGuard {
    route: String,
    probe_id: Arc<Mutex<Option<String>>>,
    started_at: Instant,
    threshold: Duration,
    settled: bool,
}

impl ProbeRequestTimingGuard {
    fn format_slow_warning(route: &str, probe_id: &str, duration_ms: u128) -> String {
        format!(
            "Slow probe request: {route} for probe {probe_id} took {duration_ms}ms to answer. Probes give up on their own deadline (45s by default) and are flagged Disconnected shortly after."
        )
    }

    fn format_aborted_warning(route: &str, probe_id: &str, duration_ms: u128) -> String {
        format!(
            "Probe {probe_id} gave up on {route} after {duration_ms}ms — this server never sent a response. The probe's timeout is server-side, not a network fault on the probe's end."
        )
    }

    fn finish(mut self) {
        self.settled = true;
        let elapsed = self.started_at.elapsed();
        if elapsed < self.threshold {
            return;
        }
        let Some(probe_id) = self.probe_id.lock().clone() else {
            return;
        };
        let duration_ms = elapsed.as_millis();
        tracing::warn!(
            route = %self.route,
            probe_id = %probe_id,
            duration_ms = duration_ms,
            "{}",
            Self::format_slow_warning(&self.route, &probe_id, duration_ms)
        );
    }
}

impl Drop for ProbeRequestTimingGuard {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        let Some(probe_id) = self.probe_id.lock().clone() else {
            return;
        };
        let duration_ms = self.started_at.elapsed().as_millis();
        tracing::warn!(
            route = %self.route,
            probe_id = %probe_id,
            duration_ms = duration_ms,
            "{}",
            Self::format_aborted_warning(&self.route, &probe_id, duration_ms)
        );
    }
}

/// Times every probe request and logs the two outcomes that prove a Disconnected probe's
/// timeout is server-side: a response slower than `PROBE_INGEST_SLOW_REQUEST_THRESHOLD_IN_MS`,
/// and a probe that hung up before this server answered (Node's `ProbeAuthorization.ts`, `#14693`).
async fn observe_probe_request_duration(
    State(state): State<ProbeIngestState>,
    request: Request,
    next: Next,
) -> Response {
    let route = request
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| "unknown route".to_string());
    let initial_probe_id = read_probe_key_headers(request.headers())
        .and_then(|(id, _)| id)
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty());
    let probe_id_cell = Arc::new(Mutex::new(initial_probe_id));
    let guard = ProbeRequestTimingGuard {
        route,
        probe_id: Arc::clone(&probe_id_cell),
        started_at: Instant::now(),
        threshold: state.slow_request_threshold,
        settled: false,
    };
    let response = PROBE_ID_FOR_TIMING
        .scope(probe_id_cell, next.run(request))
        .await;
    guard.finish();
    response
}

/// Serves a probe request, and once its answer is decided gives back the scheduling slot
/// it held. While requests wait in that slot's lane, the answer asks the probe's connection
/// to reconnect (`Connection: close`, at most one answer of a lane every 100 ms), so the
/// probe's next request opens a new connection, which may reach an `app` server with room
/// (`ProbeSchedulingReconnect`, #11121). A request answered busy holds no slot, and is not
/// asked.
async fn answer_scheduled_request(
    State(state): State<ProbeIngestState>,
    request: Request,
    next: Next,
) -> Response {
    // HTTP/2 has no Connection header: its connections are not asked.
    let keeps_alive = request.version() <= Version::HTTP_11;
    let (mut response, slot) = while_answering(next.run(request)).await;
    if let Some(lane) = slot.as_ref().map(SchedulingSlot::lane) {
        let waiting = state.scheduling_limiter.waiting_count(lane);
        if keeps_alive
            && state
                .scheduling_reconnect
                .should_ask_to_reconnect(lane, waiting)
        {
            response
                .headers_mut()
                .insert(header::CONNECTION, HeaderValue::from_static("close"));
            state.scheduling_metrics.record_reconnect_asked(lane.name());
        }
    }
    drop(slot);
    response
}

/// A list answer as Node's `Response.sendEntityArrayResponse` gives it to a
/// request that named no `skip` or `limit`.
fn entity_list(items: Vec<Value>) -> Value {
    let count = items.len();
    json!({ "data": items, "count": count, "skip": 0, "limit": DEFAULT_LIST_LIMIT })
}

/// A failure nothing explains, answered as Node's error handler answers one:
/// a 500 that keeps the cause out of the answer.
fn unexplained_failure() -> Response {
    json_refusal(
        StatusCode::INTERNAL_SERVER_ERROR,
        UNEXPLAINED_SERVER_ERROR_MESSAGE,
    )
}

/// A probe that cannot be looked up, as while the database restarts: a 503 with `Retry-After`,
/// so that the probe keeps what this request carried and sends it again.
fn probe_not_looked_up(error: &ProbeStoreError) -> Response {
    tracing::error!(%error, "A probe could not be looked up on the database.");
    json_refusal_with_retry_after(
        StatusCode::SERVICE_UNAVAILABLE,
        PROBE_NOT_LOOKED_UP_MESSAGE,
        PROBE_QUEUE_RETRY_AFTER_SECS,
    )
}

/// A failure of the probe tables, answered as Node's error handler answers
/// the route's `next(err)`; the cause is logged.
fn store_failure(err: &ProbeStoreError) -> Response {
    tracing::error!(error = %err, "A probe request failed on the probe tables.");
    let mut answer = err.to_wire_error();
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if let Some(req_id) = current_request_id() {
        if status == StatusCode::INTERNAL_SERVER_ERROR
            && answer.body.get("error").and_then(Value::as_str)
                == Some(UNEXPLAINED_SERVER_ERROR_MESSAGE)
        {
            let (msg, reference) = unexplained_server_error_parts(Some(&req_id));
            answer.body.insert("error".to_string(), Value::String(msg));
            if let Some(r) = reference {
                answer
                    .body
                    .insert("reference".to_string(), Value::String(r));
            }
        } else if (500..=599).contains(&status.as_u16()) && !answer.body.contains_key("reference") {
            if let Some(r) = to_error_reference(&req_id) {
                answer
                    .body
                    .insert("reference".to_string(), Value::String(r));
            }
        }
    }
    let mut response = (status, Json(Value::Object(answer.body))).into_response();
    let retry_after = answer
        .retry_after
        .and_then(|value| HeaderValue::from_str(&value).ok());
    response
        .headers_mut()
        .extend(retry_after.map(|value| (header::RETRY_AFTER, value)));
    response
}

/// A client refused for the different wrong keys it sent for one probe: 429, when it may try
/// again in `Retry-After`, and what to do (`WrongComponentKeyLimit.answerRefusal`).
fn wrong_probe_keys_refusal(refusal: &WrongKeyRefusal) -> Response {
    json_error_with_retry_after(
        StatusCode::TOO_MANY_REQUESTS,
        WRONG_PROBE_KEYS_MESSAGE,
        refusal.retry_after_seconds,
    )
}

/// The probe a key check found in Node's tables, holding the key it presented.
fn probe_record(stored: StoredProbe, presented_key: &str) -> ProbeRecord {
    ProbeRecord {
        id: stored.id,
        key: presented_key.to_string(),
        project_id: stored.project_id,
        name: stored.name,
        description: stored.description,
        is_global_probe: stored.is_global_probe,
        last_alive: stored.last_alive,
    }
}

mod data_observability;
mod handlers_collection;
mod handlers_probe;
mod inbound_email;
mod no_browser;

pub use data_observability::ProbeDataObservability;
use data_observability::{data_observability_result, data_observability_work};
use handlers_collection::*;
pub use handlers_collection::{
    too_many_network_flow_records_message, PROBE_NETWORK_FLOW_STORAGE_UNAVAILABLE_MESSAGE,
    PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE, UNREADABLE_NETWORK_FLOW_BATCH_MESSAGE,
    UNREADABLE_SYSLOG_BATCH_MESSAGE,
};
use handlers_probe::*;
pub use inbound_email::INVALID_INBOUND_EMAIL_RECIPIENT_MESSAGE;
use inbound_email::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_database_too_busy_to_answer_asks_the_probe_to_retry() {
        // Node answers a ServiceUnavailableException with a 503 and Retry-After.
        let busy = ProbeStoreError::Write(ou_db_pg::DbError::ServiceUnavailable(
            "too busy".to_string(),
        ));
        let response = store_failure(&busy);
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response
                .headers()
                .get(header::RETRY_AFTER)
                .map(HeaderValue::as_bytes),
            Some(&b"5"[..])
        );
    }

    #[test]
    fn probe_ingest_secrets_are_redacted_in_debug() {
        let creds = ProbeOpeningCredentials {
            probe_id: "probe-1".to_string(),
            probe_key: "super-secret-probe-key".to_string(),
        };
        let creds_dbg = format!("{creds:?}");
        assert!(creds_dbg.contains("[REDACTED]"));
        assert!(!creds_dbg.contains("super-secret-probe-key"));

        let email_cfg = InboundEmailConfig {
            domain: Some("inbound.example.com".to_string()),
            webhook_secret: Some("sendgrid-secret-xyz".to_string()),
        };
        let cfg_dbg = format!("{email_cfg:?}");
        assert!(cfg_dbg.contains("[REDACTED]"));
        assert!(!cfg_dbg.contains("sendgrid-secret-xyz"));
    }

    #[test]
    fn network_device_poll_fetch_limit_bounds_each_fetch_and_feeds_older_probes() {
        let read = |value: Option<&str>| {
            let env = ou_config::EnvSource::from_pairs(
                value.map(|value| ("NETWORK_DEVICE_POLL_FETCH_LIMIT", value)),
            );
            let mut warnings = Vec::new();
            let limit = crate::probe_work::network_device_poll_fetch_limit(&env, &mut warnings);
            (limit, warnings.len())
        };
        assert_eq!(read(None), (250, 0));
        assert_eq!(read(Some("")), (250, 0));
        assert_eq!(read(Some("1000")), (1000, 0));
        assert_eq!(read(Some("0")), (250, 1));
        assert_eq!(read(Some("lots")), (250, 1));

        // What a probe asks for, whole, never more than the limit.
        let asked = |limit: Value, fetch_limit| {
            network_device_poll_request_limit(Some(&limit), fetch_limit)
        };
        assert_eq!(asked(json!(100), 250), 100);
        assert_eq!(asked(json!(12.7), 250), 12);
        assert_eq!(asked(json!(400), 250), 250);
        // Above Node's old 250 once the setting raises it.
        assert_eq!(asked(json!(600), 1000), 600);
        // A probe from before #9499 asks for no number: it is handed the limit.
        assert_eq!(network_device_poll_request_limit(None, 250), 250);
        assert_eq!(network_device_poll_request_limit(None, 1000), 1000);
        for nothing in [json!(0), json!(-5), json!("50"), json!(null)] {
            assert_eq!(asked(nothing.clone(), 250), 250, "{nothing}");
        }

        // The state hands it on.
        let (state, _, _) = ProbeIngestState::in_memory();
        assert_eq!(state.network_device_poll_fetch_limit, 250);
        let state = state.with_network_device_poll_fetch_limit(0);
        assert_eq!(state.network_device_poll_fetch_limit, 1);
    }

    #[test]
    fn slow_probe_request_threshold_reads_env_and_validates_minimum() {
        let read = |value: Option<&str>| {
            let env =
                EnvSource::from_pairs(value.map(|v| (PROBE_INGEST_SLOW_REQUEST_THRESHOLD_ENV, v)));
            let mut warnings = Vec::new();
            let threshold = slow_probe_request_threshold(&env, &mut warnings);
            (threshold, warnings.len())
        };
        assert_eq!(read(None), (Duration::from_millis(10_000), 0));
        assert_eq!(read(Some("")), (Duration::from_millis(10_000), 0));
        assert_eq!(read(Some("100")), (Duration::from_millis(100), 0));
        assert_eq!(read(Some("2500")), (Duration::from_millis(2_500), 0));
        assert_eq!(read(Some("99")), (Duration::from_millis(10_000), 1));
        assert_eq!(read(Some("fast")), (Duration::from_millis(10_000), 1));

        let (state, _, _) = ProbeIngestState::in_memory();
        assert_eq!(state.slow_request_threshold, Duration::from_millis(10_000));
        let state = state.with_slow_request_threshold(Duration::from_millis(250));
        assert_eq!(state.slow_request_threshold, Duration::from_millis(250));
    }

    #[test]
    fn slow_and_aborted_probe_request_timing_guard_emits_node_warnings() {
        use std::io;
        use tracing_subscriber::fmt::MakeWriter;

        #[derive(Clone, Default)]
        struct BufWriter(Arc<Mutex<Vec<u8>>>);
        struct GuardWriter(Arc<Mutex<Vec<u8>>>);
        impl io::Write for GuardWriter {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.lock().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        impl<'a> MakeWriter<'a> for BufWriter {
            type Writer = GuardWriter;
            fn make_writer(&'a self) -> Self::Writer {
                GuardWriter(Arc::clone(&self.0))
            }
        }

        let buf = BufWriter::default();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .with_writer(buf.clone())
            .finish();

        tracing::subscriber::with_default(subscriber, || {
            // Fast settled request -> silent
            let fast = ProbeRequestTimingGuard {
                route: "/alive".to_string(),
                probe_id: Arc::new(Mutex::new(Some("probe-fast".to_string()))),
                started_at: Instant::now(),
                threshold: Duration::from_secs(60),
                settled: false,
            };
            fast.finish();

            // Slow settled request -> logs Node's exact slow warning
            let slow = ProbeRequestTimingGuard {
                route: "/monitor/list".to_string(),
                probe_id: Arc::new(Mutex::new(Some("probe-slow".to_string()))),
                started_at: Instant::now() - Duration::from_millis(250),
                threshold: Duration::from_millis(100),
                settled: false,
            };
            slow.finish();

            // Dropped before finish -> logs Node's exact client-gave-up warning
            let aborted = ProbeRequestTimingGuard {
                route: "/probe/response/ingest".to_string(),
                probe_id: Arc::new(Mutex::new(Some("probe-drop".to_string()))),
                started_at: Instant::now() - Duration::from_millis(120),
                threshold: Duration::from_secs(60),
                settled: false,
            };
            drop(aborted);
        });

        let logged = String::from_utf8_lossy(&buf.0.lock()).into_owned();
        assert!(
            !logged.contains("probe-fast"),
            "fast request must not warn: {logged}"
        );
        assert!(
            logged.contains("Slow probe request: /monitor/list for probe probe-slow took"),
            "missing slow warning: {logged}"
        );
        assert!(
            logged.contains("Probe probe-drop gave up on /probe/response/ingest after"),
            "missing gave-up warning: {logged}"
        );
    }

    #[test]
    fn probe_ingest_helpers_cover_store_failure_and_handlers_utilities() {
        let resp = store_failure(&ProbeStoreError::Database(sqlx::Error::RowNotFound));
        assert!(resp.status().as_u16() >= 400);
        assert_eq!(
            handlers_probe::read_named_probe_id(Some(&json!(" P1 "))).as_deref(),
            Some("p1")
        );
        assert_eq!(
            handlers_probe::read_named_probe_id(Some(
                &json!({ "_type": "ObjectID", "value": " P2 " })
            ))
            .as_deref(),
            Some("p2")
        );
        assert_eq!(handlers_probe::read_named_probe_id(Some(&json!({}))), None);
        assert_eq!(
            handlers_probe::work_store_failure(&sqlx::Error::RowNotFound).status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(handlers_collection::attribute_text(json!("hi")), "hi");
        assert_eq!(handlers_collection::attribute_text(json!(42)), "42");
        assert!(handlers_collection::log_item_of(&json!({})).is_none());
    }

    #[tokio::test]
    async fn probe_collection_and_discovery_handlers_cover_validation_and_fallback_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use axum::body::Body;
        use axum::http::{Method, Request};
        use tower::ServiceExt;

        let (state, enqueuer, _buf) = ProbeIngestState::in_memory();
        state.register_probe(ProbeRecord {
            id: "00000000-0000-0000-0000-000000000011".to_string(),
            key: "probe-key-1".to_string(),
            project_id: Some("00000000-0000-0000-0000-000000000001".to_string()),
            name: "p1".to_string(),
            description: None,
            is_global_probe: false,
            last_alive: None,
        });
        let app = router(state);
        let send = |uri: &'static str, body: Value| {
            let app = app.clone();
            async move {
                let req = Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))?;
                let resp = app.oneshot(req).await?;
                Ok::<StatusCode, Box<dyn std::error::Error>>(resp.status())
            }
        };
        let auth = |extra: Value| {
            let mut m = extra.as_object().cloned().unwrap_or_default();
            m.insert(
                "probeId".to_string(),
                json!("00000000-0000-0000-0000-000000000011"),
            );
            m.insert("probeKey".to_string(), json!("probe-key-1"));
            Value::Object(m)
        };

        // packet_capture_ingest validation errors & enqueue fallbacks
        let cap_id = "00000000-0000-0000-0000-000000000022";
        assert_eq!(
            send(
                "/probe/packet-capture/response/ingest",
                auth(json!({ "packetCaptureId": "not-uuid", "status": "Failed" }))
            )
            .await?,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send(
                "/probe/packet-capture/response/ingest",
                auth(
                    json!({ "packetCaptureId": cap_id, "statusMessage": 123, "status": "Failed" })
                )
            )
            .await?,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send(
                "/probe/packet-capture/response/ingest",
                auth(json!({ "packetCaptureId": cap_id, "status": "Bogus" }))
            )
            .await?,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send("/probe/packet-capture/response/ingest", auth(json!({ "packetCaptureId": cap_id, "status": "Completed", "pcapBase64": "!!!not-base64!!!" }))).await?,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send(
                "/probe/packet-capture/response/ingest",
                auth(
                    json!({ "packetCaptureId": cap_id, "status": "Completed", "pcapBase64": 999 })
                )
            )
            .await?,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send("/probe/packet-capture/response/ingest", auth(json!({ "packetCaptureId": cap_id, "status": "Failed", "statusMessage": "no nic" }))).await?,
            StatusCode::OK
        );
        assert_eq!(
            send(
                "/probe/packet-capture/response/ingest",
                auth(json!({ "packetCaptureId": cap_id, "status": "Completed", "pcapBase64": "" }))
            )
            .await?,
            StatusCode::OK
        );

        // snmp_trap_receiver without work_store
        assert_eq!(
            send("/probe/snmp-trap/receiver", auth(json!({}))).await?,
            StatusCode::OK
        );

        // probe_network_flow validation errors
        assert_eq!(
            send("/probe/network-flow", auth(json!({ "flowRecords": [] }))).await?,
            StatusCode::BAD_REQUEST
        );
        let too_many: Vec<Value> = (0..=MAX_NETWORK_FLOW_RECORDS).map(|_| json!({})).collect();
        assert_eq!(
            send(
                "/probe/network-flow",
                auth(json!({ "flowRecords": too_many }))
            )
            .await?,
            StatusCode::BAD_REQUEST
        );

        // discovery_scan_list invalid excludeScanIds
        assert_eq!(
            send(
                "/probe/discovery-scan/list",
                auth(json!({ "excludeScanIds": ["not-uuid"] }))
            )
            .await?,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send(
                "/probe/discovery-scan/list",
                auth(json!({ "excludeScanIds": "not-list" }))
            )
            .await?,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send(
                "/probe/discovery-scan/list",
                auth(json!({ "excludeScanIds": [cap_id] }))
            )
            .await?,
            StatusCode::OK
        );

        // network_device_list without work_store
        assert_eq!(
            send("/probe/network-device/list", auth(json!({}))).await?,
            StatusCode::OK
        );
        assert!(enqueuer.snapshot().len() >= 2);

        // store_failure inside capture_request_id attaches "reference" to both 500 & 503 answers
        let err_router = Router::new()
            .route(
                "/err500",
                axum::routing::get(|| async {
                    store_failure(&ProbeStoreError::Database(sqlx::Error::RowNotFound))
                }),
            )
            .route(
                "/err503",
                axum::routing::get(|| async {
                    store_failure(&ProbeStoreError::Write(
                        ou_db_pg::DbError::ServiceUnavailable("probe db busy".to_string()),
                    ))
                }),
            )
            .layer(axum::middleware::from_fn(capture_request_id));
        for (path, expected_status) in [
            ("/err500", StatusCode::INTERNAL_SERVER_ERROR),
            ("/err503", StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let req = Request::builder()
                .method(Method::GET)
                .uri(path)
                .header("x-request-id", "a1b2c3d4-probe-store-1234")
                .body(Body::empty())?;
            let resp = err_router.clone().oneshot(req).await?;
            assert_eq!(resp.status(), expected_status);
            let bytes = axum::body::to_bytes(resp.into_body(), 4096).await?;
            let body: Value = serde_json::from_slice(&bytes)?;
            assert!(
                body.get("reference").and_then(Value::as_str).is_some(),
                "expected error reference in {body}"
            );
        }
        Ok(())
    }
}
