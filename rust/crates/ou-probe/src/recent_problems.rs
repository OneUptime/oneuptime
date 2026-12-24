//! In-memory recent probe problems tracker sent on `POST /alive` check-ins
//! matching `packages/Probe/Utils/ProbeRecentProblems.ts` (`#12964`, `#14223`).
//!
//! Tracks:
//! - Recent `WARN` / `ERROR` log lines (bounded ring buffer, redacted, max 50 lines)
//! - Control-plane disconnection windows (recorded once `>= 3` consecutive requests fail)
//! - Redacted startup settings block (sent initially and re-sent every 30 minutes)
//!
//! Nothing advances until `mark_check_in_answered()` confirms a `2xx` `/alive` answer.

use crate::outbound_proxy::{FirstHop, ProbeProxy};
use crate::trusted_ca::TrustedCas;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use ou_http_kit::connect_to_one_of;
use ou_log_redaction::redact_log_string;
use ou_runtime::hidden_values::without_values_kept_out;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::lookup_host;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Dispatch, Event, Level, Metadata, Subscriber};
use tracing_subscriber::layer::{Context, Layer};
use url::Url;

#[cfg(test)]
#[path = "recent_problems_coverage_tests.rs"]
mod coverage_tests;

/// Field name carried in `POST /alive` check-ins for `ProbeRecentProblems`.
pub const PROBE_RECENT_PROBLEMS_FIELD: &str = "recentProblems";
/// Field name carried in `POST /alive` check-ins on global probes for
/// OneUptime Health > Diagnostic Logs (`CHECK_IN_LOG_LINES_FIELD` in `FleetLog.ts`).
pub const CHECK_IN_LOG_LINES_FIELD: &str = "recentLogLines";
/// Maximum global-probe diagnostic log lines sent per check-in (`CHECK_IN_LOG_LINES_MAX`).
pub const CHECK_IN_LOG_LINES_MAX: usize = 50;
/// Maximum message length for global-probe diagnostic log lines (`FLEET_LOG_MAX_MESSAGE_LENGTH`).
pub const FLEET_LOG_MAX_MESSAGE_LENGTH: usize = 2000;
/// Maximum recent log lines kept and sent per check-in (`MAX_PROBE_RECENT_LOG_LINES`).
pub const MAX_PROBE_RECENT_LOG_LINES: usize = 50;
/// Maximum length of a single log line or disconnection error (`MAX_PROBE_RECENT_LOG_LINE_LENGTH`).
pub const MAX_PROBE_RECENT_LOG_LINE_LENGTH: usize = 1024;
/// Maximum disconnection records kept in memory (`MAX_PROBE_DISCONNECTIONS`).
pub const MAX_PROBE_DISCONNECTIONS: usize = 20;
/// Maximum byte/char length of the startup settings summary (`MAX_PROBE_STARTUP_SETTINGS_LENGTH`).
pub const MAX_PROBE_STARTUP_SETTINGS_LENGTH: usize = 8 * 1024;
/// Minimum consecutive request failures before a disconnection is recorded.
pub const PROBE_DISCONNECTION_MIN_FAILED_REQUESTS: u32 = 3;
/// How long after a connectivity self-test the next one runs while requests keep failing (the docs
/// say so too).
const SELF_TEST_AGAIN_AFTER: TimeDelta = TimeDelta::minutes(5);
/// The log target of what a probe writes about its connection to OneUptime. The probe's page shows
/// that as a disconnection, so its lines leave their room there to other problems.
pub(crate) const CONNECTION_LOG: &str = "ou_probe::connection";
/// Resend interval for startup settings (`PROBE_STARTUP_SETTINGS_RESEND_MS`, 1 hour).
pub const PROBE_STARTUP_SETTINGS_RESEND_MS: i64 = 60 * 60 * 1000;

/// Canonical PascalCase stall phases matching `ProbeStallPhase` (`ProbeRecentProblems.ts`).
pub const STALL_SOCKET_ASSIGNMENT: &str = "SocketAssignment";
/// TCP connection establishment stall phase.
pub const STALL_TCP_CONNECT: &str = "TcpConnect";
/// TLS handshake stall phase.
pub const STALL_TLS_HANDSHAKE: &str = "TlsHandshake";
/// Request write stall phase.
pub const STALL_REQUEST_SEND: &str = "RequestSend";
/// Waiting for server response headers stall phase.
pub const STALL_WAITING_FOR_RESPONSE: &str = "WaitingForServerResponse";
/// Reading response body stall phase.
pub const STALL_RESPONSE_BODY: &str = "ResponseBody";
/// Unclassified stall phase.
pub const STALL_UNKNOWN: &str = "Unknown";

/// What it means that a request stopped at `stalled_at`, for the probe's log.
pub(crate) fn what_it_means(stalled_at: &str) -> &'static str {
    match stalled_at {
        STALL_SOCKET_ASSIGNMENT => {
            "Nothing left this machine: the proxy did not open its tunnel. Look at the proxy first."
        }
        STALL_TCP_CONNECT => {
            "This machine got no connection to that address: a firewall drops its packets, the host cannot be reached, or nothing listens on that port."
        }
        STALL_TLS_HANDSHAKE => {
            "TCP connected, but TLS did not finish: often a device in between that looks into TLS, or a certificate that this probe does not trust."
        }
        STALL_WAITING_FOR_RESPONSE => {
            "The request was delivered and nothing came back. The network of this probe is fine: look at the OneUptime server, its load balancer and its reverse proxy."
        }
        STALL_RESPONSE_BODY => "The server started to answer and stopped part of the way.",
        _ => "The probe could not tell where the request stopped. Read the connection test.",
    }
}

/// Log severity level included in `recentProblems.lines`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProbeRecentLogLevel {
    /// Warning severity (`"WARN"`).
    #[serde(rename = "WARN")]
    Warn,
    /// Error severity (`"ERROR"`).
    #[serde(rename = "ERROR")]
    Error,
}

/// One warning/error log entry carried in `recentProblems.lines`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeRecentLogLine {
    /// ISO-8601 UTC timestamp.
    pub time: String,
    /// Severity level (`"WARN"` or `"ERROR"`).
    pub level: ProbeRecentLogLevel,
    /// Scrubbed, truncated log message.
    pub message: String,
}

/// One stage of a connectivity self-test (`ProbeSelfTestStage` in `ProbeRecentProblems.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSelfTestStage {
    /// Stage name (`"dns"`, `"tcp"`, `"tls"`, `"http"`).
    pub stage: String,
    /// Stage outcome (`"passed"`, `"failed"`, `"skipped"`).
    pub outcome: String,
    /// Elapsed milliseconds, if attempted.
    pub elapsed_in_ms: Option<u64>,
    /// Failure description when `outcome == "failed"`.
    pub error: Option<String>,
}

/// Connectivity self-test snapshot (`ProbeSelfTest` in `ProbeRecentProblems.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSelfTest {
    /// ISO-8601 UTC timestamp when the self-test ran.
    pub tested_at: String,
    /// Whether the probe reaches OneUptime through an outbound proxy.
    pub through_proxy: bool,
    /// Stage results in order (`dns`, `tcp`, `tls`, `http`).
    pub stages: Vec<ProbeSelfTestStage>,
}

/// The stages in one line, for the probe's log: `dns passed after 2 ms, tcp failed after 5001 ms (TCP
/// connect timed out), tls skipped, http skipped`.
impl fmt::Display for ProbeSelfTest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (nth, stage) in self.stages.iter().enumerate() {
            let comma = if nth == 0 { "" } else { ", " };
            write!(f, "{comma}{} {}", stage.stage, stage.outcome)?;
            if let Some(ms) = stage.elapsed_in_ms {
                write!(f, " after {ms} ms")?;
            }
            if let Some(error) = &stage.error {
                write!(f, " ({error})")?;
            }
        }
        if self.through_proxy {
            f.write_str(". It tested the way to the proxy, the only connection this probe makes")?;
        }
        Ok(())
    }
}

/// One global-probe diagnostic log line carried in `recentLogLines.lines` (`CheckInLogLine`
/// in `packages/Common/Types/Fleet/FleetLog.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckInLogLine {
    /// ISO-8601 UTC timestamp.
    pub time: String,
    /// Severity level (`"WARN"` or `"ERROR"`).
    pub level: String,
    /// Optional request error reference.
    pub reference: Option<String>,
    /// Scrubbed log message (capped to `FLEET_LOG_MAX_MESSAGE_LENGTH`).
    pub message: String,
    /// Optional stack trace (null in Rust).
    pub stack: Option<String>,
}

/// Global-probe check-in diagnostic log bundle carried under `recentLogLines`
/// (`CheckInLogLines` in `packages/Common/Types/Fleet/FleetLog.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckInLogLines {
    /// Probe hostname (`pod` / container name).
    pub hostname: String,
    /// Warnings and errors logged since the last answered check-in.
    pub lines: Vec<CheckInLogLine>,
}

/// One control-plane disconnection window carried in `recentProblems.disconnections`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeDisconnection {
    /// ISO-8601 UTC timestamp of first failed request.
    pub from: String,
    /// ISO-8601 UTC timestamp when OneUptime answered again.
    pub to: String,
    /// Total consecutive failed requests in this outage.
    pub failed_request_count: u32,
    /// Most frequent failure phase (`ProbeStallPhase` PascalCase).
    pub stalled_at: String,
    /// Last scrubbed error message, if any.
    pub error: Option<String>,
    /// Optional connectivity self-test snapshot.
    pub self_test: Option<Value>,
}

/// Wire payload carried under `recentProblems` in `POST /alive`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeRecentProblemsReport {
    /// Unique per-process replica identifier.
    pub instance_id: String,
    /// Probe hostname.
    pub hostname: String,
    /// Redacted startup settings summary when due, else `null`.
    pub startup_settings: Option<String>,
    /// Warnings and errors logged since the last answered check-in.
    pub lines: Vec<ProbeRecentLogLine>,
    /// Control-plane disconnections not yet acknowledged by OneUptime.
    pub disconnections: Vec<ProbeDisconnection>,
}

#[derive(Debug)]
struct StoredLogLine {
    seq: u64,
    line: ProbeRecentLogLine,
    fleet_line: CheckInLogLine,
}

#[derive(Debug)]
struct OpenDisconnection {
    from: DateTime<Utc>,
    failed_request_count: u32,
    stall_counts: BTreeMap<String, u32>,
    last_stalled_at: String,
    error: Option<String>,
    self_test: Option<Value>,
    self_tested_at: Option<DateTime<Utc>>,
}

#[derive(Debug)]
struct CheckInContents {
    last_seq: u64,
    sent_disconnection_count: usize,
    has_startup_settings: bool,
    built_at: DateTime<Utc>,
}

#[derive(Debug)]
struct RecentProblemsState {
    enabled: bool,
    next_seq: u64,
    last_sent_seq: u64,
    last_sent_fleet_seq: u64,
    in_flight_fleet_seq: Option<u64>,
    lines: VecDeque<StoredLogLine>,
    open_disconnection: Option<OpenDisconnection>,
    unsent_disconnections: VecDeque<ProbeDisconnection>,
    startup_settings: Option<String>,
    startup_settings_sent_at: Option<DateTime<Utc>>,
    in_flight: Option<CheckInContents>,
    secret_to_scrub: Option<String>,
}

/// Thread-safe tracker for recent probe errors, disconnections, and redacted startup settings.
#[derive(Debug, Clone)]
pub struct ProbeRecentProblemsTracker {
    state: Arc<Mutex<RecentProblemsState>>,
}

impl ProbeRecentProblemsTracker {
    /// Creates a new tracker with `enabled` matching `PROBE_SEND_RECENT_LOGS`.
    pub fn new(enabled: bool, secret_to_scrub: Option<String>) -> Self {
        Self {
            state: Arc::new(Mutex::new(RecentProblemsState {
                enabled,
                next_seq: 0,
                last_sent_seq: 0,
                last_sent_fleet_seq: 0,
                in_flight_fleet_seq: None,
                lines: VecDeque::new(),
                open_disconnection: None,
                unsent_disconnections: VecDeque::new(),
                startup_settings: None,
                startup_settings_sent_at: None,
                in_flight: None,
                secret_to_scrub,
            })),
        }
    }

    /// Returns whether sending recent problems on check-ins is enabled.
    pub fn is_enabled(&self) -> bool {
        self.state.lock().enabled
    }

    /// Current monotonic log sequence number (used to avoid double-recording when both
    /// tracing capture and explicit fallback paths execute).
    pub fn next_seq(&self) -> u64 {
        self.state.lock().next_seq
    }

    /// Returns a composable `tracing_subscriber::Layer` that feeds every `WARN` and `ERROR`
    /// tracing event into this tracker.
    pub fn tracing_layer(&self) -> ProbeLogCaptureLayer {
        ProbeLogCaptureLayer {
            tracker: self.clone(),
        }
    }

    /// Returns a `tracing::Subscriber` that forwards every event/span to the currently
    /// active global/thread dispatcher while simultaneously capturing `WARN`/`ERROR`
    /// events into this tracker.
    pub fn tee_current_subscriber(&self) -> TeeLogSubscriber {
        let inner = tracing::dispatcher::get_default(Dispatch::clone);
        TeeLogSubscriber {
            inner,
            tracker: self.clone(),
        }
    }

    /// Records the redacted startup environment settings block.
    pub fn record_startup_settings(&self, settings: &Value) {
        let mut guard = self.state.lock();
        let redacted = redact_value(settings, guard.secret_to_scrub.as_deref());
        if let Ok(pretty) = serde_json::to_string_pretty(&redacted) {
            guard.startup_settings = Some(cut_text(&pretty, MAX_PROBE_STARTUP_SETTINGS_LENGTH));
            guard.startup_settings_sent_at = None;
        }
    }

    /// Appends a `WARN` or `ERROR` log line to the bounded in-memory buffer (feeding both
    /// `recentProblems.lines` and global-probe `recentLogLines.lines`).
    pub fn record_log(
        &self,
        level: ProbeRecentLogLevel,
        message: impl AsRef<str>,
        at: DateTime<Utc>,
    ) {
        let mut guard = self.state.lock();
        guard.next_seq = guard.next_seq.saturating_add(1);
        let seq = guard.next_seq;
        let scrubbed = scrub_text(message.as_ref(), guard.secret_to_scrub.as_deref());
        let time = at.to_rfc3339_opts(SecondsFormat::Millis, true);
        let level_str = match level {
            ProbeRecentLogLevel::Warn => "WARN",
            ProbeRecentLogLevel::Error => "ERROR",
        };
        let line = ProbeRecentLogLine {
            time: time.clone(),
            level,
            message: cut_text(&scrubbed, MAX_PROBE_RECENT_LOG_LINE_LENGTH),
        };
        let fleet_line = CheckInLogLine {
            time,
            level: level_str.to_string(),
            reference: None,
            message: truncate_fleet_text(&scrubbed, FLEET_LOG_MAX_MESSAGE_LENGTH),
            stack: None,
        };
        guard.lines.push_back(StoredLogLine {
            seq,
            line,
            fleet_line,
        });
        while guard.lines.len() > MAX_PROBE_RECENT_LOG_LINES * 4 {
            guard.lines.pop_front();
        }
    }

    /// Records a control-plane request transport failure. Returns `true` when a connectivity
    /// self-test is due: from the third failure in a row on, at most every five minutes.
    pub fn record_request_failure(
        &self,
        started_at: DateTime<Utc>,
        stalled_at: &str,
        error: Option<&str>,
    ) -> bool {
        let mut guard = self.state.lock();
        let phase = normalize_stall_phase(stalled_at).to_string();
        let scrubbed_err = error.map(|msg| {
            cut_text(
                &scrub_text(msg, guard.secret_to_scrub.as_deref()),
                MAX_PROBE_RECENT_LOG_LINE_LENGTH,
            )
        });
        let open = guard
            .open_disconnection
            .get_or_insert_with(|| OpenDisconnection {
                from: started_at,
                failed_request_count: 0,
                stall_counts: BTreeMap::new(),
                last_stalled_at: phase.clone(),
                error: None,
                self_test: None,
                self_tested_at: None,
            });
        open.failed_request_count = open.failed_request_count.saturating_add(1);
        if started_at < open.from {
            open.from = started_at;
        }
        *open.stall_counts.entry(phase.clone()).or_insert(0) += 1;
        open.last_stalled_at = phase;
        if let Some(err) = scrubbed_err {
            open.error = Some(err);
        }
        let is_tested = open
            .self_tested_at
            .is_some_and(|at| started_at.signed_duration_since(at) < SELF_TEST_AGAIN_AFTER);
        if is_tested || open.failed_request_count < PROBE_DISCONNECTION_MIN_FAILED_REQUESTS {
            return false;
        }
        open.self_tested_at = Some(started_at);
        true
    }

    /// Attaches a connectivity self-test snapshot to the currently open disconnection.
    pub fn record_self_test(&self, self_test: &ProbeSelfTest) {
        let mut guard = self.state.lock();
        let secret = guard.secret_to_scrub.clone();
        if let Some(ref mut open) = guard.open_disconnection {
            if let Ok(val) = serde_json::to_value(self_test) {
                open.self_test = Some(redact_value(&val, secret.as_deref()));
            }
        }
    }

    /// Records successful control-plane contact, closing any open disconnection.
    pub fn record_server_contact(&self, at: DateTime<Utc>) {
        let mut guard = self.state.lock();
        let Some(open) = guard.open_disconnection.take() else {
            return;
        };
        if open.failed_request_count < PROBE_DISCONNECTION_MIN_FAILED_REQUESTS {
            return;
        }
        let end = at.max(open.from);
        let stalled_at = most_common_stall(&open);
        guard.unsent_disconnections.push_back(ProbeDisconnection {
            from: open.from.to_rfc3339_opts(SecondsFormat::Millis, true),
            to: end.to_rfc3339_opts(SecondsFormat::Millis, true),
            failed_request_count: open.failed_request_count,
            stalled_at,
            error: open.error,
            self_test: open.self_test,
        });
        while guard.unsent_disconnections.len() > MAX_PROBE_DISCONNECTIONS {
            guard.unsent_disconnections.pop_front();
        }
    }

    /// Builds the `recentLogLines` payload for a global probe's `/alive` check-in
    /// (`CheckInLogLineSender`, `#12827`). Returns `None` when there are no new lines.
    pub fn read_fleet_log_lines_for_check_in(&self, hostname: &str) -> Option<CheckInLogLines> {
        let mut guard = self.state.lock();
        guard.in_flight_fleet_seq = None;

        let new_entries: Vec<&StoredLogLine> = guard
            .lines
            .iter()
            .filter(|entry| entry.seq > guard.last_sent_fleet_seq)
            .collect();
        if new_entries.is_empty() {
            return None;
        }
        let last_seq = new_entries
            .last()
            .map_or(guard.last_sent_fleet_seq, |entry| entry.seq);
        let tail_start = new_entries.len().saturating_sub(CHECK_IN_LOG_LINES_MAX);
        let lines: Vec<CheckInLogLine> = new_entries[tail_start..]
            .iter()
            .map(|entry| entry.fleet_line.clone())
            .collect();
        guard.in_flight_fleet_seq = Some(last_seq);
        Some(CheckInLogLines {
            hostname: hostname.to_string(),
            lines,
        })
    }

    /// Builds the `recentProblems` report for the next `/alive` check-in.
    /// Returns `None` when disabled or when there is nothing new to report.
    pub fn read_for_check_in(
        &self,
        instance_id: &str,
        hostname: &str,
        now: DateTime<Utc>,
    ) -> Option<ProbeRecentProblemsReport> {
        let mut guard = self.state.lock();
        guard.in_flight = None;

        if !guard.enabled {
            return None;
        }

        let new_entries: Vec<&StoredLogLine> = guard
            .lines
            .iter()
            .filter(|entry| entry.seq > guard.last_sent_seq)
            .collect();
        let last_seq = new_entries
            .last()
            .map_or(guard.last_sent_seq, |entry| entry.seq);
        let tail_start = new_entries.len().saturating_sub(MAX_PROBE_RECENT_LOG_LINES);
        let lines: Vec<ProbeRecentLogLine> = new_entries[tail_start..]
            .iter()
            .map(|entry| entry.line.clone())
            .collect();

        let has_startup_settings = guard.startup_settings.is_some()
            && guard.startup_settings_sent_at.is_none_or(|sent_at| {
                now.signed_duration_since(sent_at).num_milliseconds()
                    >= PROBE_STARTUP_SETTINGS_RESEND_MS
            });

        let disconnections: Vec<ProbeDisconnection> =
            guard.unsent_disconnections.iter().cloned().collect();

        if lines.is_empty() && disconnections.is_empty() && !has_startup_settings {
            return None;
        }

        let startup_settings = has_startup_settings
            .then(|| guard.startup_settings.clone())
            .flatten();

        guard.in_flight = Some(CheckInContents {
            last_seq,
            sent_disconnection_count: disconnections.len(),
            has_startup_settings,
            built_at: now,
        });

        Some(ProbeRecentProblemsReport {
            instance_id: instance_id.to_string(),
            hostname: hostname.to_string(),
            startup_settings,
            lines,
            disconnections,
        })
    }

    /// Confirms that OneUptime accepted the in-flight `/alive` check-in.
    pub fn mark_check_in_answered(&self) {
        let mut guard = self.state.lock();
        if let Some(sent) = guard.in_flight.take() {
            guard.last_sent_seq = guard.last_sent_seq.max(sent.last_seq);
            for _ in 0..sent
                .sent_disconnection_count
                .min(guard.unsent_disconnections.len())
            {
                guard.unsent_disconnections.pop_front();
            }
            if sent.has_startup_settings {
                guard.startup_settings_sent_at = Some(sent.built_at);
            }
        }
        if let Some(fleet_seq) = guard.in_flight_fleet_seq.take() {
            guard.last_sent_fleet_seq = guard.last_sent_fleet_seq.max(fleet_seq);
        }
    }
}

/// Composable `tracing_subscriber::Layer` capturing `WARN` and `ERROR` events into a
/// [`ProbeRecentProblemsTracker`].
#[derive(Debug, Clone)]
pub struct ProbeLogCaptureLayer {
    tracker: ProbeRecentProblemsTracker,
}

impl<S: Subscriber> Layer<S> for ProbeLogCaptureLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        capture_tracing_event(&self.tracker, event);
    }
}

/// `tracing::Subscriber` that tees all events and spans to `inner` while recording every
/// `WARN` and `ERROR` event into `tracker`.
#[derive(Debug, Clone)]
pub struct TeeLogSubscriber {
    inner: Dispatch,
    tracker: ProbeRecentProblemsTracker,
}

impl Subscriber for TeeLogSubscriber {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        *metadata.level() <= Level::WARN || self.inner.enabled(metadata)
    }

    fn new_span(&self, span: &Attributes<'_>) -> Id {
        self.inner.new_span(span)
    }

    fn record(&self, span: &Id, values: &Record<'_>) {
        self.inner.record(span, values);
    }

    fn record_follows_from(&self, span: &Id, follows: &Id) {
        self.inner.record_follows_from(span, follows);
    }

    fn event(&self, event: &Event<'_>) {
        capture_tracing_event(&self.tracker, event);
        self.inner.event(event);
    }

    fn enter(&self, span: &Id) {
        self.inner.enter(span);
    }

    fn exit(&self, span: &Id) {
        self.inner.exit(span);
    }

    fn clone_span(&self, id: &Id) -> Id {
        self.inner.clone_span(id)
    }

    fn try_close(&self, id: Id) -> bool {
        self.inner.try_close(id)
    }
}

fn capture_tracing_event(tracker: &ProbeRecentProblemsTracker, event: &Event<'_>) {
    if event.metadata().target() == CONNECTION_LOG {
        return;
    }
    let level = match *event.metadata().level() {
        Level::ERROR => ProbeRecentLogLevel::Error,
        Level::WARN => ProbeRecentLogLevel::Warn,
        _ => return,
    };
    let mut visitor = EventMessageVisitor::default();
    event.record(&mut visitor);
    let rendered = visitor.into_message(event.metadata().target());
    if !rendered.is_empty() {
        tracker.record_log(level, rendered, Utc::now());
    }
}

#[derive(Default)]
struct EventMessageVisitor {
    message: Option<String>,
    fields: Vec<String>,
}

impl EventMessageVisitor {
    fn into_message(self, target: &str) -> String {
        let mut parts = Vec::new();
        if let Some(msg) = self.message.filter(|m| !m.trim().is_empty()) {
            parts.push(msg);
        }
        if !self.fields.is_empty() {
            parts.push(self.fields.join(" "));
        }
        if parts.is_empty() {
            target.to_string()
        } else {
            parts.join(" ")
        }
    }
}

impl Visit for EventMessageVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.fields.push(format!("{}={value}", field.name()));
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = Some(format!("{value:?}"));
        } else {
            self.fields.push(format!("{}={value:?}", field.name()));
        }
    }
}

/// Runs a layer-by-layer connectivity self-test (`dns`, `tcp`, `tls`, `http`) against
/// `ingest_url`, matching `ProbeApiDiagnostics.runConnectivitySelfTest`. Its request names
/// itself as the probe's others do (`user_agent`), so that a firewall treats it as them.
pub async fn run_connectivity_self_test(
    ingest_url: &str,
    trusted_cas: &TrustedCas,
    proxy: &ProbeProxy,
    user_agent: &str,
) -> ProbeSelfTest {
    let tested_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let Ok(parsed) = Url::parse(ingest_url) else {
        return ProbeSelfTest {
            tested_at,
            through_proxy: false,
            stages: vec![ProbeSelfTestStage {
                stage: "dns".to_string(),
                outcome: "failed".to_string(),
                elapsed_in_ms: Some(0),
                error: Some("invalid ingest URL".to_string()),
            }],
        };
    };

    let FirstHop {
        host,
        port,
        is_proxy: through_proxy,
    } = proxy.first_hop(&parsed);
    let is_https = parsed.scheme().eq_ignore_ascii_case("https");
    let stage_timeout = Duration::from_secs(5);

    let mut stages = Vec::with_capacity(4);

    // Stage 1: DNS
    let addresses: Vec<SocketAddr> = if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        stages.push(ProbeSelfTestStage {
            stage: "dns".to_string(),
            outcome: "skipped".to_string(),
            elapsed_in_ms: None,
            error: None,
        });
        vec![SocketAddr::new(ip, port)]
    } else {
        let t0 = Instant::now();
        match tokio::time::timeout(stage_timeout, lookup_host((host, port))).await {
            Ok(Ok(found)) => {
                let ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(0);
                let addresses: Vec<SocketAddr> = found.collect();
                if addresses.is_empty() {
                    stages.push(ProbeSelfTestStage {
                        stage: "dns".to_string(),
                        outcome: "failed".to_string(),
                        elapsed_in_ms: Some(ms),
                        error: Some(format!("DNS returned no addresses for {host}")),
                    });
                } else {
                    stages.push(ProbeSelfTestStage {
                        stage: "dns".to_string(),
                        outcome: "passed".to_string(),
                        elapsed_in_ms: Some(ms),
                        error: None,
                    });
                }
                addresses
            }
            Ok(Err(e)) => {
                stages.push(ProbeSelfTestStage {
                    stage: "dns".to_string(),
                    outcome: "failed".to_string(),
                    elapsed_in_ms: Some(u64::try_from(t0.elapsed().as_millis()).unwrap_or(0)),
                    error: Some(cut_text(&e.to_string(), 300)),
                });
                Vec::new()
            }
            Err(_) => {
                stages.push(ProbeSelfTestStage {
                    stage: "dns".to_string(),
                    outcome: "failed".to_string(),
                    elapsed_in_ms: Some(u64::try_from(t0.elapsed().as_millis()).unwrap_or(0)),
                    error: Some("DNS lookup timed out".to_string()),
                });
                Vec::new()
            }
        }
    };

    // Stage 2: TCP
    let tcp_ok = if !addresses.is_empty() {
        let t0 = Instant::now();
        match tokio::time::timeout(stage_timeout, connect_to_one_of(&addresses)).await {
            Ok(Ok(_stream)) => {
                stages.push(ProbeSelfTestStage {
                    stage: "tcp".to_string(),
                    outcome: "passed".to_string(),
                    elapsed_in_ms: Some(u64::try_from(t0.elapsed().as_millis()).unwrap_or(0)),
                    error: None,
                });
                true
            }
            Ok(Err(e)) => {
                stages.push(ProbeSelfTestStage {
                    stage: "tcp".to_string(),
                    outcome: "failed".to_string(),
                    elapsed_in_ms: Some(u64::try_from(t0.elapsed().as_millis()).unwrap_or(0)),
                    error: Some(cut_text(&e.to_string(), 300)),
                });
                false
            }
            Err(_) => {
                stages.push(ProbeSelfTestStage {
                    stage: "tcp".to_string(),
                    outcome: "failed".to_string(),
                    elapsed_in_ms: Some(u64::try_from(t0.elapsed().as_millis()).unwrap_or(0)),
                    error: Some("TCP connect timed out".to_string()),
                });
                false
            }
        }
    } else {
        stages.push(ProbeSelfTestStage {
            stage: "tcp".to_string(),
            outcome: "skipped".to_string(),
            elapsed_in_ms: None,
            error: None,
        });
        false
    };

    // Stage 3: TLS
    if !is_https || !tcp_ok || through_proxy {
        stages.push(ProbeSelfTestStage {
            stage: "tls".to_string(),
            outcome: "skipped".to_string(),
            elapsed_in_ms: None,
            error: None,
        });
    } else {
        let t0 = Instant::now();
        let target_host = parsed
            .host_str()
            .unwrap_or_default()
            .trim_start_matches('[')
            .trim_end_matches(']');
        let target_port = parsed.port_or_known_default().unwrap_or(443);
        let tls_res = crate::monitors::ssl::check_ssl(
            target_host,
            target_port,
            stage_timeout,
            trusted_cas.certificates(),
        )
        .await;
        let ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(0);
        match tls_res {
            Ok(info) if info.is_valid_certificate == Some(true) => {
                stages.push(ProbeSelfTestStage {
                    stage: "tls".to_string(),
                    outcome: "passed".to_string(),
                    elapsed_in_ms: Some(ms),
                    error: None,
                });
            }
            Ok(info) => {
                stages.push(ProbeSelfTestStage {
                    stage: "tls".to_string(),
                    outcome: "failed".to_string(),
                    elapsed_in_ms: Some(ms),
                    error: Some(cut_text(
                        info.certificate_validation_error
                            .as_deref()
                            .unwrap_or("TLS certificate verification failed"),
                        300,
                    )),
                });
            }
            Err(e) => {
                stages.push(ProbeSelfTestStage {
                    stage: "tls".to_string(),
                    outcome: "failed".to_string(),
                    elapsed_in_ms: Some(ms),
                    error: Some(cut_text(&e.to_string(), 300)),
                });
            }
        }
    }

    // Stage 4: HTTP
    if !tcp_ok {
        stages.push(ProbeSelfTestStage {
            stage: "http".to_string(),
            outcome: "skipped".to_string(),
            elapsed_in_ms: None,
            error: None,
        });
    } else {
        let t0 = Instant::now();
        let mut builder = trusted_cas
            .trusted_by(reqwest::Client::builder())
            .user_agent(user_agent)
            .timeout(stage_timeout)
            .no_proxy();
        if let Some(p) = proxy.oneuptime_proxy_for(&parsed) {
            if let Ok(rp) = reqwest::Proxy::all(p.as_str()) {
                builder = builder.proxy(rp);
            }
        }
        match builder.build() {
            Ok(client) => match client.get(ingest_url).send().await {
                Ok(_) => {
                    stages.push(ProbeSelfTestStage {
                        stage: "http".to_string(),
                        outcome: "passed".to_string(),
                        elapsed_in_ms: Some(u64::try_from(t0.elapsed().as_millis()).unwrap_or(0)),
                        error: None,
                    });
                }
                Err(e) => {
                    stages.push(ProbeSelfTestStage {
                        stage: "http".to_string(),
                        outcome: "failed".to_string(),
                        elapsed_in_ms: Some(u64::try_from(t0.elapsed().as_millis()).unwrap_or(0)),
                        error: Some(cut_text(&e.to_string(), 300)),
                    });
                }
            },
            Err(e) => {
                stages.push(ProbeSelfTestStage {
                    stage: "http".to_string(),
                    outcome: "failed".to_string(),
                    elapsed_in_ms: Some(0),
                    error: Some(cut_text(&e.to_string(), 300)),
                });
            }
        }
    }

    ProbeSelfTest {
        tested_at,
        through_proxy,
        stages,
    }
}

fn normalize_stall_phase(phase: &str) -> &'static str {
    match phase.trim().to_ascii_lowercase().as_str() {
        "socketassignment" | "socket" | "dns" => STALL_SOCKET_ASSIGNMENT,
        "tcpconnect" | "connect" => STALL_TCP_CONNECT,
        "tlshandshake" | "tls" => STALL_TLS_HANDSHAKE,
        "requestsend" | "request" => STALL_REQUEST_SEND,
        "waitingforserverresponse" | "response" => STALL_WAITING_FOR_RESPONSE,
        "responsebody" | "body" => STALL_RESPONSE_BODY,
        _ => STALL_UNKNOWN,
    }
}

fn most_common_stall(open: &OpenDisconnection) -> String {
    let mut best_phase = STALL_UNKNOWN;
    let mut best_count = 0u32;
    for (phase, &count) in &open.stall_counts {
        if phase == STALL_UNKNOWN {
            continue;
        }
        if count > best_count || (count == best_count && phase == &open.last_stalled_at) {
            best_phase = phase.as_str();
            best_count = count;
        }
    }
    best_phase.to_string()
}

fn truncate_fleet_text(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let prefix: String = text.chars().take(max_chars).collect();
    format!("{prefix}… (truncated)")
}

fn cut_text(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    text.chars().take(max_chars).collect()
}

/// `text` without the values of the secrets the probe runs its checks with, without its own
/// `secret`, and without credentials, as its log prints it.
fn scrub_text(text: &str, secret: Option<&str>) -> String {
    let mut text = without_values_kept_out(text).unwrap_or_else(|| text.to_string());
    if let Some(secret) = secret.filter(|secret| !secret.is_empty()) {
        text = text.replace(secret, "[REDACTED]");
    }
    redact_log_string(&text)
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("secret")
        || lower.contains("password")
        || lower.contains("token")
        || lower.contains("key")
        || lower.contains("auth")
}

fn redact_value(value: &Value, secret: Option<&str>) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if is_sensitive_key(k) {
                    out.insert(k.clone(), Value::String("[REDACTED]".to_string()));
                } else {
                    out.insert(k.clone(), redact_value(v, secret));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_value(item, secret))
                .collect(),
        ),
        Value::String(s) => Value::String(scrub_text(s, secret)),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tracing_subscriber::layer::SubscriberExt;

    #[test]
    fn tracks_logs_disconnections_and_startup_settings_until_acknowledged(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        let tracker = ProbeRecentProblemsTracker::new(true, Some("super-secret-probe-key".into()));
        tracker.record_startup_settings(&json!({
            "probeKey": "super-secret-probe-key",
            "monitoringWorkers": 10,
            "url": "https://oneuptime.example.com"
        }));
        tracker.record_log(
            ProbeRecentLogLevel::Warn,
            "failed using super-secret-probe-key",
            now,
        );

        // Two failures is a blip, not a disconnection.
        tracker.record_request_failure(now, "connect", Some("refused"));
        tracker.record_request_failure(now, "connect", Some("refused"));
        tracker.record_server_contact(now + ChronoDuration::seconds(2));

        // Three failures becomes a disconnection.
        for i in 0..3 {
            tracker.record_request_failure(
                now + ChronoDuration::seconds(10 + i),
                "tls",
                Some("handshake with super-secret-probe-key failed"),
            );
        }
        tracker.record_server_contact(now + ChronoDuration::seconds(20));

        let report = tracker
            .read_for_check_in("inst-1", "probe-host", now)
            .ok_or("expected non-empty recent problems report")?;
        assert_eq!(report.instance_id, "inst-1");
        assert_eq!(report.hostname, "probe-host");
        assert_eq!(report.lines.len(), 1);
        assert!(!report.lines[0].message.contains("super-secret-probe-key"));
        assert!(report.lines[0].message.contains("[REDACTED]"));
        assert_eq!(report.disconnections.len(), 1);
        assert_eq!(report.disconnections[0].stalled_at, STALL_TLS_HANDSHAKE);
        assert_eq!(report.disconnections[0].failed_request_count, 3);
        let settings = report.startup_settings.as_deref().unwrap_or_default();
        assert!(!settings.contains("super-secret-probe-key"));
        assert!(settings.contains("[REDACTED]"));

        // If check-in is NOT answered, the next read carries the same data again.
        assert!(tracker
            .read_for_check_in("inst-1", "probe-host", now + ChronoDuration::seconds(5))
            .is_some());

        // Once answered, nothing new to report until new logs or resend window passes.
        tracker.mark_check_in_answered();
        assert!(tracker
            .read_for_check_in("inst-1", "probe-host", now + ChronoDuration::seconds(60))
            .is_none());

        // After 60 minutes, startup settings are due again.
        let resend =
            tracker.read_for_check_in("inst-1", "probe-host", now + ChronoDuration::minutes(61));
        assert!(resend.and_then(|r| r.startup_settings).is_some());
        Ok(())
    }

    #[test]
    fn tracing_layer_captures_warn_and_error_for_both_recent_problems_and_fleet_logs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let tracker = ProbeRecentProblemsTracker::new(true, Some("secret-token-xyz".into()));
        let sub = tracing_subscriber::registry().with(tracker.tracing_layer());
        tracing::subscriber::with_default(sub, || {
            tracing::info!("ignored info line");
            tracing::warn!(
                target_host = "example.com",
                "probe warning with secret-token-xyz at https://probe:hunter2@example.com"
            );
            tracing::error!("probe error line");
            // The page shows these as a disconnection.
            tracing::error!(target: CONNECTION_LOG, "A request to OneUptime failed");
        });

        let report = tracker
            .read_for_check_in("inst-2", "probe-global-1", Utc::now())
            .ok_or("expected recentProblems")?;
        assert_eq!(report.lines.len(), 2);
        assert_eq!(report.lines[0].level, ProbeRecentLogLevel::Warn);
        assert!(report.lines[0].message.contains("[REDACTED]"));
        assert!(!report.lines[0].message.contains("secret-token-xyz"));
        assert!(!report.lines[0].message.contains("hunter2"));
        assert_eq!(report.lines[1].level, ProbeRecentLogLevel::Error);

        let fleet = tracker
            .read_fleet_log_lines_for_check_in("probe-global-1")
            .ok_or("expected recentLogLines")?;
        assert_eq!(fleet.hostname, "probe-global-1");
        assert_eq!(fleet.lines.len(), 2);
        assert_eq!(fleet.lines[0].level, "WARN");
        assert_eq!(fleet.lines[1].level, "ERROR");

        // Unanswered check-in keeps fleet log lines; answered drains both cursors.
        assert!(tracker
            .read_fleet_log_lines_for_check_in("probe-global-1")
            .is_some());
        tracker.mark_check_in_answered();
        assert!(tracker
            .read_fleet_log_lines_for_check_in("probe-global-1")
            .is_none());
        Ok(())
    }

    #[test]
    fn sends_nothing_when_disabled_but_still_tracks_global_fleet_logs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        let tracker = ProbeRecentProblemsTracker::new(false, None);
        tracker.record_log(ProbeRecentLogLevel::Error, "boom", now);
        assert!(tracker.read_for_check_in("inst-1", "host", now).is_none());
        let fleet = tracker
            .read_fleet_log_lines_for_check_in("global-host")
            .ok_or("global fleet logs should still be available when recentProblems is disabled")?;
        assert_eq!(fleet.hostname, "global-host");
        assert_eq!(fleet.lines.len(), 1);
        assert_eq!(fleet.lines[0].level, "ERROR");
        assert_eq!(fleet.lines[0].message, "boom");
        Ok(())
    }

    #[tokio::test]
    async fn connectivity_self_test_populates_disconnection_after_three_failures(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            // Accept two connections: stage 2 TCP connect + stage 4 HTTP GET.
            for _ in 0..2 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 512];
                    let _ =
                        tokio::time::timeout(Duration::from_millis(200), sock.read(&mut buf)).await;
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                        .await;
                });
            }
        });

        let now = Utc::now();
        let tracker = ProbeRecentProblemsTracker::new(true, None);
        assert!(!tracker.record_request_failure(now, "connect", Some("err1")));
        assert!(!tracker.record_request_failure(now, "connect", Some("err2")));
        assert!(
            tracker.record_request_failure(now, "connect", Some("err3")),
            "3rd consecutive failure should trigger self-test once"
        );
        assert!(
            !tracker.record_request_failure(now, "connect", Some("err4")),
            "4th failure in same outage must not re-trigger self-test"
        );

        let url = format!("http://{addr}/probe-ingest");
        let self_test =
            run_connectivity_self_test(&url, &TrustedCas::default(), &ProbeProxy::default(), "")
                .await;
        let told = self_test.to_string();
        assert!(told.starts_with("dns skipped, tcp passed after "), "{told}");
        assert!(
            told.contains(" ms, tls skipped, http passed after "),
            "{told}"
        );
        tracker.record_self_test(&self_test);
        assert!(
            !tracker.record_request_failure(now + ChronoDuration::seconds(299), "connect", None),
            "at most every five minutes"
        );
        assert!(
            tracker.record_request_failure(now + ChronoDuration::seconds(300), "connect", None),
            "while the outage lasts, the test runs again"
        );
        let end = now + ChronoDuration::seconds(305);
        tracker.record_server_contact(end);

        let report = tracker
            .read_for_check_in("inst-st", "host-st", end)
            .ok_or("expected recentProblems with disconnection")?;
        assert_eq!(report.disconnections.len(), 1);
        let disc = &report.disconnections[0];
        assert_eq!(disc.failed_request_count, 6);
        assert_eq!(disc.stalled_at, STALL_TCP_CONNECT);
        let st = disc
            .self_test
            .as_ref()
            .ok_or("expected selfTest on disconnection")?;
        let stages = st
            .get("stages")
            .and_then(|v| v.as_array())
            .ok_or("expected stages array")?;
        assert_eq!(stages.len(), 4);
        assert_eq!(stages[0]["stage"], "dns");
        assert_eq!(stages[0]["outcome"], "skipped");
        assert_eq!(stages[1]["stage"], "tcp");
        assert_eq!(stages[1]["outcome"], "passed");
        assert_eq!(stages[2]["stage"], "tls");
        assert_eq!(stages[2]["outcome"], "skipped");
        assert_eq!(stages[3]["stage"], "http");
        assert_eq!(stages[3]["outcome"], "passed");

        server.abort();
        Ok(())
    }
}
