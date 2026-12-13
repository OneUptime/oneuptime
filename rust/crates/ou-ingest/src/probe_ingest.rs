//! Phase 3.5 (#13719): `ProbeAuthorization` (3 Auth Modes + Anti-Enumeration +
//! Brute-Force Limiting + 30s-Throttled `lastAlive`), Per-Process
//! `ProbeSchedulingLimiter`, All 19 `ProbeIngest/*` Route Groups, and
//! `POST /incoming-email/sendgrid/{secret}`.

use crate::auth::{JobEnqueuer, MemoryJobEnqueuer, REDACTED};
use crate::secondary::{parse_syslog_message, syslog_to_log_row, LARGE_BODY_LIMIT};
use crate::wire::{
    ct_eq_bytes, decode_http_body, header_str, json_error, json_error_with_retry_after,
    parse_multipart_form, sha256_hex, write_ch_rows, wrong_key_client, ClientPeer, WireCodecError,
};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_db_ch::IngestBuffer;
use ou_http_kit::is_shipped_secret_value;
use ou_jobs::EnqueueJob;
use ou_security::ClientIpResolver;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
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

/// Identical anti-enumeration error message for unknown probe ID or wrong key.
pub const WRONG_PROBE_ID_OR_KEY_MESSAGE: &str = "No probe has this ID and key. Open the probe under Monitors > Settings > Probes, copy its Probe ID and Probe Key, and set them as PROBE_ID and PROBE_KEY where the probe runs, then restart it.";
/// Error message when a request carries neither probe ID nor probe key.
pub const MISSING_PROBE_ID_OR_KEY_MESSAGE: &str = "The request did not carry a probe ID and key. Open the probe under Monitors > Settings > Probes, copy its Probe ID and Probe Key, and set them as PROBE_ID and PROBE_KEY where the probe runs.";

// ============================================================================
// 1. Opening-Bytes JSON Credential Parser (Mode 3, <= 4 KiB)
// ============================================================================

/// Credentials extracted from the opening bytes of a probe collection JSON body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeOpeningCredentials {
    /// Probe ID string.
    pub probe_id: String,
    /// Probe key string.
    pub probe_key: String,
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
// 2. Wrong-Key Brute-Force Rate Limiter & ProbeSchedulingLimiter
// ============================================================================

/// Tracks distinct wrong keys per `(client_ip, component_id)` within a window
/// so brute-forcing triggers `429 + Retry-After` while a misconfigured probe
/// repeating a single stale key is never locked out.
#[derive(Debug)]
pub struct WrongKeyLimiter {
    max_distinct_wrong_keys: usize,
    window: Duration,
    buckets: Mutex<HashMap<String, (Instant, HashSet<String>)>>,
}

impl WrongKeyLimiter {
    /// Creates a limiter triggering `429` once `max_distinct_wrong_keys` distinct
    /// wrong secrets are seen within `window`.
    pub fn new(max_distinct_wrong_keys: usize, window: Duration) -> Self {
        Self {
            max_distinct_wrong_keys: max_distinct_wrong_keys.max(1),
            window,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Checks whether `bucket_key` is already locked out before doing any lookup.
    pub fn check_blocked(&self, bucket_key: &str) -> Option<u64> {
        let now = Instant::now();
        let mut guard = self.buckets.lock();
        if let Some((start, hashes)) = guard.get(bucket_key) {
            if now.duration_since(*start) >= self.window {
                guard.remove(bucket_key);
                return None;
            }
            if hashes.len() >= self.max_distinct_wrong_keys {
                let remaining = self.window.saturating_sub(now.duration_since(*start));
                return Some(remaining.as_secs().max(1));
            }
        }
        None
    }

    /// Records a wrong presented secret and returns `Some(retry_after_secs)` if
    /// the brute-force ceiling is reached.
    pub fn record_wrong_key(&self, bucket_key: &str, presented_secret: &str) -> Option<u64> {
        let now = Instant::now();
        let hash = sha256_hex(presented_secret.as_bytes());
        let mut guard = self.buckets.lock();
        let entry = guard
            .entry(bucket_key.to_string())
            .or_insert_with(|| (now, HashSet::new()));
        if now.duration_since(entry.0) >= self.window {
            entry.0 = now;
            entry.1.clear();
        }
        entry.1.insert(hash);
        if entry.1.len() >= self.max_distinct_wrong_keys {
            let remaining = self.window.saturating_sub(now.duration_since(entry.0));
            return Some(remaining.as_secs().max(1));
        }
        None
    }
}

/// Probe scheduling lane isolating monitor lists, monitor tests, and other work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProbeSchedulingLane {
    /// General probe work (discovery, diagnostics, collections, packet capture, etc.).
    Work,
    /// Monitor list polling (`POST /monitor/list`).
    MonitorList,
    /// On-demand monitor test polling (`POST /monitor-test/list`).
    MonitorTest,
}

/// Per-process concurrency limiter for probe scheduling lanes.
#[derive(Debug)]
pub struct ProbeSchedulingLimiter {
    limits: HashMap<ProbeSchedulingLane, usize>,
    active: Mutex<HashMap<ProbeSchedulingLane, usize>>,
}

impl Default for ProbeSchedulingLimiter {
    fn default() -> Self {
        Self::new(32, 32, 16)
    }
}

impl ProbeSchedulingLimiter {
    /// Creates a limiter with explicit concurrency caps per lane.
    pub fn new(work_cap: usize, monitor_list_cap: usize, monitor_test_cap: usize) -> Self {
        let mut limits = HashMap::new();
        limits.insert(ProbeSchedulingLane::Work, work_cap);
        limits.insert(ProbeSchedulingLane::MonitorList, monitor_list_cap);
        limits.insert(ProbeSchedulingLane::MonitorTest, monitor_test_cap);
        Self {
            limits,
            active: Mutex::new(HashMap::new()),
        }
    }

    /// Attempts to acquire a concurrency slot on `lane`. Returns `None` if busy.
    pub fn try_acquire(&self, lane: ProbeSchedulingLane) -> Option<SchedulingSlotGuard<'_>> {
        let cap = self.limits.get(&lane).copied().unwrap_or(0);
        let mut guard = self.active.lock();
        let count = guard.entry(lane).or_insert(0);
        if *count >= cap {
            return None;
        }
        *count += 1;
        Some(SchedulingSlotGuard {
            limiter: self,
            lane,
        })
    }

    /// Returns the number of currently active slots on `lane`.
    pub fn active_count(&self, lane: ProbeSchedulingLane) -> usize {
        self.active.lock().get(&lane).copied().unwrap_or(0)
    }
}

/// RAII release handle for a `ProbeSchedulingLimiter` slot.
#[derive(Debug)]
pub struct SchedulingSlotGuard<'a> {
    limiter: &'a ProbeSchedulingLimiter,
    lane: ProbeSchedulingLane,
}

impl Drop for SchedulingSlotGuard<'_> {
    fn drop(&mut self) {
        // `try_acquire` made the lane's entry before handing out this slot,
        // and entries are never removed.
        let mut guard = self.limiter.active.lock();
        guard
            .entry(self.lane)
            .and_modify(|count| *count = count.saturating_sub(1));
    }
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
#[derive(Debug, Clone, Default)]
pub struct InboundEmailConfig {
    /// Configured inbound domain (e.g. `inbound.oneuptime.com`). `None` -> HTTP 400.
    pub domain: Option<String>,
    /// Installation webhook secret. `None` or shipped placeholder -> HTTP 503.
    pub webhook_secret: Option<String>,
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
    /// Wrong-key brute-force limiter.
    pub wrong_key_limiter: Arc<WrongKeyLimiter>,
    /// Who a wrong key is counted for (`TRUSTED_PROXY_HOPS`).
    pub client_ip: ClientIpResolver,
    /// Last-alive throttle tracker (`probe_id -> Instant` of last stamp).
    last_alive_stamps: Arc<Mutex<HashMap<String, Instant>>>,
    /// Count of actual `lastAlive` updates performed (useful for throttle tests).
    pub last_alive_write_count: Arc<Mutex<HashMap<String, u64>>>,
    /// Inbound email webhook configuration.
    pub inbound_email: Arc<RwLock<InboundEmailConfig>>,
}

impl std::fmt::Debug for ProbeIngestState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeIngestState")
            .field("buffered_bytes", &self.ingest_buffer.buffered_bytes())
            .field("scheduling_limiter", &self.scheduling_limiter)
            .finish()
    }
}

impl ProbeIngestState {
    /// Constructs a `ProbeIngestState` with default scheduling & wrong-key limiters.
    pub fn new(job_enqueuer: Arc<dyn JobEnqueuer>, ingest_buffer: Arc<dyn IngestBuffer>) -> Self {
        Self {
            probes: Arc::new(RwLock::new(HashMap::new())),
            register_probe_key: Arc::new(RwLock::new(None)),
            job_enqueuer,
            ingest_buffer,
            scheduling_limiter: Arc::new(ProbeSchedulingLimiter::default()),
            wrong_key_limiter: Arc::new(WrongKeyLimiter::new(5, Duration::from_secs(60))),
            client_ip: ClientIpResolver::default(),
            last_alive_stamps: Arc::new(Mutex::new(HashMap::new())),
            last_alive_write_count: Arc::new(Mutex::new(HashMap::new())),
            inbound_email: Arc::new(RwLock::new(InboundEmailConfig::default())),
        }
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

    /// Fire-and-forget 30s-throttled `lastAlive` stamp.
    fn stamp_last_alive_throttled(&self, probe_id: &str) {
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
        if should_stamp {
            let probes = Arc::clone(&self.probes);
            let writes = Arc::clone(&self.last_alive_write_count);
            let id = probe_id.to_string();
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
    fn verify_credentials(
        &self,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
        probe_id: Option<&str>,
        probe_key: Option<&str>,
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
        let bucket = wrong_key_client(headers, peer, &self.client_ip)
            .map(|client| format!("probe:{client}:{probe_id_norm}"));

        if let Some(retry_after) = bucket
            .as_deref()
            .and_then(|bucket| self.wrong_key_limiter.check_blocked(bucket))
        {
            return Err(json_error_with_retry_after(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many invalid probe key attempts. Try again later.",
                retry_after,
            ));
        }

        // Shipped/placeholder keys and mismatched keys all share the exact same
        // anti-enumeration refusal and brute-force accounting path.
        let found = if is_shipped_secret_value(Some(key_raw)) {
            None
        } else {
            self.probes.read().get(&probe_id_norm).cloned().filter(|p| {
                !is_shipped_secret_value(Some(&p.key))
                    && ct_eq_bytes(p.key.as_bytes(), key_raw.as_bytes())
            })
        };

        let Some(probe) = found else {
            if let Some(retry_after) = bucket
                .as_deref()
                .and_then(|bucket| self.wrong_key_limiter.record_wrong_key(bucket, key_raw))
            {
                return Err(json_error_with_retry_after(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Too many invalid probe key attempts. Try again later.",
                    retry_after,
                ));
            }
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                WRONG_PROBE_ID_OR_KEY_MESSAGE,
            ));
        };
        self.stamp_last_alive_throttled(&probe.id);
        Ok(probe)
    }

    /// Authorizes standard JSON probe routes (Mode 2 header OR Mode 1 body).
    fn authorize_json_request(
        &self,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
        body: &Bytes,
    ) -> Result<(ProbeRecord, Value), Response> {
        // Mode 2: Check headers BEFORE parsing body if headers are present
        let header_probe = if let Some((hid, hkey)) = read_probe_key_headers(headers) {
            Some(self.verify_credentials(headers, peer, hid.as_deref(), hkey.as_deref())?)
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
        let probe = self.verify_credentials(headers, peer, bid, bkey)?;
        Ok((probe, json_body))
    }

    /// Authorizes large collection upload routes using ALL 3 modes in order:
    /// Mode 2 (headers before body read) -> Mode 3 (opening <= 4 KiB bytes before
    /// full 50 MiB JSON parse) -> full body parse.
    fn authorize_collection_request(
        &self,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
        body: &Bytes,
    ) -> Result<(ProbeRecord, Value), Response> {
        // Mode 2: Header URI-encoded auth before touching body bytes
        let probe = if let Some((hid, hkey)) = read_probe_key_headers(headers) {
            self.verify_credentials(headers, peer, hid.as_deref(), hkey.as_deref())?
        } else {
            // Mode 3: Inflate/read opening bytes and check credentials BEFORE full JSON.parse
            let decoded_head =
                match decode_http_body(headers, body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false) {
                    Ok(b) => b,
                    Err(WireCodecError::TooLarge { max_bytes }) => {
                        return Err(json_error(
                            StatusCode::PAYLOAD_TOO_LARGE,
                            format!("Collection body exceeds {max_bytes} bytes."),
                        ))
                    }
                    Err(err) => return Err(json_error(StatusCode::BAD_REQUEST, err.to_string())),
                };
            let opening = parse_probe_report_opening(&decoded_head).ok_or_else(|| {
                json_error(StatusCode::BAD_REQUEST, MISSING_PROBE_ID_OR_KEY_MESSAGE)
            })?;
            let probe = self.verify_credentials(
                headers,
                peer,
                Some(&opening.probe_id),
                Some(&opening.probe_key),
            )?;
            let parsed: Value = serde_json::from_slice(&decoded_head).map_err(|_| {
                json_error(
                    StatusCode::BAD_REQUEST,
                    "Collection body must be valid JSON.",
                )
            })?;
            return Ok((probe, parsed));
        };

        let decoded =
            match decode_http_body(headers, body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false) {
                Ok(b) => b,
                Err(WireCodecError::TooLarge { max_bytes }) => {
                    return Err(json_error(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        format!("Collection body exceeds {max_bytes} bytes."),
                    ))
                }
                Err(err) => return Err(json_error(StatusCode::BAD_REQUEST, err.to_string())),
            };
        let parsed: Value = serde_json::from_slice(&decoded).map_err(|_| {
            json_error(
                StatusCode::BAD_REQUEST,
                "Collection body must be valid JSON.",
            )
        })?;
        Ok((probe, parsed))
    }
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
        // 9. NetworkFlow
        .route("/probe/network-flow", post(probe_network_flow))
        // 10. Syslog
        .route("/probe/syslog", post(probe_syslog))
        // 11-15. All 5 collection routers: host, vmware, xcp-ng, storage-array, openstack
        .route("/probe/host/work", post(collection_work))
        .route("/probe/host/collection", post(host_collection_ingest))
        .route("/probe/host/test", post(host_collection_test))
        .route("/probe/vmware/work", post(collection_work))
        .route("/probe/vmware/collection", post(vmware_collection_ingest))
        .route("/probe/vmware/test", post(vmware_collection_test))
        .route("/probe/xcp-ng/work", post(collection_work))
        .route("/probe/xcp-ng/collection", post(xcpng_collection_ingest))
        .route("/probe/xcp-ng/test", post(xcpng_collection_test))
        .route("/probe/storage-array/work", post(collection_work))
        .route(
            "/probe/storage-array/collection",
            post(storage_array_collection_ingest),
        )
        .route(
            "/probe/storage-array/test",
            post(storage_array_collection_test),
        )
        .route("/probe/openstack/work", post(collection_work))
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
        .with_state(state.clone());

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
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
}

fn queue_unavailable_503() -> Response {
    json_error_with_retry_after(
        StatusCode::SERVICE_UNAVAILABLE,
        "OneUptime's monitoring queue is temporarily unavailable. Retry shortly.",
        PROBE_QUEUE_RETRY_AFTER_SECS,
    )
}

async fn enqueue_or_503(state: &ProbeIngestState, queue: &str, payload: Value) -> Response {
    let job = EnqueueJob::new(queue, payload);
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

fn handle_scheduling_work(
    state: &ProbeIngestState,
    lane: ProbeSchedulingLane,
    body: &Value,
    required_capability: &str,
    empty_response: Value,
) -> Response {
    let Some(_slot) = state.scheduling_limiter.try_acquire(lane) else {
        if probe_has_capability(body, required_capability) {
            return json_error_with_retry_after(
                StatusCode::TOO_MANY_REQUESTS,
                "Probe scheduling lane is busy. Retry shortly.",
                PROBE_QUEUE_RETRY_AFTER_SECS,
            );
        }
        return (StatusCode::OK, Json(empty_response)).into_response();
    };
    (StatusCode::OK, Json(empty_response)).into_response()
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
        return json_error(
            StatusCode::BAD_REQUEST,
            "Global probe registration is turned off because REGISTER_PROBE_KEY is unset or a shipped placeholder.",
        );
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
        return json_error(
            StatusCode::BAD_REQUEST,
            "Invalid or missing registerProbeKey.",
        );
    }

    let reg_bucket = wrong_key_client(&headers, peer, &state.client_ip)
        .map(|client| format!("probe-reg:{client}"));
    if let Some(retry) = reg_bucket
        .as_deref()
        .and_then(|bucket| state.wrong_key_limiter.check_blocked(bucket))
    {
        return json_error_with_retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many wrong registration keys.",
            retry,
        );
    }

    if !ct_eq_bytes(presented_reg.as_bytes(), expected_reg_key.as_bytes()) {
        if let Some(retry) = reg_bucket.as_deref().and_then(|bucket| {
            state
                .wrong_key_limiter
                .record_wrong_key(bucket, presented_reg)
        }) {
            return json_error_with_retry_after(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many wrong registration keys.",
                retry,
            );
        }
        return json_error(
            StatusCode::BAD_REQUEST,
            "Invalid or missing registerProbeKey.",
        );
    }

    let probe_key = data
        .get("probeKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if probe_key.is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "The registration did not carry a probe key.",
        );
    }
    if is_shipped_secret_value(Some(probe_key)) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "The probe key is a shipped placeholder value and is refused.",
        );
    }

    let name = data
        .get("probeName")
        .and_then(Value::as_str)
        .unwrap_or("Global Probe")
        .to_string();
    let description = data
        .get("probeDescription")
        .and_then(Value::as_str)
        .map(ToString::to_string);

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
            key: probe_key.to_string(),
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
    let (probe, data) = state.authorize_json_request(headers, peer, body)?;
    Ok(enqueue_or_503(
        state,
        job_type,
        json!({ "probeId": probe.id, payload_field: data }),
    )
    .await)
}

async fn scheduling_work_authenticated(
    state: &ProbeIngestState,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    body: &Bytes,
    lane: ProbeSchedulingLane,
    retry_flag: &str,
    empty_response: Value,
) -> Result<Response, Response> {
    let (_, data) = state.authorize_json_request(headers, peer, body)?;
    Ok(handle_scheduling_work(
        state,
        lane,
        &data,
        retry_flag,
        empty_response,
    ))
}

async fn probe_alive(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, _) = state.authorize_json_request(&headers, peer, &body)?;
    Ok((
        StatusCode::OK,
        Json(json!({ "status": "ok", "probeId": probe.id })),
    )
        .into_response())
}

async fn probe_pending_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, _) = state.authorize_json_request(&headers, peer, &body)?;
    Ok((
        StatusCode::OK,
        Json(json!({ "probeId": probe.id, "pendingWork": {} })),
    )
        .into_response())
}

async fn probe_status_report_offline(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body)?;
    if data.get("statusReport").is_none() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "This probe's offline report had nothing in it.",
        ));
    }
    Ok(enqueue_or_503(
        &state,
        "probe-offline-report",
        json!({ "probeId": probe.id, "statusReport": data["statusReport"] }),
    )
    .await)
}

async fn probe_response_ingest(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body)?;
    if data.get("probeMonitorResponse").is_none() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "This probe sent a monitor result with nothing in it.",
        ));
    }
    Ok(enqueue_or_503(
        &state,
        "probe-ingest",
        json!({ "probeId": probe.id, "probeMonitorResponse": data["probeMonitorResponse"] }),
    )
    .await)
}

async fn probe_response_ingest_batch(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body)?;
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
    for item in items {
        let job = EnqueueJob::new(
            "probe-ingest",
            json!({ "probeId": probe.id, "probeMonitorResponse": item }),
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
    let (probe, data) = state.authorize_json_request(&headers, peer, &body)?;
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
    let (probe, data) = state.authorize_json_request(&headers, peer, &body)?;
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
    let (probe, data) = state.authorize_json_request(&headers, peer, &body)?;
    if test_id.trim().is_empty() {
        return Err(json_error(StatusCode::BAD_REQUEST, "testId is required."));
    }
    Ok(enqueue_or_503(
        &state,
        "probe-monitor-test",
        json!({ "probeId": probe.id, "testId": test_id, "payload": data }),
    )
    .await)
}

/// Node answers the number of this probe's monitors overdue by two minutes
/// (ProbePendingWorkCount), which needs the monitor-probe tables and is not
/// ported: this answers the job queue's backlog instead, and 503 when the
/// queue cannot tell it.
async fn probe_metrics_queue_size(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let _ = state.authorize_json_request(&headers, peer, &body)?;
    match state.job_enqueuer.backlog_size().await {
        Ok(size) => Ok((StatusCode::OK, Json(json!({ "queueSize": size }))).into_response()),
        Err(_) => Err(queue_unavailable_503()),
    }
}

async fn monitor_pending_count(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let _ = state.authorize_json_request(&headers, peer, &body)?;
    Ok((StatusCode::OK, Json(json!({ "count": 0 }))).into_response())
}

async fn monitor_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    scheduling_work_authenticated(
        &state,
        &headers,
        peer,
        &body,
        ProbeSchedulingLane::MonitorList,
        "RetryWhenBusy",
        json!([]),
    )
    .await
}

async fn monitor_test_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    scheduling_work_authenticated(
        &state,
        &headers,
        peer,
        &body,
        ProbeSchedulingLane::MonitorTest,
        "RetryWhenBusy",
        json!([]),
    )
    .await
}

async fn network_device_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    scheduling_work_authenticated(
        &state,
        &headers,
        peer,
        &body,
        ProbeSchedulingLane::Work,
        "RetryWhenBusy",
        json!([]),
    )
    .await
}

async fn network_device_ingest(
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
        "probe-network-device-poll",
        "payload",
    )
    .await
}

async fn network_device_ingest_batch(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body)?;
    let items = data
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
    Ok(enqueue_or_503(
        &state,
        "probe-network-device-poll-batch",
        json!({ "probeId": probe.id, "responses": items }),
    )
    .await)
}

async fn network_device_diagnostic_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    scheduling_work_authenticated(
        &state,
        &headers,
        peer,
        &body,
        ProbeSchedulingLane::Work,
        "RetryAllWorkWhenBusy",
        json!([]),
    )
    .await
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
    scheduling_work_authenticated(
        &state,
        &headers,
        peer,
        &body,
        ProbeSchedulingLane::Work,
        "RetryAllWorkWhenBusy",
        json!([]),
    )
    .await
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
    enqueue_authenticated_probe(
        &state,
        &headers,
        peer,
        &body,
        "probe-packet-capture-capability",
        "payload",
    )
    .await
}

async fn packet_capture_list(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    scheduling_work_authenticated(
        &state,
        &headers,
        peer,
        &body,
        ProbeSchedulingLane::Work,
        "RetryAllWorkWhenBusy",
        json!([]),
    )
    .await
}

async fn packet_capture_ingest(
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
        "probe-packet-capture",
        "payload",
    )
    .await
}

async fn snmp_trap_receiver(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, _) = state.authorize_json_request(&headers, peer, &body)?;
    Ok((
        StatusCode::OK,
        Json(json!({ "probeId": probe.id, "receivers": [] })),
    )
        .into_response())
}

async fn probe_network_flow(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body)?;
    let Some(records) = data.get("flowRecords").and_then(Value::as_array) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "flowRecords is missing or empty.",
        ));
    };
    if records.is_empty() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "flowRecords is missing or empty.",
        ));
    }
    if records.len() > MAX_NETWORK_FLOW_RECORDS {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            format!("more than {MAX_NETWORK_FLOW_RECORDS} flow records in one request."),
        ));
    }

    let now_iso = Utc::now().to_rfc3339();
    let project_id = probe.project_id.clone().unwrap_or_default();
    let rows: Vec<Value> = records
        .iter()
        .map(|rec| {
            json!({
                "projectId": project_id,
                "probeId": probe.id,
                "time": now_iso,
                "flow": rec,
            })
        })
        .collect();

    if write_ch_rows(state.ingest_buffer.as_ref(), "NetworkFlowV1", &rows)
        .await
        .is_err()
    {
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

/// Writes a probe's syslog batch as log rows. Node's probe sends each
/// message already read (ProbeSyslogIngestService's SyslogMessage:
/// sourceIpAddress, facility, severity, message) and matches it to a
/// network device; that is not ported. This reads each item as a raw
/// syslog line (the item itself, or its `raw` or `message` text) and skips
/// one that holds none, as Node skips a malformed message.
async fn probe_syslog(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body)?;
    let messages = data.get("syslogMessages").and_then(Value::as_array);
    let Some(messages) = messages.filter(|m| !m.is_empty()) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            UNREADABLE_SYSLOG_BATCH_MESSAGE,
        ));
    };
    let project_id = probe.project_id.clone().unwrap_or_default();
    let mut rows = Vec::new();
    for item in messages {
        let raw = item
            .as_str()
            .or_else(|| item.get("raw").and_then(Value::as_str))
            .or_else(|| item.get("message").and_then(Value::as_str))
            .unwrap_or("");
        if let Some(parsed) = parse_syslog_message(raw) {
            rows.push(syslog_to_log_row(&project_id, &parsed));
        }
    }
    if write_ch_rows(state.ingest_buffer.as_ref(), "LogItemV3", &rows)
        .await
        .is_err()
    {
        return Err(json_error_with_retry_after(
            StatusCode::SERVICE_UNAVAILABLE,
            PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE,
            PROBE_QUEUE_RETRY_AFTER_SECS,
        ));
    }
    Ok((StatusCode::OK, Json(json!({ "result": "processing" }))).into_response())
}

async fn collection_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    scheduling_work_authenticated(
        &state,
        &headers,
        peer,
        &body,
        ProbeSchedulingLane::Work,
        "RetryAllWorkWhenBusy",
        json!({ "work": [] }),
    )
    .await
}

async fn collection_ingest_for(
    state: ProbeIngestState,
    kind: &str,
    headers: HeaderMap,
    peer: Option<IpAddr>,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_collection_request(&headers, peer, &body)?;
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
    let (probe, data) = state.authorize_json_request(&headers, peer, &body)?;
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
    b: Bytes,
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
    b: Bytes,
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
    b: Bytes,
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
    b: Bytes,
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
    b: Bytes,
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
    collection_work(State(state), ClientPeer(peer), headers, body).await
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
    collection_work(State(state), ClientPeer(peer), headers, body).await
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
    collection_work(State(state), ClientPeer(peer), headers, body).await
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
    let (from, to, subject, text_body) = if ct.to_ascii_lowercase().contains("multipart/form-data")
    {
        match parse_multipart_form(ct, &body, 20) {
            Ok(mp) => (
                mp.field("from").unwrap_or("").to_string(),
                mp.field("to").unwrap_or("").to_string(),
                mp.field("subject").unwrap_or("").to_string(),
                mp.field("text").unwrap_or("").to_string(),
            ),
            Err(err) => return json_error(StatusCode::BAD_REQUEST, err.to_string()),
        }
    } else if let Ok(v) = serde_json::from_slice::<Value>(&body) {
        (
            v.get("from")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            v.get("to")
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
        )
    } else {
        return json_error(StatusCode::BAD_REQUEST, "Malformed inbound email payload.");
    };

    let inbound_domain = domain.trim().to_lowercase();
    let mut matched_recipients: Vec<(String, String)> = Vec::new();
    for addr in to.split(',') {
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

    for (recipient, local) in matched_recipients {
        let job = EnqueueJob::new(
            "incoming-email",
            json!({
                "recipient": recipient,
                "localPart": local,
                "emailFrom": from,
                "emailTo": to,
                "emailSubject": subject,
                "emailBody": text_body,
                "receivedAt": Utc::now().to_rfc3339(),
            }),
        );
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
