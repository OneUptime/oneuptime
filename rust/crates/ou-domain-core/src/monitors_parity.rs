//! Exact Node parity helpers for MonitorAPI, MonitorGroupAPI, MonitorTemplateAPI,
//! and MonitorTemplateChangeAPI (`#14075`, `#13942`, `#13889`).

use crate::state::{
    CoreStore, MonitorRecord, MonitorStatusRecord, MonitorStatusTimelineRow,
    MonitorTemplateChangeRecord, MonitorTemplateChangeSettings, MonitorTemplateRecord,
    ProbeNotifier,
};
use crate::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_db_pg::{
    find_table, CarryForward, CreateBy, DbError, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnUpdate, PgHookRegistry, PgService, UpdateBy,
};
use ou_tz::Tz;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::str::FromStr;
use std::sync::Arc;
use uuid::Uuid;

/// Default template fields synced when `fields` is omitted (Node omits `customFields` by default).
pub const DEFAULT_TEMPLATE_SYNC_FIELDS: &[&str] = &[
    "monitorSteps",
    "monitoringInterval",
    "minimumProbeAgreement",
    "labels",
];

/// All fields a template sync accepts.
pub const ALLOWED_TEMPLATE_SYNC_FIELDS: &[&str] = &[
    "monitorSteps",
    "monitoringInterval",
    "minimumProbeAgreement",
    "labels",
    "customFields",
];

/// Max lines returned in `MonitorTemplateChangeView` unless `?lines=all`.
pub const TEMPLATE_CHANGE_DEFAULT_LINES_LIMIT: usize = 200;

/// Refusal when syncing excluded fields from a template with no `monitorType`
/// (`TEMPLATE_WITHOUT_TYPE_REFUSAL`).
pub const TEMPLATE_WITHOUT_TYPE_REFUSAL: &str = "This monitor template has no monitor type, so its monitors cannot be synced. Create the template again with a monitor type.";

/// Refusal when saving `doNotSyncFields` on a template with no `monitorType`
/// (`SYNC_SETTINGS_WITHOUT_TYPE_REFUSAL`).
pub const SYNC_SETTINGS_WITHOUT_TYPE_REFUSAL: &str = "Template sync settings need the template's monitor type. Choose the monitor type first, then choose the sync settings again.";

/// Refusal when a protected template step cannot be matched to an existing monitor step.
pub const STEP_MATCH_FAILED_REFUSAL: &str = "Cannot preserve fields because a template step cannot be matched to an existing monitor step. Match step IDs, or use a single-step template with a single-step monitor.";

/// Refusal when a Website, API, or SSL Certificate template step has no URL (`DeviceUrlTarget.ts`).
pub const URL_TEMPLATE_NEEDS_URL: &str = "Every step of a Website, API or SSL Certificate template must check a URL. Add one to the template, then pick it again.";
/// Refusal when a Website, API, or SSL Certificate template URL is not `http://` or `https://`.
pub const URL_TEMPLATE_NEEDS_WEB_SCHEME: &str = "A Website, API or SSL Certificate template's URL must start with http:// or https:// for each device's address to be put in it. Change the template's URL, then pick it again.";
/// Refusal when a Website, API, or SSL Certificate template URL has no host.
pub const URL_TEMPLATE_NEEDS_HOST: &str = "Each device's address takes the place of the host in the template's URL, and this URL has none. Write one in, such as https://device/, then pick it again.";
/// Refusal when a Website, API, or SSL Certificate template URL host is a template variable.
pub const URL_TEMPLATE_HOST_IS_VARIABLE: &str = "This template's URL names its host with a variable, which is read when the check runs, so each device's address cannot take its place. Write a host into the URL, such as https://device/, then pick it again.";
/// Refusal when a Website, API, or SSL Certificate template URL port is not a valid number.
pub const URL_TEMPLATE_PORT_NOT_A_NUMBER: &str = "The port in this template's URL is not a number. Write the port each device answers on, such as https://device:8443/, then pick it again.";
/// Refusal when a device address cannot be used as a URL host.
pub const DEVICE_ADDRESS_NOT_A_URL_HOST: &str = "This device's address cannot be the host of a URL, so a Website, API or SSL Certificate monitor cannot check it.";

/// Monitor types whose device-provisioned monitors check a device address directly (`DeviceMonitorTemplateUtil.ts`).
pub const DEVICE_ADDRESS_MONITOR_TYPES: &[&str] = &["Ping", "IP", "Port", "NTP"];

/// Monitor types whose device-provisioned monitors check a URL hosted on the device (`DeviceMonitorTemplateUtil.ts`).
pub const DEVICE_URL_MONITOR_TYPES: &[&str] = &["Website", "API", "SSL Certificate"];

/// Returns `true` for Ping, IP, Port, and NTP monitors.
pub fn is_device_address_monitor_type(monitor_type: &str) -> bool {
    DEVICE_ADDRESS_MONITOR_TYPES.contains(&monitor_type.trim())
}

/// Returns `true` for Website, API, and SSL Certificate monitors.
pub fn is_device_url_monitor_type(monitor_type: &str) -> bool {
    DEVICE_URL_MONITOR_TYPES.contains(&monitor_type.trim())
}

/// Returns `true` for any target monitor type provisioned per network device
/// (`DEVICE_TARGET_MONITOR_TYPES` in `DeviceMonitorTemplateUtil.ts`).
pub fn is_device_target_monitor_type(monitor_type: &str) -> bool {
    is_device_address_monitor_type(monitor_type) || is_device_url_monitor_type(monitor_type)
}

const ALL_MONITOR_TYPES_WITH_SYNC_FIELDS: &[&str] = &[
    "Website",
    "API",
    "Ping",
    "IP",
    "Port",
    "SSL Certificate",
    "NTP",
    "Synthetic Monitor",
    "Custom JavaScript Code",
    "DNS",
    "Domain",
    "DNSSEC",
    "SQL Query",
    "Database",
    "External Status Page",
    "Probe Status",
    "Kubernetes",
    "Docker",
    "Host",
    "Podman",
    "Proxmox",
    "OpenStack",
    "XCP-ng",
    "Docker Swarm",
    "Ceph",
    "Storage Array",
    "IoT Device",
    "Logs",
    "Security Events",
    "Traces",
    "AI / LLM",
    "Metrics",
    "Exceptions",
    "Profiles",
];

/// Validated recommendation coverage question.
#[derive(Debug, Clone)]
pub struct RecommendationQuestion {
    pub key: String,
    pub monitor_type: String,
    pub fingerprints: Vec<String>,
}

/// Validates `{ questions: [...] }` for `POST /monitor/recommendation-coverage`
/// with Node's exact 400 error messages (`MonitorRecommendationCoverageQuestions.ts`).
pub fn parse_recommendation_questions(
    payload: &Map<String, Value>,
) -> Result<Vec<RecommendationQuestion>, DomainError> {
    let Some(raw_questions) = payload.get("questions").and_then(Value::as_array) else {
        return Err(DomainError::BadData(
            "Send questions as a list of the recommendations you are asking about.".to_string(),
        ));
    };
    if raw_questions.len() > 500 {
        return Err(DomainError::BadData(
            "Ask about at most 500 recommendations at once.".to_string(),
        ));
    }

    let mut out = Vec::with_capacity(raw_questions.len());
    for item in raw_questions {
        let Some(obj) = item.as_object() else {
            return Err(DomainError::BadData(
                "Each recommendation asked about needs a key of at most 512 characters."
                    .to_string(),
            ));
        };
        let key = obj
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 512)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Each recommendation asked about needs a key of at most 512 characters."
                        .to_string(),
                )
            })?
            .to_string();

        let monitor_type = obj
            .get("monitorType")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                DomainError::BadData(
                    "Each recommendation asked about needs the type of monitor that would cover it."
                        .to_string(),
                )
            })?
            .to_string();

        let Some(fps_raw) = obj.get("fingerprints").and_then(Value::as_array) else {
            return Err(DomainError::BadData(
                "Each recommendation asked about needs between 1 and 10 fingerprints, as MonitorRecommendationUtil writes them."
                    .to_string(),
            ));
        };
        if fps_raw.is_empty() || fps_raw.len() > 10 {
            return Err(DomainError::BadData(
                "Each recommendation asked about needs between 1 and 10 fingerprints, as MonitorRecommendationUtil writes them."
                    .to_string(),
            ));
        }

        let mut fingerprints = Vec::with_capacity(fps_raw.len());
        for fp_val in fps_raw {
            let Some(fp_str) = fp_val.as_str() else {
                return Err(DomainError::BadData(
                    "Each recommendation asked about needs between 1 and 10 fingerprints, as MonitorRecommendationUtil writes them."
                        .to_string(),
                ));
            };
            if fp_str.is_empty() || fp_str.len() > 20_000 {
                return Err(DomainError::BadData(
                    "Each recommendation asked about needs between 1 and 10 fingerprints, as MonitorRecommendationUtil writes them."
                        .to_string(),
                ));
            }
            let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(fp_str) else {
                return Err(DomainError::BadData(
                    "Each recommendation asked about needs between 1 and 10 fingerprints, as MonitorRecommendationUtil writes them."
                        .to_string(),
                ));
            };
            if arr.len() != 8 {
                return Err(DomainError::BadData(
                    "Each recommendation asked about needs between 1 and 10 fingerprints, as MonitorRecommendationUtil writes them."
                        .to_string(),
                ));
            }
            fingerprints.push(fp_str.to_string());
        }

        out.push(RecommendationQuestion {
            key,
            monitor_type,
            fingerprints,
        });
    }
    Ok(out)
}

/// Extracts non-empty search tokens from an 8-element recommendation fingerprint JSON array.
fn fingerprint_tokens(fp: &str) -> Vec<String> {
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(fp) else {
        return Vec::new();
    };
    let mut tokens = Vec::new();
    for elem in arr {
        collect_tokens(&elem, &mut tokens);
    }
    tokens
}

fn collect_tokens(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => {
            let t = s.trim();
            if !t.is_empty() {
                out.push(t.to_ascii_lowercase());
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_tokens(item, out);
            }
        }
        Value::Object(map) => {
            for val in map.values() {
                collect_tokens(val, out);
            }
        }
        _ => {}
    }
}

/// Evaluates which recommendation questions are covered by `monitors` (already caller-scoped
/// and sorted `name ASC, id ASC`), returning `{ key -> monitorId }`.
pub fn compute_recommendation_coverage(
    questions: &[RecommendationQuestion],
    monitors: &[MonitorRecord],
) -> Map<String, Value> {
    let mut sorted: Vec<&MonitorRecord> = monitors.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));

    let monitor_haystacks: Vec<(&MonitorRecord, String)> = sorted
        .into_iter()
        .map(|m| {
            let steps_str = m
                .monitor_steps
                .as_ref()
                .map(|v| v.to_string().to_ascii_lowercase())
                .unwrap_or_default();
            (m, steps_str)
        })
        .collect();

    let mut covered = Map::new();
    for q in questions {
        for (mon, haystack) in &monitor_haystacks {
            if !mon.monitor_type.eq_ignore_ascii_case(&q.monitor_type) {
                continue;
            }
            if haystack.is_empty() {
                continue;
            }
            let matched = q.fingerprints.iter().any(|fp| {
                let tokens = fingerprint_tokens(fp);
                !tokens.is_empty() && tokens.iter().all(|tok| haystack.contains(tok))
            });
            if matched {
                covered.insert(q.key.clone(), Value::String(mon.id.clone()));
                break;
            }
        }
    }
    covered
}

/// Parses an IANA time zone name (defaulting to `"UTC"` when absent/blank),
/// matching Node's `MonitorUptimeSummaryUtil.parseTimezone`.
pub fn parse_iana_timezone(raw: Option<&str>) -> Result<(Tz, String), DomainError> {
    let trimmed = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("UTC");
    let tz = Tz::from_str(trimmed).map_err(|_| {
        DomainError::BadData(
            "timezone must be an IANA time zone name, for example Europe/London.".to_string(),
        )
    })?;
    Ok((tz, tz.name().to_string()))
}

fn iso_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

/// Computes per-status durations and monitoring-off seconds inside `[win_start, win_end)`.
fn tally_window(
    rows: &[MonitorStatusTimelineRow],
    win_start: i64,
    win_end: i64,
) -> (f64, f64, BTreeMap<String, f64>) {
    if win_end <= win_start {
        return (0.0, 0.0, BTreeMap::new());
    }
    let mut covered_ms = 0i64;
    let mut off_ms = 0i64;
    let mut by_status_ms: BTreeMap<String, i64> = BTreeMap::new();

    for row in rows {
        let s = row.starts_at_ms.max(win_start);
        let e = row.ends_at_ms.unwrap_or(win_end).min(win_end);
        if e <= s {
            continue;
        }
        let dur = e - s;
        if row.is_monitoring_off {
            off_ms = off_ms.saturating_add(dur);
        } else {
            covered_ms = covered_ms.saturating_add(dur);
            *by_status_ms
                .entry(row.monitor_status_id.clone())
                .or_insert(0) += dur;
        }
    }

    let covered_secs = (covered_ms as f64) / 1000.0;
    let off_secs = (off_ms as f64) / 1000.0;
    let by_status_secs = by_status_ms
        .into_iter()
        .map(|(k, v)| (k, (v as f64) / 1000.0))
        .collect();
    (covered_secs, off_secs, by_status_secs)
}

fn status_durations_json(by_status: &BTreeMap<String, f64>) -> Value {
    Value::Array(
        by_status
            .iter()
            .map(|(id, secs)| {
                json!({
                    "monitorStatusId": id,
                    "seconds": secs,
                })
            })
            .collect(),
    )
}

/// Computes Node's 90-day daily buckets in `tz` ending at `now_ms`.
fn daily_buckets_in_tz(tz: Tz, now_ms: i64) -> Vec<(i64, i64)> {
    let now_utc = DateTime::<Utc>::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
    let now_local = now_utc.with_timezone(&tz);
    let today = now_local.date_naive();
    let start_day = today - Duration::days(89);

    let mut out = Vec::with_capacity(90);
    for offset in 0..90 {
        let day = start_day + Duration::days(offset);
        let next_day = day + Duration::days(1);
        let Some(start_naive) = day.and_hms_opt(0, 0, 0) else {
            continue;
        };
        let Some(end_naive) = next_day.and_hms_opt(0, 0, 0) else {
            continue;
        };
        let start_ms = tz
            .from_local_datetime(&start_naive)
            .earliest()
            .map(|dt| dt.timestamp_millis())
            .unwrap_or(now_ms);
        let end_ms = tz
            .from_local_datetime(&end_naive)
            .earliest()
            .map(|dt| dt.timestamp_millis())
            .unwrap_or(now_ms)
            .min(now_ms)
            .max(start_ms);
        out.push((start_ms, end_ms));
    }
    out
}

/// Builds Node's `MonitorUptimeSummary` JSON (`GET /monitor/uptime-summary/:monitorId`).
pub fn build_monitor_uptime_summary(
    monitor_id: &str,
    tz: Tz,
    tz_name: &str,
    now_ms: i64,
    rows: &[MonitorStatusTimelineRow],
    statuses: &[MonitorStatusRecord],
) -> Value {
    let bucket_ranges = daily_buckets_in_tz(tz, now_ms);
    let start_date_ms = bucket_ranges
        .first()
        .map(|(s, _)| *s)
        .unwrap_or_else(|| now_ms - 90 * 86_400_000);
    let end_date_ms = now_ms;

    let mut buckets = Vec::with_capacity(bucket_ranges.len());
    for (bs, be) in &bucket_ranges {
        let day_secs = ((*be - *bs) as f64) / 1000.0;
        let (covered, off, by_status) = tally_window(rows, *bs, *be);
        let mut obj = Map::new();
        obj.insert("bucketStart".to_string(), Value::String(iso_ms(*bs)));
        obj.insert("bucketEnd".to_string(), Value::String(iso_ms(*be)));
        obj.insert("daySeconds".to_string(), json!(day_secs));
        obj.insert("coveredSeconds".to_string(), json!(covered));
        obj.insert(
            "statusDurations".to_string(),
            status_durations_json(&by_status),
        );
        if off > 0.0 {
            obj.insert("monitoringOffSeconds".to_string(), json!(off));
        }
        buckets.push(Value::Object(obj));
    }

    let window_specs = [
        ("24h", 24 * 3_600_000i64),
        ("7d", 7 * 86_400_000i64),
        ("30d", 30 * 86_400_000i64),
        ("90d", 90 * 86_400_000i64),
    ];
    let mut windows = Vec::with_capacity(4);
    for (key, span_ms) in window_specs {
        let ws = now_ms.saturating_sub(span_ms);
        let (covered, _, by_status) = tally_window(rows, ws, now_ms);
        windows.push(json!({
            "key": key,
            "startDate": iso_ms(ws),
            "endDate": iso_ms(now_ms),
            "windowSeconds": (span_ms as f64) / 1000.0,
            "coveredSeconds": covered,
            "statusDurations": status_durations_json(&by_status),
        }));
    }

    let earliest_start = rows.iter().map(|r| r.starts_at_ms).min();
    let is_complete = earliest_start.is_some_and(|first| first <= start_date_ms);
    let complete_from = earliest_start.map(iso_ms);

    let statuses_json: Vec<Value> = statuses
        .iter()
        .map(|s| {
            json!({
                "id": s.id,
                "name": s.name,
                "color": s.color,
                "isOperationalState": s.is_operational_state,
                "isOfflineState": s.is_offline_state,
                "priority": s.priority,
            })
        })
        .collect();

    json!({
        "monitorId": monitor_id,
        "timezone": tz_name,
        "generatedAt": iso_ms(now_ms),
        "startDate": iso_ms(start_date_ms),
        "endDate": iso_ms(end_date_ms),
        "buckets": buckets,
        "windows": windows,
        "isComplete": is_complete,
        "completeFrom": complete_from,
        "statuses": statuses_json,
    })
}

/// Builds Node's `MonitorGroupUptimeSummary` JSON (`GET /monitor-group/uptime-summary/:monitorGroupId`).
pub fn build_group_uptime_summary(
    group_id: &str,
    tz: Tz,
    tz_name: &str,
    now_ms: i64,
    per_monitor_rows: &[Vec<MonitorStatusTimelineRow>],
    operational_status_ids: &HashSet<String>,
) -> Value {
    let bucket_ranges = daily_buckets_in_tz(tz, now_ms);
    let start_date_ms = bucket_ranges
        .first()
        .map(|(s, _)| *s)
        .unwrap_or_else(|| now_ms - 90 * 86_400_000);
    let end_date_ms = now_ms;

    let mut total_covered = 0.0f64;
    let mut total_downtime = 0.0f64;
    let mut buckets = Vec::with_capacity(bucket_ranges.len());

    for (bs, be) in &bucket_ranges {
        let day_secs = ((*be - *bs) as f64) / 1000.0;
        let mut covered = 0.0f64;
        let mut downtime = 0.0f64;
        for rows in per_monitor_rows {
            let (c, _, by_status) = tally_window(rows, *bs, *be);
            covered += c;
            for (sid, secs) in by_status {
                let is_op = rows
                    .iter()
                    .find(|r| r.monitor_status_id.eq_ignore_ascii_case(&sid))
                    .map(|r| r.is_operational)
                    .unwrap_or_else(|| operational_status_ids.contains(&sid.to_ascii_lowercase()));
                if !is_op {
                    downtime += secs;
                }
            }
        }
        total_covered += covered;
        total_downtime += downtime;
        buckets.push(json!({
            "bucketStart": iso_ms(*bs),
            "bucketEnd": iso_ms(*be),
            "daySeconds": day_secs,
            "coveredSeconds": covered,
            "downtimeSeconds": downtime,
        }));
    }

    json!({
        "monitorGroupId": group_id,
        "timezone": tz_name,
        "generatedAt": iso_ms(now_ms),
        "startDate": iso_ms(start_date_ms),
        "endDate": iso_ms(end_date_ms),
        "buckets": buckets,
        "coveredSeconds": total_covered,
        "downtimeSeconds": total_downtime,
    })
}

/// Validates `{ fields?: string[] }` on template sync routes with Node's exact 400 messages.
pub fn parse_template_sync_fields(
    payload: &Map<String, Value>,
) -> Result<Vec<String>, DomainError> {
    let Some(raw) = payload.get("fields") else {
        return Ok(DEFAULT_TEMPLATE_SYNC_FIELDS
            .iter()
            .map(|s| (*s).to_string())
            .collect());
    };
    if raw.is_null() {
        return Ok(DEFAULT_TEMPLATE_SYNC_FIELDS
            .iter()
            .map(|s| (*s).to_string())
            .collect());
    }
    let Some(arr) = raw.as_array() else {
        return Err(DomainError::BadData(
            r#"The sync did not run: "fields" must be a list of setting names, such as ["monitorDestination"]. Send it as a list, or leave it out to sync every setting."#
                .to_string(),
        ));
    };
    if arr.is_empty() {
        return Ok(DEFAULT_TEMPLATE_SYNC_FIELDS
            .iter()
            .map(|s| (*s).to_string())
            .collect());
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(name) = item.as_str() else {
            return Err(DomainError::BadData(
                r#"The sync did not run: "fields" must be a list of setting names, such as ["monitorDestination"]. Send it as a list, or leave it out to sync every setting."#
                    .to_string(),
            ));
        };
        if !ALLOWED_TEMPLATE_SYNC_FIELDS.contains(&name) {
            return Err(DomainError::BadData(format!(
                r#"A monitor template cannot sync "{name}". Choose from the template sync settings the template offers, then save again."#
            )));
        }
        out.push(name.to_string());
    }
    Ok(out)
}

/// Truncates an echoed invalid value to 80 characters matching `RefusedValue.ts`.
fn refused_value(text: &str) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(80).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

/// Unwraps a `{ value: { ... } }` or `{ data: { ... } }` envelope, or returns the object itself.
fn unwrap_step_container(val: &Value) -> Option<&Map<String, Value>> {
    let obj = val.as_object()?;
    if let Some(inner) = obj.get("value").and_then(Value::as_object) {
        Some(inner)
    } else if let Some(inner) = obj.get("data").and_then(Value::as_object) {
        Some(inner)
    } else {
        Some(obj)
    }
}

/// Mutably unwraps a `{ value: { ... } }` or `{ data: { ... } }` envelope, or returns the object.
fn unwrap_step_container_mut(val: &mut Value) -> Option<&mut Map<String, Value>> {
    let obj = val.as_object_mut()?;
    if obj.get("value").is_some_and(Value::is_object) {
        obj.get_mut("value").and_then(Value::as_object_mut)
    } else if obj.get("data").is_some_and(Value::is_object) {
        obj.get_mut("data").and_then(Value::as_object_mut)
    } else {
        Some(obj)
    }
}

fn step_id(step: &Value) -> Option<&str> {
    unwrap_step_container(step)?
        .get("id")
        .and_then(Value::as_str)
}

/// Returns every supported `doNotSyncFields` key for `monitor_type`
/// (exact port of `MonitorTemplateSyncFieldUtil.getFields`).
pub fn allowed_sync_fields_for_monitor_type(monitor_type: &str) -> Vec<&'static str> {
    let mut fields = Vec::new();

    if matches!(
        monitor_type,
        "Website" | "API" | "Ping" | "IP" | "Port" | "SSL Certificate" | "NTP"
    ) {
        fields.extend(["monitorDestination", "requestTimeoutInMs", "retryCount"]);
    }

    if monitor_type == "API" {
        fields.extend(["requestHeaders", "requestType", "requestBody"]);
    }

    if matches!(monitor_type, "Website" | "API") {
        fields.extend([
            "doNotFollowRedirects",
            "allowSelfSignedCertificates",
            "tlsClientAuthentication",
        ]);
    }

    if matches!(monitor_type, "Port" | "NTP") {
        fields.push("monitorDestinationPort");
    }

    if matches!(monitor_type, "Synthetic Monitor" | "Custom JavaScript Code") {
        fields.push("customCode");
    }

    if monitor_type == "Synthetic Monitor" {
        fields.extend(["browserTypes", "screenSizeTypes", "retryCountOnError"]);
    }

    match monitor_type {
        "DNS" => fields.extend([
            "dnsMonitor.queryName",
            "dnsMonitor.recordType",
            "dnsMonitor.resolver",
            "dnsMonitor.timeout",
            "dnsMonitor.retries",
        ]),
        "Domain" => fields.extend([
            "domainMonitor.domainName",
            "domainMonitor.lookupMethod",
            "domainMonitor.timeout",
            "domainMonitor.retries",
        ]),
        "DNSSEC" => fields.extend([
            "dnssecMonitor.domainName",
            "dnssecMonitor.resolvers",
            "dnssecMonitor.checkNameserverConsistency",
            "dnssecMonitor.signatureExpiryWarningDays",
            "dnssecMonitor.timeout",
            "dnssecMonitor.retries",
        ]),
        "SQL Query" => fields.extend([
            "sqlMonitor.connection",
            "sqlMonitor.connectionTimeoutInMs",
            "sqlMonitor.statementTimeoutInMs",
            "sqlMonitor.query",
            "sqlMonitor.maxRows",
        ]),
        "Database" => fields.extend([
            "databaseMonitor.connection",
            "databaseMonitor.connectionTimeoutInMs",
            "databaseMonitor.statementTimeoutInMs",
            "databaseMonitor.enabledMetricGroups",
        ]),
        "External Status Page" => fields.extend([
            "externalStatusPageMonitor.statusPageUrl",
            "externalStatusPageMonitor.provider",
            "externalStatusPageMonitor.components",
            "externalStatusPageMonitor.timeout",
            "externalStatusPageMonitor.retries",
        ]),
        "Probe Status" => fields.push("probeStatusMonitor.probeIds"),
        "Kubernetes" => fields.extend([
            "kubernetesMonitor.clusterIdentifier",
            "kubernetesMonitor.resources",
            "kubernetesMonitor.metricViewConfig",
            "kubernetesMonitor.rollingTime",
        ]),
        "Docker" => fields.extend([
            "dockerMonitor.hostIdentifier",
            "dockerMonitor.containerFilters",
            "dockerMonitor.metricViewConfig",
            "dockerMonitor.rollingTime",
        ]),
        "Host" => fields.extend([
            "hostMonitor.hostIdentifier",
            "hostMonitor.metricViewConfig",
            "hostMonitor.rollingTime",
        ]),
        "Podman" => fields.extend([
            "podmanMonitor.hostIdentifier",
            "podmanMonitor.containerFilters",
            "podmanMonitor.metricViewConfig",
            "podmanMonitor.rollingTime",
        ]),
        "Proxmox" => fields.extend([
            "proxmoxMonitor.clusterIdentifier",
            "proxmoxMonitor.resourceFilters",
            "proxmoxMonitor.metricViewConfig",
            "proxmoxMonitor.rollingTime",
        ]),
        "OpenStack" => fields.extend([
            "openstackMonitor.cloudIdentifier",
            "openstackMonitor.resourceFilters",
            "openstackMonitor.metricViewConfig",
            "openstackMonitor.rollingTime",
        ]),
        "XCP-ng" => fields.extend([
            "xcpNgMonitor.poolIdentifier",
            "xcpNgMonitor.resourceFilters",
            "xcpNgMonitor.metricViewConfig",
            "xcpNgMonitor.rollingTime",
        ]),
        "Docker Swarm" => fields.extend([
            "dockerSwarmMonitor.clusterIdentifier",
            "dockerSwarmMonitor.resourceFilters",
            "dockerSwarmMonitor.metricViewConfig",
            "dockerSwarmMonitor.rollingTime",
        ]),
        "Ceph" => fields.extend([
            "cephMonitor.clusterIdentifier",
            "cephMonitor.resourceFilters",
            "cephMonitor.metricViewConfig",
            "cephMonitor.rollingTime",
        ]),
        "Storage Array" => fields.extend([
            "storageArrayMonitor.arrayIdentifier",
            "storageArrayMonitor.resourceFilters",
            "storageArrayMonitor.metricViewConfig",
            "storageArrayMonitor.rollingTime",
        ]),
        "IoT Device" => fields.extend([
            "iotMonitor.fleetIdentifier",
            "iotMonitor.resourceFilters",
            "iotMonitor.metricViewConfig",
            "iotMonitor.rollingTime",
        ]),
        "Logs" => fields.push("logMonitor"),
        "Security Events" => fields.push("securityEventsMonitor"),
        "Traces" => fields.push("traceMonitor"),
        "AI / LLM" => fields.push("llmMonitor"),
        "Metrics" => fields.push("metricMonitor"),
        "Exceptions" => fields.push("exceptionMonitor"),
        "Profiles" => fields.push("profileMonitor"),
        _ => {}
    }

    fields
}

/// Validates and deduplicates a step's `doNotSyncFields` array (`MonitorTemplateSyncFieldUtil.parse`).
pub fn parse_do_not_sync_fields(
    value: Option<&Value>,
    monitor_type: Option<&str>,
) -> Result<Option<Vec<String>>, DomainError> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let Some(items) = raw.as_array() else {
        return Err(DomainError::BadData(
            "Do not sync fields must be an array of supported field names.".to_string(),
        ));
    };

    let mut allowed: HashSet<&'static str> = HashSet::new();
    match monitor_type {
        Some(mt) => {
            allowed.extend(allowed_sync_fields_for_monitor_type(mt));
        }
        None => {
            for mt in ALL_MONITOR_TYPES_WITH_SYNC_FIELDS {
                allowed.extend(allowed_sync_fields_for_monitor_type(mt));
            }
        }
    }

    let mut out = Vec::with_capacity(items.len());
    let mut seen = HashSet::with_capacity(items.len());
    for item in items {
        let Some(path) = item.as_str() else {
            return Err(DomainError::BadData(
                "Do not sync fields must be an array of supported field names.".to_string(),
            ));
        };
        if !allowed.contains(path) {
            return Err(DomainError::BadData(format!(
                "Unsupported do not sync field: {}.",
                refused_value(path)
            )));
        }
        if seen.insert(path) {
            out.push(path.to_string());
        }
    }
    Ok(Some(out))
}

/// Expands a validated sync field key into the exact step property paths it protects
/// (`MonitorTemplateSyncFieldUtil.getPaths`).
pub fn get_sync_field_paths(field: &str) -> Result<Vec<String>, DomainError> {
    let probe = Value::Array(vec![Value::String(field.to_string())]);
    parse_do_not_sync_fields(Some(&probe), None)?;

    match field {
        "requestBody" => Ok(vec![
            "requestBody".to_string(),
            "requestBodyFormat".to_string(),
        ]),
        "tlsClientAuthentication" => Ok(vec![
            "tlsClientCertificate".to_string(),
            "tlsClientKey".to_string(),
            "tlsClientKeyPassphrase".to_string(),
        ]),
        "dnsMonitor.resolver" => Ok(vec![
            "dnsMonitor.hostname".to_string(),
            "dnsMonitor.port".to_string(),
        ]),
        "sqlMonitor.connection" | "databaseMonitor.connection" => {
            let prefix = field.split('.').next().unwrap_or(field);
            Ok([
                "databaseType",
                "host",
                "port",
                "databaseName",
                "username",
                "password",
                "useWindowsIntegratedAuthentication",
                "useSsl",
                "rejectUnauthorizedSsl",
            ]
            .iter()
            .map(|key| format!("{prefix}.{key}"))
            .collect())
        }
        "externalStatusPageMonitor.components" => Ok(vec![
            "externalStatusPageMonitor.componentGroupName".to_string(),
            "externalStatusPageMonitor.componentNames".to_string(),
            "externalStatusPageMonitor.componentName".to_string(),
        ]),
        "kubernetesMonitor.resources" => Ok(vec![
            "kubernetesMonitor.resourceScope".to_string(),
            "kubernetesMonitor.resourceFilters".to_string(),
        ]),
        "storageArrayMonitor.arrayIdentifier" => Ok(vec![
            "storageArrayMonitor.arrayIdentifier".to_string(),
            "storageArrayMonitor.storageSystem".to_string(),
        ]),
        _ => Ok(vec![field.to_string()]),
    }
}

/// Returns whether any step inside `steps` configures one or more `doNotSyncFields`
/// (`MonitorTemplateSyncUtil.hasExcludedFields`).
pub fn has_excluded_sync_fields(steps: Option<&Value>) -> Result<bool, DomainError> {
    let Some(container) = steps.and_then(unwrap_step_container) else {
        return Ok(false);
    };
    let Some(arr) = container
        .get("monitorStepsInstanceArray")
        .and_then(Value::as_array)
    else {
        return Ok(false);
    };
    for step in arr {
        let Some(step_data) = unwrap_step_container(step) else {
            continue;
        };
        if let Some(fields) = parse_do_not_sync_fields(step_data.get("doNotSyncFields"), None)? {
            if !fields.is_empty() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Validates every step's `doNotSyncFields` in `steps` against `monitor_type`
/// (`MonitorTemplateService.validateSyncFields`).
pub fn validate_monitor_steps_sync_fields(
    steps: Option<&Value>,
    monitor_type: Option<&str>,
) -> Result<(), DomainError> {
    let Some(container) = steps.and_then(unwrap_step_container) else {
        return Ok(());
    };
    let Some(arr) = container
        .get("monitorStepsInstanceArray")
        .and_then(Value::as_array)
    else {
        return Ok(());
    };
    let effective_type = monitor_type.map(str::trim).filter(|s| !s.is_empty());
    for step in arr {
        let Some(step_data) = unwrap_step_container(step) else {
            continue;
        };
        let fields = parse_do_not_sync_fields(step_data.get("doNotSyncFields"), effective_type)?;
        if fields.as_ref().is_some_and(|list| !list.is_empty()) && effective_type.is_none() {
            return Err(DomainError::BadData(
                SYNC_SETTINGS_WITHOUT_TYPE_REFUSAL.to_string(),
            ));
        }
    }
    Ok(())
}

fn preserve_path(target: &mut Map<String, Value>, source: &Map<String, Value>, path: &[&str]) {
    let Some(&key) = path.first() else {
        return;
    };
    if path.len() == 1 {
        if let Some(val) = source.get(key) {
            target.insert(key.to_string(), val.clone());
        } else {
            target.remove(key);
        }
        return;
    }

    let source_child = source.get(key).and_then(Value::as_object);
    let target_is_object = target.get(key).is_some_and(Value::is_object);
    if !target_is_object {
        if source_child.is_none() {
            return;
        }
        target.insert(key.to_string(), Value::Object(Map::new()));
    }

    let empty = Map::new();
    let src_map = source_child.unwrap_or(&empty);
    if let Some(target_child) = target.get_mut(key).and_then(Value::as_object_mut) {
        preserve_path(target_child, src_map, &path[1..]);
    }
}

/// Builds synced `monitorSteps` from `template_monitor_steps`, preserving every field path
/// listed in each step's `doNotSyncFields` from the matching step of `current_monitor_steps`
/// (`MonitorTemplateSyncUtil.buildSyncedMonitorSteps`).
pub fn build_synced_monitor_steps(
    template_monitor_steps: Option<&Value>,
    current_monitor_steps: Option<&Value>,
    monitor_type: &str,
) -> Result<Value, DomainError> {
    let Some(template_val) = template_monitor_steps else {
        return Err(DomainError::BadData(
            "Monitor template steps are required to sync criteria.".to_string(),
        ));
    };
    let Some(template_container) = unwrap_step_container(template_val) else {
        return Err(DomainError::BadData(
            "Monitor template steps are required to sync criteria.".to_string(),
        ));
    };
    let Some(template_steps) = template_container
        .get("monitorStepsInstanceArray")
        .and_then(Value::as_array)
    else {
        return Err(DomainError::BadData(
            "Monitor template steps are required to sync criteria.".to_string(),
        ));
    };

    let empty_current: Vec<Value> = Vec::new();
    let current_steps: &[Value] = current_monitor_steps
        .and_then(unwrap_step_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .map_or(&empty_current, Vec::as_slice);

    let mut result = template_val.clone();
    let Some(result_steps) = unwrap_step_container_mut(&mut result)
        .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    else {
        return Err(DomainError::BadData(
            "Monitor template steps are required to sync criteria.".to_string(),
        ));
    };

    for (index, step_val) in result_steps.iter_mut().enumerate() {
        let Some(step_data) = unwrap_step_container_mut(step_val) else {
            continue;
        };
        let excluded_fields =
            parse_do_not_sync_fields(step_data.get("doNotSyncFields"), Some(monitor_type))?
                .unwrap_or_default();

        // Template policy only: never persisted onto individual monitor steps.
        step_data.remove("doNotSyncFields");
        if excluded_fields.is_empty() {
            continue;
        }

        let Some(template_step) = template_steps.get(index) else {
            return Err(DomainError::BadData(STEP_MATCH_FAILED_REFUSAL.to_string()));
        };
        let tid = step_id(template_step).filter(|id| !id.trim().is_empty());
        let has_unique_template_id = tid.is_some_and(|id| {
            template_steps
                .iter()
                .filter(|candidate| step_id(candidate) == Some(id))
                .count()
                == 1
        });

        let matches: Vec<&Value> = current_steps
            .iter()
            .filter(|current| tid.is_some() && step_id(current) == tid)
            .collect();
        let matching_step: Option<&Value> = if matches.len() == 1 {
            Some(matches[0])
        } else if matches.is_empty() && template_steps.len() == 1 && current_steps.len() == 1 {
            current_steps.first()
        } else {
            None
        };

        let matching_has_id = matching_step
            .and_then(step_id)
            .is_some_and(|id| !id.trim().is_empty());
        let Some(matching_data) = matching_step.and_then(unwrap_step_container) else {
            return Err(DomainError::BadData(STEP_MATCH_FAILED_REFUSAL.to_string()));
        };
        if !has_unique_template_id || !matching_has_id {
            return Err(DomainError::BadData(STEP_MATCH_FAILED_REFUSAL.to_string()));
        }

        for field in &excluded_fields {
            for path in get_sync_field_paths(field)? {
                let segments: Vec<&str> = path.split('.').collect();
                preserve_path(step_data, matching_data, &segments);
            }
        }
    }

    Ok(result)
}

fn strip_do_not_sync_fields_from_steps(steps: &Value) -> Value {
    let mut cloned = steps.clone();
    if let Some(arr) = unwrap_step_container_mut(&mut cloned)
        .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    {
        for step in arr {
            if let Some(step_data) = unwrap_step_container_mut(step) {
                step_data.remove("doNotSyncFields");
            }
        }
    }
    cloned
}

/// Extracts a trimmed non-empty string from a plain string or `{ value: "..." }` wrapper.
fn read_id_string(val: &Value) -> Option<&str> {
    val.as_str()
        .or_else(|| val.get("value").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Deep-clones Network Device template steps and binds every step's
/// `networkDeviceMonitor.networkDeviceId` to `network_device_id`
/// (`NetworkDeviceMonitorTemplateUtil.rebindMonitorSteps`).
pub fn rebind_network_device_monitor_steps(
    monitor_steps: Option<&Value>,
    network_device_id: &str,
) -> Result<Value, DomainError> {
    let trimmed_id = network_device_id.trim();
    if trimmed_id.is_empty() {
        return Err(DomainError::BadData(
            "Network Device ID is required to bind monitor template steps.".to_string(),
        ));
    }

    let Some(steps_val) = monitor_steps else {
        return Err(DomainError::BadData(
            "Monitor template monitor steps are required.".to_string(),
        ));
    };

    let mut cloned = strip_do_not_sync_fields_from_steps(steps_val);
    let Some(steps_arr) = unwrap_step_container_mut(&mut cloned)
        .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    else {
        return Err(DomainError::BadData(
            "Monitor template monitor steps are required.".to_string(),
        ));
    };

    if steps_arr.is_empty() {
        return Err(DomainError::BadData(
            "Monitor template monitor steps are required.".to_string(),
        ));
    }

    for step in steps_arr {
        let Some(ndm) = unwrap_step_container_mut(step)
            .and_then(|s| s.get_mut("networkDeviceMonitor"))
            .and_then(Value::as_object_mut)
        else {
            return Err(DomainError::BadData(
                "Monitor template contains a Network Device step without Network Device configuration."
                    .to_string(),
            ));
        };
        ndm.insert(
            "networkDeviceId".to_string(),
            Value::String(trimmed_id.to_string()),
        );
    }

    Ok(cloned)
}

/// Clones template steps for a linked Network Device monitor while retaining its
/// instance-specific `networkDeviceId` binding (`NetworkDeviceMonitorTemplateUtil.buildSyncedMonitorSteps`).
pub fn build_synced_network_device_monitor_steps(
    template_monitor_steps: Option<&Value>,
    current_monitor_steps: Option<&Value>,
    fallback_network_device_id: Option<&str>,
) -> Result<Value, DomainError> {
    let mut current_device_ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    if let Some(arr) = current_monitor_steps
        .and_then(unwrap_step_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
    {
        for step in arr {
            if let Some(id) = unwrap_step_container(step)
                .and_then(|s| s.get("networkDeviceMonitor"))
                .and_then(|n| n.get("networkDeviceId"))
                .and_then(read_id_string)
            {
                if seen.insert(id.to_string()) {
                    current_device_ids.push(id.to_string());
                }
            }
        }
    }

    if current_device_ids.len() > 1 {
        return Err(DomainError::BadData(
            "Linked Network Device monitor must have exactly one distinct Network Device binding."
                .to_string(),
        ));
    }

    let preserved_id = current_device_ids
        .into_iter()
        .next()
        .or_else(|| {
            fallback_network_device_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_default();

    if preserved_id.is_empty() {
        return Err(DomainError::BadData(
            "Linked Network Device monitor has no Network Device binding to preserve.".to_string(),
        ));
    }

    rebind_network_device_monitor_steps(template_monitor_steps, &preserved_id)
}

/// Parts of a URL cut verbatim around its host (`DeviceUrlParts` in `DeviceUrlTarget.ts`),
/// preserving template variables like `{{monitorSecrets.ApiKey}}` without URL re-encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceUrlParts {
    /// Lowercased scheme (`http` or `https`).
    pub scheme: String,
    /// Optional `user[:pass]@` verbatim.
    pub user_info: String,
    /// Host verbatim (IPv6 literals keep brackets).
    pub host: String,
    /// Optional `:port` verbatim.
    pub port: String,
    /// Path, query, and fragment verbatim.
    pub rest: String,
}

fn contains_template_variable(text: &str) -> bool {
    text.contains("{{") || text.contains("}}")
}

/// Cuts a URL around its host without re-encoding (`DeviceUrlTarget.readParts`).
pub fn read_device_url_parts(raw: &str) -> Option<DeviceUrlParts> {
    let trimmed = raw.trim();
    let scheme_end = trimmed.find("://")?;
    let scheme_raw = &trimmed[..scheme_end];
    let mut chars = scheme_raw.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic()
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    {
        return None;
    }

    let after_scheme = &trimmed[scheme_end + 3..];
    let rest_idx = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..rest_idx];
    let rest = &after_scheme[rest_idx..];

    let (user_info, host_and_port) = match authority.rfind('@') {
        Some(at) => (&authority[..=at], &authority[at + 1..]),
        None => ("", authority),
    };

    let (host, port) = if host_and_port.starts_with('[') {
        match host_and_port.find(']') {
            Some(closing) => (&host_and_port[..=closing], &host_and_port[closing + 1..]),
            None => (host_and_port, ""),
        }
    } else if let Some(colon) = host_and_port.find(':') {
        (&host_and_port[..colon], &host_and_port[colon..])
    } else {
        (host_and_port, "")
    };

    Some(DeviceUrlParts {
        scheme: scheme_raw.to_ascii_lowercase(),
        user_info: user_info.to_string(),
        host: host.to_string(),
        port: port.to_string(),
        rest: rest.to_string(),
    })
}

/// Validates a template URL whose host will be replaced by each device's address
/// (`DeviceUrlTarget.assertTemplateUrl`).
pub fn assert_device_template_url(url: &str) -> Result<DeviceUrlParts, DomainError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(DomainError::BadData(URL_TEMPLATE_NEEDS_URL.to_string()));
    }
    let Some(parts) = read_device_url_parts(trimmed) else {
        return Err(DomainError::BadData(
            URL_TEMPLATE_NEEDS_WEB_SCHEME.to_string(),
        ));
    };
    if parts.scheme != "http" && parts.scheme != "https" {
        return Err(DomainError::BadData(
            URL_TEMPLATE_NEEDS_WEB_SCHEME.to_string(),
        ));
    }
    if contains_template_variable(&parts.host) {
        return Err(DomainError::BadData(
            URL_TEMPLATE_HOST_IS_VARIABLE.to_string(),
        ));
    }
    if parts.host.is_empty() || parts.host == "[]" {
        return Err(DomainError::BadData(URL_TEMPLATE_NEEDS_HOST.to_string()));
    }
    if !parts.port.is_empty() {
        let digits = parts.port.strip_prefix(':').unwrap_or("");
        if digits.is_empty() || digits.len() > 5 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(DomainError::BadData(
                URL_TEMPLATE_PORT_NOT_A_NUMBER.to_string(),
            ));
        }
    }
    Ok(parts)
}

/// The refusal for a template with no steps (`DEVICE_TEMPLATE_HAS_NO_STEPS`).
pub const DEVICE_TEMPLATE_HAS_NO_STEPS: &str = "This monitor template has no steps, so a monitor made from it would check nothing. Add a step to the template, then pick it again.";
/// The refusal for a Port template with a step that names no port.
pub const PORT_TEMPLATE_NEEDS_PORTS: &str = "Every step of a Port monitor template must name the port it checks. Add the port to the template, then pick it again.";

/// The steps of a monitor, or of a template, as they are stored.
pub(crate) fn steps_of(monitor_steps: Option<&Value>) -> &[Value] {
    monitor_steps
        .and_then(unwrap_step_container)
        .and_then(|steps| steps.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The port a step asks on, when it names one.
pub(crate) fn read_step_port(step: &Value) -> Option<i64> {
    let port = unwrap_step_container(step)?.get("monitorDestinationPort")?;
    port.as_i64()
        .or_else(|| port.get("value").and_then(Value::as_i64))
        .filter(|port| *port > 0)
}

/// What a template must have before a rule may give each device a monitor from it, said when the
/// rule is saved rather than by every monitor the rule then fails to make: a Network Device
/// template's steps each read a device (`NetworkDeviceMonitorTemplateUtil.validateMonitorSteps`);
/// any other's has a step to check each device with, in a Port template the port each step asks
/// on, and in a Website, API or SSL Certificate template a URL in every step whose host each
/// device's address can take (`DeviceMonitorTemplateUtil.assertDeviceTemplateSteps`).
pub fn assert_device_template_steps(
    monitor_type: &str,
    monitor_steps: Option<&Value>,
) -> Result<(), DomainError> {
    let refuse = |message: &str| Err(DomainError::BadData(message.to_string()));
    let steps = steps_of(monitor_steps);
    if monitor_type == "Network Device" {
        if steps.is_empty() {
            return refuse("Monitor template monitor steps are required.");
        }
        let reads_a_device = |step: &Value| {
            unwrap_step_container(step)
                .and_then(|step| step.get("networkDeviceMonitor"))
                .is_some_and(Value::is_object)
        };
        if !steps.iter().all(reads_a_device) {
            return refuse("Monitor template contains a Network Device step without Network Device configuration.");
        }
        return Ok(());
    }
    if steps.is_empty() {
        return refuse(DEVICE_TEMPLATE_HAS_NO_STEPS);
    }
    if monitor_type == "Port" && steps.iter().any(|step| read_step_port(step).is_none()) {
        return refuse(PORT_TEMPLATE_NEEDS_PORTS);
    }
    if is_device_url_monitor_type(monitor_type) {
        for step in steps {
            assert_device_template_url(&read_step_url_text(step).unwrap_or_default())?;
        }
    }
    Ok(())
}

/// Extracts the host portion of a device address (`DeviceWebUiUtil.getHost`).
fn extract_device_host(address: &str) -> String {
    let host = address.trim();
    if host.starts_with('[') {
        return match host.find(']') {
            Some(closing) if closing > 1 => host[1..closing].to_string(),
            _ => String::new(),
        };
    }
    if host.find(':') != host.rfind(':') {
        return host.to_string();
    }
    match host.find(':') {
        Some(colon) => host[..colon].to_string(),
        None => host.to_string(),
    }
}

/// Validates a host suitable for a URL authority (`DeviceUrlTarget.toUrlHost`).
fn device_address_to_url_host(address: &str) -> Result<String, DomainError> {
    let host = extract_device_host(address);
    if host.is_empty() {
        return Err(DomainError::BadData(
            "This device has no address, so a monitor cannot check it.".to_string(),
        ));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(match ip {
            IpAddr::V4(_) => host,
            IpAddr::V6(_) => format!("[{host}]"),
        });
    }
    let valid_hostname = !host.starts_with('.')
        && !host.ends_with('.')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
        && host.split('.').all(|label| !label.is_empty());
    if !valid_hostname {
        return Err(DomainError::BadData(
            DEVICE_ADDRESS_NOT_A_URL_HOST.to_string(),
        ));
    }
    Ok(host)
}

/// Replaces only the host in `template_url` with `address`, preserving scheme, userinfo,
/// port, path, query, and fragment verbatim (`DeviceUrlTarget.buildDeviceUrl`).
pub fn build_device_url(template_url: &str, address: &str) -> Result<String, DomainError> {
    let parts = assert_device_template_url(template_url)?;
    let url_host = device_address_to_url_host(address)?;
    Ok(format!(
        "{}://{}{}{}{}",
        parts.scheme, parts.user_info, url_host, parts.port, parts.rest
    ))
}

/// Reads the host from a URL (without IPv6 brackets) (`DeviceUrlTarget.readHost`).
pub fn read_device_url_host(url: &str) -> Option<String> {
    let parts = read_device_url_parts(url)?;
    if parts.host.is_empty() || contains_template_variable(&parts.host) {
        return None;
    }
    let stripped = parts
        .host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&parts.host);
    if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_string())
    }
}

/// Reads a step's `monitorDestination` as a URL string if it represents a URL.
pub(crate) fn read_step_url_text(step: &Value) -> Option<String> {
    let dest = unwrap_step_container(step)?.get("monitorDestination")?;
    if let Some(s) = dest.as_str() {
        let trimmed = s.trim();
        if read_device_url_parts(trimmed).is_some() {
            return Some(trimmed.to_string());
        }
        return None;
    }
    let obj = dest.as_object()?;
    let is_url_type = obj
        .get("_type")
        .and_then(Value::as_str)
        .is_some_and(|t| t == "URL");
    if let Some(s) = obj.get("value").and_then(Value::as_str) {
        let trimmed = s.trim();
        if is_url_type || read_device_url_parts(trimmed).is_some() {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Writes `new_url` into a step's `monitorDestination`, keeping `{ "_type": "URL", "value": ... }`
/// shape if the original step destination was a tagged object.
fn write_step_url_text(step_data: &mut Map<String, Value>, new_url: String) {
    let keep_tagged_wrapper = step_data
        .get("monitorDestination")
        .and_then(Value::as_object)
        .is_some();
    if keep_tagged_wrapper {
        step_data.insert(
            "monitorDestination".to_string(),
            json!({ "_type": "URL", "value": new_url }),
        );
    } else {
        step_data.insert("monitorDestination".to_string(), Value::String(new_url));
    }
}

/// Returns `true` if a `monitorDestination` JSON value is non-empty.
fn is_non_empty_destination(dest: &Value) -> bool {
    match dest {
        Value::String(s) => !s.trim().is_empty(),
        Value::Object(obj) => {
            obj.get("value")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
                || obj
                    .get("hostname")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
        }
        _ => false,
    }
}

/// Syncs template steps onto a device-provisioned target monitor (Ping, IP, Port, NTP,
/// Website, API, SSL Certificate) while keeping the monitor's own device address or URL host
/// (`DeviceMonitorTemplateUtil.keepTargetAddress`).
pub fn keep_device_target_address(
    template_monitor_steps: Option<&Value>,
    current_monitor_steps: Option<&Value>,
    monitor_type: Option<&str>,
) -> Result<Value, DomainError> {
    let empty_steps: Vec<Value> = Vec::new();
    let template_steps_slice: &[Value] = template_monitor_steps
        .and_then(unwrap_step_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .map_or(&empty_steps, Vec::as_slice);
    let current_steps_slice: &[Value] = current_monitor_steps
        .and_then(unwrap_step_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .map_or(&empty_steps, Vec::as_slice);

    let checks_urls = match monitor_type.map(str::trim).filter(|s| !s.is_empty()) {
        Some(mt) => is_device_url_monitor_type(mt),
        None => template_steps_slice
            .iter()
            .find_map(read_step_url_text)
            .is_some(),
    };

    if checks_urls {
        let host = current_steps_slice
            .iter()
            .find_map(|step| read_step_url_text(step).and_then(|u| read_device_url_host(&u)));
        let Some(host) = host else {
            return Err(DomainError::BadData(
                "This monitor was made for a network device but its URL names no host, so a sync cannot tell which device to keep checking. Set its URL's host to the device's address, then sync again."
                    .to_string(),
            ));
        };

        let Some(tpl_val) = template_monitor_steps else {
            return Err(DomainError::BadData(
                "Monitor template monitor steps are required.".to_string(),
            ));
        };
        if template_steps_slice.is_empty() {
            return Err(DomainError::BadData(
                "Monitor template monitor steps are required.".to_string(),
            ));
        }
        let mut cloned = strip_do_not_sync_fields_from_steps(tpl_val);
        if let Some(arr) = unwrap_step_container_mut(&mut cloned)
            .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
            .and_then(Value::as_array_mut)
        {
            for step in arr {
                let tpl_url = read_step_url_text(step).unwrap_or_default();
                let new_url = build_device_url(&tpl_url, &host)?;
                if let Some(step_data) = unwrap_step_container_mut(step) {
                    write_step_url_text(step_data, new_url);
                }
            }
        }
        return Ok(cloned);
    }

    let destination = current_steps_slice.iter().find_map(|step| {
        unwrap_step_container(step)
            .and_then(|s| s.get("monitorDestination"))
            .filter(|d| is_non_empty_destination(d))
            .cloned()
    });
    let Some(destination) = destination else {
        return Err(DomainError::BadData(
            "This monitor was made for a network device but checks no address, so a sync cannot tell which address to keep. Set its destination to the device's address, then sync again."
                .to_string(),
        ));
    };

    let Some(tpl_val) = template_monitor_steps else {
        return Err(DomainError::BadData(
            "Monitor template monitor steps are required.".to_string(),
        ));
    };
    if template_steps_slice.is_empty() {
        return Err(DomainError::BadData(
            "Monitor template monitor steps are required.".to_string(),
        ));
    }
    let mut cloned = strip_do_not_sync_fields_from_steps(tpl_val);
    if let Some(arr) = unwrap_step_container_mut(&mut cloned)
        .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    {
        for step in arr {
            if let Some(step_data) = unwrap_step_container_mut(step) {
                step_data.insert("monitorDestination".to_string(), destination.clone());
            }
        }
    }
    Ok(cloned)
}

/// `IP_MONITOR_NEEDS_IP_ADDRESS`.
pub const IP_MONITOR_NEEDS_IP_ADDRESS: &str = "An IP monitor checks an IP address, and this device's address is a name. Use a Ping template for it.";

/// A template's steps checking `address`, for a monitor of one of the types that check a
/// device's address (`DeviceMonitorTemplateUtil.retargetMonitorSteps`): the address is the
/// destination of every step, or the host of every step's URL.
pub fn retarget_device_monitor_steps(
    monitor_steps: Option<&Value>,
    monitor_type: &str,
    address: &str,
) -> Result<Value, DomainError> {
    let refuse = |message: &str| Err(DomainError::BadData(message.to_string()));
    let (Some(steps), false) = (monitor_steps, steps_of(monitor_steps).is_empty()) else {
        return refuse("Monitor template monitor steps are required.");
    };
    let checks_urls = is_device_url_monitor_type(monitor_type);
    let address = address.trim();
    let is_ip = address.parse::<IpAddr>().is_ok();
    if !checks_urls {
        if address.is_empty() {
            return refuse("This device has no address, so a monitor cannot check it.");
        }
        if monitor_type.trim() == "IP" && !is_ip {
            return refuse(IP_MONITOR_NEEDS_IP_ADDRESS);
        }
        if !is_ip && !ou_notifications::node_url::is_valid_hostname(address) {
            return refuse(&format!("Hostname \"{address}\" is not in valid format."));
        }
    }
    let mut cloned = strip_do_not_sync_fields_from_steps(steps);
    let cloned_steps = unwrap_step_container_mut(&mut cloned)
        .and_then(|container| container.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut);
    for step in cloned_steps.into_iter().flatten() {
        let url = if checks_urls {
            let template_url = read_step_url_text(step).unwrap_or_default();
            Some(build_device_url(&template_url, address)?)
        } else {
            None
        };
        let Some(step) = unwrap_step_container_mut(step) else {
            continue;
        };
        match url {
            Some(url) => write_step_url_text(step, url),
            None => {
                let kind = if is_ip { "IP" } else { "Hostname" };
                step.insert(
                    "monitorDestination".to_string(),
                    json!({ "_type": kind, "value": address }),
                );
            }
        }
    }
    Ok(cloned)
}

/// Returns `true` when a custom field value is considered blank and should not overwrite
/// an existing monitor value during template sync (`MonitorTemplateCustomFieldUtil.isBlank`).
/// `false` and `0` are real defaults and return `false`.
pub fn is_blank_custom_field_value(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(arr) => arr.is_empty(),
        Value::Bool(_) | Value::Number(_) | Value::Object(_) => false,
    }
}

/// Extracts only non-blank default entries from a template's `customFields` bag
/// (`MonitorTemplateCustomFieldUtil.getDefaults`).
pub fn template_custom_field_defaults(
    template_custom_fields: Option<&Value>,
) -> Map<String, Value> {
    let Some(obj) = template_custom_fields.and_then(Value::as_object) else {
        return Map::new();
    };
    let mut out = Map::new();
    for (k, v) in obj {
        if !is_blank_custom_field_value(v) {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

/// Returns `true` if `template_custom_fields` carries at least one non-blank default
/// (`MonitorTemplateCustomFieldUtil.hasDefaults`).
pub fn has_template_custom_field_defaults(template_custom_fields: Option<&Value>) -> bool {
    !template_custom_field_defaults(template_custom_fields).is_empty()
}

/// Overlays non-blank defaults from `template_custom_fields` onto `monitor_custom_fields`,
/// preserving any keys the monitor already holds that the template does not default
/// (`MonitorTemplateCustomFieldUtil.applyDefaults`).
pub fn overlay_template_custom_fields(
    monitor_custom_fields: Option<&Value>,
    template_custom_fields: Option<&Value>,
) -> Option<Value> {
    let defaults = template_custom_field_defaults(template_custom_fields);
    if defaults.is_empty() {
        return monitor_custom_fields.cloned();
    }
    let mut merged = monitor_custom_fields
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (k, v) in defaults {
        merged.insert(k, v);
    }
    Some(Value::Object(merged))
}

/// Returns `true` if any step in `monitor_steps` holds at least one criteria instance
/// (`MonitorCriteriaClear.hasCriteria`).
pub fn has_monitor_criteria(monitor_steps: Option<&Value>) -> bool {
    monitor_steps
        .and_then(unwrap_step_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .is_some_and(|steps| {
            steps.iter().any(|step| {
                unwrap_step_container(step)
                    .and_then(|s| s.get("monitorCriteria"))
                    .and_then(unwrap_step_container)
                    .and_then(|mc| mc.get("monitorCriteriaInstanceArray"))
                    .and_then(Value::as_array)
                    .is_some_and(|arr| !arr.is_empty())
            })
        })
}

/// Clones `monitor_steps` and clears every step's `monitorCriteriaInstanceArray`, leaving
/// step destinations, request settings, and default status untouched (`MonitorCriteriaClear.clearCriteria`).
pub fn clear_monitor_criteria(monitor_steps: &Value) -> Value {
    let mut cloned = monitor_steps.clone();
    if let Some(arr) = unwrap_step_container_mut(&mut cloned)
        .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    {
        for step in arr {
            if let Some(step_data) = unwrap_step_container_mut(step) {
                if let Some(mc_val) = step_data.get_mut("monitorCriteria") {
                    if let Some(mc_data) = unwrap_step_container_mut(mc_val) {
                        mc_data.insert(
                            "monitorCriteriaInstanceArray".to_string(),
                            Value::Array(Vec::new()),
                        );
                        continue;
                    }
                }
                step_data.insert(
                    "monitorCriteria".to_string(),
                    json!({
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": []
                        }
                    }),
                );
            }
        }
    }
    cloned
}

/// Why a monitor's criteria were replaced (`CriteriaReplacedBecause` in `MonitorCriteriaReplaced.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CriteriaReplacedBecause {
    /// Linked to a template whose criteria replaced the monitor's.
    LinkedToTemplate,
    /// Unlinked from its template with `clearTemplateSettings: true`.
    ClearedOnUnlink,
    /// Synced from its template which no longer carries the criteria.
    SyncedFromTemplate,
    /// Direct criteria edit outside a template operation.
    CriteriaChanged,
}

/// Auto-resolving incident and alert template IDs keyed by criteria ID
/// (`MonitorAutoResolveTemplateIds` in `MonitorAutoResolveTemplates.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoResolveTemplateIds {
    /// `criteriaId -> [incidentTemplateId (may be empty string if template had no id)]`.
    pub incidents: HashMap<String, Vec<String>>,
    /// `criteriaId -> [alertTemplateId (may be empty string if template had no id)]`.
    pub alerts: HashMap<String, Vec<String>>,
    /// For `of_templates_removed`: criteria IDs whose remaining incident template list is empty,
    /// used when matching open incidents that carry no `createdIncidentTemplateId`.
    pub incidents_naming_no_template: Option<HashMap<String, Vec<String>>>,
}

impl AutoResolveTemplateIds {
    /// Returns `true` if there are neither incident nor alert templates to resolve.
    pub fn is_empty(&self) -> bool {
        self.incidents.is_empty() && self.alerts.is_empty()
    }

    /// Returns `true` if an open incident with `(created_criteria_id, created_incident_template_id)`
    /// would have been auto-resolved by these templates (`MonitorIncident.isAutoResolveConfiguredForIncident`).
    pub fn matches_incident(
        &self,
        created_criteria_id: Option<&str>,
        created_incident_template_id: Option<&str>,
    ) -> bool {
        let Some(cid) = created_criteria_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let tid = created_incident_template_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match tid {
            Some(template_id) => self.incidents.get(cid).is_some_and(|list| {
                list.iter()
                    .any(|id| !id.is_empty() && id.eq_ignore_ascii_case(template_id))
            }),
            None => {
                let map = self
                    .incidents_naming_no_template
                    .as_ref()
                    .unwrap_or(&self.incidents);
                map.get(cid).is_some_and(|list| !list.is_empty())
            }
        }
    }

    /// Returns `true` if an open alert with `created_criteria_id` would have been auto-resolved
    /// by these templates (`MonitorAlert.isAutoResolveConfiguredForAlert`).
    pub fn matches_alert(&self, created_criteria_id: Option<&str>) -> bool {
        let Some(cid) = created_criteria_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        self.alerts.get(cid).is_some_and(|list| !list.is_empty())
    }
}

#[derive(Default)]
struct CriteriaTemplatePresence {
    incident_ids: HashSet<String>,
    has_incidents: bool,
    has_alerts: bool,
}

fn criteria_instances_from_steps(steps: Option<&Value>) -> Vec<&Map<String, Value>> {
    let mut out = Vec::new();
    let Some(steps_arr) = steps
        .and_then(unwrap_step_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
    else {
        return out;
    };
    for step in steps_arr {
        if let Some(criteria_arr) = unwrap_step_container(step)
            .and_then(|s| s.get("monitorCriteria"))
            .and_then(unwrap_step_container)
            .and_then(|mc| mc.get("monitorCriteriaInstanceArray"))
            .and_then(Value::as_array)
        {
            for inst in criteria_arr {
                if let Some(inst_data) = unwrap_step_container(inst) {
                    out.push(inst_data);
                }
            }
        }
    }
    out
}

fn templates_by_criteria(steps: Option<&Value>) -> HashMap<String, CriteriaTemplatePresence> {
    let mut by_criteria: HashMap<String, CriteriaTemplatePresence> = HashMap::new();
    for inst in criteria_instances_from_steps(steps) {
        let Some(cid) = inst.get("id").and_then(read_id_string) else {
            continue;
        };
        let entry = by_criteria.entry(cid.to_string()).or_default();
        if let Some(incidents) = inst.get("incidents").and_then(Value::as_array) {
            for inc in incidents {
                if let Some(inc_obj) = inc.as_object() {
                    entry.has_incidents = true;
                    if let Some(tid) = inc_obj.get("id").and_then(read_id_string) {
                        entry.incident_ids.insert(tid.to_string());
                    }
                }
            }
        }
        if let Some(alerts) = inst.get("alerts").and_then(Value::as_array) {
            for alert in alerts {
                if alert.is_object() {
                    entry.has_alerts = true;
                }
            }
        }
    }
    by_criteria
}

/// Extracts all auto-resolving incident and alert template IDs from `monitor_steps`
/// (`MonitorAutoResolveTemplates.fromMonitorSteps`).
pub fn extract_auto_resolve_templates(monitor_steps: Option<&Value>) -> AutoResolveTemplateIds {
    let mut out = AutoResolveTemplateIds::default();
    for inst in criteria_instances_from_steps(monitor_steps) {
        let Some(cid) = inst.get("id").and_then(read_id_string) else {
            continue;
        };
        if let Some(incidents) = inst.get("incidents").and_then(Value::as_array) {
            for inc in incidents {
                let Some(inc_obj) = inc.as_object() else {
                    continue;
                };
                if !inc_obj
                    .get("autoResolveIncident")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    continue;
                }
                let tid = inc_obj
                    .get("id")
                    .and_then(read_id_string)
                    .unwrap_or_default()
                    .to_string();
                out.incidents.entry(cid.to_string()).or_default().push(tid);
            }
        }
        if let Some(alerts) = inst.get("alerts").and_then(Value::as_array) {
            for alert in alerts {
                let Some(alert_obj) = alert.as_object() else {
                    continue;
                };
                if !alert_obj
                    .get("autoResolveAlert")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    continue;
                }
                let tid = alert_obj
                    .get("id")
                    .and_then(read_id_string)
                    .unwrap_or_default()
                    .to_string();
                out.alerts.entry(cid.to_string()).or_default().push(tid);
            }
        }
    }
    out
}

/// Returns auto-resolve templates from criteria present in `before` whose criteria IDs were
/// removed in `after` (`MonitorAutoResolveTemplates.ofCriteriaRemoved`).
pub fn auto_resolve_templates_of_criteria_removed(
    before: Option<&Value>,
    after: Option<&Value>,
) -> AutoResolveTemplateIds {
    let kept = templates_by_criteria(after);
    let before_map = extract_auto_resolve_templates(before);
    let mut removed = AutoResolveTemplateIds::default();

    for (cid, tids) in before_map.incidents {
        if !kept.contains_key(&cid) {
            removed.incidents.insert(cid, tids);
        }
    }
    for (cid, tids) in before_map.alerts {
        if !kept.contains_key(&cid) {
            removed.alerts.insert(cid, tids);
        }
    }
    removed
}

/// Returns auto-resolve templates from criteria kept in `after` whose incident/alert templates
/// were removed from those criteria (`MonitorAutoResolveTemplates.ofTemplatesRemoved`).
pub fn auto_resolve_templates_of_templates_removed(
    before: Option<&Value>,
    after: Option<&Value>,
) -> AutoResolveTemplateIds {
    let kept = templates_by_criteria(after);
    let before_map = extract_auto_resolve_templates(before);
    let mut removed = AutoResolveTemplateIds {
        incidents: HashMap::new(),
        alerts: HashMap::new(),
        incidents_naming_no_template: Some(HashMap::new()),
    };

    for (cid, tids) in before_map.incidents {
        let Some(presence) = kept.get(&cid) else {
            continue;
        };
        let gone: Vec<String> = tids
            .iter()
            .filter(|tid| {
                if tid.is_empty() {
                    !presence.has_incidents
                } else {
                    !presence.incident_ids.contains(tid.as_str())
                }
            })
            .cloned()
            .collect();
        if !gone.is_empty() {
            removed.incidents.insert(cid.clone(), gone);
        }
        if !presence.has_incidents {
            if let Some(no_tpl) = removed.incidents_naming_no_template.as_mut() {
                no_tpl.insert(cid, tids);
            }
        }
    }

    for (cid, tids) in before_map.alerts {
        if let Some(presence) = kept.get(&cid) {
            if !presence.has_alerts {
                removed.alerts.insert(cid, tids);
            }
        }
    }

    removed
}

/// Formats the timeline root-cause Markdown for an incident or alert resolved when a
/// template operation removes its opening criteria or template (`MonitorCriteriaReplaced.getRootCause`).
pub fn criteria_replaced_root_cause(
    is_incident: bool,
    because: CriteriaReplacedBecause,
    monitor_name: &str,
    template_name: &str,
    is_criteria_kept: bool,
) -> String {
    let noun = if is_incident { "incident" } else { "alert" };
    if is_criteria_kept {
        match because {
            CriteriaReplacedBecause::SyncedFromTemplate => {
                return format!(
                    "The criteria of the template **{template_name}** were synced to the monitor **{monitor_name}**, and the template took this {noun} out of the criteria that opened it. This {noun} was set to resolve on its own once the monitor recovered, and nothing can resolve it now that its criteria no longer has it, so it was resolved now. If the problem is still there and the monitor's criteria still check for it, they open a new {noun}."
                );
            }
            CriteriaReplacedBecause::CriteriaChanged => {
                return format!(
                    "The criteria of the monitor **{monitor_name}** were changed, and this {noun} was taken out of the criteria that opened it. This {noun} was set to resolve on its own once the monitor recovered, and nothing can resolve it now that its criteria no longer has it, so it was resolved now. If the problem is still there and the monitor's criteria still check for it, they open a new {noun}."
                );
            }
            CriteriaReplacedBecause::LinkedToTemplate
            | CriteriaReplacedBecause::ClearedOnUnlink => {}
        }
    }

    match because {
        CriteriaReplacedBecause::LinkedToTemplate => format!(
            "The monitor **{monitor_name}** was linked to the template **{template_name}**, and its criteria replaced the ones that opened this {noun}. This {noun} was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now. If the problem is still there, the monitor's new criteria open a new {noun}."
        ),
        CriteriaReplacedBecause::ClearedOnUnlink => format!(
            "The monitor **{monitor_name}** was unlinked from the template **{template_name}**, and the template's criteria were cleared from it. This {noun} was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now."
        ),
        CriteriaReplacedBecause::SyncedFromTemplate => format!(
            "The criteria of the template **{template_name}** were synced to the monitor **{monitor_name}**, and the template no longer has the criteria that opened this {noun}. This {noun} was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now. If the problem is still there and the monitor's criteria still check for it, they open a new {noun}."
        ),
        CriteriaReplacedBecause::CriteriaChanged => format!(
            "The criteria of the monitor **{monitor_name}** were changed, and the ones that opened this {noun} were removed. This {noun} was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now. If the problem is still there and the monitor's criteria still check for it, they open a new {noun}."
        ),
    }
}

/// Builds synced `monitorSteps` for a linked monitor matching `MonitorTemplateService.buildMonitorStepsUpdate`:
/// 1. Preserves `doNotSyncFields` declared on template steps (or strips the policy key).
/// 2. For `Network Device` templates, rebinds every step to the monitor's own device ID.
/// 3. For device-provisioned target monitors (`Ping`, `IP`, `Port`, `NTP`, `Website`, `API`,
///    `SSL Certificate` with `auto_provisioned_network_device_id`), preserves each monitor's own
///    target address or URL host.
pub fn build_monitor_steps_for_template_sync(
    template_monitor_type: &str,
    template_monitor_steps: Option<&Value>,
    current_monitor_steps: Option<&Value>,
    auto_provisioned_network_device_id: Option<&str>,
) -> Result<Value, DomainError> {
    let Some(steps) = template_monitor_steps else {
        return Err(DomainError::BadData(
            "Monitor template steps are required to sync criteria.".to_string(),
        ));
    };

    let has_steps_array = unwrap_step_container(steps)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .is_some_and(Value::is_array);
    if !has_steps_array {
        return Ok(steps.clone());
    }

    let mut merged = if has_excluded_sync_fields(Some(steps))? {
        if template_monitor_type.trim().is_empty() {
            return Err(DomainError::BadData(
                TEMPLATE_WITHOUT_TYPE_REFUSAL.to_string(),
            ));
        }
        build_synced_monitor_steps(Some(steps), current_monitor_steps, template_monitor_type)?
    } else {
        strip_do_not_sync_fields_from_steps(steps)
    };

    let provenance_device_id = auto_provisioned_network_device_id
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if template_monitor_type.trim() == "Network Device" {
        merged = if let Some(dev_id) = provenance_device_id {
            rebind_network_device_monitor_steps(Some(&merged), dev_id)?
        } else {
            build_synced_network_device_monitor_steps(Some(&merged), current_monitor_steps, None)?
        };
    } else if is_device_target_monitor_type(template_monitor_type) && provenance_device_id.is_some()
    {
        merged = keep_device_target_address(
            Some(&merged),
            current_monitor_steps,
            Some(template_monitor_type),
        )?;
    }

    Ok(merged)
}

/// Applies the requested `fields` from `template` onto `monitor`, preserving excluded
/// step fields (`doNotSyncFields`), Network Device bindings, device-provisioned target
/// addresses/hosts, and overlaying non-blank `customFields` defaults
/// (`MonitorTemplateService.buildMonitorStepsUpdate` + `MonitorTemplateCustomFieldUtil.applyDefaults`).
pub fn apply_template_fields_to_monitor_with_provenance(
    template: &MonitorTemplateRecord,
    monitor: &mut MonitorRecord,
    fields: &[String],
    auto_provisioned_network_device_id: Option<&str>,
) -> Result<(), DomainError> {
    for field in fields {
        match field.as_str() {
            "monitorSteps" => {
                if let Some(steps) = &template.monitor_steps {
                    let effective_type = if !template.monitor_type.trim().is_empty() {
                        template.monitor_type.as_str()
                    } else {
                        monitor.monitor_type.as_str()
                    };
                    monitor.monitor_steps = Some(build_monitor_steps_for_template_sync(
                        effective_type,
                        Some(steps),
                        monitor.monitor_steps.as_ref(),
                        auto_provisioned_network_device_id,
                    )?);
                }
            }
            "monitoringInterval" => {
                if let Some(interval) = &template.monitoring_interval {
                    monitor.monitoring_interval = Some(interval.clone());
                }
            }
            "minimumProbeAgreement" => {
                if let Some(agree) = template.minimum_probe_agreement {
                    monitor.minimum_probe_agreement = Some(agree);
                }
            }
            "labels" => {
                if !template.label_ids.is_empty() {
                    monitor.label_ids = template.label_ids.clone();
                }
            }
            "customFields"
                if has_template_custom_field_defaults(template.custom_fields.as_ref()) =>
            {
                monitor.custom_fields = overlay_template_custom_fields(
                    monitor.custom_fields.as_ref(),
                    template.custom_fields.as_ref(),
                );
            }
            _ => {}
        }
    }
    Ok(())
}

/// Applies the requested `fields` from `template` onto `monitor`, using `monitor.network_device_id`
/// as fallback device provenance when called without an explicit PostgreSQL provenance lookup.
pub fn apply_template_fields_to_monitor(
    template: &MonitorTemplateRecord,
    monitor: &mut MonitorRecord,
    fields: &[String],
) -> Result<(), DomainError> {
    let provenance = monitor.network_device_id.clone();
    apply_template_fields_to_monitor_with_provenance(
        template,
        monitor,
        fields,
        provenance.as_deref(),
    )
}

/// Parses & validates `MonitorTemplateChangeSettings` matching Node's `assertMonitorTemplateChangeSettings`.
pub fn parse_template_change_settings(
    payload: &Map<String, Value>,
    has_template: bool,
) -> Result<MonitorTemplateChangeSettings, DomainError> {
    let settings_obj = payload.get("settings").and_then(Value::as_object);
    let kind_raw = settings_obj
        .and_then(|s| s.get("kind"))
        .and_then(Value::as_str)
        .or_else(|| payload.get("kind").and_then(Value::as_str))
        .unwrap_or("link");
    let kind = match kind_raw.trim().to_ascii_lowercase().as_str() {
        "link" => "link".to_string(),
        "unlink" => "unlink".to_string(),
        _ => {
            return Err(DomainError::BadData(
                "Invalid monitor template change kind. Expected \"link\" or \"unlink\"."
                    .to_string(),
            ));
        }
    };
    let apply_template_settings = settings_obj
        .and_then(|s| s.get("applyTemplateSettings"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let clear_template_settings = settings_obj
        .and_then(|s| s.get("clearTemplateSettings"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let delete_template_when_done = settings_obj
        .and_then(|s| s.get("deleteTemplateWhenDone"))
        .and_then(Value::as_bool)
        .or_else(|| {
            payload
                .get("deleteTemplateWhenDone")
                .and_then(Value::as_bool)
        })
        .unwrap_or(false);

    if kind == "link" && !has_template {
        return Err(DomainError::BadData(
            "Pick the template to link the monitors to, then try again.".to_string(),
        ));
    }
    if delete_template_when_done && (kind != "unlink" || !has_template) {
        return Err(DomainError::BadData(
            "Only a change that unlinks a template's monitors can delete the template when it is done."
                .to_string(),
        ));
    }

    Ok(MonitorTemplateChangeSettings {
        kind,
        apply_template_settings,
        clear_template_settings,
        delete_template_when_done,
    })
}

/// Serializes `MonitorTemplateChangeRecord` into Node's `MonitorTemplateChangeView` JSON.
pub fn serialize_template_change_view(
    change: &MonitorTemplateChangeRecord,
    include_all_lines: bool,
) -> Value {
    let all_lines = &change.results;
    let is_truncated = !include_all_lines && all_lines.len() > TEMPLATE_CHANGE_DEFAULT_LINES_LIMIT;
    let lines: Vec<Value> = if include_all_lines {
        all_lines.clone()
    } else {
        all_lines
            .iter()
            .take(TEMPLATE_CHANGE_DEFAULT_LINES_LIMIT)
            .cloned()
            .collect()
    };

    let mut changed = 0u64;
    let mut unchanged = 0u64;
    let mut skipped = 0u64;
    let mut failed = 0u64;
    let mut not_reached = 0u64;
    for entry in all_lines {
        match entry.get("outcome").and_then(Value::as_str) {
            Some("changed") => changed += 1,
            Some("unchanged") => unchanged += 1,
            Some("skipped") => skipped += 1,
            Some("failed") => failed += 1,
            Some("notReached") => not_reached += 1,
            _ => {}
        }
    }
    let processed = changed + unchanged + skipped + failed + not_reached;
    let retryable_count = failed + not_reached;
    let total = u64::try_from(change.target_monitor_ids.len()).unwrap_or(0);

    let progress = change.progress.clone().unwrap_or_else(|| {
        json!({
            "total": total,
            "processed": processed,
            "changed": changed,
            "unchanged": unchanged,
            "skipped": skipped,
            "failed": failed,
            "notReached": not_reached,
            "resolvedIncidents": 0,
            "resolvedAlerts": 0,
        })
    });

    let mut out = Map::new();
    out.insert("id".to_string(), Value::String(change.id.clone()));
    out.insert("status".to_string(), Value::String(change.status.clone()));
    out.insert(
        "settings".to_string(),
        json!({
            "kind": change.settings.kind,
            "applyTemplateSettings": change.settings.apply_template_settings,
            "clearTemplateSettings": change.settings.clear_template_settings,
            "deleteTemplateWhenDone": change.settings.delete_template_when_done,
        }),
    );
    if !change.monitor_template_id.is_empty() {
        out.insert(
            "monitorTemplateId".to_string(),
            Value::String(change.monitor_template_id.clone()),
        );
    }
    if let Some(name) = &change.monitor_template_name {
        out.insert(
            "monitorTemplateName".to_string(),
            Value::String(name.clone()),
        );
    }
    out.insert("progress".to_string(), progress);
    out.insert("lines".to_string(), Value::Array(lines));
    out.insert("isLinesTruncated".to_string(), Value::Bool(is_truncated));
    if let Some(err) = &change.error {
        out.insert("error".to_string(), Value::String(err.clone()));
    }
    out.insert(
        "isStopRequested".to_string(),
        Value::Bool(change.stop_requested_at_ms.is_some()),
    );
    out.insert("retryableCount".to_string(), json!(retryable_count));
    out.insert(
        "isTemplateDeleted".to_string(),
        Value::Bool(change.is_template_deleted),
    );
    if let Some(aid) = &change.auto_import_rule_id {
        out.insert("autoImportRuleId".to_string(), Value::String(aid.clone()));
    }
    if let Some(aname) = &change.auto_import_rule_name {
        out.insert(
            "autoImportRuleName".to_string(),
            Value::String(aname.clone()),
        );
    }
    out.insert("isAutoImportRulePointed".to_string(), Value::Bool(false));
    if let Some(ms) = change.created_at_ms {
        out.insert("createdAt".to_string(), Value::String(iso_ms(ms)));
    }
    if let Some(ms) = change.started_at_ms {
        out.insert("startedAt".to_string(), Value::String(iso_ms(ms)));
    }
    if let Some(ms) = change.completed_at_ms {
        out.insert("completedAt".to_string(), Value::String(iso_ms(ms)));
    }
    Value::Object(out)
}

/// Extracts unique hostnames from `Monitor.monitorSteps` JSON for cloud resource matching.
pub fn extract_hosts_from_monitor_steps(steps: Option<&Value>) -> Vec<String> {
    let mut hosts = Vec::new();
    let mut seen = HashSet::new();
    if let Some(val) = steps {
        walk_monitor_steps_for_hosts(val, &mut seen, &mut hosts);
    }
    hosts.truncate(10);
    hosts
}

fn walk_monitor_steps_for_hosts(val: &Value, seen: &mut HashSet<String>, out: &mut Vec<String>) {
    if out.len() >= 10 {
        return;
    }
    match val {
        Value::String(s) => {
            if let Some(host) = extract_host_from_string(s) {
                if seen.insert(host.clone()) {
                    out.push(host);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                walk_monitor_steps_for_hosts(item, seen, out);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "monitorDestination"
                        | "hostname"
                        | "host"
                        | "url"
                        | "value"
                        | "monitorStepsInstanceArray"
                        | "data"
                ) {
                    walk_monitor_steps_for_hosts(v, seen, out);
                }
            }
        }
        _ => {}
    }
}

fn extract_host_from_string(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return None;
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if let Some(h) = parsed.host_str() {
            let norm = h.trim_end_matches('.').to_ascii_lowercase();
            if !norm.is_empty() {
                return Some(norm);
            }
        }
    }
    if trimmed.contains('.') && !trimmed.contains(' ') && !trimmed.contains('/') {
        let host = trimmed.split(':').next().unwrap_or(trimmed);
        let norm = host.trim_end_matches('.').to_ascii_lowercase();
        if !norm.is_empty()
            && norm
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        {
            return Some(norm);
        }
    }
    None
}

/// Normalizes a cloud endpoint host (lowercased, stripping trailing `.` and `dualstack.`).
pub fn normalize_cloud_endpoint_host(raw: &str) -> String {
    let lower = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    let host = if let Ok(url) = url::Url::parse(&lower) {
        url.host_str().unwrap_or(&lower).to_string()
    } else {
        lower.split(':').next().unwrap_or(&lower).to_string()
    };
    host.strip_prefix("dualstack.").unwrap_or(&host).to_string()
}

/// Production `ProbeNotifier` implementing Node's `MonitorService.refreshMonitorCurrentStatus`
/// directly over `CoreStore` (`#14075`, `#14036`): checks open `MonitorStatusTimeline` rows
/// (`endsAt IS NULL ORDER BY startsAt DESC LIMIT 2`); if exactly 1 open row exists and differs
/// from `Monitor.currentMonitorStatusId`, repairs `Monitor.currentMonitorStatusId` and returns `{}`.
#[derive(Debug)]
pub struct StoreMonitorRefresher {
    store: Arc<dyn CoreStore>,
}

impl StoreMonitorRefresher {
    /// Creates a `StoreMonitorRefresher` backed by `store`.
    pub fn new(store: Arc<dyn CoreStore>) -> Self {
        Self { store }
    }
}

#[async_trait]
impl ProbeNotifier for StoreMonitorRefresher {
    async fn trigger_monitor_refresh(
        &self,
        _project_id: &str,
        monitor_id: &str,
    ) -> Result<Value, DomainError> {
        refresh_monitor_current_status(self.store.as_ref(), monitor_id).await?;
        Ok(json!({}))
    }
}

/// Repairs drifted `Monitor.currentMonitorStatusId` from open `MonitorStatusTimeline` rows
/// matching Node's `MonitorService.refreshMonitorCurrentStatus`.
pub async fn refresh_monitor_current_status(
    store: &dyn CoreStore,
    monitor_id: &str,
) -> Result<(), DomainError> {
    let Some(monitor) = store.get_monitor(monitor_id).await? else {
        return Ok(());
    };
    let rows = store.list_monitor_timeline(monitor_id).await?;
    let mut open: Vec<&MonitorStatusTimelineRow> =
        rows.iter().filter(|r| r.ends_at_ms.is_none()).collect();
    open.sort_by_key(|a| std::cmp::Reverse(a.starts_at_ms));
    if open.len() == 1
        && !open[0]
            .monitor_status_id
            .eq_ignore_ascii_case(&monitor.current_monitor_status_id)
    {
        store
            .set_current_monitor_status(monitor_id, &open[0].monitor_status_id)
            .await?;
    }
    Ok(())
}

/// Formats `SeriesOpenRecords` request validation errors matching Node's `MonitorSeriesOpenRecords.ts`.
pub fn parse_series_open_records_request(
    payload: &Map<String, Value>,
) -> Result<(String, &'static str, Vec<String>), DomainError> {
    let monitor_id = payload
        .get("monitorId")
        .and_then(Value::as_str)
        .and_then(|s| uuid::Uuid::parse_str(s.trim()).ok())
        .map(|u| u.to_string())
        .ok_or_else(|| {
            DomainError::BadData("The request must name the monitor by its id.".to_string())
        })?;
    let kind = match payload.get("kind").and_then(Value::as_str) {
        Some("Incident") => "Incident",
        Some("Alert") => "Alert",
        _ => {
            return Err(DomainError::BadData(
                "The request must name the kind of record: Incident or Alert.".to_string(),
            ));
        }
    };
    let Some(fps_arr) = payload.get("fingerprints").and_then(Value::as_array) else {
        return Err(DomainError::BadData(
            "The request must name the series by their fingerprints.".to_string(),
        ));
    };
    if fps_arr.len() > 100 {
        return Err(DomainError::BadData(
            "A request may name at most 100 series.".to_string(),
        ));
    }
    let mut fingerprints = Vec::with_capacity(fps_arr.len());
    for item in fps_arr {
        let Some(fp) = item.as_str().map(str::trim) else {
            return Err(DomainError::BadData(
                "Each series' fingerprint must be text of 1 to 256 characters.".to_string(),
            ));
        };
        if fp.is_empty() || fp.len() > 256 {
            return Err(DomainError::BadData(
                "Each series' fingerprint must be text of 1 to 256 characters.".to_string(),
            ));
        }
        fingerprints.push(fp.to_string());
    }
    Ok((monitor_id, kind, fingerprints))
}

/// Validates `{ monitorIds: UUID[] }` for `POST /monitor/list-telemetry`.
pub fn parse_list_telemetry_monitor_ids(
    payload: &Map<String, Value>,
) -> Result<Vec<String>, DomainError> {
    let Some(arr) = payload.get("monitorIds").and_then(Value::as_array) else {
        return Err(DomainError::BadData(
            "Send the monitors to read as monitorIds, a list of monitor IDs.".to_string(),
        ));
    };
    if arr.len() > 100 {
        return Err(DomainError::BadData(
            "Ask about at most 100 monitors at once.".to_string(),
        ));
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err(DomainError::BadData(
                "Each monitor ID must be a UUID.".to_string(),
            ));
        };
        let Ok(u) = uuid::Uuid::parse_str(s.trim()) else {
            return Err(DomainError::BadData(
                "Each monitor ID must be a UUID.".to_string(),
            ));
        };
        out.push(u.to_string());
    }
    Ok(out)
}

/// Snapshot of a `Monitor` row captured before update so `MonitorLifecycleHooks`
/// can auto-resolve open incidents and alerts when criteria/templates are removed
/// or when a monitor is disabled or archived (`#14433`).
#[derive(Debug, Clone)]
struct MonitorUpdateSnapshot {
    id: Uuid,
    project_id: Uuid,
    name: String,
    monitor_steps: Option<Value>,
    disable_active_monitoring: bool,
    is_archived: bool,
}

struct MonitorLifecycleCarry {
    before: Vec<MonitorUpdateSnapshot>,
    new_steps: Option<Value>,
    sets_disabled: Option<bool>,
    sets_archived: Option<bool>,
}

/// `ModelHooks` for `"Monitor"` handling monitor lifecycle transitions (`#14433`):
/// - When `disableActiveMonitoring` flips `false -> true` or `isArchived` flips `false -> true`,
///   auto-resolves open auto-resolvable incidents and alerts through `PgService`.
/// - When `monitorSteps` removes criteria or auto-resolve templates, auto-resolves open
///   incidents and alerts created by those removed criteria or templates through `PgService`.
#[derive(Debug, Default)]
pub struct MonitorLifecycleHooks;

/// Registers [`MonitorLifecycleHooks`] on `"Monitor"`.
///
/// Wire into `ou-domain-core/src/hooks.rs::register_model_hooks_with_billing`:
/// `crate::monitors_parity::register_monitor_lifecycle_hooks(registry)?;`
pub fn register_monitor_lifecycle_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    registry.register("Monitor", Arc::new(MonitorLifecycleHooks))
}

#[async_trait]
impl ModelHooks for MonitorLifecycleHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_steps = update_by.data.contains_key("monitorSteps");
        let sets_disabled = update_by
            .data
            .get("disableActiveMonitoring")
            .and_then(Value::as_bool);
        let sets_archived = update_by.data.get("isArchived").and_then(Value::as_bool);

        if !touches_steps && sets_disabled != Some(true) && sets_archived != Some(true) {
            return Ok(OnUpdate::new(update_by));
        }

        let mut select = Map::new();
        for col in [
            "_id",
            "projectId",
            "name",
            "monitorSteps",
            "disableActiveMonitoring",
            "isArchived",
        ] {
            select.insert(col.to_string(), Value::Bool(true));
        }
        let mut root_no_hooks = InteractionProps::root();
        root_no_hooks.ignore_hooks = true;
        let rows = ctx
            .service
            .find_by(
                ctx.table,
                update_by.query.clone(),
                Some(&select),
                None,
                0,
                1_000,
                &root_no_hooks,
                false,
            )
            .await?
            .rows;

        let mut before = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(id) = row
                .get("_id")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            let Some(project_id) = row
                .get("projectId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            before.push(MonitorUpdateSnapshot {
                id,
                project_id,
                name: row
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Monitor")
                    .to_string(),
                monitor_steps: row.get("monitorSteps").cloned(),
                disable_active_monitoring: row
                    .get("disableActiveMonitoring")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                is_archived: row
                    .get("isArchived")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
        }

        if before.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }

        let new_steps = touches_steps
            .then(|| update_by.data.get("monitorSteps").cloned())
            .flatten();
        let carry = MonitorLifecycleCarry {
            before,
            new_steps,
            sets_disabled,
            sets_archived,
        };
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(carry),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<MonitorLifecycleCarry>() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let updated_set: HashSet<Uuid> = updated_ids.iter().copied().collect();

        for snap in carry.before {
            if !updated_set.is_empty() && !updated_set.contains(&snap.id) {
                continue;
            }
            let newly_archived = carry.sets_archived == Some(true) && !snap.is_archived;
            let newly_disabled =
                carry.sets_disabled == Some(true) && !snap.disable_active_monitoring;

            if newly_archived || newly_disabled {
                let templates = extract_auto_resolve_templates(snap.monitor_steps.as_ref());
                if !templates.is_empty() {
                    let cause = if newly_archived {
                        "Monitor was archived."
                    } else {
                        "Monitor was disabled."
                    };
                    resolve_monitor_records_via_service(
                        pool,
                        ctx.service,
                        snap.project_id,
                        snap.id,
                        &templates,
                        cause,
                    )
                    .await;
                }
                continue;
            }

            if let Some(after_steps) = carry.new_steps.as_ref() {
                let removed_criteria = auto_resolve_templates_of_criteria_removed(
                    snap.monitor_steps.as_ref(),
                    Some(after_steps),
                );
                if !removed_criteria.is_empty() {
                    let inc_cause = criteria_replaced_root_cause(
                        true,
                        CriteriaReplacedBecause::CriteriaChanged,
                        &snap.name,
                        "",
                        false,
                    );
                    let alert_cause = criteria_replaced_root_cause(
                        false,
                        CriteriaReplacedBecause::CriteriaChanged,
                        &snap.name,
                        "",
                        false,
                    );
                    resolve_monitor_records_with_causes(
                        pool,
                        ctx.service,
                        snap.project_id,
                        snap.id,
                        &removed_criteria,
                        &inc_cause,
                        &alert_cause,
                    )
                    .await;
                }

                let removed_templates = auto_resolve_templates_of_templates_removed(
                    snap.monitor_steps.as_ref(),
                    Some(after_steps),
                );
                if !removed_templates.is_empty() {
                    let inc_cause = criteria_replaced_root_cause(
                        true,
                        CriteriaReplacedBecause::CriteriaChanged,
                        &snap.name,
                        "",
                        true,
                    );
                    let alert_cause = criteria_replaced_root_cause(
                        false,
                        CriteriaReplacedBecause::CriteriaChanged,
                        &snap.name,
                        "",
                        true,
                    );
                    resolve_monitor_records_with_causes(
                        pool,
                        ctx.service,
                        snap.project_id,
                        snap.id,
                        &removed_templates,
                        &inc_cause,
                        &alert_cause,
                    )
                    .await;
                }
            }
        }
        Ok(())
    }
}

async fn resolve_monitor_records_via_service(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    monitor_id: Uuid,
    templates: &AutoResolveTemplateIds,
    root_cause: &str,
) {
    resolve_monitor_records_with_causes(
        pool, service, project_id, monitor_id, templates, root_cause, root_cause,
    )
    .await;
}

/// Resolves open auto-resolvable incidents and alerts for `monitor_id` matching
/// `templates`, writing state timeline rows through `service` so downstream
/// incident/alert hooks (feeds, workflows, realtime, status pages) fire.
pub async fn resolve_monitor_records_with_causes(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    monitor_id: Uuid,
    templates: &AutoResolveTemplateIds,
    incident_root_cause: &str,
    alert_root_cause: &str,
) {
    // 1. Resolve matching open incidents.
    if !templates.incidents.is_empty() {
        if let Some((resolved_id, unresolved_ids)) =
            load_project_state_ids(pool, "IncidentState", project_id).await
        {
            if let Ok(rows) = sqlx::query(
                r#"SELECT i."_id", i."createdCriteriaId", i."createdIncidentTemplateId"
                   FROM "Incident" i
                   JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
                   WHERE im."monitorId" = $1
                     AND i."projectId" = $2
                     AND i."currentIncidentStateId" = ANY($3)
                     AND i."deletedAt" IS NULL
                   LIMIT 1000"#,
            )
            .bind(monitor_id)
            .bind(project_id)
            .bind(&unresolved_ids)
            .fetch_all(pool)
            .await
            {
                if let Some(table) = find_table("IncidentStateTimeline") {
                    for row in rows {
                        let Ok(inc_id) = row.try_get::<Uuid, _>("_id") else {
                            continue;
                        };
                        let cid: Option<String> = row.try_get("createdCriteriaId").ok().flatten();
                        let tid: Option<String> =
                            row.try_get("createdIncidentTemplateId").ok().flatten();
                        if !templates.matches_incident(cid.as_deref(), tid.as_deref()) {
                            continue;
                        }
                        let mut data = Map::new();
                        data.insert("projectId".to_string(), json!(project_id));
                        data.insert("incidentId".to_string(), json!(inc_id));
                        data.insert("incidentStateId".to_string(), json!(resolved_id));
                        data.insert("rootCause".to_string(), json!(incident_root_cause));
                        if let Err(err) = service
                            .create_with(table, CreateBy::new(data, InteractionProps::root()))
                            .await
                        {
                            tracing::warn!(
                                monitor_id = %monitor_id,
                                incident_id = %inc_id,
                                error = %err,
                                "failed to auto-resolve incident on monitor update"
                            );
                        }
                    }
                }
            }
        }
    }

    // 2. Resolve matching open alerts.
    if !templates.alerts.is_empty() {
        if let Some((resolved_id, unresolved_ids)) =
            load_project_state_ids(pool, "AlertState", project_id).await
        {
            if let Ok(rows) = sqlx::query(
                r#"SELECT "_id", "createdCriteriaId"
                   FROM "Alert"
                   WHERE "monitorId" = $1
                     AND "projectId" = $2
                     AND "currentAlertStateId" = ANY($3)
                     AND "deletedAt" IS NULL
                   LIMIT 1000"#,
            )
            .bind(monitor_id)
            .bind(project_id)
            .bind(&unresolved_ids)
            .fetch_all(pool)
            .await
            {
                if let Some(table) = find_table("AlertStateTimeline") {
                    for row in rows {
                        let Ok(alert_id) = row.try_get::<Uuid, _>("_id") else {
                            continue;
                        };
                        let cid: Option<String> = row.try_get("createdCriteriaId").ok().flatten();
                        if !templates.matches_alert(cid.as_deref()) {
                            continue;
                        }
                        let mut data = Map::new();
                        data.insert("projectId".to_string(), json!(project_id));
                        data.insert("alertId".to_string(), json!(alert_id));
                        data.insert("alertStateId".to_string(), json!(resolved_id));
                        data.insert("rootCause".to_string(), json!(alert_root_cause));
                        if let Err(err) = service
                            .create_with(table, CreateBy::new(data, InteractionProps::root()))
                            .await
                        {
                            tracing::warn!(
                                monitor_id = %monitor_id,
                                alert_id = %alert_id,
                                error = %err,
                                "failed to auto-resolve alert on monitor update"
                            );
                        }
                    }
                }
            }
        }
    }
}

async fn load_project_state_ids(
    pool: &PgPool,
    state_table: &str,
    project_id: Uuid,
) -> Option<(Uuid, Vec<Uuid>)> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "order", COALESCE("isResolvedState", FALSE) AS "isResolvedState"
           FROM "{state_table}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC NULLS LAST, "_id" ASC"#
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await
    .ok()?;
    let mut resolved_id: Option<Uuid> = None;
    let mut resolved_order: Option<i16> = None;
    let mut parsed = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let order: Option<i16> = row.try_get("order").ok().flatten();
        let is_res: bool = row.try_get("isResolvedState").unwrap_or(false);
        if resolved_id.is_none() && is_res {
            resolved_id = Some(id);
            resolved_order = order;
        }
        parsed.push((id, order, is_res));
    }
    let res_id = resolved_id?;
    let unresolved: Vec<Uuid> = parsed
        .into_iter()
        .filter(|&(_, ord, is_res)| {
            !is_res && !matches!((ord, resolved_order), (Some(o), Some(r)) if o >= r)
        })
        .map(|(id, _, _)| id)
        .collect();
    if unresolved.is_empty() {
        return None;
    }
    Some((res_id, unresolved))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn api_steps_wire(
        step_id: &str,
        url: &str,
        headers: Option<Value>,
        timeout_ms: i64,
        criteria_desc: &str,
        do_not_sync: Option<Value>,
    ) -> Value {
        let mut step_val = json!({
            "id": step_id,
            "monitorDestination": { "_type": "URL", "value": url },
            "requestType": "GET",
            "requestBody": "template-body",
            "requestBodyFormat": "JSON",
            "requestTimeoutInMs": timeout_ms,
            "retryCount": 0,
            "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": {
                    "monitorCriteriaInstanceArray": [{
                        "_type": "MonitorCriteriaInstance",
                        "value": { "id": "crit-1", "description": criteria_desc }
                    }]
                }
            }
        });
        if let Some(obj) = step_val.as_object_mut() {
            if let Some(h) = headers {
                obj.insert("requestHeaders".to_string(), h);
            }
            if let Some(ex) = do_not_sync {
                obj.insert("doNotSyncFields".to_string(), ex);
            }
        }
        json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": "status-1",
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": step_val
                }]
            }
        })
    }

    #[test]
    fn build_synced_monitor_steps_preserves_destination_and_headers_on_single_step_fallback(
    ) -> TestResult {
        let template_steps = api_steps_wire(
            "tpl-step-1",
            "https://template-default.example.com",
            Some(json!({ "X-Environment": "template-default" })),
            17000,
            "Criteria for template-default",
            Some(json!(["monitorDestination", "requestHeaders"])),
        );
        let prod_steps = api_steps_wire(
            "prod-step-1",
            "https://production-api.example.com",
            Some(json!({ "X-Environment": "production-api" })),
            5000,
            "Criteria for production-api",
            None,
        );

        let synced = build_synced_monitor_steps(Some(&template_steps), Some(&prod_steps), "API")?;
        let step = &synced["value"]["monitorStepsInstanceArray"][0]["value"];
        assert_eq!(
            step["monitorDestination"]["value"],
            "https://production-api.example.com"
        );
        assert_eq!(
            step["requestHeaders"],
            json!({ "X-Environment": "production-api" })
        );
        assert_eq!(step["requestTimeoutInMs"], 17000);
        assert_eq!(
            step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"]
                ["description"],
            "Criteria for template-default"
        );
        assert!(step.get("doNotSyncFields").is_none());
        Ok(())
    }

    #[test]
    fn build_synced_monitor_steps_preserves_empty_headers_and_absent_properties() -> TestResult {
        let template_steps = api_steps_wire(
            "tpl-step",
            "https://template.example.com",
            Some(json!({ "Authorization": "secret" })),
            17000,
            "shared",
            Some(json!(["requestHeaders", "requestBody"])),
        );
        let mut current_steps = api_steps_wire(
            "mon-step",
            "https://prod.example.com",
            Some(json!({})),
            5000,
            "old",
            None,
        );
        if let Some(obj) =
            current_steps["value"]["monitorStepsInstanceArray"][0]["value"].as_object_mut()
        {
            obj.remove("requestBody");
            obj.remove("requestBodyFormat");
        }

        let synced =
            build_synced_monitor_steps(Some(&template_steps), Some(&current_steps), "API")?;
        let step = &synced["value"]["monitorStepsInstanceArray"][0]["value"];
        assert_eq!(step["requestHeaders"], json!({}));
        assert!(step.get("requestBody").is_none());
        assert!(step.get("requestBodyFormat").is_none());
        assert_eq!(
            step["monitorDestination"]["value"],
            "https://template.example.com"
        );
        Ok(())
    }

    #[test]
    fn build_synced_monitor_steps_matches_reordered_multi_steps_by_id() -> TestResult {
        let template = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
                    {
                        "_type": "MonitorStep",
                        "value": {
                            "id": "step-a",
                            "requestHeaders": { "Authorization": "tpl-a" },
                            "doNotSyncFields": ["requestHeaders"]
                        }
                    },
                    {
                        "_type": "MonitorStep",
                        "value": {
                            "id": "step-b",
                            "monitorDestination": { "_type": "URL", "value": "https://tpl-b.example.com" },
                            "doNotSyncFields": ["monitorDestination"]
                        }
                    }
                ]
            }
        });
        let current = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
                    {
                        "_type": "MonitorStep",
                        "value": {
                            "id": "step-b",
                            "monitorDestination": { "_type": "URL", "value": "https://prod-b.example.com" }
                        }
                    },
                    {
                        "_type": "MonitorStep",
                        "value": {
                            "id": "step-a",
                            "requestHeaders": { "Authorization": "prod-a" }
                        }
                    }
                ]
            }
        });

        let synced = build_synced_monitor_steps(Some(&template), Some(&current), "API")?;
        let arr = &synced["value"]["monitorStepsInstanceArray"];
        assert_eq!(
            arr[0]["value"]["requestHeaders"],
            json!({ "Authorization": "prod-a" })
        );
        assert_eq!(
            arr[1]["value"]["monitorDestination"]["value"],
            "https://prod-b.example.com"
        );
        Ok(())
    }

    #[test]
    fn build_synced_monitor_steps_preserves_nested_compound_paths() -> TestResult {
        let template = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "id": "dns-1",
                        "doNotSyncFields": ["dnsMonitor.queryName", "dnsMonitor.resolver"],
                        "dnsMonitor": {
                            "queryName": "tpl.example.com",
                            "hostname": "1.1.1.1",
                            "port": 53,
                            "timeout": 9000
                        }
                    }
                }]
            }
        });
        let current = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "id": "dns-cur",
                        "dnsMonitor": {
                            "queryName": "prod.example.com",
                            "hostname": "192.0.2.53",
                            "port": 5353,
                            "timeout": 1000
                        }
                    }
                }]
            }
        });

        let synced = build_synced_monitor_steps(Some(&template), Some(&current), "DNS")?;
        let dns = &synced["value"]["monitorStepsInstanceArray"][0]["value"]["dnsMonitor"];
        assert_eq!(dns["queryName"], "prod.example.com");
        assert_eq!(dns["hostname"], "192.0.2.53");
        assert_eq!(dns["port"], 5353);
        assert_eq!(dns["timeout"], 9000);
        Ok(())
    }

    #[test]
    fn build_synced_monitor_steps_rejects_unmatched_and_unsupported_fields() {
        let multi_template = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
                    { "_type": "MonitorStep", "value": { "id": "a", "doNotSyncFields": ["requestHeaders"] } },
                    { "_type": "MonitorStep", "value": { "id": "b" } }
                ]
            }
        });
        let unmatched_current = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
                    { "_type": "MonitorStep", "value": { "id": "x" } },
                    { "_type": "MonitorStep", "value": { "id": "y" } }
                ]
            }
        });
        assert!(matches!(
            build_synced_monitor_steps(Some(&multi_template), Some(&unmatched_current), "API"),
            Err(DomainError::BadData(msg)) if msg.contains("cannot be matched")
        ));

        let bad_field_steps = api_steps_wire(
            "step-1",
            "https://tpl.example.com",
            None,
            5000,
            "c",
            Some(json!(["monitorCriteria"])),
        );
        assert!(matches!(
            validate_monitor_steps_sync_fields(Some(&bad_field_steps), Some("API")),
            Err(DomainError::BadData(msg)) if msg.contains("Unsupported do not sync field")
        ));

        let wrong_type_steps = api_steps_wire(
            "step-1",
            "https://tpl.example.com",
            None,
            5000,
            "c",
            Some(json!(["databaseMonitor.connection"])),
        );
        assert!(matches!(
            validate_monitor_steps_sync_fields(Some(&wrong_type_steps), Some("API")),
            Err(DomainError::BadData(msg)) if msg.contains("Unsupported do not sync field")
        ));
    }

    #[test]
    fn apply_template_fields_to_monitor_uses_build_synced_monitor_steps() -> TestResult {
        let template = MonitorTemplateRecord {
            id: "tpl-1".to_string(),
            project_id: "proj-1".to_string(),
            name: "API template".to_string(),
            monitor_type: "API".to_string(),
            monitor_steps: Some(api_steps_wire(
                "tpl-step",
                "https://template.example.com",
                Some(json!({ "X-Env": "template" })),
                17000,
                "Updated criteria",
                Some(json!(["monitorDestination", "requestHeaders"])),
            )),
            monitoring_interval: Some("*/10 * * * *".to_string()),
            ..MonitorTemplateRecord::default()
        };
        let mut monitor = MonitorRecord {
            id: "mon-1".to_string(),
            project_id: "proj-1".to_string(),
            name: "Prod API".to_string(),
            monitor_type: "API".to_string(),
            monitor_steps: Some(api_steps_wire(
                "mon-step",
                "https://prod.example.com",
                Some(json!({ "X-Env": "prod" })),
                5000,
                "Old criteria",
                None,
            )),
            monitoring_interval: Some("*/5 * * * *".to_string()),
            ..MonitorRecord::default()
        };

        apply_template_fields_to_monitor(&template, &mut monitor, &["monitorSteps".to_string()])?;
        let step = &monitor.monitor_steps.as_ref().ok_or("missing steps")?["value"]
            ["monitorStepsInstanceArray"][0]["value"];
        assert_eq!(
            step["monitorDestination"]["value"],
            "https://prod.example.com"
        );
        assert_eq!(step["requestHeaders"], json!({ "X-Env": "prod" }));
        assert_eq!(step["requestTimeoutInMs"], 17000);
        assert_eq!(monitor.monitoring_interval.as_deref(), Some("*/5 * * * *"));
        assert!(step.get("doNotSyncFields").is_none());
        Ok(())
    }
}
