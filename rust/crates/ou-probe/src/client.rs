//! Probe control-plane HTTP client implementing OneUptime's exact wire protocol:
//! - `"probeKey"` & `"probeId"` first in JSON bodies + URL-encoded `x-oneuptime-probe-*` headers
//! - `sameServerRedirectsOnly` redirect policy (never leaks `probeKey` across origins)
//! - Automatic gzip compression (`>= 8192` bytes, flate2 level 3) with 5-minute downgrade on `400`/`415`
//! - `ListData` envelope parsing, `x-oneuptime-synthetic-limit-applied`, `x-oneuptime-monitors-due-in-ms`,
//!   `Retry-After`, and `Date` clock-skew detection (`> 30s` warning).

use crate::config::{probe_user_agent, ProbeConfig};
use crate::openstack::types::OpenStackCollectionReport;
use crate::outbound_proxy::ProbeProxy;
use crate::recent_problems::{
    run_connectivity_self_test, what_it_means, ProbeRecentLogLevel, ProbeRecentProblemsTracker,
    CONNECTION_LOG, STALL_REQUEST_SEND, STALL_RESPONSE_BODY, STALL_SOCKET_ASSIGNMENT,
    STALL_TCP_CONNECT, STALL_TLS_HANDSHAKE, STALL_UNKNOWN, STALL_WAITING_FOR_RESPONSE,
};
use crate::registration::js_trim;
use crate::trusted_ca::TrustedCas;
use crate::watched_body::{WatchedBody, QUEUED_BYTES};
use crate::wire::{
    build_probe_key_headers, AuthenticatedPayload, ListData, NetworkFlowRecord, ProbeAuthBody,
    ProbeMonitorResponse, ProbeStatusReport, SnmpTrap, SyslogMessage, NO_MONITOR_DUE,
    PROBE_MONITORS_DUE_IN_HEADER, PROBE_SYNTHETIC_LIMIT_APPLIED_HEADER,
};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use flate2::{write::GzEncoder, Compression};
use http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use ou_http_kit::{connecting_within, parse_retry_after, tls_failure_code};
use ou_runtime::faults::Panicked;
use parking_lot::Mutex;
use reqwest::{redirect, Body, Client, Response};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::net::TcpStream;
use url::Url;

/// Minimum serialized JSON byte length before gzip-compressing control-plane uploads.
pub const PROBE_UPLOAD_GZIP_MIN_BYTES: usize = 8 * 1024;
/// Duration to send uncompressed uploads after a server refuses gzip with HTTP 400 or 415.
pub const PROBE_UPLOAD_GZIP_REFUSED_FOR: Duration = Duration::from_secs(5 * 60);
/// Default gzip compression level matching `PROBE_UPLOAD_GZIP_LEVEL = 3`.
pub const PROBE_UPLOAD_GZIP_LEVEL: u32 = 3;
/// Proven clock skew threshold beyond which a warning is emitted (`30_000` ms).
pub const PROBE_CLOCK_SKEW_WARN_MS: i64 = 30_000;
/// Maximum `x-oneuptime-monitors-due-in-ms` cap (24 hours, matching `MAX_PROBE_PENDING_WORK_DUE_IN_MS`).
pub const MAX_MONITORS_DUE_IN_MS: u64 = 24 * 60 * 60 * 1000;

/// Minimum upload timeout for Data Observability and Data Security result reports
/// (`RESULT_UPLOAD_TIMEOUT_IN_MS` in `CollectTableHealth.ts` and `ScanDatabases.ts`: 2 minutes).
pub const DATA_RESULT_UPLOAD_TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// Minimum upload timeout for large agentless collection reports such as VMware and XCP-ng
/// (`REPORT_UPLOAD_TIMEOUT_IN_MS` in `FetchVMwareWork.ts` and `FetchXcpNgWork.ts`: 5 minutes).
pub const COLLECTION_REPORT_UPLOAD_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The longest a request waits for its connection. A server that is there takes one at once, and
/// this leaves room for a few lost packets.
pub(crate) const LONGEST_CONNECT: Duration = Duration::from_secs(20);

/// How long TCP alone is given once a request got no connection, to see whether TCP was the part
/// that failed: long enough for one lost packet.
const TCP_ANSWERS_WITHIN: Duration = Duration::from_secs(3);

const GZIP_REFUSED_WARNING: &str =
    "control plane refused gzip-compressed probe upload; downgrading to uncompressed for 5 minutes";
const CLOCK_SKEW_WARNING: &str =
    "probe clock differs from OneUptime server Date header by more than 30s; enable NTP";
const SLOW_REQUEST_WARNING: &str = "slow control-plane request";

/// Errors returned by `ProbeApiClient`.
#[derive(Debug, Error)]
pub enum ProbeClientError {
    /// Shipped placeholder secret or invalid config prevented sending any request.
    #[error("probe configuration error: {0}")]
    Config(String),
    /// Network/transport failure (scrubbed of secrets) of a request that OneUptime may have.
    #[error("control-plane transport error: {0}")]
    Transport(String),
    /// No connection to OneUptime came about, so the request never left (scrubbed of secrets).
    #[error("control-plane transport error: {0}")]
    NotDelivered(String),
    /// Non-2xx HTTP response from OneUptime.
    #[error("control-plane HTTP {status}: {message}")]
    HttpStatus {
        /// HTTP status code.
        status: StatusCode,
        /// Sanitized response message.
        message: String,
        /// Parsed `Retry-After` duration if present.
        retry_after: Option<Duration>,
        /// What OneUptime said, as the Node probe read an error answer
        /// (`HTTPErrorResponse.statedMessage`): "" when it said nothing that reads as words.
        stated: String,
        /// The answer's `Retry-After`, as written.
        retry_after_value: Option<String>,
    },
    /// JSON serialization or deserialization error.
    #[error("wire JSON error: {0}")]
    Json(String),
    /// An error in the probe's own code ended the work.
    #[error("{0}")]
    Panicked(#[from] Panicked),
}

/// What OneUptime made of a batch of SNMP traps (`SnmpTrapBatchAnswer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnmpTrapBatchAnswer {
    /// It took every trap in it.
    Taken,
    /// It has no batch route (it is older than this probe): send them one at a time.
    NoBatchRoute,
}

/// Parsed `x-oneuptime-monitors-due-in-ms` scheduling hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorsDueHint {
    /// Server did not include a recognized hint (poll on normal schedule).
    Unknown,
    /// Server reported `"none"` (no monitors are scheduled for this probe).
    NoneDue,
    /// Server reported milliseconds until the next monitor becomes due.
    DueInMs(u64),
}

/// Result of `POST /monitor/list` or `POST /monitor-test/list`.
#[derive(Debug, Clone)]
pub struct MonitorListResponse {
    /// Parsed `ListData` items.
    pub list: ListData<Value>,
    /// Value of `x-oneuptime-synthetic-limit-applied`, if present and valid.
    pub synthetic_limit_applied: Option<usize>,
    /// Parsed `x-oneuptime-monitors-due-in-ms` hint.
    pub monitors_due_hint: MonitorsDueHint,
    /// Parsed `Retry-After` if present.
    pub retry_after: Option<Duration>,
}

/// Raw control-plane HTTP response summary.
#[derive(Debug, Clone)]
pub struct ControlPlaneResponse {
    /// HTTP status code.
    pub status: StatusCode,
    /// Response headers.
    pub headers: HeaderMap,
    /// Decoded JSON response body (or `Value::Null` for empty body).
    pub json: Value,
}

#[derive(Debug, Default)]
struct ClientRuntimeState {
    probe_id: Option<String>,
    gzip_refused_until: Option<Instant>,
    clock_skew_warned: bool,
    last_taken_at: Option<tokio::time::Instant>,
}

/// Returns `true` iff `a` and `b` share the exact same scheme, host (case-insensitive),
/// and effective port (`sameServerRedirectsOnly`).
pub fn is_same_server(a: &Url, b: &Url) -> bool {
    a.scheme().eq_ignore_ascii_case(b.scheme())
        && a.host_str()
            .map(str::to_ascii_lowercase)
            .zip(b.host_str().map(str::to_ascii_lowercase))
            .is_some_and(|(ha, hb)| ha == hb)
        && a.port_or_known_default() == b.port_or_known_default()
}

/// Computes proven clock skew in milliseconds from an HTTP `Date` header and local
/// `(sent_at, answered_at)` wall timestamps, matching `ProbeClockCheck.getProvenSkewMs`.
///
/// Positive return value means the probe clock is behind the server; negative means ahead;
/// `0` means the clocks may agree within the request RTT + 1-second HTTP-date granularity.
pub fn compute_proven_clock_skew_ms(
    date_header: &str,
    sent_at: DateTime<Utc>,
    answered_at: DateTime<Utc>,
) -> Option<i64> {
    if answered_at < sent_at {
        return None;
    }
    let server_dt = DateTime::parse_from_rfc2822(date_header.trim())
        .ok()?
        .with_timezone(&Utc);
    let server_ms = server_dt.timestamp_millis();
    let sent_ms = sent_at.timestamp_millis();
    let answered_ms = answered_at.timestamp_millis();

    let behind_ms = server_ms.saturating_sub(answered_ms);
    if behind_ms > 0 {
        return Some(behind_ms);
    }
    let ahead_ms = sent_ms.saturating_sub(server_ms.saturating_add(1_000));
    if ahead_ms > 0 {
        return Some(-ahead_ms);
    }
    Some(0)
}

/// Parses `x-oneuptime-synthetic-limit-applied`.
pub fn parse_synthetic_limit_applied(headers: &HeaderMap) -> Option<usize> {
    headers
        .get(PROBE_SYNTHETIC_LIMIT_APPLIED_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<usize>().ok())
}

/// Parses `x-oneuptime-monitors-due-in-ms`.
pub fn parse_monitors_due_hint(headers: &HeaderMap) -> MonitorsDueHint {
    let Some(raw) = headers
        .get(PROBE_MONITORS_DUE_IN_HEADER)
        .and_then(|v| v.to_str().ok())
    else {
        return MonitorsDueHint::Unknown;
    };
    let trimmed = raw.trim();
    if trimmed == NO_MONITOR_DUE {
        return MonitorsDueHint::NoneDue;
    }
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        // A digit string only fails to parse by overflowing; like
        // `ProbeMonitorsDue.readDueInMs`, any whole number is capped.
        let ms = trimmed.parse::<u64>().unwrap_or(u64::MAX);
        return MonitorsDueHint::DueInMs(ms.min(MAX_MONITORS_DUE_IN_MS));
    }
    MonitorsDueHint::Unknown
}

/// Control-plane HTTP client for talking to OneUptime's `/probe-ingest` routes.
#[derive(Clone)]
pub struct ProbeApiClient {
    ingest_base_url: String,
    oneuptime_base_url: String,
    probe_key: String,
    register_probe_key: Option<String>,
    probe_name: Option<String>,
    probe_description: Option<String>,
    probe_version: String,
    http: Client,
    state: Arc<Mutex<ClientRuntimeState>>,
    gzip_refused_for: Duration,
    slow_request_threshold: Duration,
    request_timeout: Duration,
    trusted_cas: TrustedCas,
    proxy: ProbeProxy,
    recent_problems: ProbeRecentProblemsTracker,
}

impl std::fmt::Debug for ProbeApiClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeApiClient")
            .field("ingest_base_url", &self.ingest_base_url)
            .field("probe_key", &"[REDACTED]")
            .field(
                "register_probe_key",
                &self.register_probe_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("probe_name", &self.probe_name)
            .field("probe_description", &self.probe_description)
            .field("probe_version", &self.probe_version)
            .field("gzip_refused_for", &self.gzip_refused_for)
            .field("slow_request_threshold", &self.slow_request_threshold)
            .field("request_timeout", &self.request_timeout)
            .finish_non_exhaustive()
    }
}

impl ProbeApiClient {
    /// Creates a new `ProbeApiClient` from a validated `ProbeConfig`.
    /// Refuses placeholder secrets immediately before opening any socket.
    pub fn new(config: &ProbeConfig) -> Result<Self, ProbeClientError> {
        config
            .validate_secrets()
            .map_err(|e| ProbeClientError::Config(e.to_string()))?;

        let redirect_policy = redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("too many redirects")
            } else if attempt
                .previous()
                .last()
                .is_none_or(|prev| is_same_server(prev, attempt.url()))
            {
                attempt.follow()
            } else {
                attempt.error("cross-origin redirect refused for probe credentials")
            }
        });

        let request_timeout = Duration::from_millis(config.api_request_timeout_ms);
        let builder = config
            .client_for_oneuptime()
            .redirect(redirect_policy)
            .timeout(request_timeout);
        let http = connecting_within(builder, connect_timeout(request_timeout))
            .build()
            .map_err(transport_error)?;

        Ok(Self {
            ingest_base_url: config.probe_ingest_url.trim_end_matches('/').to_string(),
            oneuptime_base_url: config.oneuptime_base_url.trim_end_matches('/').to_string(),
            probe_key: config.probe_key.clone(),
            register_probe_key: config.register_probe_key.clone(),
            probe_name: config.probe_name.clone(),
            probe_description: config.probe_description.clone(),
            probe_version: config.probe_version.clone(),
            http,
            state: Arc::new(Mutex::new(ClientRuntimeState {
                probe_id: config.probe_id.clone(),
                gzip_refused_until: None,
                clock_skew_warned: false,
                last_taken_at: None,
            })),
            gzip_refused_for: PROBE_UPLOAD_GZIP_REFUSED_FOR,
            slow_request_threshold: Duration::from_millis(config.api_slow_request_threshold_ms),
            request_timeout,
            trusted_cas: config.trusted_cas.clone(),
            proxy: config.proxy.clone(),
            recent_problems: ProbeRecentProblemsTracker::new(
                config.send_recent_logs,
                Some(config.probe_key.clone()),
            ),
        })
    }

    /// Attaches a shared [`ProbeRecentProblemsTracker`] so slow-request warnings,
    /// transport failures, and server contact events are surfaced in `/alive` check-ins.
    pub fn with_recent_problems(mut self, tracker: ProbeRecentProblemsTracker) -> Self {
        self.recent_problems = tracker;
        self
    }

    /// Returns a handle to the client's [`ProbeRecentProblemsTracker`].
    pub fn recent_problems(&self) -> &ProbeRecentProblemsTracker {
        &self.recent_problems
    }

    /// Overrides the slow-request warning threshold (useful in tests).
    pub fn with_slow_request_threshold(mut self, threshold: Duration) -> Self {
        self.slow_request_threshold = threshold;
        self
    }

    /// Overrides the gzip refusal window (useful in tests).
    pub fn with_gzip_refused_duration(mut self, duration: Duration) -> Self {
        self.gzip_refused_for = duration;
        self
    }

    /// Returns the currently active Probe ID (from config or `/register` response).
    pub fn probe_id(&self) -> Option<String> {
        self.state.lock().probe_id.clone()
    }

    /// Sets the active Probe ID after registration.
    pub fn set_probe_id(&self, id: impl Into<String>) {
        self.state.lock().probe_id = Some(id.into());
    }

    /// When OneUptime last took a request of this probe, whichever it was.
    pub(crate) fn last_taken_at(&self) -> Option<tokio::time::Instant> {
        self.state.lock().last_taken_at
    }

    /// Returns `true` if gzip uploads are temporarily suppressed due to a 400/415 refusal.
    pub fn is_gzip_refused(&self) -> bool {
        let guard = self.state.lock();
        guard
            .gzip_refused_until
            .is_some_and(|until| Instant::now() < until)
    }

    /// Returns the OneUptime base URL (without `/probe-ingest`).
    pub fn oneuptime_base_url(&self) -> &str {
        &self.oneuptime_base_url
    }

    /// Returns the full Probe Ingest URL (`.../probe-ingest`).
    pub fn ingest_base_url(&self) -> &str {
        &self.ingest_base_url
    }

    /// Builds a `ProbeAuthBody` with `"probeKey"` and `"probeId"` serialized first.
    pub fn auth_body(&self) -> Result<ProbeAuthBody, ProbeClientError> {
        let probe_id = self
            .probe_id()
            .ok_or_else(|| ProbeClientError::Config("probe is not registered yet".to_string()))?;
        Ok(ProbeAuthBody::new(
            self.probe_key.clone(),
            probe_id,
            self.probe_version.clone(),
        ))
    }

    /// Registers a global probe (`POST /register`) or validates a pre-configured probe (`POST /alive`).
    pub async fn register_or_validate(&self) -> Result<String, ProbeClientError> {
        if let Some(ref reg_key) = self.register_probe_key {
            let body = json!({
                "probeKey": self.probe_key,
                "probeName": self.probe_name,
                "probeDescription": self.probe_description,
                "registerProbeKey": reg_key,
            });
            let resp = self.post_raw("/register", &body, false).await?;
            let id = resp
                .json
                .get("_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ProbeClientError::Json(
                        "Probe registration succeeded but probe ID is missing".to_string(),
                    )
                })?
                .to_string();
            self.set_probe_id(id.clone());
            Ok(id)
        } else {
            // `new` refuses a config with neither REGISTER_PROBE_KEY nor PROBE_ID.
            let probe_id = self.auth_body()?.probe_id;
            let _ = self.send_alive(json!({})).await?;
            Ok(probe_id)
        }
    }

    /// Sends a periodic liveness check-in (`POST /alive`) and checks server `Date` clock skew.
    pub async fn send_alive(
        &self,
        extra_fields: Value,
    ) -> Result<ControlPlaneResponse, ProbeClientError> {
        let auth = self.auth_body()?;
        let payload = AuthenticatedPayload {
            auth,
            payload: extra_fields,
        };
        let sent_at = Utc::now();
        let resp = self.post_raw("/alive", &payload, false).await?;
        let answered_at = Utc::now();
        self.observe_clock_skew(&resp.headers, sent_at, answered_at);
        Ok(resp)
    }

    /// Polls pending-work hints (`POST /probe/pending-work`).
    pub async fn fetch_pending_work(&self) -> Result<Value, ProbeClientError> {
        let auth = self.auth_body()?;
        let resp = self.post_raw("/probe/pending-work", &auth, false).await?;
        Ok(resp.json)
    }

    /// Reports probe offline self-check diagnostics (`POST /probe/status-report/offline`).
    pub async fn send_offline_status_report(
        &self,
        report: &ProbeStatusReport,
    ) -> Result<(), ProbeClientError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            status_report: &'a ProbeStatusReport,
        }
        let payload = AuthenticatedPayload {
            auth: self.auth_body()?,
            payload: Body {
                status_report: report,
            },
        };
        let _ = self
            .post_raw("/probe/status-report/offline", &payload, false)
            .await?;
        Ok(())
    }

    /// Claims due monitors (`POST /monitor/list`), sending `limit` and optional `syntheticLimit`.
    pub async fn fetch_monitor_list(
        &self,
        limit: usize,
        synthetic_limit: Option<usize>,
    ) -> Result<MonitorListResponse, ProbeClientError> {
        let mut extra = serde_json::Map::new();
        extra.insert("limit".to_string(), json!(limit));
        if let Some(syn) = synthetic_limit {
            extra.insert("syntheticLimit".to_string(), json!(syn));
        }
        let payload = AuthenticatedPayload {
            auth: self.auth_body()?,
            payload: Value::Object(extra),
        };
        into_monitor_list(self.post_raw("/monitor/list", &payload, false).await?)
    }

    /// Claims interactive monitor tests (`POST /monitor-test/list`).
    pub async fn fetch_monitor_test_list(
        &self,
        limit: usize,
    ) -> Result<MonitorListResponse, ProbeClientError> {
        let payload = AuthenticatedPayload {
            auth: self.auth_body()?,
            payload: json!({ "limit": limit }),
        };
        into_monitor_list(self.post_raw("/monitor-test/list", &payload, false).await?)
    }

    /// Uploads a batch of monitor results (`POST /probe/response/ingest-batch`), gzip-compressed
    /// when `>= 8192` bytes.
    pub async fn ingest_response_batch(
        &self,
        responses: &[ProbeMonitorResponse],
    ) -> Result<(), ProbeClientError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            probe_monitor_responses: &'a [ProbeMonitorResponse],
        }
        let payload = AuthenticatedPayload {
            auth: self.auth_body()?,
            payload: Body {
                probe_monitor_responses: responses,
            },
        };
        let _ = self
            .post_raw("/probe/response/ingest-batch", &payload, true)
            .await?;
        Ok(())
    }

    /// Uploads a single monitor result (`POST /probe/response/ingest`).
    pub async fn ingest_single_response(
        &self,
        response: &ProbeMonitorResponse,
    ) -> Result<(), ProbeClientError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            probe_monitor_response: &'a ProbeMonitorResponse,
        }
        let payload = AuthenticatedPayload {
            auth: self.auth_body()?,
            payload: Body {
                probe_monitor_response: response,
            },
        };
        let _ = self
            .post_raw("/probe/response/ingest", &payload, true)
            .await?;
        Ok(())
    }

    /// Reports an interactive monitor test result (`POST /probe/response/monitor-test-ingest/:testId`).
    pub async fn ingest_monitor_test_response(
        &self,
        test_id: &str,
        response: &ProbeMonitorResponse,
    ) -> Result<(), ProbeClientError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            probe_monitor_response: &'a ProbeMonitorResponse,
        }
        let payload = AuthenticatedPayload {
            auth: self.auth_body()?,
            payload: Body {
                probe_monitor_response: response,
            },
        };
        let route = format!("/probe/response/monitor-test-ingest/{test_id}");
        let _ = self.post_raw(&route, &payload, true).await?;
        Ok(())
    }

    /// Fetches combined pending monitor + network device count (`POST /monitor/pending-count`).
    pub async fn fetch_pending_count(&self) -> Result<u64, ProbeClientError> {
        let auth = self.auth_body()?;
        let resp = self
            .post_raw("/monitor/pending-count", &auth, false)
            .await?;
        let count = match resp.json.get("count") {
            Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
            Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
            _ => 0,
        };
        Ok(count)
    }

    /// Synchronizes SNMPv3 trap receiver configuration (`POST /probe/snmp-trap/receiver`).
    pub async fn sync_snmp_trap_receiver(&self, report: Value) -> Result<Value, ProbeClientError> {
        let payload = AuthenticatedPayload {
            auth: self.auth_body()?,
            payload: report,
        };
        let resp = self
            .post_raw("/probe/snmp-trap/receiver", &payload, false)
            .await?;
        Ok(resp.json)
    }

    /// Forwards a batch of SNMP traps (`POST /probe/snmp-trap/batch`, falling back to `/probe/snmp-trap` on 404/405).
    pub async fn send_snmp_trap_batch(&self, traps: &[SnmpTrap]) -> Result<(), ProbeClientError> {
        match self.send_snmp_trap_batch_route(traps).await? {
            SnmpTrapBatchAnswer::Taken => Ok(()),
            SnmpTrapBatchAnswer::NoBatchRoute => {
                for trap in traps {
                    self.send_snmp_trap(trap).await?;
                }
                Ok(())
            }
        }
    }

    /// Forwards a batch of SNMP traps to `POST /probe/snmp-trap/batch` alone: a OneUptime older
    /// than the route answers 404 or 405, which is [`SnmpTrapBatchAnswer::NoBatchRoute`].
    pub async fn send_snmp_trap_batch_route(
        &self,
        traps: &[SnmpTrap],
    ) -> Result<SnmpTrapBatchAnswer, ProbeClientError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct BatchBody<'a> {
            snmp_traps: &'a [SnmpTrap],
        }
        let payload = AuthenticatedPayload {
            auth: self.auth_body()?,
            payload: BatchBody { snmp_traps: traps },
        };
        match self
            .post_raw("/probe/snmp-trap/batch", &payload, true)
            .await
        {
            Ok(_) => Ok(SnmpTrapBatchAnswer::Taken),
            Err(ProbeClientError::HttpStatus { status, .. })
                if status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED =>
            {
                Ok(SnmpTrapBatchAnswer::NoBatchRoute)
            }
            Err(err) => Err(err),
        }
    }

    /// Forwards one SNMP trap (`POST /probe/snmp-trap`).
    pub async fn send_snmp_trap(&self, trap: &SnmpTrap) -> Result<(), ProbeClientError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct SingleBody<'a> {
            snmp_trap: &'a SnmpTrap,
        }
        let single = AuthenticatedPayload {
            auth: self.auth_body()?,
            payload: SingleBody { snmp_trap: trap },
        };
        let _ = self.post_raw("/probe/snmp-trap", &single, false).await?;
        Ok(())
    }

    /// Forwards a batch of syslog messages (`POST /probe/syslog`).
    pub async fn send_syslog_batch(
        &self,
        messages: &[SyslogMessage],
    ) -> Result<(), ProbeClientError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            syslog_messages: &'a [SyslogMessage],
        }
        let payload = AuthenticatedPayload {
            auth: self.auth_body()?,
            payload: Body {
                syslog_messages: messages,
            },
        };
        let _ = self.post_raw("/probe/syslog", &payload, true).await?;
        Ok(())
    }

    /// Forwards a batch of network flow records (`POST /probe/network-flow`), with the DNS names
    /// known for their addresses, each address as the records write it.
    pub async fn send_network_flow_batch(
        &self,
        records: &[NetworkFlowRecord],
        address_names: &BTreeMap<String, String>,
    ) -> Result<(), ProbeClientError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            flow_records: &'a [NetworkFlowRecord],
            #[serde(skip_serializing_if = "BTreeMap::is_empty")]
            address_names: &'a BTreeMap<String, String>,
        }
        let payload = AuthenticatedPayload {
            auth: self.auth_body()?,
            payload: Body {
                flow_records: records,
                address_names,
            },
        };
        let _ = self.post_raw("/probe/network-flow", &payload, true).await?;
        Ok(())
    }

    /// Posts an authenticated JSON payload to `route` under `PROBE_INGEST_URL` and returns the
    /// parsed JSON body. Used by network-device, diagnostic, discovery, packet-capture, and
    /// agentless polling loops.
    pub async fn post_authenticated_json(
        &self,
        route: &str,
        extra: Value,
        allow_gzip: bool,
    ) -> Result<ControlPlaneResponse, ProbeClientError> {
        self.post_authenticated_json_with_timeout(route, extra, allow_gzip, None)
            .await
    }

    /// Sends an authenticated POST request with an explicit request timeout override.
    pub async fn post_authenticated_json_with_timeout(
        &self,
        route: &str,
        extra: Value,
        allow_gzip: bool,
        timeout: Option<Duration>,
    ) -> Result<ControlPlaneResponse, ProbeClientError> {
        self.post_authenticated_json_with_options(route, extra, allow_gzip, false, timeout)
            .await
    }

    /// Sends an authenticated POST request with explicit gzip policy and timeout override.
    ///
    /// When `always_gzip` is `true` (and `allow_gzip` is `true`), the payload is gzip-compressed
    /// regardless of size (unless the server recently refused gzip with HTTP 400/415), matching
    /// Node's `ProbeUploadCompression.Always` used by agentless collection uploads.
    pub async fn post_authenticated_json_with_options(
        &self,
        route: &str,
        extra: impl Serialize,
        allow_gzip: bool,
        always_gzip: bool,
        timeout: Option<Duration>,
    ) -> Result<ControlPlaneResponse, ProbeClientError> {
        // A large report is not held as well while it is sent.
        let json_bytes = serde_json::to_vec(&AuthenticatedPayload {
            auth: self.auth_body()?,
            payload: extra,
        })
        .map_err(json_error)?;
        self.post_json_with_options(route, json_bytes, allow_gzip, always_gzip, timeout)
            .await
    }

    /// Claims due network devices (`POST /probe/network-device/list`).
    pub async fn fetch_network_device_list(&self, limit: usize) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json(
                "/probe/network-device/list",
                json!({ "limit": limit }),
                false,
            )
            .await?;
        Ok(resp.json)
    }

    /// Uploads a batch of network device poll reports (`POST /probe/network-device/response/ingest-batch`).
    pub async fn ingest_network_device_batch(
        &self,
        responses: &[Value],
    ) -> Result<(), ProbeClientError> {
        let _ = self
            .post_authenticated_json(
                "/probe/network-device/response/ingest-batch",
                json!({ "responses": responses }),
                true,
            )
            .await?;
        Ok(())
    }

    /// Uploads a single network device poll report (`POST /probe/network-device/response/ingest`).
    pub async fn ingest_network_device_single(
        &self,
        report: &Value,
    ) -> Result<(), ProbeClientError> {
        let _ = self
            .post_authenticated_json(
                "/probe/network-device/response/ingest",
                report.clone(),
                true,
            )
            .await?;
        Ok(())
    }

    /// Claims pending on-demand network device diagnostics (`POST /probe/network-device-diagnostic/list`).
    pub async fn fetch_network_device_diagnostics(
        &self,
        limit: usize,
    ) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json(
                "/probe/network-device-diagnostic/list",
                json!({ "limit": limit }),
                false,
            )
            .await?;
        Ok(resp.json)
    }

    /// Reports one network device diagnostic outcome (`POST /probe/network-device-diagnostic/response/ingest`).
    pub async fn ingest_network_device_diagnostic(
        &self,
        report: Value,
    ) -> Result<(), ProbeClientError> {
        let _ = self
            .post_authenticated_json(
                "/probe/network-device-diagnostic/response/ingest",
                report,
                true,
            )
            .await?;
        Ok(())
    }

    /// Claims pending network discovery scans (`POST /probe/discovery-scan/list`).
    pub async fn fetch_discovery_scans(
        &self,
        exclude_scan_ids: &[String],
    ) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json(
                "/probe/discovery-scan/list",
                json!({ "excludeScanIds": exclude_scan_ids }),
                false,
            )
            .await?;
        Ok(resp.json)
    }

    /// Reports a discovery scan progress or completion payload (`POST /probe/discovery-scan/result`).
    pub async fn ingest_discovery_scan_result(
        &self,
        report: Value,
    ) -> Result<(), ProbeClientError> {
        let _ = self
            .post_authenticated_json("/probe/discovery-scan/result", report, true)
            .await?;
        Ok(())
    }

    /// Reports this probe's packet capture capability (`POST /probe/packet-capture/capability`).
    pub async fn report_packet_capture_capability(
        &self,
        capability: Value,
    ) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json(
                "/probe/packet-capture/capability",
                json!({ "packetCaptureCapability": capability }),
                false,
            )
            .await?;
        Ok(resp.json)
    }

    /// Claims pending packet captures and stop requests (`POST /probe/packet-capture/list`).
    pub async fn fetch_packet_captures(
        &self,
        limit: usize,
        running_packet_capture_ids: &[String],
    ) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json(
                "/probe/packet-capture/list",
                json!({
                    "limit": limit,
                    "runningPacketCaptureIds": running_packet_capture_ids,
                }),
                false,
            )
            .await?;
        Ok(resp.json)
    }

    /// Reports a finished or failed packet capture (`POST /probe/packet-capture/response/ingest`),
    /// given `timeout` to answer: a capture file is far larger than any other probe request.
    pub async fn ingest_packet_capture_result(
        &self,
        report: Value,
        timeout: Duration,
    ) -> Result<(), ProbeClientError> {
        let payload = AuthenticatedPayload {
            auth: self.auth_body()?,
            payload: report,
        };
        let json_bytes = serde_json::to_vec(&payload).map_err(json_error)?;
        let _ = self
            .post_json(
                "/probe/packet-capture/response/ingest",
                json_bytes,
                true,
                Some(timeout),
            )
            .await?;
        Ok(())
    }

    /// Claims agentless host collection & connection-test jobs (`POST /probe/host/work`).
    pub async fn fetch_host_work(
        &self,
        running_host_ids: &[String],
    ) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json(
                "/probe/host/work",
                json!({ "runningHostIds": running_host_ids }),
                false,
            )
            .await?;
        Ok(resp.json)
    }

    /// Posts an agentless host collection report (`POST /probe/host/collection`), always
    /// gzip-compressed with at least a 5-minute upload timeout (`HOST_REPORT_UPLOAD_TIMEOUT_IN_MS`).
    pub async fn ingest_host_collection(&self, report: Value) -> Result<Value, ProbeClientError> {
        let timeout = self.request_timeout.max(COLLECTION_REPORT_UPLOAD_TIMEOUT);
        let resp = self
            .post_authenticated_json_with_options(
                "/probe/host/collection",
                report,
                true,
                true,
                Some(timeout),
            )
            .await?;
        Ok(resp.json)
    }

    /// Posts an agentless host connection test report (`POST /probe/host/test`).
    pub async fn ingest_host_test(&self, report: Value) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json("/probe/host/test", report, false)
            .await?;
        Ok(resp.json)
    }

    /// Claims Data Security scan work (`POST /probe/data-security/work`).
    pub async fn fetch_data_security_work(&self) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json("/probe/data-security/work", json!({}), false)
            .await?;
        Ok(resp.json)
    }

    /// Posts a Data Security scan report (`POST /probe/data-security/result`), allowing at least
    /// [`DATA_RESULT_UPLOAD_TIMEOUT`] (2 minutes) for larger reports.
    pub async fn ingest_data_security_result(&self, report: Value) -> Result<(), ProbeClientError> {
        let timeout = self.request_timeout.max(DATA_RESULT_UPLOAD_TIMEOUT);
        let _ = self
            .post_authenticated_json_with_timeout(
                "/probe/data-security/result",
                report,
                true,
                Some(timeout),
            )
            .await?;
        Ok(())
    }

    /// Claims Data Observability table-health work (`POST /probe/data-observability/work`).
    pub async fn fetch_data_observability_work(&self) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json("/probe/data-observability/work", json!({}), false)
            .await?;
        Ok(resp.json)
    }

    /// Posts a Data Observability table-health report (`POST /probe/data-observability/result`),
    /// allowing at least [`DATA_RESULT_UPLOAD_TIMEOUT`] (2 minutes) for larger catalog snapshots.
    pub async fn ingest_data_observability_result(
        &self,
        report: Value,
    ) -> Result<(), ProbeClientError> {
        let timeout = self.request_timeout.max(DATA_RESULT_UPLOAD_TIMEOUT);
        let _ = self
            .post_authenticated_json_with_timeout(
                "/probe/data-observability/result",
                report,
                true,
                Some(timeout),
            )
            .await?;
        Ok(())
    }

    /// Claims VMware vCenter collections & connection tests (`POST /probe/vmware/work`).
    pub async fn fetch_vmware_work(
        &self,
        running_vcenter_ids: &[String],
    ) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json(
                "/probe/vmware/work",
                json!({ "runningVMwareVCenterIds": running_vcenter_ids }),
                false,
            )
            .await?;
        Ok(resp.json)
    }

    /// Posts a VMware vCenter collection report (`POST /probe/vmware/collection`), gzip-compressed
    /// (`ProbeUploadCompression.Always`) with at least [`COLLECTION_REPORT_UPLOAD_TIMEOUT`] (5m).
    pub async fn ingest_vmware_collection(&self, report: Value) -> Result<Value, ProbeClientError> {
        let timeout = self.request_timeout.max(COLLECTION_REPORT_UPLOAD_TIMEOUT);
        let resp = self
            .post_authenticated_json_with_options(
                "/probe/vmware/collection",
                report,
                true,
                true,
                Some(timeout),
            )
            .await?;
        Ok(resp.json)
    }

    /// Posts a VMware vCenter connection test report (`POST /probe/vmware/test`).
    pub async fn ingest_vmware_test(&self, report: Value) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json("/probe/vmware/test", report, false)
            .await?;
        Ok(resp.json)
    }

    /// Claims XCP-ng collections & connection tests (`POST /probe/xcp-ng/work`).
    pub async fn fetch_xcp_ng_work(
        &self,
        running_connection_ids: &[String],
    ) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json(
                "/probe/xcp-ng/work",
                json!({ "runningXcpNgConnectionIds": running_connection_ids }),
                false,
            )
            .await?;
        Ok(resp.json)
    }

    /// Posts an XCP-ng collection report (`POST /probe/xcp-ng/collection`), always gzip-compressed
    /// with at least a 5-minute upload timeout (`XCP_NG_REPORT_UPLOAD_TIMEOUT_IN_MS`).
    pub async fn ingest_xcp_ng_collection(&self, report: Value) -> Result<Value, ProbeClientError> {
        let timeout = self.request_timeout.max(COLLECTION_REPORT_UPLOAD_TIMEOUT);
        let resp = self
            .post_authenticated_json_with_options(
                "/probe/xcp-ng/collection",
                report,
                true,
                true,
                Some(timeout),
            )
            .await?;
        Ok(resp.json)
    }

    /// Posts an XCP-ng connection test report (`POST /probe/xcp-ng/test`).
    pub async fn ingest_xcp_ng_test(&self, report: Value) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json("/probe/xcp-ng/test", report, false)
            .await?;
        Ok(resp.json)
    }

    /// Claims storage array collections & connection tests (`POST /probe/storage-array/work`).
    pub async fn fetch_storage_array_work(
        &self,
        running_connection_ids: &[String],
    ) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json(
                "/probe/storage-array/work",
                json!({ "runningStorageArrayConnectionIds": running_connection_ids }),
                false,
            )
            .await?;
        Ok(resp.json)
    }

    /// Posts a storage array collection report (`POST /probe/storage-array/collection`), always
    /// gzip-compressed with at least a 5-minute upload timeout (`REPORT_UPLOAD_TIMEOUT_IN_MS`).
    pub async fn ingest_storage_array_collection(
        &self,
        report: Value,
    ) -> Result<Value, ProbeClientError> {
        let timeout = self.request_timeout.max(COLLECTION_REPORT_UPLOAD_TIMEOUT);
        let resp = self
            .post_authenticated_json_with_options(
                "/probe/storage-array/collection",
                report,
                true,
                true,
                Some(timeout),
            )
            .await?;
        Ok(resp.json)
    }

    /// Posts a storage array connection test report (`POST /probe/storage-array/test`).
    pub async fn ingest_storage_array_test(
        &self,
        report: Value,
    ) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json("/probe/storage-array/test", report, false)
            .await?;
        Ok(resp.json)
    }

    /// Claims OpenStack cloud collections & connection tests (`POST /probe/openstack/work`).
    pub async fn fetch_openstack_work(
        &self,
        running_cloud_ids: &[String],
    ) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json(
                "/probe/openstack/work",
                json!({ "runningOpenStackCloudIds": running_cloud_ids }),
                false,
            )
            .await?;
        Ok(resp.json)
    }

    /// Posts an OpenStack cloud collection report (`POST /probe/openstack/collection`), always
    /// gzip-compressed with at least a 5-minute upload timeout (`REPORT_UPLOAD_TIMEOUT_IN_MS`).
    pub async fn ingest_openstack_collection(
        &self,
        report: OpenStackCollectionReport,
    ) -> Result<Value, ProbeClientError> {
        let timeout = self.request_timeout.max(COLLECTION_REPORT_UPLOAD_TIMEOUT);
        let resp = self
            .post_authenticated_json_with_options(
                "/probe/openstack/collection",
                report,
                true,
                true,
                Some(timeout),
            )
            .await?;
        Ok(resp.json)
    }

    /// Posts an OpenStack cloud connection test report (`POST /probe/openstack/test`).
    pub async fn ingest_openstack_test(&self, report: Value) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json("/probe/openstack/test", report, false)
            .await?;
        Ok(resp.json)
    }

    /// Claims OpenStack API & lifecycle check work (`POST /probe/openstack/checks/work`).
    pub async fn fetch_openstack_checks_work(
        &self,
        running_api_check_ids: &[String],
        running_lifecycle_check_ids: &[String],
    ) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json(
                "/probe/openstack/checks/work",
                json!({
                    "runningApiCheckIds": running_api_check_ids,
                    "runningLifecycleCheckIds": running_lifecycle_check_ids,
                }),
                false,
            )
            .await?;
        Ok(resp.json)
    }

    /// Posts an OpenStack API or lifecycle check report (`POST /probe/openstack/checks/report`).
    pub async fn ingest_openstack_checks_report(
        &self,
        report: Value,
    ) -> Result<Value, ProbeClientError> {
        let resp = self
            .post_authenticated_json("/probe/openstack/checks/report", report, true)
            .await?;
        Ok(resp.json)
    }

    /// Executes an HTTP POST against `route` under `PROBE_INGEST_URL`, handling
    /// auth headers, optional gzip compression (`>= 8192` bytes), and automatic
    /// 5-minute downgrade on HTTP 400/415.
    async fn post_raw<T: Serialize>(
        &self,
        route: &str,
        body: &T,
        allow_gzip: bool,
    ) -> Result<ControlPlaneResponse, ProbeClientError> {
        let json_bytes = serde_json::to_vec(body).map_err(json_error)?;
        self.post_json(route, json_bytes, allow_gzip, None).await
    }

    /// The non-generic body of [`Self::post_raw`], once the payload is JSON bytes: answered
    /// within `timeout` when one is given, else within `PROBE_API_REQUEST_TIMEOUT_IN_MS`.
    async fn post_json(
        &self,
        route: &str,
        json_bytes: Vec<u8>,
        allow_gzip: bool,
        timeout: Option<Duration>,
    ) -> Result<ControlPlaneResponse, ProbeClientError> {
        self.post_json_with_options(route, json_bytes, allow_gzip, false, timeout)
            .await
    }

    async fn post_json_with_options(
        &self,
        route: &str,
        json_bytes: Vec<u8>,
        allow_gzip: bool,
        always_gzip: bool,
        timeout: Option<Duration>,
    ) -> Result<ControlPlaneResponse, ProbeClientError> {
        let url = format!("{}{}", self.ingest_base_url, route);

        // Compressing into memory cannot fail; if it ever did, the upload goes uncompressed.
        let should_compress = allow_gzip
            && !self.is_gzip_refused()
            && (always_gzip || json_bytes.len() >= PROBE_UPLOAD_GZIP_MIN_BYTES);
        let compressed = should_compress
            .then(|| gzip_compress(&json_bytes).ok())
            .flatten();

        if let Some(compressed) = compressed {
            match self.send_bytes(&url, compressed, true, timeout).await {
                Ok(resp) => return Ok(resp),
                Err(ProbeClientError::HttpStatus { status, .. })
                    if status == StatusCode::BAD_REQUEST
                        || status == StatusCode::UNSUPPORTED_MEDIA_TYPE =>
                {
                    {
                        let mut guard = self.state.lock();
                        guard.gzip_refused_until = Some(Instant::now() + self.gzip_refused_for);
                    }
                    tracing::warn!(%status, route, "{GZIP_REFUSED_WARNING}");
                    return self.send_bytes(&url, json_bytes, false, timeout).await;
                }
                Err(err) => return Err(err),
            }
        }

        self.send_bytes(&url, json_bytes, false, timeout).await
    }

    async fn send_bytes(
        &self,
        url: &str,
        payload: Vec<u8>,
        is_gzip: bool,
        timeout: Option<Duration>,
    ) -> Result<ControlPlaneResponse, ProbeClientError> {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        if is_gzip {
            headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        }
        if let Some(pid) = self.probe_id() {
            // Static header names and URI-encoded (visible ASCII) values are always valid.
            headers.extend(
                build_probe_key_headers(&pid, &self.probe_key)
                    .into_iter()
                    .filter_map(|(name, value)| {
                        Some((
                            HeaderName::from_static(name),
                            HeaderValue::from_str(&value).ok()?,
                        ))
                    }),
            );
        }

        let started_wall = Utc::now();
        let started = Instant::now();
        let sent = self.send_payload(url, headers, payload.into(), timeout);
        let resp = match sent.await {
            Ok(resp) => resp,
            Err((e, is_written)) => {
                let after = started.elapsed();
                let scrubbed = scrub_secret(&error_chain(&e), &self.probe_key);
                let stalled_at = self.stalled_at(url, &e, is_written).await;
                self.note_failed_request(url, (started_wall, after), stalled_at, &scrubbed);
                return Err(if e.is_connect() {
                    ProbeClientError::NotDelivered(scrubbed)
                } else {
                    ProbeClientError::Transport(scrubbed)
                });
            }
        };

        let status = resp.status();
        let resp_headers = resp.headers().clone();
        let body_bytes = match resp.bytes().await {
            Ok(bytes) => bytes,
            Err(e) => {
                let ran = (started_wall, started.elapsed());
                let scrubbed = scrub_secret(&error_chain(&e), &self.probe_key);
                self.note_failed_request(url, ran, STALL_RESPONSE_BODY, &scrubbed);
                return Err(ProbeClientError::Transport(scrubbed));
            }
        };
        let elapsed = started.elapsed();
        self.recent_problems.record_server_contact(Utc::now());

        if elapsed >= self.slow_request_threshold {
            let elapsed_ms = elapsed.as_millis();
            let threshold_ms = self.slow_request_threshold.as_millis();
            let msg = format!(
                "{SLOW_REQUEST_WARNING}: POST {url} took {elapsed_ms}ms (threshold {threshold_ms}ms, HTTP {})",
                status.as_u16()
            );
            let seq_before = self.recent_problems.next_seq();
            tracing::warn!(
                url,
                elapsed_ms = elapsed_ms as u64,
                threshold_ms = threshold_ms as u64,
                status = status.as_u16(),
                "{SLOW_REQUEST_WARNING}"
            );
            // If no tracing capture subscriber is installed (e.g. direct client unit test),
            // record the slow-request warning explicitly so it is never lost.
            if self.recent_problems.next_seq() == seq_before {
                self.recent_problems
                    .record_log(ProbeRecentLogLevel::Warn, msg, Utc::now());
            }
        }

        if !status.is_success() {
            let msg = extract_error_message(&body_bytes, &self.probe_key);
            return Err(ProbeClientError::HttpStatus {
                status,
                message: msg,
                retry_after: extract_retry_after(&resp_headers),
                stated: scrub_secret(&stated_message(&body_bytes), &self.probe_key),
                retry_after_value: resp_headers
                    .get(header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string),
            });
        }

        self.state.lock().last_taken_at = Some(tokio::time::Instant::now());
        let json = if body_bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body_bytes).unwrap_or_else(|_| {
                Value::String(String::from_utf8_lossy(&body_bytes).into_owned())
            })
        };

        Ok(ControlPlaneResponse {
            status,
            headers: resp_headers,
            json,
        })
    }

    /// Posts `payload` to `url`. With the error of one that failed comes whether the connection had
    /// taken all of it.
    async fn send_payload(
        &self,
        url: &str,
        headers: HeaderMap,
        payload: Bytes,
        timeout: Option<Duration>,
    ) -> Result<Response, (reqwest::Error, bool)> {
        let send = |body: Body| {
            let mut request = self.http.post(url).headers(headers.clone()).body(body);
            if let Some(timeout) = timeout {
                request = request.timeout(timeout);
            }
            request.send()
        };
        if payload.len() > QUEUED_BYTES {
            let (body, is_taken) = WatchedBody::new(payload.clone());
            let answer = send(Body::wrap(body)).await;
            let answer = answer.map_err(|error| (error, is_taken.load(Ordering::Acquire)))?;
            // The client goes on to where a request moved with a body that it can send again.
            let moved = [
                StatusCode::TEMPORARY_REDIRECT,
                StatusCode::PERMANENT_REDIRECT,
            ];
            if !moved.contains(&answer.status()) {
                return Ok(answer);
            }
        }
        send(payload.into()).await.map_err(|error| (error, true))
    }

    /// Says in the log, and keeps for the probe's page, that a request to `url` got no answer: when
    /// it began and how long it took (`ran`), where it stopped, and why. Tests the connection step
    /// by step when that is due.
    fn note_failed_request(
        &self,
        url: &str,
        ran: (DateTime<Utc>, Duration),
        stalled_at: &'static str,
        error: &str,
    ) {
        let (began, after) = ran;
        tracing::error!(
            target: CONNECTION_LOG,
            stalledAt = stalled_at,
            "A request to OneUptime failed after {} ms: POST {url}: {error}. {}",
            after.as_millis(),
            what_it_means(stalled_at)
        );
        let problems = self.recent_problems.clone();
        if !problems.record_request_failure(began, stalled_at, Some(error)) {
            return;
        }
        let target = self.ingest_base_url.clone();
        let cas = self.trusted_cas.clone();
        let proxy = self.proxy.clone();
        let probe_key = self.probe_key.clone();
        let user_agent = probe_user_agent(&self.probe_version);
        tokio::spawn(async move {
            let test = run_connectivity_self_test(&target, &cas, &proxy, &user_agent).await;
            let stages = scrub_secret(&test.to_string(), &probe_key);
            tracing::error!(target: CONNECTION_LOG, "Connection test of {target}: {stages}.");
            problems.record_self_test(&test);
        });
    }

    /// Where a request to `url` stopped that ended in `error`, in the words that the docs explain
    /// (Custom Probes, Diagnosing a Disconnected Probe). `is_written`: whether the connection had
    /// taken all of it.
    async fn stalled_at(
        &self,
        url: &str,
        error: &reqwest::Error,
        is_written: bool,
    ) -> &'static str {
        if !error.is_connect() {
            return if !is_written && !error.is_redirect() {
                STALL_REQUEST_SEND
            } else if error.is_timeout() {
                STALL_WAITING_FOR_RESPONSE
            } else {
                STALL_UNKNOWN
            };
        }
        if tls_failure_code(error).is_some() {
            return STALL_TLS_HANDSHAKE;
        }
        let Ok(url) = Url::parse(url) else {
            return STALL_UNKNOWN;
        };
        // The time for a connection is one for all of its parts, so TCP is tried by itself.
        let hop = self.proxy.first_hop(&url);
        let connects = TcpStream::connect((hop.host, hop.port));
        let within = connect_timeout(self.request_timeout).min(TCP_ANSWERS_WITHIN);
        let has_tcp = matches!(tokio::time::timeout(within, connects).await, Ok(Ok(_)));
        if !has_tcp || url.scheme() != "https" {
            STALL_TCP_CONNECT
        } else if hop.is_proxy {
            STALL_SOCKET_ASSIGNMENT
        } else {
            STALL_TLS_HANDSHAKE
        }
    }

    fn observe_clock_skew(
        &self,
        headers: &HeaderMap,
        sent_at: DateTime<Utc>,
        answered_at: DateTime<Utc>,
    ) {
        let Some(date_str) = headers.get(header::DATE).and_then(|v| v.to_str().ok()) else {
            return;
        };
        let Some(skew_ms) = compute_proven_clock_skew_ms(date_str, sent_at, answered_at) else {
            return;
        };
        let mut guard = self.state.lock();
        if skew_ms.abs() <= PROBE_CLOCK_SKEW_WARN_MS {
            guard.clock_skew_warned = false;
            return;
        }
        if !guard.clock_skew_warned {
            guard.clock_skew_warned = true;
            tracing::warn!(operator_notice = true, skew_ms, "{CLOCK_SKEW_WARNING}");
        }
    }
}

/// Parses a `ListData` envelope and the scheduling headers of a monitor list claim.
fn into_monitor_list(resp: ControlPlaneResponse) -> Result<MonitorListResponse, ProbeClientError> {
    Ok(MonitorListResponse {
        list: ListData::from_json_value(resp.json).map_err(json_error)?,
        synthetic_limit_applied: parse_synthetic_limit_applied(&resp.headers),
        monitors_due_hint: parse_monitors_due_hint(&resp.headers),
        retry_after: extract_retry_after(&resp.headers),
    })
}

fn json_error(err: serde_json::Error) -> ProbeClientError {
    ProbeClientError::Json(err.to_string())
}

/// How long a request may wait for its connection, of the `request_timeout` it has in all: without
/// a limit of its own, a request that never left would look like one that OneUptime did not answer.
fn connect_timeout(request_timeout: Duration) -> Duration {
    (request_timeout / 2).min(LONGEST_CONNECT)
}

fn transport_error(err: reqwest::Error) -> ProbeClientError {
    ProbeClientError::Transport(error_chain(&err))
}

/// `error` in its own words, then each cause's in turn: why a request got no answer.
pub(crate) fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(source) = cause {
        text.push_str(": ");
        text.push_str(&source.to_string());
        cause = source.source();
    }
    text
}

fn gzip_compress(input: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::new(PROBE_UPLOAD_GZIP_LEVEL));
    encoder.write_all(input)?;
    encoder.finish()
}

fn extract_retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| parse_retry_after(s, Utc::now(), Duration::from_secs(300)))
}

fn extract_error_message(body: &[u8], secret: &str) -> String {
    if body.is_empty() {
        return "empty error response".to_string();
    }
    let raw = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .or_else(|| v.get("message"))
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .unwrap_or_else(|| String::from_utf8_lossy(body).chars().take(256).collect());
    scrub_secret(&raw, secret)
}

/// What an error answer states, as the Node probe read it (`HTTPErrorResponse.statedMessage`):
/// the first of its `data`, `message` and `error` that is text with words in it, or that holds
/// a `message` or `error` that is; "" when none does.
fn stated_message(body: &[u8]) -> String {
    let Ok(Value::Object(answer)) = serde_json::from_slice::<Value>(body) else {
        return String::new();
    };
    let words = |value: Option<&Value>| match value {
        Some(Value::String(text)) if !js_trim(text).is_empty() => Some(text.clone()),
        _ => None,
    };
    ["data", "message", "error"]
        .iter()
        .find_map(|key| match answer.get(*key) {
            Some(Value::Object(nested)) => {
                words(nested.get("message")).or_else(|| words(nested.get("error")))
            }
            value => words(value),
        })
        .unwrap_or_default()
}

fn scrub_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, "[REDACTED]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::export_otlp_metrics_once;
    use crate::proxy_tunnel::tests::{FakeProxy, ProxyAnswer};
    use crate::self_telemetry::ProbeSelfTelemetry;
    use crate::test_support::{
        capture_logs, probe_client, saturated_listener, serve, serve_raw_http,
        spawn_changing_collector, wait_until,
    };
    use crate::wire::{NetworkFlowFormat, SnmpTrapVarbind};
    use axum::{
        body::Bytes,
        extract::{DefaultBodyLimit, State},
        http::HeaderMap as AxumHeaders,
        response::{IntoResponse, Response},
        routing::post,
        Json, Router,
    };
    use flate2::read::GzDecoder;
    use ou_config::EnvSource;
    use ou_http_kit::testing::CalledServer;
    use std::io::Read;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A firewall in front of OneUptime, and its access log, know the probe by this name.
    #[tokio::test]
    async fn every_request_to_oneuptime_names_the_probe_and_its_version() -> TestResult {
        let oneuptime = CalledServer::answering(r#"{"_id":"probe-1"}"#).await?;
        let url = oneuptime.url();
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", url.as_str()),
            ("PROBE_KEY", "a-strong-random-key-for-tests"),
            ("REGISTER_PROBE_KEY", "another-strong-random-key-for-tests"),
            ("APP_VERSION", "19.0.0"),
            ("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", url.as_str()),
            ("OPENTELEMETRY_EXPORTER_OTLP_HEADERS", "x-oneuptime-token=t"),
        ]);
        let config = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&config)?;
        client.register_or_validate().await?;
        client.send_alive(json!({})).await?;
        let telemetry = ProbeSelfTelemetry::new(&config, Instant::now(), Arc::new(|| 0))?;
        assert!(telemetry.export_metrics_once().await?);
        export_otlp_metrics_once(&config, &url, 1.0, 0).await?;
        let (cas, proxy) = (&config.trusted_cas, &config.proxy);
        let name = probe_user_agent(&config.probe_version);
        run_connectivity_self_test(client.ingest_base_url(), cas, proxy, &name).await;
        assert_eq!(
            oneuptime.callers(),
            [
                "POST /probe-ingest/register OneUptime-Probe/19.0.0",
                "POST /probe-ingest/alive OneUptime-Probe/19.0.0",
                "POST /v1/metrics OneUptime-Probe/19.0.0",
                "POST /v1/metrics OneUptime-Probe/19.0.0",
                "GET /probe-ingest OneUptime-Probe/19.0.0",
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn reaches_a_oneuptime_whose_certificate_authority_is_in_node_extra_ca_certs(
    ) -> Result<(), crate::test_support::BoxError> {
        let ca = crate::test_support::TestCa::new()?;
        let (addr, server) = crate::test_support::serve_https(&ca, "{}").await?;
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("trusted.pem");
        std::fs::write(&file, ca.pem())?;
        let url = format!("https://{addr}");
        let file = file.display().to_string();
        let client_trusting =
            |trusted: Option<&str>| -> Result<ProbeApiClient, crate::test_support::BoxError> {
                let mut env = vec![
                    ("ONEUPTIME_URL", url.as_str()),
                    ("PROBE_ID", "probe-test"),
                    ("PROBE_KEY", "a-strong-random-key-for-tests"),
                ];
                env.extend(trusted.map(|file| ("NODE_EXTRA_CA_CERTS", file)));
                let config = ProbeConfig::from_env(&EnvSource::from_pairs(env), None)?;
                Ok(ProbeApiClient::new(&config)?)
            };
        // Trusted through NODE_EXTRA_CA_CERTS, as the Node probe trusted it.
        assert_eq!(
            client_trusting(Some(&file))?.fetch_pending_work().await?,
            json!({})
        );
        // Not without it.
        assert!(client_trusting(None)?.fetch_pending_work().await.is_err());
        server.abort();
        Ok(())
    }

    #[derive(Clone, Default)]
    struct MockServerState {
        reject_gzip_once: Arc<AtomicBool>,
        reject_trap_batch: Arc<AtomicBool>,
        last_raw_body: Arc<Mutex<String>>,
        last_headers: Arc<Mutex<Vec<(String, String)>>>,
        calls: Arc<AtomicUsize>,
    }

    async fn spawn_mock_control_plane(
        state: MockServerState,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/probe-ingest/register",
                post(|State(st): State<MockServerState>, body: Bytes| async move {
                    *st.last_raw_body.lock() = String::from_utf8_lossy(&body).into_owned();
                    Json(json!({ "_id": "registered-probe-uuid" }))
                }),
            )
            .route(
                "/probe-ingest/alive",
                post(|State(st): State<MockServerState>, headers: AxumHeaders, body: Bytes| async move {
                    *st.last_raw_body.lock() = String::from_utf8_lossy(&body).into_owned();
                    *st.last_headers.lock() = headers
                        .iter()
                        .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
                        .collect();
                    let mut resp = Json(json!({ "status": "ok" })).into_response();
                    // Deliberately send a Date 120s in the past to test clock skew warning
                    resp.headers_mut().insert(
                        header::DATE,
                        HeaderValue::from_static("Mon, 01 Jan 2024 00:00:00 GMT"),
                    );
                    resp
                }),
            )
            .route(
                "/probe-ingest/probe/pending-work",
                post(|| async { Json(json!({ "monitors": true })) }),
            )
            .route(
                "/probe-ingest/probe/status-report/offline",
                post(|| async { Json(json!({ "ok": true })) }),
            )
            .route(
                "/probe-ingest/monitor/list",
                post(|| async {
                    let mut resp = Json(json!({
                        "data": [{"_id": "mon-1"}],
                        "count": 1,
                        "skip": 0,
                        "limit": 50
                    }))
                    .into_response();
                    resp.headers_mut().insert(
                        HeaderName::from_static(PROBE_SYNTHETIC_LIMIT_APPLIED_HEADER),
                        HeaderValue::from_static("4"),
                    );
                    resp.headers_mut().insert(
                        HeaderName::from_static(PROBE_MONITORS_DUE_IN_HEADER),
                        HeaderValue::from_static("15000"),
                    );
                    resp
                }),
            )
            .route(
                "/probe-ingest/monitor-test/list",
                post(|| async {
                    let mut resp = Json(json!([{"_id": "test-1"}])).into_response();
                    resp.headers_mut().insert(
                        HeaderName::from_static(PROBE_MONITORS_DUE_IN_HEADER),
                        HeaderValue::from_static("none"),
                    );
                    resp
                }),
            )
            .route(
                "/probe-ingest/probe/response/ingest-batch",
                post(|State(st): State<MockServerState>, headers: AxumHeaders, body: Bytes| async move {
                    st.calls.fetch_add(1, Ordering::SeqCst);
                    let is_gz = headers
                        .get(header::CONTENT_ENCODING)
                        .and_then(|v| v.to_str().ok())
                        == Some("gzip");
                    if is_gz && st.reject_gzip_once.load(Ordering::SeqCst) {
                        return (
                            StatusCode::UNSUPPORTED_MEDIA_TYPE,
                            Json(json!({ "error": "gzip unsupported" })),
                        )
                            .into_response();
                    }
                    let decoded = if is_gz {
                        let mut dec = GzDecoder::new(&body[..]);
                        let mut out = String::new();
                        let _ = dec.read_to_string(&mut out);
                        out
                    } else {
                        String::from_utf8_lossy(&body).into_owned()
                    };
                    *st.last_raw_body.lock() = decoded;
                    Json(json!({ "ok": true })).into_response()
                }),
            )
            .route(
                "/probe-ingest/probe/response/ingest",
                post(|| async { Json(json!({ "ok": true })) }),
            )
            .route(
                "/probe-ingest/probe/response/monitor-test-ingest/{test_id}",
                post(|| async { Json(json!({ "ok": true })) }),
            )
            .route(
                "/probe-ingest/monitor/pending-count",
                post(|| async { Json(json!({ "count": "42" })) }),
            )
            .route(
                "/probe-ingest/probe/snmp-trap/receiver",
                post(|| async { Json(json!({ "users": [] })) }),
            )
            .route(
                "/probe-ingest/probe/snmp-trap/batch",
                post(|State(st): State<MockServerState>| async move {
                    if st.reject_trap_batch.load(Ordering::SeqCst) {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    Json(json!({ "ok": true })).into_response()
                }),
            )
            .route(
                "/probe-ingest/probe/snmp-trap",
                post(|| async { Json(json!({ "ok": true })) }),
            )
            .route(
                "/probe-ingest/probe/syslog",
                post(|| async { Json(json!({ "ok": true })) }),
            )
            .route(
                "/probe-ingest/probe/network-flow",
                post(|| async { Json(json!({ "ok": true })) }),
            )
            .route(
                "/probe-ingest/redirect-cross-origin",
                post(|| async {
                    let mut resp: Response = StatusCode::TEMPORARY_REDIRECT.into_response();
                    resp.headers_mut().insert(
                        header::LOCATION,
                        HeaderValue::from_static("http://evil.example.org/steal"),
                    );
                    resp
                }),
            )
            .with_state(state);
        Ok(format!("http://{}", serve(app).await?))
    }

    #[tokio::test]
    async fn full_control_plane_protocol_gzip_downgrade_and_redirect_guard(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let state = MockServerState::default();
        let base_url = spawn_mock_control_plane(state.clone()).await?;

        // Global probe registration flow
        let reg_env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", base_url.as_str()),
            ("PROBE_KEY", "super-secret-probe-key-xyz"),
            ("REGISTER_PROBE_KEY", "super-secret-reg-key-xyz"),
            ("PROBE_NAME", "rust-probe-1"),
        ]);
        let cfg = ProbeConfig::from_env(&reg_env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        let id = client.register_or_validate().await?;
        assert_eq!(id, "registered-probe-uuid");
        assert_eq!(client.oneuptime_base_url(), base_url);
        assert_eq!(client.ingest_base_url(), format!("{base_url}/probe-ingest"));

        // Alive check verifies key order, URI-encoded headers, and clock skew
        let alive = client.send_alive(json!({ "hostname": "node-1" })).await?;
        assert_eq!(alive.status, StatusCode::OK);
        let raw_alive = state.last_raw_body.lock().clone();
        assert!(raw_alive.starts_with(
            r#"{"probeKey":"super-secret-probe-key-xyz","probeId":"registered-probe-uuid","#
        ));
        let hdrs = state.last_headers.lock().clone();
        assert!(hdrs
            .iter()
            .any(|(k, v)| k == "x-oneuptime-probe-id" && v == "registered-probe-uuid"));
        assert!(hdrs
            .iter()
            .any(|(k, v)| k == "x-oneuptime-probe-key" && v == "super-secret-probe-key-xyz"));

        // All control-plane routes
        let pending = client.fetch_pending_work().await?;
        assert_eq!(pending["monitors"], json!(true));
        client
            .send_offline_status_report(&ProbeStatusReport {
                is_ping_check_offline: false,
                is_website_check_offline: true,
                is_port_check_offline: false,
                hostname: "node-1".to_string(),
            })
            .await?;

        let list = client.fetch_monitor_list(50, Some(4)).await?;
        assert_eq!(list.list.data.len(), 1);
        assert_eq!(list.synthetic_limit_applied, Some(4));
        assert_eq!(list.monitors_due_hint, MonitorsDueHint::DueInMs(15_000));

        let tests = client.fetch_monitor_test_list(10).await?;
        assert_eq!(tests.list.data.len(), 1);
        assert_eq!(tests.monitors_due_hint, MonitorsDueHint::NoneDue);

        assert_eq!(client.fetch_pending_count().await?, 42);
        let _ = client.sync_snmp_trap_receiver(json!({})).await?;

        // Gzip compression for >= 8192 byte payload
        let mut big = ProbeMonitorResponse::new("p1", "m1", "s1", &id);
        big.response_body = Some(Value::String("A".repeat(12_000)));
        client.ingest_response_batch(&[big.clone()]).await?;
        assert!(!client.is_gzip_refused());
        assert!(state
            .last_raw_body
            .lock()
            .starts_with(r#"{"probeKey":"super-secret-probe-key-xyz","#));

        // Server returns 415 on gzip -> automatic immediate uncompressed resend + 5m downgrade
        state.reject_gzip_once.store(true, Ordering::SeqCst);
        let client_short_ttl = client
            .clone()
            .with_gzip_refused_duration(Duration::from_secs(60));
        client_short_ttl
            .ingest_response_batch(&[big.clone()])
            .await?;
        assert!(client_short_ttl.is_gzip_refused());

        // Single ingest & monitor test ingest
        client.ingest_single_response(&big).await?;
        client.ingest_monitor_test_response("test-99", &big).await?;

        // Passive batches + SNMP trap 404 fallback
        let trap = SnmpTrap {
            source_ip_address: "10.0.0.1".to_string(),
            trap_oid: "1.3.6.1.6.3.1.1.5.3".to_string(),
            snmp_version: "2c".to_string(),
            community: Some("public".to_string()),
            received_at: Utc::now(),
            varbinds: vec![SnmpTrapVarbind {
                oid: "1.3.6.1.2.1.2.2.1.1.1".to_string(),
                value: "1".to_string(),
            }],
            is_inform: None,
            security_name: None,
            security_level: None,
            engine_id: None,
            signed_by: None,
            context_name: None,
        };
        client
            .send_snmp_trap_batch(std::slice::from_ref(&trap))
            .await?;
        state.reject_trap_batch.store(true, Ordering::SeqCst);
        client.send_snmp_trap_batch(&[trap]).await?;

        client
            .send_syslog_batch(&[SyslogMessage {
                source_ip_address: "10.0.0.2".to_string(),
                facility: 1,
                severity: 5,
                timestamp: Utc::now(),
                hostname: Some("sw-1".to_string()),
                app_name: Some("kernel".to_string()),
                message: "link up".to_string(),
                received_at: Utc::now(),
                raw: Some("<13>link up".to_string()),
            }])
            .await?;

        client
            .send_network_flow_batch(
                &[NetworkFlowRecord {
                    exporter_ip_address: "10.0.0.1".to_string(),
                    source_ip_address: "10.0.0.5".to_string(),
                    destination_ip_address: "10.0.0.6".to_string(),
                    source_port: 0,
                    destination_port: 443,
                    protocol_number: 6,
                    octets: 1500,
                    packets: 10,
                    flow_start_at: Utc::now(),
                    flow_end_at: Utc::now(),
                    input_interface_index: Some(1),
                    output_interface_index: Some(2),
                    tcp_flags: Some(0x18),
                    tos: Some(0),
                    flow_format: Some(NetworkFlowFormat::NetFlowV5),
                    sampling_rate: Some(1),
                    flow_count: Some(1),
                }],
                &BTreeMap::new(),
            )
            .await?;

        // Cross-origin redirect MUST be refused (never leak probeKey)
        let cross = client
            .post_raw("/redirect-cross-origin", &json!({}), false)
            .await;
        assert!(matches!(cross, Err(ProbeClientError::Transport(_))));

        // Pre-configured probe ID validation path
        let direct_env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", base_url.as_str()),
            ("PROBE_ID", "direct-probe-id"),
            ("PROBE_KEY", "direct-secret-key-999"),
        ]);
        let direct_cfg = ProbeConfig::from_env(&direct_env, None)?;
        let direct_client = ProbeApiClient::new(&direct_cfg)?;
        assert_eq!(
            direct_client.register_or_validate().await?,
            "direct-probe-id"
        );

        Ok(())
    }

    #[test]
    fn helpers_same_server_clock_skew_and_headers() -> Result<(), Box<dyn std::error::Error>> {
        let a = Url::parse("https://oneuptime.com:443/probe-ingest")?;
        let b = Url::parse("https://ONEUPTIME.COM/other")?;
        let c = Url::parse("https://evil.com/probe-ingest")?;
        let d = Url::parse("http://oneuptime.com/probe-ingest")?;
        assert!(is_same_server(&a, &b));
        assert!(!is_same_server(&a, &c));
        assert!(!is_same_server(&a, &d));

        let server_time =
            DateTime::parse_from_rfc2822("Fri, 11 Dec 2026 22:00:00 GMT")?.with_timezone(&Utc);
        // Probe clock matches server
        assert_eq!(
            compute_proven_clock_skew_ms(
                "Fri, 11 Dec 2026 22:00:00 GMT",
                server_time,
                server_time + chrono::Duration::milliseconds(200)
            ),
            Some(0)
        );
        // Probe clock behind by 60s
        let behind = compute_proven_clock_skew_ms(
            "Fri, 11 Dec 2026 22:00:00 GMT",
            server_time - chrono::Duration::seconds(61),
            server_time - chrono::Duration::seconds(60),
        );
        assert_eq!(behind, Some(60_000));
        // Probe clock ahead by 60s
        let ahead = compute_proven_clock_skew_ms(
            "Fri, 11 Dec 2026 22:00:00 GMT",
            server_time + chrono::Duration::seconds(61),
            server_time + chrono::Duration::seconds(62),
        );
        assert_eq!(ahead, Some(-60_000));
        // Invalid ordering returns None
        assert_eq!(
            compute_proven_clock_skew_ms(
                "Fri, 11 Dec 2026 22:00:00 GMT",
                server_time + chrono::Duration::seconds(2),
                server_time
            ),
            None
        );

        let mut hdrs = HeaderMap::new();
        assert_eq!(parse_monitors_due_hint(&hdrs), MonitorsDueHint::Unknown);
        assert_eq!(parse_synthetic_limit_applied(&hdrs), None);
        hdrs.insert(
            HeaderName::from_static(PROBE_MONITORS_DUE_IN_HEADER),
            HeaderValue::from_static("not-a-num"),
        );
        assert_eq!(parse_monitors_due_hint(&hdrs), MonitorsDueHint::Unknown);
        assert_eq!(
            scrub_secret("leak mysecret here", "mysecret"),
            "leak [REDACTED] here"
        );
        assert_eq!(scrub_secret("plain", ""), "plain");
        assert_eq!(
            extract_error_message(br#"{"message":"bad req"}"#, ""),
            "bad req"
        );
        assert_eq!(extract_error_message(b"raw text err", ""), "raw text err");
        assert_eq!(extract_error_message(b"", ""), "empty error response");

        hdrs.insert(
            HeaderName::from_static(PROBE_MONITORS_DUE_IN_HEADER),
            HeaderValue::from_static("5000"),
        );
        assert_eq!(
            parse_monitors_due_hint(&hdrs),
            MonitorsDueHint::DueInMs(5000)
        );
        Ok(())
    }

    #[tokio::test]
    async fn client_handles_clock_skew_warning_empty_text_bodies_and_reg_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .route("/probe-ingest/register", post(|| async { Json(json!({})) }))
            .route(
                "/probe-ingest/alive",
                post(|| async {
                    let mut resp = Json(json!({ "ok": true })).into_response();
                    resp.headers_mut().insert(
                        header::DATE,
                        HeaderValue::from_static("Fri, 11 Dec 2020 00:00:00 GMT"),
                    );
                    resp
                }),
            )
            .route(
                "/probe-ingest/empty-ok",
                post(|| async { (StatusCode::OK, "") }),
            )
            .route(
                "/probe-ingest/text-ok",
                post(|| async { (StatusCode::OK, "plain-ok") }),
            )
            .route(
                "/probe-ingest/gzip-500",
                post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
            );
        let base = format!("http://{}", serve(app).await?);

        // Placeholder secret rejected by ProbeApiClient::new
        let bad_env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", base.as_str()),
            ("PROBE_ID", "p1"),
            ("PROBE_KEY", "secret"),
        ]);
        let bad_cfg = ProbeConfig::from_env(&bad_env, None)?;
        assert!(ProbeApiClient::new(&bad_cfg).is_err());

        // Missing _id on /register & auth_body before registration
        let reg_env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", base.as_str()),
            ("PROBE_KEY", "strong-random-key-for-reg-err"),
            ("REGISTER_PROBE_KEY", "strong-reg-key"),
        ]);
        let reg_client = ProbeApiClient::new(&ProbeConfig::from_env(&reg_env, None)?)?;
        assert!(reg_client.auth_body().is_err());
        assert!(matches!(
            reg_client.register_or_validate().await,
            Err(ProbeClientError::Json(_))
        ));

        // Clock skew > 30s warning + empty/text response bodies + gzip 500 propagation
        let ok_env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", base.as_str()),
            ("PROBE_ID", "p-skew"),
            ("PROBE_KEY", "strong-random-key-for-skew"),
        ]);
        let client = ProbeApiClient::new(&ProbeConfig::from_env(&ok_env, None)?)?;
        let _ = client.send_alive(json!({})).await?;
        let empty = client.post_raw("/empty-ok", &json!({}), false).await?;
        assert_eq!(empty.json, Value::Null);
        let txt = client.post_raw("/text-ok", &json!({}), false).await?;
        assert_eq!(txt.json, json!("plain-ok"));
        let big = json!({ "pad": "x".repeat(PROBE_UPLOAD_GZIP_MIN_BYTES + 100) });
        assert!(matches!(
            client.post_raw("/gzip-500", &big, true).await,
            Err(ProbeClientError::HttpStatus {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn monitors_due_hints_too_large_to_parse_are_capped() {
        // Regression: a whole number beyond u64 was read as "no hint" instead of the cap.
        let mut headers = HeaderMap::new();
        headers.insert(
            HeaderName::from_static(PROBE_MONITORS_DUE_IN_HEADER),
            HeaderValue::from_static("99999999999999999999999"),
        );
        assert_eq!(
            parse_monitors_due_hint(&headers),
            MonitorsDueHint::DueInMs(MAX_MONITORS_DUE_IN_MS)
        );
    }

    /// Whether a request that failed may have reached OneUptime says whether what it carried is
    /// sent again.
    #[tokio::test]
    async fn a_request_that_never_left_is_told_from_one_without_an_answer() -> TestResult {
        let post_to = |address: std::net::SocketAddr| async move {
            let url = format!("http://{address}");
            let env = EnvSource::from_pairs([
                ("ONEUPTIME_URL", url.as_str()),
                ("PROBE_ID", "probe-test"),
                ("PROBE_KEY", "a-strong-random-key-for-tests"),
                ("PROBE_API_REQUEST_TIMEOUT_IN_MS", "1000"),
            ]);
            let client = ProbeApiClient::new(&ProbeConfig::from_env(&env, None)?)?;
            let answer = client.post_raw("/alive", &json!({}), false).await;
            Ok::<_, Box<dyn std::error::Error>>(answer.map(|answer| answer.status))
        };
        // Nobody listens on the one, and the other takes no connection, as when a firewall drops
        // the packets.
        let (takes_none, _queued) = saturated_listener().await?;
        for address in ["127.0.0.1:1".parse()?, takes_none.local_addr()?] {
            let answer = post_to(address).await?;
            assert!(
                matches!(answer, Err(ProbeClientError::NotDelivered(_))),
                "{answer:?}"
            );
        }
        // Connected, and no answer comes.
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let answer = post_to(silent.local_addr()?).await?;
        assert!(
            matches!(&answer, Err(ProbeClientError::Transport(text)) if text.contains("timed out")),
            "{answer:?}"
        );
        // Connected, and closed without an answer, as a load balancer does that has nobody behind
        // it.
        let closing = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = closing.local_addr()?;
        let closes = tokio::spawn(async move { closing.accept().await.map(drop) });
        let answer = post_to(address).await?;
        assert!(
            matches!(&answer, Err(ProbeClientError::Transport(text)) if !text.contains("timed out")),
            "{answer:?}"
        );
        closes.await??;
        Ok(())
    }

    /// Issue #17706: packets that a firewall drops were reported as a server that does not answer,
    /// and every failure of a server with "ssl" in its address as one of the TLS handshake.
    #[tokio::test]
    async fn a_request_without_an_answer_says_where_it_stopped(
    ) -> Result<(), crate::test_support::BoxError> {
        let (answers_no_syn, _queued) = saturated_listener().await?;
        let says_nothing = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let ca = crate::test_support::TestCa::new()?;
        let (not_trusted, server) = crate::test_support::serve_https(&ca, "{}").await?;
        let opens = FakeProxy::start(not_trusted, ProxyAnswer::Opens, None).await?;
        let never_opens = ProxyAnswer::OpensUnless("CONNECT");
        let never_opens = FakeProxy::start(not_trusted, never_opens, None).await?;
        let dropped = answers_no_syn.local_addr()?;
        let silent = says_nothing.local_addr()?;
        let behind_a_proxy = "https://oneuptime.example.com";
        for (url, proxy, place) in [
            (format!("http://{dropped}"), "", STALL_TCP_CONNECT),
            (format!("https://{dropped}"), "", STALL_TCP_CONNECT),
            ("http://127.0.0.1:1/ssl".into(), "", STALL_TCP_CONNECT),
            (format!("https://{silent}"), "", STALL_TLS_HANDSHAKE),
            (format!("https://{not_trusted}"), "", STALL_TLS_HANDSHAKE),
            (
                behind_a_proxy.into(),
                opens.url.as_str(),
                STALL_TLS_HANDSHAKE,
            ),
            (
                behind_a_proxy.into(),
                never_opens.url.as_str(),
                STALL_SOCKET_ASSIGNMENT,
            ),
            (
                format!("http://{silent}/ssl"),
                "",
                STALL_WAITING_FOR_RESPONSE,
            ),
        ] {
            let env = EnvSource::from_pairs([
                ("ONEUPTIME_URL", url.as_str()),
                ("PROBE_ID", "probe-test"),
                ("PROBE_KEY", "a-strong-random-key-for-tests"),
                ("PROBE_API_REQUEST_TIMEOUT_IN_MS", "1000"),
                ("HTTPS_PROXY_URL", proxy),
            ]);
            let client = ProbeApiClient::new(&ProbeConfig::from_env(&env, None)?)?;
            let Err(error) = client.http.post(&url).send().await else {
                return Err(format!("{url} answered").into());
            };
            let stalled_at = client.stalled_at(&url, &error, true).await;
            assert_eq!(stalled_at, place, "{error:?}");
        }
        server.abort();
        Ok(())
    }

    /// A request that is not written in full before its time is up is told from one that waits for
    /// its answer, in the log and in what the probe's page shows (#18770).
    #[tokio::test]
    async fn a_request_the_far_end_stops_reading_is_told_from_one_that_waits() -> TestResult {
        let reads_nothing = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let app = Router::new()
            .route(
                "/probe-ingest/alive",
                post(|_: Bytes| std::future::pending::<StatusCode>()),
            )
            .layer(DefaultBodyLimit::disable());
        let reads_all = serve(app).await?;
        for (address, place, meaning) in [
            (
                reads_nothing.local_addr()?,
                STALL_REQUEST_SEND,
                "the request was never fully written",
            ),
            (
                reads_all,
                STALL_WAITING_FOR_RESPONSE,
                "The request was delivered",
            ),
        ] {
            let url = format!("http://{address}");
            let env = EnvSource::from_pairs([
                ("ONEUPTIME_URL", url.as_str()),
                ("PROBE_ID", "probe-test"),
                ("PROBE_KEY", "a-strong-random-key-for-tests"),
                ("PROBE_API_REQUEST_TIMEOUT_IN_MS", "1000"),
            ]);
            let client = ProbeApiClient::new(&ProbeConfig::from_env(&env, None)?)?;
            let (logs, _guard) = capture_logs();
            // The page shows a disconnection from the third failed request in a row on. Each is
            // more than two sockets hold between them.
            for _ in 0..3 {
                let body = vec![b' '; 24 * 1024 * 1024];
                let answer = client.post_json("/alive", body, false, None).await;
                assert!(
                    matches!(&answer, Err(ProbeClientError::Transport(text)) if text.contains("timed out")),
                    "{answer:?}"
                );
            }
            assert_eq!(logs.count(&format!("stalledAt=\"{place}\"")), 3);
            assert_eq!(logs.count(meaning), 3);
            let problems = client.recent_problems();
            problems.record_server_contact(Utc::now());
            let report = problems.read_for_check_in("inst-1", "host-1", Utc::now());
            let report = report.ok_or("a disconnection")?;
            assert_eq!(report.disconnections[0].stalled_at, place);
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_client_knows_when_oneuptime_last_took_a_request() -> TestResult {
        let answer = Arc::new(Mutex::new(StatusCode::INTERNAL_SERVER_ERROR));
        let (base_url, _) =
            spawn_changing_collector("/probe-ingest/alive", "", Arc::clone(&answer)).await?;
        let client = probe_client(&base_url)?;
        assert!(client.post_raw("/alive", &json!({}), false).await.is_err());
        assert_eq!(client.last_taken_at(), None);
        *answer.lock() = StatusCode::OK;
        client.post_raw("/alive", &json!({}), false).await?;
        let taken_at = client.last_taken_at();
        assert!(taken_at.is_some());
        *answer.lock() = StatusCode::SERVICE_UNAVAILABLE;
        assert!(client.post_raw("/alive", &json!({}), false).await.is_err());
        assert_eq!(client.last_taken_at(), taken_at);
        Ok(())
    }

    #[tokio::test]
    async fn same_server_redirects_are_followed_and_redirect_loops_are_cut_off() -> TestResult {
        let loops = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/probe-ingest/moved",
                post(|| async {
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(header::LOCATION, "/probe-ingest/landing")],
                    )
                }),
            )
            .route(
                "/probe-ingest/landing",
                post(|body: Bytes| async move { body }),
            )
            .route(
                "/probe-ingest/loop",
                post(|State(loops): State<Arc<AtomicUsize>>| async move {
                    loops.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(header::LOCATION, "/probe-ingest/loop")],
                    )
                }),
            )
            .with_state(Arc::clone(&loops));
        let client = probe_client(&format!("http://{}", serve(app).await?))?;

        for kept in ["kept".to_string(), "kept".repeat(QUEUED_BYTES)] {
            let kept = json!({ "is": kept });
            let moved = client.post_raw("/moved", &kept, false).await?;
            assert_eq!(moved.json, kept);
        }

        let looped = client.post_raw("/loop", &json!({}), false).await;
        assert!(
            matches!(looped, Err(ProbeClientError::Transport(_))),
            "{looped:?}"
        );
        assert_eq!(loops.load(Ordering::SeqCst), 5);
        Ok(())
    }

    #[tokio::test]
    async fn a_response_body_cut_short_is_a_transport_error() -> TestResult {
        let (addr, server) =
            serve_raw_http(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{\"partial\"").await?;
        let client = probe_client(&format!("http://{addr}"))?;
        let res = client.fetch_pending_work().await;
        assert!(
            matches!(res, Err(ProbeClientError::Transport(_))),
            "{res:?}"
        );
        drop(client);
        assert!(server
            .await??
            .starts_with(b"POST /probe-ingest/probe/pending-work HTTP/1.1\r\n"));
        Ok(())
    }

    struct Unserializable;

    impl Serialize for Unserializable {
        fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("refused to serialize"))
        }
    }

    #[tokio::test]
    async fn bodies_that_fail_to_serialize_are_json_errors_and_never_sent() -> TestResult {
        // Port 1 is closed: reaching the network would be a transport error instead.
        let client = probe_client("http://127.0.0.1:1")?;
        let res = client.post_raw("/alive", &Unserializable, false).await;
        assert!(
            matches!(&res, Err(ProbeClientError::Json(msg)) if msg == "refused to serialize"),
            "{res:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn monitor_lists_send_no_synthetic_limit_unless_asked_and_need_a_list() -> TestResult {
        let seen = Arc::new(Mutex::new(Value::Null));
        let app = Router::new()
            .route(
                "/probe-ingest/monitor/list",
                post(
                    |State(seen): State<Arc<Mutex<Value>>>, body: Bytes| async move {
                        *seen.lock() = serde_json::from_slice(&body).unwrap_or_default();
                        Json(json!({ "unexpected": true }))
                    },
                ),
            )
            .route(
                "/probe-ingest/monitor-test/list",
                post(|| async { Json(json!("not a list")) }),
            )
            .with_state(Arc::clone(&seen));
        let client = probe_client(&format!("http://{}", serve(app).await?))?;

        let list = client.fetch_monitor_list(25, None).await;
        assert!(matches!(list, Err(ProbeClientError::Json(_))), "{list:?}");
        let sent = seen.lock().clone();
        assert_eq!(sent["limit"], json!(25));
        assert!(sent.get("syntheticLimit").is_none());

        let tests = client.fetch_monitor_test_list(5).await;
        assert!(matches!(tests, Err(ProbeClientError::Json(_))), "{tests:?}");
        Ok(())
    }

    #[tokio::test]
    async fn pending_count_reads_numbers_and_defaults_to_zero() -> TestResult {
        let calls = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/probe-ingest/monitor/pending-count",
                post(|State(calls): State<Arc<AtomicUsize>>| async move {
                    match calls.fetch_add(1, Ordering::SeqCst) {
                        0 => Json(json!({ "count": 7 })),
                        _ => Json(json!({ "total": 7 })),
                    }
                }),
            )
            .with_state(calls);
        let client = probe_client(&format!("http://{}", serve(app).await?))?;
        assert_eq!(client.fetch_pending_count().await?, 7);
        assert_eq!(client.fetch_pending_count().await?, 0);
        Ok(())
    }

    #[tokio::test]
    async fn clock_skew_is_warned_once_until_the_clock_agrees_again() -> TestResult {
        let calls = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/probe-ingest/alive",
                post(|State(calls): State<Arc<AtomicUsize>>| async move {
                    let mut resp = Json(json!({ "ok": true })).into_response();
                    // Every answer but the third carries a Date years in the past.
                    if calls.fetch_add(1, Ordering::SeqCst) != 2 {
                        resp.headers_mut().insert(
                            header::DATE,
                            HeaderValue::from_static("Fri, 11 Dec 2020 00:00:00 GMT"),
                        );
                    }
                    resp
                }),
            )
            .with_state(calls);
        let client = probe_client(&format!("http://{}", serve(app).await?))?;
        let (logs, _guard) = capture_logs();

        client.send_alive(json!({})).await?;
        client.send_alive(json!({})).await?;
        assert_eq!(logs.count(CLOCK_SKEW_WARNING), 1);
        client.send_alive(json!({})).await?;
        client.send_alive(json!({})).await?;
        assert_eq!(logs.count(CLOCK_SKEW_WARNING), 2);
        Ok(())
    }

    #[tokio::test]
    async fn responses_without_a_readable_date_are_not_checked_for_skew() -> TestResult {
        let (logs, _guard) = capture_logs();
        for response in [
            &b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}"[..],
            &b"HTTP/1.1 200 OK\r\ndate: yesterday\r\ncontent-length: 2\r\n\r\n{}"[..],
        ] {
            let (addr, server) = serve_raw_http(response).await?;
            let client = probe_client(&format!("http://{addr}"))?;
            let alive = client.send_alive(json!({})).await?;
            assert_eq!(alive.json, json!({}));
            drop(client);
            assert!(server
                .await??
                .starts_with(b"POST /probe-ingest/alive HTTP/1.1\r\n"));
        }
        assert_eq!(logs.count(CLOCK_SKEW_WARNING), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_gzip_upload_is_logged_and_resent_uncompressed() -> TestResult {
        let encodings = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route(
                "/probe-ingest/probe/syslog",
                post(
                    |State(encodings): State<Arc<Mutex<Vec<String>>>>, headers: AxumHeaders| async move {
                        let encoding = headers
                            .get(header::CONTENT_ENCODING)
                            .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
                            .unwrap_or_default();
                        let refused = encoding == "gzip";
                        encodings.lock().push(encoding);
                        if refused { StatusCode::BAD_REQUEST } else { StatusCode::OK }
                    },
                ),
            )
            .with_state(Arc::clone(&encodings));
        let client = probe_client(&format!("http://{}", serve(app).await?))?;
        let (logs, _guard) = capture_logs();
        let message = SyslogMessage {
            source_ip_address: "10.0.0.2".to_string(),
            facility: 1,
            severity: 5,
            timestamp: Utc::now(),
            hostname: None,
            app_name: None,
            message: "x".repeat(PROBE_UPLOAD_GZIP_MIN_BYTES),
            received_at: Utc::now(),
            raw: None,
        };
        client.send_syslog_batch(&[message]).await?;
        assert_eq!(*encodings.lock(), vec!["gzip".to_string(), String::new()]);
        assert!(client.is_gzip_refused());
        assert_eq!(logs.count("route=\"/probe/syslog\""), 1);
        assert_eq!(logs.count(GZIP_REFUSED_WARNING), 1);
        Ok(())
    }

    #[test]
    fn an_error_answer_states_what_the_node_probe_read_from_it() {
        for (body, stated) in [
            (
                r#"{"data":"From data","message":"From message"}"#,
                "From data",
            ),
            (r#"{"data":"  ","message":"From message"}"#, "From message"),
            (r#"{"message":{"error":" Nested "}}"#, " Nested "),
            (r#"{"error":{"message":"Inner","error":"Other"}}"#, "Inner"),
            (r#"{"error":{"message":"\u00a0","error":"Other"}}"#, "Other"),
            (r#"{"data":{"code":1},"error":"Plain"}"#, "Plain"),
            (r#"{"message":5,"error":null}"#, ""),
            (r#"["message"]"#, ""),
            (r#""message""#, ""),
            ("<html>Bad gateway</html>", ""),
            ("", ""),
        ] {
            assert_eq!(stated_message(body.as_bytes()), stated, "{body}");
        }
    }

    #[tokio::test]
    async fn an_error_answer_keeps_its_words_and_its_retry_after() -> TestResult {
        let app = Router::new().route(
            "/probe-ingest/alive",
            post(|| async {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(header::RETRY_AFTER, "600")],
                    Json(json!({ "message": "Too many requests from a-strong-random-key-for-tests" })),
                )
            }),
        );
        let client = probe_client(&format!("http://{}", serve(app).await?))?;
        let busy = client.send_alive(json!({})).await.err();
        assert!(
            matches!(
                &busy,
                Some(ProbeClientError::HttpStatus { stated, retry_after_value, .. })
                    if stated == "Too many requests from [REDACTED]"
                        && retry_after_value.as_deref() == Some("600")
            ),
            "{busy:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_request_with_no_answer_says_why() -> TestResult {
        // Port 1 is closed.
        let client = probe_client("http://127.0.0.1:1")?;
        let error = client
            .send_alive(json!({}))
            .await
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(
            error.starts_with(
                "control-plane transport error: error sending request for url (http://127.0.0.1:1/probe-ingest/alive): "
            ),
            "{error}"
        );
        assert!(error.contains("Connection refused"), "{error}");
        Ok(())
    }

    #[tokio::test]
    async fn the_log_says_where_a_request_stopped_and_how_the_connection_test_went() -> TestResult {
        // Port 1 is closed.
        let base = "http://127.0.0.1:1";
        let client = probe_client(base)?;
        let (logs, _guard) = capture_logs();
        for _ in 0..3 {
            assert!(client.send_alive(json!({})).await.is_err());
        }
        let failed = format!(" ms: POST {base}/probe-ingest/alive: error sending request for url");
        assert_eq!(
            logs.count("ERROR message=A request to OneUptime failed after "),
            3
        );
        for said in [
            failed.as_str(),
            ": Connection refused (os error ",
            "stalledAt=\"TcpConnect\"",
            "nothing listens on that port",
        ] {
            assert_eq!(logs.count(said), 3, "{said}");
        }
        // After the third in a row the probe tests the connection, one step after the other.
        let tested = format!(
            "ERROR message=Connection test of {base}/probe-ingest: dns skipped, tcp failed after "
        );
        wait_until(&|| logs.count("Connection test of ") > 0).await?;
        assert_eq!(logs.count(&tested), 1);
        assert_eq!(logs.count("tls skipped, http skipped."), 1);
        Ok(())
    }

    #[tokio::test]
    async fn slow_control_plane_request_logs_warning_and_records_recent_problem() -> TestResult {
        let app = Router::new().route(
            "/probe-ingest/alive",
            post(|| async {
                tokio::time::sleep(Duration::from_millis(35)).await;
                Json(json!({ "ok": true }))
            }),
        );
        let client = probe_client(&format!("http://{}", serve(app).await?))?
            .with_slow_request_threshold(Duration::from_millis(10));
        let (logs, _guard) = capture_logs();
        let _ = client.send_alive(json!({})).await?;
        assert_eq!(logs.count(SLOW_REQUEST_WARNING), 1);
        let problems = client
            .recent_problems()
            .read_for_check_in("inst-slow", "host-slow", Utc::now())
            .ok_or("expected slow-request warning in recentProblems")?;
        assert!(problems
            .lines
            .iter()
            .any(|line| line.message.contains(SLOW_REQUEST_WARNING)));
        Ok(())
    }
}
