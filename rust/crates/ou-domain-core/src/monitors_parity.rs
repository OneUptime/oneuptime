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
use chrono_tz::Tz;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::str::FromStr;
use std::sync::Arc;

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

/// Applies the requested `fields` from `template` onto `monitor`.
pub fn apply_template_fields_to_monitor(
    template: &MonitorTemplateRecord,
    monitor: &mut MonitorRecord,
    fields: &[String],
) {
    for field in fields {
        match field.as_str() {
            "monitorSteps" => {
                if let Some(steps) = &template.monitor_steps {
                    monitor.monitor_steps = Some(steps.clone());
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
            "customFields" => {
                if let Some(cf) = &template.custom_fields {
                    monitor.custom_fields = Some(cf.clone());
                }
            }
            _ => {}
        }
    }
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
