//! Exact Node parity helpers for MonitorAPI, MonitorGroupAPI, MonitorTemplateAPI,
//! and MonitorTemplateChangeAPI (`#14075`, `#13942`, `#13889`).

pub(super) use crate::state::{
    CoreStore, MonitorRecord, MonitorStatusRecord, MonitorStatusTimelineRow,
    MonitorTemplateChangeRecord, MonitorTemplateChangeSettings, MonitorTemplateRecord,
    ProbeNotifier,
};
pub(super) use crate::DomainError;
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, Duration, TimeZone, Utc};
pub(super) use ou_db_pg::{
    find_table, CarryForward, CreateBy, DbError, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnUpdate, PgHookRegistry, PgService, UpdateBy,
};
pub(super) use ou_tz::Tz;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Row as _};
pub(super) use std::collections::{BTreeMap, HashMap, HashSet};
pub(super) use std::net::IpAddr;
pub(super) use std::str::FromStr;
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

mod lifecycle;
mod template_sync;
#[cfg(test)]
mod tests;

pub use lifecycle::*;
pub use template_sync::*;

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
pub(crate) fn unwrap_step_container(val: &Value) -> Option<&Map<String, Value>> {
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

#[cfg(test)]
mod coverage_push_tests {
    use super::*;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn coverage_push_parse_recommendation_questions_and_coverage() {
        // Missing questions array & >500 questions
        assert!(parse_recommendation_questions(&obj(json!({}))).is_err());
        let too_many = vec![json!({}); 501];
        assert!(parse_recommendation_questions(&obj(json!({"questions": too_many}))).is_err());

        // Non-object item, missing/long key, missing monitorType, missing/empty/over-10/non-str/empty-str/bad-json/wrong-len fingerprints
        let fp8 = json!(["a", ["b", {"k": "c"}], "", null, 1, "d", "e", "f"]).to_string();
        for bad in [
            json!([123]),
            json!([{"key": "", "monitorType": "Website", "fingerprints": [fp8]}]),
            json!([{"key": "x".repeat(513), "monitorType": "Website", "fingerprints": [fp8]}]),
            json!([{"key": "k1", "monitorType": "  ", "fingerprints": [fp8]}]),
            json!([{"key": "k1", "monitorType": "Website"}]),
            json!([{"key": "k1", "monitorType": "Website", "fingerprints": []}]),
            json!([{"key": "k1", "monitorType": "Website", "fingerprints": vec![fp8.clone(); 11]}]),
            json!([{"key": "k1", "monitorType": "Website", "fingerprints": [42]}]),
            json!([{"key": "k1", "monitorType": "Website", "fingerprints": [""]}]),
            json!([{"key": "k1", "monitorType": "Website", "fingerprints": ["not-json"]}]),
            json!([{"key": "k1", "monitorType": "Website", "fingerprints": ["[1,2,3]"]}]),
        ] {
            assert!(parse_recommendation_questions(&obj(json!({"questions": bad}))).is_err());
        }

        // Valid question + compute_recommendation_coverage + collect_tokens recursion
        let qs = parse_recommendation_questions(&obj(json!({
            "questions": [{
                "key": "rec-1",
                "monitorType": "Website",
                "fingerprints": [fp8]
            }]
        })));
        assert!(qs.is_ok());
        if let Ok(questions) = qs {
            let monitors = vec![
                MonitorRecord {
                    id: "m-wrong-type".to_string(),
                    project_id: "p1".to_string(),
                    name: "A".to_string(),
                    monitor_type: "Ping".to_string(),
                    monitor_steps: Some(json!({"x": "a b c d e f"})),
                    ..MonitorRecord::default()
                },
                MonitorRecord {
                    id: "m-empty-steps".to_string(),
                    project_id: "p1".to_string(),
                    name: "B".to_string(),
                    monitor_type: "Website".to_string(),
                    monitor_steps: None,
                    ..MonitorRecord::default()
                },
                MonitorRecord {
                    id: "m-match".to_string(),
                    project_id: "p1".to_string(),
                    name: "C".to_string(),
                    monitor_type: "Website".to_string(),
                    monitor_steps: Some(json!({"url": "https://a.b.c.d.e.f.test"})),
                    ..MonitorRecord::default()
                },
            ];
            let covered = compute_recommendation_coverage(&questions, &monitors);
            assert_eq!(covered.get("rec-1"), Some(&json!("m-match")));
        }

        // parse_template_sync_fields: absent, null, empty, non-array, non-string item, unknown field, valid
        assert!(!parse_template_sync_fields(&obj(json!({})))
            .unwrap_or_default()
            .is_empty());
        assert!(!parse_template_sync_fields(&obj(json!({"fields": null})))
            .unwrap_or_default()
            .is_empty());
        assert!(!parse_template_sync_fields(&obj(json!({"fields": []})))
            .unwrap_or_default()
            .is_empty());
        assert!(parse_template_sync_fields(&obj(json!({"fields": "monitorSteps"}))).is_err());
        assert!(parse_template_sync_fields(&obj(json!({"fields": [123]}))).is_err());
        assert!(parse_template_sync_fields(&obj(json!({"fields": ["bogusField"]}))).is_err());
        let valid = parse_template_sync_fields(&obj(
            json!({"fields": ["monitorSteps", "monitoringInterval"]}),
        ));
        assert_eq!(valid.ok().map(|v| v.len()), Some(2));

        // refused_value truncation + parse_iana_timezone invalid/blank
        assert!(refused_value(&"z".repeat(90)).ends_with('…'));
        assert_eq!(refused_value("short"), "short");
        assert!(parse_iana_timezone(Some("Not/AZone")).is_err());
        assert!(parse_iana_timezone(Some("  ")).is_ok());

        // tally_window edge cases (inverted, monitoring_off, build_group_uptime_summary)
        assert_eq!(tally_window(&[], 1000, 1000).0, 0.0);
        let now_ms = 1_765_965_600_000i64;
        let rows = vec![
            MonitorStatusTimelineRow {
                id: "tl-1".to_string(),
                project_id: "p1".to_string(),
                monitor_id: "m1".to_string(),
                monitor_status_id: "st-down".to_string(),
                starts_at_ms: now_ms - 3_600_000,
                ends_at_ms: Some(now_ms - 1_800_000),
                is_operational: false,
                is_monitoring_off: false,
                state_change_log: None,
                root_cause: None,
                is_owner_notified: false,
            },
            MonitorStatusTimelineRow {
                id: "tl-2".to_string(),
                project_id: "p1".to_string(),
                monitor_id: "m1".to_string(),
                monitor_status_id: "st-off".to_string(),
                starts_at_ms: now_ms - 1_800_000,
                ends_at_ms: Some(now_ms),
                is_operational: false,
                is_monitoring_off: true,
                state_change_log: None,
                root_cause: None,
                is_owner_notified: false,
            },
        ];
        let summary = build_monitor_uptime_summary("m1", Tz::UTC, "UTC", now_ms, &rows, &[]);
        assert_eq!(summary["monitorId"], "m1");
        let grp =
            build_group_uptime_summary("g1", Tz::UTC, "UTC", now_ms, &[rows], &HashSet::new());
        assert!(grp["downtimeSeconds"].as_f64().unwrap_or(0.0) > 0.0);
    }
}
