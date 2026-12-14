//! In-memory recent probe problems tracker sent on `POST /alive` check-ins
//! matching `packages/Probe/Utils/ProbeRecentProblems.ts` (`#12964`, `#14223`).
//!
//! Tracks:
//! - Recent `WARN` / `ERROR` log lines (bounded ring buffer, redacted, max 50 lines)
//! - Control-plane disconnection windows (recorded once `>= 3` consecutive requests fail)
//! - Redacted startup settings block (sent initially and re-sent every 30 minutes)
//!
//! Nothing advances until `mark_check_in_answered()` confirms a `2xx` `/alive` answer.

use chrono::{DateTime, SecondsFormat, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

/// Field name carried in `POST /alive` check-ins.
pub const PROBE_RECENT_PROBLEMS_FIELD: &str = "recentProblems";
/// Maximum recent log lines kept and sent per check-in.
pub const MAX_PROBE_RECENT_LOG_LINES: usize = 50;
/// Maximum length of a single log line or disconnection error.
pub const MAX_PROBE_RECENT_LOG_LINE_LENGTH: usize = 500;
/// Maximum disconnection records kept in memory.
pub const MAX_PROBE_DISCONNECTIONS: usize = 10;
/// Maximum byte/char length of the startup settings summary.
pub const MAX_PROBE_STARTUP_SETTINGS_LENGTH: usize = 4000;
/// Minimum consecutive request failures before a disconnection is recorded.
pub const PROBE_DISCONNECTION_MIN_FAILED_REQUESTS: u32 = 3;
/// Resend interval for startup settings (30 minutes).
pub const PROBE_STARTUP_SETTINGS_RESEND_MS: i64 = 30 * 60 * 1000;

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
    /// Most frequent failure phase (`"dns"`, `"connect"`, `"tls"`, `"response"`, `"unknown"`).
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
}

#[derive(Debug)]
struct OpenDisconnection {
    from: DateTime<Utc>,
    failed_request_count: u32,
    stall_counts: BTreeMap<String, u32>,
    last_stalled_at: String,
    error: Option<String>,
    self_test: Option<Value>,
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

    /// Records the redacted startup environment settings block.
    pub fn record_startup_settings(&self, settings: &Value) {
        let mut guard = self.state.lock();
        let redacted = redact_value(settings, guard.secret_to_scrub.as_deref());
        if let Ok(pretty) = serde_json::to_string_pretty(&redacted) {
            guard.startup_settings = Some(cut_text(&pretty, MAX_PROBE_STARTUP_SETTINGS_LENGTH));
            guard.startup_settings_sent_at = None;
        }
    }

    /// Appends a `WARN` or `ERROR` log line to the bounded in-memory buffer.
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
        let line = ProbeRecentLogLine {
            time: at.to_rfc3339_opts(SecondsFormat::Millis, true),
            level,
            message: cut_text(&scrubbed, MAX_PROBE_RECENT_LOG_LINE_LENGTH),
        };
        guard.lines.push_back(StoredLogLine { seq, line });
        while guard.lines.len() > MAX_PROBE_RECENT_LOG_LINES * 4 {
            guard.lines.pop_front();
        }
    }

    /// Records a control-plane request transport failure.
    pub fn record_request_failure(
        &self,
        started_at: DateTime<Utc>,
        stalled_at: &str,
        error: Option<&str>,
    ) {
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
        let Some(sent) = guard.in_flight.take() else {
            return;
        };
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
}

fn normalize_stall_phase(phase: &str) -> &'static str {
    match phase {
        "dns" => "dns",
        "connect" => "connect",
        "tls" => "tls",
        "response" => "response",
        _ => "unknown",
    }
}

fn most_common_stall(open: &OpenDisconnection) -> String {
    let mut best_phase = "unknown";
    let mut best_count = 0u32;
    for (phase, &count) in &open.stall_counts {
        if phase == "unknown" {
            continue;
        }
        if count > best_count || (count == best_count && phase == &open.last_stalled_at) {
            best_phase = phase.as_str();
            best_count = count;
        }
    }
    best_phase.to_string()
}

fn cut_text(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    text.chars().take(max_chars).collect()
}

fn scrub_text(text: &str, secret: Option<&str>) -> String {
    match secret.filter(|s| !s.is_empty()) {
        Some(sec) => text.replace(sec, "[REDACTED]"),
        None => text.to_string(),
    }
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
        assert_eq!(report.disconnections[0].stalled_at, "tls");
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

        // After 30 minutes, startup settings are due again.
        let resend =
            tracker.read_for_check_in("inst-1", "probe-host", now + ChronoDuration::minutes(31));
        assert!(resend.and_then(|r| r.startup_settings).is_some());
        Ok(())
    }

    #[test]
    fn sends_nothing_when_disabled() {
        let now = Utc::now();
        let tracker = ProbeRecentProblemsTracker::new(false, None);
        tracker.record_log(ProbeRecentLogLevel::Error, "boom", now);
        assert!(tracker.read_for_check_in("inst-1", "host", now).is_none());
    }
}
