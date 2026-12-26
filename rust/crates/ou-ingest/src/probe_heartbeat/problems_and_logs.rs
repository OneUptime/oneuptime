//! Probe recent problems, fleet logs/processes, raised log level, self-monitoring, and pending-work hints.

use super::*;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use fred::prelude::Client as ValkeyClient;
use ou_cache::{
    valkey_hash_entries, valkey_hash_get, valkey_hash_set_with_expiry_and_len, CacheBackend,
};
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::probe_extras::ProbePendingWork;
use ou_runtime::fleet_logs::{Line, Sender};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

// ============================================================================
// 3. Recent Problems (`ProbeRecentProblemsStore`)
// ============================================================================

fn cut_text(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let prefix: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}\u{2026}")
}

fn clean_single_line(value: Option<&Value>, max_len: usize) -> Option<String> {
    let raw = value?.as_str()?;
    let cleaned: String = raw
        .chars()
        .filter(|&c| !((c as u32) < 0x20 || (c as u32) == 0x7f))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(cut_text(trimmed, max_len))
}

fn clean_multiline(value: Option<&Value>, max_len: usize) -> Option<String> {
    let raw = value?.as_str()?;
    let cleaned: String = raw
        .chars()
        .filter(|&c| matches!(c, '\n' | '\r' | '\t') || !((c as u32) < 0x20 || (c as u32) == 0x7f))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(cut_text(trimmed, max_len))
}

/// Redacts common credential patterns (`Bearer ...`, `key=...`, `secret=...`,
/// `password=...`, `token=...`, URL userinfo) before persisting recent problem texts.
pub fn redact_problem_text(text: &str) -> String {
    let mut result = text.to_string();
    // Redact Bearer tokens (case-insensitive)
    result = redact_bearer_tokens(&result);
    // Redact URL embedded credentials (`scheme://user:pass@host`)
    result = redact_url_userinfo(&result);
    // Redact sensitive key=value / key: value pairs
    for marker in [
        "probeKey=",
        "probe_key=",
        "PROBE_KEY=",
        "apiKey=",
        "api_key=",
        "password=",
        "secret=",
        "token=",
        "authorization:",
        "x-oneuptime-probe-key:",
    ] {
        result = redact_after_marker(&result, marker);
    }
    result
}

fn redact_url_userinfo(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = input[cursor..].find("://") {
        let scheme_end = cursor + rel + 3;
        out.push_str(&input[cursor..scheme_end]);
        let rest = &input[scheme_end..];
        let auth_end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\''))
            .unwrap_or(rest.len());
        let authority = &rest[..auth_end];
        if let Some(at_pos) = authority.rfind('@') {
            out.push_str("[REDACTED]@");
            out.push_str(&authority[at_pos + 1..]);
        } else {
            out.push_str(authority);
        }
        cursor = scheme_end + auth_end;
    }
    out.push_str(&input[cursor..]);
    out
}

fn redact_bearer_tokens(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find("bearer ") {
        let pos = cursor + rel;
        out.push_str(&input[cursor..pos + 7]);
        let rest = &input[pos + 7..];
        let token_len = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';'))
            .unwrap_or(rest.len());
        if token_len > 0 {
            out.push_str("[REDACTED]");
        }
        cursor = pos + 7 + token_len;
    }
    out.push_str(&input[cursor..]);
    out
}

fn redact_after_marker(input: &str, marker: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let m_lower = marker.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find(&m_lower) {
        let pos = cursor + rel;
        let after = pos + marker.len();
        out.push_str(&input[cursor..after]);
        let rest = &input[after..];
        let ws_len = rest.len() - rest.trim_start().len();
        out.push_str(&rest[..ws_len]);
        let val = &rest[ws_len..];
        let val_len = val
            .find(|c: char| c.is_whitespace() || matches!(c, '&' | '"' | '\'' | ',' | ';' | '}'))
            .unwrap_or(val.len());
        if val_len > 0 {
            out.push_str("[REDACTED]");
        }
        cursor = after + ws_len + val_len;
    }
    out.push_str(&input[cursor..]);
    out
}

/// One log line inside `ProbeRecentProblems`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeRecentLogLine {
    pub time: String,
    pub level: String,
    pub message: String,
}

/// One connectivity self-test stage inside a `ProbeDisconnection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSelfTestStage {
    pub stage: String,
    pub outcome: String,
    pub elapsed_in_ms: Option<u64>,
    pub error: Option<String>,
}

/// Connectivity self-test summary inside a `ProbeDisconnection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSelfTest {
    pub tested_at: String,
    pub through_proxy: bool,
    pub stages: Vec<ProbeSelfTestStage>,
}

/// Disconnection period reported by a probe replica.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeDisconnection {
    pub from: String,
    pub to: String,
    pub failed_request_count: u64,
    pub stalled_at: String,
    pub error: Option<String>,
    pub self_test: Option<ProbeSelfTest>,
}

/// Stored per-replica recent problems snapshot (`ProbeReplicaRecentProblems`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeReplicaRecentProblems {
    pub instance_id: String,
    pub hostname: String,
    pub received_at: String,
    pub startup_settings: Option<String>,
    pub lines: Vec<ProbeRecentLogLine>,
    pub disconnections: Vec<ProbeDisconnection>,
}

pub(super) fn parse_recent_problems_report(
    raw: &Value,
    received_at: DateTime<Utc>,
) -> Option<ProbeReplicaRecentProblems> {
    let obj = raw.as_object()?;
    let instance_id = clean_single_line(obj.get("instanceId"), MAX_REPLICA_DIAGNOSTICS_ID_LENGTH)?;
    let hostname = clean_single_line(obj.get("hostname"), MAX_REPLICA_DIAGNOSTICS_HOSTNAME_LENGTH)
        .unwrap_or_else(|| instance_id.clone());
    let startup_settings = clean_multiline(
        obj.get("startupSettings"),
        MAX_PROBE_STARTUP_SETTINGS_LENGTH,
    )
    .map(|s| redact_problem_text(&s));

    let mut lines = Vec::new();
    if let Some(arr) = obj.get("lines").and_then(Value::as_array) {
        let start = arr.len().saturating_sub(MAX_PROBE_RECENT_LOG_LINES);
        for item in &arr[start..] {
            let Some(lo) = item.as_object() else {
                continue;
            };
            let Some(time) = read_optional_iso_timestamp(lo.get("time")) else {
                continue;
            };
            let level = match lo
                .get("level")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_uppercase())
                .as_deref()
            {
                Some("WARN" | "WARNING") => "WARN".to_string(),
                Some("ERROR" | "FATAL") => "ERROR".to_string(),
                _ => continue,
            };
            let Some(msg) = clean_multiline(lo.get("message"), MAX_PROBE_RECENT_LOG_LINE_LENGTH)
            else {
                continue;
            };
            lines.push(ProbeRecentLogLine {
                time,
                level,
                message: redact_problem_text(&msg),
            });
        }
    }

    let mut disconnections = Vec::new();
    if let Some(arr) = obj.get("disconnections").and_then(Value::as_array) {
        let start = arr.len().saturating_sub(MAX_PROBE_DISCONNECTIONS);
        for item in &arr[start..] {
            let Some(d) = item.as_object() else {
                continue;
            };
            let Some(from) = read_optional_iso_timestamp(d.get("from")) else {
                continue;
            };
            let Some(to) = read_optional_iso_timestamp(d.get("to")) else {
                continue;
            };
            let failed_request_count =
                read_non_negative_u64(d.get("failedRequestCount")).min(MAX_FAILED_REQUEST_COUNT);
            let stalled_at = match d.get("stalledAt").and_then(Value::as_str) {
                Some(
                    s @ ("SocketAssignment"
                    | "TcpConnect"
                    | "TlsHandshake"
                    | "RequestSend"
                    | "WaitingForServerResponse"
                    | "ResponseBody"
                    | "Unknown"),
                ) => s.to_string(),
                _ => "Unknown".to_string(),
            };
            let error = clean_multiline(d.get("error"), MAX_DISCONNECTION_ERROR_LENGTH)
                .map(|s| redact_problem_text(&s));
            let self_test = d.get("selfTest").and_then(parse_self_test);
            disconnections.push(ProbeDisconnection {
                from,
                to,
                failed_request_count,
                stalled_at,
                error,
                self_test,
            });
        }
    }

    if startup_settings.is_none() && lines.is_empty() && disconnections.is_empty() {
        return None;
    }

    Some(ProbeReplicaRecentProblems {
        instance_id,
        hostname,
        received_at: received_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        startup_settings,
        lines,
        disconnections,
    })
}

fn parse_self_test(raw: &Value) -> Option<ProbeSelfTest> {
    let obj = raw.as_object()?;
    let tested_at = read_optional_iso_timestamp(obj.get("testedAt"))?;
    let through_proxy = obj
        .get("throughProxy")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut stages = Vec::new();
    if let Some(arr) = obj.get("stages").and_then(Value::as_array) {
        for item in arr.iter().take(8) {
            let Some(so) = item.as_object() else {
                continue;
            };
            let stage = match so.get("stage").and_then(Value::as_str) {
                Some(s @ ("dns" | "tcp" | "tls" | "http")) => s.to_string(),
                _ => continue,
            };
            let outcome = match so.get("outcome").and_then(Value::as_str) {
                Some(o @ ("passed" | "failed" | "skipped")) => o.to_string(),
                _ => continue,
            };
            let elapsed_in_ms = read_nullable_non_negative_u64(so.get("elapsedInMs"))
                .map(|v| v.min(MAX_ELAPSED_MS));
            let error = clean_multiline(so.get("error"), MAX_SELF_TEST_ERROR_LENGTH)
                .map(|s| redact_problem_text(&s));
            stages.push(ProbeSelfTestStage {
                stage,
                outcome,
                elapsed_in_ms,
                error,
            });
        }
    }
    Some(ProbeSelfTest {
        tested_at,
        through_proxy,
        stages,
    })
}

pub(super) fn merge_recent_problems(
    kept: Option<ProbeReplicaRecentProblems>,
    report: ProbeReplicaRecentProblems,
) -> ProbeReplicaRecentProblems {
    let kept = kept.filter(|k| k.instance_id == report.instance_id);
    let line_key = |l: &ProbeRecentLogLine| format!("{}\n{}\n{}", l.time, l.level, l.message);

    let mut lines: Vec<ProbeRecentLogLine> =
        kept.as_ref().map(|k| k.lines.clone()).unwrap_or_default();
    let mut seen: HashSet<String> = lines.iter().map(line_key).collect();
    for line in report.lines {
        if seen.insert(line_key(&line)) {
            lines.push(line);
        }
    }
    if lines.len() > MAX_PROBE_RECENT_LOG_LINES {
        lines.drain(..lines.len() - MAX_PROBE_RECENT_LOG_LINES);
    }

    let mut disc_by_start: BTreeMap<String, ProbeDisconnection> = BTreeMap::new();
    if let Some(k) = &kept {
        for d in &k.disconnections {
            disc_by_start.insert(d.from.clone(), d.clone());
        }
    }
    for d in report.disconnections {
        disc_by_start.insert(d.from.clone(), d);
    }
    let mut disconnections: Vec<ProbeDisconnection> = disc_by_start.into_values().collect();
    if disconnections.len() > MAX_PROBE_DISCONNECTIONS {
        disconnections.drain(..disconnections.len() - MAX_PROBE_DISCONNECTIONS);
    }

    let startup_settings = report
        .startup_settings
        .or_else(|| kept.and_then(|k| k.startup_settings));

    ProbeReplicaRecentProblems {
        instance_id: report.instance_id,
        hostname: report.hostname,
        received_at: report.received_at,
        startup_settings,
        lines,
        disconnections,
    }
}

/// Ephemeral Valkey/local store for per-replica recent probe problems (`ProbeRecentProblemsStore`).
#[derive(Clone, Default)]
pub struct ProbeRecentProblemsStore {
    valkey: Option<ValkeyClient>,
    local: Arc<Mutex<HashMap<String, HashMap<String, Value>>>>,
}

impl std::fmt::Debug for ProbeRecentProblemsStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeRecentProblemsStore")
            .field("has_valkey", &self.valkey.is_some())
            .finish_non_exhaustive()
    }
}

impl ProbeRecentProblemsStore {
    /// Creates a recent-problems store backed by an optional Valkey client.
    pub fn new(valkey: Option<ValkeyClient>) -> Self {
        Self {
            valkey,
            local: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Valkey hash key for `probe_id` (`probe-recent-problems:<lowercaseProbeId>`).
    pub fn key_for(probe_id: &str) -> String {
        format!(
            "{PROBE_RECENT_PROBLEMS_KEY_PREFIX}{}",
            probe_id.trim().to_ascii_lowercase()
        )
    }

    /// Parses, redacts, merges, and persists a `recentProblems` report (best-effort).
    pub async fn record(&self, probe_id: &str, raw_report: &Value, now: DateTime<Utc>) -> bool {
        let Some(report) = parse_recent_problems_report(raw_report, now) else {
            return false;
        };
        let norm_id = probe_id.trim().to_ascii_lowercase();
        let instance_id = report.instance_id.clone();
        let now_ms = now.timestamp_millis();

        // Read existing kept entry from Valkey (if connected) or local fallback to merge.
        let existing_valkey: Option<ProbeReplicaRecentProblems> = if let Some(client) = &self.valkey
        {
            let redis_key = Self::key_for(&norm_id);
            tokio::time::timeout(
                VALKEY_FAST_TIMEOUT,
                valkey_hash_get(client, &redis_key, &instance_id),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
            .and_then(|s| serde_json::from_str::<ProbeReplicaRecentProblems>(&s).ok())
            .filter(|k| {
                DateTime::parse_from_rfc3339(&k.received_at)
                    .map(|dt| {
                        now_ms.saturating_sub(dt.timestamp_millis())
                            <= PROBE_RECENT_PROBLEMS_TTL_SECS * 1000
                    })
                    .unwrap_or(false)
            })
        } else {
            None
        };

        let existing = existing_valkey.or_else(|| {
            let guard = self.local.lock();
            guard
                .get(&norm_id)
                .and_then(|m| m.get(&instance_id))
                .and_then(|v| serde_json::from_value::<ProbeReplicaRecentProblems>(v.clone()).ok())
                .filter(|k| {
                    DateTime::parse_from_rfc3339(&k.received_at)
                        .map(|dt| {
                            now_ms.saturating_sub(dt.timestamp_millis())
                                <= PROBE_RECENT_PROBLEMS_TTL_SECS * 1000
                        })
                        .unwrap_or(false)
                })
        });

        let merged = merge_recent_problems(existing, report);
        let Ok(merged_val) = serde_json::to_value(&merged) else {
            return false;
        };

        // Keep local copy for single-node & unit tests.
        {
            let mut guard = self.local.lock();
            let entry = guard.entry(norm_id.clone()).or_default();
            entry.insert(instance_id.clone(), merged_val.clone());
            if entry.len() > MAX_PROBE_RECENT_PROBLEMS_REPLICAS {
                prune_local_map(
                    entry,
                    now_ms,
                    PROBE_RECENT_PROBLEMS_TTL_SECS,
                    MAX_PROBE_RECENT_PROBLEMS_REPLICAS,
                    &instance_id,
                );
            }
        }

        let Some(client) = &self.valkey else {
            return true;
        };
        let redis_key = Self::key_for(&norm_id);
        let Ok(serialized) = serde_json::to_string(&merged) else {
            return false;
        };

        let write_res = tokio::time::timeout(
            VALKEY_FAST_TIMEOUT,
            valkey_hash_set_with_expiry_and_len(
                client,
                &redis_key,
                &instance_id,
                &serialized,
                std::time::Duration::from_secs(
                    u64::try_from(PROBE_RECENT_PROBLEMS_TTL_SECS).unwrap_or(1),
                ),
            ),
        )
        .await;

        match write_res {
            Ok(Ok(len)) => {
                if len > MAX_PROBE_RECENT_PROBLEMS_REPLICAS {
                    let _ = prune_valkey_hash(
                        client,
                        &redis_key,
                        now_ms,
                        PROBE_RECENT_PROBLEMS_TTL_SECS,
                        MAX_PROBE_RECENT_PROBLEMS_REPLICAS,
                        &instance_id,
                    )
                    .await;
                }
                true
            }
            Ok(Err(err)) => {
                tracing::debug!(probe_id = %norm_id, error = %err, "ProbeRecentProblemsStore Valkey write failed");
                false
            }
            Err(_) => {
                tracing::debug!(probe_id = %norm_id, "ProbeRecentProblemsStore Valkey write timed out");
                false
            }
        }
    }

    /// Reads fresh recent problems for `probe_id` (most recently heard replica first).
    pub async fn read_for_probe(
        &self,
        probe_id: &str,
        now: DateTime<Utc>,
    ) -> Vec<ProbeReplicaRecentProblems> {
        let norm_id = probe_id.trim().to_ascii_lowercase();
        let now_ms = now.timestamp_millis();

        let raw_values: Vec<Value> = if let Some(client) = &self.valkey {
            let redis_key = Self::key_for(&norm_id);
            if let Ok(Ok(map)) =
                tokio::time::timeout(VALKEY_FAST_TIMEOUT, valkey_hash_entries(client, &redis_key))
                    .await
            {
                map.into_values()
                    .filter_map(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .collect()
            } else {
                self.local
                    .lock()
                    .get(&norm_id)
                    .map(|m| m.values().cloned().collect())
                    .unwrap_or_default()
            }
        } else {
            self.local
                .lock()
                .get(&norm_id)
                .map(|m| m.values().cloned().collect())
                .unwrap_or_default()
        };

        let mut replicas: Vec<ProbeReplicaRecentProblems> = raw_values
            .into_iter()
            .filter(|v| is_replica_fresh(v, now_ms, PROBE_RECENT_PROBLEMS_TTL_SECS))
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect();
        replicas.sort_by(|a, b| {
            let ta = DateTime::parse_from_rfc3339(&a.received_at)
                .map(|dt| dt.timestamp_millis())
                .unwrap_or(0);
            let tb = DateTime::parse_from_rfc3339(&b.received_at)
                .map(|dt| dt.timestamp_millis())
                .unwrap_or(0);
            tb.cmp(&ta).then_with(|| a.hostname.cmp(&b.hostname))
        });
        replicas.truncate(MAX_PROBE_RECENT_PROBLEMS_REPLICAS);
        replicas
    }
}

// ============================================================================
// 4. Global Probe Fleet Logs & Running Processes (`ProbeCheckInLogLines`, `ProbeCheckInProcess`)
// ============================================================================

/// A fleet log line written by a global probe (`FleetLogRecord` without stream `id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetProbeLogLine {
    pub time: String,
    pub level: String,
    pub role: String,
    pub replica: String,
    pub reference: Option<String>,
    pub message: String,
    pub stack: Option<String>,
}

impl FleetProbeLogLine {
    /// The line as the process its probe checked in with holds it.
    pub(super) fn held(&self) -> Line {
        Line {
            at: DateTime::parse_from_rfc3339(&self.time)
                .map_or_else(|_| Utc::now(), |at| at.with_timezone(&Utc)),
            level: match self.level.as_str() {
                "FATAL" => "FATAL",
                "ERROR" => "ERROR",
                "WARN" => "WARN",
                "INFO" => "INFO",
                _ => "DEBUG",
            },
            text: self.message.clone(),
            reference: self.reference.clone(),
            sent_by: Some(Sender {
                role: "probe",
                replica: self.replica.clone(),
                stack: self.stack.clone(),
            }),
        }
    }
}

/// Running global probe process record kept in `fleet-processes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetProbeProcess {
    pub role: String,
    pub hostname: String,
    pub version: Option<String>,
    pub started_at: Option<String>,
    pub last_seen_at: String,
}

fn truncate_fleet_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let prefix: String = text.chars().take(max_chars).collect();
    format!("{prefix}\u{2026} (truncated)")
}

/// Parses `recentLogLines` from a global probe's `/alive` check-in (`parseCheckInLogLines`).
pub fn parse_check_in_log_lines(
    raw: &Value,
    now: DateTime<Utc>,
) -> Option<(String, Vec<FleetProbeLogLine>)> {
    let obj = raw.as_object()?;
    let hostname = obj
        .get("hostname")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_fleet_text(s, FLEET_LOG_MAX_REPLICA_LENGTH))?;
    let arr = obj.get("lines")?.as_array()?;
    let now_ms = now.timestamp_millis();
    let allowed_ahead_ms = 5 * 60 * 1000;
    let start = arr.len().saturating_sub(CHECK_IN_LOG_LINES_MAX);
    let mut kept = Vec::new();

    for item in &arr[start..] {
        let Some(lo) = item.as_object() else {
            continue;
        };
        let Some(time_dt) = lo
            .get("time")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
            .map(|dt| dt.with_timezone(&Utc))
        else {
            continue;
        };
        let t_ms = time_dt.timestamp_millis();
        if t_ms < now_ms - FLEET_LOG_KEPT_FOR_MS || t_ms > now_ms + allowed_ahead_ms {
            continue;
        }
        let level = match lo
            .get("level")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase())
            .as_deref()
        {
            Some("FATAL") => "FATAL",
            Some("ERROR") => "ERROR",
            Some("WARN" | "WARNING") => "WARN",
            Some("INFO") => "INFO",
            Some("DEBUG") => "DEBUG",
            _ => continue,
        };
        let Some(msg) = lo.get("message").and_then(Value::as_str) else {
            continue;
        };
        let message = truncate_fleet_text(&redact_problem_text(msg), FLEET_LOG_MAX_MESSAGE_LENGTH);
        let stack = lo
            .get("stack")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_fleet_text(&redact_problem_text(s), FLEET_LOG_MAX_STACK_LENGTH));
        let reference = lo
            .get("reference")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 128)
            .map(ToString::to_string);

        kept.push(FleetProbeLogLine {
            time: time_dt.to_rfc3339_opts(SecondsFormat::Millis, true),
            level: level.to_string(),
            role: "probe".to_string(),
            replica: hostname.clone(),
            reference,
            message,
            stack,
        });
    }

    (!kept.is_empty()).then_some((hostname, kept))
}

/// Computes `startedAt` from `diagnostics.reportedAt` and `diagnostics.uptimeSeconds`
/// (`ProbeCheckInProcess.probeStartedAt`).
pub fn probe_started_at(diagnostics: &Value) -> Option<String> {
    let reported = diagnostics
        .get("reportedAt")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))?;
    let uptime_secs = diagnostics.get("uptimeSeconds").and_then(Value::as_u64)?;
    let started = ou_tz::earlier(
        reported,
        ChronoDuration::try_seconds(i64::try_from(uptime_secs).unwrap_or(0)),
    );
    Some(started.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// Fleet field key format matching Node (`["probe","<hostname>"]`).
pub fn fleet_probe_field(hostname: &str) -> String {
    json!(["probe", hostname]).to_string()
}

// ============================================================================
// 5. Raised Log Level & Self-Monitoring (`/alive` answers for global probes)
// ============================================================================

/// Reads an active raised log level for global probes from `cache` (`log-level-probe`),
/// stripping `raisedByUserId` (`raisedLogLevelAnswer`).
pub async fn read_probe_raised_log_level(
    cache: Option<&Arc<dyn CacheBackend>>,
    now: DateTime<Utc>,
) -> Option<Value> {
    let cache = cache?;
    let raw = tokio::time::timeout(VALKEY_FAST_TIMEOUT, cache.get(RAISED_LOG_LEVEL_PROBE_KEY))
        .await
        .ok()?
        .ok()??;
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    parse_active_raised_log_level(&parsed, now)
}

pub(super) fn parse_active_raised_log_level(value: &Value, now: DateTime<Utc>) -> Option<Value> {
    let obj = value.as_object()?;
    let service = obj.get("service").and_then(Value::as_str)?;
    if service != "probe" {
        return None;
    }
    let level = obj.get("level").and_then(Value::as_str)?;
    if !matches!(level, "TRACE" | "DEBUG" | "INFO" | "WARN" | "ERROR") {
        return None;
    }
    let raised_at_str = obj.get("raisedAt").and_then(Value::as_str)?;
    let until_str = obj.get("until").and_then(Value::as_str)?;
    let raised_at = DateTime::parse_from_rfc3339(raised_at_str)
        .ok()?
        .with_timezone(&Utc);
    let until = DateTime::parse_from_rfc3339(until_str)
        .ok()?
        .with_timezone(&Utc);
    let lasts_ms = until.timestamp_millis() - raised_at.timestamp_millis();
    if lasts_ms <= 0 || lasts_ms > MAX_RAISED_LOG_LEVEL_MINUTES * 60 * 1000 {
        return None;
    }
    if until <= now {
        return None;
    }
    Some(json!({
        "service": service,
        "level": level,
        "raisedAt": raised_at_str,
        "until": until_str,
        "raisedByUserId": Value::Null,
    }))
}

#[derive(Debug, Default)]
struct CachedSelfMonitoringKey {
    fetched_at: Option<Instant>,
    ingestion_key: Option<String>,
}

/// Cached reader for `"GlobalConfig"."selfMonitoring"` + decrypted `"TelemetryIngestionKey"`
/// matching Node's `SelfMonitoringWatcher` + `ProbeSelfMonitoring`.
#[derive(Clone, Default)]
pub struct SelfMonitoringKeyReader {
    pool: Option<PgPool>,
    secrets: Option<KeySecrets>,
    cache: Arc<Mutex<CachedSelfMonitoringKey>>,
    override_key: Arc<Mutex<Option<String>>>,
}

impl std::fmt::Debug for SelfMonitoringKeyReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelfMonitoringKeyReader")
            .field("has_pool", &self.pool.is_some())
            .finish_non_exhaustive()
    }
}

impl SelfMonitoringKeyReader {
    /// Creates a reader querying PostgreSQL with `secrets` to decrypt the ingestion key.
    pub fn new(pool: PgPool, secrets: KeySecrets) -> Self {
        Self {
            pool: Some(pool),
            secrets: Some(secrets),
            cache: Arc::new(Mutex::new(CachedSelfMonitoringKey::default())),
            override_key: Arc::new(Mutex::new(None)),
        }
    }

    /// Sets an explicit ingestion key override (useful in unit tests without PG).
    pub fn set_override(&self, key: Option<String>) {
        *self.override_key.lock() = key;
    }

    /// Clears the 60s in-process cache so the next read re-queries Postgres.
    pub fn clear_cache(&self) {
        let mut guard = self.cache.lock();
        guard.fetched_at = None;
        guard.ingestion_key = None;
    }

    /// Returns the active self-monitoring ingestion key, or `None` when disabled or unreadable.
    pub async fn get_ingestion_key(&self) -> Option<String> {
        if let Some(key) = self.override_key.lock().clone() {
            return (!key.trim().is_empty()).then_some(key);
        }
        {
            let guard = self.cache.lock();
            if let Some(at) = guard.fetched_at {
                if at.elapsed() < SELF_MONITORING_CACHE_TTL {
                    return guard.ingestion_key.clone();
                }
            }
        }
        let (Some(pool), Some(secrets)) = (&self.pool, &self.secrets) else {
            return None;
        };
        let resolved = load_self_monitoring_key_from_pg(pool, secrets).await;
        let mut guard = self.cache.lock();
        guard.fetched_at = Some(Instant::now());
        guard.ingestion_key = resolved.clone();
        resolved
    }
}

async fn load_self_monitoring_key_from_pg(pool: &PgPool, secrets: &KeySecrets) -> Option<String> {
    let raw_settings: Option<Value> = sqlx::query_scalar(
        r#"SELECT "selfMonitoring"
           FROM "GlobalConfig"
           WHERE "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 1"#,
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten();

    let obj = raw_settings?.as_object()?.clone();
    if obj.get("enabled").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let key_id = obj
        .get("telemetryIngestionKeyId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())?;
    let project_id = obj
        .get("projectId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())?;

    let row = sqlx::query(
        r#"SELECT "secretKey", "isEnabled", "expiresAt"
           FROM "TelemetryIngestionKey"
           WHERE "_id" = $1
             AND "projectId" = $2
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(key_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()??;

    let is_enabled: bool = row
        .try_get::<Option<bool>, _>("isEnabled")
        .ok()
        .flatten()
        .unwrap_or(true);
    if !is_enabled {
        return None;
    }
    let expires_at: Option<DateTime<Utc>> = row.try_get("expiresAt").ok().flatten();
    if expires_at.is_some_and(|exp| exp <= Utc::now()) {
        return None;
    }
    let raw_secret: String = row
        .try_get::<Option<String>, _>("secretKey")
        .ok()
        .flatten()?;
    secrets.reveal(&raw_secret).filter(|s| !s.trim().is_empty())
}

// ============================================================================
// 6. Pending-Work Hints Wire Formatting (`ProbePendingWorkState.toResponse`)
// ============================================================================

/// Formats a [`ProbePendingWork`] snapshot into Node's wire response fields:
/// `pendingWork`, `pendingWorkRefreshInMs`, and optional relative `pendingWorkDueInMs`.
pub fn pending_work_to_response_fields(
    pending_work: &ProbePendingWork,
    now_ms: i64,
) -> Map<String, Value> {
    let mut out = Map::new();
    if pending_work.flags.is_empty() {
        return out;
    }
    out.insert("pendingWork".to_string(), json!(pending_work.flags));
    out.insert(
        "pendingWorkRefreshInMs".to_string(),
        json!(PROBE_PENDING_WORK_REFRESH_INTERVAL_MS),
    );
    let mut due_in = BTreeMap::new();
    for (feature, &due_at) in &pending_work.due_at_ms {
        if pending_work.flags.get(feature) == Some(&false) {
            let delta = (due_at - now_ms).clamp(0, MAX_PROBE_PENDING_WORK_DUE_IN_MS);
            due_in.insert(feature.clone(), delta);
        }
    }
    if !due_in.is_empty() {
        out.insert("pendingWorkDueInMs".to_string(), json!(due_in));
    }
    out
}
