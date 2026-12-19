//! Security Event Normalizer (`SecurityEventsIngestService.ts` / `SecurityEventNormalizer.ts`,
//! `#14474` Finding 2).
//!
//! Normalizes OCSF, Google SecOps UDM, CEF, LEEF, CrowdSec, NeuVector, and generic JSON
//! payloads into complete, typed [`NormalizedSecurityEvent`] rows covering every column of
//! ClickHouse `SecurityEventItemV1` — preserving `message`, `severityId`/`severityName`,
//! `principal*`, `target*`, `process*`, `observables`, `mitre*`, `ruleId`/`ruleName`,
//! numeric OCSF millisecond timestamps, and a valid `retentionDate` (never `1970-01-01`).

use crate::connector_normalizers::{crowdsec, google_secops, neuvector, udm};
use crate::log_parsers::json::{parse as parse_js, JsObject, JsValue};
use crate::normalized_event::{NormalizedEvent, StoredTimeRange};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

/// Default retention in days when a project has no custom security-event retention configured.
pub const DEFAULT_SECURITY_EVENT_RETENTION_DAYS: u32 = 30;

/// Supported wire dialects for incoming security events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityEventFormat {
    /// Open Cybersecurity Schema Framework JSON.
    Ocsf,
    /// Google SecOps / Chronicle UDM JSON.
    Udm,
    /// A Google SecOps detection or alert: a rule's detection, as a SOAR playbook's webhook or
    /// `legacyStreamDetectionAlerts` sends it (`SecurityEventFormat.GoogleSecOpsAlert`).
    GoogleSecOpsAlert,
    /// ArcSight Common Event Format (`CEF:0|...`).
    Cef,
    /// IBM QRadar Log Event Extended Format (`LEEF:1.0|...` / `LEEF:2.0|...`).
    Leef,
    /// CrowdSec alert/decision JSON.
    CrowdSec,
    /// NeuVector security event JSON.
    NeuVector,
    /// Generic security event JSON.
    Generic,
}

impl SecurityEventFormat {
    /// Parses a dialect/format header or query value (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ocsf" => Some(Self::Ocsf),
            "udm" | "secops" | "chronicle" | "google-secops" => Some(Self::Udm),
            "google-secops-alert" | "secops-alert" | "detection" => Some(Self::GoogleSecOpsAlert),
            "cef" => Some(Self::Cef),
            "leef" => Some(Self::Leef),
            "crowdsec" | "crowdsec-alert" => Some(Self::CrowdSec),
            "neuvector" | "neuvector-webhook" => Some(Self::NeuVector),
            "generic" | "json" => Some(Self::Generic),
            _ => None,
        }
    }
}

/// Complete typed row matching every column of ClickHouse `SecurityEventItemV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedSecurityEvent {
    /// Row `_id` (UUID-formatted string).
    #[serde(rename = "_id")]
    pub id: String,
    /// Owning project UUID.
    pub project_id: String,
    /// Primary entity / security source service UUID.
    pub primary_entity_id: String,
    /// Optional primary entity type.
    pub primary_entity_type: Option<String>,
    /// Event timestamp formatted for ClickHouse `DateTime64(9)` (`YYYY-MM-DD HH:MM:SS.mmm`).
    pub time: String,
    /// Event timestamp in Unix milliseconds.
    #[serde(skip)]
    pub time_unix_ms: i64,
    /// Stable unique event ID.
    pub event_uid: String,
    /// OCSF category UID (default `0`).
    pub category_uid: i32,
    /// OCSF category name.
    pub category_name: String,
    /// OCSF class UID (default `0`).
    pub class_uid: i32,
    /// OCSF class name.
    pub class_name: String,
    /// OCSF activity name.
    pub activity_name: String,
    /// OCSF severity ID (`0` Unknown .. `6` Fatal).
    pub severity_id: i32,
    /// OCSF severity name (`Unknown`, `Informational`, `Low`, `Medium`, `High`, `Critical`, `Fatal`).
    pub severity_name: String,
    /// OCSF status name (`Unknown`, `Success`, `Failure`, `Other`).
    pub status_name: String,
    /// Human-readable event message / summary.
    pub message: String,
    /// Source vendor name.
    pub vendor_name: String,
    /// Source product name.
    pub product_name: String,
    /// Optional detection rule ID (for finding/alert events).
    pub rule_id: String,
    /// Optional detection rule name.
    pub rule_name: String,
    /// MITRE ATT&CK tactic IDs/names.
    pub mitre_tactics: Vec<String>,
    /// MITRE ATT&CK technique IDs.
    pub mitre_techniques: Vec<String>,
    /// Acting user.
    pub principal_user: String,
    /// Acting host.
    pub principal_host: String,
    /// Acting IP address.
    pub principal_ip: String,
    /// Acting process.
    pub principal_process: String,
    /// Process name.
    pub process_name: String,
    /// Process executable path.
    pub process_path: String,
    /// Process command line.
    pub process_command_line: String,
    /// Parent process name.
    pub parent_process_name: String,
    /// Parent process executable path.
    pub parent_process_path: String,
    /// Parent process command line.
    pub parent_process_command_line: String,
    /// Target user.
    pub target_user: String,
    /// Target host.
    pub target_host: String,
    /// Target IP address.
    pub target_ip: String,
    /// Target port (`0` when absent).
    pub target_port: i32,
    /// Target resource / URL / path.
    pub target_resource: String,
    /// Extracted observable values (IPs, users, hosts, domains, hashes).
    pub observables: Vec<String>,
    /// Correlated OpenTelemetry trace ID.
    pub trace_id: String,
    /// Correlated OpenTelemetry span ID.
    pub span_id: String,
    /// Correlated session ID.
    pub session_id: String,
    /// Request outcome (`Allowed`, `Blocked`, etc.).
    pub request_outcome: String,
    /// Flattened string attribute map (`Map(String, String)`).
    pub attributes: BTreeMap<String, String>,
    /// TTL expiration date formatted for ClickHouse `DateTime` (`YYYY-MM-DD HH:MM:SS`).
    pub retention_date: String,
    /// Ingestion creation timestamp formatted for ClickHouse `DateTime` (`YYYY-MM-DD HH:MM:SS`).
    pub created_at: String,
}

impl NormalizedSecurityEvent {
    /// Serializes into a JSON object whose keys match ClickHouse `SecurityEventItemV1`
    /// column names 1:1 (ready for `JSONEachRow` insert).
    pub fn to_clickhouse_json(&self) -> Value {
        let mut map = Map::with_capacity(48);
        map.insert("_id".to_string(), Value::String(self.id.clone()));
        map.insert(
            "projectId".to_string(),
            Value::String(self.project_id.clone()),
        );
        map.insert(
            "primaryEntityId".to_string(),
            Value::String(self.primary_entity_id.clone()),
        );
        map.insert(
            "primaryEntityType".to_string(),
            self.primary_entity_type
                .clone()
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        map.insert("time".to_string(), Value::String(self.time.clone()));
        map.insert(
            "eventUid".to_string(),
            Value::String(self.event_uid.clone()),
        );
        map.insert("categoryUid".to_string(), Value::from(self.category_uid));
        map.insert(
            "categoryName".to_string(),
            Value::String(self.category_name.clone()),
        );
        map.insert("classUid".to_string(), Value::from(self.class_uid));
        map.insert(
            "className".to_string(),
            Value::String(self.class_name.clone()),
        );
        map.insert(
            "activityName".to_string(),
            Value::String(self.activity_name.clone()),
        );
        map.insert("severityId".to_string(), Value::from(self.severity_id));
        map.insert(
            "severityName".to_string(),
            Value::String(self.severity_name.clone()),
        );
        map.insert(
            "statusName".to_string(),
            Value::String(self.status_name.clone()),
        );
        map.insert("message".to_string(), Value::String(self.message.clone()));
        map.insert(
            "vendorName".to_string(),
            Value::String(self.vendor_name.clone()),
        );
        map.insert(
            "productName".to_string(),
            Value::String(self.product_name.clone()),
        );
        map.insert("ruleId".to_string(), Value::String(self.rule_id.clone()));
        map.insert(
            "ruleName".to_string(),
            Value::String(self.rule_name.clone()),
        );
        map.insert(
            "mitreTactics".to_string(),
            Value::Array(
                self.mitre_tactics
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
        map.insert(
            "mitreTechniques".to_string(),
            Value::Array(
                self.mitre_techniques
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
        map.insert(
            "principalUser".to_string(),
            Value::String(self.principal_user.clone()),
        );
        map.insert(
            "principalHost".to_string(),
            Value::String(self.principal_host.clone()),
        );
        map.insert(
            "principalIp".to_string(),
            Value::String(self.principal_ip.clone()),
        );
        map.insert(
            "principalProcess".to_string(),
            Value::String(self.principal_process.clone()),
        );
        map.insert(
            "processName".to_string(),
            Value::String(self.process_name.clone()),
        );
        map.insert(
            "processPath".to_string(),
            Value::String(self.process_path.clone()),
        );
        map.insert(
            "processCommandLine".to_string(),
            Value::String(self.process_command_line.clone()),
        );
        map.insert(
            "parentProcessName".to_string(),
            Value::String(self.parent_process_name.clone()),
        );
        map.insert(
            "parentProcessPath".to_string(),
            Value::String(self.parent_process_path.clone()),
        );
        map.insert(
            "parentProcessCommandLine".to_string(),
            Value::String(self.parent_process_command_line.clone()),
        );
        map.insert(
            "targetUser".to_string(),
            Value::String(self.target_user.clone()),
        );
        map.insert(
            "targetHost".to_string(),
            Value::String(self.target_host.clone()),
        );
        map.insert(
            "targetIp".to_string(),
            Value::String(self.target_ip.clone()),
        );
        map.insert("targetPort".to_string(), Value::from(self.target_port));
        map.insert(
            "targetResource".to_string(),
            Value::String(self.target_resource.clone()),
        );
        map.insert(
            "observables".to_string(),
            Value::Array(
                self.observables
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
        map.insert("traceId".to_string(), Value::String(self.trace_id.clone()));
        map.insert("spanId".to_string(), Value::String(self.span_id.clone()));
        map.insert(
            "sessionId".to_string(),
            Value::String(self.session_id.clone()),
        );
        map.insert(
            "requestOutcome".to_string(),
            Value::String(self.request_outcome.clone()),
        );
        let attrs: Map<String, Value> = self
            .attributes
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        map.insert("attributes".to_string(), Value::Object(attrs));
        // `retentionDate` and `createdAt` are ClickHouse `DateTime` (seconds precision).
        let retention_dt = self
            .retention_date
            .split('.')
            .next()
            .unwrap_or(&self.retention_date)
            .to_string();
        let created_dt = self
            .created_at
            .split('.')
            .next()
            .unwrap_or(&self.created_at)
            .to_string();
        map.insert("retentionDate".to_string(), Value::String(retention_dt));
        map.insert("createdAt".to_string(), Value::String(created_dt));
        Value::Object(map)
    }
}

/// Extracts security event objects/lines from an ingest payload supporting:
/// - `{ "events": [...] }`
/// - `{ "entries": [...] }`
/// - `{ "logs": [...] }`
/// - `[...]`
/// - a single JSON object `{...}` or raw CEF/LEEF string.
///
/// Returns `Err` when the body contains no events (HTTP 400 contract, `#14474` Finding 2).
pub fn extract_security_events_from_body(body: &Value) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    match body {
        Value::Array(arr) => {
            for item in arr {
                if item.is_object() || item.as_str().is_some_and(|s| !s.trim().is_empty()) {
                    out.push(item.clone());
                }
            }
        }
        Value::Object(map) => {
            let mut found_envelope = false;
            for key in ["events", "entries", "logs"] {
                if let Some(Value::Array(arr)) = map.get(key) {
                    found_envelope = true;
                    for item in arr {
                        if item.is_object() || item.as_str().is_some_and(|s| !s.trim().is_empty()) {
                            out.push(item.clone());
                        }
                    }
                    break;
                }
            }
            if !found_envelope && !map.is_empty() {
                out.push(body.clone());
            }
        }
        Value::String(s) => {
            for line in s.lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    out.push(Value::String(trimmed.to_string()));
                }
            }
        }
        _ => {}
    }

    if out.is_empty() {
        return Err(
            "No security events found in request. Send a JSON object, an array of objects, or { \"events\": [...] }."
                .to_string(),
        );
    }
    Ok(out)
}

/// Maps any OCSF severity ID or string level to canonical `(severity_id, severity_name)`.
pub fn normalize_severity(id: Option<i64>, name: Option<&str>) -> (i32, String) {
    if let Some(n) = id {
        return match n {
            1 => (1, "Informational".to_string()),
            2 => (2, "Low".to_string()),
            3 => (3, "Medium".to_string()),
            4 => (4, "High".to_string()),
            5 => (5, "Critical".to_string()),
            6 => (6, "Fatal".to_string()),
            99 => (99, "Other".to_string()),
            _ => (0, "Unknown".to_string()),
        };
    }
    let Some(raw) = name.map(str::trim).filter(|s| !s.is_empty()) else {
        return (1, "Informational".to_string());
    };
    if let Ok(num) = raw.parse::<i64>() {
        // CEF numeric severities are 0..=10.
        return match num {
            0..=1 => (1, "Informational".to_string()),
            2..=3 => (2, "Low".to_string()),
            4..=6 => (3, "Medium".to_string()),
            7..=8 => (4, "High".to_string()),
            9..=10 => (5, "Critical".to_string()),
            _ => normalize_severity(Some(num), None),
        };
    }
    match raw.to_ascii_lowercase().as_str() {
        "fatal" | "emergency" => (6, "Fatal".to_string()),
        "critical" | "crit" | "very-high" | "very_high" => (5, "Critical".to_string()),
        "high" | "error" | "err" | "alert" => (4, "High".to_string()),
        "medium" | "med" | "warn" | "warning" | "moderate" => (3, "Medium".to_string()),
        "low" | "notice" => (2, "Low".to_string()),
        "informational" | "info" | "debug" => (1, "Informational".to_string()),
        _ => (0, "Unknown".to_string()),
    }
}

/// Formats a Unix millisecond timestamp as ClickHouse UTC `DateTime64(3)` (`YYYY-MM-DD HH:MM:SS.mmm`).
pub fn format_clickhouse_datetime64_ms(unix_ms: i64) -> String {
    let secs = unix_ms.div_euclid(1000);
    let millis = unix_ms.rem_euclid(1000);
    let (y, mo, d, h, mi, s) = unix_secs_to_ymd_hms(secs);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}.{millis:03}")
}

/// Formats a Unix second timestamp as ClickHouse UTC `DateTime` (`YYYY-MM-DD HH:MM:SS`).
pub fn format_clickhouse_datetime_secs(unix_secs: i64) -> String {
    let (y, mo, d, h, mi, s) = unix_secs_to_ymd_hms(unix_secs);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
}

/// Howard Hinnant's civil-from-days algorithm (UTC, infallible, zero external crate needed).
fn unix_secs_to_ymd_hms(unix_secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = unix_secs.div_euclid(86_400);
    let sod = unix_secs.rem_euclid(86_400) as u32;
    let h = sod / 3600;
    let mi = (sod % 3600) / 60;
    let s = sod % 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let mo = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = y + if mo <= 2 { 1 } else { 0 };
    (year, mo, d, h, mi, s)
}

/// Parses an ISO-8601 / RFC 3339 UTC/offset string, or numeric Unix ms/s, into Unix milliseconds.
pub fn parse_event_timestamp_ms(val: Option<&Value>) -> Option<i64> {
    match val? {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                // Heuristics: > 1e15 = nanoseconds, > 1e11 = milliseconds, else seconds.
                if i.abs() >= 1_000_000_000_000_000 {
                    Some(i / 1_000_000)
                } else if i.abs() >= 100_000_000_000 {
                    Some(i)
                } else {
                    Some(i * 1000)
                }
            } else {
                let f = n.as_f64()?;
                if !f.is_finite() {
                    return None;
                }
                if f.abs() >= 1e11 {
                    Some(f.round() as i64)
                } else {
                    Some((f * 1000.0).round() as i64)
                }
            }
        }
        Value::String(s) => parse_timestamp_str_ms(s),
        _ => None,
    }
}

fn parse_timestamp_str_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(num) = s.parse::<i64>() {
        return parse_event_timestamp_ms(Some(&json!(num)));
    }
    // Parse `YYYY-MM-DD[T ]HH:MM:SS[.fff...][Z|+HH:MM|-HH:MM]`
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' || (bytes[10] != b'T' && bytes[10] != b' ') {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u32 = s.get(11..13)?.parse().ok()?;
    let min: u32 = s.get(14..16)?.parse().ok()?;
    let sec: u32 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let mut rest = s.get(19..)?;
    // After the seconds come a fraction and a zone, written in digits and ASCII signs: a time with
    // other letters in it is no time.
    if !rest.is_ascii() {
        return None;
    }
    let mut millis: i64 = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits: String = after_dot.chars().take_while(char::is_ascii_digit).collect();
        if !digits.is_empty() {
            let mut padded = digits.clone();
            while padded.len() < 3 {
                padded.push('0');
            }
            millis = padded[0..3].parse().unwrap_or(0);
        }
        rest = &after_dot[digits.len()..];
    }
    let offset_secs: i64 = if rest.is_empty() || rest == "Z" || rest == "z" {
        0
    } else if (rest.starts_with('+') || rest.starts_with('-')) && rest.len() >= 5 {
        let sign: i64 = if rest.starts_with('+') { 1 } else { -1 };
        let clean: String = rest[1..].chars().filter(char::is_ascii_digit).collect();
        if clean.len() >= 4 {
            let oh: i64 = clean[0..2].parse().unwrap_or(0);
            let om: i64 = clean[2..4].parse().unwrap_or(0);
            sign * (oh * 3600 + om * 60)
        } else {
            0
        }
    } else {
        0
    };

    let days = ymd_to_unix_days(year, month, day);
    let secs =
        days * 86_400 + i64::from(hour) * 3600 + i64::from(min) * 60 + i64::from(sec) - offset_secs;
    Some(secs * 1000 + millis)
}

fn ymd_to_unix_days(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn deterministic_uuid(seed: &str) -> String {
    let digest = Sha256::digest(seed.as_bytes());
    let h = hex::encode(digest);
    format!(
        "{}-{}-4{}-a{}-{}",
        &h[0..8],
        &h[8..12],
        &h[13..16],
        &h[17..20],
        &h[20..32]
    )
}

fn str_at<'a>(val: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn i64_at(val: &Value, path: &[&str]) -> Option<i64> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_i64()
        .or_else(|| cur.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn flatten_attributes(prefix: &str, val: &Value, out: &mut BTreeMap<String, String>, depth: usize) {
    if depth > 4 || out.len() >= 128 {
        return;
    }
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                let next_key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten_attributes(&next_key, v, out, depth + 1);
            }
        }
        Value::String(s) if !prefix.is_empty() => {
            out.insert(prefix.to_string(), s.chars().take(1024).collect());
        }
        Value::Number(n) if !prefix.is_empty() => {
            out.insert(prefix.to_string(), n.to_string());
        }
        Value::Bool(b) if !prefix.is_empty() => {
            out.insert(prefix.to_string(), b.to_string());
        }
        _ => {}
    }
}

/// The payload as CrowdSec's alert, when it is one (`CrowdSecNormalizer.isCrowdSecAlert`).
fn crowdsec_alert_of(raw: &Value) -> Option<JsObject> {
    let object = raw.as_object()?;
    if !object.contains_key("scenario") || !object.contains_key("source") {
        return None;
    }
    match parse_js(&raw.to_string())? {
        JsValue::Object(alert) if crowdsec::is_crowdsec_alert(&alert) => Some(alert),
        _ => None,
    }
}

/// The payload as NeuVector's event, when it is one (`NeuVectorNormalizer.isNeuVectorEvent`).
fn neuvector_event_of(raw: &Value) -> Option<JsObject> {
    let object = raw.as_object()?;
    if !object.contains_key("reported_at") && !object.contains_key("reported_timestamp") {
        return None;
    }
    match parse_js(&raw.to_string())? {
        JsValue::Object(event) if neuvector::is_neuvector_event(&event) => Some(event),
        _ => None,
    }
}

/// The payload as a UDM event, when it is one (`UdmNormalizer.isUdmEvent`).
fn udm_event_of(raw: &Value) -> Option<JsObject> {
    raw.as_object()?;
    match parse_js(&raw.to_string())? {
        JsValue::Object(event) if udm::is_event(&event) => Some(event),
        _ => None,
    }
}

/// The payload as a Google SecOps detection or alert, when it is one
/// (`GoogleSecOpsAlertNormalizer.isGoogleSecOpsAlert`).
fn google_secops_alert_of(raw: &Value) -> Option<JsObject> {
    raw.as_object()?;
    match parse_js(&raw.to_string())? {
        JsValue::Object(alert) if google_secops::is_recognized(&alert) => Some(alert),
        _ => None,
    }
}

/// The event a connection's normalizer read from a payload the ingest names in its format: a
/// UDM event as `UdmNormalizer` reads it, a SecOps detection or alert as
/// `GoogleSecOpsAlertNormalizer` reads it. Either is read whole once named, as Node reads it.
fn secops_event_of(raw: &Value, fmt: SecurityEventFormat) -> Option<NormalizedEvent> {
    let JsValue::Object(record) = parse_js(&raw.to_string())? else {
        return None;
    };
    match fmt {
        SecurityEventFormat::Udm => Some(udm::normalize(&record)),
        SecurityEventFormat::GoogleSecOpsAlert => Some(google_secops::normalize(&record)),
        _ => None,
    }
}

/// The dialect a payload is read in (`SecurityEventNormalizer.detectFormat`): the one its sender
/// named, else the first whose marks it has - OCSF, UDM, a SecOps detection or alert, CrowdSec,
/// NeuVector - else generic. CEF and LEEF lines are named by their prefix.
pub fn detect_format(raw: &Value, explicit: Option<SecurityEventFormat>) -> SecurityEventFormat {
    if let Some(fmt) = explicit {
        return fmt;
    }
    if let Some(s) = raw.as_str() {
        let t = s.trim();
        if t.starts_with("CEF:") {
            return SecurityEventFormat::Cef;
        }
        if t.starts_with("LEEF:") {
            return SecurityEventFormat::Leef;
        }
    }
    if let Some(obj) = raw.as_object() {
        if obj.contains_key("class_uid")
            || obj.contains_key("category_uid")
            || obj.contains_key("severity_id")
        {
            return SecurityEventFormat::Ocsf;
        }
        // A UDM event names its type (`UdmNormalizer.isUdmEvent`), in either spelling.
        if udm_event_of(raw).is_some() {
            return SecurityEventFormat::Udm;
        }
        // A rule's detection, or an alert of Google SecOps' (`isGoogleSecOpsAlert`).
        if google_secops_alert_of(raw).is_some() {
            return SecurityEventFormat::GoogleSecOpsAlert;
        }
        // A scenario, the source it blames and its bucket's fields (#11158).
        if crowdsec_alert_of(raw).is_some() {
            return SecurityEventFormat::CrowdSec;
        }
        // NeuVector's webhook and syslog JSON (#11811).
        if neuvector_event_of(raw).is_some() {
            return SecurityEventFormat::NeuVector;
        }
        if let Some(line) = obj
            .get("raw")
            .or_else(|| obj.get("message"))
            .and_then(Value::as_str)
        {
            if line.trim().starts_with("CEF:") {
                return SecurityEventFormat::Cef;
            }
            if line.trim().starts_with("LEEF:") {
                return SecurityEventFormat::Leef;
            }
        }
    }
    SecurityEventFormat::Generic
}

fn parse_cef_extensions(ext: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut cur_key: Option<String> = None;
    let mut cur_val = String::new();
    for token in ext.split_whitespace() {
        if let Some((k, v)) = token.split_once('=') {
            if !k.is_empty()
                && k.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
            {
                if let Some(prev_k) = cur_key.take() {
                    map.insert(prev_k, cur_val.trim().to_string());
                    cur_val.clear();
                }
                cur_key = Some(k.to_string());
                cur_val.push_str(v);
                continue;
            }
        }
        if cur_key.is_some() {
            if !cur_val.is_empty() {
                cur_val.push(' ');
            }
            cur_val.push_str(token);
        }
    }
    if let Some(prev_k) = cur_key {
        map.insert(prev_k, cur_val.trim().to_string());
    }
    map
}

fn push_observable(obs: &mut Vec<String>, val: &str) {
    let trimmed = val.trim();
    if !trimmed.is_empty() && !obs.iter().any(|existing| existing == trimmed) {
        obs.push(trimmed.to_string());
    }
}

/// Normalizes one security event payload in any supported dialect (OCSF, UDM, CEF, LEEF,
/// CrowdSec, NeuVector, Generic JSON) into a complete ClickHouse `SecurityEventItemV1` row.
pub fn normalize_security_event(
    project_id: &str,
    primary_entity_id: &str,
    raw: &Value,
    explicit_format: Option<SecurityEventFormat>,
    retention_days: u32,
    now_ms: Option<i64>,
) -> NormalizedSecurityEvent {
    let arrived_ms = now_ms.unwrap_or_else(now_unix_ms);
    let arrived_secs = arrived_ms.div_euclid(1000);
    let retention_secs = arrived_secs + i64::from(retention_days.max(1)) * 86_400;

    let fmt = detect_format(raw, explicit_format);
    // Named CrowdSec's but no CrowdSec alert: read as any JSON is, so nothing a sender mislabels
    // is lost (`SecurityEventNormalizer.normalize`).
    let crowdsec_alert = if fmt == SecurityEventFormat::CrowdSec {
        crowdsec_alert_of(raw)
    } else {
        None
    };
    let fmt = if fmt == SecurityEventFormat::CrowdSec && crowdsec_alert.is_none() {
        SecurityEventFormat::Generic
    } else {
        fmt
    };
    // The same for NeuVector's.
    let neuvector_event = if fmt == SecurityEventFormat::NeuVector {
        neuvector_event_of(raw).and_then(|event| neuvector::normalize(&event))
    } else {
        None
    };
    let fmt = if fmt == SecurityEventFormat::NeuVector && neuvector_event.is_none() {
        SecurityEventFormat::Generic
    } else {
        fmt
    };
    let mut event_time_ms: Option<i64> = None;
    let mut event_uid = String::new();
    let mut category_uid = 0i32;
    let mut category_name = String::new();
    let mut class_uid = 0i32;
    let class_name;
    let mut activity_name = String::new();
    let mut severity_id = 1i32;
    let mut severity_name = "Informational".to_string();
    let mut status_name = "Unknown".to_string();
    let mut message = String::new();
    let mut vendor_name = String::new();
    let mut product_name = String::new();
    let mut rule_id = String::new();
    let mut rule_name = String::new();
    let mut mitre_tactics: Vec<String> = Vec::new();
    let mut mitre_techniques: Vec<String> = Vec::new();
    let mut principal_user = String::new();
    let mut principal_host = String::new();
    let mut principal_ip = String::new();
    let mut principal_process = String::new();
    let mut process_name = String::new();
    let mut process_path = String::new();
    let mut process_command_line = String::new();
    let mut parent_process_name = String::new();
    let mut parent_process_path = String::new();
    let mut parent_process_command_line = String::new();
    let mut target_user = String::new();
    let mut target_host = String::new();
    let mut target_ip = String::new();
    let mut target_port = 0i32;
    let mut target_resource = String::new();
    let mut observables: Vec<String> = Vec::new();
    let mut trace_id = String::new();
    let mut span_id = String::new();
    let mut session_id = String::new();
    let mut request_outcome = String::new();
    let mut attributes: BTreeMap<String, String> = BTreeMap::new();

    match fmt {
        SecurityEventFormat::Ocsf => {
            event_time_ms = parse_event_timestamp_ms(raw.get("time"))
                .or_else(|| parse_event_timestamp_ms(raw.get("time_dt")));
            event_uid = str_at(raw, &["metadata", "uid"])
                .or_else(|| str_at(raw, &["uid"]))
                .or_else(|| str_at(raw, &["eventUid"]))
                .unwrap_or("")
                .to_string();
            category_uid = i64_at(raw, &["category_uid"]).unwrap_or(0) as i32;
            category_name = str_at(raw, &["category_name"]).unwrap_or("").to_string();
            class_uid = i64_at(raw, &["class_uid"]).unwrap_or(0) as i32;
            class_name = str_at(raw, &["class_name"]).unwrap_or("").to_string();
            activity_name = str_at(raw, &["activity_name"]).unwrap_or("").to_string();
            let (sid, sname) =
                normalize_severity(i64_at(raw, &["severity_id"]), str_at(raw, &["severity"]));
            severity_id = sid;
            severity_name = sname;
            status_name = str_at(raw, &["status"]).unwrap_or("Unknown").to_string();
            message = str_at(raw, &["message"])
                .or_else(|| str_at(raw, &["finding_info", "title"]))
                .or_else(|| str_at(raw, &["finding", "title"]))
                .or_else(|| str_at(raw, &["title"]))
                .unwrap_or("")
                .to_string();
            vendor_name = str_at(raw, &["metadata", "product", "vendor_name"])
                .unwrap_or("")
                .to_string();
            product_name = str_at(raw, &["metadata", "product", "name"])
                .unwrap_or("")
                .to_string();
            rule_id = str_at(raw, &["finding_info", "uid"])
                .or_else(|| str_at(raw, &["analytic", "uid"]))
                .unwrap_or("")
                .to_string();
            rule_name = str_at(raw, &["finding_info", "title"])
                .or_else(|| str_at(raw, &["analytic", "name"]))
                .unwrap_or("")
                .to_string();
            principal_user = str_at(raw, &["actor", "user", "name"])
                .or_else(|| str_at(raw, &["actor", "user", "email_addr"]))
                .or_else(|| str_at(raw, &["user", "name"]))
                .or_else(|| str_at(raw, &["user", "email_addr"]))
                .unwrap_or("")
                .to_string();
            principal_host = str_at(raw, &["src_endpoint", "hostname"])
                .or_else(|| str_at(raw, &["device", "hostname"]))
                .unwrap_or("")
                .to_string();
            principal_ip = str_at(raw, &["src_endpoint", "ip"])
                .or_else(|| str_at(raw, &["device", "ip"]))
                .unwrap_or("")
                .to_string();
            principal_process = str_at(raw, &["actor", "process", "name"])
                .unwrap_or("")
                .to_string();
            process_name = str_at(raw, &["process", "name"]).unwrap_or("").to_string();
            process_path = str_at(raw, &["process", "file", "path"])
                .or_else(|| str_at(raw, &["process", "path"]))
                .unwrap_or("")
                .to_string();
            process_command_line = str_at(raw, &["process", "cmd_line"])
                .unwrap_or("")
                .to_string();
            parent_process_name = str_at(raw, &["process", "parent_process", "name"])
                .unwrap_or("")
                .to_string();
            parent_process_path = str_at(raw, &["process", "parent_process", "file", "path"])
                .unwrap_or("")
                .to_string();
            parent_process_command_line = str_at(raw, &["process", "parent_process", "cmd_line"])
                .unwrap_or("")
                .to_string();
            target_user = str_at(raw, &["target", "user", "name"])
                .or_else(|| str_at(raw, &["dst_endpoint", "user", "name"]))
                .unwrap_or("")
                .to_string();
            target_host = str_at(raw, &["dst_endpoint", "hostname"])
                .unwrap_or("")
                .to_string();
            target_ip = str_at(raw, &["dst_endpoint", "ip"])
                .unwrap_or("")
                .to_string();
            target_port = i64_at(raw, &["dst_endpoint", "port"]).unwrap_or(0) as i32;
            target_resource = str_at(raw, &["http_request", "url", "url_string"])
                .or_else(|| str_at(raw, &["resource", "name"]))
                .unwrap_or("")
                .to_string();
            if let Some(arr) = raw.get("observables").and_then(Value::as_array) {
                for item in arr {
                    if let Some(v) = item
                        .get("value")
                        .and_then(Value::as_str)
                        .or_else(|| item.as_str())
                    {
                        push_observable(&mut observables, v);
                    }
                }
            }
            if let Some(arr) = raw.get("attacks").and_then(Value::as_array) {
                for atk in arr {
                    if let Some(t) =
                        str_at(atk, &["tactic", "uid"]).or_else(|| str_at(atk, &["tactic", "name"]))
                    {
                        mitre_tactics.push(t.to_string());
                    }
                    if let Some(tech) = str_at(atk, &["technique", "uid"]) {
                        mitre_techniques.push(tech.to_string());
                    }
                }
            }
            flatten_attributes("", raw, &mut attributes, 0);
        }
        SecurityEventFormat::Udm | SecurityEventFormat::GoogleSecOpsAlert => {
            // Read as a Google SecOps connection reads it (`UdmNormalizer`,
            // `GoogleSecOpsAlertNormalizer`): a UDM event's class, its worst result's severity,
            // its process and target; a detection's rule and the events it matched.
            let event = secops_event_of(raw, fmt).unwrap_or_default();
            event_time_ms = (event.stored_time_range != StoredTimeRange::Anywhere)
                .then(|| event.time.timestamp_millis());
            event_uid = event.event_uid;
            category_uid = event.category_uid;
            category_name = event.category_name;
            class_uid = event.class_uid;
            class_name = event.class_name;
            activity_name = event.activity_name;
            severity_id = event.severity_id;
            severity_name = event.severity_name;
            status_name = event.status_name;
            message = event.message;
            vendor_name = event.vendor_name;
            product_name = event.product_name;
            rule_id = event.rule_id;
            rule_name = event.rule_name;
            mitre_tactics = event.mitre_tactics;
            mitre_techniques = event.mitre_techniques;
            principal_user = event.principal_user;
            principal_host = event.principal_host;
            principal_ip = event.principal_ip;
            principal_process = event.principal_process;
            process_name = event.process_name;
            process_path = event.process_path;
            process_command_line = event.process_command_line;
            parent_process_name = event.parent_process_name;
            parent_process_path = event.parent_process_path;
            parent_process_command_line = event.parent_process_command_line;
            target_user = event.target_user;
            target_host = event.target_host;
            target_ip = event.target_ip;
            target_port = event.target_port;
            target_resource = event.target_resource;
            observables = event.observables;
            trace_id = event.trace_id.unwrap_or_default();
            span_id = event.span_id.unwrap_or_default();
            session_id = event.session_id.unwrap_or_default();
            request_outcome = event.request_outcome.unwrap_or_default();
            attributes = event
                .attributes
                .into_iter()
                .map(|(key, value)| {
                    let text = value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_string);
                    (key, text)
                })
                .collect();
        }
        SecurityEventFormat::Cef => {
            let line = raw
                .as_str()
                .or_else(|| str_at(raw, &["raw"]))
                .or_else(|| str_at(raw, &["message"]))
                .unwrap_or("");
            let body = line.trim().strip_prefix("CEF:").unwrap_or(line.trim());
            let parts: Vec<&str> = body.splitn(8, '|').collect();
            if parts.len() >= 7 {
                vendor_name = parts[1].trim().to_string();
                product_name = parts[2].trim().to_string();
                rule_id = parts[4].trim().to_string();
                rule_name = parts[5].trim().to_string();
                let (sid, sname) = normalize_severity(None, Some(parts[6].trim()));
                severity_id = sid;
                severity_name = sname;
                message = parts[5].trim().to_string();
                if let Some(ext_str) = parts.get(7) {
                    let ext = parse_cef_extensions(ext_str);
                    if let Some(m) = ext.get("msg") {
                        message = m.clone();
                    }
                    if let Some(u) = ext.get("suser") {
                        principal_user = u.clone();
                    }
                    if let Some(h) = ext.get("shost") {
                        principal_host = h.clone();
                    }
                    if let Some(ip) = ext.get("src") {
                        principal_ip = ip.clone();
                    }
                    if let Some(u) = ext.get("duser") {
                        target_user = u.clone();
                    }
                    if let Some(h) = ext.get("dhost") {
                        target_host = h.clone();
                    }
                    if let Some(ip) = ext.get("dst") {
                        target_ip = ip.clone();
                    }
                    if let Some(p) = ext.get("dpt").and_then(|s| s.parse::<i32>().ok()) {
                        target_port = p;
                    }
                    if let Some(rt) = ext.get("rt") {
                        event_time_ms = parse_timestamp_str_ms(rt);
                    }
                    for (k, v) in ext {
                        attributes.insert(k, v);
                    }
                }
            }
            class_name = "CEF".to_string();
        }
        SecurityEventFormat::Leef => {
            let line = raw
                .as_str()
                .or_else(|| str_at(raw, &["raw"]))
                .or_else(|| str_at(raw, &["message"]))
                .unwrap_or("");
            let body = line.trim().strip_prefix("LEEF:").unwrap_or(line.trim());
            let parts: Vec<&str> = body.splitn(6, '|').collect();
            if parts.len() >= 5 {
                vendor_name = parts[1].trim().to_string();
                product_name = parts[2].trim().to_string();
                rule_id = parts[4].trim().to_string();
                rule_name = parts[4].trim().to_string();
                message = parts[4].trim().to_string();
                if let Some(kv_str) = parts.get(5) {
                    for pair in kv_str.split('\t') {
                        if let Some((k, v)) = pair.split_once('=') {
                            let key = k.trim();
                            let val = v.trim();
                            match key {
                                "usrName" => principal_user = val.to_string(),
                                "src" => principal_ip = val.to_string(),
                                "dst" => target_ip = val.to_string(),
                                "dstPort" => target_port = val.parse().unwrap_or(0),
                                "sev" => {
                                    let (sid, sname) = normalize_severity(None, Some(val));
                                    severity_id = sid;
                                    severity_name = sname;
                                }
                                "msg" => message = val.to_string(),
                                _ => {}
                            }
                            attributes.insert(key.to_string(), val.to_string());
                        }
                    }
                }
            }
            class_name = "LEEF".to_string();
        }
        SecurityEventFormat::CrowdSec => {
            // Read as a CrowdSec connection reads it (`CrowdSecNormalizer`): its scenario's
            // severity and MITRE techniques, what kind of alert it is, and its fields.
            let event = crowdsec_alert
                .as_ref()
                .map(crowdsec::normalize)
                .unwrap_or_default();
            event_time_ms = (event.stored_time_range != StoredTimeRange::Anywhere)
                .then(|| event.time.timestamp_millis());
            event_uid = event.event_uid;
            category_uid = event.category_uid;
            category_name = event.category_name;
            class_uid = event.class_uid;
            class_name = event.class_name;
            activity_name = event.activity_name;
            severity_id = event.severity_id;
            severity_name = event.severity_name;
            status_name = event.status_name;
            message = event.message;
            vendor_name = event.vendor_name;
            product_name = event.product_name;
            rule_id = event.rule_id;
            rule_name = event.rule_name;
            mitre_tactics = event.mitre_tactics;
            mitre_techniques = event.mitre_techniques;
            principal_ip = event.principal_ip;
            target_user = event.target_user;
            target_host = event.target_host;
            target_ip = event.target_ip;
            target_port = event.target_port;
            target_resource = event.target_resource;
            observables = event.observables;
            attributes = event
                .attributes
                .into_iter()
                .map(|(key, value)| {
                    let text = value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_string);
                    (key, text)
                })
                .collect();
        }
        SecurityEventFormat::NeuVector => {
            // Read as a NeuVector connection reads it (`NeuVectorNormalizer`).
            let event = neuvector_event.unwrap_or_default();
            event_time_ms = (event.stored_time_range != StoredTimeRange::Anywhere)
                .then(|| event.time.timestamp_millis());
            event_uid = event.event_uid;
            category_uid = event.category_uid;
            category_name = event.category_name;
            class_uid = event.class_uid;
            class_name = event.class_name;
            activity_name = event.activity_name;
            severity_id = event.severity_id;
            severity_name = event.severity_name;
            status_name = event.status_name;
            message = event.message;
            vendor_name = event.vendor_name;
            product_name = event.product_name;
            rule_id = event.rule_id;
            rule_name = event.rule_name;
            mitre_tactics = event.mitre_tactics;
            mitre_techniques = event.mitre_techniques;
            principal_user = event.principal_user;
            principal_host = event.principal_host;
            principal_ip = event.principal_ip;
            principal_process = event.principal_process;
            process_name = event.process_name;
            process_path = event.process_path;
            process_command_line = event.process_command_line;
            parent_process_name = event.parent_process_name;
            parent_process_path = event.parent_process_path;
            target_user = event.target_user;
            target_host = event.target_host;
            target_ip = event.target_ip;
            target_port = event.target_port;
            target_resource = event.target_resource;
            observables = event.observables;
            attributes = event
                .attributes
                .into_iter()
                .map(|(key, value)| {
                    let text = value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_string);
                    (key, text)
                })
                .collect();
        }
        SecurityEventFormat::Generic => {
            event_time_ms = parse_event_timestamp_ms(raw.get("time"))
                .or_else(|| parse_event_timestamp_ms(raw.get("timestamp")))
                .or_else(|| parse_event_timestamp_ms(raw.get("@timestamp")));
            event_uid = str_at(raw, &["eventUid"])
                .or_else(|| str_at(raw, &["event_uid"]))
                .or_else(|| str_at(raw, &["id"]))
                .unwrap_or("")
                .to_string();
            let (sid, sname) = normalize_severity(
                i64_at(raw, &["severityId"]).or_else(|| i64_at(raw, &["severity_id"])),
                str_at(raw, &["severityName"])
                    .or_else(|| str_at(raw, &["severity"]))
                    .or_else(|| str_at(raw, &["level"])),
            );
            severity_id = sid;
            severity_name = sname;
            status_name = str_at(raw, &["statusName"])
                .or_else(|| str_at(raw, &["status_name"]))
                .or_else(|| str_at(raw, &["status"]))
                .or_else(|| str_at(raw, &["outcome"]))
                .unwrap_or("Unknown")
                .to_string();
            activity_name = str_at(raw, &["activityName"])
                .or_else(|| str_at(raw, &["activity_name"]))
                .or_else(|| str_at(raw, &["activity"]))
                .or_else(|| str_at(raw, &["action"]))
                .unwrap_or("")
                .to_string();
            category_name = str_at(raw, &["categoryName"])
                .or_else(|| str_at(raw, &["category_name"]))
                .or_else(|| str_at(raw, &["category"]))
                .unwrap_or("")
                .to_string();
            message = str_at(raw, &["message"])
                .or_else(|| str_at(raw, &["msg"]))
                .or_else(|| str_at(raw, &["title"]))
                .unwrap_or("")
                .to_string();
            vendor_name = str_at(raw, &["vendorName"])
                .or_else(|| str_at(raw, &["vendor"]))
                .unwrap_or("")
                .to_string();
            product_name = str_at(raw, &["productName"])
                .or_else(|| str_at(raw, &["product"]))
                .unwrap_or("")
                .to_string();
            class_name = str_at(raw, &["className"])
                .or_else(|| str_at(raw, &["type"]))
                .unwrap_or("Security Event")
                .to_string();
            principal_user = str_at(raw, &["principalUser"])
                .or_else(|| str_at(raw, &["user"]))
                .or_else(|| str_at(raw, &["username"]))
                .unwrap_or("")
                .to_string();
            principal_host = str_at(raw, &["principalHost"])
                .or_else(|| str_at(raw, &["host"]))
                .or_else(|| str_at(raw, &["hostname"]))
                .unwrap_or("")
                .to_string();
            principal_ip = str_at(raw, &["principalIp"])
                .or_else(|| str_at(raw, &["src_ip"]))
                .or_else(|| str_at(raw, &["sourceIp"]))
                .or_else(|| str_at(raw, &["ip"]))
                .unwrap_or("")
                .to_string();
            target_user = str_at(raw, &["targetUser"]).unwrap_or("").to_string();
            target_host = str_at(raw, &["targetHost"]).unwrap_or("").to_string();
            target_ip = str_at(raw, &["targetIp"])
                .or_else(|| str_at(raw, &["dst_ip"]))
                .unwrap_or("")
                .to_string();
            target_port = i64_at(raw, &["targetPort"])
                .or_else(|| i64_at(raw, &["dst_port"]))
                .unwrap_or(0) as i32;
            rule_id = str_at(raw, &["ruleId"]).unwrap_or("").to_string();
            rule_name = str_at(raw, &["ruleName"]).unwrap_or("").to_string();
            process_command_line = str_at(raw, &["processCommandLine"])
                .or_else(|| str_at(raw, &["commandLine"]))
                .unwrap_or("")
                .to_string();
            trace_id = str_at(raw, &["traceId"]).unwrap_or("").to_string();
            span_id = str_at(raw, &["spanId"]).unwrap_or("").to_string();
            session_id = str_at(raw, &["sessionId"]).unwrap_or("").to_string();
            request_outcome = str_at(raw, &["requestOutcome"]).unwrap_or("").to_string();
            flatten_attributes("", raw, &mut attributes, 0);
        }
    }

    let final_time_ms = event_time_ms.unwrap_or(arrived_ms);
    if event_uid.is_empty() {
        let seed =
            format!("{project_id}|{final_time_ms}|{message}|{principal_ip}|{principal_user}|{raw}");
        event_uid = deterministic_uuid(&seed);
    }

    for v in [
        &principal_ip,
        &target_ip,
        &principal_user,
        &target_user,
        &principal_host,
        &target_host,
    ] {
        push_observable(&mut observables, v);
    }

    let id = deterministic_uuid(&format!("row|{project_id}|{event_uid}|{arrived_ms}"));
    NormalizedSecurityEvent {
        id,
        project_id: project_id.to_string(),
        primary_entity_id: primary_entity_id.to_string(),
        primary_entity_type: Some("Service".to_string()),
        time: format_clickhouse_datetime64_ms(final_time_ms),
        time_unix_ms: final_time_ms,
        event_uid,
        category_uid,
        category_name,
        class_uid,
        class_name,
        activity_name,
        severity_id,
        severity_name,
        status_name,
        message,
        vendor_name,
        product_name,
        rule_id,
        rule_name,
        mitre_tactics,
        mitre_techniques,
        principal_user,
        principal_host,
        principal_ip,
        principal_process,
        process_name,
        process_path,
        process_command_line,
        parent_process_name,
        parent_process_path,
        parent_process_command_line,
        target_user,
        target_host,
        target_ip,
        target_port,
        target_resource,
        observables,
        trace_id,
        span_id,
        session_id,
        request_outcome,
        attributes,
        retention_date: format_clickhouse_datetime_secs(retention_secs),
        created_at: format_clickhouse_datetime_secs(arrived_secs),
    }
}

/// Converts a map of attributes into a JSON value for debugging/testing.
pub fn attributes_to_json(attributes: &BTreeMap<String, String>) -> Value {
    let mut map = Map::new();
    for (k, v) in attributes {
        map.insert(k.clone(), Value::String(v.clone()));
    }
    Value::Object(map)
}

impl NormalizedSecurityEvent {
    /// The event as a connection keeps one before it is a row (`NormalizedSecurityEvent.ts`): what
    /// a product's alerts that the ingest reads its own way become when they are sent through
    /// their connection. `time_from_source` says its time is the record's own rather than when it
    /// arrived.
    pub fn to_normalized_event(&self, time_from_source: bool) -> NormalizedEvent {
        let said = |text: &str| (!text.is_empty()).then(|| text.to_string());
        NormalizedEvent {
            time: DateTime::from_timestamp_millis(self.time_unix_ms).unwrap_or_else(Utc::now),
            event_uid: self.event_uid.clone(),
            stored_time_range: if time_from_source {
                StoredTimeRange::Undefined
            } else {
                StoredTimeRange::Anywhere
            },
            category_uid: self.category_uid,
            category_name: self.category_name.clone(),
            class_uid: self.class_uid,
            class_name: self.class_name.clone(),
            activity_name: self.activity_name.clone(),
            severity_id: self.severity_id,
            severity_name: self.severity_name.clone(),
            status_name: self.status_name.clone(),
            message: self.message.clone(),
            vendor_name: self.vendor_name.clone(),
            product_name: self.product_name.clone(),
            rule_id: self.rule_id.clone(),
            rule_name: self.rule_name.clone(),
            mitre_tactics: self.mitre_tactics.clone(),
            mitre_techniques: self.mitre_techniques.clone(),
            principal_user: self.principal_user.clone(),
            principal_host: self.principal_host.clone(),
            principal_ip: self.principal_ip.clone(),
            principal_process: self.principal_process.clone(),
            process_name: self.process_name.clone(),
            process_path: self.process_path.clone(),
            process_command_line: self.process_command_line.clone(),
            parent_process_name: self.parent_process_name.clone(),
            parent_process_path: self.parent_process_path.clone(),
            parent_process_command_line: self.parent_process_command_line.clone(),
            target_user: self.target_user.clone(),
            target_host: self.target_host.clone(),
            target_ip: self.target_ip.clone(),
            target_port: self.target_port,
            target_resource: self.target_resource.clone(),
            observables: self.observables.clone(),
            attributes: self
                .attributes
                .iter()
                .map(|(key, value)| (key.clone(), Value::String(value.clone())))
                .collect(),
            trace_id: said(&self.trace_id),
            span_id: said(&self.span_id),
            session_id: said(&self.session_id),
            request_outcome: said(&self.request_outcome),
            ..NormalizedEvent::default()
        }
    }
}

/// One event a product sent through its connection, as the connection keeps it
/// (`SecurityEventNormalizer.normalize`, for `PushedConnectionAlerts`): a CrowdSec alert as
/// CrowdSec's normalizer reads it, anything else as the ingest reads it. `None` for what is no
/// event: no object, or an empty one.
pub fn normalize_connection_event(
    raw: &Value,
    explicit_format: Option<SecurityEventFormat>,
) -> Option<NormalizedEvent> {
    if raw.as_object().is_none_or(Map::is_empty) {
        return None;
    }
    match detect_format(raw, explicit_format) {
        SecurityEventFormat::CrowdSec => {
            if let Some(alert) = crowdsec_alert_of(raw) {
                return Some(crowdsec::normalize(&alert));
            }
        }
        SecurityEventFormat::NeuVector => {
            if let Some(event) =
                neuvector_event_of(raw).and_then(|event| neuvector::normalize(&event))
            {
                return Some(event);
            }
        }
        fmt @ (SecurityEventFormat::Udm | SecurityEventFormat::GoogleSecOpsAlert) => {
            if let Some(event) = secops_event_of(raw, fmt) {
                return Some(event);
            }
        }
        _ => {}
    }
    let arrived_ms = now_unix_ms();
    let row = normalize_security_event("", "", raw, explicit_format, 1, Some(arrived_ms));
    Some(row.to_normalized_event(row.time_unix_ms != arrived_ms))
}
