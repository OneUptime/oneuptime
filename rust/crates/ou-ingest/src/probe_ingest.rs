//! Phase 3.5 (#13719): `ProbeAuthorization` (3 Auth Modes + Anti-Enumeration +
//! Brute-Force Limiting + 30s-Throttled `lastAlive`), Per-Process
//! `ProbeSchedulingLimiter`, All 19 `ProbeIngest/*` Route Groups, and
//! `POST /incoming-email/sendgrid/{secret}`.

use crate::auth::{ingestion_disabled_ok_response, JobEnqueuer, MemoryJobEnqueuer, REDACTED};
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
    is_canonical_uuid, parse_uuid_list, PgProbeWorkStore, DEFAULT_NETWORK_DEVICE_POLL_FETCH_LIMIT,
    GLOBAL_PROBE_PACKET_CAPTURE_MESSAGE, MAX_EXCLUDED_SCAN_IDS,
    MAX_NETWORK_DEVICE_DIAGNOSTIC_CLAIM, MAX_RUNNING_PACKET_CAPTURE_IDS,
    PACKET_CAPTURE_PROBE_CONCURRENCY,
};
use crate::secondary::LARGE_BODY_LIMIT;
use crate::secondary_decoders::build_network_flow_rows;
use crate::wire::{
    capture_request_id, client_address, ct_eq_bytes, current_request_id, declared_body_length,
    decode_http_body, header_str, json_error, json_error_with_retry_after, json_refusal,
    parse_multipart_form, to_error_reference, unexplained_server_error_parts, write_ch_rows,
    ClientPeer, WireCodecError, UNEXPLAINED_SERVER_ERROR_MESSAGE,
};
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Version};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, SecondsFormat, Utc};
use http_body_util::BodyExt as _;
use ou_cache::CacheBackend;
use ou_config::{ConfigWarning, EnvSource};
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
use ou_monitor::probe_store::{
    claim_limit, monitors_due_header, read_synthetic_limit, reported_version_of,
    GlobalProbeRegistration, PgProbeStore, ProbeHeartbeat, ProbeStoreError, StoredProbe,
};
use ou_monitor::telemetry_monitor::extra_ingest_jobs;
use ou_network_events::mark_network_event;
use ou_runtime::app_metrics::telemetry_ingest::{self, IngestRoute};
use ou_runtime::ingest_metrics::{ingest_metrics_middleware, route_ending, IngestRoutes};
use ou_security::{
    ClientIpResolver, ComponentKeyKind, GzipBodyError, JsonElementLimit, JsonElementTally,
    RequestBodyLimit, WrongComponentKeyLimit, WrongKeyRefusal,
};
use ou_telemetry::auth::{IngestionBudgetGate, TelemetryIngestionSwitch};
use ou_telemetry::named_logs::{named_log_retention_date, NamedLogProcessing, NamedService};
use ou_telemetry::otlp_codec::LogItemV3;
use ou_telemetry::otlp_http::OtlpIngestService;
use ou_telemetry::pipelines::ScrubSidecars;
use ou_telemetry::service_resolution::SERVICE_ENTITY_TYPE;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::Write as _;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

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
    let slice = &bytes[..bytes.len().min(MAX_REPORT_OPENING_BYTES)];
    let text = std::str::from_utf8(slice).ok()?;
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
            client_ip: ClientIpResolver::default(),
            last_alive_stamps: Arc::new(Mutex::new(HashMap::new())),
            last_alive_write_count: Arc::new(Mutex::new(HashMap::new())),
            inbound_email: Arc::new(RwLock::new(InboundEmailConfig::default())),
            probe_store: None,
            heartbeat_stores: ProbeHeartbeatStores::default(),
            work_store: None,
            clickhouse: None,
            budget_gate: None,
            is_billing_enabled: false,
            scheduling_metrics: Arc::new(ProbeSchedulingMetrics::new("oneuptime-app")),
            network_device_poll_fetch_limit: DEFAULT_NETWORK_DEVICE_POLL_FETCH_LIMIT,
            pending_counts: PendingCounts::default(),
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
    pub fn is_last_alive_throttled(&self, probe_id: &str) -> bool {
        self.last_alive_stamps
            .lock()
            .get(probe_id)
            .is_some_and(|stamped| stamped.elapsed() < PROBE_LAST_ALIVE_THROTTLE)
    }

    /// Creates an in-memory `ProbeIngestState` for tests.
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
            tokio::spawn(async move {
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
            tokio::spawn(async move {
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

    /// Core constant-time probe authentication with placeholder rejection,
    /// brute-force rate limiting, anti-enumeration 400s, and throttled `lastAlive`.
    async fn verify_credentials(
        &self,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
        probe_id: Option<&str>,
        probe_key: Option<&str>,
        reported_version: Option<Option<String>>,
    ) -> Result<ProbeRecord, Response> {
        let id_raw = probe_id.map(str::trim).unwrap_or("");
        let key_raw = probe_key.map(str::trim).unwrap_or("");
        if id_raw.is_empty() || key_raw.is_empty() {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                MISSING_PROBE_ID_OR_KEY_MESSAGE,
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
                .map_err(|_| unexplained_failure())?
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
        let Some(probe) = found else {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                WRONG_PROBE_ID_OR_KEY_MESSAGE,
            ));
        };
        let egress_ip_address = self.client_ip.resolve(headers, peer);
        self.stamp_last_alive_throttled(
            &probe.id,
            ProbeHeartbeat {
                reported_version,
                egress_ip_address,
            },
        );
        Ok(probe)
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
                self.verify_credentials(headers, peer, hid.as_deref(), hkey.as_deref(), None)
                    .await?,
            )
        } else {
            None
        };

        let decoded =
            match decode_http_body(headers, body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false) {
                Ok(b) => b,
                Err(WireCodecError::TooLarge { max_bytes }) => {
                    return Err(json_error(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        format!("Probe body exceeds {max_bytes} bytes."),
                    ))
                }
                Err(err) => return Err(json_error(StatusCode::BAD_REQUEST, err.to_string())),
            };

        let json_body: Value = serde_json::from_slice(&decoded)
            .map_err(|_| json_error(StatusCode::BAD_REQUEST, "Probe body must be valid JSON."))?;

        if let Some(probe) = header_probe {
            return Ok((probe, json_body));
        }

        // Mode 1: Body `probeId` + `probeKey`
        let bid = json_body.get("probeId").and_then(Value::as_str);
        let bkey = json_body.get("probeKey").and_then(Value::as_str);
        let version = reported_version_of(&json_body);
        let probe = self
            .verify_credentials(headers, peer, bid, bkey, version)
            .await?;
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
    ) -> Result<(ProbeRecord, Value), Response> {
        let (probe, read_so_far) = if let Some((hid, hkey)) = read_probe_key_headers(headers) {
            let probe = self
                .verify_credentials(headers, peer, hid.as_deref(), hkey.as_deref(), None)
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
                    None,
                )
                .await?;
            (probe, opening.sent)
        };

        let sent = read_rest_of_collection(headers, body, read_so_far).await?;
        let decoded =
            match decode_http_body(headers, &sent, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false) {
                Ok(b) => b,
                Err(WireCodecError::TooLarge { max_bytes }) => {
                    return Err(collection_too_large(max_bytes));
                }
                Err(err) => return Err(json_error(StatusCode::BAD_REQUEST, err.to_string())),
            };
        // Counted before it is parsed, up to a collection's values (`REPORT_REQUEST_BODY_LIMIT`).
        let limit = RequestBodyLimit::report();
        let mut tally = JsonElementTally::new(limit);
        if !tally.add(&decoded) {
            let (passed, most) = match tally.count().passed {
                Some(JsonElementLimit::ObjectsArraysAndStrings) => (
                    JsonElementLimit::ObjectsArraysAndStrings,
                    limit.objects_arrays_and_strings,
                ),
                _ => (JsonElementLimit::Values, limit.values),
            };
            return Err(GzipBodyError::TooManyJsonValues {
                passed,
                limit: most,
            }
            .into_response());
        }
        let parsed: Value = serde_json::from_slice(&decoded).map_err(|_| {
            json_error(
                StatusCode::BAD_REQUEST,
                "Collection body must be valid JSON.",
            )
        })?;
        Ok((probe, parsed))
    }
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
        .route("/monitor/list", post(monitor_list))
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
        .route("/probe/host/work", post(host_work))
        .route("/probe/host/collection", post(host_collection_ingest))
        .route("/probe/host/test", post(host_collection_test))
        .route("/probe/vmware/work", post(vmware_work))
        .route("/probe/vmware/collection", post(vmware_collection_ingest))
        .route("/probe/vmware/test", post(vmware_collection_test))
        .route("/probe/xcp-ng/work", post(xcp_ng_work))
        .route("/probe/xcp-ng/collection", post(xcpng_collection_ingest))
        .route("/probe/xcp-ng/test", post(xcpng_collection_test))
        .route("/probe/storage-array/work", post(storage_array_work))
        .route(
            "/probe/storage-array/collection",
            post(storage_array_collection_ingest),
        )
        .route(
            "/probe/storage-array/test",
            post(storage_array_collection_test),
        )
        .route("/probe/openstack/work", post(openstack_work))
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

fn probe_has_capability(body: &Value, cap: &str) -> bool {
    body.get("probeCapabilities")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .any(|c| c.eq_ignore_ascii_case(cap))
        })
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
            if probe_has_capability(body, required_capability) {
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
    if let Some(lane) = slot.as_ref().and_then(SchedulingSlot::lane) {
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

// ============================================================================
// 4. Route Handlers
// ============================================================================

async fn probe_register(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let expected_reg = state.register_probe_key.read().clone();
    let Some(expected_reg_key) = expected_reg.filter(|k| !is_shipped_secret_value(Some(k))) else {
        return json_error(StatusCode::BAD_REQUEST, REGISTRATION_DISABLED_MESSAGE);
    };

    let data: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "Registration body must be JSON."),
    };
    let presented_reg = data
        .get("registerProbeKey")
        .and_then(Value::as_str)
        .unwrap_or("");
    if presented_reg.is_empty() || is_shipped_secret_value(Some(presented_reg)) {
        return json_error(StatusCode::BAD_REQUEST, INVALID_REGISTER_PROBE_KEY_MESSAGE);
    }

    // Nor one guess after another: a client may present only so many different wrong
    // registration keys, and once it has, every registration it sends is refused until its
    // window ends, the right key too (`WrongComponentKeyLimit.checkRegistrationKey`).
    let is_right = ct_eq_bytes(presented_reg.as_bytes(), expected_reg_key.as_bytes());
    let client = client_address(&headers, peer, &state.client_ip);
    if let Some(refusal) = state
        .wrong_keys
        .check_registration_key(&client, Some(presented_reg), is_right)
        .await
    {
        return json_error_with_retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            WRONG_PROBE_REGISTRATION_KEYS_MESSAGE,
            refusal.retry_after_seconds,
        );
    }
    if !is_right {
        return json_error(StatusCode::BAD_REQUEST, INVALID_REGISTER_PROBE_KEY_MESSAGE);
    }

    // `!data["probeKey"]` is missing; a value that is no text is no key the
    // repository could not have shipped (`isShippedSecretValue`).
    let probe_key = match data.get("probeKey") {
        None | Some(Value::Null | Value::Bool(false)) => None,
        Some(Value::String(key)) if key.is_empty() => None,
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => None,
        Some(Value::String(key)) => Some(key.clone()),
        Some(_) => Some(String::new()),
    };
    let Some(probe_key) = probe_key else {
        return json_error(
            StatusCode::BAD_REQUEST,
            MISSING_REGISTRATION_PROBE_KEY_MESSAGE,
        );
    };
    if is_shipped_secret_value(Some(&probe_key)) {
        return json_error(StatusCode::BAD_REQUEST, SHIPPED_PROBE_KEY_MESSAGE);
    }

    let name = data
        .get("probeName")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let description = data
        .get("probeDescription")
        .and_then(Value::as_str)
        .map(ToString::to_string);

    if let Some(store) = &state.probe_store {
        let registration = GlobalProbeRegistration {
            probe_key,
            name,
            description,
        };
        return match store.register_global_probe(&registration).await {
            Ok(registered) => (StatusCode::OK, Json(registered.answer())).into_response(),
            Err(err) => store_failure(&err),
        };
    }

    let name = name.as_deref().unwrap_or("Global Probe").to_string();
    let mut probes = state.probes.write();
    if let Some(existing) = probes
        .values_mut()
        .find(|p| p.is_global_probe && ct_eq_bytes(p.key.as_bytes(), probe_key.as_bytes()))
    {
        existing.name = name;
        existing.description = description;
        existing.last_alive = Some(Utc::now());
        return (
            StatusCode::OK,
            Json(json!({ "_id": existing.id, "message": "Probe already registered" })),
        )
            .into_response();
    }

    let new_id = Uuid::new_v4().to_string();
    probes.insert(
        new_id.clone(),
        ProbeRecord {
            id: new_id.clone(),
            key: probe_key,
            project_id: None,
            name,
            description,
            is_global_probe: true,
            last_alive: Some(Utc::now()),
        },
    );

    (
        StatusCode::OK,
        Json(json!({ "_id": new_id, "message": "Probe registered successfully" })),
    )
        .into_response()
}

async fn enqueue_authenticated_probe(
    state: &ProbeIngestState,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    body: &Bytes,
    job_type: &str,
    payload_field: &str,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(headers, peer, body).await?;
    Ok(enqueue_or_503(
        state,
        job_type,
        json!({ "probeId": probe.id, payload_field: data }),
    )
    .await)
}

async fn record_pending_work_hint(
    state: &ProbeIngestState,
    probe_id: &str,
    feature: &str,
    has_work: bool,
    poll_started_at: DateTime<Utc>,
    next_due_at: Option<DateTime<Utc>>,
) {
    if let Some(hints) = &state.heartbeat_stores.pending_work_hints {
        hints
            .record_poll_outcome(
                probe_id,
                feature,
                has_work,
                Some(poll_started_at),
                next_due_at,
            )
            .await;
    }
}

fn work_store_failure(err: &sqlx::Error) -> Response {
    tracing::error!(error = %err, "A probe work claim failed on the database.");
    unexplained_failure()
}

fn read_named_probe_id(val: Option<&Value>) -> Option<String> {
    match val {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_ascii_lowercase())
        }
        Some(Value::Object(obj))
            if obj.get("_type").and_then(Value::as_str) == Some("ObjectID") =>
        {
            obj.get("value")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase)
        }
        _ => None,
    }
}

async fn probe_alive(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let now = Utc::now();
    // Fire-and-forget: never block /alive on Postgres or Valkey persistence (#14027).
    state
        .heartbeat_stores
        .spawn_record_alive(probe.id.clone(), probe.is_global_probe, data, now);
    let answer = state
        .heartbeat_stores
        .build_alive_answer(&probe.id, probe.is_global_probe, now)
        .await;
    Ok((StatusCode::OK, Json(answer)).into_response())
}

async fn probe_pending_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, _) = state.authorize_json_request(&headers, peer, &body).await?;
    let answer = state
        .heartbeat_stores
        .build_pending_work_answer(&probe.id, Utc::now())
        .await;
    Ok((StatusCode::OK, Json(answer)).into_response())
}

async fn probe_status_report_offline(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let Some(report) = data.get("statusReport") else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "This probe's offline report had nothing in it.",
        ));
    };
    let is_ping_offline = report
        .get("isPingCheckOffline")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let other_offline = report
        .get("isWebsiteCheckOffline")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || report
            .get("isApiCheckOffline")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        || report
            .get("isPortCheckOffline")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let needs_email = other_offline || !is_ping_offline;
    Ok(enqueue_or_503(
        &state,
        "probe-offline-report",
        json!({
            "probeId": probe.id,
            "projectId": probe.project_id,
            "isGlobalProbe": probe.is_global_probe,
            "needsEmail": needs_email,
            "statusReport": report,
        }),
    )
    .await)
}

async fn probe_response_ingest(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    if data.get("probeMonitorResponse").is_none() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "This probe sent a monitor result with nothing in it.",
        ));
    }
    // A probe's check goes to the worker's MonitorIngest queue, as the job
    // ou-monitor's handler runs.
    let ingestion_timestamp = Utc::now().to_rfc3339();
    Ok(enqueue_job_or_503(
        &state,
        ingest_job(
            ingest_jobs::PROBE_INGEST,
            json!({
                "probeId": probe.id,
                "probeMonitorResponse": data["probeMonitorResponse"],
                "ingestionTimestamp": ingestion_timestamp,
            }),
        ),
    )
    .await)
}

async fn probe_response_ingest_batch(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let Some(items) = data.get("probeMonitorResponses").and_then(Value::as_array) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "probeMonitorResponses must be an array.",
        ));
    };
    if items.len() > MAX_PROBE_BATCH_ITEMS {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            format!("Batch may contain at most {MAX_PROBE_BATCH_ITEMS} responses."),
        ));
    }
    let ingestion_timestamp = Utc::now().to_rfc3339();
    for item in items {
        let job = ingest_job(
            ingest_jobs::PROBE_INGEST,
            json!({
                "probeId": probe.id,
                "probeMonitorResponse": item,
                "ingestionTimestamp": ingestion_timestamp,
            }),
        );
        if state.job_enqueuer.enqueue(&job).await.is_err() {
            return Err(queue_unavailable_503());
        }
    }
    Ok((StatusCode::OK, Json(json!({ "ingested": items.len() }))).into_response())
}

async fn probe_snmp_trap(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    if data.get("snmpTrap").is_none() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "This probe sent an SNMP trap with nothing in it.",
        ));
    }
    Ok(enqueue_or_503(
        &state,
        "probe-snmp-trap",
        json!({ "probeId": probe.id, "snmpTrap": data["snmpTrap"] }),
    )
    .await)
}

async fn probe_snmp_trap_batch(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let Some(items) = data.get("snmpTraps").and_then(Value::as_array) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "snmpTraps must be an array.",
        ));
    };
    if items.len() > MAX_PROBE_BATCH_ITEMS {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            format!("Batch may contain at most {MAX_PROBE_BATCH_ITEMS} SNMP traps."),
        ));
    }
    for item in items {
        let job = EnqueueJob::new(
            "probe-snmp-trap",
            json!({ "probeId": probe.id, "snmpTrap": item }),
        );
        if state.job_enqueuer.enqueue(&job).await.is_err() {
            return Err(queue_unavailable_503());
        }
    }
    Ok((StatusCode::OK, Json(json!({ "ingested": items.len() }))).into_response())
}

async fn probe_monitor_test_ingest(
    State(state): State<ProbeIngestState>,
    Path(test_id): Path<String>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, mut data) = state.authorize_json_request(&headers, peer, &body).await?;
    if test_id.trim().is_empty() {
        return Err(json_error(StatusCode::BAD_REQUEST, "testId is required."));
    }
    // Bind probeMonitorResponse to the authenticated sender when present,
    // refusing results that name another probe (matching Node's ProbeReportIdentity).
    let bound_response = if let Some(resp) = data.get_mut("probeMonitorResponse") {
        if let Some(obj) = resp.as_object_mut() {
            if let Some(named) = read_named_probe_id(obj.get("probeId")) {
                if named != probe.id {
                    return Err(json_error(
                        StatusCode::BAD_REQUEST,
                        PROBE_REPORTS_ONLY_ITS_OWN_RESULTS_MESSAGE,
                    ));
                }
            }
            obj.insert("probeId".to_string(), Value::String(probe.id.clone()));
            Some(Value::Object(obj.clone()))
        } else {
            None
        }
    } else {
        None
    };

    let mut payload = json!({
        "probeId": probe.id,
        "testId": test_id,
        "payload": data,
    });
    if let (Some(resp), Some(obj)) = (bound_response, payload.as_object_mut()) {
        obj.insert("probeMonitorResponse".to_string(), resp);
    }

    Ok(enqueue_or_503(&state, "probe-monitor-test", payload).await)
}

/// Returns the number of monitors and network-device polls overdue by two minutes
/// for this probe (Node's `ProbePendingWorkCount` for KEDA autoscaling) when backed
/// by PostgreSQL, or the job queue backlog when running without `probe_store`.
async fn probe_metrics_queue_size(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, _) = state.authorize_json_request(&headers, peer, &body).await?;
    if let Some(store) = &state.probe_store {
        let overdue_before = Utc::now() - chrono::Duration::minutes(2);
        let count = store
            .count_pending_work(&probe.id, overdue_before)
            .await
            .map_err(|err| store_failure(&err))?;
        return Ok((StatusCode::OK, Json(json!({ "queueSize": count }))).into_response());
    }
    match state.job_enqueuer.backlog_size().await {
        Ok(size) => Ok((StatusCode::OK, Json(json!({ "queueSize": size }))).into_response()),
        Err(_) => Err(queue_unavailable_503()),
    }
}

/// Why a pending count was not made.
enum PendingCountFailure {
    Busy,
    Store(ProbeStoreError),
}

/// `POST /monitor/pending-count`: how much of the probe's work is due, which its KEDA
/// autoscaler scales by (`ProbePendingCount.get`). The count runs in the work lane, as the
/// probe's other requests do, and is kept for next time. With a last count kept, a count that
/// is refused a slot, fails or takes longer than [`PENDING_COUNT_ANSWER_WITHIN`] answers it
/// instead, and a slow one is still kept once it is made. With none, a busy lane is 429 with
/// Retry-After, as Node answered it.
async fn monitor_pending_count(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, _) = state.authorize_json_request(&headers, peer, &body).await?;
    let answer = |count: i64| (StatusCode::OK, Json(json!({ "count": count }))).into_response();
    let Some(store) = state.probe_store.clone() else {
        return Ok(answer(0));
    };
    let probe_id = probe.id.clone();
    let last = state.pending_counts.last(&probe_id).await;
    let counting = tokio::spawn({
        let state = state.clone();
        let probe_id = probe_id.clone();
        async move {
            let lane = ProbeSchedulingLane::Work;
            let Ok(slot) = state
                .scheduling_limiter
                .acquire(lane, &format!("{probe_id}:pending-count"))
                .await
            else {
                state.scheduling_limiter.note_busy(lane);
                return Err(PendingCountFailure::Busy);
            };
            let count = store
                .count_pending_work(&probe_id, Utc::now())
                .await
                .map_err(PendingCountFailure::Store)?;
            drop(slot);
            state.pending_counts.keep(&probe_id, count).await;
            Ok(count)
        }
    });
    let Some(last) = last else {
        return match counting.await {
            Ok(Ok(count)) => Ok(answer(count)),
            Ok(Err(PendingCountFailure::Busy)) => Err(json_error_with_retry_after(
                StatusCode::TOO_MANY_REQUESTS,
                PROBE_SCHEDULING_BUSY_MESSAGE,
                PROBE_SCHEDULING_BUSY_RETRY_AFTER_SECS,
            )),
            Ok(Err(PendingCountFailure::Store(err))) => Err(store_failure(&err)),
            Err(err) => Err(json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("The pending count stopped: {err}"),
            )),
        };
    };
    match tokio::time::timeout(PENDING_COUNT_ANSWER_WITHIN, counting).await {
        Ok(Ok(Ok(count))) => Ok(answer(count)),
        _ => {
            tracing::debug!(
                "Probe {probe_id}'s pending count could not be made now; answered with its last count, {last}."
            );
            Ok(answer(last))
        }
    }
}

async fn monitor_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::MonitorList,
        &probe.id,
        &data,
        "RetryWhenBusy",
        entity_list(Vec::new()),
    )
    .await?;
    let Some(store) = &state.probe_store else {
        return Ok((StatusCode::OK, Json(entity_list(Vec::new()))).into_response());
    };

    let limit = claim_limit(data.get("limit"));
    let synthetic_limit = read_synthetic_limit(data.get("syntheticLimit"));
    let poll_started_at = Utc::now();
    // Wave 3 handoff (#14055): resolves `{{monitorSecrets.*}}`, hydrates Network Device
    // SNMP credentials, and gates steps via `ProbeStepGate` for older probes.
    let claim = store
        .claim_monitors_for_request(&probe.id, limit, synthetic_limit, &data)
        .await
        .map_err(|err| store_failure(&err))?;
    let next_due = store
        .monitors_due_after_claim(&probe.id, poll_started_at, &claim, limit, synthetic_limit)
        .await;

    // Enqueue synthetic step-not-run reports for any steps withheld by `ProbeStepGate`.
    for report in &claim.withheld_reports {
        let job = ingest_job(
            ingest_jobs::PROBE_INGEST,
            json!({
                "probeId": probe.id,
                "probeMonitorResponse": report.response,
            }),
        );
        if let Err(err) = state.job_enqueuer.enqueue(&job).await {
            tracing::warn!(
                probe_id = %probe.id,
                monitor_id = %report.monitor_id,
                capability = report.capability,
                error = %err,
                "Failed to enqueue synthetic ProbeStepGate failure report"
            );
        }
    }

    if !claim.monitors.is_empty() {
        // How late each monitor was handed out, past the time its interval made it due.
        state
            .scheduling_metrics
            .record_monitors_handed_out(poll_started_at, &claim.handed_out);
    } else if let Some(next_at) = next_due {
        record_pending_work_hint(
            &state,
            &probe.id,
            pending_work_feature::MONITORS,
            false,
            poll_started_at,
            next_at,
        )
        .await;
    }

    let mut response = (StatusCode::OK, Json(entity_list(claim.monitors))).into_response();
    let answer_headers = response.headers_mut();
    if let Some(applied) = synthetic_limit {
        answer_headers.insert(SYNTHETIC_LIMIT_APPLIED_HEADER, HeaderValue::from(applied));
    }
    let due =
        monitors_due_header(next_due, Utc::now()).and_then(|due| HeaderValue::from_str(&due).ok());
    if let Some(due) = due {
        answer_headers.insert(MONITORS_DUE_IN_HEADER, due);
    }
    Ok(response)
}

/// How many monitor tests a probe asking for `limit` is handed (`data.limit || 100`).
fn monitor_test_limit(limit: Option<&Value>) -> i64 {
    let asked = match limit {
        Some(Value::Number(number)) => number.as_i64(),
        Some(Value::String(text)) => text.trim().parse::<i64>().ok(),
        _ => None,
    };
    asked.filter(|asked| *asked != 0).unwrap_or(100)
}

async fn monitor_test_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::MonitorTest,
        &probe.id,
        &data,
        "RetryWhenBusy",
        entity_list(Vec::new()),
    )
    .await?;
    let now = Utc::now();
    let (tests, withheld, asked_at) = match &state.probe_store {
        Some(store) => store
            .claim_monitor_tests_for_request(
                &probe.id,
                monitor_test_limit(data.get("limit")),
                &data,
            )
            .await
            .map_err(|err| store_failure(&err))?,
        None => (Vec::new(), Vec::new(), Vec::new()),
    };

    for report in &withheld {
        let job = EnqueueJob::new(
            "probe-monitor-test",
            json!({
                "probeId": probe.id,
                "testId": report.monitor_id,
                "probeMonitorResponse": report.response,
            }),
        );
        if let Err(err) = state.job_enqueuer.enqueue(&job).await {
            tracing::warn!(
                probe_id = %probe.id,
                test_id = %report.monitor_id,
                capability = report.capability,
                error = %err,
                "Failed to enqueue synthetic ProbeStepGate monitor test failure"
            );
        }
    }

    if !asked_at.is_empty() {
        // How long each test waited for a probe, from when someone asked for it.
        state
            .scheduling_metrics
            .record_monitor_tests_handed_out(now, &asked_at);
    }

    Ok((StatusCode::OK, Json(entity_list(tests))).into_response())
}

async fn network_device_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    // In a lane of its own, so the other work never starves network device polling (#12027).
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::NetworkDevices,
        &probe.id,
        &data,
        "RetryWhenBusy",
        json!({ "devices": [] }),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((
            StatusCode::OK,
            Json(json!({ "devices": [], "isFullBatch": false })),
        )
            .into_response());
    };
    let requested_limit =
        network_device_poll_request_limit(data.get("limit"), state.network_device_poll_fetch_limit);
    let supports_v3_ctx = probe_has_capability(&data, "snmp-v3-context")
        || probe_has_capability(&data, "SnmpV3Context");
    let poll_started_at = Utc::now();
    let (devices, is_full_batch) = work
        .claim_network_devices(&probe.id, requested_limit, supports_v3_ctx, poll_started_at)
        .await
        .map_err(|err| work_store_failure(&err))?;
    // A full batch to a probe from before #9499, which asks once a minute:
    // the fetch limit, not the devices' own intervals, decides how often its
    // fleet is polled. A probe that asks again while devices are due is
    // handed full batches as it catches up: nothing to say.
    let asks_again_while_due = data.get("limit").is_some_and(Value::is_number);
    if is_full_batch && !asks_again_while_due {
        tracing::warn!(
            probe_id = %probe.id,
            "Probe {} claimed a full batch of {requested_limit} network device(s) and asks for devices only once a minute: more devices are due than one fetch can hand out, so this fleet is polling slower than its configured intervals. Update the probe: one of this release asks again while devices are due, polling up to its PROBE_NETWORK_DEVICE_POLL_CONCURRENCY at once. Or raise NETWORK_DEVICE_POLL_FETCH_LIMIT, or spread the devices across more probes.",
            probe.id
        );
    }

    if devices.is_empty() {
        let next_due = work
            .next_network_device_due_at(&probe.id, poll_started_at)
            .await
            .ok()
            .flatten();
        record_pending_work_hint(
            &state,
            &probe.id,
            pending_work_feature::NETWORK_DEVICES,
            false,
            poll_started_at,
            next_due,
        )
        .await;
    } else {
        record_pending_work_hint(
            &state,
            &probe.id,
            pending_work_feature::NETWORK_DEVICES,
            true,
            poll_started_at,
            None,
        )
        .await;
    }

    Ok((
        StatusCode::OK,
        Json(json!({ "devices": devices, "isFullBatch": is_full_batch })),
    )
        .into_response())
}

fn extract_probe_capabilities_list(val: Option<&Value>) -> Vec<Value> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| Value::String(s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

async fn network_device_ingest(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let data_received_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let (probe, mut data) = state.authorize_json_request(&headers, peer, &body).await?;
    let probe_capabilities = extract_probe_capabilities_list(data.get("probeCapabilities"));
    if let Some(obj) = data.as_object_mut() {
        obj.insert(
            "dataReceivedAt".to_string(),
            Value::String(data_received_at.clone()),
        );
        if !probe_capabilities.is_empty() {
            obj.insert(
                "probeCapabilities".to_string(),
                Value::Array(probe_capabilities.clone()),
            );
        }
    }
    let mut job_payload = json!({
        "probeId": probe.id,
        "dataReceivedAt": data_received_at,
        "payload": data,
    });
    if !probe_capabilities.is_empty() {
        if let Some(obj) = job_payload.as_object_mut() {
            obj.insert(
                "probeCapabilities".to_string(),
                Value::Array(probe_capabilities),
            );
        }
    }
    Ok(enqueue_or_503(&state, "probe-network-device-poll", job_payload).await)
}

async fn network_device_ingest_batch(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let data_received_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let batch_capabilities = extract_probe_capabilities_list(data.get("probeCapabilities"));
    let mut items = data
        .get("responses")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if items.len() > MAX_PROBE_BATCH_ITEMS {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            format!("Batch exceeds {MAX_PROBE_BATCH_ITEMS} items."),
        ));
    }
    for item in &mut items {
        if let Some(obj) = item.as_object_mut() {
            obj.insert(
                "dataReceivedAt".to_string(),
                Value::String(data_received_at.clone()),
            );
            let item_caps = extract_probe_capabilities_list(obj.get("probeCapabilities"));
            if !item_caps.is_empty() {
                obj.insert("probeCapabilities".to_string(), Value::Array(item_caps));
            } else if !batch_capabilities.is_empty() {
                obj.insert(
                    "probeCapabilities".to_string(),
                    Value::Array(batch_capabilities.clone()),
                );
            }
        }
    }
    let mut job_payload = json!({
        "probeId": probe.id,
        "dataReceivedAt": data_received_at,
        "responses": items,
    });
    if !batch_capabilities.is_empty() {
        if let Some(obj) = job_payload.as_object_mut() {
            obj.insert(
                "probeCapabilities".to_string(),
                Value::Array(batch_capabilities),
            );
        }
    }
    Ok(enqueue_or_503(&state, "probe-network-device-poll-batch", job_payload).await)
}

async fn network_device_diagnostic_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        json!({ "diagnostics": [] }),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(json!({ "diagnostics": [] }))).into_response());
    };
    let limit = data
        .get("limit")
        .and_then(Value::as_i64)
        .filter(|&n| n >= 1)
        .unwrap_or(MAX_NETWORK_DEVICE_DIAGNOSTIC_CLAIM);
    let poll_started_at = Utc::now();
    let jobs = work
        .claim_network_device_diagnostics(&probe.id, limit, poll_started_at)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::NETWORK_DEVICE_DIAGNOSTICS,
        !jobs.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((StatusCode::OK, Json(json!({ "diagnostics": jobs }))).into_response())
}

async fn network_device_diagnostic_ingest(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    enqueue_authenticated_probe(
        &state,
        &headers,
        peer,
        &body,
        "probe-network-device-diagnostic",
        "payload",
    )
    .await
}

async fn discovery_scan_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let excluded = match data.get("excludeScanIds") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) if arr.len() <= MAX_EXCLUDED_SCAN_IDS => {
            let mut ids = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(id) = item.as_str().and_then(|s| Uuid::parse_str(s.trim()).ok()) else {
                    return Err(json_error(
                        StatusCode::BAD_REQUEST,
                        "excludeScanIds holds something that is not a scan ID.",
                    ));
                };
                ids.push(id);
            }
            ids
        }
        _ => {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                format!(
                    "excludeScanIds is not a list of at most {MAX_EXCLUDED_SCAN_IDS} scan IDs."
                ),
            ));
        }
    };
    let empty_answer = json!({
        "data": [],
        "scans": [],
        "count": 0,
        "skip": 0,
        "limit": DEFAULT_LIST_LIMIT,
    });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty_answer.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty_answer)).into_response());
    };
    let poll_started_at = Utc::now();
    let scans = work
        .claim_discovery_scans(&probe.id, &excluded)
        .await
        .map_err(|err| work_store_failure(&err))?;
    if !scans.is_empty() || excluded.is_empty() {
        record_pending_work_hint(
            &state,
            &probe.id,
            pending_work_feature::DISCOVERY_SCANS,
            !scans.is_empty(),
            poll_started_at,
            None,
        )
        .await;
    }
    let count = scans.len();
    Ok((
        StatusCode::OK,
        Json(json!({
            "data": scans,
            "scans": scans,
            "count": count,
            "skip": 0,
            "limit": DEFAULT_LIST_LIMIT,
        })),
    )
        .into_response())
}

async fn discovery_scan_result(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    enqueue_authenticated_probe(
        &state,
        &headers,
        peer,
        &body,
        "probe-discovery-scan",
        "payload",
    )
    .await
}

async fn packet_capture_capability(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let Some(sanitized) = packet_capture::sanitize_capability(data.get("packetCaptureCapability"))
    else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            packet_capture::unreadable_probe_report(
                "what it can capture",
                "packetCaptureCapability is not an object with isEnabled true or false",
            ),
        ));
    };

    if let Some(work) = &state.work_store {
        let kept = work
            .record_packet_capture_capability(&probe.id, probe.is_global_probe, &sanitized)
            .await
            .map_err(|err| work_store_failure(&err))?;
        if !kept {
            return Ok((
                StatusCode::OK,
                Json(json!({
                    "isPacketCaptureAvailable": false,
                    "message": GLOBAL_PROBE_PACKET_CAPTURE_MESSAGE,
                })),
            )
                .into_response());
        }
        return Ok((
            StatusCode::OK,
            Json(json!({ "isPacketCaptureAvailable": sanitized.can_capture() })),
        )
            .into_response());
    }

    Ok(enqueue_or_503(
        &state,
        "probe-packet-capture-capability",
        json!({
            "probeId": probe.id,
            "payload": {
                "packetCaptureCapability": sanitized.to_json_value(),
            },
        }),
    )
    .await)
}

/// The running captures a probe named (`readRunningIds`): text that is not blank, at most
/// [`MAX_RUNNING_PACKET_CAPTURE_IDS`] of them.
fn read_running_packet_capture_ids(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .take(MAX_RUNNING_PACKET_CAPTURE_IDS)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// How many captures one list request may hand out (`resolveClaimLimit`): the slots the probe
/// says it has free, never more than a probe runs at once. A missing or nonsensical value
/// means none - a probe that cannot say it has room is not handed work.
fn resolve_packet_capture_claim_limit(requested: Option<&Value>) -> i64 {
    match requested.and_then(Value::as_f64) {
        Some(limit) if limit.is_finite() => {
            (limit.floor() as i64).clamp(0, PACKET_CAPTURE_PROBE_CONCURRENCY)
        }
        _ => 0,
    }
}

/// `POST /probe/packet-capture/list` (Node's `ProbeIngest/PacketCapture.ts`): hears from the
/// captures the probe is running and says which to stop, then hands out new ones.
///
/// The running captures are heard from before the probe scheduling limit, never held to it
/// (issue #8051): it is a report of work in hand, at most two captures a probe, and a busy
/// answer must neither lose it nor keep a Stop from the probe. A probe with no capture slot
/// free asks for nothing more, and is answered without waiting for a scheduling slot. The claim
/// runs under the limit, and every probe is answered busy with the stops alone, never a 429,
/// which would lose them.
async fn packet_capture_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let Some(work) = &state.work_store else {
        return Ok((
            StatusCode::OK,
            Json(json!({ "packetCaptures": [], "stopPacketCaptureIds": [] })),
        )
            .into_response());
    };

    // Stops first, then claims: a slot freed by a stop is the probe's to report on its next
    // request, not this one.
    let running_ids = read_running_packet_capture_ids(data.get("runningPacketCaptureIds"));
    let stop_ids = if running_ids.is_empty() {
        Vec::new()
    } else {
        work.find_packet_captures_to_stop(&probe.id, &running_ids)
            .await
            .map_err(|err| work_store_failure(&err))?
    };
    let stops_only = json!({
        "packetCaptures": [],
        "stopPacketCaptureIds": stop_ids,
    });

    let limit = resolve_packet_capture_claim_limit(data.get("limit"));
    if limit == 0 {
        return Ok((StatusCode::OK, Json(stops_only)).into_response());
    }

    // `Value::Null` declares no capability, so a busy answer is the stops alone for every
    // probe (`retriesWhenBusy: null`).
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &Value::Null,
        "RetryAllWorkWhenBusy",
        stops_only,
    )
    .await?;

    let poll_started_at = Utc::now();
    let claimed = work
        .claim_packet_captures(&probe.id, probe.is_global_probe, limit)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::PACKET_CAPTURES,
        !claimed.is_empty() || !stop_ids.is_empty(),
        poll_started_at,
        None,
    )
    .await;

    let mut jobs: Vec<Value> = Vec::with_capacity(claimed.len());
    for job in claimed {
        let interface_name = job
            .get("interfaceName")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let bpf_filter = job
            .get("bpfFilter")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if let Some(reason) = packet_capture::find_unrunnable_reason(interface_name, bpf_filter) {
            let job_id = job
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            tracing::warn!(
                capture_id = %job_id,
                probe_id = %probe.id,
                reason = %reason,
                "Packet capture claimed by probe was not handed out"
            );
            if let Ok(capture_uuid) = Uuid::parse_str(&job_id) {
                if let Err(err) = work
                    .record_packet_capture_failure(&probe.id, capture_uuid, &reason)
                    .await
                {
                    tracing::error!(
                        capture_id = %job_id,
                        error = %err,
                        "Could not fail packet capture; the stale-capture sweep will."
                    );
                }
            }
            continue;
        }
        jobs.push(job);
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "packetCaptures": jobs,
            "stopPacketCaptureIds": stop_ids,
        })),
    )
        .into_response())
}

async fn packet_capture_ingest(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;

    let Some(capture_id_str) = data
        .get("packetCaptureId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| is_canonical_uuid(id))
    else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            packet_capture::unreadable_probe_report(
                "a packet capture's result",
                "packetCaptureId is not an ID",
            ),
        ));
    };
    let Ok(capture_uuid) = Uuid::parse_str(capture_id_str) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            packet_capture::unreadable_probe_report(
                "a packet capture's result",
                "packetCaptureId is not an ID",
            ),
        ));
    };

    let status_message = match data.get("statusMessage") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.as_str()),
        Some(_) => {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                packet_capture::unreadable_probe_report(
                    "a packet capture's result",
                    "statusMessage is not text",
                ),
            ));
        }
    };

    match data.get("status").and_then(Value::as_str) {
        Some("Failed") => {
            if let Some(work) = &state.work_store {
                let recorded = work
                    .record_packet_capture_failure(
                        &probe.id,
                        capture_uuid,
                        status_message.unwrap_or(""),
                    )
                    .await
                    .map_err(|err| work_store_failure(&err))?;
                if !recorded {
                    return Err(json_error(
                        StatusCode::BAD_REQUEST,
                        NOT_RUNNING_CAPTURE_MESSAGE,
                    ));
                }
                return Ok((StatusCode::OK, Json(json!({ "result": "ok" }))).into_response());
            }
            Ok(enqueue_or_503(
                &state,
                "probe-packet-capture",
                json!({ "probeId": probe.id, "payload": data }),
            )
            .await)
        }
        Some("Completed") => {
            let pcap: Option<Vec<u8>> = match data.get("pcapBase64") {
                None | Some(Value::Null) => None,
                Some(Value::String(text))
                    if text.len() <= PACKET_CAPTURE_MAX_UPLOAD_BASE64_LENGTH =>
                {
                    if text.is_empty() {
                        None
                    } else {
                        let Some(decoded) = packet_capture::decode_pcap_base64(text) else {
                            return Err(json_error(
                                StatusCode::BAD_REQUEST,
                                packet_capture::unreadable_probe_report(
                                    "a packet capture's result",
                                    "pcapBase64 is not base64",
                                ),
                            ));
                        };
                        Some(decoded)
                    }
                }
                Some(_) => {
                    return Err(json_error(
                        StatusCode::BAD_REQUEST,
                        packet_capture::unreadable_probe_report(
                            "a packet capture's result",
                            "pcapBase64 is not the capture file as base64 within the capture's size limit",
                        ),
                    ));
                }
            };

            let end_reason = packet_capture::parse_end_reason(data.get("endReason"));

            if let Some(work) = &state.work_store {
                match work
                    .record_packet_capture_completion(
                        &probe.id,
                        capture_uuid,
                        pcap.as_deref(),
                        end_reason,
                        status_message,
                    )
                    .await
                {
                    Ok(CompletionRecordResult::Recorded) => {
                        return Ok(
                            (StatusCode::OK, Json(json!({ "result": "ok" }))).into_response()
                        );
                    }
                    Ok(CompletionRecordResult::NotRunning) => {
                        return Err(json_error(
                            StatusCode::BAD_REQUEST,
                            NOT_RUNNING_CAPTURE_MESSAGE,
                        ));
                    }
                    Err(PacketCaptureDbError::BadData(message)) => {
                        return Err(json_error(StatusCode::BAD_REQUEST, message));
                    }
                    Err(PacketCaptureDbError::Database(err)) => {
                        return Err(work_store_failure(&err));
                    }
                }
            }

            Ok(enqueue_or_503(
                &state,
                "probe-packet-capture",
                json!({ "probeId": probe.id, "payload": data }),
            )
            .await)
        }
        _ => Err(json_error(
            StatusCode::BAD_REQUEST,
            packet_capture::unreadable_probe_report(
                "a packet capture's result",
                "status is neither \"Completed\" nor \"Failed\"",
            ),
        )),
    }
}

async fn snmp_trap_receiver(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let Some(work) = &state.work_store else {
        return Ok((
            StatusCode::OK,
            Json(json!({
                "probeId": probe.id,
                "users": [],
                "receivers": [],
                "isReportKept": false,
            })),
        )
            .into_response());
    };
    let (users, is_report_kept) = work
        .sync_snmp_trap_receiver(&probe.id, data.get("snmpTrapReceiver"))
        .await
        .map_err(|err| work_store_failure(&err))?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "probeId": probe.id,
            "users": users,
            "receivers": users,
            "isReportKept": is_report_kept,
        })),
    )
        .into_response())
}

/// Node refuses a flow batch without records in these words
/// (getUnreadableProbeReport for "network flow records").
pub const UNREADABLE_NETWORK_FLOW_BATCH_MESSAGE: &str = "This probe sent network flow records this OneUptime server cannot read (flowRecords is missing or empty). Update the probe to the release this OneUptime server runs, then restart it.";

/// Node's refusal of a flow batch of more than [`MAX_NETWORK_FLOW_RECORDS`] records
/// (getUnreadableProbeReport for "network flow records").
pub fn too_many_network_flow_records_message() -> String {
    format!(
        "This probe sent network flow records this OneUptime server cannot read (more than {MAX_NETWORK_FLOW_RECORDS} flow records in one request). Update the probe to the release this OneUptime server runs, then restart it."
    )
}

async fn probe_network_flow(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let records = data.get("flowRecords").and_then(Value::as_array);
    let Some(records) = records.filter(|records| !records.is_empty()) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            UNREADABLE_NETWORK_FLOW_BATCH_MESSAGE,
        ));
    };
    if records.len() > MAX_NETWORK_FLOW_RECORDS {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            too_many_network_flow_records_message(),
        ));
    }

    let now = Utc::now();
    let probe_project_uuid = probe
        .project_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let rows = if let (Some(work), Ok(probe_uuid)) =
        (&state.work_store, Uuid::parse_str(probe.id.trim()))
    {
        build_network_flow_v1_rows(
            work.pool(),
            probe_uuid,
            probe_project_uuid,
            records,
            data.get("addressNames"),
            now,
            state.is_billing_enabled,
        )
        .await
    } else {
        let project_id = probe.project_id.clone().unwrap_or_default();
        let address_names = data.get("addressNames").and_then(Value::as_object);
        build_network_flow_rows(&project_id, &probe.id, records, address_names, now)
    };

    let insert_result = if let Some(ch) = &state.clickhouse {
        insert_network_flows_clickhouse(ch, &rows)
            .await
            .map(|_| ())
            .map_err(|_| ())
    } else {
        write_ch_rows(state.ingest_buffer.as_ref(), "NetworkFlowV1", &rows)
            .await
            .map_err(|_| ())
    };
    if insert_result.is_err() {
        return Err(queue_unavailable_503());
    }

    Ok((StatusCode::OK, Json(json!({ "result": "processing" }))).into_response())
}

/// Node's refusal of an email addressed to nothing on the inbound domain.
pub const INVALID_INBOUND_EMAIL_RECIPIENT_MESSAGE: &str = "Invalid recipient. The email was not sent to the address of a monitor or a workflow on the inbound email domain.";

/// An address on the inbound domain, and its local part, read as Node's
/// IncomingEmailMonitorAddress.parseRecipient reads it: the address in the
/// first `<...>` that holds no other bracket, else the whole text, in lower
/// case; the local part before its last `@` must be a well-formed custom
/// name, which generated `monitor-<id>` names are, or a workflow's
/// `workflow-<id>`. Node also sorts them into those kinds for the job; that
/// is not ported, the job gets the address and its local part.
fn inbound_recipient(text: &str, inbound_domain: &str) -> Option<(String, String)> {
    let bracketed = text.match_indices('<').find_map(|(start, _)| {
        let rest = &text[start + 1..];
        let end = rest.find(['<', '>'])?;
        (end > 0 && rest[end..].starts_with('>')).then(|| &rest[..end])
    });
    let address = bracketed.unwrap_or(text).trim().to_lowercase();
    let (local, domain) = address.rsplit_once('@')?;
    let accepted = is_custom_local_part(local) || is_workflow_local_part(local.trim());
    (accepted && domain == inbound_domain).then(|| (address.clone(), local.to_string()))
}

/// Node's isStructurallyValidLocalPart: at most 64 characters of
/// `[a-z0-9._-]`, starting and ending with a letter or digit, no `..`.
fn is_custom_local_part(local: &str) -> bool {
    let is_edge = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let bytes = local.as_bytes();
    let is_name_byte = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(b);
    local.len() <= 64
        && is_edge(bytes.first())
        && is_edge(bytes.last())
        && bytes.iter().all(is_name_byte)
        && !local.contains("..")
}

/// Node's IncomingEmailTrigger local part: `workflow-` and a whole UUID.
fn is_workflow_local_part(local: &str) -> bool {
    local.strip_prefix("workflow-").is_some_and(|id| {
        let lengths = id.split('-').map(str::len);
        lengths.eq([8, 4, 4, 4, 12]) && id.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit())
    })
}

/// Node's answer when a syslog batch could not be stored, 503 with
/// Retry-After: 5 (PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE).
pub const PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE: &str =
    "OneUptime could not store this batch of syslog messages right now. Send it again shortly.";

/// Node refuses a batch without messages in these words
/// (getUnreadableProbeReport for "syslog messages").
pub const UNREADABLE_SYSLOG_BATCH_MESSAGE: &str = "This probe sent syslog messages this OneUptime server cannot read (syslogMessages is missing or empty). Update the probe to the release this OneUptime server runs, then restart it.";

/// Writes a probe's syslog batch as logs (`ProbeSyslogIngestService.processSyslogMessages`).
///
/// Each message the probe posted is read and attributed to the devices it is from
/// ([`build_probe_syslog_logs`]); what is not a message a probe posts is skipped. Then, as Node
/// stored them:
///
/// 1. Each project's drop filters, scrub rules and pipelines are read before anything of the
///    batch is counted: a project whose scrub rules cannot be read (#12550) fails the whole
///    batch, answered 503 for the probe to send it again.
/// 2. Each project's share is held to its logs budgets ([`HeldBatch`]), and each log to the
///    budgets of its service's team and labels.
/// 3. Each log is filed under the telemetry service of its device's name, `network-devices`
///    for none, kept for the service's and the project's retention for its severity, and read
///    by its project's drop filters, scrub rules - the syslog raw copies put together again -
///    and pipelines, in that order. An event a pipeline names is marked as a network event.
///
/// Without the database or the telemetry ingest this server cannot file a probe's syslog, and
/// refuses the batch as not stored.
async fn probe_syslog(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let messages = data.get("syslogMessages").and_then(Value::as_array);
    let Some(messages) = messages.filter(|m| !m.is_empty()) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            UNREADABLE_SYSLOG_BATCH_MESSAGE,
        ));
    };
    let (Some(work), Some(otlp), Ok(probe_uuid)) = (
        state.work_store.as_deref(),
        state.otlp_service.as_deref(),
        Uuid::parse_str(probe.id.trim()),
    ) else {
        tracing::error!(
            "A probe's syslog cannot be filed: this server has no database or telemetry ingest."
        );
        return Err(syslog_storage_unavailable());
    };
    let probe_project_uuid = probe
        .project_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let now = Utc::now();
    let logs =
        build_probe_syslog_logs(work.pool(), probe_uuid, probe_project_uuid, messages, now).await;

    // 1. Each project's processing, read before its share is counted.
    let mut processing: HashMap<Uuid, NamedLogProcessing> = HashMap::new();
    for log in &logs {
        if processing.contains_key(&log.project_id) {
            continue;
        }
        match otlp.named_log_processing(&log.project_id.to_string()).await {
            Ok(read) => {
                processing.insert(log.project_id, read);
            }
            Err(unreadable) => {
                tracing::warn!(
                    project_id = %log.project_id,
                    "A probe's syslog batch was refused: {unreadable}"
                );
                telemetry_ingest::count_rejected("logs", "probe-syslog", "scrub_rules_unreadable");
                return Err(syslog_storage_unavailable());
            }
        }
    }

    // 2. Each project's share, held to its budgets.
    let mut held = match state.budget_gate.as_deref() {
        Some(gate) => Some(
            HeldBatch::of(
                gate,
                logs.iter()
                    .map(|log| (log.project_id.to_string(), log.counted_bytes)),
            )
            .await,
        ),
        None => None,
    };

    // 3. Each log the budgets have room for, filed and read.
    let mut services: HashMap<(Uuid, String), Option<NamedService>> = HashMap::new();
    let mut sidecars = ScrubSidecars::default();
    let mut rows = Vec::with_capacity(logs.len());
    for log in logs {
        let project_id = log.project_id.to_string();
        if held
            .as_ref()
            .is_some_and(|held| !held.is_admitted(&project_id))
        {
            continue;
        }
        let key = (log.project_id, log.service_name.clone());
        if !services.contains_key(&key) {
            let service = otlp
                .telemetry_service_from_name(&project_id, &log.service_name, now)
                .await;
            if let Err(error) = &service {
                tracing::warn!(%project_id, "A probe's syslog was not filed under its service: {error}");
            }
            services.insert(key.clone(), service.ok());
        }
        let (Some(Some(service)), Some(processing)) =
            (services.get(&key), processing.get(&log.project_id))
        else {
            continue;
        };
        let metered = match held.as_mut() {
            Some(held) => {
                let admitted = held.admit(
                    &project_id,
                    &service.service_id,
                    SERVICE_ENTITY_TYPE,
                    &service.service_name,
                );
                match admitted {
                    Some(metered) => Some(metered),
                    None => continue,
                }
            }
            None => None,
        };
        let Some(row) = filed_syslog_row(otlp, processing, service, &log, now, &mut sidecars)
        else {
            continue;
        };
        if let (Some(held), Some(metered)) = (held.as_mut(), metered) {
            held.record_row(&project_id, metered, &row);
        }
        rows.push(row);
    }

    let insert_result = if let Some(ch) = &state.clickhouse {
        insert_syslog_rows_clickhouse(ch, &rows)
            .await
            .map(|_| ())
            .map_err(|_| ())
    } else {
        write_ch_rows(state.ingest_buffer.as_ref(), "LogItemV3", &rows)
            .await
            .map_err(|_| ())
    };
    if insert_result.is_ok() && !sidecars.value_counts.is_empty() {
        write_scrub_value_counts(&state, &sidecars).await;
    }
    if let Some(held) = held {
        held.settle(insert_result.is_ok()).await;
    }
    if insert_result.is_err() {
        return Err(syslog_storage_unavailable());
    }
    Ok((StatusCode::OK, Json(json!({ "result": "processing" }))).into_response())
}

/// Node's answer when a syslog batch was not stored: 503 with `Retry-After: 5`, which the
/// probe's syslog receiver sends again.
fn syslog_storage_unavailable() -> Response {
    json_error_with_retry_after(
        StatusCode::SERVICE_UNAVAILABLE,
        PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE,
        PROBE_QUEUE_RETRY_AFTER_SECS,
    )
}

/// The row of `log`, filed under `service` and read by its project's `processing`
/// (`buildLogRow`): `None` when a drop filter discards it.
fn filed_syslog_row(
    otlp: &OtlpIngestService,
    processing: &NamedLogProcessing,
    service: &NamedService,
    log: &ProbeSyslogLog,
    now: DateTime<Utc>,
    sidecars: &mut ScrubSidecars,
) -> Option<Value> {
    let mut item = log_item_of(&log.row)?;
    service.file(&mut item);
    let days = processing.retention_days(service, &item.severity_text, item.severity_number);
    item.retention_date = named_log_retention_date(now, days);
    let mut item = otlp.process_named_log(processing, item, now, sidecars)?;
    // An event a pipeline named is a network event like a built-in one.
    let mut attributes: Map<String, Value> = item
        .attributes
        .iter()
        .map(|(key, value)| (key.clone(), Value::String(value.clone())))
        .collect();
    if mark_network_event(&mut attributes, Some(&log.event_device)) {
        item.attributes = attributes
            .into_iter()
            .map(|(key, value)| (key, attribute_text(value)))
            .collect();
        item.attribute_keys = item.attributes.keys().cloned().collect();
    }
    serde_json::to_value(&item).ok()
}

/// A built row as the log the processing reads, its attributes as the text ClickHouse keeps.
fn log_item_of(row: &Value) -> Option<LogItemV3> {
    let mut row = row.clone();
    if let Some(attributes) = row.get_mut("attributes").and_then(Value::as_object_mut) {
        for value in attributes.values_mut() {
            if !value.is_string() {
                *value = Value::String(attribute_text(value.take()));
            }
        }
    }
    serde_json::from_value(row).ok()
}

fn attribute_text(value: Value) -> String {
    match value {
        Value::String(text) => text,
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// How many values each scrub rule changed in the batch's logs (`ScrubRuleValueCountV1`), once
/// they are stored. Best effort: the logs are stored either way.
async fn write_scrub_value_counts(state: &ProbeIngestState, sidecars: &ScrubSidecars) {
    let counts: Vec<Value> = sidecars
        .value_counts
        .iter()
        .filter_map(|count| serde_json::to_value(count).ok())
        .collect();
    let written = if let Some(ch) = &state.clickhouse {
        let ndjson = counts
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        ch.insert_json_each_row_bytes("ScrubRuleValueCountV1", ndjson.as_bytes())
            .await
            .map_err(|error| error.to_string())
    } else {
        write_ch_rows(
            state.ingest_buffer.as_ref(),
            "ScrubRuleValueCountV1",
            &counts,
        )
        .await
        .map(|_| ())
        .map_err(|_| "the buffer refused them".to_string())
    };
    if let Err(error) = written {
        tracing::warn!("The scrub rules' counts of a probe's syslog were not kept: {error}");
    }
}

async fn host_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "collections": [], "tests": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let running = parse_uuid_list(data.get("runningHostIds"), 200);
    let poll_started_at = Utc::now();
    let (collections, tests) = work
        .claim_host_work(&probe.id, &running, poll_started_at)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::HOST_COLLECTION,
        !collections.is_empty() || !tests.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((
        StatusCode::OK,
        Json(json!({ "collections": collections, "tests": tests })),
    )
        .into_response())
}

async fn vmware_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "collections": [], "tests": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let running = parse_uuid_list(data.get("runningVMwareVCenterIds"), 100);
    let poll_started_at = Utc::now();
    let (collections, tests) = work
        .claim_vmware_work(&probe.id, &running, poll_started_at)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::VMWARE,
        !collections.is_empty() || !tests.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((
        StatusCode::OK,
        Json(json!({ "collections": collections, "tests": tests })),
    )
        .into_response())
}

async fn xcp_ng_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "collections": [], "tests": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let running = parse_uuid_list(data.get("runningXcpNgConnectionIds"), 100);
    let poll_started_at = Utc::now();
    let (collections, tests) = if state.ingestion_switch.is_disabled() {
        let tests = work
            .claim_xcp_ng_tests_only(&probe.id, poll_started_at)
            .await
            .map_err(|err| work_store_failure(&err))?;
        (Vec::new(), tests)
    } else {
        work.claim_xcp_ng_work(&probe.id, &running, poll_started_at)
            .await
            .map_err(|err| work_store_failure(&err))?
    };
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::XCP_NG,
        !collections.is_empty() || !tests.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((
        StatusCode::OK,
        Json(json!({ "collections": collections, "tests": tests })),
    )
        .into_response())
}

async fn storage_array_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "collections": [], "tests": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let running = parse_uuid_list(data.get("runningStorageArrayConnectionIds"), 100);
    let poll_started_at = Utc::now();
    let (collections, tests) = work
        .claim_storage_array_work(&probe.id, &running, poll_started_at)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::STORAGE_ARRAY,
        !collections.is_empty() || !tests.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((
        StatusCode::OK,
        Json(json!({ "collections": collections, "tests": tests })),
    )
        .into_response())
}

async fn openstack_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "collections": [], "tests": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let running = parse_uuid_list(data.get("runningOpenStackCloudIds"), 100);
    let poll_started_at = Utc::now();
    let (collections, tests) = work
        .claim_openstack_work(&probe.id, &running, poll_started_at)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::OPENSTACK_WORK,
        !collections.is_empty() || !tests.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((
        StatusCode::OK,
        Json(json!({ "collections": collections, "tests": tests })),
    )
        .into_response())
}

async fn collection_ingest_for(
    state: ProbeIngestState,
    kind: &str,
    headers: HeaderMap,
    peer: Option<IpAddr>,
    body: Body,
) -> Result<Response, Response> {
    let (probe, data) = state
        .authorize_collection_request(&headers, peer, body)
        .await?;
    Ok(enqueue_or_503(
        &state,
        &format!("probe-{kind}-collection"),
        json!({ "probeId": probe.id, "kind": kind, "collection": data }),
    )
    .await)
}

async fn collection_test_for(
    state: ProbeIngestState,
    kind: &str,
    headers: HeaderMap,
    peer: Option<IpAddr>,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    Ok(enqueue_or_503(
        &state,
        &format!("probe-{kind}-test"),
        json!({ "probeId": probe.id, "kind": kind, "result": data }),
    )
    .await)
}

async fn host_collection_ingest(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Body,
) -> Result<Response, Response> {
    collection_ingest_for(s, "host", h, p, b).await
}
async fn host_collection_test(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Bytes,
) -> Result<Response, Response> {
    collection_test_for(s, "host", h, p, b).await
}
async fn vmware_collection_ingest(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Body,
) -> Result<Response, Response> {
    collection_ingest_for(s, "vmware", h, p, b).await
}
async fn vmware_collection_test(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Bytes,
) -> Result<Response, Response> {
    collection_test_for(s, "vmware", h, p, b).await
}
async fn xcpng_collection_ingest(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Body,
) -> Result<Response, Response> {
    collection_ingest_for(s, "xcp-ng", h, p, b).await
}
async fn xcpng_collection_test(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Bytes,
) -> Result<Response, Response> {
    collection_test_for(s, "xcp-ng", h, p, b).await
}
async fn storage_array_collection_ingest(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Body,
) -> Result<Response, Response> {
    collection_ingest_for(s, "storage-array", h, p, b).await
}
async fn storage_array_collection_test(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Bytes,
) -> Result<Response, Response> {
    collection_test_for(s, "storage-array", h, p, b).await
}
async fn openstack_collection_ingest(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Body,
) -> Result<Response, Response> {
    collection_ingest_for(s, "openstack", h, p, b).await
}
async fn openstack_collection_test(
    State(s): State<ProbeIngestState>,
    ClientPeer(p): ClientPeer,
    h: HeaderMap,
    b: Bytes,
) -> Result<Response, Response> {
    collection_test_for(s, "openstack", h, p, b).await
}

async fn openstack_checks_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "apiChecks": [], "lifecycleChecks": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let running_api = parse_uuid_list(data.get("runningApiCheckIds"), 100);
    let running_lc = parse_uuid_list(data.get("runningLifecycleCheckIds"), 100);
    let poll_started_at = Utc::now();
    let (api_checks, lifecycle_checks) = work
        .claim_openstack_checks_work(&probe.id, &running_api, &running_lc, poll_started_at)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::OPENSTACK_CHECKS,
        !api_checks.is_empty() || !lifecycle_checks.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((
        StatusCode::OK,
        Json(json!({
            "apiChecks": api_checks,
            "lifecycleChecks": lifecycle_checks,
        })),
    )
        .into_response())
}

async fn openstack_checks_report(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    enqueue_authenticated_probe(
        &state,
        &headers,
        peer,
        &body,
        "probe-openstack-checks",
        "report",
    )
    .await
}

async fn data_security_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "stores": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let poll_started_at = Utc::now();
    // Matches Node's `DataSecurity.ts`: a probe that does not declare `dataSecurityScan`
    // is handed nothing and claims nothing; search clusters require `dataSecuritySearchScan`.
    if !probe_has_capability(&data, "dataSecurityScan") {
        record_pending_work_hint(
            &state,
            &probe.id,
            pending_work_feature::DATA_SECURITY,
            false,
            poll_started_at,
            None,
        )
        .await;
        return Ok((StatusCode::OK, Json(empty)).into_response());
    }
    let reads_search_clusters = probe_has_capability(&data, "dataSecuritySearchScan");
    let stores = work
        .claim_data_security_work(&probe.id, poll_started_at, reads_search_clusters)
        .await
        .map_err(|err| work_store_failure(&err))?;
    let next_due_at = if stores.is_empty() {
        work.next_data_security_due_at(&probe.id, poll_started_at, reads_search_clusters)
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::DATA_SECURITY,
        !stores.is_empty(),
        poll_started_at,
        next_due_at,
    )
    .await;
    Ok((StatusCode::OK, Json(json!({ "stores": stores }))).into_response())
}

async fn data_security_result(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    enqueue_authenticated_probe(
        &state,
        &headers,
        peer,
        &body,
        "probe-data-security",
        "result",
    )
    .await
}

async fn data_observability_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "stores": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let Some(work) = &state.work_store else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let poll_started_at = Utc::now();
    let stores = work
        .claim_data_observability_work(&probe.id, poll_started_at)
        .await
        .map_err(|err| work_store_failure(&err))?;
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::DATA_OBSERVABILITY,
        !stores.is_empty(),
        poll_started_at,
        None,
    )
    .await;
    Ok((StatusCode::OK, Json(json!({ "stores": stores }))).into_response())
}

async fn data_observability_result(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    enqueue_authenticated_probe(
        &state,
        &headers,
        peer,
        &body,
        "probe-data-observability",
        "result",
    )
    .await
}

// ============================================================================
// 5. SendGrid Incoming Email (`POST /incoming-email/sendgrid/{secret}`)
// ============================================================================

async fn incoming_email_sendgrid(
    State(state): State<ProbeIngestState>,
    Path(path_secret): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let cfg = state.inbound_email.read().clone();
    let Some(domain) = cfg.domain.filter(|d| !d.trim().is_empty()) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Inbound email is not configured. Please set INBOUND_EMAIL_DOMAIN.",
        );
    };
    let Some(webhook_secret) = cfg
        .webhook_secret
        .filter(|s| !is_shipped_secret_value(Some(s)))
    else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Incoming email is not ready: set INBOUND_EMAIL_WEBHOOK_SECRET to a long random value.",
        );
    };
    if !ct_eq_bytes(path_secret.as_bytes(), webhook_secret.as_bytes()) {
        return json_error(
            StatusCode::FORBIDDEN,
            "The webhook URL does not end with this server's INBOUND_EMAIL_WEBHOOK_SECRET.",
        );
    }

    let ct = header_str(&headers, "content-type").unwrap_or("");
    let (from, to, cc, subject, text_body, html_body, raw_headers, envelope_to) =
        if ct.to_ascii_lowercase().contains("multipart/form-data") {
            match parse_multipart_form(ct, &body, 20) {
                Ok(mp) => {
                    let env_to = mp
                        .field("envelope")
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .and_then(|v| v.get("to").and_then(Value::as_array).cloned())
                        .map(|arr| {
                            arr.into_iter()
                                .filter_map(|v| v.as_str().map(ToString::to_string))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    (
                        mp.field("from").unwrap_or("").to_string(),
                        mp.field("to").unwrap_or("").to_string(),
                        mp.field("cc").unwrap_or("").to_string(),
                        mp.field("subject").unwrap_or("").to_string(),
                        mp.field("text").unwrap_or("").to_string(),
                        mp.field("html").unwrap_or("").to_string(),
                        mp.field("headers").unwrap_or("").to_string(),
                        env_to,
                    )
                }
                Err(err) => return json_error(StatusCode::BAD_REQUEST, err.to_string()),
            }
        } else if let Ok(v) = serde_json::from_slice::<Value>(&body) {
            let env_to = v
                .get("envelope")
                .and_then(|e| {
                    e.as_str()
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .or_else(|| Some(e.clone()))
                })
                .and_then(|ev| ev.get("to").and_then(Value::as_array).cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|item| item.as_str().map(ToString::to_string))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            (
                v.get("from")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                v.get("to")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                v.get("cc")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                v.get("subject")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                v.get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                v.get("html")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                v.get("headers")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                env_to,
            )
        } else {
            return json_error(StatusCode::BAD_REQUEST, "Malformed inbound email payload.");
        };

    let inbound_domain = domain.trim().to_lowercase();
    let candidate_addrs: Vec<String> = if !envelope_to.is_empty() {
        envelope_to
    } else {
        to.split(',')
            .chain(cc.split(','))
            .map(ToString::to_string)
            .collect()
    };
    let mut matched_recipients: Vec<(String, String)> = Vec::new();
    for addr in &candidate_addrs {
        // Node's parseRecipients keeps each recipient once.
        let recipient = inbound_recipient(addr, &inbound_domain);
        let is_new = |(_, local): &(String, String)| {
            !matched_recipients
                .iter()
                .any(|(_, seen)| seen.trim() == local.trim())
        };
        if let Some(recipient) = recipient.filter(is_new) {
            matched_recipients.push(recipient);
        }
    }

    if matched_recipients.is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            INVALID_INBOUND_EMAIL_RECIPIENT_MESSAGE,
        );
    }

    let received_at = Utc::now().to_rfc3339();
    for (recipient, local) in matched_recipients {
        let mut payload = json!({
            "recipient": recipient,
            "localPart": local,
            "emailFrom": from,
            "emailTo": to,
            "emailSubject": subject,
            "emailBody": text_body,
            "emailBodyHtml": html_body,
            "emailHeaders": raw_headers,
            "emailReceivedAt": received_at,
            "receivedAt": received_at,
        });
        if let Some(obj) = payload.as_object_mut() {
            let trimmed_local = local.trim();
            if let Some(secret_key) = trimmed_local
                .strip_prefix("monitor-")
                .filter(|id| Uuid::parse_str(id).is_ok())
            {
                obj.insert(
                    "secretKey".to_string(),
                    Value::String(secret_key.to_string()),
                );
            } else if let Some(workflow_key) = trimmed_local
                .strip_prefix("workflow-")
                .filter(|id| Uuid::parse_str(id).is_ok())
            {
                obj.insert(
                    "workflowSecretKey".to_string(),
                    Value::String(workflow_key.to_string()),
                );
            } else {
                obj.insert(
                    "customLocalPart".to_string(),
                    Value::String(trimmed_local.to_string()),
                );
            }
        }
        // Align onto QueueName::MonitorIngest with job name `incoming-email-ingest` (#14020).
        let job = ingest_job(extra_ingest_jobs::INCOMING_EMAIL_INGEST, payload);
        if state.job_enqueuer.enqueue(&job).await.is_err() {
            return queue_unavailable_503();
        }
    }

    let mut resp = (
        StatusCode::OK,
        Json(json!({
            "status": "accepted",
            "message": "Email queued for processing",
        })),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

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
}
